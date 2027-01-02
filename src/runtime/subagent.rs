//! Durable native child Agents and finite activation supervision.
//!
//! SubagentRegistry owns each stable AgentId, child ConversationId, lineage,
//! frozen admitted authority and frozen Session execution binding, plus zero or one current
//! activation. SubagentId names a finite activation, not the durable Agent.
//! Catalog/resolver freeze creation authority; later send_message calls reuse it.
//!
//! Active message admission and activation sealing use the same registry mutex.
//! Child SealRequested closes admission before the driver grants local sealing;
//! previously admitted envelopes drain in FIFO order. Inactive message admission
//! reserves one next activation. Stopping rejects transiently; unavailable
//! settlement or publication authority requires explicit proof or repair.
//!
//! Drivers alone own process handles, cancellation escalation, reap and nested
//! containment. Committed terminal publication with proven physical settlement
//! leaves the Agent inactive and resumable. Recovery owns later durable proof
//! without reopening the old activation. Workflow-owned finite children share
//! supervision primitives without becoming native durable Agents.
//!
//! Canonical child history owns content. Each final report enters parent canonical
//! inbound once under its activation correlation. The Event Journal owns execution/admission facts;
//! it is not a second child transcript or result channel.

#[derive(Debug)]
pub(crate) enum SubagentTranscriptError {
    Unknown(SubagentId),
    Unavailable(String),
}

pub mod activity;
pub mod catalog;
mod input;
pub use input::{ActivationContext, ActivationTask, ActivationText};
mod registry;
#[cfg(test)]
pub(crate) use registry::AgentWaitEvent;
pub mod resolver;
mod resume;

pub(crate) mod anchors;

pub(crate) mod ipc;
pub(crate) mod physical_recovery;
pub(crate) mod process;

use std::path::{Path, PathBuf};

use base64::Engine as _;
use sha2::{Digest, Sha256};

#[must_use]
pub(crate) fn session_store_path(
    product_root: &Path,
    session_id: &crate::runtime::identity::SessionId,
) -> PathBuf {
    product_root
        .join("sessions")
        .join(session_id.as_str())
        .join("store.sqlite")
}

#[must_use]
pub(crate) fn child_conversation_allocation_path(
    product_root: &Path,
    session_id: &crate::runtime::identity::SessionId,
    conversation_id: &ConversationId,
) -> PathBuf {
    product_root
        .join("sessions")
        .join(session_id.as_str())
        .join("conversations")
        .join(conversation_id.as_str())
}

/// Returns the local live session view inspection endpoint of one child
/// conversation. The endpoint lives beside, but is not part of, the durable
/// conversation stores: it is disposable process routing state and disappears
/// with the child runtime. The filename is a deterministic short token rather
/// than the full conversation identity so the Unix socket stays within
/// platform pathname limits even when the stable store's identity component
/// is long. A stale socket is harmless because an inspector probes the
/// disposable liveness lease before selecting durable fallback.
#[must_use]
pub(crate) fn child_conversation_inspection_socket_path(
    parent_runtime_root: &Path,
    conversation_id: &ConversationId,
) -> PathBuf {
    let digest = Sha256::digest(conversation_id.as_str().as_bytes());
    let token = base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(&digest[..16]);
    parent_runtime_root.join(format!(".{token}"))
}

#[must_use]
pub(crate) fn child_conversation_inspection_liveness_path(
    parent_runtime_root: &Path,
    session_id: &crate::runtime::identity::SessionId,
    conversation_id: &ConversationId,
) -> PathBuf {
    child_conversation_allocation_path(parent_runtime_root, session_id, conversation_id)
        .join(".inspection-live")
}

/// Child conversation identities are used as one filesystem component by the
/// local launcher. Reject separators and traversal components before turning a
/// client-supplied identity into a path.
#[must_use]
pub(crate) fn is_safe_child_conversation_component(conversation_id: &ConversationId) -> bool {
    let value = conversation_id.as_str();
    !value.is_empty()
        && value != "."
        && value != ".."
        && !value.contains('/')
        && !value.contains('\\')
}

