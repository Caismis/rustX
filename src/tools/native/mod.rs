//! The native tool plane: runtime-intrinsic and native tools implemented as
//! normal [`ToolDefinition`] + [`ToolExecutor`] registrations.
//!
//! [`NativeToolPolicies`] fixes execution ownership for ordinary tools.
//! The permission mode and resource overrides determine whether a call runs.
//! Bash can transfer its process to a Job when the foreground wait expires
//! or the caller requests `run_in_background`.
//!
//! [`ExtensionToolPlane`](crate::extensions::ExtensionToolPlane) contributes
//! `todo_write` when the profile enables Todo. The ordinary builtin selection
//! cannot enable the Plugin.
//!
//! # Module ownership
//!
//! One native capability owns one module boundary: a tool module owns its
//! name, its description, its input contract, its executor, and its
//! tool-private helpers, and constructs itself through its own
//! `registration(...)` function returning the plane-internal registration
//! object of a definition, executor, and optional tool-owned normalizer. This
//! module only *composes* the
//! known native tools — the composition is explicit and deterministic, with
//! no discovery, no plugin loading, and no generic tool factory.
//!
//! The registration object is an implementation detail: the public tool-plane
//! API stays [`ToolDefinition`], [`ToolExecutor`], [`ToolRegistry`], and
//! [`ToolExecutionResult`].
//!
//! [`ToolRegistry`]: crate::tools::executor::ToolRegistry
//! [`ToolExecutionResult`]: crate::tools::types::ToolExecutionResult
//!
//! [`ToolDefinition`]: crate::tools::types::ToolDefinition
//! [`ToolExecutor`]: crate::tools::executor::ToolExecutor

pub(crate) mod agents;
mod ask_user;
mod bash;
pub(crate) use bash::NAME as BASH_TOOL_NAME;
pub(crate) use bash::handoff::drive_private_bash;
pub(crate) use bash::{
    BashCaptureOwner, BashOutputLocator, PreparedBash, operation_at as bash_operation_at,
};
mod edit;
mod find;
mod goal;
mod ls;
mod schedule;
pub(crate) use schedule::NAMES as SCHEDULE_TOOL_NAMES;
#[cfg(target_os = "linux")]
#[cfg(test)]
pub(crate) use schedule::registrations as schedule_test_registrations;
pub(crate) mod jobs;
pub(crate) use goal::NAMES as GOAL_TOOL_NAMES;
pub(crate) use goal::registrations as goal_tool_registrations;
mod grep;
mod input;
mod mutation;
mod present;
mod read;
pub(crate) use read::TOOL_ID as READ_TOOL_ID;
#[cfg(test)]
pub(crate) use read::read_hooks;
mod registration;
pub(crate) use registration::input_schema;
// The shared Server-side projection of a physical-search failure for Find, Ls
// and Grep render the Client's wire codes onto the same diagnostics.
mod search;
pub(crate) mod subagent;
pub(crate) mod support;
mod todo;
mod workflow;
#[cfg(test)]
pub(crate) use workflow::test_executor as test_workflow_executor;
mod write;
#[cfg(test)]
pub(crate) use write::WriteTool;

#[cfg(test)]
pub(crate) use bash::{BashTestControl, FixtureBashTool};
#[cfg(test)]
pub(crate) use grep::GrepTool;
#[cfg(test)]
pub(crate) use read::ReadTool;

use registration::NativeToolRegistration;

pub use subagent::SUBAGENT_TOOL_NAME;
pub(crate) use workflow::{definition as workflow_definition, tool_id as workflow_tool_id};

/// The Root-only Agent control group. These five model-facing Tools are one
/// automatically composed capability. After withdrawal, a running delegate
/// retains inspection, wait and interrupt controls.
pub(crate) const AGENT_CONTROL_TOOL_NAMES: [&str; 5] = [
    SUBAGENT_TOOL_NAME,
    agents::NAMES[0],
    agents::NAMES[1],
    agents::NAMES[2],
    agents::NAMES[3],
];

/// Whether `name` is one of the automatically composed Agent controls.
pub(crate) fn is_agent_control(name: &str) -> bool {
    AGENT_CONTROL_TOOL_NAMES.contains(&name)
}

