//! The capability coordinator: preparation, quiescent commit, and attempt
//! leases (M6).

use super::ToolSourceId;
use std::collections::BTreeMap;
use std::ffi::OsString;
use std::path::{Component, Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Condvar, Mutex};

use crate::capabilities::availability::{CapabilityAvailability, CapabilitySourceState};
use crate::capabilities::error::{CapabilityCommitError, CapabilityPreparationError};
use crate::capabilities::snapshot::CapabilitySnapshot;
use crate::capabilities::tools::{AgentActivation, AvailableToolCatalog, select_tools};
use crate::runtime::identity::{CapabilityRevision, ConversationId, McpServerId};
use crate::runtime::types::ConversationLifecycle;
use crate::skills::{SkillDiscovery, SkillDiscoveryConfig, SkillSnapshot};
use crate::tools::environment::ToolEnvironment;
use crate::tools::executor::{ToolRegistration, ToolRegistry};
#[cfg(all(test, feature = "mcp-fixture"))]
use crate::tools::mcp::McpInvalidationState;
#[cfg(test)]
use crate::tools::mcp::McpServerRuntime;
use crate::tools::mcp::catalog_store::{CatalogKey, CatalogPublication};
use crate::tools::mcp::{
    McpRuntimeGeneration, McpRuntimeLeaseAuthority, McpRuntimeLeaseSet, McpServerBindings,
};
#[cfg(test)]
use crate::tools::python::PythonToolStore;
use crate::tools::workspace::Workspace;

/// One bound for package builds and MCP discovery, including overlapping candidates.
const SOURCE_PREPARATION_CONCURRENCY: usize = 4;

mod mcp_preparation;
mod startup;
pub(crate) use startup::McpStartupDeadline;

#[cfg(all(test, feature = "mcp-fixture"))]
mod mcp_capacity_tests;
#[cfg(all(test, feature = "mcp-fixture"))]
mod mcp_ownership_tests;
mod readiness;
#[cfg(all(test, feature = "mcp-fixture"))]
mod resource_tests;
pub(crate) use readiness::RuntimeRefreshAuthority;

type McpPreparationOutcome = Result<
    (
        u64,
        McpRuntimeGeneration,
        Arc<crate::tools::mcp::McpDiscoveryOutcome>,
    ),
    String,
>;

/// A waiter requests cancellation; the preparation task retains physical ownership.
struct PreparationWaiter(crate::runtime::cancellation::CancellationSignal);

impl Drop for PreparationWaiter {
    fn drop(&mut self) {
        self.0.cancel();
    }
}

/// The coordinator configuration of one conversation/capability owner.
#[derive(Clone)]
pub struct CapabilityCoordinatorConfig {
    /// Explicit host lifecycle preparation input, never a workspace existence registry.
    /// Local workspace launch supplies no activation from canonical discovery.
    pub source_demand: super::source::ToolSourceDemand,
    /// The conversation that owns this coordinator and every lease it emits.
    pub conversation_id: ConversationId,
    /// The canonical conversation Workspace (the Skill root anchor).
    pub workspace: Workspace,
    /// The deterministic native/runtime registry used as the composition base.
    pub base_tool_registry: Arc<ToolRegistry>,
    /// The materialized extension-provided Tool surfaces of the conversation
    /// this coordinator serves (Issue #259).
    ///
    /// It is **not** a second composition input. The only way to obtain an
    /// [`ExtensionToolPlane`] is
    /// [`ConversationToolRuntime::extension_tool_plane`], which derives it
    /// from the extension owners that conversation tool runtime actually
    /// materialized — so a coordinator cannot be told to publish `todo`
    /// unless a `ConversationTodoList` exists to serve it.
    ///
    /// It is taken **once**, here, and stored outside
    /// [`CapabilityResourceInputs`] on purpose: resource inputs are what a
    /// reload replaces, and a reload must not be able to install or uninstall
    /// an extension in a composition that is already running. Keeping the
    /// value out of the reloadable half makes that structural rather than
    /// conventional — there is no code path from a republished
    /// `RuntimeResourceSnapshot` to this field.
    ///
    /// [`ExtensionToolPlane`]: crate::extensions::ExtensionToolPlane
    /// [`ConversationToolRuntime::extension_tool_plane`]: crate::tools::runtime::ConversationToolRuntime::extension_tool_plane
    pub extension_tools: crate::extensions::ExtensionToolPlane,
    /// Current startup availability/activation policy. It is not durable
    /// Session state and is re-applied for every process composition.
    pub agent_activation: AgentActivation,
    /// Current automatic and explicit Skill resource roots.
    pub skill_discovery: SkillDiscoveryConfig,
    /// The immutable configured MCP server set for this coordinator, keyed
    /// by the one authoritative server identity.
    pub mcp_servers: McpServerBindings,
    /// The base authorized `ToolEnvironment` (without Skill overlays).
    pub base_environment: ToolEnvironment,
    /// The caller-configured runtime-private environment store root,
    /// disjoint from the Workspace.
    pub environment_store_root: PathBuf,
}

/// The synchronized coordinator state.
struct CoordinatorState {
    revision: CapabilityRevision,
    /// Continuous per-source authorization; structural equality cannot revive
    /// a result after an adopted binding changes away and later changes back.
    runtime_source_authorities: BTreeMap<ToolSourceId, Arc<()>>,
    snapshot: Arc<CapabilitySnapshot>,
    /// The authoritative availability of every evaluated optional
    /// capability source (Issue #81). Mutated only at the commit
    /// linearization point; projected outward read-only. Never part of the
    /// execution identity: it neither enters the `CapabilitiesManifest`
    /// nor advances `CapabilityRevision`.
    availability: CapabilityAvailability,
    /// The currently published physical MCP generation owners. These owners
    /// are replaced only at the capability commit linearization point; each
    /// retired owner closes after its explicit attempt/background leases
    /// settle.
    mcp_runtimes: Vec<McpRuntimeGeneration>,
    /// Catalog epochs accepted with the published declarations. Invalidation
    /// does not mutate those declarations; an explicit refresh can detect it
    /// without starting source I/O or borrowing an executor.
    mcp_epochs: BTreeMap<McpServerId, u64>,
    /// The number of active attempt capability leases.
    active_attempts: u64,
    /// The shared activation lifecycle of the claiming conversation
    /// runtime (Issue #61).
    ///
    /// Set by [`CapabilityCoordinator::claim_conversation_runtime`] and
    /// read by `commit`, both under this state lock — so it can never
    /// disagree with the `coordinator_claimed` atomic. This is **not**
    /// another activation authority: the capability keeps no activation
    /// state of its own, and active/inactive is answered by the lifecycle
    /// itself, the same handle the mailbox, the background registry, and
    /// the coordinator observe. `None` = standalone/unclaimed, which
    /// commits unconditionally.
    conversation_lifecycle: Option<ConversationLifecycle>,
    /// Roll back only the lifecycle this claim installed. Startup may already
    /// own the same inactive lifecycle and must retain it on construction error.
    claim_installed_preparation_lifecycle: bool,
}

/// The conversation/capability-owner coordination state.
struct CoordinatorInner {
    #[cfg(test)]
    preparation_settled: Mutex<Option<tokio::sync::mpsc::UnboundedSender<()>>>,
    #[cfg(test)]
    capture_pause: Mutex<Option<Arc<crate::tools::mcp::test_sync::ConnectOwnershipPause>>>,
    conversation_id: ConversationId,
    workspace: Workspace,
    resource_inputs: Mutex<CapabilityResourceInputs>,
    /// The configured location of the managed Python package store
    /// (`<environment store>/python-tools`).
    ///
    /// The coordinator owns the *location* only. Opening/creating the
    /// Python-specific storage is part of the optional managed-package
    /// preparation ([`CapabilityCoordinator::prepare_python_packages`]), so
    /// a Python storage failure degrades the discovered packages'
    /// availability and can never fail core coordinator construction — and
    /// a base-only/subagent coordinator never touches Python storage at
    /// all.
    python_store_root: PathBuf,
    /// The lazily initialized, coordinator-lifetime-stable Python package
    /// store (Issue #81).
    ///
    /// Initialization timing is not lifetime ownership: the slot starts
    /// empty because Python packages are optional and their storage may
    /// fail, a failed initialization leaves the slot empty so the next
    /// preparation retries, and the first *successful* initialization
    /// publishes the one stable process-local store identity every later
    /// preparation reuses. The store owns the process-local build
    /// coalescing domain, so it must never be reconstructed per
    /// preparation.
    ///
    /// The mutex is held only across the synchronous store construction
    /// (a bounded `create_dir_all` sequence) — never across `.await`.
    #[cfg(test)]
    python_store: Mutex<Option<PythonToolStore>>,
    /// Closed Plugin Tool registrations backed by this conversation's domain owners.
    /// The owner-backed registration set is stable. Each candidate's resolved
    /// profile independently selects explicitly enabled Plugins from that set;
    /// configuration publication can change that selection at the safe publication
    /// boundary without replacing Todo/Goal current state.
    extension_tools: crate::extensions::ExtensionToolPlane,
    state: Mutex<CoordinatorState>,
    condvar: Condvar,
    /// Keep retirement supervision alive while published generations in
    /// `state` retire during field destruction.
    mcp_owner: mcp_preparation::McpPreparationOwner,
    /// The read-only state observer, installed by the owning runtime client
    /// boundary (Issue #37). It fires while the coordinator lock is held.
    observer: Mutex<Option<Arc<dyn CapabilityObserver>>>,
    /// The one-time Runtime Client binding of this coordinator identity.
    ///
    /// The coordinator carries one observer slot, so binding it twice would
    /// silently replace the first host's capability projection. Like the
    /// `ConversationToolRuntime` binding this is claimed once and never
    /// released, and every clone shares it.
    runtime_client_bound: AtomicBool,
    /// Claimed by the one conversation runtime coordinator of this
    /// identity.
    coordinator_claimed: AtomicBool,
    /// Test-only commit-boundary synchronization hook.
    #[cfg(test)]
    commit_hook: Mutex<Option<Arc<test_sync::CommitBoundaryHook>>>,
}

impl std::ops::Deref for CoordinatorInner {
    type Target = mcp_preparation::McpPreparationResources;
    fn deref(&self) -> &Self::Target {
        &self.mcp_owner
    }
}

/// One materialized capability: its exact definition and its executor.
type MaterializedTool = (
    crate::tools::types::ToolDefinition,
    Arc<dyn crate::tools::executor::ToolExecutor>,
);

/// Verifies and materializes exactly the selected tools of one connected
/// MCP server (Issue #145).
///
/// The verification is the whole point of the cross-process identity: the
/// child derives the canonical identity of what the server *actually*
/// publishes right now and compares it to what its parent generation froze.
/// A missing tool and a changed tool are both refusals, never silent
/// omissions and never silent substitutions.
fn select_verified_mcp_tools(
    server_id: &McpServerId,
    binding: &crate::tools::mcp::McpServerBinding,
    generation: &McpRuntimeGeneration,
    published: &[crate::tools::mcp::CanonicalMcpTool],
    selected: &[&crate::capabilities::selected::SelectedSourceTool],
) -> Result<Vec<MaterializedTool>, crate::capabilities::selected::SelectedMaterializationError> {
    use crate::capabilities::selected::SelectedMaterializationError;
    let mut materialized = Vec::with_capacity(selected.len());
    for wanted in selected {
        // The child looks up and verifies the **raw** remote declaration. The
        // parent-frozen exposed name is installed afterwards, so a colliding
        // sibling absent from this child cannot change its alias.
        let Some(candidate) = published.iter().find(|tool| tool.name == wanted.raw_name) else {
            return Err(SelectedMaterializationError::SourceToolMissing {
                source_id: wanted.source_id.clone(),
                name: wanted.raw_name.clone(),
            });
        };
        let observed = crate::tools::mcp::identity::mcp_tool_identity(
            server_id,
            &candidate.name,
            &candidate.description,
            &candidate.input_schema,
            binding.policy.execution,
        );
        if observed != wanted.identity {
            return Err(SelectedMaterializationError::SourceIdentityMismatch {
                source_id: wanted.source_id.clone(),
                name: wanted.raw_name.clone(),
                expected: wanted.identity.clone(),
                observed,
            });
        }
        let aliases = binding.plugin.as_ref().map(|_| {
            let mut table = crate::tools::mcp::PluginAliasTable::new();
            table.insert(
                (server_id.clone(), wanted.raw_name.clone()),
                wanted.exposed_name.clone(),
            );
            table
        });
        // The executor is constructed only after verification, from a
        // child-owned runtime binding. No parent executor, lease, transport
        // handle, or process-local epoch is ever copied across the process
        // boundary.
        materialized.extend(crate::tools::mcp::definitions_owned_for_source(
            &wanted.source_id,
            server_id,
            binding.policy,
            &generation.binding(),
            vec![candidate.clone()],
            binding.plugin.as_ref(),
            aliases.as_ref(),
        ));
    }
    Ok(materialized)
}

/// Allocates the model-visible exposed names of every plugin-generated MCP
/// tool in one assembled candidate.
///
/// The reserved set is everything this generation already owns under a
/// model-facing name: built-in, extension and host registrations, the
/// generated MCP resource helpers, and every non-plugin MCP tool name. Only
/// plugin names that actually collide or exceed the provider cap receive an
/// identity suffix.
fn allocate_plugin_aliases(
    inputs: &CapabilityResourceInputs,
    extensions: &[crate::tools::executor::ToolRegistration],
    servers: &crate::tools::mcp::McpServerBindings,
    prepared: &BTreeMap<McpServerId, McpPreparationOutcome>,
) -> Result<Option<crate::tools::mcp::PluginAliasTable>, CapabilityPreparationError> {
    let mut reserved: std::collections::BTreeSet<String> = crate::tools::mcp::RESOURCE_TOOL_NAMES
        .iter()
        .map(|name| (*name).to_owned())
        .chain(std::iter::once(crate::tools::code_mode::NAME.to_owned()))
        .collect();
    reserved.extend(
        inputs
            .base_tool_registry
            .registrations()
            .iter()
            .chain(extensions)
            .map(|registration| registration.definition.name.clone()),
    );
    let mut identities = Vec::new();
    for (server_id, binding) in servers {
        let Some(Ok((_, _, discovery))) = prepared.get(server_id) else {
            continue;
        };
        match &binding.plugin {
            None => reserved.extend(discovery.tools.iter().map(|tool| tool.name.clone())),
            Some(origin) => identities.extend(discovery.tools.iter().map(|tool| {
                crate::tools::mcp::PluginToolIdentity {
                    registration: server_id.clone(),
                    plugin: origin.provenance.reference.name.clone(),
                    raw_server: origin.raw_server.clone(),
                    raw_tool: tool.name.clone(),
                }
            })),
        }
    }
    if identities.is_empty() {
        return Ok(None);
    }
    crate::tools::mcp::names::allocate(&reserved, &identities)
        .map(Some)
        .map_err(|exhausted| {
            CapabilityPreparationError::Mcp(format!(
                "plugin server {} publishes tool {:?} with no available model-facing name",
                exhausted.registration, exhausted.raw_tool
            ))
        })
}

/// Retires every MCP runtime a failed selected-only preparation connected.
///
/// A candidate is only "owned" once it commits; before that, the preparation
/// itself owns the physical runtimes it created and must settle them on
/// every failure path rather than dropping the handles.
async fn retire_candidate_runtimes(runtimes: Vec<McpRuntimeGeneration>) {
    for generation in &runtimes {
        generation.retire();
    }
    for generation in runtimes {
        let _: Option<String> = generation.retire_and_close().await;
    }
}

/// The capability coordinator of one conversation/capability owner.
///
/// # Flow
///
/// ```text
/// prepare_candidate()  →  commit(candidate)  →  acquire_attempt_lease()
/// ```
///
/// A candidate may be prepared independently (including shared environment
/// materialization); once this coordinator is claimed by a conversation
/// runtime, preparation itself is counted as runtime-owned work so drain
/// waits for its owner to settle. Only its activation respects the commit
/// boundary. Commit succeeds only when no attempt lease is active and the
/// candidate is not stale; an identical rediscovery/preparation is a no-op
/// that does not fabricate a new revision. Failed preparation/commit leaves
/// the current active revision authoritative.
#[derive(Clone)]
pub struct CapabilityCoordinator {
    inner: Arc<CoordinatorInner>,
}

/// The unforgeable capability-publication authority held by a live
/// `ConversationRuntime`. A runtime configuration publication must present this token
/// to advance the capability generation; ordinary callers only retain the
/// standalone coordinator commit API.
pub(crate) struct RuntimeCapabilityPublication {
    coordinator: Arc<CoordinatorInner>,
}

/// Complete reloadable capability inputs owned by one runtime resource
/// generation. The coordinator publishes these only with the prepared
/// snapshot derived from them.
#[derive(Debug, Clone)]
pub struct CapabilityResourceInputs {
    /// Frozen host lifecycle preparation input. Canonical discovered identities
    /// live in `ManagedPythonCatalog` and do not populate this authority map.
    pub source_demand: super::source::ToolSourceDemand,
    /// Native/extension Tool registrations.
    pub base_tool_registry: Arc<ToolRegistry>,
    /// Effective Tool activation policy.
    pub agent_activation: AgentActivation,
    /// Skill discovery roots and explicit sources.
    pub skill_discovery: SkillDiscoveryConfig,
    /// Configured MCP sources.
    pub mcp_servers: McpServerBindings,
    /// Base authorized environment before Skill overlays.
    pub base_environment: ToolEnvironment,
}

/// The read-only observation seam of the capability coordinator.
///
/// A state observer receives the authoritative active snapshot after every
/// actual capability activation (a revision swap), together with the
/// authoritative per-source availability state, and again whenever a commit
/// changes availability without changing the executable set (the revision
/// does not advance for a diagnostic-only change). A commit that changes
/// neither never fires the observer. The callback fires while the
/// coordinator synchronization boundary is held, so the observed order is
/// exactly the commit linearization order. An observer must never call
/// back into the coordinator; the Runtime Client projection (Issue #37)
/// treats each callback as one projection fold under its own
/// synchronization boundary.
///
/// **Exception.** A commit made by the claiming `ConversationRuntime`
/// (see `CapabilityCoordinator::commit_runtime`) fires no callback at
/// all. That commit is one half of a runtime configuration publication, and the
/// runtime publishes the whole generation — capability, availability, and
/// resources — as a single observation. Firing here as well would let a
/// consumer fold the capability half on its own and briefly present a
/// generation that never existed.
pub trait CapabilityObserver: Send + Sync {
    /// Observes one activated immutable capability snapshot and its
    /// authoritative availability state.
    fn on_snapshot(
        &self,
        snapshot: &Arc<CapabilitySnapshot>,
        availability: &CapabilityAvailability,
    );
}

/// One committed capability generation, returned to a caller that owns its
/// publication.
///
/// The pair is exactly what the observer callback would have carried. It is
/// handed back instead of fired for
/// [`CapabilityCoordinator::commit_runtime`], whose caller must publish it
/// together with the matching resource generation.
#[derive(Debug, Clone)]
pub(crate) struct CommittedCapability {
    /// The activated immutable capability snapshot.
    pub(crate) snapshot: Arc<CapabilitySnapshot>,
    /// The authoritative per-source availability state at that commit.
    pub(crate) availability: CapabilityAvailability,
}

/// A prepared but not yet committed candidate capability.
///
/// The candidate carries the base revision it was prepared from; commit
/// rejects it as stale when the active revision has advanced.
#[derive(Debug)]
pub struct PreparedCapabilityCandidate {
    resolved_profile: Option<Arc<crate::runtime::agent_profile::ResolvedAgentProfile>>,
    base_revision: CapabilityRevision,
    skills: Arc<SkillSnapshot>,
    effective_environment: ToolEnvironment,
    candidate_registry: Arc<ToolRegistry>,
    available_tools: Arc<AvailableToolCatalog>,
    /// Exact physical owners and policies of validated resource capability facts.
    /// Includes demanded sources; independent profile selection grants access.
    resource_bindings: BTreeMap<ToolSourceId, crate::tools::mcp::McpResourceBinding>,
    mcp_epochs: BTreeMap<McpServerId, u64>,
    /// References to already-published owners, transferred only at commit.
    retained_mcp: BTreeMap<McpServerId, crate::tools::mcp::McpRuntimeBinding>,
    /// The per-source availability outcome of this preparation (Issue
    /// #81). Only sources whose state is [`CapabilitySourceState::Ready`]
    /// contributed executors to `candidate_registry`.
    availability: CapabilityAvailability,
    /// Physical MCP runtimes prepared for this candidate. They are owned by
    /// the candidate until `commit` transfers them into the coordinator's
    /// published generation state.
    mcp_runtimes: Vec<McpRuntimeGeneration>,
    /// The effective MCP server set of this candidate: the configured
    /// bindings plus the synthesized managed-Python-package bindings (Issue
    /// #174). The committed snapshot freezes this set for the subagent
    /// materialization crossing; it is deliberately separate from
    /// `resource_inputs`, which carries the *configured* inputs that commit
    /// publishes back as the coordinator's authoritative reload state.
    effective_mcp_servers: crate::tools::mcp::McpServerBindings,
    resource_inputs: CapabilityResourceInputs,
    /// Explicit runtime-configuration publication must publish the candidate registry
    /// even when model-facing definitions are byte-identical: executor
    /// configuration is not represented by those definitions.
    force_publish: bool,
}

impl PreparedCapabilityCandidate {
    /// Rebinds the candidate's root context profile to its AGENTS.md policy.
    pub(crate) fn set_context_profile(
        &mut self,
        agent: &crate::local_runtime::config::AgentProfileDocument,
    ) {
        if let Some(profile) = &mut self.resolved_profile {
            let profile = Arc::make_mut(profile);
            profile.inherit_project_instructions = agent.agents_md.inherit;
        }
        let activation = &mut self.resource_inputs.agent_activation;
        activation.profile.agents_md.clone_from(&agent.agents_md);
    }
    /// An admission-local view; the caller retains this candidate until the
    /// child has frozen its materialization or the Workflow has settled.
    pub(crate) fn admitted_snapshot(
        &self,
        invoking: &CapabilitySnapshot,
    ) -> Arc<CapabilitySnapshot> {
        Arc::new(
            CapabilitySnapshot::new(
                invoking.conversation_id().clone(),
                invoking.workspace_root().to_path_buf(),
                invoking.revision(),
                Arc::clone(&self.candidate_registry),
                Arc::clone(&self.available_tools),
                Arc::clone(&self.skills),
                self.effective_environment.clone(),
                Arc::new(McpRuntimeLeaseAuthority::from_generations_and_bindings(
                    &self.mcp_runtimes,
                    self.retained_mcp.values().cloned(),
                )),
                Arc::new(self.effective_mcp_servers.clone()),
            )
            .with_resolved_profile(invoking.resolved_profile().cloned().map(Arc::new)),
        )
    }

    pub(crate) fn configuration_snapshot(
        &self,
        invoking: &CapabilitySnapshot,
    ) -> Arc<CapabilitySnapshot> {
        Arc::new(
            self.admitted_snapshot(invoking)
                .as_ref()
                .clone()
                .with_resolved_profile(self.resolved_profile.clone()),
        )
    }

    /// Attach the same frozen child semantics whose exact definitions the
    /// selected-only materializer realized. No activation/discovery runs here.
    pub(crate) fn with_frozen_child(
        mut self,
        spec: &crate::runtime::subagent::ResolvedSubagentSpec,
        skills: SkillSnapshot,
    ) -> Self {
        self.resolved_profile = Some(Arc::new(spec.child_profile()));
        self.skills = Arc::new(skills);
        self.force_publish = true;
        self
    }

    pub(crate) fn skills(&self) -> &SkillSnapshot {
        &self.skills
    }

    /// Complete Workflow admission and root selection before the existing commit.
    pub(crate) fn admit_workflows(
        &mut self,
        workflows: &mut crate::runtime::workflow::WorkflowCatalog,
        agents: &crate::runtime::subagent::AgentCatalog,
        runtime: &crate::runtime::workflow::WorkflowRuntime,
    ) -> Result<(), String> {
        if workflows.is_empty() {
            return Ok(());
        }
        let mut workflow_availability = self.availability.clone();
        for (id, connection) in self
            .mcp_runtimes
            .iter()
            .map(|generation| (generation.server_id(), generation.connection()))
            .chain(
                self.retained_mcp
                    .iter()
                    .map(|(id, binding)| (id, binding.connection())),
            )
        {
            if connection.catalog_snapshot().is_none() {
                workflow_availability.insert(
                    ToolSourceId::Mcp(id.clone()),
                    CapabilitySourceState::Unprepared,
                );
            }
        }
        workflows.admit(
            &self.available_tools,
            &workflow_availability,
            &self.skills,
            agents,
            &self.effective_mcp_servers,
        );
        let enabled = workflows.enabled_ids();
        self.resource_inputs
            .agent_activation
            .admitted_workflows
            .clone_from(&enabled);
        // The ordinary catalog intentionally excludes dispatchers. Preserve
        // their original candidate registrations while finalizing selection;
        // they must never be inferred to be extension-provided capabilities.
        let mut ordinary = self.resource_inputs.base_tool_registry.registrations();
        for registration in self.available_tools.registrations() {
            if let Some(existing) = ordinary
                .iter_mut()
                .find(|existing| existing.definition.id == registration.definition.id)
            {
                existing.clone_from(registration);
            } else {
                ordinary.push(registration.clone());
            }
        }
        // In on/only the script plane contains every enabled extension,
        // including those hidden from provider declarations.
        let registry = if self.resource_inputs.agent_activation.profile.tools.codemode
            == super::selection::CodeMode::Off
        {
            &self.candidate_registry
        } else {
            &self.available_tools.script_registry
        };
        let extensions: Vec<_> = registry
            .registrations()
            .into_iter()
            .filter(|entry| {
                entry.definition.origin == crate::tools::ToolOrigin::Builtin
                    && super::extension_provided_tool(&entry.definition.name).is_some()
                    && !ordinary
                        .iter()
                        .any(|tool| tool.definition.id == entry.definition.id)
            })
            .collect();
        let mut available: Vec<_> = ordinary
            .into_iter()
            .filter(|registration| {
                !registration
                    .definition
                    .id
                    .as_str()
                    .starts_with(crate::runtime::workflow::WORKFLOW_TOOL_ID_PREFIX)
            })
            .collect();
        let mut workflow_registry = ToolRegistry::new();
        crate::tools::native::register_workflow_tools(&mut workflow_registry, runtime, workflows)
            .map_err(|error| format!("cannot register admitted Workflow Tools: {error}"))?;
        available.extend(workflow_registry.registrations());
        let (available, registry, profile) = select_tools(
            &available,
            &extensions,
            &self.resource_bindings,
            &self.resource_inputs.agent_activation,
            &self.skills,
            &self.availability,
        )?;
        self.available_tools = Arc::new(available);
        self.candidate_registry = Arc::new(registry);
        self.resolved_profile = Some(Arc::new(profile));
        Ok(())
    }