pub use activity::{
    SubagentActivity, SubagentActivityCounters, SubagentExecutionProfile, SubagentObservation,
    SubagentWaitReason,
};
pub use catalog::{
    AgentCatalog, NamedAgentDefinition, NamedAgentDefinitionDigest, NamedAgentDefinitionError,
    SUBAGENT_DEFINITION_DIGEST_VERSION, SubagentAdmissionError,
};
pub use process::SubagentSpawnPlan;
pub use registry::{
    ActivationAdmission, AgentControlError, AgentMessageAccepted, AgentSnapshot, AgentState,
    AgentWaitResult, DurableAgentAuthority, MAX_AGENT_LIST_LIMIT, PreparedSubagent,
    SubagentAccepted, SubagentDurabilityFailureSink, SubagentListing, SubagentObserver,
    SubagentPhysicalSettlement, SubagentPublication, SubagentRegistry, SubagentRegistryConfig,
    SubagentSettlement, SubagentSnapshot, SubagentStartError, SubagentStartOutcome,
    SubagentStartSpec, SubagentState, SubagentSteerError, SubagentTerminalMode,
};
pub(crate) use registry::{
    AgentObservationValue, AgentOperation, BoundAgentTarget, ChildPendingHeadProof,
    InteractionPublicationAuthority,
};
#[cfg(test)]
pub(crate) use registry::{CommitBoundaryHook, ResumeTestGates, TerminalAuthorityHook};
pub use resolver::{
    ResolvedSubagentSkill, ResolvedSubagentSpec, ResolvedSubagentTool,
    SUBAGENT_EXECUTION_PROFILE_DIGEST_VERSION, SubagentExecutionProfileDigest, SubagentResolution,
    SubagentResolutionError, SubagentResolver,
};
use rustx_events::runtime::subagent::SubagentName;

use std::sync::Arc;

#[cfg(test)]
use crate::runtime::identity::AgentId;
use crate::runtime::identity::{ConversationId, SubagentId};
use rustx_declarations::runtime::permission::mode::ExecutionPermissionMode as ApprovalMode;
#[cfg(test)]
use rustx_events::types::RuntimeEvent;
use rustx_events::types::SubagentTerminalState;
pub use rustx_session::subagent_facts::recovery_terminal_publication;
pub(crate) use rustx_session::subagent_facts::*;
#[cfg(test)]
use rustx_transcript::message::types::{UserContentBlock, UserSource};

/// The attempt-scoped subagent resolution view (Issue #144).
///
/// ```text
/// AgentExecution
///   owns Arc<RuntimeResourceSnapshot Rn>
///         |
///         v
/// ToolExecutionContext::with_subagent_context(...)
///         |
///         v
/// SubagentExecutor
///         |
///         v
/// SubagentResolver(Rn, agent)
/// ```
///
/// The invoking attempt hands the executor exactly the generation it was
/// admitted with, plus the model authority frozen at that same admission
/// boundary. The registered executor therefore never reads mutable
/// runtime-current resources, so this ordering is impossible:
///
/// ```text
/// attempt admitted under R1
/// reload commits R2
/// same attempt calls subagent
/// executor reads current R2          <- generation tearing; ruled out
/// ```
///
/// The view exposes only what resolution genuinely requires. It is not a
/// runtime handle and grants no ability to observe, mutate, or reload
/// runtime state.
///
/// The view is one shared `Arc`: it is cloned into every foreground
/// invocation of the attempt, so the frozen generation and model authority
/// are shared rather than copied into each execution future.
#[derive(Clone)]
pub struct NativeExecutionContext {
    inner: Arc<NativeExecutionContextInner>,
    pub(crate) workflow_model: Option<crate::runtime::workflow::model::WorkflowModelCapability>,
    agent_registry: Option<Arc<SubagentRegistry>>,
}

use rustx_events::runtime::subagent::InheritedExecutionPolicy;