pub(crate) fn is_agent_supervision(name: &str) -> bool {
    is_agent_control(name) && name != SUBAGENT_TOOL_NAME && name != agents::NAMES[1]
}

/// The canonical Tool identity of one Agent control.
pub(crate) fn agent_control_tool_id(name: &str) -> crate::runtime::identity::ToolId {
    debug_assert!(is_agent_control(name));
    crate::runtime::identity::ToolId::new(format!("tool-{name}"))
}

/// Domain-owned vocabulary shared by admission policy and nested-tool eligibility.
pub(crate) fn is_domain_control(name: &str) -> bool {
    jobs::NAMES.contains(&name)
        || agents::NAMES.contains(&name)
        || SCHEDULE_TOOL_NAMES.contains(&name)
}

/// Freeze per-Agent permission overrides without changing the default for other targets.
pub(super) fn freeze_named_agent_permissions(
    registration: NativeToolRegistration,
    catalog: &crate::runtime::subagent::AgentCatalog,
) -> NativeToolRegistration {
    let mut targets = std::collections::BTreeMap::new();
    for definition in catalog.definitions() {
        if let Some(set) = definition.profile().permissions {
            targets.insert(definition.name().to_string(), set);
        }
    }
    // Always keep per-agent target identity. A single authored override must
    // never become whole-tool `resource_permissions`: other admitted agents
    // that omit permissions still inherit product defaults, not that override.
    if targets.is_empty() {
        registration
    } else {
        registration.with_resource_permission_targets(targets)
    }
}

fn agent_control_registrations(
    subagents: Option<&crate::runtime::subagent::SubagentRegistry>,
    catalog: &crate::runtime::subagent::AgentCatalog,
) -> Result<Vec<NativeToolRegistration>, ToolRegistryError> {
    if catalog.is_empty() {
        return Ok(subagents
            .filter(|registry| registry.has_running_delegates())
            .map_or_else(Vec::new, |registry| {
                agents::registrations(registry, catalog)
                    .into_iter()
                    .filter(|registration| is_agent_supervision(&registration.definition.name))
                    .collect()
            }));
    }
    let subagents = subagents.ok_or_else(|| {
        ToolRegistryError::MissingService(
            "the Root admits named Agents, but the subagent registry is unavailable".into(),
        )
    })?;
    let mut registrations = agents::registrations(subagents, catalog);
    registrations.push(subagent::registration(subagents.clone(), catalog));
    Ok(registrations)
}

pub(crate) use bash::workflow_output_schema as bash_workflow_output_schema;

pub(crate) fn definitions(
    policies: NativeToolPolicies,
    admitted_agents: &crate::runtime::subagent::AgentCatalog,
) -> Vec<(
    crate::tools::types::ToolDefinition,
    crate::tools::deadline::ForegroundPolicy,
)> {
    let mut definitions = vec![
        ask_user::definition(),
        read::definition(policies.read),
        present::definition(),
        write::definition(policies.write),
        edit::definition(policies.edit),
        find::definition(policies.find),
        ls::definition(policies.ls),
        grep::definition(policies.grep),
        bash::definition(policies.bash),
    ];
    definitions.extend(jobs::definitions());
    definitions.extend(schedule::definitions());
    if !admitted_agents.is_empty() {
        definitions.extend(agents::definitions());
        definitions.push(subagent::definition(admitted_agents));
    }
    definitions
        .into_iter()
        .map(|definition| (definition, NativeToolRegistration::ordinary_foreground()))
        .collect()
}

// The trusted fixture executor is a root-side Bash construction that hands
// the supervisor package's diagnostics contract to the real tool path; it is
// a documented-hidden test capability, never tool-plane API.
#[cfg(any(test, feature = "test-support"))]
#[doc(hidden)]
pub use bash::fixture_executor;

use crate::runtime::workflow::{WorkflowCatalog, WorkflowRuntime};
use crate::tools::background::ConversationBackgroundRegistry;
use crate::tools::executor::{ToolRegistry, ToolRegistryError};
use crate::tools::types::ToolInvocationPolicy;

