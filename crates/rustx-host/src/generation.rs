//! Scheduling and validation of a foreground provider stream.
use crate::assembly::ModelEventAssembler;
use crate::cancellation::AgentCancellation;
use futures_util::{StreamExt, future::pending};
use rustx_model::deadline::{ModelRequestDeadline, ModelTimeoutPhase, ModelTimeoutPolicy};
use rustx_model::error::{ModelError, ModelErrorKind};
use rustx_model::event::ModelEvent;
use rustx_model::generation::{GenerationFailure, GenerationGuard, GenerationSafetyPolicy};
use rustx_model::generation_evidence::GenerationTiming;
use rustx_model::stream::{DeferredHandle, ModelStream, ModelStreamItem};
use rustx_transcript::runtime::{monotonic::MonotonicClock, types::RuntimeError};

pub struct Generation<'a> {
    stream: ModelStream,
    deadline: ModelRequestDeadline,
    guard: GenerationGuard,
    cancellation: &'a AgentCancellation,
    phase: Phase,
}

enum Phase {
    AwaitStart,
    Streaming,
    Terminal,
}

pub enum Step {
    Deferred {
        handle: DeferredHandle,
        poll_after_ms: Option<u64>,
    },
    Flush,
    Cancelled,
    Timeout(ModelTimeoutPhase),
    Limit(GenerationFailure),
    Progress,
    Started,
    Publish(ModelEvent),
    Completed(Option<GenerationFailure>),
    Failed(ModelError),
    End,
}

impl<'a> Generation<'a> {
    #[must_use]
    pub fn new(
        stream: ModelStream,
        cancellation: &'a AgentCancellation,
        timeout: ModelTimeoutPolicy,
        safety: GenerationSafetyPolicy,
        dispatch_ms: u64,
    ) -> Self {
        Self {
            deadline: ModelRequestDeadline::new(timeout, dispatch_ms),
            guard: GenerationGuard::new(safety),
            stream,
            cancellation,
            phase: Phase::AwaitStart,
        }
    }

