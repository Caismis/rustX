use std::sync::Arc;

use crate::runtime::subagent::NativeExecutionContext;
use crate::tools::invocation::{NativeInvocationScope, NativeInvocationServices};
use rustx_transcript::runtime::cancellation::{
    ExecutionCancellation, ExecutionCancellationTrigger,
};
use rustx_transcript::runtime::workflow::{WorkflowDeadline, WorkflowDeadlineSource};
use rustx_transcript::tools::deadline::{ToolCancellationCause, ToolDeadlineKind};

#[derive(Clone)]
pub(crate) struct WorkflowExecutionContext {
    pub(super) agent: NativeExecutionContext,
    pub(super) native: Arc<NativeInvocationServices>,
    pub(super) content: super::content::ContentAccess,
    deadline: Option<Arc<RunTimer>>,
    pub(super) run_deadline: Option<WorkflowDeadline>,
    pub(crate) invocation_origin: Option<rustx_transcript::runtime::workflow::WorkflowRunOrigin>,
    pub(crate) admitted_run:
        Option<Arc<std::sync::OnceLock<rustx_transcript::runtime::workflow::WorkflowRunId>>>,
}

struct RunTimer {
    due: u64,
    trigger: ExecutionCancellationTrigger,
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
            run_deadline: None,
            invocation_origin: None,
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

    pub(super) fn scheduled_timer(
        &mut self,
        trigger: ExecutionCancellationTrigger,
        due: u64,
        started_at_millis: u64,
        timeout: u64,
    ) {
        self.deadline = Some(Arc::new(RunTimer { due, trigger }));
        self.run_deadline = Some(WorkflowDeadline {
            started_at_millis,
            settled_at_millis: None,
            effective_millis: timeout,
            source: WorkflowDeadlineSource::Workflow,
        });
    }

    pub(super) fn start_timer(
        &mut self,
        parent: &ExecutionCancellation,
        timeout: std::time::Duration,
    ) -> ExecutionCancellation {
        let ingress = tokio::time::Instant::now();
        let now = self.native.clock.now_millis();
        let (trigger, execution) = parent.child_execution();
        let execution = execution.with_hard_deadline(ingress + timeout);
        let remaining = execution
            .hard_deadline()
            .expect("Run timer installed")
            .saturating_duration_since(ingress)
            .as_nanos()
            .div_ceil(1_000_000);
        let remaining = u64::try_from(remaining).expect("bounded workflow duration");
        let ancestor = parent
            .ancestor_hard_deadline()
            .is_some_and(|due| due < ingress + timeout);
        self.run_deadline = Some(WorkflowDeadline {
            started_at_millis: chrono::Utc::now().timestamp_millis().unsigned_abs(),
            settled_at_millis: None,
            effective_millis: remaining,
            source: if ancestor {
                WorkflowDeadlineSource::Ancestor
            } else {
                WorkflowDeadlineSource::Workflow
            },
        });
        self.deadline = Some(Arc::new(RunTimer {
            due: now.saturating_add(remaining),
            trigger,
        }));
        execution
    }

    pub(super) async fn expire(&self, cancellation: &ExecutionCancellation) {
        let timer = self.deadline.as_ref().expect("Run timer installed");
        self.native.clock.wait_until_millis(timer.due).await;
        self.check_workflow_deadline(cancellation);
    }

    pub(super) fn ancestor_remaining(
        &self,
        cancellation: &ExecutionCancellation,
    ) -> Option<std::time::Duration> {
        let run = self.deadline.as_ref().map(|deadline| {
            std::time::Duration::from_millis(
                deadline.due.saturating_sub(self.native.clock.now_millis()),
            )
        });
        run.into_iter()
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
            && self.native.clock.now_millis() >= deadline.due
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
        policy: rustx_events::runtime::subagent::InheritedExecutionPolicy,
    ) -> Self {
        self.agent = self.agent.with_test_policy(policy);
        self
    }
}