/// The conversation-owned resources native tools need beyond their
/// execution context.
#[derive(Clone)]
pub struct NativeToolResources {
    /// The conversation background registry used by Job controls.
    pub background: ConversationBackgroundRegistry,
    /// The conversation subagent registry used by the Agent control group
    /// (Issue #60). It is common infrastructure owned independently of model
    /// exposure: Workflow Agent nodes and typed Agent controls use it too.
    pub subagents: Option<crate::runtime::subagent::SubagentRegistry>,
    /// The Root-admitted named-Agent catalog of the resource generation this
    /// registration set belongs to (Issue #144).
    ///
    /// It alone decides whether the five Agent controls exist and, when
    /// nonempty, supplies the `subagent` routing description. A nonempty
    /// catalog without `subagents` is a composition error, never a valid
    /// zero-tool configuration.
    pub subagent_catalog: crate::runtime::subagent::AgentCatalog,
}

/// Execution policies for file, search and Bash tools. Domain controls have fixed policies.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct NativeToolPolicies {
    /// The policy of the native Read tool.
    pub read: ToolInvocationPolicy,
    /// The policy of the native Write tool.
    pub write: ToolInvocationPolicy,
    /// The policy of the native Edit tool.
    pub edit: ToolInvocationPolicy,
    /// The policy of the native Find tool.
    pub find: ToolInvocationPolicy,
    /// The policy of the native Ls tool.
    pub ls: ToolInvocationPolicy,
    /// The policy of the native Grep tool.
    pub grep: ToolInvocationPolicy,
    /// The policy of the native Bash tool.
    pub bash: ToolInvocationPolicy,
}

impl Default for NativeToolPolicies {
    fn default() -> Self {
        use crate::tools::types::ToolExecutionPolicy::ForegroundOnly;
        Self {
            read: ToolInvocationPolicy::new(ForegroundOnly),
            write: ToolInvocationPolicy::new(ForegroundOnly),
            edit: ToolInvocationPolicy::new(ForegroundOnly),
            find: ToolInvocationPolicy::new(ForegroundOnly),
            ls: ToolInvocationPolicy::new(ForegroundOnly),
            grep: ToolInvocationPolicy::new(ForegroundOnly),
            bash: ToolInvocationPolicy::new(ForegroundOnly),
        }
    }
}

impl NativeToolPolicies {
    /// Applies one policy to every ordinary native tool.
    #[must_use]
    pub const fn uniform(policy: ToolInvocationPolicy) -> Self {
        Self {
            read: policy,
            write: policy,
            edit: policy,
            find: policy,
            ls: policy,
            grep: policy,
            bash: policy,
        }
    }
}

/// Registers every native tool with the registry under its configured
/// per-tool policy.
///
/// Job and Agent controls always run in the foreground.
///
/// # Errors
///
/// Returns the specific [`ToolRegistryError`] of the first registration
/// violation; fixed domain control policies are enforced by
/// the registry itself.
pub fn register_native_tools(
    registry: &mut ToolRegistry,
    resources: NativeToolResources,
    policies: NativeToolPolicies,
) -> Result<(), ToolRegistryError> {
    // The explicit composition of the native tool plane: every entry is a
    // tool-owned registration, and this list is the only place that knows
    // which native capabilities exist.
    for registration in native_tool_registrations(resources, policies)? {
        registry.register_registration(registration.into_tool_registration())?;
    }
    Ok(())
}

/// Registers the concrete model-facing Workflow Tools of one immutable
/// catalog generation.
///
/// Workflow admission is intentionally a separate composition step from the
/// ordinary native plane: the catalog has already compiled and validated the
/// programs, and each registration captures one immutable program snapshot.
/// A reload therefore builds a new set off-side and a running invocation can
/// never observe a later catalog generation.
pub(crate) fn register_workflow_tools(
    registry: &mut ToolRegistry,
    runtime: &WorkflowRuntime,
    catalog: &WorkflowCatalog,
) -> Result<(), ToolRegistryError> {
    register_workflow_registrations(registry, workflow::registrations(runtime, catalog))
}

/// Prepare source identity metadata off-side; never a published model registry.
pub(crate) fn register_workflow_sources(
    registry: &mut ToolRegistry,
    runtime: &WorkflowRuntime,
    catalog: &WorkflowCatalog,
) -> Result<(), ToolRegistryError> {
    register_workflow_registrations(registry, workflow::source_registrations(runtime, catalog))
}