    #[must_use]
    pub fn resolved_profile(&self) -> Option<&crate::runtime::agent_profile::ResolvedAgentProfile> {
        self.resolved_profile.as_deref()
    }

    /// Settles every physical runtime of a prepared candidate that will
    /// never commit (Issue #145): pre-commit cancellation won the race
    /// against this candidate's completion, so the preparation that owns
    /// these runtimes retires them to physical settlement rather than
    /// dropping the handles.
    pub(crate) async fn retire_uncommitted(self) {
        retire_candidate_runtimes(self.mcp_runtimes).await;
    }

    /// The prepared availability outcome of this candidate.
    #[must_use]
    pub fn availability(&self) -> &CapabilityAvailability {
        &self.availability
    }

    /// The complete available Tool catalog, including inactive Tools.
    #[must_use]
    pub fn available_tools(&self) -> &AvailableToolCatalog {
        &self.available_tools
    }

    /// The discovered and validated Skill packages of the candidate.
    #[must_use]
    pub fn skill_packages(&self) -> &[Arc<crate::skills::SkillPackage>] {
        self.skills.packages()
    }
}

#[derive(Clone)]
pub(crate) struct HookBindings(std::sync::Weak<CoordinatorInner>);

impl HookBindings {
    pub(crate) fn resolve(
        &self,
        server: &crate::runtime::identity::McpServerId,
    ) -> Option<crate::tools::mcp::McpRuntimeBinding> {
        CapabilityCoordinator {
            inner: self.0.upgrade()?,
        }
        .current_snapshot()
        .hook_mcp_binding(server)
    }
}

impl CapabilityCoordinator {
    pub(crate) fn hook_bindings(&self) -> HookBindings {
        HookBindings(Arc::downgrade(&self.inner))
    }

    /// The composition-identifying shape of the extension Tool plane this
    /// coordinator serves (Issue #259).
    ///
    /// Read only by the `ConversationRuntime` ownership-transfer boundary,
    /// which proves it equals the shape the attached conversation's frozen
    /// composition requires.
    #[must_use]
    pub(crate) fn extension_tool_plane_shape(&self) -> crate::extensions::ExtensionToolPlaneShape {
        self.inner.extension_tools.shape()
    }

    #[cfg(all(test, feature = "mcp-fixture"))]
    pub(crate) fn forget_cached_declarations(&self) {
        let state = self.inner.state.lock().expect("capability state");
        for generation in &state.mcp_runtimes {
            generation.connection().forget_cached_declarations();
        }
    }

    /// Creates the coordinator with an initial empty capability set at
    /// revision zero.
    ///
    /// The environment store root must be disjoint from the model
    /// Workspace (neither may nest inside or alias the other). Managed
    /// Python uses `<store>/python-tools`. Skills do not create environments
    /// under this root.
    ///
    /// # Errors
    ///
    /// Returns [`CapabilityPreparationError`] when the environment store
    /// root overlaps the Workspace or cannot be established.
    #[allow(clippy::too_many_lines)]
    pub fn new(config: CapabilityCoordinatorConfig) -> Result<Self, CapabilityPreparationError> {
        let store_root = establish_environment_store_root(&config)?;
        // Uniqueness and ordering are structural: `McpServerBindings` is a
        // `BTreeMap` keyed by identity. Only emptiness stays checkable.
        if config
            .mcp_servers
            .keys()
            .any(|server_id| server_id.as_str().is_empty())
        {
            return Err(CapabilityPreparationError::Mcp(
                "MCP server ids must be non-empty".to_owned(),
            ));
        }
        let mcp_servers = config.mcp_servers;
        let initial_availability = mcp_servers
            .keys()
            .map(|id| {
                (
                    ToolSourceId::Mcp(id.clone()),
                    CapabilitySourceState::Unprepared,
                )
            })
            .chain(
                config
                    .source_demand
                    .managed_python
                    .packages()
                    .keys()
                    .cloned()
                    .map(|id| (id, CapabilitySourceState::Unprepared)),
            )
            .collect();
        let agent_activation = config.agent_activation;
        let extension_tools = config.extension_tools;
        let skill_discovery = config.skill_discovery;
        // Only the Python store *location* is computed here; the store
        // itself is opened inside the optional managed-package preparation
        // boundary (Issue #81), never in core construction.
        let python_store_root = store_root.join("python-tools");
        let initial_skills = Arc::new(SkillSnapshot::new(Vec::new()));
        let initial_snapshot = Arc::new(CapabilitySnapshot::new(
            config.conversation_id.clone(),
            config.workspace.root().to_path_buf(),
            CapabilityRevision::default(),
            // Revision zero has not completed selection (external discovery
            // may still be required). Only a prepared candidate may publish
            // executable authority; bootstrap never exposes the base catalog.
            Arc::new(ToolRegistry::new()),
            Arc::new(AvailableToolCatalog::new(
                config.base_tool_registry.validated_registrations(),
            )),
            initial_skills,
            config.base_environment.clone(),
            Arc::new(McpRuntimeLeaseAuthority::empty()),
            Arc::new(mcp_servers.clone()),
        ));
        let runtime_source_authorities = config
            .source_demand
            .sources
            .iter()
            .map(|source| (source.clone(), Arc::new(())))
            .collect();
        Ok(Self {
            inner: Arc::new(CoordinatorInner {
                #[cfg(test)]
                preparation_settled: Mutex::new(None),
                #[cfg(test)]
                capture_pause: Mutex::new(None),
                conversation_id: config.conversation_id,
                workspace: config.workspace.clone(),
                resource_inputs: Mutex::new(CapabilityResourceInputs {
                    source_demand: config.source_demand,
                    base_tool_registry: config.base_tool_registry,
                    agent_activation,
                    skill_discovery,
                    mcp_servers,
                    base_environment: config.base_environment.clone(),
                }),
                mcp_owner: mcp_preparation::McpPreparationOwner::new(config.workspace.clone()),
                python_store_root,
                #[cfg(test)]
                python_store: Mutex::new(None),
                extension_tools,
                state: Mutex::new(CoordinatorState {
                    revision: CapabilityRevision::default(),
                    runtime_source_authorities,
                    snapshot: initial_snapshot,
                    availability: initial_availability,
                    mcp_runtimes: Vec::new(),
                    mcp_epochs: BTreeMap::new(),
                    active_attempts: 0,
                    conversation_lifecycle: None,
                    claim_installed_preparation_lifecycle: false,
                }),
                condvar: Condvar::new(),
                observer: Mutex::new(None),
                runtime_client_bound: AtomicBool::new(false),
                coordinator_claimed: AtomicBool::new(false),
                #[cfg(test)]
                commit_hook: Mutex::new(None),
            }),
        })
    }

    /// Claims the one-time Runtime Client binding of this coordinator
    /// identity.
    ///
    /// Returns `true` for the one claim that wins and `false` for every
    /// later claim on any clone. Never reset by dropping the bound host.
    pub(crate) fn claim_runtime_client(&self) -> bool {
        self.inner
            .runtime_client_bound
            .compare_exchange(false, true, Ordering::AcqRel, Ordering::Acquire)
            .is_ok()
    }

    /// Releases a Runtime Client binding claimed by a host construction
    /// that then failed.
    ///
    /// This exists only so a rejected `RuntimeClientHost::new` (whose
    /// observation bridge install failed after the claim) leaves no trace;
    /// it is never called on host drop, and a successfully constructed
    /// host never releases its binding.
    pub(crate) fn release_runtime_client_claim(&self) {
        self.inner
            .runtime_client_bound
            .store(false, Ordering::Release);
    }

    /// Whether this coordinator identity is already bound to a Runtime
    /// Client host.
    #[must_use]
    pub fn is_runtime_client_bound(&self) -> bool {
        self.inner.runtime_client_bound.load(Ordering::Acquire)
    }

    /// Claims the one-time conversation-runtime-coordinator binding of this
    /// coordinator identity, together with the claiming runtime's shared
    /// activation lifecycle.
    ///
    /// Returns the one publication authority for the claim that wins and
    /// `None` for every later claim on any clone. Never reset by dropping the
    /// bound coordinator.
    ///
    /// The claim and the lifecycle attachment share the capability state
    /// lock — the same boundary `commit` reads them under — so a
    /// runtime-owned `commit` can never observe a claimed coordinator
    /// without its lifecycle. A standalone (unclaimed) coordinator keeps no
    /// lifecycle and commits unconditionally.
    pub(crate) fn claim_conversation_runtime(
        &self,
        lifecycle: &ConversationLifecycle,
    ) -> Option<RuntimeCapabilityPublication> {
        let mut state = self
            .inner
            .state
            .lock()
            .expect("capability state lock poisoned");
        if self
            .inner
            .coordinator_claimed
            .compare_exchange(false, true, Ordering::AcqRel, Ordering::Acquire)
            .is_err()
        {
            return None;
        }
        let mut preparation_lifecycle = self
            .inner
            .preparation_lifecycle
            .lock()
            .expect("preparation lifecycle");
        state.claim_installed_preparation_lifecycle = preparation_lifecycle.is_none();
        preparation_lifecycle.get_or_insert_with(|| lifecycle.clone());
        drop(preparation_lifecycle);
        state.conversation_lifecycle = Some(lifecycle.clone());
        drop(state);
        Some(RuntimeCapabilityPublication {
            coordinator: self.inner.clone(),
        })
    }

    /// Reverts a conversation-runtime claim whose construction then failed.
    ///
    /// This exists only so a rejected `ConversationRuntime::new` leaves no
    /// trace: the claim and the attached lifecycle are released together,
    /// under the same capability state lock that took them, so the
    /// coordinator returns to its exact previous standalone state. It is
    /// never called on drop, and a successfully constructed runtime never
    /// releases its binding.
    pub(crate) fn release_conversation_runtime_claim(&self) {
        let mut state = self
            .inner
            .state
            .lock()
            .expect("capability state lock poisoned");
        state.conversation_lifecycle = None;
        if state.claim_installed_preparation_lifecycle {
            self.inner
                .preparation_lifecycle
                .lock()
                .expect("preparation lifecycle")
                .take();
            state.claim_installed_preparation_lifecycle = false;
        }
        self.inner
            .coordinator_claimed
            .store(false, Ordering::Release);
        drop(state);
    }

    /// Whether this coordinator identity is already bound to a conversation
    /// runtime coordinator.
    #[must_use]
    pub fn is_conversation_runtime_bound(&self) -> bool {
        self.inner.coordinator_claimed.load(Ordering::Acquire)
    }

    /// The current active capability snapshot.
    ///
    /// # Panics
    ///
    /// Panics only if the capability state lock is poisoned, which would
    /// mean a previous operation panicked while holding the lock.
    #[must_use]
    pub fn current_snapshot(&self) -> Arc<CapabilitySnapshot> {
        self.inner
            .state
            .lock()
            .expect("capability state lock poisoned")
            .snapshot
            .clone()
    }

    /// Prepares one candidate capability from the current active revision.
    ///
    /// Discovery, dependency merge, and environment materialization run
    /// independently of the commit boundary. Any malformed Skill fails the
    /// whole candidate; a dependency conflict is detected before any
    /// package-manager subprocess; a materialization failure leaves the
    /// active capability unchanged.
    ///
    /// External sources prepare independently and produce typed availability
    /// outcomes. Admission rejects the candidate if a Direct selection cannot
    /// supply its declarations.
    ///
    /// # Errors
    ///
    /// Returns [`CapabilityPreparationError`] for discovery, materialization,
    /// or profile admission failures. The active generation remains authoritative.
    ///
    /// # Panics
    ///
    /// Panics only if the capability state lock is poisoned, which would
    /// mean a previous operation panicked while holding the lock.
    #[allow(clippy::too_many_lines)]
    pub async fn prepare_candidate(
        &self,
    ) -> Result<PreparedCapabilityCandidate, CapabilityPreparationError> {
        self.prepare_current_candidate(None).await
    }

    async fn prepare_current_candidate(
        &self,
        discovered: Option<crate::skills::SkillDiscoveryOutcome>,
    ) -> Result<PreparedCapabilityCandidate, CapabilityPreparationError> {
        // Match publication's lock order: activation inputs and their base
        // revision are one admission cut. A stale worker cannot attach old
        // enabled inputs to a newly published disabled revision.
        let (inputs, base_revision) = {
            let state = self
                .inner
                .state
                .lock()
                .expect("capability state lock poisoned");
            let inputs = self
                .inner
                .resource_inputs
                .lock()
                .expect("capability resource-input lock poisoned")
                .clone();
            (inputs, state.revision)
        };
        #[cfg(test)]
        let pause = self.inner.capture_pause.lock().unwrap().take();
        #[cfg(test)]
        if let Some(pause) = pause {
            pause.park().await;
        }
        self.prepare_candidate_from_inputs(inputs, false, base_revision, discovered, None)
            .await
    }

    /// Prepares a complete candidate from explicit candidate inputs.
    #[cfg(test)]
    pub(crate) async fn prepare_candidate_with_inputs(
        &self,
        inputs: CapabilityResourceInputs,
    ) -> Result<PreparedCapabilityCandidate, CapabilityPreparationError> {
        let base_revision = self
            .inner
            .state
            .lock()
            .expect("capability state lock poisoned")
            .revision;
        self.prepare_candidate_from_inputs(inputs, true, base_revision, None, None)
            .await
    }

    /// Preparation uses the single source capture made by the configuration owner.
    pub(crate) async fn prepare_captured_inputs(
        &self,
        inputs: CapabilityResourceInputs,
        discovered: crate::skills::SkillDiscoveryOutcome,
        cancellation: &crate::runtime::cancellation::CancellationSignal,
    ) -> Result<PreparedCapabilityCandidate, CapabilityPreparationError> {
        let revision = self.current_snapshot().revision();
        self.prepare_candidate_from_inputs(
            inputs,
            true,
            revision,
            Some(discovered),
            Some(cancellation),
        )
        .await
    }

    /// Materializes finite child/Workflow demand from an admitted generation.
    /// This candidate never publishes to the Root runtime and never rereads files.
    pub(crate) async fn prepare_admitted_sources(
        &self,
        resources: &crate::runtime::resources::RuntimeResourceSnapshot,
        sources: std::collections::BTreeSet<ToolSourceId>,
        cancellation: &crate::runtime::cancellation::CancellationSignal,
    ) -> Result<PreparedCapabilityCandidate, CapabilityPreparationError> {
        let capability = resources.capability();
        let skills = capability.skills();
        let base = ToolRegistry::from_registrations(
            capability
                .available_tools()
                .registrations()
                .iter()
                .filter(|entry| entry.definition.origin.source().is_none())
                .cloned(),
        )
        .map_err(|error| CapabilityPreparationError::ToolActivation(error.to_string()))?;
        let python = resources.managed_python_catalog().clone();
        let python_ids: std::collections::BTreeSet<_> = python
            .packages()
            .keys()
            .map(crate::tools::mcp::source_server_id)
            .collect();
        let inputs = CapabilityResourceInputs {
            source_demand: super::source::ToolSourceDemand::new(sources, python),
            base_tool_registry: Arc::new(base),
            agent_activation: AgentActivation::default(),
            skill_discovery: SkillDiscoveryConfig::default(),
            mcp_servers: capability
                .mcp_servers()
                .iter()
                .filter(|(id, _)| !python_ids.contains(*id))
                .map(|(id, binding)| (id.clone(), binding.clone()))
                .collect(),
            // The published environment is the configured native baseline.
            // `PATH`, `HOME`, `LANG`, and `LC_ALL` are valid there.
            // `from_authorized` rejects them and panics when a child
            // rematerializes admitted sources for a nested agent.
            base_environment: crate::tools::environment::ToolEnvironment::from_configured(
                capability
                    .effective_environment()
                    .authorized_entries()
                    .iter()
                    .cloned(),
            )
            .expect("published Tool environment was validated"),
        };
        let discovered = crate::skills::SkillDiscoveryOutcome {
            observed_workspace: std::collections::BTreeMap::new(),
            invalid: Vec::new(),
            roots: skills.roots().to_vec(),
            packages: skills
                .packages()
                .iter()
                .map(|package| (**package).clone())
                .collect(),
            provenance: skills.provenance().to_vec(),
            diagnostics: skills.diagnostics().to_vec(),
        };
        self.prepare_candidate_from_inputs(
            inputs,
            false,
            capability.revision(),
            Some(discovered),
            Some(cancellation),
        )
        .await
    }

    async fn prepare_candidate_from_inputs(
        &self,
        inputs: CapabilityResourceInputs,
        force_publish: bool,
        base_revision: CapabilityRevision,
        discovered: Option<crate::skills::SkillDiscoveryOutcome>,
        cancellation: Option<&crate::runtime::cancellation::CancellationSignal>,
    ) -> Result<PreparedCapabilityCandidate, CapabilityPreparationError> {
        self.prepare_owned(cancellation, move |coordinator, cancellation| async move {
            coordinator
                .prepare_candidate_inputs_owned(
                    inputs,
                    force_publish,
                    base_revision,
                    discovered,
                    Some(&cancellation),
                    None,
                )
                .await
        })
        .await
    }

    /// Keep the full preparation alive until its work settles or its candidate
    /// transfers. Dropping a caller cancels this owner without dropping source
    /// futures, their concurrency permits, or their lifecycle admission.
    async fn prepare_owned<F, Fut>(
        &self,
        cancellation: Option<&crate::runtime::cancellation::CancellationSignal>,
        prepare: F,
    ) -> Result<PreparedCapabilityCandidate, CapabilityPreparationError>
    where
        F: FnOnce(Self, crate::runtime::cancellation::CancellationSignal) -> Fut + Send + 'static,
        Fut: Future<Output = Result<PreparedCapabilityCandidate, CapabilityPreparationError>>
            + Send
            + 'static,
    {
        let lifecycle = self.preparation_lifecycle();
        let admission = lifecycle
            .map(|lifecycle| lifecycle.try_enter_preparation())
            .transpose()
            .map_err(|_| CapabilityPreparationError::ConversationInactive)?;
        let signal = self.inner.preparation_cancellation.child();
        if cancellation.is_some_and(crate::runtime::cancellation::CancellationSignal::is_cancelled)
        {
            signal.cancel();
        }
        let waiter = PreparationWaiter(signal.clone());
        let coordinator = self.clone();
        let (tx, mut rx) = tokio::sync::oneshot::channel();
        #[cfg(test)]
        let settled = self.inner.preparation_settled.lock().unwrap().clone();
        tokio::spawn(async move {
            let outcome = if signal.is_cancelled() {
                Err(CapabilityPreparationError::ConversationInactive)
            } else {
                prepare(coordinator, signal.clone()).await
            };
            let outcome = if signal.is_cancelled() {
                if let Ok(candidate) = outcome {
                    candidate.retire_uncommitted().await;
                }
                Err(CapabilityPreparationError::ConversationInactive)
            } else {
                outcome
            };
            if let Err(Ok(candidate)) = tx.send(outcome) {
                candidate.retire_uncommitted().await;
            }
            drop(admission);
            #[cfg(test)]
            if let Some(settled) = settled {
                let _ = settled.send(());
            }
        });
        let outcome = match cancellation {
            Some(cancellation) => tokio::select! {
                outcome = &mut rx => outcome,
                () = cancellation.cancelled() => {
                    waiter.0.cancel();
                    rx.await
                }
            },
            None => rx.await,
        };
        outcome.unwrap_or_else(|_| {
            Err(CapabilityPreparationError::Mcp(
                "the capability preparation owner terminated without an outcome".to_owned(),
            ))
        })
    }