/// Per-Activation policy, independent of the Agent's frozen source grants.
pub struct ActivationPermissions {
    resources: Option<Arc<crate::runtime::resources::RuntimeResourceSnapshot>>,
    approval_mode: ApprovalMode,
    report_reader: rustx_declarations::capabilities::selection::SourceExposure,
    sources: std::collections::BTreeMap<crate::runtime::identity::McpServerId, SourcePermissions>,
}

struct SourcePermissions {
    server: Option<rustx_declarations::runtime::permission::resource::ResourcePermissionSet>,
    tools: std::collections::BTreeMap<
        String,
        rustx_declarations::runtime::permission::resource::ResourcePermissionSet,
    >,
}

impl ActivationPermissions {
    pub(crate) fn capture(
        approval_mode: ApprovalMode,
        resources: &Arc<crate::runtime::resources::RuntimeResourceSnapshot>,
    ) -> Self {
        let capability = resources.capability();
        Self {
            resources: Some(resources.clone()),
            report_reader: capability.native_route("read"),
            ..Self::new(approval_mode, capability.mcp_servers())
        }
    }

    #[must_use]
    pub fn new(
        approval_mode: ApprovalMode,
        servers: &crate::tools::mcp::McpServerBindings,
    ) -> Self {
        let sources = servers
            .iter()
            .map(|(id, binding)| {
                (
                    id.clone(),
                    SourcePermissions {
                        server: binding.permissions,
                        tools: binding.tool_permissions.clone(),
                    },
                )
            })
            .collect();
        Self {
            approval_mode,
            resources: None,
            report_reader: rustx_declarations::capabilities::selection::SourceExposure::Disabled,
            sources,
        }
    }

    fn permits(&self, original: &ResolvedSubagentSpec) -> bool {
        use rustx_transcript::tools::types::TerminalPolicy::{Background, Foreground, Off};
        let Some(resources) = self.resources.as_ref() else {
            return true;
        };
        let Some(current) = resources
            .resolved_agent(&original.agent)
            .filter(|_| resources.delegatable_agents().contains(&original.agent))
        else {
            return false;
        };
        let terminal = matches!(
            (original.selection.terminal, current.terminal),
            (Off, _) | (Foreground, Foreground | Background) | (Background, Background)
        );
        terminal
            && original
                .resource_sources
                .is_subset(&current.resource_sources)
            && original.tools.iter().all(|tool| {
                current.tools.iter().any(|allowed| {
                    allowed.id == tool.definition().id && allowed.origin == tool.definition().origin
                })
            })
    }

    fn restrict_resume(&self, spec: &mut ResolvedSubagentSpec) -> bool {
        if let Some(resources) = &self.resources {
            let Some(current) = resources
                .resolved_agent(&spec.agent)
                .filter(|_| resources.delegatable_agents().contains(&spec.agent))
            else {
                return false;
            };
            resume::intersect(spec, current);
        }
        self.apply(spec);
        true
    }

    fn apply(&self, spec: &mut ResolvedSubagentSpec) {
        for (source, binding) in &mut spec.materialization.sources {
            if let Some(policy) = self
                .sources
                .get(&crate::tools::mcp::source_server_id(source))
            {
                binding.permissions = policy.server;
                binding.tool_permissions.clone_from(&policy.tools);
            }
        }
    }
}

#[derive(Clone)]
struct NativeExecutionContextInner {
    capability: crate::capabilities::CapabilityCoordinator,
    origin: rustx_transcript::runtime::workflow::WorkflowRunOrigin,
    resources: Arc<crate::runtime::resources::RuntimeResourceSnapshot>,
    model: crate::model::session::SessionModelConfig,
    models: crate::model::invocation::ModelBindingRegistry,
    approval_mode: ApprovalMode,
    policy: InheritedExecutionPolicy,
}

impl core::fmt::Debug for NativeExecutionContext {
    fn fmt(&self, formatter: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        formatter
            .debug_struct("NativeExecutionContext")
            .field("resource_revision", &self.inner.resources.revision())
            .field("agents", &self.inner.resources.subagents().names())
            .finish_non_exhaustive()
    }
}

