//! Native automatic configuration commit.
//!
//! Configuration authoring (source capture, merge, provenance, redaction and
//! unit composition) belongs to the application configuration owner. The
//! runtime owns what happens after that: an off-side prepared candidate staged
//! for this runtime, the commit at the runtime's own safe boundary, the frozen
//! configuration facts of an admitted Attempt, and the typed record of what a
//! commit actually changed.
//!
//! A staged candidate is never visible to an admitted Attempt. The runtime
//! commits it under the coordinator lock, before it admits the next
//! independent Attempt, once no real execution owner blocks replacement. No
//! client participates; cache impact is never a reason to wait.
//!
//! None of these values interprets authored documents; a candidate carries
//! the application-composed [`RuntimeConfiguration`](crate::runtime::resources::RuntimeConfiguration)
//! inside its preview generation unchanged.

use std::collections::BTreeMap;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};

use crate::model::session::SessionModelState;
use crate::runtime::resources::RuntimeResourceSnapshot;

#[derive(Default)]
pub(crate) struct MembershipGate {
    pub(crate) clocks: [Arc<AtomicU64>; 2],
    pub(crate) applied: AtomicU64,
    pub(crate) requested: tokio::sync::Notify,
    pub(crate) failed: AtomicU64,
    pub(crate) retry: tokio::sync::Notify,
}

impl MembershipGate {
    pub(crate) fn pending(&self) -> bool {
        self.applied.load(Ordering::Acquire) < self.desired()
    }

    pub(crate) fn desired(&self) -> u64 {
        let [user, workspace] = &self.clocks;
        user.load(Ordering::Acquire)
            .max(workspace.load(Ordering::Acquire))
    }
}

pub(crate) type RuntimeCatalogPreparer = dyn Fn(
        crate::capabilities::PreparedCapabilityCandidate,
        &RuntimeResourceSnapshot,
    ) -> Result<crate::runtime::resources::PreparedRuntimeResources, String>
    + Send
    + Sync;

#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize, schemars::JsonSchema)]
pub struct AdmittedConfiguration {
    pub approval_mode: rustx_declarations::runtime::permission::mode::ExecutionPermissionMode,
    pub model_timeout: Option<crate::local_runtime::config::ModelTimeoutPolicyDocument>,
    pub tool_deadline: Option<crate::local_runtime::config::ToolDeadlinePolicyDocument>,
    pub attempt: crate::runtime::identity::AttemptId,
    pub generation: crate::runtime::identity::RuntimeResourceRevision,
    pub model: crate::model::session::SessionModelView,
    pub resources: crate::runtime::capability_inspection::CapabilityInspection,
}

pub(crate) struct PreparedConfiguration {
    pub(crate) owner: Arc<()>,
    pub(crate) baseline: u64,
    pub(crate) preview: Arc<RuntimeResourceSnapshot>,
    pub(crate) model: SessionModelState,
    pub(crate) capability: Option<crate::capabilities::PreparedCapabilityCandidate>,
    pub(crate) resources: Option<crate::runtime::resources::PreparedRuntimeResourceData>,
}

#[derive(Clone, Debug)]
pub(crate) struct DesiredApplication {
    current: Arc<AtomicU64>,
    attempt: u64,
}

impl DesiredApplication {
    pub(crate) fn new(current: Arc<AtomicU64>, attempt: u64) -> Self {
        Self { current, attempt }
    }