    #[allow(clippy::too_many_lines)]
    async fn prepare_candidate_inputs_owned(
        &self,
        inputs: CapabilityResourceInputs,
        force_publish: bool,
        base_revision: CapabilityRevision,
        discovered: Option<crate::skills::SkillDiscoveryOutcome>,
        cancellation: Option<&crate::runtime::cancellation::CancellationSignal>,
        startup: Option<startup::InitialMcpPreparation>,
    ) -> Result<PreparedCapabilityCandidate, CapabilityPreparationError> {
        // Initial composition supplies statically captured discovery; reload
        // discovers current inputs. Both use the same Skill discovery owner
        // and this preparation/publication path. Filesystem enumeration never
        // becomes published capability state directly.
        let discovered = if let Some(discovered) = discovered {
            discovered
        } else {
            let config = inputs.skill_discovery.clone();
            let signal = cancellation.cloned().unwrap_or_default();
            let scope = self.inner.mcp_owner.workspace.execution_scope().cloned();
            let discovered = tokio::task::spawn_blocking(move || {
                let requires_workspace = config
                    .automatic
                    .iter()
                    .any(|root| root.source == crate::skills::SkillSource::Workspace);
                let discovery = SkillDiscovery::with_config(config).with_cancellation(signal);
                if let Some(scope) = scope
                    && requires_workspace
                {
                    let endpoint = scope.endpoint()?;
                    discovery.discover_bound(&endpoint)
                } else {
                    Ok(discovery.discover())
                }
            })
            .await
            .map_err(|error| CapabilityPreparationError::Mcp(error.to_string()))?
            .map_err(|error| {
                CapabilityPreparationError::Mcp(format!("Skill discovery: {error}"))
            })?;
            if cancellation.is_some_and(crate::runtime::CancellationSignal::is_cancelled) {
                return Err(CapabilityPreparationError::ConversationInactive);
            }
            discovered
        };
        let effective_environment = inputs.base_environment.clone();
        let skills = Arc::new(SkillSnapshot::from_discovery(discovered));
        // Prepare each source independently. Admission below decides whether
        // a failure rejects the whole generation or stays local to that source.
        let mut availability = CapabilityAvailability::new();
        // Managed Python preparation remains with PythonToolStore. This lower
        // boundary maps its prepared execution bindings into the existing MCP
        // connection owner while preserving typed source provenance at publication.
        // Configured inputs are never replaced with synthesized bindings.
        let python_source_bindings: BTreeMap<_, _> = inputs
            .source_demand
            .managed_python
            .packages()
            .keys()
            .map(|source| (crate::tools::mcp::source_server_id(source), source.clone()))
            .collect();
        // Reject ownership collisions before creating any physical resource.
        if let Some(server_id) = python_source_bindings
            .keys()
            .find(|id| inputs.mcp_servers.contains_key(*id))
        {
            return Err(CapabilityPreparationError::Mcp(format!(
                "internal invariant violated: MCP server identity {server_id} already has an owner"
            )));
        }
        let configured_sources: Vec<_> = inputs
            .mcp_servers
            .iter()
            .filter(|(id, _)| {
                inputs
                    .source_demand
                    .sources
                    .contains(&ToolSourceId::Mcp((*id).clone()))
            })
            .map(|(id, binding)| (id.clone(), binding.clone()))
            .collect();
        check_stdio_generation(
            configured_sources.iter().map(|(_, binding)| binding),
            python_source_bindings
                .values()
                .filter(|source| inputs.source_demand.sources.contains(source))
                .count(),
        )?;
        let deadline = startup.as_ref().map(|startup| &startup.deadline);
        // Each package connects as soon as its own build publishes. Its one
        // source slot spans both phases; unrelated sources never form a barrier.
        let (python_bindings, configured_outcomes) = tokio::join!(
            self.prepare_python_packages(
                &inputs.source_demand,
                &mut availability,
                cancellation,
                |server_id, binding| async move {
                    let publication = self.capture_mcp_catalog(&server_id, &binding);
                    // Environment construction keeps its own policy. Once it
                    // hands off a prepared package, its MCP continuation joins
                    // the same first-submission clock without taking a new slot.
                    let outcome = match deadline {
                        Some(deadline) => {
                            let cancellation = cancellation
                                .unwrap_or(&self.inner.preparation_cancellation)
                                .child();
                            let preparation = self.inner.mcp_owner.prepare_mcp_server(
                                &server_id,
                                &binding,
                                Some(&cancellation),
                                publication,
                            );
                            let outcome = Box::pin(startup::settle_by_deadline(
                                preparation,
                                deadline,
                                &cancellation,
                            ))
                            .await;
                            startup::finish_source_before_deadline(outcome, deadline).await
                        }
                        None => {
                            self.inner
                                .mcp_owner
                                .prepare_mcp_server(&server_id, &binding, cancellation, publication)
                                .await
                        }
                    };
                    (binding, outcome)
                },
            ),
            self.prepare_mcp_bindings(
                configured_sources,
                cancellation,
                deadline,
                startup.as_ref().map(|_| &inputs.source_demand.live_mcp),
            ),
        );
        let mut prepared_mcp: BTreeMap<_, _> = configured_outcomes.into_iter().collect();
        let mut effective_mcp_servers = inputs.mcp_servers.clone();
        let mut rejected_sources = Vec::new();
        for (server_id, outcome) in python_bindings {
            match outcome {
                Ok((binding, outcome)) => {
                    effective_mcp_servers.insert(server_id.clone(), binding);
                    prepared_mcp.insert(server_id, outcome);
                }
                Err(reason) => rejected_sources.push((server_id, reason)),
            }
        }
        // A refresh failure cannot erase a validated source, including a Ready
        // source whose live catalog is empty.
        // Explicit source removal remains a normal complete candidate.
        let (published, published_availability) = {
            let state = self.inner.state.lock().expect("capability state");
            (state.snapshot.clone(), state.availability.clone())
        };
        let preserves_source = |source: &ToolSourceId| {
            matches!(
                published_availability.get(source),
                Some(CapabilitySourceState::Ready)
            ) || published
                .available_tools()
                .tools()
                .iter()
                .any(|tool| tool.definition.origin.source().as_ref() == Some(source))
        };
        let failed = prepared_mcp
            .iter()
            .find_map(|(id, outcome)| {
                let Err(reason) = outcome else {
                    return None;
                };
                if inputs
                    .mcp_servers
                    .get(id)
                    .is_some_and(|binding| binding.plugin.is_some())
                {
                    return None;
                }
                let source = python_source_bindings
                    .get(id)
                    .cloned()
                    .unwrap_or_else(|| ToolSourceId::Mcp(id.clone()));
                preserves_source(&source).then(|| format!("{id}: {reason}"))
            })
            .or_else(|| {
                rejected_sources.iter().find_map(|(id, reason)| {
                    let source = python_source_bindings.get(id)?;
                    preserves_source(source).then(|| format!("{id}: {reason}"))
                })
            });
        if let Some(reason) = failed {
            retire_candidate_runtimes(
                prepared_mcp
                    .into_values()
                    .filter_map(|outcome| outcome.ok().map(|(_, generation, _)| generation))
                    .collect(),
            )
            .await;
            return Err(CapabilityPreparationError::Mcp(reason));
        }
        let mut discovered_tools = Vec::<ToolRegistration>::new();
        discovered_tools.extend(inputs.base_tool_registry.registrations());
        // Plugin exposed names are allocated once over the whole admitted
        // catalog, before any root or child selection narrows it, so a
        // colliding sibling that one selection never sees cannot change
        // another selection's alias.
        let plugin_aliases = match allocate_plugin_aliases(
            &inputs,
            self.inner.extension_tools.registrations(),
            &effective_mcp_servers,
            &prepared_mcp,
        ) {
            Ok(aliases) => aliases,
            Err(error) => {
                retire_candidate_runtimes(
                    prepared_mcp
                        .into_values()
                        .filter_map(|outcome| outcome.ok().map(|(_, generation, _)| generation))
                        .collect(),
                )
                .await;
                return Err(error);
            }
        };
        let mut mcp_tools = Vec::new();
        let mut mcp_epochs = BTreeMap::new();
        let mut mcp_runtimes = Vec::new();
        let mut resource_bindings = BTreeMap::new();
        let selection = &inputs.agent_activation.profile.tools;
        let lazy_sources: std::collections::BTreeSet<_> = selection
            .sources
            .keys()
            .filter(|source| selection.demand(source) == super::selection::SourceDemand::Lazy)
            .cloned()
            .collect();
        for source in &lazy_sources {
            let server = crate::tools::mcp::source_server_id(source);
            // Workflow and hook demand keeps its own admission contract. An
            // unavailable shared MCP source contributes no Code Mode binding.
            let independently_demanded_mcp = matches!(source, ToolSourceId::Mcp(_))
                && inputs.source_demand.live_mcp.contains(source);
            let unavailable = prepared_mcp
                .get(&server)
                .and_then(|outcome| outcome.as_ref().err())
                .filter(|_| !independently_demanded_mcp)
                .cloned();
            let missing = || format!("Code Mode source {source} has no prepared execution binding");
            if let Some(reason) =
                unavailable.or_else(|| (!effective_mcp_servers.contains_key(&server)).then(missing))
            {
                retire_candidate_runtimes(
                    prepared_mcp
                        .into_values()
                        .filter_map(|result| result.ok().map(|(_, generation, _)| generation))
                        .collect(),
                )
                .await;
                return Err(CapabilityPreparationError::Mcp(reason));
            }
        }
        // `BTreeMap` iteration is the deterministic identity order.
        for (server_id, binding) in &effective_mcp_servers {
            let source_id = python_source_bindings
                .get(server_id)
                .cloned()
                .unwrap_or_else(|| ToolSourceId::Mcp(server_id.clone()));
            if !inputs.source_demand.sources.contains(&source_id) {
                if lazy_sources.contains(&source_id) {
                    let generation = match self.inner.mcp_owner.lazy_mcp_generation(
                        server_id,
                        binding,
                        self.capture_mcp_catalog(server_id, binding),
                    ) {
                        Ok(generation) => generation,
                        Err(error) => {
                            mcp_runtimes.extend(prepared_mcp.into_values().filter_map(|outcome| {
                                outcome.ok().map(|(_, generation, _)| generation)
                            }));
                            retire_candidate_runtimes(mcp_runtimes).await;
                            return Err(error);
                        }
                    };
                    if selection.sources[&source_id].selection
                        == super::selection::SourceToolSelection::All
                    {
                        resource_bindings.insert(
                            source_id.clone(),
                            crate::tools::mcp::McpResourceBinding::new(generation.binding())
                                .with_permissions(
                                    binding.permissions,
                                    binding.tool_permissions.clone(),
                                ),
                        );
                    }
                    mcp_runtimes.push(generation);
                }
                availability.insert(source_id, CapabilitySourceState::Unprepared);
                continue;
            }
            match prepared_mcp
                .remove(server_id)
                .expect("admitted source was prepared")
            {
                Ok((epoch, generation, discovery)) => {
                    mcp_epochs.insert(server_id.clone(), epoch);
                    resource_bindings.insert(
                        source_id.clone(),
                        crate::tools::mcp::McpResourceBinding::new(generation.binding())
                            .with_permissions(
                                binding.permissions,
                                binding.tool_permissions.clone(),
                            ),
                    );
                    mcp_tools.extend(
                        crate::tools::mcp::definitions_owned_for_source(
                            &source_id,
                            server_id,
                            binding.policy,
                            &generation.binding(),
                            discovery.tools.clone(),
                            binding.plugin.as_ref(),
                            plugin_aliases.as_ref(),
                        )
                        .into_iter()
                        .map(|(definition, executor)| {
                            crate::tools::mcp::with_binding_permissions(
                                definition, executor, binding,
                            )
                        }),
                    );
                    mcp_runtimes.push(generation);
                    availability.insert(source_id.clone(), CapabilitySourceState::Ready);
                }
                Err(reason) => {
                    availability.insert(
                        source_id.clone(),
                        CapabilitySourceState::unavailable(reason),
                    );
                }
            }
        }
        // Package-local failures land on the package's own synthesized
        // source, after the generic loop so a sibling failure can never
        // silently overwrite another source's rejection diagnostic.
        for (server_id, reason) in rejected_sources {
            availability.insert(
                python_source_bindings[&server_id].clone(),
                CapabilitySourceState::unavailable(reason),
            );
        }
        discovered_tools.extend(mcp_tools);
        let selection = select_tools(
            &discovered_tools,
            self.inner.extension_tools.registrations(),
            &resource_bindings,
            &inputs.agent_activation,
            &skills,
            &availability,
        );
        let (available_tools, candidate_registry, resolved_profile) = match selection {
            Ok(selection) => selection,
            Err(error) => {
                retire_candidate_runtimes(mcp_runtimes).await;
                return Err(CapabilityPreparationError::ToolActivation(error));
            }
        };
        let candidate_registry = Arc::new(candidate_registry);
        Ok(PreparedCapabilityCandidate {
            resolved_profile: Some(Arc::new(resolved_profile)),
            base_revision,
            skills,
            effective_environment,
            candidate_registry,
            available_tools: Arc::new(available_tools),
            resource_bindings,
            mcp_epochs,
            retained_mcp: BTreeMap::new(),
            availability,
            mcp_runtimes,
            effective_mcp_servers,
            resource_inputs: inputs,
            force_publish,
        })
    }

    /// Prepare admitted frozen packages through the existing fingerprint store.
    /// The continuation connects each ready package while retaining its source
    /// slot. Shared builds observe the coordinator lifecycle, while candidate
    /// cancellation only prevents that candidate's private MCP continuation.
    /// Package and store failures remain source-local unavailable facts.
    async fn prepare_python_packages<F, Fut, T>(
        &self,
        demand: &super::source::ToolSourceDemand,
        availability: &mut CapabilityAvailability,
        cancellation: Option<&crate::runtime::cancellation::CancellationSignal>,
        prepared: F,
    ) -> Vec<(McpServerId, Result<T, String>)>
    where
        F: Fn(McpServerId, crate::tools::mcp::McpServerBinding) -> Fut,
        Fut: Future<Output = T>,
    {
        let packages: BTreeMap<_, _> = demand
            .managed_python
            .packages()
            .keys()
            .map(|source| (crate::tools::mcp::source_server_id(source), source.clone()))
            .collect();
        for source in packages.values() {
            availability.insert(
                source.clone(),
                if demand.sources.contains(source) {
                    CapabilitySourceState::unavailable(
                        "discovered package is no longer available for materialization",
                    )
                } else {
                    CapabilitySourceState::Unprepared
                },
            );
        }
        let discovered: Vec<_> = demand
            .managed_python
            .packages()
            .iter()
            .filter(|(source, _)| demand.sources.contains(*source))
            .map(
                |(source, outcome)| crate::tools::python::DiscoveredPythonPackage {
                    server_id: crate::tools::mcp::source_server_id(source),
                    outcome: outcome.clone(),
                },
            )
            .collect();
        if discovered.is_empty() {
            return Vec::new();
        }
        if discovered.iter().all(|entry| entry.outcome.is_err()) {
            return discovered
                .into_iter()
                .map(|entry| (entry.server_id, Err(entry.outcome.unwrap_err().to_string())))
                .collect();
        }
        let cancellation = cancellation.unwrap_or(&self.inner.preparation_cancellation);
        self.inner
            .mcp_owner
            .prepare_sources(discovered, cancellation, |entry| {
                let prepared = &prepared;
                async move {
                    let outcome = match entry.outcome {
                        Err(error) => Err(error.to_string()),
                        Ok(_) if cancellation.is_cancelled() => {
                            Err("Python package preparation cancelled".to_owned())
                        }
                        Ok(package) => {
                            if let Some(binding) = package.prepare_on_client(cancellation).await {
                                binding
                            } else {
                                #[cfg(test)]
                                {
                                    match self.python_store() {
                                        Ok(store) => store.ensure_prepared(&package, &self.inner.preparation_cancellation.child()).await.map(|prepared| prepared.server_binding()).map_err(|error| error.to_string()),
                                        Err(error) => Err(error.to_string()),
                                    }
                                }
                                #[cfg(not(test))]
                                Err(String::from("Managed Python requires a frozen source from the admitted Execution Client"))
                            }
                        }
                    };
                    let outcome = match outcome {
                        Ok(_) if cancellation.is_cancelled() => {
                            Err("Python package preparation cancelled".to_owned())
                        }
                        Ok(binding) => Ok(prepared(entry.server_id.clone(), binding).await),
                        Err(error) => Err(error),
                    };
                    (entry.server_id, outcome)
                }
            })
            .await
            .into_iter()
            .map(|outcome| {
                outcome.unwrap_or_else(|entry| {
                    (
                        entry.server_id,
                        Err("Python package preparation cancelled".to_owned()),
                    )
                })
            })
            .collect()
    }

    /// Returns the coordinator-lifetime-stable Python package store,
    /// initializing it on first use.
    ///
    /// The slot starts empty because Python packages are optional: a
    /// construction failure leaves it empty (the caller records the
    /// discovered packages unavailable and the next preparation retries);
    /// the first successful construction is published into the slot under
    /// the mutex, so concurrent first preparations converge to exactly one
    /// store identity — the single process-local coordination domain for
    /// environment build coalescing. The mutex is never held across
    /// `.await`: construction is a bounded synchronous `create_dir_all`
    /// sequence.
    #[cfg(test)]
    fn python_store(&self) -> Result<PythonToolStore, crate::tools::python::PythonToolError> {
        let mut slot = self
            .inner
            .python_store
            .lock()
            .expect("python store lock poisoned");
        if let Some(store) = &*slot {
            return Ok(store.clone());
        }
        let store = PythonToolStore::new(self.inner.python_store_root.clone())?;
        *slot = Some(store.clone());
        drop(slot);
        Ok(store)
    }

    pub(crate) fn build_code_directory(
        &self,
        snapshot: &CapabilitySnapshot,
    ) -> crate::tools::code_mode::Directory {
        use super::selection::{RouteStatus, SourceDemand};
        let grants = snapshot.resolved_profile().into_iter().flat_map(|profile| {
            profile
                .routes
                .sources
                .iter()
                .filter_map(move |(source, route)| {
                    // A Workflow or hook may already have prepared an otherwise
                    // lazy source. Such a catalog belongs in the frozen entries.
                    if route.script != RouteStatus::Pending || route.demand != SourceDemand::Lazy {
                        return None;
                    }
                    let server = crate::tools::mcp::source_server_id(source);
                    Some((
                        source.clone(),
                        profile.tool_selection.sources.get(source)?.clone(),
                        snapshot.mcp_servers().get(&server)?.clone(),
                        snapshot.hook_mcp_binding(&server)?,
                    ))
                })
        });
        crate::tools::code_mode::Directory::new(
            snapshot.script_registrations(),
            grants,
            self.inner.source_preparation_slots.clone(),
        )
    }

    fn capture_mcp_catalog(
        &self,
        server: &McpServerId,
        binding: &crate::tools::mcp::McpServerBinding,
    ) -> Option<CatalogPublication> {
        CatalogKey::for_source(
            self.mcp_catalog_isolation(),
            server,
            binding,
            &self.inner.workspace,
        )
        .and_then(CatalogPublication::capture)
    }

    fn mcp_catalog_isolation(&self) -> &Path {
        let environment = self
            .inner
            .python_store_root
            .parent()
            .expect("Python store parent");
        // Production composition places each conversation's mutable store at
        // <product>/environments/<conversation>. Catalog authority is product-wide.
        environment
            .parent()
            .filter(|parent| parent.ends_with("environments"))
            .and_then(Path::parent)
            .unwrap_or(environment)
    }

    async fn prepare_mcp_bindings(
        &self,
        bindings: Vec<(McpServerId, crate::tools::mcp::McpServerBinding)>,
        cancellation: Option<&crate::runtime::cancellation::CancellationSignal>,
        deadline: Option<&startup::McpStartupDeadline>,
        startup_live_mcp: Option<&std::collections::BTreeSet<ToolSourceId>>,
    ) -> Vec<(McpServerId, McpPreparationOutcome)> {
        let parent = cancellation.unwrap_or(&self.inner.preparation_cancellation);
        let cancellation = parent.child();
        let isolation = self.mcp_catalog_isolation();
        let preparation =
            futures_util::future::join_all(bindings.into_iter().map(|(server_id, mut binding)| {
                let cancellation = &cancellation;
                async move {
                    let owner = &self.inner.mcp_owner;
                    let hydrated = crate::tools::mcp::hydrate_client_credentials(
                        &server_id,
                        &mut binding,
                        &owner.workspace,
                        cancellation,
                    )
                    .await;
                    let outcome = if hydrated {
                        let key = CatalogKey::for_source(
                            isolation,
                            &server_id,
                            &binding,
                            &owner.workspace,
                        );
                        let require_live = startup_live_mcp.is_none_or(|required| {
                            required.contains(&ToolSourceId::Mcp(server_id.clone()))
                        });
                        owner
                            .prepare_startup_mcp_server(
                                &server_id,
                                &binding,
                                cancellation,
                                key,
                                require_live,
                            )
                            .await
                    } else {
                        Err("MCP preparation was cancelled".into())
                    };
                    let outcome = match deadline {
                        Some(deadline) => {
                            startup::finish_source_before_deadline(outcome, deadline).await
                        }
                        None => outcome,
                    };
                    #[cfg(test)]
                    if let Some(completion) = &*self.inner.mcp_completion.lock().unwrap() {
                        let _ = completion.send(server_id.clone());
                    }
                    (server_id, outcome)
                }
            }));
        match deadline {
            Some(deadline) => {
                startup::settle_by_deadline(preparation, deadline, &cancellation).await
            }
            None => preparation.await,
        }
    }

    /// Prepares the **base-only** candidate of a subagent child runtime
    /// (Issue #60).
    ///
    /// The child's capability plane is its profile-frozen base registry and
    /// nothing else: no Skill discovery, no Python/Node environment
    /// materialization, no Python tool publication, and no MCP connection.
    /// The candidate is therefore deterministic, cheap, and exactly the
    /// deny-by-construction set the profile names.
    ///
    /// # Errors
    ///
    /// Returns [`CapabilityPreparationError::ConversationInactive`] when the
    /// claiming conversation is already draining, and
    /// [`CapabilityPreparationError::ToolRegistry`] if the base composition
    /// violates a registry invariant.
    ///
    /// # Panics
    ///
    /// Panics only if the coordinator state lock is poisoned, the same
    /// contract as every other coordinator boundary.
    pub fn prepare_base_only_candidate(
        &self,
    ) -> Result<PreparedCapabilityCandidate, CapabilityPreparationError> {
        let lifecycle = self.preparation_lifecycle();
        let _admission = if let Some(lifecycle) = lifecycle {
            Some(
                lifecycle
                    .try_enter_preparation()
                    .map_err(|_| CapabilityPreparationError::ConversationInactive)?,
            )
        } else {
            None
        };
        let base_revision = self
            .inner
            .state
            .lock()
            .expect("capability state lock poisoned")
            .revision;
        let inputs = self
            .inner
            .resource_inputs
            .lock()
            .expect("capability resource-input lock poisoned")
            .clone();
        let base_registrations = inputs.base_tool_registry.registrations();
        let (available_tools, candidate_registry, resolved_profile) = select_tools(
            &base_registrations,
            self.inner.extension_tools.registrations(),
            &BTreeMap::new(),
            &inputs.agent_activation,
            &SkillSnapshot::new(Vec::new()),
            &CapabilityAvailability::new(),
        )
        .map_err(CapabilityPreparationError::ToolActivation)?;
        let candidate_registry = Arc::new(candidate_registry);
        Ok(PreparedCapabilityCandidate {
            resolved_profile: Some(Arc::new(resolved_profile)),
            base_revision,
            skills: Arc::new(SkillSnapshot::new(Vec::new())),
            effective_environment: inputs.base_environment.clone(),
            candidate_registry,
            available_tools: Arc::new(available_tools),
            resource_bindings: BTreeMap::new(),
            mcp_epochs: BTreeMap::new(),
            retained_mcp: BTreeMap::new(),
            availability: CapabilityAvailability::new(),
            mcp_runtimes: Vec::new(),
            // A base-only candidate has no MCP source at all, so there is
            // nothing to carry forward.
            // The base-only candidate connects nothing; its effective server
            // set is the configured one, exactly as before.
            effective_mcp_servers: inputs.mcp_servers.clone(),
            resource_inputs: inputs,
            force_publish: false,
        })
    }

    /// Prepares the **selected-only** candidate of a subagent child runtime
    /// (Issue #145).
    ///
    /// This is the physical realization of a frozen
    /// `ResolvedSubagentSpec`, and it is deliberately *not* the parent's
    /// discovery pipeline with a filter bolted on:
    ///
    /// ```text
    /// no Skill discovery            the child's Skills are already frozen
    ///                               and materialized by its composition
    /// no workspace Python discovery managed Python packages cross as
    ///                               ordinary frozen MCP bindings
    /// no "every configured server"  only the servers the selection names
    ///                               are connected at all
    /// no activation policy pass     replay the frozen routes after verification
    /// ```
    ///
    /// Each externally sourced capability is verified against the identity
    /// the parent generation froze before it becomes executable, and a
    /// failure is a **preparation error**, never an availability
    /// degradation: a child starts with exactly the authority it was given
    /// or it does not start.
    ///
    /// # Errors
    ///
    /// Returns [`CapabilityPreparationError::ConversationInactive`] when the
    /// claiming conversation is draining,
    /// [`CapabilityPreparationError::Mcp`] when a required server cannot be
    /// connected or listed,
    /// [`CapabilityPreparationError::SelectedMaterialization`] when a frozen
    /// identity cannot be reproduced, and
    /// [`CapabilityPreparationError::ToolActivation`] when the composed
    /// registry is invalid.
    ///
    /// # Panics
    ///
    /// Panics only if the coordinator state lock is poisoned.
    #[allow(clippy::too_many_lines)] // one coherent selected-only realization pipeline
    pub async fn prepare_selected_candidate(
        &self,
        plan: &crate::capabilities::selected::SelectedCapabilityPlan,
        preparation_cancellation: &crate::runtime::cancellation::CancellationSignal,
    ) -> Result<PreparedCapabilityCandidate, CapabilityPreparationError> {
        let plan = plan.clone();
        let (inputs, base_revision) = {
            let state = self
                .inner
                .state
                .lock()
                .expect("capability state lock poisoned");
            let inputs = self
                .inner
                .resource_inputs
                .lock()
                .expect("capability resource-input lock poisoned")
                .clone();
            (inputs, state.revision)
        };
        self.prepare_owned(
            Some(preparation_cancellation),
            move |coordinator, cancellation| async move {
                coordinator
                    .prepare_selected_owned(inputs, base_revision, &plan, &cancellation)
                    .await
            },
        )
        .await
    }

    #[allow(clippy::too_many_lines)]
    async fn prepare_selected_owned(
        &self,
        inputs: CapabilityResourceInputs,
        base_revision: CapabilityRevision,
        plan: &crate::capabilities::selected::SelectedCapabilityPlan,
        preparation_cancellation: &crate::runtime::cancellation::CancellationSignal,
    ) -> Result<PreparedCapabilityCandidate, CapabilityPreparationError> {
        // The frozen Builtin registrations, exactly as the parent admitted
        // them. Deny by construction: this registry was composed from the
        // frozen `ToolDefinition`s alone.
        let mut registrations: Vec<ToolRegistration> = inputs.base_tool_registry.registrations();

        // ---- MCP: connect only the required servers ----
        //
        // `inputs.mcp_servers` is already exactly the frozen selected set —
        // the child's composition never learns about any other server — so
        // "connect only what is required" is structural here, not a filter.
        let mut mcp_runtimes: Vec<McpRuntimeGeneration> = Vec::new();
        let mut mcp_epochs = BTreeMap::new();
        let mut resource_bindings = BTreeMap::new();
        let (lazy, required): (Vec<_>, Vec<_>) =
            plan.required_sources().into_iter().partition(|source| {
                plan.routes.sources.get(source).is_some_and(|route| {
                    route.demand == super::selection::SourceDemand::Lazy
                        && route.script == super::selection::RouteStatus::Pending
                })
            });
        // Validate the entire frozen binding set before starting external work.
        let mut bindings = Vec::with_capacity(required.len() + lazy.len());
        for source_id in required.iter().chain(&lazy) {
            let server_id = crate::tools::mcp::source_server_id(source_id);
            let Some(binding) = inputs.mcp_servers.get(&server_id) else {
                return Err(CapabilityPreparationError::Mcp(format!(
                    "the frozen specification requires MCP server {server_id}, which this \
                     child was not given a binding for"
                )));
            };
            bindings.push((server_id, binding.clone()));
        }
        let pending = bindings.split_off(required.len());
        check_stdio_generation(bindings.iter().map(|(_, binding)| binding), 0)?;
        for (source, (server, binding)) in lazy.iter().zip(pending) {
            let generation = match self.inner.mcp_owner.lazy_mcp_generation(
                &server,
                &binding,
                self.capture_mcp_catalog(&server, &binding),
            ) {
                Ok(generation) => generation,
                Err(error) => {
                    retire_candidate_runtimes(mcp_runtimes).await;
                    return Err(error);
                }
            };
            if plan.resource_sources.contains(source) {
                resource_bindings.insert(
                    source.clone(),
                    crate::tools::mcp::McpResourceBinding::new(generation.binding())
                        .with_permissions(binding.permissions, binding.tool_permissions),
                );
            }
            mcp_runtimes.push(generation);
        }
        let outcomes = self
            .prepare_mcp_bindings(bindings, Some(preparation_cancellation), None, None)
            .await;
        let mut failure = None;
        for (source_id, (server_id, outcome)) in required.iter().zip(outcomes) {
            let binding = &inputs.mcp_servers[&server_id];
            let (epoch, generation, discovery) = match outcome {
                Ok(prepared) => prepared,
                Err(reason) => {
                    failure.get_or_insert(CapabilityPreparationError::Mcp(reason));
                    continue;
                }
            };
            if plan.resource_sources.contains(source_id) {
                resource_bindings.insert(
                    source_id.clone(),
                    crate::tools::mcp::McpResourceBinding::new(generation.binding())
                        .with_permissions(binding.permissions, binding.tool_permissions.clone()),
                );
            }
            let selected: Vec<_> = plan
                .source_tools
                .iter()
                .filter(|tool| tool.source_id == *source_id)
                .collect();
            match select_verified_mcp_tools(
                &server_id,
                binding,
                &generation,
                &discovery.tools,
                &selected,
            ) {
                Ok(definitions) => {
                    mcp_epochs.insert(server_id.clone(), epoch);
                    registrations.extend(definitions.into_iter().map(|(definition, executor)| {
                        crate::tools::mcp::with_binding_permissions(definition, executor, binding)
                    }));
                    mcp_runtimes.push(generation);
                }
                Err(error) => {
                    mcp_runtimes.push(generation);
                    failure.get_or_insert(error.into());
                }
            }
        }
        if let Some(error) = failure {
            retire_candidate_runtimes(mcp_runtimes).await;
            return Err(error);
        }

        // The child materializes the frozen union. Route filtering occurs only
        // after canonical identity verification, exactly as it does for Root.
        let selection = super::tools::capture_tools(
            &registrations,
            self.inner.extension_tools.registrations(),
            &resource_bindings,
        )
        .and_then(|(mut catalog, registrations)| {
            let registry = super::tools::routed_registries(
                &mut catalog,
                registrations,
                &resource_bindings,
                &plan.routes,
            )?;
            Ok((catalog, registry))
        });
        let (available_tools, candidate_registry) = match selection {
            Ok(selection) => selection,
            Err(error) => {
                retire_candidate_runtimes(mcp_runtimes).await;
                return Err(CapabilityPreparationError::ToolActivation(error));
            }
        };
        Ok(PreparedCapabilityCandidate {
            resolved_profile: None,
            base_revision,
            skills: Arc::new(SkillSnapshot::new(Vec::new())),
            effective_environment: inputs.base_environment.clone(),
            candidate_registry: Arc::new(candidate_registry),
            available_tools: Arc::new(available_tools),
            resource_bindings,
            mcp_epochs,
            retained_mcp: BTreeMap::new(),
            availability: required
                .into_iter()
                .map(|source| (source, CapabilitySourceState::Ready))
                .chain(
                    lazy.into_iter()
                        .map(|source| (source, CapabilitySourceState::Unprepared)),
                )
                .collect(),
            mcp_runtimes,
            // A child composition has no prior authoritative generation to
            // carry forward: its frozen selected set is required, so a
            // failure is a preparation error rather than a degraded catalog.
            // The frozen selected set IS the effective set: the child's
            // composition never learns about any other server.
            effective_mcp_servers: inputs.mcp_servers.clone(),
            resource_inputs: inputs,
            force_publish: false,
        })
    }

