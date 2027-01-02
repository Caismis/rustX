use super::AgentExecution;
use super::terminal::Terminal;
use rustx_events::types::AttemptFailure;
use rustx_host::generation::Generation;
use rustx_model::stream::DeferredHandle;
use rustx_session::work::DeferredPoll;
use rustx_transcript::runtime::types::RuntimeError;

impl<'a> AgentExecution<'a> {
    pub(super) fn park_deferred(
        &mut self,
        handle: DeferredHandle,
        poll_after_ms: Option<u64>,
    ) -> Result<(), Terminal> {
        let delay = i64::try_from(poll_after_ms.unwrap_or(5000)).unwrap_or(i64::MAX);
        let due_ms = chrono::Utc::now()
            .timestamp_millis()
            .saturating_add(delay.max(1));
        self.checkpoint_deferred(DeferredPoll::Waiting { handle, due_ms })?;
        crate::runtime::process_death::reach("after:deferred_wait");
        Ok(())
    }

    fn checkpoint_deferred(&mut self, next: DeferredPoll) -> Result<(), Terminal> {
        let input = self
            .logical_step
            .current_input
            .as_ref()
            .expect("started model request");
        self.store
            .checkpoint_deferred(&input.snapshot, self.logical_step.deferred.as_ref(), &next)
            .map_err(|error| {
                self.durable_failure_terminal("checkpoint deferred response", &error)
            })?;
        self.logical_step.deferred = Some(next);
        Ok(())
    }

    pub(super) async fn fetch_deferred(&mut self) -> Result<Generation<'a>, Terminal> {
        if let Some(DeferredPoll::Waiting { handle, due_ms }) = &self.logical_step.deferred {
            self.wait_for_provider(*due_ms).await?;
            self.checkpoint_deferred(DeferredPoll::Fetching(handle.clone()))?;
        }
        if self.cancellation.is_cancelled() {
            return Err(self.cancelled_terminal());
        }
        let Some(DeferredPoll::Fetching(handle)) = &self.logical_step.deferred else {
            unreachable!("a fetch requires the checked-out job id")
        };
        let stream = self
            .request
            .model
            .primary()
            .adapter()
            .fetch_deferred(handle, self.cancellation.model_cancellation())
            .ok_or_else(|| Terminal::Failed {
                failure: AttemptFailure::Runtime {
                    error: RuntimeError::ContractViolation {
                        message: "The model binding cannot fetch its deferred answer.".into(),
                    },
                },
            })?;
        Ok(Generation::new(
            stream,
            self.cancellation,
            self.model_timeout_policy,
            self.generation_policy,
            self.monotonic_clock.now_millis(),
        ))
    }

    pub(super) async fn cancel_deferred(&mut self) {
        let Some(poll) = self.logical_step.deferred.take() else {
            return;
        };
        let handle = match poll {
            DeferredPoll::Waiting { handle, .. } | DeferredPoll::Fetching(handle) => handle,
        };
        if let Some(cancel) = self
            .request
            .model
            .primary()
            .adapter()
            .cancel_deferred(&handle)
        {
            let _ = tokio::time::timeout(std::time::Duration::from_secs(2), cancel).await;
        }
    }
}