    pub(crate) fn is_current(&self) -> bool {
        self.current.load(Ordering::SeqCst) == self.attempt
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum StagedOutcome {
    Committed,
    Superseded,
    Failed { diagnostic: String },
    Uncertain { diagnostic: String },
}

pub(crate) struct StagedConfiguration {
    pub(crate) prepared: PreparedConfiguration,
    pub(crate) desired: DesiredApplication,
    pub(crate) reason: ConfigurationChangeReason,
    pub(crate) retain: Box<dyn FnOnce(u64) + Send>,
    pub(crate) settled:
        Box<dyn FnOnce(StagedOutcome) -> futures_util::future::BoxFuture<'static, ()> + Send>,
}
#[cfg(test)]
use rustx_transcript::runtime::configuration_commit::{
    CONFIGURATION_CHANGE_NAME_BYTES, CONFIGURATION_CHANGE_NAME_LIMIT, NamedChanges,
};
use rustx_transcript::runtime::configuration_commit::{
    ConfigurationChange, ConfigurationChangeReason,
};

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct ConfigurationContent {
    pub(crate) instructions: String,
    pub(crate) catalog: String,
}

pub(crate) fn configuration_change_between(
    store: &rustx_session::Session,
    reason: ConfigurationChangeReason,
    (previous_binding_revision, binding_revision): (u64, u64),
    before: (&RuntimeResourceSnapshot, &SessionModelState),
    after: (&RuntimeResourceSnapshot, &SessionModelState),
) -> Result<Option<(ConfigurationChange, ConfigurationContent)>, String> {
    let (old, old_model) = before;
    let (new, new_model) = after;
    let directory = store.code_mode_state().map_err(|error| error.to_string())?;
    let prompt = |snapshot: &RuntimeResourceSnapshot| {
        let mut native = snapshot.native_system_input();
        if let (Some(current), Some(state)) = (&mut native.code_mode, &directory) {
            native.skill_guidance = state.initial.skill_guidance();
            current.clone_from(&state.initial);
        }
        snapshot
            .context_assembly()
            .system_sections(&native)
            .map(|sections| crate::context::render_effective_system_prompt(&sections))
            .map_err(|error| error.to_string())
    };
    let configuration = |snapshot: &RuntimeResourceSnapshot| {
        snapshot.configuration().map(|configuration| {
            let config = &configuration.config;
            (
                config.approval_mode,
                config.model_timeout_policy,
                config.tool_deadline_policy,
                config.mcp_startup_policy,
            )
        })
    };
    let (old_tools, new_tools) = (tool_entries(old), tool_entries(new));
    let (old_skills, new_skills) = (skill_entries(old), skill_entries(new));
    let catalog = serde_json::json!({
        "tools": affected(&old_tools, &new_tools),
        "skills": affected(&old_skills, &new_skills),
    })
    .to_string();
    let tools = rustx_transcript::runtime::configuration_commit::NamedChanges::between(
        &old_tools, &new_tools,
    );
    let skills = rustx_transcript::runtime::configuration_commit::NamedChanges::between(
        &old_skills,
        &new_skills,
    );
    let mut domains = Vec::new();
    let instructions = prompt(new)?;
    if prompt(old)? != instructions {
        domains.push(
            rustx_transcript::runtime::configuration_commit::ConfigurationDomain::Instructions,
        );
    }
    let (old_configuration, new_configuration) = (configuration(old), configuration(new));
    if !tools.is_empty() {
        domains.push(rustx_transcript::runtime::configuration_commit::ConfigurationDomain::Tools);
    }
    if !skills.is_empty() {
        domains.push(rustx_transcript::runtime::configuration_commit::ConfigurationDomain::Skills);
    }
    if old_model.view() != new_model.view() || !same_invocations(before, after) {
        domains.push(rustx_transcript::runtime::configuration_commit::ConfigurationDomain::Model);
    }
    if old_configuration != new_configuration
        || old.capability().effective_environment() != new.capability().effective_environment()
    {
        domains.push(
            rustx_transcript::runtime::configuration_commit::ConfigurationDomain::ExecutionPolicy,
        );
    }
    Ok((!domains.is_empty()).then_some((
        ConfigurationChange {
            reason,
            previous_binding_revision,
            binding_revision,
            domains,
            tools,
            skills,
            instructions_bytes: instructions.len() as u64,
            catalog_bytes: catalog.len() as u64,
        },
        ConfigurationContent {
            instructions,
            catalog,
        },
    )))
}

#[derive(Debug, PartialEq, serde::Serialize)]
struct ToolEntry {
    definition: rustx_transcript::tools::types::ToolDefinition,
    model_input_schema: std::sync::Arc<serde_json::Value>,
    #[serde(skip)]
    binding: Option<crate::tools::mcp::McpServerBinding>,
    server_binding_digest: Option<String>,
    workflow: Option<rustx_transcript::runtime::workflow::WorkflowToolIdentity>,
    runs: Dependencies,
    agents: BTreeMap<String, AgentEntry>,
}

#[derive(Debug, Default, PartialEq, serde::Serialize)]
struct Dependencies {
    tools: BTreeMap<String, rustx_transcript::tools::types::ToolDefinition>,
    sources: BTreeMap<String, SourceEntry>,
}

#[derive(Debug, PartialEq, serde::Serialize)]
#[serde(transparent)]
struct SourceEntry {
    #[serde(skip)]
    binding: Option<crate::tools::mcp::McpServerBinding>,
    binding_digest: Option<String>,
}

impl Dependencies {
    fn new<'a>(
        snapshot: &RuntimeResourceSnapshot,
        tools: impl IntoIterator<Item = &'a rustx_transcript::tools::types::ToolDefinition>,
        sources: impl IntoIterator<Item = rustx_declarations::capabilities::source::ToolSourceId>,
    ) -> Self {
        use rustx_declarations::capabilities::source::ToolSourceId;
        use rustx_transcript::tools::types::ToolOrigin;
        let mut selected = sources
            .into_iter()
            .collect::<std::collections::BTreeSet<_>>();
        let tools = tools
            .into_iter()
            .map(|tool| {
                match &tool.origin {
                    ToolOrigin::Builtin | ToolOrigin::Host { .. } => {}
                    ToolOrigin::Mcp { server_id, .. } => {
                        selected.insert(ToolSourceId::Mcp(server_id.clone()));
                    }
                    ToolOrigin::ManagedPython { package } => {
                        selected.insert(ToolSourceId::ManagedPython(package.clone()));
                    }
                }
                (tool.id.to_string(), tool.clone())
            })
            .collect();
        let servers = snapshot.capability().mcp_servers();
        let sources = selected
            .into_iter()
            .map(|source| {
                let server = match &source {
                    ToolSourceId::Mcp(id) => id.clone(),
                    ToolSourceId::ManagedPython(package) => {
                        crate::tools::python::python_server_id(package)
                    }
                };
                let binding = servers.get(&server).cloned();
                (
                    source.to_string(),
                    SourceEntry {
                        binding_digest: binding.as_ref().map(binding_digest),
                        binding,
                    },
                )
            })
            .collect();
        Self { tools, sources }
    }
}

#[derive(Debug, PartialEq, serde::Serialize)]
struct AgentEntry {
    definition: crate::runtime::subagent::NamedAgentDefinitionDigest,
    runs: Dependencies,
    skills: BTreeMap<String, Option<SkillEntry>>,
    project_instructions: String,
    environment: Environment,
}

#[derive(Debug, PartialEq, serde::Serialize)]
#[serde(transparent)]
struct Environment {
    #[serde(skip)]
    entries: Vec<(String, String)>,
    names: Vec<String>,
}

impl Environment {
    fn of(snapshot: &RuntimeResourceSnapshot) -> Self {
        let entries = snapshot
            .capability()
            .effective_environment()
            .authorized_entries()
            .to_vec();
        Self {
            names: entries.iter().map(|(name, _)| name.clone()).collect(),
            entries,
        }
    }
}

impl AgentEntry {
    fn new(
        snapshot: &RuntimeResourceSnapshot,
        definition: &crate::runtime::subagent::NamedAgentDefinition,
        runs: Dependencies,
        skills: BTreeMap<String, Option<SkillEntry>>,
    ) -> Self {
        use sha2::{Digest, Sha256};
        let mut hasher = Sha256::new();
        for file in
            crate::runtime::subagent::resolver::resolve_project_instructions(definition, snapshot)
        {
            hasher.update(
                serde_json::to_vec(&(file.path.display().to_string(), &file.content))
                    .expect("project instructions serialize"),
            );
        }
        Self {
            definition: definition.digest().clone(),
            runs,
            skills,
            project_instructions: format!("sha256:{:x}", hasher.finalize()),
            environment: Environment::of(snapshot),
        }
    }

