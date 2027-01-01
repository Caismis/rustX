use super::AgentExecution;
use super::recovery::SemanticGenerationAnomaly;
use super::start::StartedModelTurn;
use super::terminal::Terminal;
use crate::runtime::RequestId;
use crate::runtime::identity::MessageId;
use rustx_events::types::{AttemptFailure, RuntimeEvent};
use rustx_host::agent::Retry;
use rustx_host::assembly::ModelEventAssembler;
use rustx_host::generation::{Generation, Step};
use rustx_model::error::{ModelError, ModelErrorKind, ModelRetryDisposition};
use rustx_model::generation_evidence::GenerationTiming;
use rustx_session::stream::{AfterFailure, Backoff, FailedRequest};
use rustx_session::work::Rebuild;
use rustx_transcript::runtime::types::RuntimeError;

pub(super) enum StreamTerminal {
    Completed,
    Failed { error: ModelError },
    Retry(Retry),
}

pub(super) struct ModelInvocation {
    pub(super) message_id: MessageId,
    pub(super) assembler: ModelEventAssembler,
    pub(super) terminal: StreamTerminal,
}

impl<'a> AgentExecution<'a> {
    pub(super) async fn consume_invocation(
        &mut self,
        started: StartedModelTurn,
    ) -> Result<ModelInvocation, Terminal> {
        let StartedModelTurn {
            #[cfg(feature = "issue-387-profile")]
            adapter_input_profile,
            request_start_ms,
            request,
            message_id,
        } = started;
        let dispatch_frontier_ms = self.monotonic_clock.now_millis();
        self.generation_timing = Some(GenerationTiming::started_at(
            dispatch_frontier_ms,
            request_start_ms,
        ));
        let stream = if self.logical_step.deferred.is_some() {
            self.fetch_deferred().await?
        } else {
            #[cfg(feature = "issue-387-profile")]
            let _adapter_dispatch_profile = rustx_model::adapter::profile::NativeScope::new(
                self.last_request_id
                    .as_ref()
                    .expect("native started request")
                    .as_str(),
                adapter_input_profile,
            );
            let stream = self
                .request
                .model
                .primary()
                .adapter()
                .stream_prepared(request, self.cancellation.model_cancellation());
            Generation::new(
                stream,
                self.cancellation,
                self.model_timeout_policy,
                self.generation_policy,
                dispatch_frontier_ms,
            )
        };
        let mut assembler = ModelEventAssembler::new();
        let terminal = self
            .consume_model_stream(&mut assembler, &message_id, stream)
            .await?;
        Ok(ModelInvocation {
            message_id,
            assembler,
            terminal,
        })
    }