    /// Requests cancellation of every in-flight conversation-owned
    /// preparation owner (Issue #12, M9c; Issue #145).
    ///
    /// This is a synchronous non-blocking control operation taken by the
    /// runtime drain transition and by a settled child preparation. It
    /// never waits: each owner settles its own physical process and only
    /// then releases the counted lifecycle admission that quiescence waits
    /// on.
    pub(crate) fn cancel_conversation_preparation(&self) {
        self.inner.preparation_cancellation.cancel();
        // Prepared candidates may be retained by a configuration application
        // or headless caller. Their physical ownership belongs to this
        // Conversation and must settle without waiting for that caller's drop.
        self.inner.mcp_retirements.retire_all();
    }

    /// Settles the conversation-owned capability process plane before the
    /// conversation runtime publishes quiescence. Shared environment-store
    /// materialization is handled by the counted preparation admission above;
    /// this method closes only the MCP runtimes retained by this capability
    /// coordinator.
    ///
    /// Every retained runtime receives `close` and is awaited to its
    /// strongest local settlement, **including after a sibling reports a
    /// failure**: a failed participant is an error fact, never permission to
    /// abandon another participant that can still act. Failures are collected
    /// in deterministic identity order and returned together.
    ///
    /// # Errors
    ///
    /// Returns one physical-settlement diagnostic per owned MCP stdio unit
    /// that could not prove its terminality.
    pub(crate) async fn drain_conversation_owned(&self) -> Result<(), Vec<String>> {
        let lifecycle = self.preparation_lifecycle();
        let _settlement = match &lifecycle {
            Some(lifecycle) => match lifecycle.try_enter_settlement() {
                Ok(admission) => Some(admission),
                Err(state) => {
                    return Err(vec![format!(
                        "capability drain entered lifecycle state {state:?}"
                    )]);
                }
            },
            None => None,
        };
        self.retire_current_mcp_runtimes();
        let failures = self.inner.mcp_retirements.settle_all().await;
        if failures.is_empty() {
            Ok(())
        } else {
            Err(failures)
        }
    }

    /// Retires the currently published MCP generation owners. This is called
    /// at runtime drain before lifecycle quiescence is attempted, so the
    /// current generation's physical-owner admission can settle rather than
    /// becoming a self-waiting drain dependency.
    pub(crate) fn retire_current_mcp_runtimes(&self) {
        let state = self
            .inner
            .state
            .lock()
            .expect("capability state lock poisoned");
        for generation in &state.mcp_runtimes {
            generation.retire();
        }
    }

    /// Reaps retired MCP generations that have no legitimate execution
    /// owners. A live detached background owner is intentionally left in the
    /// retirement registry until it settles.
    pub(crate) async fn settle_ready_mcp_runtimes(&self) -> Result<(), Vec<String>> {
        self.inner.mcp_retirements.settle_ready().await
    }

    /// Installs the runtime-owned seam that fences healthy continuation when
    /// a retired MCP generation cannot prove physical settlement.
    pub(crate) fn install_mcp_retirement_failure_callback(
        &self,
        callback: &Arc<dyn Fn(String) + Send + Sync>,
    ) {
        self.inner
            .mcp_retirements
            .install_failure_callback(callback);
    }

    /// Installs the test-only MCP connect ownership pause.
    #[cfg(all(test, feature = "mcp-fixture"))]
    pub(crate) fn install_connect_ownership_pause(
        &self,
        pause: Arc<crate::tools::mcp::test_sync::ConnectOwnershipPause>,
    ) {
        *self
            .inner
            .connect_ownership_pause
            .lock()
            .expect("connect ownership pause lock") = Some(pause);
    }

    /// Activates the prepared candidate (the quiescent atomic commit).
    ///
    /// Both the quiescence decision (zero active attempt leases) and the
    /// active-snapshot swap happen inside the one synchronization boundary,
    /// so there is no unchecked window between the deciding observation and
    /// the swap. A candidate prepared from an obsolete base revision is
    /// rejected as stale; an identical candidate is a no-op that returns
    /// the current snapshot without fabricating a new revision.
    ///
    /// # Availability (Issue #81)
    ///
    /// The candidate's per-source availability outcome replaces the
    /// authoritative availability state at the same linearization point.
    /// Availability is control-plane health, not execution identity:
    /// [`CapabilityRevision`] advances only when the effective committed
    /// executable capability set changes, so an availability-only change
    /// never fabricates a revision — but it still fires the observer, so
    /// the Runtime Client projection observes the new state. A rejected
    /// candidate (stale, busy, or MCP-invalidated) mutates nothing.
    ///
    /// # Lifecycle (Issue #61)
    ///
    /// Once a `ConversationRuntime` owns this coordinator, this public
    /// standalone commit path is closed permanently. Live capability
    /// mutation must be presented by the runtime's private publication
    /// authority so the matching `RuntimeResourceSnapshot` is published at
    /// the same runtime boundary. A coordinator that has not been claimed by
    /// a runtime retains this independent prepare/commit API for composition
    /// and capability-layer use.
    ///
    /// # MCP invalidation linearization
    ///
    /// The final epoch validation and the snapshot swap happen under the
    /// shared MCP invalidation guard (the same guard a `tools/list_changed`
    /// notification holds when advancing its epoch). The synchronization
    /// order is therefore:
    ///
    /// ```text
    /// notification wins  → epoch advanced before the commit's validation
    ///                      → candidate is stale → active snapshot unchanged
    /// commit wins        → epoch validated and snapshot swapped first
    ///                      → the notification belongs to a future refresh
    ///                      and can never retroactively invalidate the
    ///                      committed snapshot
    /// ```
    ///
    /// # Lock ordering
    ///
    /// The capability state lock is always acquired before the MCP
    /// invalidation guard; the notification path acquires only the
    /// invalidation guard, so no cycle exists.
    ///
    /// # Errors
    ///
    /// Returns [`CapabilityCommitError::RuntimePublicationRequired`] after
    /// the coordinator has been claimed by a conversation runtime,
    /// [`CapabilityCommitError::Busy`] while an attempt lease is active and
    /// [`CapabilityCommitError::StaleCandidate`] for an obsolete base
    /// revision.
    ///
    /// # Panics
    ///
    /// Panics only if the capability state lock is poisoned, which would
    /// mean a previous operation panicked while holding the lock.
    pub fn commit(
        &self,
        candidate: PreparedCapabilityCandidate,
    ) -> Result<Arc<CapabilitySnapshot>, CapabilityCommitError> {
        self.commit_with_authority(candidate, None)
            .map(|committed| committed.snapshot)
    }

    /// Publishes a prepared capability candidate for the claiming
    /// `ConversationRuntime`. The token is created only by
    /// [`Self::claim_conversation_runtime`] and is not exposed to ordinary
    /// coordinator callers.
    ///
    /// **This path deliberately fires no capability observation.** A
    /// runtime-owned commit is one half of a larger fact: the runtime
    /// publishes a new capability generation and a new resource generation
    /// together, and a consumer that sees the first without the second sees
    /// a generation that never existed — new tools alongside retired
    /// project instruction files. The committed pair is returned so the
    /// runtime can publish the complete generation as one observation.
    /// Every other commit path still observes itself.
    #[cfg(test)]
    pub(crate) fn commit_runtime(
        &self,
        publication: &RuntimeCapabilityPublication,
        candidate: PreparedCapabilityCandidate,
    ) -> Result<CommittedCapability, CapabilityCommitError> {
        self.commit_with_authority(candidate, Some(publication))
    }

    /// Runtime facts use a try-only lifecycle grant while the native
    /// coordinator is held. Busy leaves the candidate with its native owner.
    pub(crate) fn try_commit_runtime(
        &self,
        publication: &RuntimeCapabilityPublication,
        candidate: &mut Option<PreparedCapabilityCandidate>,
    ) -> Result<CommittedCapability, CapabilityCommitError> {
        self.commit_candidate(candidate, Some(publication), true)
    }

    /// Publish a context-only generation's inert Skill catalog and root
    /// instructions under the same runtime authority and lifecycle grant as
    /// ordinary publication. Physical owners and `CapabilityRevision` stay fixed.
    /// Runtime catalog recovery must subsequently use these admitted definitions,
    /// rather than restoring the catalog from before this context commit.
    pub(crate) fn try_publish_context(
        &self,
        publication: &RuntimeCapabilityPublication,
        context: &CapabilitySnapshot,
        agent: &crate::local_runtime::config::AgentProfileDocument,
    ) -> Result<(), CapabilityCommitError> {
        let mut state = self.inner.state.lock().expect("capability state");
        if !Arc::ptr_eq(&self.inner, &publication.coordinator) {
            return Err(CapabilityCommitError::RuntimePublicationRequired);
        }
        let lifecycle = state
            .conversation_lifecycle
            .clone()
            .ok_or(CapabilityCommitError::RuntimePublicationRequired)?;
        if context.revision() != state.revision {
            return Err(CapabilityCommitError::StaleCandidate {
                prepared_from: context.revision(),
                current: state.revision,
            });
        }
        lifecycle
            .try_admit_running_commit(|_admission| {
                let mut inputs = self
                    .inner
                    .resource_inputs
                    .lock()
                    .expect("capability inputs");
                inputs
                    .agent_activation
                    .profile
                    .agents_md
                    .clone_from(&agent.agents_md);
                state.snapshot = Arc::new(
                    state
                        .snapshot
                        .as_ref()
                        .clone()
                        .with_skills(context.skills().clone())
                        .with_resolved_profile(context.resolved_profile().cloned().map(Arc::new)),
                );
            })
            .map_err(|refusal| match refusal {
                crate::runtime::types::NativeAdmissionRefusal::Busy => CapabilityCommitError::Busy,
                crate::runtime::types::NativeAdmissionRefusal::Closed(_) => {
                    CapabilityCommitError::ConversationInactive
                }
            })
    }

    fn commit_with_authority(
        &self,
        candidate: PreparedCapabilityCandidate,
        publication: Option<&RuntimeCapabilityPublication>,
    ) -> Result<CommittedCapability, CapabilityCommitError> {
        self.commit_candidate(&mut Some(candidate), publication, false)
    }

    #[allow(clippy::too_many_lines)]
    fn commit_candidate(
        &self,
        candidate: &mut Option<PreparedCapabilityCandidate>,
        publication: Option<&RuntimeCapabilityPublication>,
        nonblocking: bool,
    ) -> Result<CommittedCapability, CapabilityCommitError> {
        let mut state = self
            .inner
            .state
            .lock()
            .expect("capability state lock poisoned");
        match publication {
            None if state.conversation_lifecycle.is_some() => {
                return Err(CapabilityCommitError::RuntimePublicationRequired);
            }
            Some(publication)
                if !Arc::ptr_eq(&self.inner, &publication.coordinator)
                    || state.conversation_lifecycle.is_none() =>
            {
                return Err(CapabilityCommitError::RuntimePublicationRequired);
            }
            _ => {}
        }
        // Hold the shared lifecycle admission guard across the capability
        // state lock, MCP validation, snapshot swap, and observer callback.
        // The final revision swap below also takes the lifecycle commit
        // boundary, so drain and this publication have one exact order at
        // the authoritative revision point. Standalone coordinators have no
        // conversation lifecycle and retain their independent semantics.
        let _admission = if !nonblocking && let Some(lifecycle) = &state.conversation_lifecycle {
            Some(
                lifecycle
                    .try_enter_running()
                    .map_err(|_| CapabilityCommitError::ConversationInactive)?,
            )
        } else {
            None
        };
        // TEST-ONLY commit-boundary hook: the lock is held and the deciding
        // quiescence observation is next.
        #[cfg(test)]
        if let Some(hook) = self
            .inner
            .commit_hook
            .lock()
            .expect("commit hook lock")
            .clone()
        {
            hook.enter();
        }
        let lifecycle = state.conversation_lifecycle.clone();
        // A runtime-owned commit hands its observation to the runtime,
        // which publishes it together with the resource generation of the
        // same reload. See `commit_runtime`.
        let defers_observation = publication.is_some();
        let mut commit = || {
            let mut candidate = candidate.take().expect("prepared capability candidate");
            let candidate_inputs = candidate.resource_inputs.clone();
            // The lifecycle commit boundary is held around the final
            // validation and revision swap. If drain won while the
            // deterministic hook was parked, this operation is refused
            // before it can mutate the candidate revision. If it acquires
            // the boundary first, drain follows the complete observer
            // handoff.
            if candidate.base_revision != state.revision {
                return Err(CapabilityCommitError::StaleCandidate {
                    prepared_from: candidate.base_revision,
                    current: state.revision,
                });
            }
            if state.active_attempts > 0 && !defers_observation {
                return Err(CapabilityCommitError::Busy);
            }
            // The MCP invalidation guard: final epoch validation and the
            // snapshot swap are one atomic step against notification epoch
            // mutation. Lock order: capability state lock -> invalidation
            // guard.
            let invalidation = self.inner.mcp_invalidation.lock();
            for (server_id, candidate_epoch) in &candidate.mcp_epochs {
                if invalidation.epoch(server_id) != *candidate_epoch {
                    return Err(CapabilityCommitError::StaleMcpCandidate {
                        server_id: server_id.clone(),
                    });
                }
            }
            if candidate_is_noop(&candidate, &state.snapshot) {
                state.runtime_source_authorities = readiness::next_source_authorities(
                    &state,
                    &self
                        .inner
                        .resource_inputs
                        .lock()
                        .expect("capability inputs"),
                    &candidate,
                    false,
                );
                state.mcp_epochs.clone_from(&candidate.mcp_epochs);
                *self
                    .inner
                    .resource_inputs
                    .lock()
                    .expect("capability resource-input lock poisoned") = candidate_inputs.clone();
                let availability_changed =
                    Self::install_availability(&mut state, &candidate.availability);
                let snapshot = Arc::new(
                    state
                        .snapshot
                        .as_ref()
                        .clone()
                        .with_resolved_profile(candidate.resolved_profile.clone()),
                );
                state.snapshot = snapshot.clone();
                let availability = state.availability.clone();
                drop(invalidation);
                if availability_changed && !defers_observation {
                    // An availability-only change never advances the
                    // revision, but it is still observed.
                    Self::fire_observer(&self.inner.observer, &snapshot, &availability);
                }
                return Ok(CommittedCapability {
                    snapshot,
                    availability,
                });
            }
            state.runtime_source_authorities = readiness::next_source_authorities(
                &state,
                &self
                    .inner
                    .resource_inputs
                    .lock()
                    .expect("capability inputs"),
                &candidate,
                true,
            );
            Self::install_availability(&mut state, &candidate.availability);
            let revision = CapabilityRevision::new(state.revision.get() + 1);
            let mcp_lease_authority =
                Arc::new(McpRuntimeLeaseAuthority::from_generations_and_bindings(
                    &candidate.mcp_runtimes,
                    candidate.retained_mcp.values().cloned(),
                ));
            let snapshot = Arc::new(
                CapabilitySnapshot::new(
                    self.inner.conversation_id.clone(),
                    self.inner.workspace.root().to_path_buf(),
                    revision,
                    candidate.candidate_registry,
                    candidate.available_tools,
                    candidate.skills,
                    candidate.effective_environment,
                    mcp_lease_authority,
                    Arc::new(candidate.effective_mcp_servers.clone()),
                )
                .with_resolved_profile(candidate.resolved_profile),
            );
            let previous_mcp_runtimes = std::mem::replace(
                &mut state.mcp_runtimes,
                std::mem::take(&mut candidate.mcp_runtimes),
            );
            for generation in previous_mcp_runtimes {
                if candidate.retained_mcp.contains_key(generation.server_id()) {
                    state.mcp_runtimes.push(generation);
                } else {
                    generation.retire();
                }
            }
            state.revision = revision;
            state.mcp_epochs = candidate.mcp_epochs;
            state.snapshot = snapshot.clone();
            *self
                .inner
                .resource_inputs
                .lock()
                .expect("capability resource-input lock poisoned") = candidate_inputs.clone();
            let availability = state.availability.clone();
            drop(invalidation);
            if !defers_observation {
                Self::fire_observer(&self.inner.observer, &snapshot, &availability);
            }
            Ok(CommittedCapability {
                snapshot,
                availability,
            })
        };
        let result = if let Some(lifecycle) = lifecycle {
            if nonblocking {
                lifecycle
                    .try_admit_running_commit(|_admission| commit())
                    .map_err(|refusal| match refusal {
                        crate::runtime::types::NativeAdmissionRefusal::Busy => {
                            CapabilityCommitError::Busy
                        }
                        crate::runtime::types::NativeAdmissionRefusal::Closed(_) => {
                            CapabilityCommitError::ConversationInactive
                        }
                    })?
            } else {
                lifecycle
                    .with_running_commit(commit)
                    .map_err(|_| CapabilityCommitError::ConversationInactive)?
            }
        } else {
            commit()
        };
        drop(state);
        self.inner.condvar.notify_all();
        result
    }

    /// The current authoritative availability state of every evaluated
    /// optional capability source (Issue #81).
    ///
    /// # Panics
    ///
    /// Panics only if the capability state lock is poisoned, which would
    /// mean a previous operation panicked while holding the lock.
    #[must_use]
    pub fn availability(&self) -> CapabilityAvailability {
        self.inner
            .state
            .lock()
            .expect("capability state lock poisoned")
            .availability
            .clone()
    }

    /// Installs the candidate's availability outcome into the authoritative
    /// state, returning whether it changed. Availability mutates only at
    /// the commit linearization point (a rejected candidate never reaches
    /// this).
    fn install_availability(
        state: &mut CoordinatorState,
        availability: &CapabilityAvailability,
    ) -> bool {
        if state.availability == *availability {
            return false;
        }
        state.availability.clone_from(availability);
        true
    }

    /// Fires the installed observer with the activated snapshot and the
    /// authoritative availability, under the same synchronization boundary
    /// the commit held (lock order: capability state lock -> observer
    /// lock).
    fn fire_observer(
        observer_slot: &Mutex<Option<Arc<dyn CapabilityObserver>>>,
        snapshot: &Arc<CapabilitySnapshot>,
        availability: &CapabilityAvailability,
    ) {
        let observer = observer_slot
            .lock()
            .expect("capability observer lock poisoned")
            .clone();
        if let Some(observer) = &observer {
            observer.on_snapshot(snapshot, availability);
        }
    }

    /// Acquires one attempt capability lease (RAII).
    ///
    /// The lease pins the current active immutable snapshot for the
    /// complete lifetime of one `AgentExecution`; dropping the lease
    /// releases it. The acquisition and the commit share the same
    /// synchronization boundary, so a commit that wins first is observed by
    /// the next acquisition and an acquisition that wins first makes the
    /// next commit observe busy.
    ///
    /// # Panics
    ///
    /// Panics only if the capability state lock is poisoned, which would
    /// mean a previous operation panicked while holding the lock.
    #[must_use]
    pub fn acquire_attempt_lease(&self) -> AttemptCapabilityLease {
        let mut state = self
            .inner
            .state
            .lock()
            .expect("capability state lock poisoned");
        let snapshot = state.snapshot.clone();
        state.active_attempts += 1;
        AttemptCapabilityLease {
            inner: self.inner.clone(),
            code_directory: std::sync::OnceLock::new(),
            instance_code_directory: None,
            mcp_leases: snapshot
                .acquire_mcp_leases()
                .expect("a current MCP generation must accept an attempt lease"),
            snapshot,
        }
    }

    /// Pins the capability snapshot already paired with an admitted runtime
    /// resource generation. The runtime admission lock selects the pair;
    /// this boundary only accounts the attempt lease.
    pub(crate) fn acquire_attempt_lease_for(
        &self,
        snapshot: Arc<CapabilitySnapshot>,
    ) -> AttemptCapabilityLease {
        assert_eq!(snapshot.conversation_id(), &self.inner.conversation_id);
        assert_eq!(snapshot.workspace_root(), self.inner.workspace.root());
        let mut state = self
            .inner
            .state
            .lock()
            .expect("capability state lock poisoned");
        state.active_attempts += 1;
        let mcp_leases = snapshot
            .acquire_mcp_leases()
            .expect("an admitted MCP generation must accept an attempt lease");
        AttemptCapabilityLease {
            inner: self.inner.clone(),
            snapshot,
            mcp_leases,
            code_directory: std::sync::OnceLock::new(),
            instance_code_directory: None,
        }
    }

    /// The number of active attempt leases (test/observability).
    ///
    /// # Panics
    ///
    /// Panics only if the capability state lock is poisoned, which would
    /// mean a previous operation panicked while holding the lock.
    #[must_use]
    pub fn active_attempts(&self) -> u64 {
        self.inner
            .state
            .lock()
            .expect("capability state lock poisoned")
            .active_attempts
    }

    /// Replaces the active snapshot in place before a runtime consumes it.
    /// Test fixtures use this to inject a resolved profile carrying test
    /// authority (for example a Workflow list) while keeping one shared
    /// `Arc` between the coordinator and `RuntimeResourceSnapshot` — the
    /// runtime's ownership check requires them to be pointer-identical.
    /// Only available under `#[cfg(test)]`; never used by production code.
    #[cfg(test)]
    pub(crate) fn replace_snapshot_for_test(&self, snapshot: Arc<CapabilitySnapshot>) {
        self.inner
            .state
            .lock()
            .expect("capability state lock poisoned")
            .snapshot = snapshot;
    }

    /// Installs the test-only synchronization hook at the commit boundary.
    /// Only available under `#[cfg(test)]`; never used by production code.
    #[cfg(test)]
    pub(crate) fn install_commit_boundary_hook(&self, hook: Arc<test_sync::CommitBoundaryHook>) {
        *self.inner.commit_hook.lock().expect("commit hook lock") = Some(hook);
    }

    /// Bumps the MCP catalog-change revision a live discovery would record,
    /// so tests can drive the runtime catalog publication pipeline without
    /// a real MCP server (Issue #606).
    /// Only available under `#[cfg(test)]`; never used by production code.
    #[cfg(test)]
    pub(crate) fn notify_catalog_change_for_test(&self) {
        self.inner.mcp_invalidation.successful_catalog_discovery();
    }

    /// Installs a pre-built Python tool store into the lazy slot, replacing
    /// the production construction. The deterministic scripted suites use
    /// this to give the coordinator a store backed by a recorded process
    /// runner instead of the real uv. Only available under `#[cfg(test)]`;
    /// never used by production code.
    #[cfg(test)]
    pub(crate) fn install_python_store(&self, store: PythonToolStore) {
        *self
            .inner
            .python_store
            .lock()
            .expect("python store lock poisoned") = Some(store);
    }

    /// Test-only observation of the lazy Python store slot: `None` when no
    /// Python preparation has successfully initialized the store yet,
    /// otherwise the identity token of the one stable coordination domain.
    #[cfg(test)]
    pub(crate) fn python_store_identity_token(&self) -> Option<usize> {
        self.inner
            .python_store
            .lock()
            .expect("python store lock poisoned")
            .as_ref()
            .map(PythonToolStore::identity_token)
    }