fn register_workflow_registrations(
    registry: &mut ToolRegistry,
    registrations: Vec<NativeToolRegistration>,
) -> Result<(), ToolRegistryError> {
    for registration in registrations {
        registry.register_registration(registration.into_tool_registration())?;
    }
    Ok(())
}

/// Builds every native Tool registration without activating any of them.
///
/// The capability coordinator uses this internal seam to keep all native
/// tools available while applying the current startup activation policy.
///
/// # Errors
///
/// Returns [`ToolRegistryError::MissingService`] when the catalog admits
/// named Agents but no subagent registry can serve the Agent control group.
pub(crate) fn native_tool_registrations(
    resources: NativeToolResources,
    policies: NativeToolPolicies,
) -> Result<Vec<NativeToolRegistration>, ToolRegistryError> {
    let NativeToolResources {
        background,
        subagents,
        subagent_catalog,
    } = resources;
    let mut registrations = vec![
        ask_user::registration(),
        read::registration(policies.read),
        present::registration(),
        write::registration(policies.write),
        edit::registration(policies.edit),
        find::registration(policies.find),
        ls::registration(policies.ls),
        grep::registration(policies.grep),
        bash::registration(policies.bash),
    ];
    registrations.extend(jobs::registrations(&background));
    registrations.extend(schedule::registrations());
    // The Agent control group is one Root-only decision over the admitted
    // catalog. An empty catalog has no satisfiable invocation, so none of
    // the five controls is published for it.
    registrations.extend(agent_control_registrations(
        subagents.as_ref(),
        &subagent_catalog,
    )?);
    Ok(registrations)
}

/// Materialize a selected child Builtin under its frozen policy. The child
/// composes Todo through its extension and Job controls through its Session
/// supervisor. Recursive delegation is unavailable.
fn subagent_child_registration(
    name: &str,
    policy: ToolInvocationPolicy,
) -> Option<NativeToolRegistration> {
    Some(match name {
        "read" => read::registration(policy),
        "present" => present::registration(),
        "write" => write::registration(policy),
        "edit" => edit::registration(policy),
        "find" => find::registration(policy),
        "ls" => ls::registration(policy),
        "grep" => grep::registration(policy),
        "bash" => bash::registration(policy),
        "ask_user_question" => ask_user::registration(),
        _ => return None,
    })
}

/// The extension-provided `todo_write` Tool registration (Issue #259).
///
/// This is the *only* construction site of the `todo_write` Tool in the runtime,
/// and its one caller is
/// [`ExtensionToolPlane`](crate::extensions::ExtensionToolPlane).
/// Ordinary native composition, subagent child materialization, and every
/// selection surface deliberately cannot reach it.
pub(crate) fn todo_tool_registration() -> crate::tools::executor::ToolRegistration {
    let NativeToolRegistration {
        definition,
        executor,
        normalizer,
        // The `todo_write` Tool is an ordinary foreground leaf, which is exactly
        // what `ToolRegistration::plain` composes. Asserting it here keeps a
        // later policy change from silently crossing this seam.
        foreground: crate::tools::deadline::ForegroundPolicy::Leaf,
        ..
    } = todo::registration()
    else {
        unreachable!("the todo Tool registration is a foreground leaf")
    };
    let mut registration = crate::tools::executor::ToolRegistration::plain(definition, executor);
    registration.normalizer = normalizer;
    registration
}

pub(crate) const TODO_TOOL_NAME: &str = todo::NAME;

/// The canonical [`ToolDefinition`] the Todo extension publishes (Issue #259).
///
/// The identity half of `todo_tool_registration`, without its executor.
/// It is the value the `ConversationRuntime` construction invariant compares a
/// published capability generation against, and the one a test asserts an
/// active registry carries — so neither has to restate a Tool id, a name, or a
/// schema of its own. A same-named Tool from another origin is a different
/// definition and does not match.
///
/// [`ToolDefinition`]: crate::tools::types::ToolDefinition
#[must_use]
pub fn todo_tool_definition() -> crate::tools::types::ToolDefinition {
    todo::definition()
}