impl NativeExecutionContext {
    #[cfg(test)]
    pub(crate) fn with_test_policy(mut self, policy: InheritedExecutionPolicy) -> Self {
        Arc::get_mut(&mut self.inner)
            .expect("unique test context")
            .policy = policy;
        self
    }

    #[cfg(test)]
    pub(crate) fn test_context(
        attempt_id: crate::runtime::identity::AttemptId,
        resources: Arc<crate::runtime::resources::RuntimeResourceSnapshot>,
        model: crate::model::session::SessionModelConfig,
        models: crate::model::invocation::ModelBindingRegistry,
        approval_mode: ApprovalMode,
    ) -> Self {
        let snapshot = resources.capability();
        let registry = crate::tools::executor::ToolRegistry::from_registrations(
            snapshot.available_tools().registrations().to_vec(),
        )
        .unwrap();
        let capability = crate::capabilities::CapabilityCoordinator::new(
            crate::capabilities::CapabilityCoordinatorConfig {
                conversation_id: snapshot.conversation_id().clone(),
                workspace: crate::tools::workspace::Workspace::new(snapshot.workspace_root())
                    .unwrap(),
                environment_store_root: snapshot
                    .workspace_root()
                    .parent()
                    .unwrap()
                    .join(".test-environments"),
                source_demand: crate::capabilities::source::ToolSourceDemand::default(),
                base_tool_registry: Arc::new(registry),
                extension_tools: crate::extensions::ExtensionToolPlane::none(),
                agent_activation: crate::capabilities::AgentActivation::default(),
                skill_discovery: crate::skills::SkillDiscoveryConfig::default(),
                mcp_servers: snapshot.mcp_servers().clone(),
                base_environment: snapshot.effective_environment().clone(),
            },
        )
        .unwrap();
        Self::new(
            capability,
            attempt_id,
            resources,
            model,
            models,
            approval_mode,
            rustx_events::runtime::subagent::InheritedExecutionPolicy::default(),
        )
    }

    /// Binds one attempt's immutable generation and frozen model authority.
    ///
    /// `model` must be the invoking attempt's **frozen effective** model
    /// configuration — the configuration captured under the same admission
    /// linearization that froze `resources` — never live mutable session
    /// state and never a composition-time capture.
    #[must_use]
    pub fn new(
        capability: crate::capabilities::CapabilityCoordinator,
        attempt_id: crate::runtime::identity::AttemptId,
        resources: Arc<crate::runtime::resources::RuntimeResourceSnapshot>,
        model: crate::model::session::SessionModelConfig,
        models: crate::model::invocation::ModelBindingRegistry,
        approval_mode: ApprovalMode,
        policy: InheritedExecutionPolicy,
    ) -> Self {
        Self {
            inner: Arc::new(NativeExecutionContextInner {
                capability,
                origin: attempt_id.into(),
                resources,
                model,
                models,
                approval_mode,
                policy,
            }),
            workflow_model: None,
            agent_registry: None,
        }
    }

    /// Attaches the live Agent registry so `send_message` authorize can bind
    /// durable `agent_id` to the named profile used for resource permissions.
    #[must_use]
    pub fn with_agent_registry(mut self, registry: Arc<SubagentRegistry>) -> Self {
        self.agent_registry = Some(registry);
        self
    }

    /// The live Agent registry of the caller, when it owns Agent controls.
    #[must_use]
    pub fn agent_registry(&self) -> Option<&SubagentRegistry> {
        self.agent_registry.as_deref()
    }

    /// Resolves a durable Agent identity to its frozen named profile, when known.
    #[must_use]
    pub fn named_agent_for_id(&self, id: &crate::runtime::identity::AgentId) -> Option<String> {
        self.agent_registry
            .as_ref()
            .and_then(|registry| registry.agent_snapshot(id))
            .map(|snapshot| snapshot.agent)
    }