    /// A ready provider item takes precedence over cancellation and elapsed timers.
    /// # Errors
    /// Rejects invalid stream order and inconsistent assembly events.
    pub async fn next(
        &mut self,
        clock: &dyn MonotonicClock,
        flush_ms: Option<u64>,
        first_frame_pending: bool,
        assembler: &mut ModelEventAssembler,
        timing: Option<&mut GenerationTiming>,
        first_output: impl FnOnce(u64) + Send,
    ) -> Result<Step, RuntimeError> {
        let wait = |deadline: Option<u64>| async move {
            match deadline {
                Some(ms) => clock.wait_until_millis(ms).await,
                None => pending().await,
            }
        };
        let publication = wait(flush_ms);
        let deadline = self.deadline.pending();
        let timeout = wait(deadline.map(|(_, ms)| ms));
        let item = tokio::select! {
            biased;
            item=self.stream.next()=>item,
            ()=self.cancellation.cancelled()=>return Ok(Step::Cancelled),
            ()=publication=>return Ok(Step::Flush),
            ()=timeout=>return deadline.map(|(phase,_)|Step::Timeout(phase)).ok_or_else(||contract("a model request deadline expired with no pending deadline")),
            ()=std::future::ready(()), if first_frame_pending => return Ok(Step::Flush),
        };
        let Some(item) = item else {
            return if matches!(self.phase, Phase::Terminal) {
                Ok(Step::End)
            } else {
                Err(contract("model stream ended without a terminal event"))
            };
        };
        if matches!(self.phase, Phase::Terminal) {
            return Err(contract("model stream item after the terminal event"));
        }
        if let ModelStreamItem::Deferred {
            handle,
            poll_after_ms,
        } = item
        {
            if !matches!(self.phase, Phase::AwaitStart) {
                return Err(contract("a provider cannot defer a response after Started"));
            }
            self.phase = Phase::Terminal;
            return Ok(Step::Deferred {
                handle,
                poll_after_ms,
            });
        }
        match &item {
            ModelStreamItem::Event(ModelEvent::Failed { error })
                if error.kind == ModelErrorKind::Cancelled && self.cancellation.is_cancelled() =>
            {
                return Ok(Step::Cancelled);
            }
            ModelStreamItem::Progress(_) if matches!(self.phase, Phase::AwaitStart) => {
                return Err(contract("model stream progress before Started"));
            }
            _ => {}
        }
        let observed = clock.now_millis();
        self.deadline.observe(&item, observed);
        if let (ModelStreamItem::Event(event), Some(timing)) = (&item, timing) {
            let first = timing.first_output_ms().is_none();
            timing.observe(event, observed);
            if first && let Some(ms) = timing.first_output_ms() {
                first_output(ms);
            }
        }
        if let Some(failure) = self.guard.observe(&item) {
            return Ok(Step::Limit(failure));
        }
        let ModelStreamItem::Event(event) = item else {
            return Ok(Step::Progress);
        };
        assembler.push(&event)?;
        Ok(match event {
            ModelEvent::Started => {
                self.phase = Phase::Streaming;
                Step::Started
            }
            ModelEvent::Completed { finish_reason, .. } => {
                self.phase = Phase::Terminal;
                Step::Completed(
                    GenerationGuard::classify_completion(&finish_reason)
                        .filter(|_| !assembler.has_tool_calls()),
                )
            }
            ModelEvent::Failed { error } => {
                self.phase = Phase::Terminal;
                Step::Failed(error)
            }
            event => Step::Publish(event),
        })
    }
}
fn contract(message: &str) -> RuntimeError {
    RuntimeError::ContractViolation {
        message: message.into(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use rustx_transcript::runtime::{monotonic::ManualMonotonicClock, types::CancellationReason};

    fn generation(cancellation: &AgentCancellation, stream: ModelStream) -> Generation<'_> {
        Generation {
            stream,
            cancellation,
            phase: Phase::AwaitStart,
            deadline: ModelRequestDeadline::new(ModelTimeoutPolicy::default(), 0),
            guard: GenerationGuard::new(GenerationSafetyPolicy {
                max_generated_bytes: 64,
                max_reasoning_bytes: None,
            }),
        }
    }
    #[tokio::test]
    async fn ready_output_precedes_cancellation_then_cancellation_precedes_flush() {
        let clock = ManualMonotonicClock::new();
        let cancel = AgentCancellation::new(CancellationReason::UserRequested);
        let stream = futures_util::stream::iter([ModelStreamItem::Event(ModelEvent::Started)])
            .chain(futures_util::stream::pending());
        let mut run = generation(&cancel, Box::pin(stream));
        let mut assembler = ModelEventAssembler::new();
        cancel.cancel();
        assert!(matches!(
            run.next(&clock, Some(0), true, &mut assembler, None, |_| {})
                .await,
            Ok(Step::Started)
        ));
        assert!(matches!(
            run.next(&clock, Some(0), true, &mut assembler, None, |_| {})
                .await,
            Ok(Step::Cancelled)
        ));
    }
    #[tokio::test]
    async fn publication_wakes_once_before_expired_start_deadline() {
        let clock = ManualMonotonicClock::new();
        let cancel = AgentCancellation::new(CancellationReason::UserRequested);
        let mut run = generation(&cancel, Box::pin(futures_util::stream::pending()));
        let mut assembler = ModelEventAssembler::new();
        let (phase, deadline) = run.deadline.pending().unwrap();
        clock.advance(deadline);
        assert!(matches!(
            run.next(&clock, Some(deadline), true, &mut assembler, None, |_| {})
                .await,
            Ok(Step::Flush)
        ));
        assert!(
            matches!(run.next(&clock,None,true,&mut assembler,None,|_|{}).await, Ok(Step::Timeout(actual)) if actual==phase)
        );
    }
}