/// The canonical child-plane definition of one native capability under one
/// invocation policy, for in-crate tests that need to build a frozen
/// specification the child plane can actually materialize.
#[cfg(test)]
#[must_use]
pub(crate) fn subagent_child_definition(
    name: &str,
    policy: ToolInvocationPolicy,
) -> Option<crate::tools::types::ToolDefinition> {
    subagent_child_registration(name, policy).map(|registration| registration.definition)
}

/// Register the exact [`ToolDefinition`]s admitted for the child. A different
/// implementation, schema or execution policy invalidates the frozen grant.
///
/// # Errors
///
/// Returns [`ToolRegistryError::InvalidIdentity`] when the frozen set names
/// a capability the child plane does not implement or when the child cannot
/// faithfully materialize a frozen definition, and the specific
/// [`ToolRegistryError`] of the first registration violation otherwise.
///
/// [`ToolDefinition`]: crate::tools::types::ToolDefinition
pub fn register_subagent_child_tools(
    registry: &mut ToolRegistry,
    frozen: &[crate::tools::types::ToolDefinition],
) -> Result<(), ToolRegistryError> {
    for definition in frozen {
        let policy = ToolInvocationPolicy::new(definition.execution_policy);
        let Some(registration) = subagent_child_registration(&definition.name, policy) else {
            return Err(ToolRegistryError::InvalidIdentity(format!(
                "the subagent child plane does not implement the built-in capability {:?}",
                definition.name
            )));
        };
        let NativeToolRegistration {
            definition: reconstructed,
            executor,
            normalizer,
            ..
        } = registration;
        if reconstructed != *definition {
            return Err(ToolRegistryError::InvalidIdentity(format!(
                "the subagent child plane cannot faithfully materialize the frozen \
                 definition of {:?}: this build implements {reconstructed:?}",
                definition.name
            )));
        }
        // The exact frozen definition is what the child registers. The
        // child's active set is exactly its authorized set.
        registry.register_with_execution_metadata(
            definition.clone(),
            executor,
            normalizer,
            crate::tools::deadline::ForegroundPolicy::Leaf,
        )?;
    }
    Ok(())
}

#[cfg(test)]
pub(crate) fn test_bash_registration() -> crate::tools::executor::ToolRegistration {
    let native = bash::registration(ToolInvocationPolicy::default());
    let mut registration =
        crate::tools::executor::ToolRegistration::plain(native.definition, native.executor);
    registration.normalizer = native.normalizer;
    registration
}

#[cfg(test)]
pub(crate) fn test_ask_user_registration() -> crate::tools::executor::ToolRegistration {
    let native = ask_user::registration();
    let mut registration =
        crate::tools::executor::ToolRegistration::plain(native.definition, native.executor);
    registration.normalizer = native.normalizer;
    registration
}

#[cfg(test)]
mod tests {
    use super::{
        ask_user, freeze_named_agent_permissions, register_subagent_child_tools,
        subagent_child_definition,
    };
    use crate::runtime::permission::{
        ExecutionPermissionMode, ResourcePermissionSet, ResourcePermissionValue,
        effective_invocation_resource_permission,
    };
    use crate::runtime::subagent::catalog::{AgentCatalog, NamedAgentDefinition, SubagentName};
    use crate::tools::executor::ToolRegistry;
    use crate::tools::types::{ToolDefinition, ToolExecutionPolicy, ToolInvocationPolicy};

    fn frozen(names: &[&str], policy: ToolInvocationPolicy) -> Vec<ToolDefinition> {
        names
            .iter()
            .map(|name| {
                subagent_child_definition(name, policy)
                    .unwrap_or_else(|| panic!("{name} is a child-plane capability"))
            })
            .collect()
    }

    fn named_agent(name: &str, permissions: Option<ResourcePermissionSet>) -> NamedAgentDefinition {
        NamedAgentDefinition::new(
            SubagentName::parse(name).expect("name"),
            crate::runtime::agent_profile::AgentProfile {
                description: format!("{name} agent"),
                instructions: "instructions".into(),
                model: None,
                execution_deadline: None,
                tools: crate::capabilities::selection::ToolSelectionDocument::default(),
                skills: crate::runtime::agent_profile::AgentSkillSelection::default(),
                inherit_project_instructions: true,
                permissions,
                extensions: crate::extensions::NativeAgentExtensions::none(),
                workflows: std::collections::BTreeSet::default(),
            },
            std::path::PathBuf::from(format!("/w/{name}.md")),
        )
        .expect("definition")
    }

