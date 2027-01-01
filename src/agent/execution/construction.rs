use super::start::RequestMeasurements;
use super::step::LogicalStep;
#[cfg(test)]
use super::test_sync;
use super::{AgentExecution, AgentExecutionRequest, AgentExecutionRuntimePolicy};
use crate::agent::lifecycle::AttemptLifecycle;
use crate::capabilities::AttemptCapabilityLease;
use crate::context::ContextRuntime;
use crate::runtime::inbound::MailboxError;
use crate::tools::runtime::ConversationToolRuntime;
use rustx_host::cancellation::AgentCancellation;
use rustx_host::coalescer::CoalescePolicy;
#[cfg(target_os = "linux")]
#[cfg(test)]
use rustx_model::deadline::ModelTimeoutPolicy;
use rustx_model::generation::GenerationSafetyPolicy;
use rustx_session::StoreError;
#[cfg(test)]
use rustx_transcript::runtime::monotonic::MonotonicClock;

/// The runtime generation-safety policy of one attempt, resolved once from
/// the attempt's frozen model invocation.
///
/// The *decision* about the bounds belongs to the invocation layer, which
/// already resolves the effective output budget; this loop only freezes the
/// answer, exactly like the timeout policy beside it: one attempt, one
/// policy, and no live model state is read again while the attempt runs.
#[must_use]
fn frozen_generation_policy(request: &AgentExecutionRequest) -> GenerationSafetyPolicy {
    request.model.primary().generation_safety_policy()
}

impl<'a> AgentExecution<'a> {
    #[cfg(test)]
    pub(crate) fn new(
        request: AgentExecutionRequest,
        capability: AttemptCapabilityLease,
        cancellation: &'a AgentCancellation,
        runtime_policy: AgentExecutionRuntimePolicy,
        context_runtime: ContextRuntime,
        tool_runtime: &'a ConversationToolRuntime,
        lifecycle: AttemptLifecycle,
    ) -> Result<Self, MailboxError> {
        let store = tool_runtime.durable_store();
        if !store.is_initialized().map_err(MailboxError::Durable)? {
            store
                .initialize(&request.conversation.active_messages())
                .map_err(MailboxError::Durable)?;
        }
        let task = rustx_session::claim::Ready::begin(request.attempt_id.clone(), vec![]);
        Self::from_task(
            task,
            request,
            capability,
            cancellation,
            runtime_policy,
            context_runtime,
            tool_runtime,
            lifecycle,
        )
    }