    /// The native admitted attempt that owns this frozen execution context.
    #[must_use]
    pub fn attempt_id(&self) -> Option<&crate::runtime::identity::AttemptId> {
        self.inner.origin.attempt_id()
    }

    pub(crate) fn scheduled(
        capability: crate::capabilities::CapabilityCoordinator,
        start_id: rustx_transcript::runtime::workflow::scheduled::lifecycle::ScheduledWorkflowStartId,
        resources: Arc<crate::runtime::resources::RuntimeResourceSnapshot>,
        model: crate::model::session::SessionModelConfig,
        models: crate::model::invocation::ModelBindingRegistry,
        approval_mode: ApprovalMode,
        policy: InheritedExecutionPolicy,
    ) -> Self {
        Self {
            inner: Arc::new(NativeExecutionContextInner {
                capability,
                origin: rustx_transcript::runtime::workflow::WorkflowRunOrigin::Scheduled {
                    start_id,
                },
                resources,
                model,
                models,
                approval_mode,
                policy,
            }),
            workflow_model: None,
            agent_registry: None,
        }
    }
    pub(crate) fn origin(&self) -> &rustx_transcript::runtime::workflow::WorkflowRunOrigin {
        &self.inner.origin
    }
    pub(crate) async fn prepare_workflow(
        &mut self,
        id: &rustx_transcript::runtime::workflow::WorkflowId,
        signal: &rustx_transcript::runtime::cancellation::CancellationSignal,
    ) -> Result<
        crate::runtime::workflow::InvocationResources,
        crate::runtime::workflow::WorkflowRunError,
    > {
        let prepared = crate::runtime::workflow::InvocationResources::prepare(
            &self.inner.capability,
            self.resources(),
            id,
            self.approval_mode(),
            signal,
        )
        .await?;
        Arc::make_mut(&mut self.inner).resources = prepared.snapshot.clone();
        Ok(prepared)
    }

    pub(crate) async fn prepare_schedule_workflow(
        &self,
        binding: crate::scheduler::ScheduleBinding,
        id: &rustx_transcript::runtime::workflow::WorkflowId,
        args: &serde_json::Value,
        signal: &rustx_transcript::runtime::cancellation::CancellationSignal,
    ) -> Result<crate::runtime::workflow::scheduled::PinnedScheduledWorkflow, String> {
        let preparation = crate::runtime::workflow::scheduled::ScheduledWorkflowPreparation::new(
            binding,
            self.inner.resources.clone(),
            self.inner.model.clone(),
        )
        .map_err(|e| e.to_string())?
        .with_approval_mode(self.inner.approval_mode)
        .admit(&self.inner.capability, id, signal)
        .await
        .map_err(|e| e.to_string())?;
        preparation
            .prepare(id, args)
            .map(|prepared| prepared.contract().clone())
            .map_err(|e| e.to_string())
    }

    /// The immutable runtime resource generation the invoking attempt owns.
    #[must_use]
    pub fn resources(&self) -> &Arc<crate::runtime::resources::RuntimeResourceSnapshot> {
        &self.inner.resources
    }

    /// The effective approval mode frozen with the invoking Agent attempt.
    ///
    /// This value changes only whether an already-authorized child Tool enters
    /// the native approval rendezvous. It does not alter the child's resolved
    /// capability set, execution mode, concurrency, or interaction authority.
    #[must_use]
    pub fn approval_mode(&self) -> ApprovalMode {
        self.inner.approval_mode
    }

    /// The immutable parent policy inherited by every derived child.
    #[must_use]
    pub fn execution_policy(&self) -> InheritedExecutionPolicy {
        self.inner.policy
    }

    pub(crate) fn with_workflow_models(
        mut self,
        executor: crate::runtime::auxiliary::executor::AuxiliaryExecutor,
    ) -> Self {
        self.workflow_model =
            Some(crate::runtime::workflow::model::WorkflowModelCapability::new(executor));
        self
    }

    pub(crate) fn resolve_workflow_model(
        &self,
        policy: &rustx_declarations::model::session::DirectModelPolicy,
    ) -> Result<crate::model::ResolvedModelInvocation, crate::model::ModelInvocationError> {
        self.inner.models.resolve(
            &policy
                .selection()
                .unwrap_or_else(|| self.inner.model.selection()),
        )
    }