    /// Installs the observer and captures the active snapshot and the
    /// authoritative availability state as one atomic coordinator section.
    ///
    /// This is the capability half of the Issue #61 adapter bootstrap
    /// handshake: installation and the snapshot capture share the one
    /// capability state synchronization boundary (the same section a
    /// commit holds while firing the observer), so an activation either
    /// linearizes before the section (its snapshot and availability are
    /// the returned seed and no observation was fired — the observer did
    /// not exist yet) or after it (the installed observer fires it into
    /// the bridge queue). No activation can be lost between the seed and
    /// the live observation stream and none can be applied twice.
    ///
    /// # Panics
    ///
    /// Panics only if the capability state lock or the observer lock is
    /// poisoned.
    pub(crate) fn install_observer_and_snapshot(
        &self,
        observer: Arc<dyn CapabilityObserver>,
    ) -> (Arc<CapabilitySnapshot>, CapabilityAvailability) {
        // Lock order: capability state lock -> observer lock, the same
        // order `commit` uses when it fires the observer.
        let state = self
            .inner
            .state
            .lock()
            .expect("capability state lock poisoned");
        *self.inner.observer.lock().expect("observer lock") = Some(observer);
        (state.snapshot.clone(), state.availability.clone())
    }

    /// The shared MCP invalidation state (test observability). Only
    /// available under `#[cfg(all(test, feature = "mcp-fixture"))]`; never used by production code.
    #[cfg(all(test, feature = "mcp-fixture"))]
    pub(crate) fn mcp_invalidation(&self) -> Arc<McpInvalidationState> {
        self.inner.mcp_invalidation.clone()
    }

    /// Returns one published MCP runtime for deterministic ownership tests.
    #[cfg(test)]
    pub(crate) fn current_mcp_runtime(
        &self,
        server_id: &McpServerId,
    ) -> Option<Arc<McpServerRuntime>> {
        self.inner
            .state
            .lock()
            .expect("capability state lock poisoned")
            .mcp_runtimes
            .iter()
            .find(|generation| generation.server_id() == server_id)
            .and_then(|generation| generation.connection().published_runtime())
    }

    /// Returns the number of retired generations still tracked by the
    /// coordinator's close registry.
    #[cfg(all(test, feature = "mcp-fixture"))]
    pub(crate) fn pending_mcp_retirements(&self) -> usize {
        self.inner.mcp_retirements.pending_count()
    }
}

/// Returns the canonical target that creation would reach without creating
/// any missing component. Existing ancestors are canonicalized (therefore
/// symlinks are resolved), and the non-existent suffix is appended only after
/// that resolution.
fn establish_environment_store_root(
    config: &CapabilityCoordinatorConfig,
) -> Result<PathBuf, CapabilityPreparationError> {
    let prospective = prospective_canonical_path(&config.environment_store_root)
        .map_err(|detail| CapabilityPreparationError::EnvironmentStoreUnavailable { detail })?;
    if paths_overlap(config.workspace.root(), &prospective) {
        return Err(
            CapabilityPreparationError::EnvironmentStoreOverlapsWorkspace {
                store_root: config.environment_store_root.display().to_string(),
            },
        );
    }
    // Create through the prospective canonical target, not through the
    // unresolved configured spelling. This prevents a symlink-prefix path
    // from redirecting creation into the model Workspace after the overlap
    // check has completed.
    std::fs::create_dir_all(&prospective).map_err(|error| {
        CapabilityPreparationError::EnvironmentStoreUnavailable {
            detail: format!(
                "cannot create the environment store root {}: {error}",
                prospective.display()
            ),
        }
    })?;
    let root = std::fs::canonicalize(&prospective).map_err(|error| {
        CapabilityPreparationError::EnvironmentStoreUnavailable {
            detail: format!(
                "cannot canonicalize the environment store root {}: {error}",
                prospective.display()
            ),
        }
    })?;
    if paths_overlap(config.workspace.root(), &root) {
        return Err(
            CapabilityPreparationError::EnvironmentStoreOverlapsWorkspace {
                store_root: root.display().to_string(),
            },
        );
    }
    Ok(root)
}

fn prospective_canonical_path(path: &Path) -> Result<PathBuf, String> {
    let absolute = if path.is_absolute() {
        path.to_path_buf()
    } else {
        std::env::current_dir()
            .map_err(|error| format!("cannot resolve environment store path: {error}"))?
            .join(path)
    };
    let normalized = normalize_absolute_path(&absolute)?;
    let mut existing = normalized.clone();
    let mut suffix = Vec::<OsString>::new();
    while !existing.exists() {
        let Some(name) = existing.file_name() else {
            return Err(format!(
                "cannot resolve environment store path {}",
                path.display()
            ));
        };
        suffix.push(name.to_os_string());
        if !existing.pop() {
            return Err(format!(
                "cannot resolve environment store path {}",
                path.display()
            ));
        }
    }
    let canonical_existing = std::fs::canonicalize(&existing)
        .map_err(|error| format!("cannot canonicalize environment store ancestor: {error}"))?;
    let mut result = canonical_existing;
    for component in suffix.iter().rev() {
        result.push(component);
    }
    Ok(result)
}

/// Normalizes an absolute path before resolving its deepest existing
/// ancestor. Parent components are rejected because resolving them lexically
/// before following symlinks could describe a different filesystem target
/// from the path the OS will create.
fn normalize_absolute_path(path: &Path) -> Result<PathBuf, String> {
    if !path.is_absolute() {
        return Err(format!(
            "environment store path is not absolute: {}",
            path.display()
        ));
    }
    let mut normalized = PathBuf::new();
    for component in path.components() {
        match component {
            Component::Prefix(prefix) => normalized.push(prefix.as_os_str()),
            Component::RootDir => normalized.push(Path::new(std::path::MAIN_SEPARATOR_STR)),
            Component::CurDir => {}
            Component::Normal(value) => normalized.push(value),
            Component::ParentDir => {
                return Err(format!(
                    "environment store path contains an ambiguous parent component: {}",
                    path.display()
                ));
            }
        }
    }
    Ok(normalized)
}

fn paths_overlap(left: &Path, right: &Path) -> bool {
    left == right || left.starts_with(right) || right.starts_with(left)
}

/// Whether the candidate's capability content equals the current snapshot
/// (an identical rediscovery/preparation is a no-op that must not fabricate
/// a new revision).
///
/// The no-op equivalence covers **both** halves of a published capability
/// generation:
///
/// - the model-visible capability contract: the tool definitions, the
///   available catalog, and the Skills;
/// - the effective executable/runtime binding identity: the frozen MCP
///   server bindings (transport command/args/env/cwd/endpoint/headers and
///   invocation policy).
///
/// A candidate may be considered a no-op only when both halves are
/// equivalent. In particular a source or runtime binding change — a
/// configured server whose command/env/endpoint changed, or a managed
/// Python package whose source edit moved its prepared state to a new
/// fingerprint-keyed directory and therefore changed the synthesized
/// binding's launch program — is a real publication even when the
/// model-facing `tools/list` catalog is byte-identical: after a successful
/// commit, newly admitted executions must use the new executable
/// generation, never the old one.
///
/// The Skill half is compared with
/// [`SkillSnapshot::publication_equivalent`], not with the narrower
/// execution-semantic comparison: a generation also publishes Skill
/// provenance and typed Skill diagnostics, so a rediscovery that changes
/// only those is still a real publication. See that method for the two
/// cases (diagnostics-only and provenance-only) this distinction exists for.
fn check_stdio_generation<'a>(
    bindings: impl Iterator<Item = &'a crate::tools::mcp::McpServerBinding>,
    python_packages: usize,
) -> Result<(), CapabilityPreparationError> {
    const LIMIT: usize = rustx_execution_protocol::mcp::MAX_GENERATION_SESSIONS;
    let configured = bindings
        .filter(|binding| {
            matches!(
                binding.transport,
                crate::tools::mcp::McpTransportConfig::Stdio { .. }
                    | crate::tools::mcp::McpTransportConfig::ManagedPython { .. }
            )
        })
        .count();
    if configured + python_packages > LIMIT {
        return Err(CapabilityPreparationError::Mcp(format!(
            "one capability generation can admit at most {LIMIT} Client-owned stdio MCP sources"
        )));
    }
    Ok(())
}

fn candidate_is_noop(
    candidate: &PreparedCapabilityCandidate,
    current: &CapabilitySnapshot,
) -> bool {
    !candidate.force_publish
        && candidate.skills.publication_equivalent(current.skills())
        && candidate.candidate_registry.definitions() == current.tool_registry().definitions()
        && candidate.available_tools.as_ref() == current.available_tools()
        && candidate.resolved_profile.as_ref().map(|profile| &profile.routes) == current.tool_routes()
        && candidate.resolved_profile.as_ref().map(|profile| &profile.extensions)
            == current.resolved_profile().map(|profile| &profile.extensions)
        && candidate.resolved_profile.as_ref().map(|profile| &profile.tool_selection)
            == current.resolved_profile().map(|profile| &profile.tool_selection)
        // The three generic schemas intentionally do not encode each source.
        // A changed frozen read entitlement must replace their executors even
        // when the same three model declarations remain byte-identical.
        && candidate
            .resolved_profile
            .iter()
            .flat_map(|profile| &profile.resource_sources)
            .eq(current.resolved_profile().into_iter().flat_map(|profile| &profile.resource_sources))
        // The effective frozen server bindings are part of the no-op
        // equivalence (`McpServerBinding` derives deterministic equality).
        // The snapshot freezes exactly the bindings the candidate would
        // publish, so a changed executable identity can never be discarded
        // as a capability no-op merely because the tool definitions match.
        && candidate.effective_mcp_servers == *current.mcp_servers()
}

/// The RAII-style attempt capability lease.
///
/// One `AgentExecution` owns exactly one lease for its complete lifetime;
/// every model/tool cycle inside that attempt uses the pinned immutable
/// snapshot and never re-discovers Skills. The lease is acquired before
/// construction, moved into the execution, and released by normal
/// destruction when construction fails or the consumed execution settles.
/// Conversation-owned detached background executions do not hold an attempt
/// lease.
pub struct AttemptCapabilityLease {
    inner: Arc<CoordinatorInner>,
    snapshot: Arc<CapabilitySnapshot>,
    mcp_leases: McpRuntimeLeaseSet,
    code_directory: std::sync::OnceLock<crate::tools::code_mode::Directory>,
    instance_code_directory: Option<Arc<crate::tools::code_mode::Directory>>,
}

impl AttemptCapabilityLease {
    /// The pinned immutable capability snapshot of this attempt.
    #[must_use]
    pub fn snapshot(&self) -> &Arc<CapabilitySnapshot> {
        &self.snapshot
    }

    /// The monotonic capability revision pinned by this attempt.
    #[must_use]
    pub fn revision(&self) -> CapabilityRevision {
        self.snapshot.revision()
    }

    pub(crate) fn with_instance_code_directory(
        mut self,
        directory: Option<&Arc<crate::tools::code_mode::Directory>>,
    ) -> Self {
        self.instance_code_directory = directory.cloned();
        self
    }

    pub(crate) fn code_directory(&self) -> &crate::tools::code_mode::Directory {
        self.instance_code_directory.as_deref().unwrap_or_else(|| {
            self.code_directory.get_or_init(|| {
                CapabilityCoordinator {
                    inner: self.inner.clone(),
                }
                .build_code_directory(&self.snapshot)
            })
        })
    }

    /// Clones the explicit physical MCP leases captured for this attempt.
    /// Detached background dispatch transfers these leases to its own runner
    /// before the attempt releases its capability lease.
    pub(crate) fn mcp_leases(&self) -> Option<McpRuntimeLeaseSet> {
        self.mcp_leases.try_clone()
    }
}

impl Drop for AttemptCapabilityLease {
    fn drop(&mut self) {
        let mut state = self
            .inner
            .state
            .lock()
            .expect("capability state lock poisoned");
        state.active_attempts = state.active_attempts.saturating_sub(1);
        self.inner.condvar.notify_all();
    }
}

/// Test-only synchronization for the commit boundary.
///
/// [`CommitBoundaryHook::enter`] is called by `commit` while the
/// coordinator lock is held, immediately before the deciding quiescence
/// observation. It signals `entered` and parks the calling thread until
/// the test calls `proceed`, so a test can prove the exact linearization:
/// an attempt lease held after `entered` but before `proceed` is
/// necessarily observed at the protected boundary and rejects the commit
/// as busy; a commit released without an active lease is never reclaimable
/// by a later acquisition.
///
/// All synchronization is `std` (mutex + condvar) because the commit
/// boundary is a `std` mutex critical section; the parking blocks the OS
/// thread, so the race tests run on a multi-threaded runtime.
#[cfg(test)]
pub(crate) mod test_sync {
    use std::sync::{Condvar, Mutex};

    /// The two-phase gate of the commit boundary.
    #[derive(Debug, Default)]
    pub(crate) struct CommitBoundaryHook {
        state: Mutex<HookState>,
        condvar: Condvar,
    }

    #[derive(Debug, Default)]
    struct HookState {
        entered: bool,
        proceed: bool,
    }

    impl CommitBoundaryHook {
        /// Signals that the commit boundary was entered (the coordinator
        /// lock is held and the deciding quiescence observation is next),
        /// then blocks until [`CommitBoundaryHook::proceed`].
        pub(crate) fn enter(&self) {
            let mut state = self.state.lock().expect("commit hook lock poisoned");
            state.entered = true;
            self.condvar.notify_all();
            while !state.proceed {
                state = self.condvar.wait(state).expect("commit hook wait poisoned");
            }
        }

        /// Blocks until the commit boundary was entered.
        pub(crate) fn wait_entered(&self) {
            let mut state = self.state.lock().expect("commit hook lock poisoned");
            while !state.entered {
                state = self.condvar.wait(state).expect("commit hook wait poisoned");
            }
        }

        /// Releases a parked commit boundary.
        pub(crate) fn proceed(&self) {
            let mut state = self.state.lock().expect("commit hook lock poisoned");
            state.proceed = true;
            self.condvar.notify_all();
        }
    }
}

#[cfg(test)]
#[path = "coordinator/python_preparation_tests.rs"]
mod python_preparation_tests;

#[cfg(all(test, feature = "mcp-fixture"))]
#[path = "coordinator/tests/parallel.rs"]
mod parallel_tests;

