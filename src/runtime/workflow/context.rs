use std::sync::Arc;

use crate::runtime::MonotonicClock;
use crate::runtime::cancellation::{ExecutionCancellation, ExecutionCancellationTrigger};
use crate::runtime::subagent::NativeExecutionContext;
use crate::tools::deadline::{ToolCancellationCause, ToolDeadlineKind};
use crate::tools::invocation::{NativeInvocationScope, NativeInvocationServices};

#[derive(Clone)]
pub(crate) struct WorkflowExecutionContext {
    pub(super) agent: NativeExecutionContext,
    pub(super) native: Arc<NativeInvocationServices>,
    pub(super) content: super::content::ContentAccess,
    deadline: Option<Arc<ScheduledDeadline>>,
    pub(crate) admitted_run: Option<Arc<std::sync::OnceLock<super::WorkflowRunId>>>,
}

struct ScheduledDeadline {
    clock: Arc<dyn MonotonicClock>,
    due: u64,
    trigger: Arc<ExecutionCancellationTrigger>,
}

impl WorkflowExecutionContext {
    pub(crate) fn new(
        agent: NativeExecutionContext,
        native: Arc<NativeInvocationServices>,
    ) -> Self {
        Self {
            agent,
            native,
            content: super::content::ContentAccess::default(),
            deadline: None,
            admitted_run: None,
        }
    }

    pub(super) fn invocation_scope<'a>(
        &'a self,
        cancellation: &'a ExecutionCancellation,
    ) -> NativeInvocationScope<'a> {
        let capability = self.agent.resources().capability();
        NativeInvocationScope::new(
            &self.native,
            capability.available_tools().registrations(),
            capability.effective_environment(),
            cancellation,
        )
        .with_workflow_resources(capability.script_registry())
    }

    pub(super) fn with_workflow_deadline(
        mut self,
        clock: Arc<dyn MonotonicClock>,
        due: u64,
        trigger: Arc<ExecutionCancellationTrigger>,
    ) -> Self {
        self.deadline = Some(Arc::new(ScheduledDeadline {
            clock,
            due,
            trigger,
        }));
        self
    }

    pub(super) fn ancestor_remaining(
        &self,
        cancellation: &ExecutionCancellation,
    ) -> Option<std::time::Duration> {
        let scheduled = self.deadline.as_ref().map(|deadline| {
            std::time::Duration::from_millis(
                deadline.due.saturating_sub(deadline.clock.now_millis()),
            )
        });
        scheduled
            .into_iter()
            .chain(
                cancellation
                    .hard_deadline()
                    .map(|due| due.saturating_duration_since(tokio::time::Instant::now())),
            )
            .min()
    }

    pub(super) fn check_workflow_deadline(&self, cancellation: &ExecutionCancellation) {
        if !cancellation.is_cancelled()
            && let Some(deadline) = &self.deadline
            && deadline.clock.now_millis() >= deadline.due
        {
            deadline
                .trigger
                .cancel(ToolCancellationCause::Deadline(ToolDeadlineKind::Hard));
        }
    }

    #[cfg(test)]
    pub(super) fn with_test_workflow(mut self, program: &super::WorkflowProgram) -> Self {
        self.agent = self.agent.with_test_workflow(program);
        self
    }

    #[cfg(test)]
    pub(super) fn with_test_policy(
        mut self,
        policy: crate::runtime::subagent::InheritedExecutionPolicy,
    ) -> Self {
        self.agent = self.agent.with_test_policy(policy);
        self
    }
}