    fn delegated(
        snapshot: &RuntimeResourceSnapshot,
        name: &rustx_events::runtime::subagent::SubagentName,
    ) -> Option<Self> {
        let profile = snapshot.resolved_agent(name)?;
        let sources = profile
            .routes
            .sources
            .iter()
            .filter(|(_, route)| {
                route.demand != rustx_declarations::capabilities::selection::SourceDemand::None
            })
            .map(|(id, _)| id.clone());
        Some(Self::new(
            snapshot,
            snapshot.subagents().get(name)?,
            Dependencies::new(snapshot, &profile.tools, sources),
            profile
                .skills
                .iter()
                .map(|skill| (skill.clone(), skill_entry(snapshot, skill)))
                .collect(),
        ))
    }

    fn frozen(
        snapshot: &RuntimeResourceSnapshot,
        frozen: &crate::runtime::subagent::resolver::FrozenAgentComposition,
    ) -> Self {
        Self::new(
            snapshot,
            frozen.definition(),
            Dependencies::new(
                snapshot,
                frozen.tool_definitions(),
                frozen.sources().cloned(),
            ),
            frozen
                .skills()
                .map(|(name, version)| {
                    (
                        name.to_owned(),
                        skill_entry(snapshot, name).map(|mut entry| {
                            entry.version_id = Some(version.clone());
                            entry
                        }),
                    )
                })
                .collect(),
        )
    }
}

#[derive(Debug, PartialEq, serde::Serialize)]
struct SkillEntry {
    entry: rustx_transcript::context::code_mode::SkillCatalogEntry,
    version_id: Option<crate::runtime::identity::SkillVersionId>,
    definition: Option<serde_json::Value>,
    source: Option<rustx_packages::skills::source::SkillSource>,
}

fn skill_entry(snapshot: &RuntimeResourceSnapshot, name: &str) -> Option<SkillEntry> {
    let skills = snapshot.capability().skills();
    Some(SkillEntry {
        entry: skills
            .catalog_entries()
            .iter()
            .find(|entry| entry.name == name)?
            .clone(),
        version_id: skills
            .bindings()
            .iter()
            .find(|binding| binding.skill_id.as_str() == name)
            .map(|binding| binding.version_id.clone()),
        definition: skills
            .packages()
            .iter()
            .find(|package| package.name() == name)
            .map(|package| package.definition()),
        source: skills
            .provenance()
            .iter()
            .find(|entry| entry.name == name)
            .map(|entry| entry.source),
    })
}

fn requestable_programs(
    snapshot: &RuntimeResourceSnapshot,
) -> BTreeMap<crate::runtime::identity::ToolId, &crate::runtime::workflow::WorkflowProgram> {
    snapshot
        .workflows()
        .entries()
        .iter()
        .filter_map(|(id, entry)| {
            entry
                .request()
                .map(|program| (crate::tools::native::workflow_tool_id(id), program.as_ref()))
        })
        .collect()
}

fn tool_entries(snapshot: &RuntimeResourceSnapshot) -> BTreeMap<String, ToolEntry> {
    let capability = snapshot.capability();
    let registry = capability.tool_registry();
    let programs = requestable_programs(snapshot);
    let scripts = capability
        .script_definitions()
        .map(|tool| (tool.clone(), tool.input_schema.clone()));
    let direct = registry
        .definitions()
        .into_iter()
        .zip(registry.model_definitions())
        .map(|(tool, model)| (tool, model.input_schema));
    scripts
        .chain(direct)
        .map(|(definition, model_input_schema)| {
            let server = match &definition.origin {
                rustx_transcript::tools::types::ToolOrigin::Builtin
                | rustx_transcript::tools::types::ToolOrigin::Host { .. } => None,
                rustx_transcript::tools::types::ToolOrigin::Mcp { server_id, .. } => {
                    Some(server_id.clone())
                }
                rustx_transcript::tools::types::ToolOrigin::ManagedPython { package } => {
                    Some(crate::tools::python::python_server_id(package))
                }
            };
            let binding = server.and_then(|id| capability.mcp_servers().get(&id).cloned());
            let program = programs.get(&definition.id).copied();
            let (runs, agents) = match program {
                Some(program) => (
                    Dependencies::new(
                        snapshot,
                        program.frozen_tools(),
                        program.required_sources().cloned(),
                    ),
                    program
                        .agent_nodes()
                        .into_iter()
                        .filter_map(|agent| {
                            let role = match &agent.resolved {
                                Some(frozen) => AgentEntry::frozen(snapshot, frozen),
                                None => AgentEntry::delegated(snapshot, &agent.profile)?,
                            };
                            Some((agent.profile.to_string(), role))
                        })
                        .collect(),
                ),
                None if definition.name == crate::tools::native::SUBAGENT_TOOL_NAME
                    && definition.origin == rustx_transcript::tools::types::ToolOrigin::Builtin =>
                {
                    (
                        Dependencies::default(),
                        snapshot
                            .delegatable_agents()
                            .iter()
                            .filter_map(|name| {
                                Some((name.to_string(), AgentEntry::delegated(snapshot, name)?))
                            })
                            .collect(),
                    )
                }
                None => (Dependencies::default(), BTreeMap::new()),
            };
            (
                definition.origin.source().map_or_else(
                    || definition.name.clone(),
                    |source| format!("{source}/{}", definition.source_local_name()),
                ),
                ToolEntry {
                    model_input_schema,
                    server_binding_digest: binding.as_ref().map(binding_digest),
                    binding,
                    workflow: program.map(crate::runtime::workflow::WorkflowProgram::tool_identity),
                    runs,
                    agents,
                    definition,
                },
            )
        })
        .collect()
}

fn same_invocations(
    (old, old_model): (&RuntimeResourceSnapshot, &SessionModelState),
    (new, new_model): (&RuntimeResourceSnapshot, &SessionModelState),
) -> bool {
    use crate::model::session::{analyze_session_model_config, same_session_invocation};
    let (Some(left), Some(right)) = (old_model.catalog(), new_model.catalog()) else {
        return true;
    };
    let same = |before: &crate::model::session::SessionModelConfig,
                after: &crate::model::session::SessionModelConfig| {
        same_session_invocation(left, before, right, after)
            || (analyze_session_model_config(left, before).is_err()
                && analyze_session_model_config(right, after).is_err())
    };
    let workflow_models = |snapshot: &RuntimeResourceSnapshot| {
        requestable_programs(snapshot)
            .into_iter()
            .flat_map(|(tool, program)| {
                program
                    .model_policy_nodes()
                    .into_iter()
                    .filter_map(|node| Some(((tool.clone(), node.path), node.policy.selection()?)))
                    .collect::<Vec<_>>()
            })
            .collect::<BTreeMap<_, _>>()
    };
    let resolves =
        |catalog: &crate::model::catalog::ModelCatalog,
         selection: &rustx_declarations::model::session::ModelSelection| {
            catalog.same_invocation(selection, catalog, selection, SESSION_LAYER)
        };
    let before_workflows = workflow_models(old);
    same(old_model.config(), new_model.config())
        && workflow_models(new).iter().all(|(node, after)| {
            before_workflows.get(node).is_none_or(|before| {
                left.same_invocation(before, right, after, SESSION_LAYER)
                    || (!resolves(left, before) && !resolves(right, after))
            })
        })
}

const SESSION_LAYER: rustx_declarations::model::request_params::RequestParamsLayer =
    rustx_declarations::model::request_params::RequestParamsLayer::SessionOverrides;

fn skill_entries(snapshot: &RuntimeResourceSnapshot) -> BTreeMap<String, SkillEntry> {
    snapshot
        .capability()
        .model_skill_entries()
        .iter()
        .filter_map(|entry| {
            skill_entry(snapshot, &entry.name).map(|value| (entry.name.clone(), value))
        })
        .collect()
}

fn affected<T: PartialEq + serde::Serialize>(
    before: &BTreeMap<String, T>,
    after: &BTreeMap<String, T>,
) -> Vec<serde_json::Value> {
    before
        .keys()
        .chain(after.keys())
        .collect::<std::collections::BTreeSet<_>>()
        .into_iter()
        .filter_map(|name| {
            let (old, new) = (before.get(name), after.get(name));
            let change = match (old, new) {
                (None, Some(_)) => "added",
                (Some(_), None) => "removed",
                (Some(old), Some(new)) if old != new => "changed",
                _ => return None,
            };
            Some(serde_json::json!({
                "name": name,
                "change": change,
                "before": old,
                "after": new,
            }))
        })
        .collect()
}

fn binding_digest(binding: &crate::tools::mcp::McpServerBinding) -> String {
    use sha2::{Digest, Sha256};
    use std::fmt::Write as _;
    let mut hasher = Sha256::new();
    hasher.update(b"rustx/configuration/server-binding/v1\0");
    hasher.update(
        serde_json::to_vec(&(&binding.transport, &binding.policy))
            .expect("server binding serializes"),
    );
    let mut digest = String::from("sha256:");
    for byte in hasher.finalize() {
        let _ = write!(digest, "{byte:02x}");
    }
    digest
}

pub(crate) struct ConfigurationCut {
    pub(crate) binding_revision: u64,
    pub(crate) resources: Arc<RuntimeResourceSnapshot>,
    pub(crate) approval_mode:
        rustx_declarations::runtime::permission::mode::ExecutionPermissionMode,
    pub(crate) session_model: Option<crate::model::session::SessionModelConfig>,
    pub(crate) effective_model: crate::model::session::SessionModelView,
    pub(crate) admitted_attempt: Option<AdmittedConfiguration>,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn same_name_definition_change_is_changed_not_removed_and_added() {
        let before = BTreeMap::from([("read".to_owned(), 1), ("write".to_owned(), 1)]);
        let after = BTreeMap::from([("read".to_owned(), 2), ("grep".to_owned(), 1)]);
        let changes =
            rustx_transcript::runtime::configuration_commit::NamedChanges::between(&before, &after);
        assert_eq!(changes.added.names, ["grep"]);
        assert_eq!(changes.removed.names, ["write"]);
        assert_eq!(changes.changed.names, ["read"]);
        assert!(
            rustx_transcript::runtime::configuration_commit::NamedChanges::between(&after, &after)
                .is_empty()
        );
    }

