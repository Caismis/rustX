use rustx_session::StoreError;
use rustx_session::wait::{Observation, ObservationWait, WaitOwner};
use rustx_transcript::tools::types::{ToolExecutionResult, ToolInvocationId};
use std::{sync::Arc, time::Duration};
use {
    crate::runtime::identity::AttemptId,
    rustx_transcript::runtime::cancellation::ExecutionCancellation,
};

tokio::task_local! {
    static OWNER: NativeWait;
}

#[derive(Clone)]
pub(crate) struct NativeWait {
    pub(crate) store: Arc<rustx_session::Session>,
    pub(crate) owner: WaitOwner,
    pub(crate) previous_approval: Option<Arc<rustx_session::wait::ApprovalWait>>,
    pub(crate) approval: Option<Arc<rustx_session::wait::ApprovalIntent>>,
    registered: Arc<dyn Fn(bool) + Send + Sync>,
}

impl NativeWait {
    pub(crate) fn new(
        store: Arc<rustx_session::Session>,
        attempt: AttemptId,
        invocation: ToolInvocationId,
        registered: Arc<dyn Fn(bool) + Send + Sync>,
    ) -> Self {
        Self {
            store,
            previous_approval: None,
            approval: None,
            owner: WaitOwner {
                attempt,
                invocation,
                direct: None,
            },
            registered,
        }
    }

    pub(crate) fn direct(
        store: Arc<rustx_session::Session>,
        attempt: AttemptId,
        invocation: ToolInvocationId,
        occurrence: &rustx_transcript::message::types::ToolCallOccurrenceRef,
    ) -> Self {
        let mut wait = Self::new(store, attempt, invocation, Arc::new(|_| {}));
        wait.owner.direct = Some(occurrence.clone());
        wait
    }

    pub(crate) async fn scope<F: Future>(self, future: F) -> F::Output {
        OWNER.scope(self, future).await
    }

    pub(crate) fn current(id: &ToolInvocationId) -> Option<Self> {
        OWNER
            .try_with(Clone::clone)
            .ok()
            .filter(|wait| &wait.owner.invocation == id)
    }

    pub(crate) fn pending_approval(
        id: &ToolInvocationId,
    ) -> Option<Arc<rustx_session::wait::ApprovalWait>> {
        OWNER
            .try_with(|wait| {
                if wait.approval.is_some() && &wait.owner.invocation == id {
                    wait.previous_approval.clone()
                } else {
                    None
                }
            })
            .ok()
            .flatten()
    }

    pub(crate) fn ready(&self) -> Registration {
        (self.registered)(true);
        Registration(self.registered.clone())
    }

    pub(crate) fn observe(
        &self,
        timeout: std::time::Duration,
        subject: Observation,
    ) -> Result<ObservationWait, StoreError> {
        if let Some(wait) = self.store.observation_wait(&self.owner)? {
            if wait.timeout_seconds.duration() != timeout || wait.subject != subject {
                return Err(StoreError::InvalidReference(
                    "observation subject or timeout changed".into(),
                ));
            }
            Ok(wait)
        } else {
            self.store
                .register_observation(&self.owner, subject, timeout)
        }
    }
}

pub(crate) struct Registration(Arc<dyn Fn(bool) + Send + Sync>);
impl Drop for Registration {
    fn drop(&mut self) {
        (self.0)(false);
    }
}

pub(crate) fn remaining(wait: &ObservationWait) -> Duration {
    (wait.deadline - chrono::Utc::now())
        .to_std()
        .unwrap_or_default()
        .min(wait.timeout_seconds.duration())
}

pub(crate) fn failure(
    cancellation: &ExecutionCancellation,
    error: impl std::fmt::Display,
) -> ToolExecutionResult {
    cancellation.mark_interaction_failure();
    crate::tools::native::support::failed_result(format!("durable wait failed: {error}"))
}