    #[allow(clippy::too_many_arguments, clippy::too_many_lines)]
    pub(crate) fn from_task(
        task: rustx_session::claim::Ready,
        mut request: AgentExecutionRequest,
        capability: AttemptCapabilityLease,
        cancellation: &'a AgentCancellation,
        runtime_policy: AgentExecutionRuntimePolicy,
        mut context_runtime: ContextRuntime,
        tool_runtime: &'a ConversationToolRuntime,
        lifecycle: AttemptLifecycle,
    ) -> Result<Self, MailboxError> {
        if tool_runtime.conversation_id() != &request.conversation_id {
            return Err(MailboxError::ConversationMismatch {
                expected: request.conversation_id.clone(),
                actual: tool_runtime.conversation_id().clone(),
            });
        }
        let store = tool_runtime.durable_store();
        if store.conversation_id() != &request.conversation_id {
            return Err(MailboxError::Durable(
                rustx_session::StoreError::ConversationIdMismatch {
                    stored: store.conversation_id().clone(),
                    requested: request.conversation_id.clone(),
                },
            ));
        }
        context_runtime.engine.set_image_projection(
            tool_runtime.artifacts().clone(),
            request
                .model
                .primary()
                .capabilities()
                .request_image_budget(),
        );
        #[cfg(test)]
        {
            context_runtime.monotonic_clock = runtime_policy.monotonic_clock.clone();
            if !context_runtime.summarizer.has_backend() {
                let backend = crate::runtime::auxiliary::executor::AuxiliaryExecutor::for_test(
                    store.clone(),
                    runtime_policy.monotonic_clock.clone(),
                )
                .map_err(|error| MailboxError::Durable(StoreError::Storage(error.message)))?;
                context_runtime.summarizer.bind_backend(
                    std::sync::Arc::new(backend),
                    context_runtime.resource_revision.get(),
                );
            }
        }
        let snapshot = capability.snapshot();
        let lifecycle = context_runtime
            .native_composition
            .bind(
                &mut context_runtime.assembly,
                snapshot
                    .resolved_profile()
                    .map(|profile| &profile.extensions),
                tool_runtime,
                lifecycle,
            )
            .map_err(|error| {
                MailboxError::Durable(StoreError::InvalidReference(error.to_string()))
            })?;
        if snapshot.conversation_id() != tool_runtime.conversation_id()
            || snapshot.workspace_root() != tool_runtime.workspace().root()
        {
            return Err(MailboxError::CapabilityOwnershipMismatch {
                capability_conversation: snapshot.conversation_id().clone(),
                runtime_conversation: tool_runtime.conversation_id().clone(),
                capability_workspace: snapshot.workspace_root().to_path_buf(),
                runtime_workspace: tool_runtime.workspace().root().to_path_buf(),
            });
        }
        let mut conversation = core::mem::take(&mut request.conversation);
        conversation.bind_bodies(store.canonical_bodies());
        Ok(Self {
            permission_task: None,
            committed_permission_task_message: runtime_policy.permission_task_message,
            conversation,
            generation_policy: frozen_generation_policy(&request),
            request,
            capability,
            cancellation,
            tool_runtime,
            store,
            durable_failure: None,
            durable_failure_kind: None,
            pending_continuation: None,
            continuation_owner: None,
            continuation_source: None,
            pending_fresh_inbound: None,
            active_input_wave_ids: Vec::new(),
            cached_recall_decision: None,
            staged_inbound: None,
            goal_human_grant: std::sync::Mutex::new(None),
            goal_executor: None,
            schedule_authorization: std::sync::Mutex::new(None),
            pending_post_tool_batch: None,
            stop_boundary: task.stop.map(|stop| *stop),
            context_runtime,
            asynchronous: runtime_policy.asynchronous,
            subagent_context: runtime_policy.subagent_context,
            workspace_changes: runtime_policy.workspace_changes,
            role: runtime_policy.role,
            workflow_output_feedback: None,
            malformed_tool_batches: task.malformed_batches,
            lifecycle,
            logical_step: LogicalStep::begin(None),
            compaction_control: super::compaction::CompactionControl::default(),
            deferred_context: Vec::new(),
            context_generation_serial: 0,
            measurements: RequestMeasurements::default(),
            last_request_id: None,
            generation_timing: None,
            publication_policy: CoalescePolicy::default(),
            monotonic_clock: runtime_policy.monotonic_clock,
            model_timeout_policy: runtime_policy.model_timeout_policy,
            tool_deadline_policy: runtime_policy.tool_deadline_policy,
            publication: None,
            publication_settlement_failed: false,
            delivery: super::Delivery::default(),
            #[cfg(test)]
            pauses: test_sync::ExecutionPauses::default(),
            turn: task.closed_turn,
            terminal_emitted: false,
            entry:task.action,
            precommitted_terminal: None,
            permission_reminder: rustx_transcript::runtime::permission::reminder::PermissionReminderState::for_admission(
                runtime_policy.approval_mode,
                runtime_policy.last_permission_reminder_mode,
            ),
        })
    }

    pub(crate) fn bind_goal_executor(&mut self, reference: rustx_transcript::goal::GoalRef) {
        self.goal_executor = Some(reference);
    }

    pub(crate) fn bind_live(&mut self, live: &'a super::RuntimeObserver) {
        self.delivery.live = Some(live);
    }

    #[cfg(test)]
    pub(crate) fn observe(&mut self, capture: &'a dyn crate::agent::ExecutionCapture) {
        self.delivery.capture = Some(capture);
    }

    #[cfg(test)]
    pub(crate) fn install_publication_policy(
        &mut self,
        policy: CoalescePolicy,
        clock: std::sync::Arc<dyn MonotonicClock>,
    ) {
        self.publication_policy = policy;
        self.monotonic_clock = clock;
    }

    #[cfg(target_os = "linux")]
    #[cfg(test)]
    pub(crate) fn install_model_timeout_policy(&mut self, policy: ModelTimeoutPolicy) {
        self.model_timeout_policy = policy;
    }

    /// Installs the resolved generation-safety policy of one attempt.
    ///
    /// Production resolves the policy at the model-invocation layer. A test
    /// installs an explicit one so a budget regression is decided by the
    /// policy alone, without streaming a quarter of a megabyte through the
    /// publication and durability planes, and so a policy whose two bounds
    /// are unrelated can be exercised directly.
    #[cfg(target_os = "linux")]
    #[cfg(test)]
    pub(crate) fn install_generation_policy(&mut self, policy: GenerationSafetyPolicy) {
        self.generation_policy = policy;
    }
}

#[cfg(test)]
mod tests;