    #[test]
    fn fixed_tool_contracts_match_the_model_catalog() {
        let catalog = AgentCatalog::new([named_agent("reader", None)]).unwrap();
        let tools = super::definitions(super::NativeToolPolicies::default(), &catalog)
            .into_iter()
            .map(|(definition, _)| definition)
            .chain(
                super::goal_tool_registrations()
                    .into_iter()
                    .map(|registration| registration.definition),
            )
            .chain(crate::tools::mcp::test_resource_contracts())
            .chain([
                super::todo_tool_definition(),
                crate::tools::code_mode::registration().definition,
            ]);
        let mut schemas = std::collections::BTreeMap::new();
        for tool in tools {
            if !crate::tools::code_mode::is_wrapper(&tool) {
                let output = tool.output_schema.as_deref().unwrap_or_else(|| {
                    panic!("{} is missing its programmatic output schema", tool.name)
                });
                crate::tools::schema::build_validator(output)
                    .unwrap_or_else(|error| panic!("{} output schema: {error}", tool.name));
            }
            let supports = crate::runtime::permission::supports_elevation(&tool);
            let model = crate::tools::schema::compile_model_definition(&tool, supports).unwrap();
            assert!(
                crate::tools::schema::validate_business_arguments(
                    &tool.input_schema,
                    &serde_json::json!({ "arguments": {} })
                )
                .is_err(),
                "{} accepted the obsolete envelope",
                tool.name
            );
            assert!(schemas.insert(tool.name, model.input_schema).is_none());
        }
        assert_eq!(schemas.len(), 29);
        let actual = serde_json::to_string_pretty(&schemas).unwrap() + "\n";
        assert_eq!(
            actual,
            include_str!("../../../tests/fixtures/tool-schemas.json")
        );
    }

    /// A sole authored Allow must stay target-keyed so an omitted sibling keeps
    /// product defaults instead of inheriting that Allow as whole-tool freeze.
    #[test]
    fn freeze_named_agent_permissions_keeps_sole_override_as_target() {
        let allow = ResourcePermissionSet {
            plan: ResourcePermissionValue::Allow,
            automatic: ResourcePermissionValue::Allow,
            full_access: ResourcePermissionValue::Allow,
        };
        let catalog =
            AgentCatalog::new([named_agent("alpha", Some(allow)), named_agent("beta", None)])
                .expect("catalog");
        let frozen = freeze_named_agent_permissions(ask_user::registration(), &catalog);
        assert!(
            frozen.resource_permissions.is_none(),
            "a single authored override must not promote to whole-tool permissions"
        );
        assert_eq!(
            frozen.resource_permission_targets.get("alpha"),
            Some(&allow)
        );
        assert!(!frozen.resource_permission_targets.contains_key("beta"));
        assert_eq!(
            effective_invocation_resource_permission(
                frozen.resource_permissions,
                &frozen.resource_permission_targets,
                &serde_json::json!({"agent": "beta"}),
                ExecutionPermissionMode::FullAccess,
            ),
            ResourcePermissionValue::Default,
            "omitted agent B must not inherit A's Allow"
        );
    }