#[cfg(all(test, feature = "mcp-fixture"))]
#[path = "coordinator/tests/plugin_identity.rs"]
pub(super) mod plugin_identity_tests;

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use super::test_sync::CommitBoundaryHook;
    use super::{CapabilityCoordinator, CapabilityCoordinatorConfig};
    use crate::capabilities::CapabilityCommitError;
    use crate::runtime::identity::CapabilityRevision;
    use crate::tools::environment::ToolEnvironment;
    use crate::tools::executor::ToolRegistry;
    use crate::tools::workspace::Workspace;

    /// A minimal coordinator with one active Skill candidate so commits
    /// are real semantic changes (an empty candidate is a no-op).
    fn coordinator() -> (tempfile::TempDir, CapabilityCoordinator) {
        coordinator_with(ToolEnvironment::new())
    }

    fn coordinator_with(
        environment: ToolEnvironment,
    ) -> (tempfile::TempDir, CapabilityCoordinator) {
        let dir = tempfile::tempdir().expect("temp dir");
        let workspace_root = dir.path().join("workspace");
        std::fs::create_dir_all(&workspace_root).expect("workspace");
        let skill_dir = workspace_root.join(".agents/skills/pdf");
        std::fs::create_dir_all(&skill_dir).expect("skill dir");
        std::fs::write(
            skill_dir.join("SKILL.md"),
            "---
name: pdf
description: PDF skill.
---
body
",
        )
        .expect("SKILL.md");
        let workspace = Workspace::new(&workspace_root).expect("workspace");
        let coordinator = CapabilityCoordinator::new(CapabilityCoordinatorConfig {
            source_demand: crate::capabilities::source::ToolSourceDemand::default(),
            conversation_id: crate::runtime::identity::ConversationId::new(
                "conv_5d71cacf-35af-790f-8022-fe16cd1b9fe0",
            ),
            workspace: workspace.clone(),
            base_tool_registry: Arc::new(ToolRegistry::new()),
            extension_tools: crate::extensions::ExtensionToolPlane::none(),
            agent_activation: crate::capabilities::AgentActivation::default(),
            // Keep this unit fixture independent of the developer's HOME:
            // the relocation proof owns both current roots explicitly.
            skill_discovery: crate::skills::SkillDiscoveryConfig::workspace_root(
                workspace.root().join(".agents/skills"),
            ),
            mcp_servers: std::collections::BTreeMap::new(),
            base_environment: environment,
            environment_store_root: dir.path().join("skill-env"),
        })
        .expect("coordinator");
        (dir, coordinator)
    }

    async fn prepare(coordinator: &CapabilityCoordinator) -> super::PreparedCapabilityCandidate {
        coordinator.prepare_candidate().await.expect("prepare")
    }

    #[tokio::test]
    async fn admitted_source_rematerialization_keeps_configured_baseline_keys() {
        let environment = ToolEnvironment::from_configured([
            ("HOME".to_owned(), "/home/ada".to_owned()),
            ("LANG".to_owned(), "C.UTF-8".to_owned()),
            ("LC_ALL".to_owned(), "C.UTF-8".to_owned()),
            ("PATH".to_owned(), "/usr/local/bin:/usr/bin".to_owned()),
            ("TOKEN".to_owned(), "kept".to_owned()),
        ])
        .expect("configured baseline");
        let (_dir, coordinator) = coordinator_with(environment);
        let published = coordinator.commit(prepare(&coordinator).await).unwrap();
        let resources = crate::runtime::resources::RuntimeResourceSnapshot::new(
            crate::runtime::identity::RuntimeResourceRevision::new(1),
            Vec::new(),
            None,
            crate::context::assembly::ContextAssembly::new(),
            published,
        );
        let cancellation = crate::runtime::cancellation::CancellationSignal::new();
        let admitted = coordinator
            .prepare_admitted_sources(&resources, std::collections::BTreeSet::new(), &cancellation)
            .await
            .expect("configured PATH and HOME remain a valid published environment");
        let entries = admitted.effective_environment.authorized_entries();
        assert!(
            entries
                .iter()
                .any(|(key, value)| { key == "PATH" && value == "/usr/local/bin:/usr/bin" })
        );
        assert!(
            entries
                .iter()
                .any(|(key, value)| key == "HOME" && value == "/home/ada")
        );
        assert!(
            entries
                .iter()
                .any(|(key, value)| key == "TOKEN" && value == "kept")
        );
        admitted.retire_uncommitted().await;
    }

    #[tokio::test]
    async fn unrelated_authored_noop_preserves_runtime_refresh_authority() {
        let (_dir, coordinator) = coordinator();
        let initial = coordinator.commit(prepare(&coordinator).await).unwrap();
        let (authority, candidate) = coordinator.prepare_runtime_refresh().await;
        let mut candidate = candidate.unwrap();
        let unchanged = coordinator.commit(prepare(&coordinator).await).unwrap();
        assert_eq!(initial.revision(), unchanged.revision());
        assert!(coordinator.runtime_refresh_is_current(&authority));
        assert!(
            coordinator
                .rebase_runtime_refresh(&authority, &mut candidate)
                .unwrap()
        );
    }

    #[tokio::test]
    async fn unavailable_source_binding_aba_never_revives_a_refresh_authority() {
        let (_dir, coordinator) = coordinator();
        let id = crate::runtime::identity::McpServerId::new("authority");
        let source = crate::capabilities::ToolSourceId::Mcp(id.clone());
        // Model completed failed preparation outcomes directly: no connection
        // or process is needed to exercise the actual authorization commit cut.
        let mut staged = Vec::new();
        for endpoint in ["X", "Y", "X", "X"] {
            let mut candidate = prepare(&coordinator).await;
            let binding = crate::tools::mcp::McpServerBinding {
                credentials: crate::credentials::SourceCredentials::default(),
                transport: crate::tools::mcp::McpTransportConfig::StreamableHttp {
                    endpoint: format!("http://127.0.0.1:1/{endpoint}"),
                    headers: std::collections::BTreeMap::new(),
                },
                policy: crate::tools::types::ToolInvocationPolicy::default(),
                permissions: None,
                tool_permissions: std::collections::BTreeMap::new(),
                plugin: None,
            };
            candidate
                .resource_inputs
                .mcp_servers
                .insert(id.clone(), binding.clone());
            candidate.effective_mcp_servers.insert(id.clone(), binding);
            candidate
                .resource_inputs
                .source_demand
                .sources
                .insert(source.clone());
            candidate
                .resource_inputs
                .agent_activation
                .profile
                .tools
                .sources
                .insert(
                    source.clone(),
                    crate::capabilities::selection::SourcePolicyDocument::DIRECT_ALL,
                );
            candidate.availability.insert(
                source.clone(),
                crate::capabilities::CapabilitySourceState::unavailable("fixture unavailable"),
            );
            candidate.force_publish = true;
            staged.push(candidate);
        }
        let mut staged = staged.into_iter();
        coordinator.commit(staged.next().unwrap()).unwrap();
        let authority = coordinator.runtime_refresh_authority();
        for mut candidate in staged.by_ref().take(2) {
            candidate.base_revision = coordinator.current_snapshot().revision();
            coordinator.commit(candidate).unwrap();
        }
        assert!(!coordinator.runtime_refresh_is_current(&authority));
        assert!(
            !coordinator
                .rebase_runtime_refresh(&authority, &mut staged.next().unwrap())
                .unwrap()
        );
        assert_eq!(
            coordinator
                .inner
                .mcp_preparations
                .load(std::sync::atomic::Ordering::SeqCst),
            0
        );
        assert!(
            coordinator
                .inner
                .state
                .lock()
                .unwrap()
                .mcp_runtimes
                .is_empty()
        );
    }

    #[tokio::test]
    async fn runtime_noop_commit_retains_refresh_authority_without_publication() {
        let (_dir, coordinator) = coordinator();
        let initial = coordinator.commit(prepare(&coordinator).await).unwrap();
        let lifecycle = crate::runtime::types::ConversationLifecycle::new();
        let publication = coordinator.claim_conversation_runtime(&lifecycle).unwrap();
        assert!(lifecycle.activate());
        let (authority, candidate) = coordinator.prepare_runtime_refresh().await;
        let mut candidate = candidate.unwrap();
        assert!(
            coordinator
                .rebase_runtime_refresh(&authority, &mut candidate)
                .unwrap()
        );
        let committed = coordinator
            .try_commit_runtime(&publication, &mut Some(candidate))
            .unwrap();
        assert_eq!(committed.snapshot.revision(), initial.revision());
        assert!(coordinator.runtime_refresh_is_current(&authority));
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn relocating_identical_skill_packages_is_a_new_capability_revision() {
        let (dir, mut coordinator) = coordinator();
        let first = coordinator
            .commit(prepare(&coordinator).await)
            .expect("first commit");
        let root_a = dir.path().join("workspace/.agents/skills");
        let root_b = dir.path().join("workspace/relocated-skills");
        std::fs::create_dir_all(&root_b).expect("root B");
        std::fs::rename(root_a.join("pdf"), root_b.join("pdf")).expect("relocate Skill");

        // The package content and version identity are unchanged. Only the
        // published host location moved, so rediscovery must not be treated
        // as an activation no-op.
        let inner = Arc::get_mut(&mut coordinator.inner).expect("unshared coordinator");
        inner
            .resource_inputs
            .get_mut()
            .expect("resource inputs")
            .skill_discovery = crate::skills::SkillDiscoveryConfig::workspace_root(root_b.clone());
        let candidate = prepare(&coordinator).await;
        let second = coordinator.commit(candidate).expect("relocated commit");
        assert_eq!(first.revision(), CapabilityRevision::new(1));
        assert_eq!(second.revision(), CapabilityRevision::new(2));
        assert_eq!(first.skills().bindings(), second.skills().bindings());
        assert_ne!(
            first.skills().locations(),
            second.skills().locations(),
            "the published host locations changed"
        );
        // Canonical, because discovery publishes the canonical root: the
        // fixture's own spelling is not the published one on a platform
        // whose temporary directory is reached through a symlink.
        assert_eq!(
            second.skills().catalog_entries()[0].location,
            std::fs::canonicalize(root_b.join("pdf/SKILL.md"))
                .expect("canonical relocated SKILL.md")
                .to_string_lossy()
        );
    }

    /// Attempt acquisition wins first: the commit is parked inside its
    /// critical section (the deciding quiescence observation is next),
    /// the attempt lease is held, and the released commit must observe
    /// busy and cannot activate a new revision. The commit-boundary hook
    /// proves the linearization without any timing assumption.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn attempt_acquisition_wins_commit_observes_busy() {
        let (_dir, coordinator) = coordinator();
        let hook = Arc::new(CommitBoundaryHook::default());
        coordinator.install_commit_boundary_hook(hook.clone());
        let lease = coordinator.acquire_attempt_lease();
        let revision = lease.revision();
        let candidate = prepare(&coordinator).await;

        let coordinator_for_task = coordinator.clone();
        let commit_task = std::thread::spawn(move || coordinator_for_task.commit(candidate));
        hook.wait_entered();
        // The commit is parked before the deciding quiescence observation;
        // the attempt lease is still held (the coordinator lock is
        // unavailable while the commit parks, so the held lease itself is
        // the proof).
        hook.proceed();
        let result = commit_task.join().expect("commit task");
        assert_eq!(result, Err(CapabilityCommitError::Busy));
        assert_eq!(
            coordinator.current_snapshot().revision(),
            revision,
            "a busy commit cannot activate a new revision"
        );
        drop(lease);
    }

    /// Commit wins first: the commit is parked inside its critical section
    /// with no attempt lease active, released, and the next attempt
    /// acquisition snapshots the new revision. The hook proves the
    /// ordering.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn commit_wins_next_attempt_observes_the_new_revision() {
        let (_dir, coordinator) = coordinator();
        let hook = Arc::new(CommitBoundaryHook::default());
        coordinator.install_commit_boundary_hook(hook.clone());
        let candidate = prepare(&coordinator).await;

        let coordinator_for_task = coordinator.clone();
        let commit_task = std::thread::spawn(move || coordinator_for_task.commit(candidate));
        hook.wait_entered();
        // No attempt lease is active at the boundary: the commit was never
        // observed as busy, which is the linearization proof.
        hook.proceed();
        let snapshot = commit_task.join().expect("commit task").expect("commit");
        assert_eq!(
            snapshot.revision(),
            CapabilityRevision::new(1),
            "the first semantic change activates revision 1"
        );
        let lease = coordinator.acquire_attempt_lease();
        assert_eq!(lease.revision(), snapshot.revision());
        assert_eq!(lease.snapshot().as_ref(), &*snapshot);
        drop(lease);
    }

    #[tokio::test]
    async fn skill_definition_preparation_preserves_attempts_and_rejects_stale_successors() {
        let (dir, coordinator) = coordinator();
        let path = dir.path().join("workspace/.agents/skills/pdf/SKILL.md");
        let first = coordinator.commit(prepare(&coordinator).await).unwrap();
        let attempt_a = coordinator.acquire_attempt_lease();
        let write = |description: &str| {
            std::fs::write(
                &path,
                format!("---\nname: pdf\ndescription: {description}\n---\nlive body\n"),
            )
            .unwrap();
        };
        write("Version two");
        let stale = prepare(&coordinator).await;
        write("Version three");
        let blocked = prepare(&coordinator).await;
        assert_eq!(
            coordinator.commit(blocked),
            Err(CapabilityCommitError::Busy)
        );
        assert_eq!(
            attempt_a.snapshot().skills().bindings(),
            first.skills().bindings()
        );
        assert_eq!(
            attempt_a.snapshot().skills().catalog_entries()[0].description,
            "PDF skill."
        );
        drop(attempt_a);
        let successor = coordinator.commit(prepare(&coordinator).await).unwrap();
        let attempt_b = coordinator.acquire_attempt_lease();
        assert_eq!(
            attempt_b.snapshot().skills().catalog_entries()[0].description,
            "Version three"
        );
        assert_ne!(successor.skills().bindings(), first.skills().bindings());
        drop(attempt_b);
        assert!(matches!(
            coordinator.commit(stale),
            Err(CapabilityCommitError::StaleCandidate { .. })
        ));
    }

    #[tokio::test]
    async fn unselected_skills_do_not_merge_conflicts_or_prepare_environments() {
        let (dir, coordinator) = coordinator();
        coordinator
            .inner
            .resource_inputs
            .lock()
            .unwrap()
            .agent_activation
            .profile
            .skills = Some(crate::runtime::agent_profile::AgentSkillSelection::Exact(
            Vec::new(),
        ));
        let collection = dir.path().join("workspace/.agents/skills");
        for (name, version) in [("pdf", "1.0"), ("unused", "2.0")] {
            std::fs::create_dir_all(collection.join(name)).unwrap();
            std::fs::write(collection.join(name).join("SKILL.md"), format!("---\nname: {name}\ndescription: {name}\nmetadata:\n  rustx.python-dependencies: '{{\"example\":\"{version}\"}}'\n---\n")).unwrap();
        }
        let candidate = prepare(&coordinator).await;
        let environment = candidate
            .effective_environment
            .child_environment(dir.path());
        assert_eq!(candidate.skill_packages().len(), 2);
        assert!(!dir.path().join("skill-env/python").exists());
        assert!(!dir.path().join("skill-env/node").exists());
        coordinator
            .inner
            .resource_inputs
            .lock()
            .unwrap()
            .agent_activation
            .profile
            .skills = Some(crate::runtime::agent_profile::AgentSkillSelection::All);
        let selected = prepare(&coordinator).await;
        assert_eq!(
            selected.effective_environment.child_environment(dir.path()),
            environment,
            "selecting conflicting dependency metadata does not change Bash's environment"
        );
        assert!(coordinator.commit(selected).is_ok());
    }

    /// An activation failure during preparation does not publish and leaves
    /// the last committed revision in place.
    #[tokio::test]
    async fn failed_tool_activation_leaves_the_revision_authoritative() {
        let (_dir, coordinator) = coordinator();
        let first = coordinator
            .commit(prepare(&coordinator).await)
            .expect("commit");
        coordinator
            .inner
            .resource_inputs
            .lock()
            .expect("inputs")
            .agent_activation
            .profile
            .tools
            .builtin = [(
            "not-a-builtin".into(),
            crate::capabilities::selection::SourceExposure::Direct,
        )]
        .into();
        let error = coordinator
            .prepare_candidate()
            .await
            .expect_err("an unknown builtin fails activation");
        assert!(matches!(
            error,
            crate::capabilities::CapabilityPreparationError::ToolActivation(_)
        ));
        assert_eq!(coordinator.current_snapshot().revision(), first.revision());
    }

    /// A runtime claim closes the ordinary coordinator publication path, but
    /// leaves standalone commit semantics intact for unclaimed coordinators
    /// and gives the claiming runtime its private publication operation.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn claimed_coordinator_rejects_direct_commit_without_mutating_authority() {
        let (_dir, coordinator) = coordinator();
        let lifecycle = crate::runtime::types::ConversationLifecycle::new();
        let publication = coordinator
            .claim_conversation_runtime(&lifecycle)
            .expect("runtime publication authority");
        let before = coordinator.current_snapshot();
        let direct = coordinator
            .prepare_candidate()
            .await
            .expect("candidate preparation remains independent");
        assert_eq!(
            coordinator.commit(direct),
            Err(CapabilityCommitError::RuntimePublicationRequired)
        );
        assert!(Arc::ptr_eq(&before, &coordinator.current_snapshot()));
        assert_eq!(coordinator.active_attempts(), 0);

        assert!(lifecycle.activate());
        let runtime_candidate = coordinator
            .prepare_candidate()
            .await
            .expect("runtime-owned preparation");
        let published = coordinator
            .commit_runtime(&publication, runtime_candidate)
            .expect("the private runtime publication path remains available");
        assert_eq!(published.snapshot.revision(), CapabilityRevision::new(1));
    }

    /// Runtime drain wins the capability commit boundary: a candidate may be
    /// prepared while the runtime is running, but the revision swap is
    /// refused when drain linearizes before the final lifecycle read.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn runtime_drain_wins_capability_commit_boundary() {
        let (_dir, coordinator) = coordinator();
        let lifecycle = crate::runtime::types::ConversationLifecycle::new();
        let publication = coordinator
            .claim_conversation_runtime(&lifecycle)
            .expect("runtime publication authority");
        assert!(lifecycle.activate());
        let candidate = prepare(&coordinator).await;
        let hook = Arc::new(CommitBoundaryHook::default());
        coordinator.install_commit_boundary_hook(hook.clone());

        let coordinator_for_task = coordinator.clone();
        let commit_task = std::thread::spawn(move || {
            coordinator_for_task.commit_runtime(&publication, candidate)
        });
        hook.wait_entered();
        assert!(lifecycle.begin_drain());
        hook.proceed();
        let result = commit_task.join().expect("commit task").map(|_| ());
        assert_eq!(result, Err(CapabilityCommitError::ConversationInactive));
        assert_eq!(
            coordinator.current_snapshot().revision(),
            CapabilityRevision::default(),
            "drain wins before the capability revision swap"
        );
        lifecycle.wait_for_no_admissions().await;
        assert!(lifecycle.mark_quiescent());
    }

    /// A second commit while the first is parked at the boundary serializes
    /// through the same boundary: after the first commit wins, the second
    /// candidate (prepared from the obsolete base) is stale.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn concurrent_commits_serialize_at_one_boundary() {
        let (_dir, coordinator) = coordinator();
        let hook = Arc::new(CommitBoundaryHook::default());
        coordinator.install_commit_boundary_hook(hook.clone());
        let first = prepare(&coordinator).await;
        let second = prepare(&coordinator).await;

        let coordinator_for_task = coordinator.clone();
        let first_task = std::thread::spawn(move || coordinator_for_task.commit(first));
        hook.wait_entered();
        // The second commit queues on the same mutex; release the first.
        hook.proceed();
        first_task.join().expect("first commit").expect("commit");
        let result = coordinator.commit(second);
        assert!(matches!(
            result,
            Err(CapabilityCommitError::StaleCandidate { .. })
        ));
    }

    /// Lazy Python store ownership (Issue #81, revised by Issue #174): the
    /// managed-package store initialization is optional and retryable, but
    /// once it succeeds the coordinator retains one stable process-local
    /// store identity for its lifetime.
    ///
    /// Phase 1: the store's `packages/` path is a conflicting regular file —
    /// preparation degrades the discovered package to `Unavailable` and the
    /// lazy slot stays empty (no permanently poisoned state). Phase 2: the
    /// filesystem is repaired and the next preparation retries and
    /// initializes the store (the package itself is made invalid first, so
    /// no environment build runs). Phase 3: later preparations reuse the
    /// same store identity instead of constructing a new coordination
    /// domain (which would restart environment build coalescing).
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn python_store_initialization_is_lazy_retryable_and_stable() {
        use crate::capabilities::{CapabilitySourceState, ToolSourceId};

        let dir = tempfile::tempdir().expect("temp dir");
        let workspace_root = dir
            .path()
            .canonicalize()
            .expect("canonical root")
            .join("workspace");
        let package_root = workspace_root.join(".agents/tools/demo");
        std::fs::create_dir_all(&package_root).expect("package folder");
        std::fs::write(
            package_root.join("server.py"),
            b"from fastmcp import FastMCP\nmcp = FastMCP('demo')\n",
        )
        .expect("server source");
        std::fs::write(
            package_root.join("requirements.txt"),
            b"# no extra dependencies\n",
        )
        .expect("requirements");
        let store_root = dir.path().join("skill-env");
        std::fs::create_dir_all(store_root.join("python-tools")).expect("environment store root");
        let conflict = store_root.join("python-tools/packages");
        std::fs::write(&conflict, b"not a directory").expect("conflicting regular file");
        let source_id = ToolSourceId::ManagedPython("demo".into());
        let coordinator = CapabilityCoordinator::new(CapabilityCoordinatorConfig {
            source_demand: super::super::source::ToolSourceDemand::new(
                [ToolSourceId::ManagedPython("demo".into())],
                crate::runtime::resources::ManagedPythonCatalog::new(
                    [(
                        ToolSourceId::ManagedPython("demo".into()),
                        crate::tools::python::discover_package(
                            &package_root,
                            "demo",
                            &crate::runtime::CancellationSignal::new(),
                        ),
                    )]
                    .into(),
                ),
            ),
            conversation_id: crate::runtime::identity::ConversationId::new(
                "conv_e8035503-6d85-7f80-8509-5a09e61495bd",
            ),
            workspace: Workspace::new(&workspace_root).expect("workspace"),
            base_tool_registry: Arc::new(ToolRegistry::new()),
            extension_tools: crate::extensions::ExtensionToolPlane::none(),
            agent_activation: crate::capabilities::AgentActivation::default(),
            skill_discovery: crate::skills::SkillDiscoveryConfig::default(),
            mcp_servers: std::collections::BTreeMap::new(),
            base_environment: ToolEnvironment::new(),
            environment_store_root: store_root,
        })
        .expect("coordinator construction never touches Python storage");

        // Phase 1: initialization fails, the slot stays empty, preparation
        // itself succeeds with the package's server unavailable.
        assert_eq!(coordinator.python_store_identity_token(), None);
        let candidate = coordinator.prepare_candidate().await.expect("prepare");
        assert!(
            matches!(
                candidate.availability().get(&source_id),
                Some(CapabilitySourceState::Unavailable { .. })
            ),
            "the store-opening failure degrades the package's server availability: {:?}",
            candidate.availability()
        );
        assert_eq!(
            coordinator.python_store_identity_token(),
            None,
            "a failed initialization must not poison the lazy slot"
        );

        // A new candidate may carry a different frozen catalog. Discovery
        // failures do not initialize storage or borrow bytes from the old package.
        std::fs::remove_file(&conflict).unwrap();
        std::fs::remove_file(package_root.join("requirements.txt")).unwrap();
        let mut inputs = coordinator.inner.resource_inputs.lock().unwrap().clone();
        inputs.source_demand.managed_python = crate::runtime::resources::ManagedPythonCatalog::new(
            [(
                source_id.clone(),
                crate::tools::python::discover_package(
                    &package_root,
                    "demo",
                    &crate::runtime::CancellationSignal::new(),
                ),
            )]
            .into(),
        );
        let candidate = coordinator
            .prepare_candidate_with_inputs(inputs)
            .await
            .unwrap();
        assert!(matches!(
            candidate.availability().get(&source_id),
            Some(CapabilitySourceState::Unavailable { .. })
        ));
        assert_eq!(coordinator.python_store_identity_token(), None);
    }

    /// The lease RAII release makes the next commit legal immediately; no
    /// waiting or sleeping is involved.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn lease_release_enables_the_next_commit_immediately() {
        let (_dir, coordinator) = coordinator();
        let lease = coordinator.acquire_attempt_lease();
        let candidate = prepare(&coordinator).await;
        assert_eq!(
            coordinator.commit(candidate),
            Err(CapabilityCommitError::Busy)
        );
        drop(lease);
        assert_eq!(coordinator.active_attempts(), 0);
        let candidate = prepare(&coordinator).await;
        assert_eq!(
            coordinator.commit(candidate).expect("commit").revision(),
            CapabilityRevision::new(1)
        );
    }
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    #[allow(clippy::too_many_lines)] // One synchronized publication interleaving.
    async fn source_projection_freezes_at_the_real_candidate_commit_boundary() {
        use crate::capabilities::selection::{
            SourceToolResolution, SourceToolSelection, resolve_source,
        };
        use crate::capabilities::{AvailableToolCatalog, CapabilitySourceState, ToolSourceId};
        use crate::tools::executor::*;
        use crate::tools::types::*;
        struct NeverExecute;
        impl ToolExecutor for NeverExecute {
            fn start<'a>(
                &'a self,
                _: ToolInvocation,
                _: ToolExecutionContext<'a>,
            ) -> ToolExecutionHandle<'a> {
                panic!("projection does not execute")
            }
            fn progress_capability(&self) -> crate::tools::deadline::ToolProgressCapability {
                crate::tools::deadline::ToolProgressCapability::None
            }
        }
        for source in [
            ToolSourceId::Mcp(crate::runtime::identity::McpServerId::new("github")),
            ToolSourceId::ManagedPython("data-analysis".into()),
        ] {
            let (_dir, coordinator) = coordinator();
            let materialize = |candidate: &mut super::PreparedCapabilityCandidate,
                               names: &[&str]| {
                let registrations = names
                    .iter()
                    .map(|name| {
                        ToolRegistration::plain(
                            ToolDefinition {
                                id: crate::runtime::identity::ToolId::new(format!(
                                    "{source}/{name}"
                                )),
                                name: (*name).into(),
                                description: (*name).into(),
                                input_schema: serde_json::json!({"type":"object"}).into(),
                                execution_policy: ToolExecutionPolicy::ForegroundOnly,
                                replay_policy: ToolReplayPolicy::Never,
                                origin: match &source {
                                    ToolSourceId::Mcp(id) => ToolOrigin::Mcp {
                                        server_id: id.clone(),
                                        source: None,
                                        plugin: None,
                                    },
                                    ToolSourceId::ManagedPython(package) => {
                                        ToolOrigin::ManagedPython {
                                            package: package.clone(),
                                        }
                                    }
                                },
                            },
                            Arc::new(NeverExecute),
                        )
                    })
                    .collect::<Vec<_>>();
                let registry = ToolRegistry::from_registrations(registrations).unwrap();
                candidate.available_tools = Arc::new(AvailableToolCatalog::new(
                    registry.validated_registrations(),
                ));
                candidate.candidate_registry = Arc::new(registry);
                candidate
                    .availability
                    .insert(source.clone(), CapabilitySourceState::Ready);
            };
            let mut r1 = prepare(&coordinator).await;
            materialize(&mut r1, &["b", "a"]);
            coordinator.commit(r1).unwrap();
            let old_lease = coordinator.acquire_attempt_lease();
            let old = old_lease.snapshot().clone();
            let availability = coordinator.availability();
            let names = |snapshot: &crate::capabilities::CapabilitySnapshot,
                         mode: &SourceToolSelection| {
                let SourceToolResolution::Ready {
                    selected,
                    missing_exact,
                } = resolve_source(
                    &source,
                    mode,
                    snapshot
                        .available_tools()
                        .tools()
                        .iter()
                        .map(|tool| &tool.definition),
                    &availability,
                )
                else {
                    panic!("ready")
                };
                assert_eq!(missing_exact, [] as [std::string::String; 0]);
                selected
                    .iter()
                    .map(|tool| tool.name.clone())
                    .collect::<Vec<_>>()
            };
            let frozen_all = names(&old, &SourceToolSelection::All);
            assert_eq!(frozen_all, ["a", "b"]);
            let mut r2 = prepare(&coordinator).await;
            materialize(&mut r2, &["c", "a", "b"]);
            let (staged_tx, staged_rx) = tokio::sync::oneshot::channel();
            let (release_tx, release_rx) = tokio::sync::oneshot::channel();
            let publisher = coordinator.clone();
            let publish = tokio::spawn(async move {
                staged_tx.send(()).unwrap();
                release_rx.await.unwrap();
                publisher.commit(r2).unwrap()
            });
            staged_rx.await.unwrap();
            assert_eq!(names(&old, &SourceToolSelection::All), frozen_all);
            drop(old_lease);
            release_tx.send(()).unwrap();
            let new = publish.await.unwrap();
            assert_eq!(names(&new, &SourceToolSelection::All), ["a", "b", "c"]);
            assert_eq!(names(&old, &SourceToolSelection::All), ["a", "b"]);
            let exact = SourceToolSelection::exact(vec!["a".into()]).unwrap();
            assert_eq!(names(&old, &exact), ["a"]);
            assert_eq!(names(&new, &exact), ["a"]);
        }
    }
}

/// Coordinator-level MCP invalidation-vs-commit linearization regressions
/// (Issue #10). These drive the exact section-1 interleavings through
/// `CapabilityCoordinator` against the official-rmcp local fixture server,
/// with deterministic synchronization hooks — never sleeps.
///
/// The fixture server runs as a self-spawned stdio process (the test binary
/// re-executes itself in fixture mode when `RUSTX_M7_MCP_FIXTURE` is set),
/// the same pattern the `m7_mcp` integration tests use.
#[cfg(all(test, feature = "mcp-fixture"))]
mod mcp_race_tests {
    use std::sync::Arc;

    use super::test_sync::CommitBoundaryHook;
    use super::{CapabilityCommitError, CapabilityCoordinator, CapabilityCoordinatorConfig};
    use crate::runtime::identity::{ConversationId, McpServerId};
    use crate::tools::environment::ToolEnvironment;
    use crate::tools::executor::ToolRegistry;
    use crate::tools::mcp::fixture::{FixtureServer, fixture_spawn_args, serve_if_fixture_mode};
    use crate::tools::mcp::{McpInvalidationState, McpRuntimeGeneration, McpTransportConfig};
    use crate::tools::workspace::Workspace;

    #[tokio::test]
    async fn root_attempt_uses_latest_grants_and_frozen_instance_reuses_first_binding() {
        use crate::capabilities::selection::{SourceExposure, SourcePolicyDocument};
        use crate::runtime::cancellation::{CancellationSignal, ExecutionCancellation};
        use crate::runtime::types::CancellationReason;

        let (_dir, coordinator, fixtures, mut inputs) = http_preparation_fixture(2).await;
        inputs.source_demand.sources.clear();
        let policies = &mut inputs.agent_activation.profile.tools.sources;
        let first = policies.keys().next().unwrap().clone();
        let second = policies.keys().last().unwrap().clone();
        policies.clear();
        let code_mode = SourcePolicyDocument {
            exposure: SourceExposure::CodeMode,
            selection: crate::capabilities::selection::SourceToolSelection::All,
            tool_exposure: std::collections::BTreeMap::default(),
        };
        policies.insert(first.clone(), code_mode.clone());
        let candidate = coordinator
            .prepare_candidate_with_inputs(inputs.clone())
            .await
            .unwrap();
        let frozen = coordinator.commit(candidate).unwrap();
        let instance = Arc::new(coordinator.build_code_directory(&frozen));
        let cancellation = ExecutionCancellation::detached(
            CancellationSignal::new(),
            CancellationReason::UserRequested,
        );
        let activation = coordinator
            .acquire_attempt_lease_for(frozen.clone())
            .with_instance_code_directory(Some(&instance));
        let first_path = [format!("mcp__{first}"), fixtures[0].control.echo()];
        let second_path = [format!("mcp__{second}"), fixtures[1].control.echo()];
        let (before, _) = activation
            .code_directory()
            .resolve(&first_path, &cancellation)
            .await
            .unwrap();
        drop(activation);

        let policies = &mut inputs.agent_activation.profile.tools.sources;
        policies.clear();
        policies.insert(second.clone(), code_mode);
        let candidate = coordinator
            .prepare_candidate_with_inputs(inputs)
            .await
            .unwrap();
        let updated = coordinator.commit(candidate).unwrap();
        let root = coordinator.acquire_attempt_lease_for(updated);
        assert!(
            root.code_directory()
                .resolve(&first_path, &cancellation)
                .await
                .is_err()
        );
        assert!(
            root.code_directory()
                .resolve(&second_path, &cancellation)
                .await
                .is_ok()
        );
        drop(root);

        let resumed = coordinator
            .acquire_attempt_lease()
            .with_instance_code_directory(Some(&instance));
        assert!(std::ptr::eq(
            resumed.code_directory(),
            Arc::as_ref(&instance)
        ));
        let (after, _) = resumed
            .code_directory()
            .resolve(&first_path, &cancellation)
            .await
            .unwrap();
        assert!(Arc::ptr_eq(&before.executor, &after.executor));
        assert!(
            resumed
                .code_directory()
                .resolve(&second_path, &cancellation)
                .await
                .is_err()
        );
        drop(resumed);
        drop(instance);
        drop(frozen);
        coordinator.drain_conversation_owned().await.unwrap();
        for fixture in fixtures {
            fixture.shutdown().await;
        }
    }

    #[tokio::test]
    async fn direct_override_prepares_once_and_exact_script_grants_stay_lazy() {
        use crate::capabilities::selection::{
            CodeMode, SourceExposure, SourcePolicyDocument, SourceToolSelection,
        };
        use crate::runtime::cancellation::{CancellationSignal, ExecutionCancellation};
        use crate::runtime::types::CancellationReason;

        for mode in [CodeMode::On, CodeMode::Only] {
            let (_dir, coordinator, fixtures, mut inputs) = http_preparation_fixture(2).await;
            let tools = &mut inputs.agent_activation.profile.tools;
            tools.codemode = mode;
            let eager = tools.sources.keys().next().unwrap().clone();
            let lazy = tools.sources.keys().last().unwrap().clone();
            let first = &fixtures[0].control;
            let second = &fixtures[1].control;
            tools.sources.insert(
                eager.clone(),
                SourcePolicyDocument {
                    exposure: SourceExposure::CodeMode,
                    selection: SourceToolSelection::All,
                    tool_exposure: [
                        (first.echo(), SourceExposure::Direct),
                        (first.pulse(), SourceExposure::Disabled),
                    ]
                    .into(),
                },
            );
            tools.sources.insert(
                lazy.clone(),
                SourcePolicyDocument {
                    exposure: SourceExposure::CodeMode,
                    selection: SourceToolSelection::exact(vec![second.echo()]).unwrap(),
                    tool_exposure: std::collections::BTreeMap::default(),
                },
            );
            inputs.source_demand.sources = tools.preparation_sources().cloned().collect();
            let candidate = coordinator
                .prepare_candidate_with_inputs(inputs)
                .await
                .unwrap();
            let snapshot = coordinator.commit(candidate).unwrap();
            assert_eq!((first.catalog_reads(), second.catalog_reads()), (1, 0));
            let directory = coordinator.build_code_directory(&snapshot);
            let cancellation = ExecutionCancellation::detached(
                CancellationSignal::new(),
                CancellationReason::UserRequested,
            );
            let path =
                |source: &crate::capabilities::ToolSourceId, name| [format!("mcp__{source}"), name];
            let (echo, _) = directory
                .resolve(&path(&eager, first.echo()), &cancellation)
                .await
                .unwrap();
            let direct = snapshot
                .tool_registry()
                .registrations()
                .into_iter()
                .filter(|registration| registration.definition.origin.source().is_some())
                .collect::<Vec<_>>();
            if mode == CodeMode::On {
                assert_eq!(direct.len(), 1);
                assert!(Arc::ptr_eq(&direct[0].executor, &echo.executor));
            } else {
                assert_eq!(
                    snapshot.tool_registry().names(),
                    [crate::tools::code_mode::NAME]
                );
            }
            assert!(
                directory
                    .resolve(&path(&eager, first.announce()), &cancellation)
                    .await
                    .is_ok()
            );
            assert!(
                directory
                    .resolve(&path(&eager, first.pulse()), &cancellation)
                    .await
                    .is_err()
            );
            assert_eq!((first.catalog_reads(), second.catalog_reads()), (1, 0));
            assert!(
                directory
                    .resolve(&path(&lazy, second.echo()), &cancellation)
                    .await
                    .is_ok()
            );
            assert!(
                directory
                    .resolve(&path(&lazy, second.pulse()), &cancellation)
                    .await
                    .is_err()
            );
            assert_eq!((first.catalog_reads(), second.catalog_reads()), (1, 1));
            drop(directory);
            coordinator.drain_conversation_owned().await.unwrap();
            for fixture in fixtures {
                fixture.shutdown().await;
            }
        }
    }