    /// Resolves a named agent and any authored Workflow node override
    /// against this attempt's generation.
    ///
    /// The authority mode is fixed here, by the launch site, and is not
    /// reachable from the model's arguments. Root authorizes the named identity;
    /// its Tool and Plugin selections never impose a ceiling on the child profile.
    ///
    /// # Errors
    ///
    /// Returns the first typed [`SubagentResolutionError`].
    pub fn resolve(
        &self,
        agent: &SubagentName,
    ) -> Result<ResolvedSubagentSpec, SubagentResolutionError> {
        SubagentResolver::resolve(&SubagentResolution {
            resources: &self.inner.resources,
            agent,
            attempt_model: &self.inner.model,
            models: &self.inner.models,
        })
    }

    pub(crate) async fn resolve_admitted(
        &self,
        agent: &SubagentName,
        cancellation: &rustx_transcript::runtime::cancellation::CancellationSignal,
    ) -> Result<ResolvedSubagentSpec, SubagentResolutionError> {
        let resources = &self.inner.resources;
        let definition = resources
            .subagents()
            .get(agent)
            .filter(|_| resources.delegatable_agents().contains(agent))
            .ok_or_else(|| SubagentResolutionError::UnknownAgent {
                agent: agent.to_string(),
                available: resources
                    .delegatable_agents()
                    .iter()
                    .map(ToString::to_string)
                    .collect(),
            })?;
        let sources = definition.tools().preparation_sources().cloned().collect();
        let candidate = self
            .inner
            .capability
            .prepare_admitted_sources(resources, sources, cancellation)
            .await
            .map_err(|error| SubagentResolutionError::Preparation {
                detail: error.to_string(),
            })?;
        let admitted = resources.as_ref().clone().with_admitted_capability(
            candidate.admitted_snapshot(resources.capability()),
            candidate.availability().clone(),
        );
        let resolved = SubagentResolver::resolve(&SubagentResolution {
            resources: &admitted,
            agent,
            attempt_model: &self.inner.model,
            models: &self.inner.models,
        });
        candidate.retire_uncommitted().await;
        resolved
    }

    pub(crate) fn bind_workflow_agent(
        &self,
        agent: &resolver::FrozenAgentComposition,
    ) -> Result<ResolvedSubagentSpec, SubagentResolutionError> {
        agent.bind(&self.inner.resources, &self.inner.model, &self.inner.models)
    }

    #[cfg(test)]
    pub(crate) fn with_test_workflow(&self, program: &super::workflow::WorkflowProgram) -> Self {
        let mut catalog = super::workflow::WorkflowCatalog::new([program.clone()]).unwrap();
        let resources = self.resources();
        catalog.admit(
            resources.capability().available_tools(),
            resources.capability_availability(),
            resources.capability().skills(),
            resources.subagents(),
            resources.capability().mcp_servers(),
        );
        Self {
            inner: Arc::new(NativeExecutionContextInner {
                capability: self.inner.capability.clone(),
                origin: self.inner.origin.clone(),
                resources: Arc::new((**resources).clone().with_workflow_catalog(catalog)),
                model: self.inner.model.clone(),
                models: self.inner.models.clone(),
                approval_mode: self.inner.approval_mode,
                policy: self.inner.policy,
            }),
            workflow_model: self.workflow_model.clone(),
            agent_registry: self.agent_registry.clone(),
        }
    }
}

pub(crate) const MAX_DIAGNOSTIC_BYTES: usize = 64 * 1024;

pub(crate) mod report;
pub(crate) const MAX_GUIDANCE_BYTES: usize = 32 * 1024;

pub(crate) const SUBAGENT_FINAL_REPORT_INSTRUCTION: &str = "Your final response is the complete handoff to the parent agent. Include all findings, \
     conclusions, changes, validation results, and caveats the parent needs to continue the \
     task. Do not assume the parent can see your intermediate reasoning, tool calls, tool \
     outputs, or conversation history.";