    /// After `send_message` injects the named profile into `agent`, A's Allow
    /// wins for that call even when sibling B is Deny (aggregate would Deny).
    #[test]
    fn send_message_permission_lookup_uses_named_profile_not_aggregate() {
        let allow = ResourcePermissionSet {
            plan: ResourcePermissionValue::Allow,
            automatic: ResourcePermissionValue::Allow,
            full_access: ResourcePermissionValue::Allow,
        };
        let deny = ResourcePermissionSet {
            plan: ResourcePermissionValue::Deny,
            automatic: ResourcePermissionValue::Deny,
            full_access: ResourcePermissionValue::Deny,
        };
        let catalog = AgentCatalog::new([
            named_agent("alpha", Some(allow)),
            named_agent("beta", Some(deny)),
        ])
        .expect("catalog");
        let frozen = freeze_named_agent_permissions(ask_user::registration(), &catalog);
        assert_eq!(
            effective_invocation_resource_permission(
                frozen.resource_permissions,
                &frozen.resource_permission_targets,
                &serde_json::json!({"agent": "alpha", "agent_id": "agent_01900000-0000-7000-8000-0000000000aa"}),
                ExecutionPermissionMode::Automatic,
            ),
            ResourcePermissionValue::Allow,
            "send_message to A must not be blocked by B's Deny"
        );
        assert_eq!(
            effective_invocation_resource_permission(
                frozen.resource_permissions,
                &frozen.resource_permission_targets,
                &serde_json::json!({}),
                ExecutionPermissionMode::Automatic,
            ),
            ResourcePermissionValue::Deny,
            "aggregate without a named profile stays the strictest target"
        );
        assert_eq!(
            effective_invocation_resource_permission(
                frozen.resource_permissions,
                &frozen.resource_permission_targets,
                &serde_json::json!({"agent_id": "agent_01900000-0000-7000-8000-0000000000aa"}),
                ExecutionPermissionMode::Automatic,
            ),
            ResourcePermissionValue::Deny,
            "raw agent_id must not select a profile-keyed target"
        );
    }

    #[test]
    fn the_child_registry_is_exactly_the_resolved_selection() {
        let mut registry = ToolRegistry::new();
        register_subagent_child_tools(
            &mut registry,
            &frozen(&["read", "find", "grep"], ToolInvocationPolicy::default()),
        )
        .expect("selected tools register");
        assert_eq!(registry.names(), vec!["read", "find", "grep"]);
        assert_eq!(registry.len(), 3);

        assert!(
            registry
                .definitions()
                .iter()
                .all(|definition| definition.origin == crate::tools::types::ToolOrigin::Builtin)
        );

        let mut narrower = ToolRegistry::new();
        register_subagent_child_tools(
            &mut narrower,
            &frozen(&["grep"], ToolInvocationPolicy::default()),
        )
        .expect("a narrower selection registers");
        assert_eq!(narrower.names(), vec!["grep"]);
    }

    /// Recursive delegation and parent-owned Agent controls are structurally unregistrable
    /// in a child, independently of definition admission. `ask_user_question` is a
    /// valid explicit child capability because its coordinator route is
    /// installed by child composition.
    #[test]
    fn child_unsafe_capabilities_are_structurally_absent() {
        for name in [
            "subagent",
            "send_message",
            "wait_agent",
            "interrupt_agent",
            "list_agents",
        ] {
            assert!(
                subagent_child_definition(name, ToolInvocationPolicy::default()).is_none(),
                "{name} has no child-plane implementation at all"
            );
            let mut registry = ToolRegistry::new();
            let definition = ToolDefinition {
                name: name.to_owned(),
                ..subagent_child_definition("read", ToolInvocationPolicy::default())
                    .expect("read exists")
            };
            assert!(
                register_subagent_child_tools(&mut registry, &[definition]).is_err(),
                "{name} must not be registrable in a subagent child"
            );
        }
        assert!(
            subagent_child_definition("ask_user_question", ToolInvocationPolicy::default())
                .is_some()
        );
        let mut route_only_registry = ToolRegistry::new();
        register_subagent_child_tools(&mut route_only_registry, &[])
            .expect("an empty frozen capability selection is valid");
        assert!(
            !route_only_registry.names().contains(&"ask_user_question"),
            "the interaction route does not grant ask_user_question implicitly"
        );
        let mut registry = ToolRegistry::new();
        register_subagent_child_tools(
            &mut registry,
            &frozen(&["ask_user_question"], ToolInvocationPolicy::default()),
        )
        .expect("explicit ask_user_question selection is registrable in a child");
        assert_eq!(registry.names(), vec!["ask_user_question"]);
    }