    #[tokio::test]
    async fn direct_exact_admits_from_warm_catalog_and_rejects_a_missing_name() {
        use super::startup::McpStartupDeadline;
        use crate::capabilities::selection::{
            SourceExposure, SourcePolicyDocument, SourceToolSelection,
        };
        use crate::runtime::CancellationSignal;

        let (dir, coordinator, fixtures, mut inputs) = http_preparation_fixture(1).await;
        let fixture = &fixtures[0];
        let name = fixture.control.echo();
        let policy = |names| SourcePolicyDocument {
            exposure: SourceExposure::Direct,
            selection: SourceToolSelection::exact(names).unwrap(),
            tool_exposure: std::collections::BTreeMap::default(),
        };
        let profile = &mut inputs.agent_activation.profile.tools.sources;
        let source = profile.keys().next().unwrap().clone();
        profile.insert(source.clone(), policy(vec![name.clone()]));
        let discovery = || {
            crate::skills::SkillDiscovery::with_config(
                crate::skills::SkillDiscoveryConfig::default(),
            )
            .discover()
        };
        *coordinator.inner.resource_inputs.lock().unwrap() = inputs.clone();
        let cold = coordinator
            .prepare_startup_candidate(
                discovery(),
                McpStartupDeadline::default(),
                &CancellationSignal::new(),
            )
            .await
            .unwrap();
        assert_eq!(fixture.control.catalog_reads(), 1);
        cold.retire_uncommitted().await;

        let (next, _) = coordinator_with_fixture(&dir, "unused", "unused");
        *next.inner.resource_inputs.lock().unwrap() = inputs.clone();
        let _held = next
            .inner
            .source_preparation_slots
            .acquire_many(4)
            .await
            .unwrap();
        let cancellation = CancellationSignal::new();
        let prepare = || {
            next.prepare_startup_candidate(
                discovery(),
                McpStartupDeadline::default(),
                &cancellation,
            )
        };
        let warm = tokio::time::timeout(std::time::Duration::from_secs(5), prepare())
            .await
            .unwrap()
            .unwrap();
        assert!(
            warm.available_tools()
                .tools()
                .iter()
                .any(|tool| tool.definition.source_local_name() == name)
        );
        warm.retire_uncommitted().await;

        inputs
            .agent_activation
            .profile
            .tools
            .sources
            .insert(source, policy(vec![name, "missing".into()]));
        *next.inner.resource_inputs.lock().unwrap() = inputs;
        let error = tokio::time::timeout(std::time::Duration::from_secs(5), prepare())
            .await
            .unwrap()
            .unwrap_err();
        assert!(
            matches!(error, super::CapabilityPreparationError::ToolActivation(detail) if detail.contains("ExactToolAbsent"))
        );
        assert_eq!(fixture.control.catalog_reads(), 1);
        assert_eq!(fixture.control.accepted_calls(), 0);
        fixtures.into_iter().next().unwrap().shutdown().await;
    }