pub(crate) const WORKFLOW_TEXT_RESULT_INSTRUCTION: &str = "Your final response is the complete result of this \
     workflow step. Later steps receive only that text: include every finding, conclusion and \
     caveat they need, and do not assume they can see your intermediate reasoning, tool calls, \
     tool outputs, or conversation history.";

pub(crate) fn compose_child_agent_profile(
    instructions: &str,
    terminal: &ipc::ChildTerminalMode,
) -> String {
    match terminal {
        ipc::ChildTerminalMode::Normal => {
            format!("{instructions}\n\n{SUBAGENT_FINAL_REPORT_INSTRUCTION}")
        }
        ipc::ChildTerminalMode::WorkflowOutput {
            output_schema: None,
        } => format!("{instructions}\n\n{WORKFLOW_TEXT_RESULT_INSTRUCTION}"),
        ipc::ChildTerminalMode::WorkflowOutput {
            output_schema: Some(_),
        } => instructions.to_owned(),
    }
}

/// Bounds model-generated or diagnostic text by UTF-8 bytes without ever
/// splitting a Unicode scalar value.
///
/// The subagent wire and durable-publication contracts are byte bounds. The
/// greatest character boundary at or below `max_bytes` is therefore the
/// deterministic truncation point.
pub(crate) fn bound_utf8(mut value: String, max_bytes: usize) -> String {
    if value.len() <= max_bytes {
        return value;
    }
    let mut boundary = max_bytes;
    while !value.is_char_boundary(boundary) {
        boundary -= 1;
    }
    value.truncate(boundary);
    value
}

#[cfg(test)]
mod tests {
    use super::bound_utf8;
    use super::*;

    #[test]
    fn the_recovery_interruption_notice_is_runtime_authored() {
        let subagent_id = SubagentId::new("conv_36524fd8-f674-7fc2-8125-06d01fee0e18-subagent-1");
        let child_agent_id = AgentId::new("agent-child");
        let conversation_id = ConversationId::new("conv_36524fd8-f674-7fc2-8125-06d01fee0e18");
        let timestamp = chrono::Utc::now();
        let (draft, event) = super::recovery_terminal_publication(
            &conversation_id,
            &subagent_id,
            &child_agent_id,
            "explore",
            "sha256:d1",
            timestamp,
        );
        assert_eq!(draft.source, UserSource::Runtime);
        let text = match &draft.content[0] {
            UserContentBlock::Text(text) => text.text.clone(),
            other => panic!("the notice is text: {other:?}"),
        };
        assert!(
            text.contains("its actual outcome is unknown and it was not restarted"),
            "interruption never becomes a proven failure or cancellation: {text}"
        );
        assert!(!text.contains("retained"), "{text}");
        assert!(matches!(
            event.event,
            RuntimeEvent::SubagentTerminalPublished {
                state: SubagentTerminalState::Interrupted,
                physical_settlement_proven: false,
                ..
            }
        ));
    }

    #[test]
    fn utf8_bounds_are_byte_caps_at_character_boundaries() {
        let chinese = "界".repeat(32);
        let chinese_bound = bound_utf8(chinese.clone(), 65);
        assert!(chinese_bound.len() <= 65);
        assert_eq!(chinese_bound.len() % "界".len(), 0);
        assert_eq!(chinese_bound, "界".repeat(21));

        let emoji = "🙂".repeat(20);
        let emoji_bound = bound_utf8(emoji.clone(), 65);
        assert!(emoji_bound.len() <= 65);
        assert_eq!(emoji_bound.len() % "🙂".len(), 0);
        assert_eq!(emoji_bound, "🙂".repeat(16));

        assert_eq!(bound_utf8("ascii".to_owned(), 5), "ascii");
        assert_eq!(bound_utf8("ascii".to_owned(), 4), "asci");
        assert_eq!(bound_utf8("short🙂".to_owned(), 64), "short🙂");
    }
}