    /// Issue #144 blocker 2: the child registers the **exact** parent-frozen
    /// definition, including a non-default policy on every axis. Rebuilding
    /// from a default policy table would silently give the child different
    /// semantics under the same tool name.
    #[test]
    fn a_non_default_frozen_policy_survives_child_registration_exactly() {
        let policy = ToolInvocationPolicy::new(ToolExecutionPolicy::BackgroundOnly);
        let frozen_definitions = frozen(&["grep"], policy);
        let frozen_grep = &frozen_definitions[0];
        assert_ne!(
            *frozen_grep,
            subagent_child_definition("grep", ToolInvocationPolicy::default())
                .expect("grep exists"),
            "the fixture must actually differ from the default-policy definition"
        );

        let mut registry = ToolRegistry::new();
        register_subagent_child_tools(&mut registry, &frozen_definitions)
            .expect("the frozen definition registers");
        let registered = registry
            .definitions()
            .into_iter()
            .find(|definition| definition.name == "grep")
            .expect("grep is registered")
            .clone();
        assert_eq!(
            registered, *frozen_grep,
            "the child registry holds the whole frozen definition, not just its name"
        );
        assert_eq!(
            registered.execution_policy,
            ToolExecutionPolicy::BackgroundOnly
        );
    }

    /// A frozen definition this build cannot reproduce faithfully fails
    /// closed rather than registering something the parent never authorized.
    #[test]
    fn an_unmaterializable_frozen_definition_fails_closed() {
        let mut tampered = subagent_child_definition("read", ToolInvocationPolicy::default())
            .expect("read exists");
        tampered.description = "a description this build does not own".to_owned();
        let mut registry = ToolRegistry::new();
        let error = register_subagent_child_tools(&mut registry, &[tampered])
            .expect_err("an unfaithful materialization is refused");
        assert!(
            format!("{error:?}").contains("faithfully materialize"),
            "the refusal names the contract it defends: {error:?}"
        );
        assert_eq!(registry.len(), 0);
    }

    /// `ask_user_question` owns a fixed policy; a frozen definition that disagrees
    /// with it is refused instead of being quietly rewritten.
    #[test]
    fn a_fixed_policy_tool_refuses_a_conflicting_frozen_policy() {
        let mut conflicting =
            subagent_child_definition("ask_user_question", ToolInvocationPolicy::default())
                .expect("ask_user_question exists");
        conflicting.execution_policy = ToolExecutionPolicy::BackgroundOnly;
        let mut registry = ToolRegistry::new();
        assert!(
            register_subagent_child_tools(&mut registry, &[conflicting]).is_err(),
            "a fixed policy is never silently overwritten by a frozen one"
        );
    }

    /// Issue #259: `todo_write` is structurally unregistrable as a child *ordinary*
    /// capability. The child composes it — when its frozen extension set says
    /// so — through the extension plane, and a frozen Builtin selection
    /// naming it fails closed instead of materializing a second activation
    /// path for the same Tool.
    #[test]
    fn ext259_todo_is_not_an_ordinary_child_capability() {
        assert!(
            subagent_child_definition("todo_write", ToolInvocationPolicy::default()).is_none(),
            "todo has no ordinary child-plane implementation at all"
        );
        let definition = ToolDefinition {
            name: "todo_write".to_owned(),
            ..subagent_child_definition("read", ToolInvocationPolicy::default())
                .expect("read exists")
        };
        let mut registry = ToolRegistry::new();
        assert!(
            register_subagent_child_tools(&mut registry, &[definition]).is_err(),
            "a frozen ordinary selection naming todo is refused"
        );
        assert_eq!(registry.len(), 0);

        // And the extension plane does register it — from a *materialized*
        // Todo state owner, which is the one seam that can (Issue #259).
        let list = crate::tools::todo::ConversationTodoList::new(
            crate::runtime::identity::ConversationId::new(
                "conv_76a81bf7-d858-7c44-81f8-d4f3684a63ef",
            ),
        );
        let mut composed = ToolRegistry::new();
        crate::extensions::ExtensionToolPlane::of_materialized_owners(Some(&list), None)
            .register_into(&mut composed)
            .expect("the materialized extension registers its Tool");
        assert_eq!(composed.names(), vec![super::TODO_TOOL_NAME]);
        let mut absent = ToolRegistry::new();
        crate::extensions::ExtensionToolPlane::of_materialized_owners(None, None)
            .register_into(&mut absent)
            .expect("an unmaterialized extension registers nothing");
        assert_eq!(absent.len(), 0);
    }
}