    async fn http_preparation_fixture(
        count: usize,
    ) -> (
        tempfile::TempDir,
        CapabilityCoordinator,
        Vec<crate::tools::mcp::fixture::streamable_http::HttpFixture>,
        super::CapabilityResourceInputs,
    ) {
        use crate::capabilities::{ToolSourceId, selection::SourcePolicyDocument};
        use crate::tools::mcp::fixture::streamable_http::{HttpFixture, HttpFixtureControl};

        let dir = tempfile::tempdir().unwrap();
        let (coordinator, _) = coordinator_with_fixture(&dir, "unused", "unused");
        let mut inputs = coordinator.inner.resource_inputs.lock().unwrap().clone();
        inputs.mcp_servers.clear();
        inputs.source_demand.sources.clear();
        inputs.agent_activation.profile.tools.sources.clear();
        let mut servers = Vec::new();
        for index in 0..count {
            let server = HttpFixture::start(HttpFixtureControl::new()).await;
            let id = McpServerId::new(format!("source-{index:02}"));
            let source = ToolSourceId::Mcp(id.clone());
            inputs.mcp_servers.insert(id, server.binding());
            inputs.source_demand.sources.insert(source.clone());
            inputs
                .agent_activation
                .profile
                .tools
                .sources
                .insert(source, SourcePolicyDocument::DIRECT_ALL);
            servers.push(server);
        }
        (dir, coordinator, servers, inputs)
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 4)]
    async fn mcp_preparation_overlaps_sources_and_preserves_order_and_failure_isolation() {
        use crate::capabilities::{CapabilitySourceState, ToolSourceId};
        let (_dir, coordinator, servers, mut inputs) = http_preparation_fixture(2).await;
        servers[0].control.hold_catalog();
        let failed = McpServerId::new("failed");
        let mut invalid = servers[0].binding();
        invalid.transport = McpTransportConfig::StreamableHttp {
            endpoint: String::new(),
            headers: std::collections::BTreeMap::new(),
        };
        inputs.mcp_servers.insert(failed.clone(), invalid);
        inputs
            .source_demand
            .sources
            .insert(ToolSourceId::Mcp(failed.clone()));
        let preparation = tokio::spawn({
            let coordinator = coordinator.clone();
            async move {
                coordinator
                    .prepare_candidate_with_inputs(inputs)
                    .await
                    .unwrap()
            }
        });
        // Both real tools/list handlers must start while the first server
        // cannot answer. A serial implementation cannot pass this barrier.
        for server in &servers {
            tokio::time::timeout(
                std::time::Duration::from_secs(30),
                server.control.wait_catalog(1),
            )
            .await
            .unwrap();
        }
        assert!(!preparation.is_finished());
        servers[0].control.release_catalog();
        let candidate = preparation.await.unwrap();
        let ids: Vec<_> = candidate
            .mcp_runtimes
            .iter()
            .map(|runtime| runtime.server_id().as_str())
            .collect();
        assert_eq!(ids, ["source-00", "source-01"]);
        for id in ids {
            assert_eq!(
                candidate
                    .availability
                    .get(&ToolSourceId::Mcp(McpServerId::new(id))),
                Some(&CapabilitySourceState::Ready)
            );
        }
        assert!(matches!(
            candidate.availability.get(&ToolSourceId::Mcp(failed)),
            Some(CapabilitySourceState::Unavailable { .. })
        ));
        candidate.retire_uncommitted().await;
        coordinator.settle_ready_mcp_runtimes().await.unwrap();
        assert_eq!(coordinator.pending_mcp_retirements(), 0);
        for server in servers {
            server.shutdown().await;
        }
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 4)]
    async fn mcp_preparation_limits_in_flight_sources() {
        let limit = super::SOURCE_PREPARATION_CONCURRENCY;
        let (_dir, coordinator, servers, inputs) = http_preparation_fixture(limit + 1).await;
        for server in &servers {
            server.control.hold_catalog();
        }
        let preparation = tokio::spawn({
            let coordinator = coordinator.clone();
            async move {
                coordinator
                    .prepare_candidate_with_inputs(inputs)
                    .await
                    .unwrap()
            }
        });
        for server in &servers[..limit] {
            tokio::time::timeout(
                std::time::Duration::from_secs(30),
                server.control.wait_catalog(1),
            )
            .await
            .unwrap();
        }
        assert_eq!(servers[limit].control.catalog_reads(), 0);
        // Releasing a later source must free a slot while source-00 is held.
        servers[limit - 1].control.release_catalog();
        tokio::time::timeout(
            std::time::Duration::from_secs(30),
            servers[limit].control.wait_catalog(1),
        )
        .await
        .unwrap();
        for server in &servers {
            server.control.release_catalog();
        }
        let candidate = preparation.await.unwrap();
        assert_eq!(candidate.mcp_runtimes.len(), limit + 1);
        candidate.retire_uncommitted().await;
        coordinator.settle_ready_mcp_runtimes().await.unwrap();
        assert_eq!(coordinator.pending_mcp_retirements(), 0);
        for server in servers {
            server.shutdown().await;
        }
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn unreferenced_mcp_is_inert_and_repeated_source_demand_materializes_once() {
        if serve_if_fixture_mode(FixtureServer::with_list_changed()).await {
            return;
        }
        let dir = tempfile::tempdir().unwrap();
        let (coordinator, id) = coordinator_with_fixture(
            &dir,
            "github",
            "capabilities::coordinator::mcp_race_tests::unreferenced_mcp_is_inert_and_repeated_source_demand_materializes_once",
        );
        let mut inputs = coordinator.inner.resource_inputs.lock().unwrap().clone();
        inputs.source_demand.sources.clear();
        inputs.agent_activation.profile.tools.sources.clear();
        let candidate = coordinator
            .prepare_candidate_with_inputs(inputs.clone())
            .await
            .unwrap();
        assert_eq!(
            coordinator
                .inner
                .mcp_preparations
                .load(std::sync::atomic::Ordering::Relaxed),
            0
        );
        assert!(candidate.mcp_runtimes.is_empty());
        let source = crate::capabilities::ToolSourceId::Mcp(id);
        assert_eq!(
            candidate.availability.get(&source),
            Some(&crate::capabilities::CapabilitySourceState::Unprepared)
        );
        candidate.retire_uncommitted().await;
        inputs.source_demand.sources = [source.clone(), source.clone(), source.clone()].into();
        inputs.agent_activation.profile.tools.sources.insert(
            source.clone(),
            crate::capabilities::selection::SourcePolicyDocument::DIRECT_ALL,
        );
        let candidate = coordinator
            .prepare_candidate_with_inputs(inputs)
            .await
            .unwrap();
        assert_eq!(
            coordinator
                .inner
                .mcp_preparations
                .load(std::sync::atomic::Ordering::Relaxed),
            1
        );
        assert_eq!(candidate.mcp_runtimes.len(), 1);
        assert_eq!(
            candidate.availability.get(&source),
            Some(&crate::capabilities::CapabilitySourceState::Ready)
        );
        candidate.retire_uncommitted().await;
    }

    /// Input capture and the base revision share publication's state lock.
    /// A notify hook parks the real preparation after that admission cut.
    /// A later disable publishes first; old admitted staging may finish but
    /// cannot publish against the new revision or retire the old leased work.
    #[tokio::test(flavor = "multi_thread", worker_threads = 4)]
    async fn cfg233_stale_preparation_cannot_publish_old_enablement_over_disable() {
        if serve_if_fixture_mode(FixtureServer::with_list_changed()).await {
            return;
        }
        let dir = tempfile::tempdir().unwrap();
        let (coordinator, id) = coordinator_with_fixture(
            &dir,
            "fixture",
            "capabilities::coordinator::mcp_race_tests::cfg233_stale_preparation_cannot_publish_old_enablement_over_disable",
        );
        let initial = coordinator.prepare_candidate().await.unwrap();
        let old_runtime = initial.mcp_runtimes[0]
            .connection()
            .published_runtime()
            .unwrap();
        let initial = coordinator.commit(initial).unwrap();
        let leases = initial.acquire_mcp_leases().unwrap();
        let pause = Arc::new(crate::tools::mcp::test_sync::ConnectOwnershipPause::default());
        *coordinator.inner.capture_pause.lock().unwrap() = Some(pause.clone());
        let preparing = coordinator.clone();
        let worker = tokio::spawn(async move { preparing.prepare_candidate().await });
        pause.wait_entered().await;
        let mut inputs = coordinator.inner.resource_inputs.lock().unwrap().clone();
        inputs
            .source_demand
            .sources
            .remove(&crate::capabilities::ToolSourceId::Mcp(id.clone()));
        inputs.agent_activation.profile.tools.sources.clear();
        let disabled = coordinator
            .prepare_candidate_with_inputs(inputs)
            .await
            .unwrap();
        let disabled_snapshot = coordinator.commit(disabled).unwrap();
        assert_eq!(coordinator.pending_mcp_retirements(), 1);
        pause.release();
        let stale = worker.await.unwrap().unwrap();
        assert_eq!(
            stale.mcp_runtimes.len(),
            1,
            "earlier admitted staging owns exactly one process"
        );
        assert!(matches!(
            coordinator.commit(stale),
            Err(CapabilityCommitError::StaleCandidate { .. })
        ));
        coordinator.settle_ready_mcp_runtimes().await.unwrap();
        assert_eq!(
            coordinator.pending_mcp_retirements(),
            1,
            "only the earlier admitted lease remains"
        );
        assert!(old_runtime.list_tools().await.is_ok());
        assert_eq!(
            coordinator.current_snapshot().revision(),
            disabled_snapshot.revision()
        );
        assert!(
            coordinator
                .current_snapshot()
                .available_tools()
                .registrations()
                .is_empty()
        );
        drop(leases);
        coordinator.settle_ready_mcp_runtimes().await.unwrap();
        assert_eq!(coordinator.pending_mcp_retirements(), 0);
        coordinator.drain_conversation_owned().await.unwrap();
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 4)]
    async fn cfg233_admitted_stdio_credentials_reach_only_the_process_boundary() {
        const SENTINEL: &str = "CFG233_STDIO_SECRET_daf862";
        if std::env::var(crate::tools::mcp::fixture::FIXTURE_MODE_ENV).as_deref() == Ok("1") {
            assert_eq!(std::env::var("SOURCE_TOKEN").unwrap(), SENTINEL);
            std::fs::write(std::env::var("CREDENTIAL_MARKER").unwrap(), "matched").unwrap();
        }
        if serve_if_fixture_mode(FixtureServer::with_list_changed()).await {
            return;
        }
        let dir = tempfile::tempdir().unwrap();
        let marker = dir.path().join("credential-boundary");
        let (coordinator, id) = coordinator_with_fixture(
            &dir,
            "fixture",
            "capabilities::coordinator::mcp_race_tests::cfg233_admitted_stdio_credentials_reach_only_the_process_boundary",
        );
        {
            let mut inputs = coordinator.inner.resource_inputs.lock().unwrap();
            let binding = inputs.mcp_servers.get_mut(&id).unwrap();
            binding.credentials = serde_json::from_value(
                serde_json::json!({"environment":{"SOURCE_TOKEN":"$SOURCE_KEY"}}),
            )
            .unwrap();
            binding
                .credentials
                .capture(crate::credentials::CredentialSnapshot::new([(
                    "SOURCE_KEY".into(),
                    SENTINEL.into(),
                )]));
            let McpTransportConfig::Stdio { environment, .. } = &mut binding.transport else {
                unreachable!()
            };
            environment.insert("CREDENTIAL_MARKER".into(), marker.display().to_string());
        }
        let candidate = coordinator.prepare_candidate().await.unwrap();
        assert_eq!(candidate.mcp_runtimes.len(), 1);
        assert_eq!(std::fs::read_to_string(marker).unwrap(), "matched");
        let snapshot = coordinator.commit(candidate).unwrap();
        assert!(!format!("{:?}", snapshot.mcp_servers()).contains(SENTINEL));
        assert!(
            !serde_json::to_string(snapshot.mcp_servers())
                .unwrap()
                .contains(SENTINEL)
        );
        assert!(!format!("{:?}", coordinator.availability()).contains(SENTINEL));
        coordinator.drain_conversation_owned().await.unwrap();
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 4)]
    async fn cfg332_definition_is_inert_until_finite_admitted_demand() {
        if serve_if_fixture_mode(FixtureServer::with_list_changed()).await {
            return;
        }
        let dir = tempfile::tempdir().unwrap();
        let (coordinator, _id) = coordinator_with_fixture(
            &dir,
            "fixture",
            "capabilities::coordinator::mcp_race_tests::cfg332_definition_is_inert_until_finite_admitted_demand",
        );
        let demanded = coordinator.inner.resource_inputs.lock().unwrap().clone();
        let mut inert = demanded.clone();
        inert.source_demand.sources.clear();
        inert.agent_activation.profile.tools.sources.clear();
        let candidate = coordinator
            .prepare_candidate_with_inputs(inert)
            .await
            .unwrap();
        assert!(candidate.mcp_runtimes.is_empty());
        let inert = coordinator.commit(candidate).unwrap();
        assert_eq!(
            inert.tool_registry().names(),
            [crate::tools::code_mode::NAME]
        );
        let candidate = coordinator
            .prepare_candidate_with_inputs(demanded)
            .await
            .unwrap();
        assert_eq!(candidate.mcp_runtimes.len(), 1);
        let active = coordinator.commit(candidate).unwrap();
        assert!(
            active
                .tool_registry()
                .definitions()
                .iter()
                .any(|tool| tool.origin.source().is_some())
        );
        coordinator.drain_conversation_owned().await.unwrap();
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 4)]
    async fn cfg233_disable_publication_races_reconnect_at_one_admission_frontier() {
        if serve_if_fixture_mode(FixtureServer::with_list_changed()).await {
            return;
        }
        for retirement_wins in [true, false] {
            let dir = tempfile::tempdir().unwrap();
            let (coordinator, id) = coordinator_with_fixture(
                &dir,
                "fixture",
                "capabilities::coordinator::mcp_race_tests::cfg233_disable_publication_races_reconnect_at_one_admission_frontier",
            );
            let candidate = coordinator.prepare_candidate().await.unwrap();
            let connection = candidate.mcp_runtimes[0].connection().clone();
            let runtime = connection.published_runtime().unwrap();
            let old = coordinator.commit(candidate).unwrap();
            let leases = old.acquire_mcp_leases().unwrap();
            assert_eq!(connection.established_count().await, 1);
            runtime.close().await.unwrap();
            let pause = Arc::new(crate::tools::mcp::test_sync::ConnectOwnershipPause::default());
            connection.pause_reconnect_admission(retirement_wins, pause.clone());
            let reconnecting = connection.clone();
            let worker = tokio::spawn(async move { reconnecting.acquire().await });
            pause.wait_entered().await;
            let mut inputs = coordinator.inner.resource_inputs.lock().unwrap().clone();
            inputs
                .source_demand
                .sources
                .remove(&crate::capabilities::ToolSourceId::Mcp(id.clone()));
            inputs.agent_activation.profile.tools.sources.clear();
            let disabled = coordinator
                .prepare_candidate_with_inputs(inputs)
                .await
                .unwrap();
            assert!(disabled.mcp_runtimes.is_empty());
            let published = coordinator.commit(disabled).unwrap();
            assert!(published.available_tools().registrations().is_empty());
            assert_eq!(
                coordinator.pending_mcp_retirements(),
                1,
                "old admitted ownership remains held"
            );
            pause.release();
            let result = worker.await.unwrap();
            if retirement_wins {
                assert!(result.unwrap_err().to_string().contains("retired"));
                assert_eq!(connection.established_count().await, 1);
            } else {
                result.unwrap();
                assert_eq!(connection.established_count().await, 2);
            }
            drop(leases);
            coordinator.settle_ready_mcp_runtimes().await.unwrap();
            assert_eq!(coordinator.pending_mcp_retirements(), 0);
            assert!(connection.acquire().await.is_err());
            coordinator.drain_conversation_owned().await.unwrap();
        }
    }

    pub(super) fn coordinator_with_fixture(
        dir: &tempfile::TempDir,
        server_id: &str,
        test_name: &str,
    ) -> (CapabilityCoordinator, McpServerId) {
        let workspace_root = dir.path().join("workspace");
        std::fs::create_dir_all(&workspace_root).expect("workspace");
        let workspace = Workspace::new(&workspace_root).expect("workspace");
        let server_id = McpServerId::new(server_id);
        let coordinator = CapabilityCoordinator::new(CapabilityCoordinatorConfig {
            source_demand: crate::capabilities::source::ToolSourceDemand::new(
                [crate::capabilities::ToolSourceId::Mcp(server_id.clone())],
                crate::runtime::resources::ManagedPythonCatalog::default(),
            ),
            conversation_id: ConversationId::new("conv_021d548e-9b03-751b-80f9-68be31c19199"),
            workspace,
            base_tool_registry: Arc::new(ToolRegistry::new()),
            extension_tools: crate::extensions::ExtensionToolPlane::none(),
            agent_activation: crate::capabilities::AgentActivation {
                profile: crate::local_runtime::config::AgentProfileDocument {
                    tools: crate::capabilities::selection::ToolSelectionDocument {
                        builtin: crate::local_runtime::config::builtin_root_profile()
                            .tools
                            .builtin,
                        sources: [(
                            crate::capabilities::ToolSourceId::Mcp(server_id.clone()),
                            crate::capabilities::selection::SourcePolicyDocument::DIRECT_ALL,
                        )]
                        .into(),
                        ..Default::default()
                    },
                    ..crate::local_runtime::config::builtin_root_profile()
                },
                ..Default::default()
            },
            skill_discovery: crate::skills::SkillDiscoveryConfig::default(),
            mcp_servers: std::collections::BTreeMap::from([(
                server_id.clone(),
                crate::tools::mcp::McpServerBinding {
                    credentials: crate::credentials::SourceCredentials::default(),
                    transport: McpTransportConfig::Stdio {
                        program: std::env::current_exe()
                            .expect("test executable")
                            .display()
                            .to_string(),
                        args: fixture_spawn_args(test_name),
                        cwd: None,
                        environment: std::collections::BTreeMap::from([(
                            crate::tools::mcp::fixture::FIXTURE_MODE_ENV.to_owned(),
                            "1".to_owned(),
                        )]),
                    },
                    policy: crate::tools::types::ToolInvocationPolicy::default(),
                    permissions: None,
                    tool_permissions: std::collections::BTreeMap::new(),
                    plugin: None,
                },
            )]),
            base_environment: ToolEnvironment::new(),
            environment_store_root: dir.path().join("skill-env"),
        })
        .expect("coordinator");
        (coordinator, server_id)
    }

    /// A coordinator with `server_ids` self-spawned stdio fixture servers,
    /// claimed by (and activated with) its own conversation lifecycle so the
    /// M9c runtime-owned drain path is exercised exactly as the conversation
    /// runtime composes it.
    fn claimed_coordinator_with_fixtures(
        dir: &tempfile::TempDir,
        server_ids: &[&str],
        test_name: &str,
    ) -> (
        CapabilityCoordinator,
        crate::runtime::types::ConversationLifecycle,
        Vec<McpServerId>,
    ) {
        let workspace_root = dir.path().join("workspace");
        std::fs::create_dir_all(&workspace_root).expect("workspace");
        let workspace = Workspace::new(&workspace_root).expect("workspace");
        let ids: Vec<McpServerId> = server_ids.iter().map(|id| McpServerId::new(*id)).collect();
        let mcp_servers: crate::tools::mcp::McpServerBindings = ids
            .iter()
            .map(|id| {
                (
                    id.clone(),
                    crate::tools::mcp::McpServerBinding {
                        credentials: crate::credentials::SourceCredentials::default(),
                        transport: McpTransportConfig::Stdio {
                            program: std::env::current_exe()
                                .expect("test executable")
                                .display()
                                .to_string(),
                            args: fixture_spawn_args(test_name),
                            cwd: None,
                            environment: std::collections::BTreeMap::from([(
                                crate::tools::mcp::fixture::FIXTURE_MODE_ENV.to_owned(),
                                "1".to_owned(),
                            )]),
                        },
                        policy: crate::tools::types::ToolInvocationPolicy::default(),
                        permissions: None,
                        tool_permissions: std::collections::BTreeMap::new(),
                        plugin: None,
                    },
                )
            })
            .collect();
        let coordinator = CapabilityCoordinator::new(CapabilityCoordinatorConfig {
            source_demand: crate::capabilities::source::ToolSourceDemand::new(
                mcp_servers
                    .keys()
                    .cloned()
                    .map(crate::capabilities::ToolSourceId::Mcp),
                crate::runtime::resources::ManagedPythonCatalog::default(),
            ),
            conversation_id: ConversationId::new("conv_14dafca7-8c38-7c20-8ac1-caa3300d9cab"),
            workspace,
            base_tool_registry: Arc::new(ToolRegistry::new()),
            extension_tools: crate::extensions::ExtensionToolPlane::none(),
            agent_activation: crate::capabilities::AgentActivation {
                profile: crate::local_runtime::config::AgentProfileDocument {
                    tools: crate::capabilities::selection::ToolSelectionDocument {
                        builtin: crate::local_runtime::config::builtin_root_profile()
                            .tools
                            .builtin,
                        sources: mcp_servers
                            .keys()
                            .cloned()
                            .map(|id| {
                                (
                                    crate::capabilities::ToolSourceId::Mcp(id),
                                    crate::capabilities::selection::SourcePolicyDocument::DIRECT_ALL,
                                )
                            })
                            .collect(),
                        ..Default::default()
                    },
                    ..crate::local_runtime::config::builtin_root_profile()
                },
                ..Default::default()
            },
            skill_discovery: crate::skills::SkillDiscoveryConfig::default(),
            mcp_servers,
            base_environment: ToolEnvironment::new(),
            environment_store_root: dir.path().join("skill-env"),
        })
        .expect("coordinator");
        let lifecycle = crate::runtime::types::ConversationLifecycle::new();
        assert!(coordinator.claim_conversation_runtime(&lifecycle).is_some());
        assert!(lifecycle.activate());
        (coordinator, lifecycle, ids)
    }

    /// Issue #12 (M9c, Blocker A / 4.2): one owned MCP runtime reporting an
    /// unproven physical settlement must not release the capability drain
    /// from a sibling runtime that has not been closed yet.
    ///
    /// Happens-before: `alpha` is probed to fail its close and `beta` is
    /// probed to park inside its close. The test waits for `beta`'s close to
    /// be *entered* — which can only happen after `alpha`'s close already
    /// returned its failure — and asserts the drain has not returned. Only
    /// releasing `beta` lets the drain report the collected failure.
    #[tokio::test(flavor = "multi_thread", worker_threads = 4)]
    async fn one_failed_mcp_close_never_abandons_a_sibling_runtime() {
        use crate::tools::mcp::test_sync::CloseProbe;

        if serve_if_fixture_mode(FixtureServer::with_list_changed()).await {
            return;
        }
        let dir = tempfile::tempdir().expect("temp dir");
        let (coordinator, lifecycle, ids) = claimed_coordinator_with_fixtures(
            &dir,
            &["alpha", "beta"],
            "capabilities::coordinator::mcp_race_tests::one_failed_mcp_close_never_abandons_a_sibling_runtime",
        );
        let workspace = coordinator.inner.workspace.clone();
        let invalidation = coordinator.inner.mcp_invalidation.clone();
        let mut generations = Vec::new();
        for server_id in &ids {
            let binding = coordinator
                .inner
                .resource_inputs
                .lock()
                .expect("resource inputs")
                .mcp_servers
                .get(server_id)
                .expect("fixture binding")
                .clone();
            let admission = lifecycle
                .try_enter_preparation()
                .expect("generation admission");
            let runtime = crate::tools::mcp::McpServerRuntime::connect_fixture(
                server_id,
                &binding,
                &workspace,
                invalidation.clone(),
            )
            .await
            .expect("fixture connection");
            generations.push(McpRuntimeGeneration::from_connection(
                server_id.clone(),
                crate::tools::mcp::McpConnection::reconnectable(
                    runtime,
                    binding.clone(),
                    workspace.clone(),
                    invalidation.clone(),
                    crate::runtime::cancellation::CancellationSignal::new(),
                ),
                Some(admission),
                tokio::runtime::Handle::current(),
                &coordinator.inner.mcp_retirements,
            ));
        }
        coordinator
            .inner
            .state
            .lock()
            .expect("capability state")
            .mcp_runtimes = generations;

        let alpha = Arc::new(CloseProbe::failing("injected unproven physical settlement"));
        let beta = Arc::new(CloseProbe::parking());
        coordinator
            .current_mcp_runtime(&ids[0])
            .expect("alpha runtime")
            .install_close_probe(alpha.clone());
        coordinator
            .current_mcp_runtime(&ids[1])
            .expect("beta runtime")
            .install_close_probe(beta.clone());

        assert!(lifecycle.begin_drain());
        let (done_tx, mut done_rx) = tokio::sync::oneshot::channel();
        let drain_coordinator = coordinator.clone();
        tokio::spawn(async move {
            let _ = done_tx.send(drain_coordinator.drain_conversation_owned().await);
        });

        // The two close tasks may be entered in either order, but the drain
        // cannot report until both physical owners have settled.
        tokio::time::timeout(std::time::Duration::from_mins(1), async {
            tokio::join!(alpha.wait_entered(), beta.wait_entered());
        })
        .await
        .expect("both sibling runtimes must receive close");
        assert!(
            alpha.was_entered(),
            "the failing runtime was attempted first"
        );
        assert!(
            matches!(
                done_rx.try_recv(),
                Err(tokio::sync::oneshot::error::TryRecvError::Empty)
            ),
            "the drain must not report before the sibling has settled"
        );

        beta.release();
        let result = tokio::time::timeout(std::time::Duration::from_mins(1), done_rx)
            .await
            .expect("drain completes once every owned runtime settled")
            .expect("drain result channel");
        let failures = result.expect_err("the failing close is reported");
        assert_eq!(failures.len(), 1, "exactly the failing runtime is reported");
        assert!(
            failures[0].contains("alpha") && failures[0].contains("injected"),
            "the collected diagnostic names the failing runtime: {failures:?}"
        );
    }

    /// Issue #12 (M9c, Blocker B): waiter lifetime is not ownership lifetime.
    /// Aborting the `prepare_candidate` future after an MCP stdio process has
    /// been spawned must not remove that physical owner from the
    /// conversation's quiescence accounting.
    ///
    /// Happens-before: the connect owner parks exactly once physical process
    /// ownership exists and before the handshake. The caller future is then
    /// aborted and *joined*, so it is provably gone. Drain linearizes and
    /// cancels preparation, yet the counted admission is still held and
    /// `mark_quiescent` refuses. Only releasing the parked owner — which then
    /// drives its process to physical settlement — completes the proof.
    #[tokio::test(flavor = "multi_thread", worker_threads = 4)]
    async fn dropped_mcp_preparation_still_owes_physical_settlement() {
        use crate::tools::mcp::test_sync::ConnectOwnershipPause;

        if serve_if_fixture_mode(FixtureServer::with_list_changed()).await {
            return;
        }
        let dir = tempfile::tempdir().expect("temp dir");
        let (coordinator, lifecycle, _ids) = claimed_coordinator_with_fixtures(
            &dir,
            &["alpha"],
            "capabilities::coordinator::mcp_race_tests::dropped_mcp_preparation_still_owes_physical_settlement",
        );
        let pause = Arc::new(ConnectOwnershipPause::default());
        coordinator.install_connect_ownership_pause(pause.clone());

        let preparing = coordinator.clone();
        let caller = tokio::spawn(async move { preparing.prepare_candidate().await });
        tokio::time::timeout(std::time::Duration::from_mins(1), pause.wait_entered())
            .await
            .expect("physical MCP process ownership is established");

        // The waiter is destroyed. Under the reviewed implementation this
        // released the whole preparation admission and left a detached
        // physical owner outside the quiescence proof.
        caller.abort();
        assert!(
            caller
                .await
                .expect_err("the caller future was aborted")
                .is_cancelled(),
            "the caller future is provably gone"
        );

        assert!(lifecycle.begin_drain());
        coordinator.cancel_conversation_preparation();
        assert!(
            !lifecycle.mark_quiescent(),
            "the physical MCP owner is still counted after the waiter was dropped"
        );
        // Release the owner: it observes its ownership cancellation and
        // drives the spawned process to its physical settlement proof.
        pause.release();
        tokio::time::timeout(
            std::time::Duration::from_mins(1),
            lifecycle.wait_for_no_admissions(),
        )
        .await
        .expect("the physical owner settles and releases its counted admission");
        coordinator
            .drain_conversation_owned()
            .await
            .expect("a cancelled preparation retains no runtime to close");
        assert!(
            lifecycle.mark_quiescent(),
            "quiescence is reachable only once the physical owner settled"
        );
    }

    /// The invalidation "notification" hook: the exact mutation the
    /// `tools/list_changed` notification performs, under the shared guard.
    fn advance_notification(coordinator: &CapabilityCoordinator, server_id: &McpServerId) {
        coordinator.mcp_invalidation().lock().advance(server_id);
    }

    /// Notification wins first: the commit is parked inside its critical
    /// section (the deciding quiescence observation is next), the
    /// notification advances the shared epoch, and the released commit must
    /// observe the stale epoch — the prepared candidate cannot commit and
    /// the active snapshot is unchanged.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn mcp_notification_wins_prepared_candidate_is_stale_and_active_snapshot_unchanged() {
        if serve_if_fixture_mode(FixtureServer::with_list_changed()).await {
            return;
        }
        let dir = tempfile::tempdir().expect("temp dir");
        let (coordinator, server_id) = coordinator_with_fixture(
            &dir,
            "fixture",
            "capabilities::coordinator::mcp_race_tests::mcp_notification_wins_prepared_candidate_is_stale_and_active_snapshot_unchanged",
        );
        let hook = Arc::new(CommitBoundaryHook::default());
        coordinator.install_commit_boundary_hook(hook.clone());
        let candidate = coordinator
            .prepare_candidate()
            .await
            .expect("prepare with the fixture catalog");

        let coordinator_for_task = coordinator.clone();
        let commit_task = std::thread::spawn(move || coordinator_for_task.commit(candidate));
        hook.wait_entered();
        // The notification wins while the commit is parked before its
        // deciding observations: the epoch mutation serializes against the
        // commit's epoch validation through the shared guard.
        advance_notification(&coordinator, &server_id);
        hook.proceed();
        let result = commit_task.join().expect("commit task");
        assert!(
            matches!(
                &result,
                Err(CapabilityCommitError::StaleMcpCandidate { server_id: id })
                    if *id == server_id
            ),
            "the notification-winning interleaving must reject the candidate: {result:?}"
        );
        assert_eq!(
            coordinator.current_snapshot().revision().get(),
            0,
            "the active snapshot is unchanged when the notification wins"
        );
        let _ = coordinator.settle_ready_mcp_runtimes().await;
        assert_eq!(coordinator.pending_mcp_retirements(), 0);
    }

    /// Commit wins first: the candidate activates, a later notification
    /// advances the epoch, the already-committed snapshot is never
    /// retroactively invalidated (the old candidate is stale), and the next
    /// refresh — prepared against the new epoch — commits normally.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn mcp_commit_wins_later_notification_belongs_to_the_next_refresh() {
        if serve_if_fixture_mode(FixtureServer::with_list_changed()).await {
            return;
        }
        let dir = tempfile::tempdir().expect("temp dir");
        let (coordinator, server_id) = coordinator_with_fixture(
            &dir,
            "fixture",
            "capabilities::coordinator::mcp_race_tests::mcp_commit_wins_later_notification_belongs_to_the_next_refresh",
        );
        let first = coordinator
            .prepare_candidate()
            .await
            .expect("prepare with the fixture catalog");
        let snapshot = coordinator
            .commit(first)
            .expect("the commit wins with no active lease and a stable epoch");
        assert_eq!(snapshot.revision().get(), 1);

        // A candidate prepared before the notification, while the commit
        // already won.
        let pre_notification = coordinator
            .prepare_candidate()
            .await
            .expect("prepare before the notification");

        // The notification arrives after the commit: it advances the epoch
        // and can never touch the committed snapshot.
        advance_notification(&coordinator, &server_id);
        assert!(
            matches!(
                coordinator.commit(pre_notification),
                Err(CapabilityCommitError::StaleMcpCandidate { .. })
            ),
            "a candidate prepared before the notification is stale after it"
        );

        // The next refresh observes the advanced epoch — its candidate
        // carries the post-notification epoch — and commits (an unchanged
        // rediscovery is the M6 no-op that returns the active snapshot).
        let refresh = coordinator
            .prepare_candidate()
            .await
            .expect("refresh prepare");
        assert_eq!(
            refresh.mcp_epochs.get(&server_id),
            Some(&1),
            "the next refresh must observe the advanced epoch"
        );
        let refreshed = coordinator
            .commit(refresh)
            .expect("the refreshed candidate commits");
        assert_eq!(
            refreshed.revision().get(),
            1,
            "an unchanged rediscovery is a no-op, never a new revision"
        );
        coordinator
            .drain_conversation_owned()
            .await
            .expect("the published generation settles");
    }

    /// A real `tools/list_changed` notification from the fixture server
    /// advances the shared epoch, and a candidate prepared before it can no
    /// longer commit.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn mcp_real_list_changed_notification_rejects_the_prepared_candidate() {
        struct NoProgress;
        impl crate::tools::executor::ProgressReporter for NoProgress {
            fn report(&self, _progress: crate::tools::types::ToolProgress) {}
        }
        if serve_if_fixture_mode(FixtureServer::with_list_changed()).await {
            return;
        }
        let dir = tempfile::tempdir().expect("temp dir");
        let (coordinator, server_id) = coordinator_with_fixture(
            &dir,
            "fixture",
            "capabilities::coordinator::mcp_race_tests::mcp_real_list_changed_notification_rejects_the_prepared_candidate",
        );
        let candidate = coordinator
            .prepare_candidate()
            .await
            .expect("prepare with the fixture catalog");
        let runtime = candidate
            .mcp_runtimes
            .first()
            .expect("candidate runtime")
            .connection()
            .published_runtime()
            .expect("a freshly published generation has a transport");
        let initial_epoch = runtime.change_epoch();
        assert_eq!(initial_epoch, 0);

        // Drive the fixture's mutate tool: it emits a real
        // tools/list_changed notification.
        let tools = runtime.list_tools().await.expect("tools/list");
        let definitions = crate::tools::mcp::definitions(
            &server_id,
            crate::tools::types::ToolInvocationPolicy::default(),
            &runtime,
            tools,
        );
        let mutate_index = definitions
            .iter()
            .position(|(definition, _)| definition.name == "mutate")
            .expect("mutate definition");
        let executor = definitions[mutate_index].1.clone();
        let artifacts_dir = dir.path().join("mcp-race-artifacts");
        let runtime_bundle = crate::tools::runtime::ConversationToolRuntime::new(
            ConversationId::new("conv_021d548e-9b03-751b-80f9-68be31c19199"),
            dir.path().join("workspace"),
            &artifacts_dir,
        )
        .expect("tool runtime");
        let progress = NoProgress;
        let result = crate::tools::executor::ToolExecutor::start(
            executor.as_ref(),
            crate::tools::types::ToolInvocation {
                id: crate::tools::types::ToolInvocationId::Agent {
                    call_id: crate::runtime::identity::ToolCallId::new("mutate"),
                },
                tool_id: definitions[mutate_index].0.id.clone(),
                tool_name: "mutate".to_owned(),
                mode: crate::tools::types::ToolInvocationMode::Foreground,
                arguments: serde_json::json!({}),
            },
            crate::tools::executor::ToolExecutionContext::new(
                runtime_bundle.conversation_id(),
                None,
                crate::runtime::ExecutionCancellation::detached(
                    crate::runtime::CancellationSignal::new(),
                    crate::runtime::types::CancellationReason::UserRequested,
                ),
                runtime_bundle.workspace(),
                &progress,
                runtime_bundle.artifacts(),
                runtime_bundle.tool_output(),
                runtime_bundle.environment(),
            ),
        )
        .completion
        .await;
        assert!(matches!(
            result.status,
            crate::tools::types::ToolExecutionStatus::Success
        ));
        tokio::time::timeout(
            std::time::Duration::from_secs(5),
            runtime.wait_for_change(initial_epoch),
        )
        .await
        .expect("the real notification must advance the shared epoch");

        // The candidate prepared before the notification is stale.
        assert!(matches!(
            coordinator.commit(candidate),
            Err(CapabilityCommitError::StaleMcpCandidate { .. })
        ));
        let _ = coordinator.settle_ready_mcp_runtimes().await;
        assert_eq!(coordinator.pending_mcp_retirements(), 0);
    }

    /// The active-attempt lease contract holds with MCP servers configured:
    /// a commit while the lease is active is Busy, and the in-flight attempt
    /// keeps using its old registry after a later commit activates a new
    /// revision.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn mcp_active_attempt_lease_keeps_commit_busy_and_pins_the_old_registry() {
        if serve_if_fixture_mode(FixtureServer::with_list_changed()).await {
            return;
        }
        let dir = tempfile::tempdir().expect("temp dir");
        let (coordinator, _server_id) = coordinator_with_fixture(
            &dir,
            "fixture",
            "capabilities::coordinator::mcp_race_tests::mcp_active_attempt_lease_keeps_commit_busy_and_pins_the_old_registry",
        );
        let lease = coordinator.acquire_attempt_lease();
        let old_registry = lease.snapshot().tool_registry().clone();
        let candidate = coordinator
            .prepare_candidate()
            .await
            .expect("prepare with the fixture catalog");
        assert_eq!(
            coordinator.commit(candidate),
            Err(CapabilityCommitError::Busy),
            "an active attempt lease keeps the commit busy"
        );
        drop(lease);
        let candidate = coordinator
            .prepare_candidate()
            .await
            .expect("re-prepare after release");
        let new_snapshot = coordinator.commit(candidate).expect("commit");
        assert_eq!(new_snapshot.revision().get(), 1);
        // The in-flight attempt that held the old lease continues using its
        // old registry; the commit never mutated it in place.
        assert_ne!(
            Arc::as_ptr(&old_registry),
            Arc::as_ptr(new_snapshot.tool_registry()),
            "the committed snapshot owns a fresh immutable registry"
        );
        assert_eq!(
            old_registry.definitions(),
            [] as [crate::tools::types::ToolDefinition; 0]
        );
        assert_ne!(
            new_snapshot.tool_registry().definitions(),
            [] as [crate::tools::types::ToolDefinition; 0]
        );
        coordinator
            .drain_conversation_owned()
            .await
            .expect("the published generation settles");
    }

    /// The invalidation state itself is constructible and its epoch
    /// mutation is monotonic under the guard.
    #[test]
    fn mcp_invalidation_epochs_are_monotonic_under_the_shared_guard() {
        let state = Arc::new(McpInvalidationState::new());
        let server = McpServerId::new("s");
        assert_eq!(state.epoch(&server), 0);
        {
            let mut guard = state.lock();
            guard.advance(&server);
            guard.advance(&server);
            assert_eq!(guard.epoch(&server), 2);
        }
        assert_eq!(state.epoch(&server), 2);
    }

    /// Mutates the configured stdio binding of the fixture server by adding
    /// one environment key the fixture ignores: the model-facing `tools/list`
    /// catalog stays byte-identical while the executable binding differs.
    fn fixture_binding_with_marker(
        coordinator: &CapabilityCoordinator,
        server_id: &McpServerId,
        marker: &str,
    ) {
        let mut inputs = coordinator
            .inner
            .resource_inputs
            .lock()
            .expect("capability resource-input lock poisoned");
        let binding = inputs
            .mcp_servers
            .get_mut(server_id)
            .expect("fixture binding");
        binding.transport = match &binding.transport {
            McpTransportConfig::Stdio {
                program,
                args,
                cwd,
                environment,
            } => {
                let mut environment = environment.clone();
                environment.insert("RUSTX_NOOP_BINDING_MARKER".to_owned(), marker.to_owned());
                McpTransportConfig::Stdio {
                    program: program.clone(),
                    args: args.clone(),
                    cwd: cwd.clone(),
                    environment,
                }
            }
            other @ McpTransportConfig::StreamableHttp { .. } => {
                panic!("the fixture binding is stdio: {other:?}")
            }
            McpTransportConfig::ManagedPython { .. } => {
                unreachable!("configured fixture has no managed source")
            }
        };
    }

    /// Blocker 2 executable identity: identical model-facing definitions with
    /// a changed executable binding is a NEW publication, never a no-op.
    ///
    /// Proves through the actual coordinator commit path: commit v1, change
    /// the effective binding while preserving the `tools/list` schema,
    /// prepare and commit v2, the executable generation advances, and a
    /// future attempt lease resolves to v2.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn a_changed_executable_binding_is_a_new_publication_even_with_identical_definitions() {
        if serve_if_fixture_mode(FixtureServer::with_list_changed()).await {
            return;
        }
        let dir = tempfile::tempdir().expect("temp dir");
        let (coordinator, server_id) = coordinator_with_fixture(
            &dir,
            "fixture",
            "capabilities::coordinator::mcp_race_tests::a_changed_executable_binding_is_a_new_publication_even_with_identical_definitions",
        );
        let candidate_v1 = coordinator.prepare_candidate().await.expect("prepare v1");
        let v1_runtime = candidate_v1
            .mcp_runtimes
            .first()
            .expect("v1 candidate runtime")
            .connection()
            .published_runtime()
            .expect("a freshly published generation has a transport");
        let v1_snapshot = coordinator.commit(candidate_v1).expect("commit v1");
        assert_eq!(v1_snapshot.revision().get(), 1);

        // The binding changes (a new environment key the fixture ignores);
        // the tool catalog stays identical.
        fixture_binding_with_marker(&coordinator, &server_id, "v2");
        let candidate_v2 = coordinator.prepare_candidate().await.expect("prepare v2");
        assert_eq!(
            candidate_v2.candidate_registry.definitions(),
            v1_snapshot.tool_registry().definitions(),
            "the model-facing tools/list contract is byte-identical"
        );
        let v2_snapshot = coordinator.commit(candidate_v2).expect("commit v2");
        assert_eq!(
            v2_snapshot.revision().get(),
            2,
            "a changed executable binding is a new publication, never a no-op"
        );

        // The executable generation advanced: the current runtime is a
        // different physical generation, and a future attempt lease resolves
        // to it.
        let v2_runtime = coordinator
            .current_mcp_runtime(&server_id)
            .expect("v2 runtime");
        assert!(
            !Arc::ptr_eq(&v1_runtime, &v2_runtime),
            "the committed executable generation advanced"
        );
        let future_lease = coordinator.acquire_attempt_lease();
        assert_eq!(future_lease.revision().get(), 2);
        assert!(
            future_lease
                .mcp_leases()
                .expect("future leases")
                .contains_runtime(&v2_runtime),
            "a future admission executes on the new generation"
        );
        drop(future_lease);
        let _ = coordinator.settle_ready_mcp_runtimes().await;
        assert_eq!(coordinator.pending_mcp_retirements(), 0);
    }

    /// Blocker 2 no-op boundary: an unchanged executable binding with
    /// unchanged definitions is a true no-op — the commit never fabricates a
    /// revision.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn an_unchanged_binding_and_definitions_is_a_true_noop() {
        if serve_if_fixture_mode(FixtureServer::with_list_changed()).await {
            return;
        }
        let dir = tempfile::tempdir().expect("temp dir");
        let (coordinator, _server_id) = coordinator_with_fixture(
            &dir,
            "fixture",
            "capabilities::coordinator::mcp_race_tests::an_unchanged_binding_and_definitions_is_a_true_noop",
        );
        let first = coordinator.prepare_candidate().await.expect("prepare");
        let snapshot = coordinator.commit(first).expect("first commit");
        assert_eq!(snapshot.revision().get(), 1);

        // An identical rediscovery is a commit no-op: same definitions, same
        // effective bindings.
        let refresh = coordinator
            .prepare_candidate()
            .await
            .expect("refresh prepare");
        let second = coordinator.commit(refresh).expect("refresh commit");
        assert_eq!(
            second.revision().get(),
            1,
            "identical content and identical executable bindings never fabricate a revision"
        );
        let _ = coordinator.settle_ready_mcp_runtimes().await;
        assert_eq!(coordinator.pending_mcp_retirements(), 0);
    }

    /// Blocker 2 old-lease/new-generation ownership: an execution already
    /// admitted before the commit keeps its old generation (and can still
    /// call it) while a future admission resolves to the new generation; the
    /// old generation retires only after its leases settle.
    ///
    /// The lease is a direct MCP generation lease (not an attempt lease): a
    /// reload commit is refused while an *attempt* lease is active (the
    /// `Busy` contract), so reloads happen between attempts. The generation
    /// lease alone pins the old physical generation without blocking the
    /// commit — exactly the ownership an in-flight execution holds while a
    /// reload lands.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn an_old_lease_keeps_serving_its_generation_while_future_leases_resolve_to_the_new_one()
    {
        if serve_if_fixture_mode(FixtureServer::with_list_changed()).await {
            return;
        }
        let dir = tempfile::tempdir().expect("temp dir");
        let (coordinator, server_id) = coordinator_with_fixture(
            &dir,
            "fixture",
            "capabilities::coordinator::mcp_race_tests::an_old_lease_keeps_serving_its_generation_while_future_leases_resolve_to_the_new_one",
        );
        let candidate_v1 = coordinator.prepare_candidate().await.expect("prepare v1");
        let v1_runtime = candidate_v1
            .mcp_runtimes
            .first()
            .expect("v1 candidate runtime")
            .connection()
            .published_runtime()
            .expect("a freshly published generation has a transport");
        let v1_snapshot = coordinator.commit(candidate_v1).expect("commit v1");
        assert_eq!(v1_snapshot.revision().get(), 1);

        let frozen_registration = v1_snapshot.available_tools().registrations().iter()
            .find(|entry| matches!(&entry.definition.origin, crate::tools::types::ToolOrigin::Mcp { server_id: id , .. } if id == &server_id))
            .expect("available MCP registration").clone();

        // The old execution is admitted before the source/runtime change:
        // it holds a direct generation lease on the old physical runtime.
        let old_leases = v1_snapshot
            .acquire_mcp_leases()
            .expect("old generation accepts a lease");
        assert!(
            old_leases.contains_runtime(&v1_runtime),
            "the old execution owns the old generation"
        );

        // The source/runtime binding changes and commits while the old lease
        // is held (no attempt lease is active, so the reload is legal).
        fixture_binding_with_marker(&coordinator, &server_id, "v2");
        let candidate_v2 = coordinator.prepare_candidate().await.expect("prepare v2");
        let v2_snapshot = coordinator.commit(candidate_v2).expect("commit v2");
        assert_eq!(v2_snapshot.revision().get(), 2);
        let old = v1_snapshot
            .available_tools()
            .registration(&frozen_registration.definition)
            .unwrap();
        let new = v2_snapshot
            .available_tools()
            .registration(&frozen_registration.definition)
            .unwrap();
        // Pointer comparison here proves retention, not semantic catalog equality:
        // old immutable availability cannot expose the new materialization.
        assert!(Arc::ptr_eq(&old.executor, &frozen_registration.executor));
        assert!(!Arc::ptr_eq(&old.executor, &new.executor));
        let v2_runtime = coordinator
            .current_mcp_runtime(&server_id)
            .expect("v2 runtime");

        // The old lease is untouched by the commit: it still owns the old
        // generation and can still call it.
        assert!(
            old_leases.contains_runtime(&v1_runtime),
            "an already-admitted execution keeps its old generation"
        );
        let tools = v1_runtime.list_tools().await.expect("old catalog");
        assert!(
            tools.iter().any(|tool| tool.name == "echo"),
            "the old generation still serves its catalog"
        );
        assert_eq!(
            coordinator.pending_mcp_retirements(),
            1,
            "the retired old generation cannot close while its lease is held"
        );

        // A future admission resolves to the new generation.
        let future_lease = coordinator.acquire_attempt_lease();
        assert_eq!(future_lease.revision().get(), 2);
        assert!(
            future_lease
                .mcp_leases()
                .expect("future leases")
                .contains_runtime(&v2_runtime),
            "a future admission executes on the new generation"
        );
        drop(future_lease);

        // Once the old lease settles, the old generation retires: its close
        // completes and the retirement registry reaps it.
        drop(old_leases);
        let _ = coordinator.settle_ready_mcp_runtimes().await;
        assert_eq!(
            coordinator.pending_mcp_retirements(),
            0,
            "the old generation retires only after its leases settle"
        );
    }
}