    #[allow(clippy::too_many_lines)]
    async fn consume_model_stream(
        &mut self,
        assembler: &mut ModelEventAssembler,
        assistant_message_id: &MessageId,
        mut stream: Generation<'a>,
    ) -> Result<StreamTerminal, Terminal> {
        let mut stream_terminal = None;
        #[cfg(test)]
        let mut model_stream_item_count = 0_u32;
        loop {
            let publication = self
                .publication
                .as_ref()
                .filter(|_| matches!(stream_terminal, None | Some(StreamTerminal::Completed)));
            let first_frame_pending = stream_terminal.is_none()
                && publication.is_some_and(|p| p.coalescer.first_frame_pending());
            let flush_ms = publication.and_then(|publication| {
                publication
                    .coalescer
                    .latency_deadline_millis()
                    .into_iter()
                    .chain(publication.persist_deadline)
                    .min()
            });
            let step = stream
                .next(
                    self.monotonic_clock.as_ref(),
                    flush_ms,
                    first_frame_pending,
                    assembler,
                    self.generation_timing.as_mut(),
                    |millis| {
                        if let (Some(observer), Some(request)) =
                            (self.delivery.live, self.last_request_id.as_ref())
                        {
                            observer.observe_first_output(request, millis);
                        }
                    },
                )
                .await
                .map_err(|error| Terminal::Failed {
                    failure: AttemptFailure::Runtime { error },
                })?;
            match step {
                Step::Deferred {
                    handle,
                    poll_after_ms,
                } => {
                    drop(stream);
                    self.park_deferred(handle, poll_after_ms)?;
                    stream = self.fetch_deferred().await?;
                }
                Step::End => {
                    return stream_terminal.ok_or_else(|| Terminal::Failed {
                        failure: AttemptFailure::Runtime {
                            error: RuntimeError::ContractViolation {
                                message: "model stream ended without a terminal event".to_owned(),
                            },
                        },
                    });
                }
                Step::Cancelled => {
                    if let Some(terminal) = stream_terminal {
                        return Ok(terminal);
                    }
                    self.hold_interrupted_output();
                    return Err(self
                        .durable_failure_terminal_from_state()
                        .unwrap_or_else(|| self.cancelled_terminal()));
                }
                Step::Flush => {
                    self.flush_publication();
                    if let Some(terminal) = self.durable_failure_terminal_from_state() {
                        return Err(terminal);
                    }
                    #[cfg(test)]
                    continue;
                }
                Step::Timeout(phase) => {
                    drop(stream);
                    let error = ModelError::timeout(phase);
                    return self.settle_model_request_failure(assembler, error);
                }
                Step::Limit(failure) => {
                    drop(stream);
                    return self.settle_generation_anomaly(assembler, failure);
                }
                Step::Progress => {}
                Step::Completed(Some(failure)) => {
                    stream_terminal = Some(self.settle_generation_anomaly(assembler, failure)?);
                }
                Step::Completed(None) => {
                    self.logical_step.deferred = None;
                    stream_terminal = Some(StreamTerminal::Completed);
                }
                Step::Failed(error) => {
                    stream_terminal = Some(self.settle_model_request_failure(assembler, error)?);
                }
                Step::Started | Step::Publish(_) => {
                    if let Step::Publish(event) = step {
                        self.publish_model_event(event);
                    } else {
                        self.open_publication(assistant_message_id);
                    }
                    if let Some(terminal) = self.durable_failure_terminal_from_state() {
                        return Err(terminal);
                    }
                }
            }
            #[cfg(test)]
            {
                model_stream_item_count = model_stream_item_count.saturating_add(1);
            }
            #[cfg(test)]
            if let Some(pause) = self
                .pauses
                .model_stream_item_pause
                .lock()
                .expect("model stream item pause lock")
                .as_ref()
            {
                pause.park();
            }
            #[cfg(test)]
            {
                let arbitration_pause = self
                    .pauses
                    .model_arbitration_pause
                    .lock()
                    .expect("model arbitration pause lock")
                    .take();
                if let Some(pause) = arbitration_pause {
                    if pause.after_items() == model_stream_item_count {
                        pause.wait().await;
                    } else {
                        *self
                            .pauses
                            .model_arbitration_pause
                            .lock()
                            .expect("model arbitration pause lock") = Some(pause);
                    }
                }
            }
        }
    }