    #[test]
    fn name_lists_are_bounded_with_exact_totals() {
        let after = (0..100)
            .map(|index| (format!("tool_{index:03}"), 0_u8))
            .collect::<BTreeMap<_, _>>();
        let changes = rustx_transcript::runtime::configuration_commit::NamedChanges::between(
            &BTreeMap::new(),
            &after,
        );
        assert_eq!(changes.added.total, 100);
        assert_eq!(changes.added.names.len(), CONFIGURATION_CHANGE_NAME_LIMIT);
        assert_eq!(changes.added.names[0], "tool_000");
    }

    #[test]
    fn name_lists_are_bounded_by_encoded_bytes() {
        let long = "x".repeat(20 * 1024);
        let escaped = "\"\u{1}水".repeat(200);
        let after = BTreeMap::from([
            (long.clone(), 0_u8),
            (escaped.clone(), 0),
            ("a".to_owned(), 0),
        ]);
        let changes = rustx_transcript::runtime::configuration_commit::NamedChanges::between(
            &BTreeMap::new(),
            &after,
        );
        assert_eq!(changes.added.total, 3);
        assert_eq!(changes.added.names, ["a"]);
        let change = ConfigurationChange {
            reason:
                rustx_transcript::runtime::configuration_commit::ConfigurationChangeReason::Source,
            previous_binding_revision: 1,
            binding_revision: 2,
            domains: vec![
                rustx_transcript::runtime::configuration_commit::ConfigurationDomain::Tools,
                rustx_transcript::runtime::configuration_commit::ConfigurationDomain::Skills,
            ],
            tools: NamedChanges {
                added: changes.added.clone(),
                removed: rustx_transcript::runtime::configuration_commit::NamedChanges::between(
                    &after,
                    &BTreeMap::new(),
                )
                .removed,
                changed: changes.added.clone(),
            },
            skills: NamedChanges {
                added: changes.added.clone(),
                removed: changes.added.clone(),
                changed: changes.added,
            },
            instructions_bytes: 0,
            catalog_bytes: 0,
        };
        let worst = (0..CONFIGURATION_CHANGE_NAME_LIMIT)
            .map(|index| (format!("{index:02}{}", "\"".repeat(200)), 0_u8))
            .collect::<BTreeMap<_, _>>();
        let worst = rustx_transcript::runtime::configuration_commit::NamedChanges::between(
            &BTreeMap::new(),
            &worst,
        )
        .added;
        assert!(
            serde_json::to_string(&worst.names).unwrap().len()
                <= CONFIGURATION_CHANGE_NAME_BYTES + 2
        );
        let full = ConfigurationChange {
            tools: NamedChanges {
                added: worst.clone(),
                removed: worst.clone(),
                changed: worst.clone(),
            },
            skills: NamedChanges {
                added: worst.clone(),
                removed: worst.clone(),
                changed: worst,
            },
            ..change.clone()
        };
        for change in [change, full] {
            assert!(serde_json::to_vec(&change).unwrap().len() < 8 * 1024);
        }
    }

    #[test]
    fn a_superseded_desire_is_never_current_again() {
        let current = Arc::new(AtomicU64::new(2));
        let v2 = DesiredApplication::new(current.clone(), 2);
        assert!(v2.is_current());
        current.store(3, Ordering::SeqCst);
        assert!(!v2.is_current());
        assert!(DesiredApplication::new(current, 3).is_current());
    }
}