    pub(super) fn settle_model_request_failure(
        &mut self,
        assembler: &ModelEventAssembler,
        error: ModelError,
    ) -> Result<StreamTerminal, Terminal> {
        let usage = assembler.latest_usage();
        if let Some(usage) = usage.as_ref() {
            self.record_provider_observation(usage);
        }
        let Some(request_id) = self.last_request_id.clone() else {
            return Err(Terminal::Failed {
                failure: AttemptFailure::Runtime {
                    error: RuntimeError::ContractViolation {
                        message: "a model failure has no started request".to_owned(),
                    },
                },
            });
        };
        let Some(owner) = self.exact_started_request_owner(&request_id) else {
            return Err(Terminal::Failed {
                failure: AttemptFailure::Runtime {
                    error: RuntimeError::ContractViolation {
                        message: "a model failure has no matching durable start identity"
                            .to_owned(),
                    },
                },
            });
        };
        let next = self.after_failure(&error);
        let generation = self.settle_generation_evidence();
        let failure = RuntimeEvent::ModelRequestFailed {
            owner,
            request_id,
            error: error.clone(),
            usage,
            generation,
        };
        if error.generation.is_none() && error.kind != ModelErrorKind::MalformedToolProposal {
            self.hold_interrupted_output();
            if let Some(terminal) = self.durable_failure_terminal_from_state() {
                return Err(terminal);
            }
        }
        // The schedule can be observed as soon as it commits. Anchor both
        // clocks before publishing it, including time spent in the commit.
        let transition = match next {
            AfterFailure::Finish => StreamTerminal::Failed { error },
            AfterFailure::Correct { .. } => {
                StreamTerminal::Retry(Retry::Rebuild(Rebuild::Corrective))
            }
            AfterFailure::Compact => {
                StreamTerminal::Retry(Retry::Rebuild(Rebuild::Compact(Box::new(error))))
            }
            AfterFailure::Backoff(plan) => StreamTerminal::Retry(Retry::Backoff {
                plan,
                deadline_ms: self
                    .monotonic_clock
                    .now_millis()
                    .saturating_add(plan.delay_ms),
            }),
        };
        self.settle_interrupted_output(Some(FailedRequest::new(
            self.event_envelope(failure),
            next,
        )))
        .map_err(|error| Terminal::Failed {
            failure: AttemptFailure::Runtime { error },
        })?;
        if let Some(terminal) = self.durable_failure_terminal_from_state() {
            return Err(terminal);
        }
        #[cfg(test)]
        if matches!(next, AfterFailure::Backoff(_))
            && let Some(pause) = self
                .pauses
                .retry_backoff_pause
                .lock()
                .expect("retry backoff pause lock")
                .as_ref()
        {
            pause.park();
        }
        Ok(transition)
    }

    fn after_failure(&mut self, error: &ModelError) -> AfterFailure {
        if self.cancellation.is_cancelled() {
            return AfterFailure::Finish;
        }
        if let Some(anomaly) = SemanticGenerationAnomaly::classify(error) {
            let Some(input) = &self.logical_step.current_input else {
                return AfterFailure::Finish;
            };
            let recovery = &mut self.logical_step.semantic_recovery;
            return if recovery.authorize(anomaly, error.message.clone()) {
                AfterFailure::Correct {
                    number: input.next_retry_number(),
                    index: recovery.corrective_generations,
                    maximum: super::MAX_SEMANTIC_CORRECTIVE_GENERATIONS_PER_LOGICAL_STEP,
                }
            } else {
                AfterFailure::Finish
            };
        }
        if error.kind == ModelErrorKind::ContextWindowExceeded {
            return if self.logical_step.overflow_retries
                < super::MAX_CONTEXT_OVERFLOW_RETRIES_PER_MODEL_TURN
            {
                AfterFailure::Compact
            } else {
                AfterFailure::Finish
            };
        }
        self.transient_backoff(error)
            .map_or(AfterFailure::Finish, AfterFailure::Backoff)
    }

    fn transient_backoff(&self, error: &ModelError) -> Option<Backoff> {
        if error.retry_disposition != ModelRetryDisposition::Transient || error.generation.is_some()
        {
            return None;
        }
        let input = &self.logical_step.current_input.as_ref()?.snapshot;
        Backoff::next(
            input.identity.retry_number,
            input.transient_retries,
            input.max_retries.unwrap_or(0),
            error.retry_after_ms,
            self.logical_step.deferred.is_some(),
        )
    }

    pub(super) fn exact_started_request_owner(
        &self,
        request_id: &RequestId,
    ) -> Option<rustx_model::snapshot::ModelRequestOwner> {
        let identity = self.logical_step.last_started_request.as_ref()?;
        (&identity.request_id() == request_id).then(|| {
            rustx_model::snapshot::ModelRequestOwner::Agent {
                identity: identity.clone(),
            }
        })
    }

    pub(super) fn settle_generation_evidence(
        &mut self,
    ) -> Option<rustx_model::generation_evidence::GenerationEvidence> {
        let terminal_ms = self.monotonic_clock.now_millis();
        self.generation_timing
            .take()
            .map(|timing| timing.settle(terminal_ms))
    }
}
