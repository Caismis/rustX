use super::AgentExecution;
use super::start::StartedModelTurn;
use super::terminal::Terminal;
use crate::events::types::{AttemptFailure, RuntimeEvent};
use crate::model::adapter::{ModelStream, ModelStreamItem};
use crate::model::assembly::ModelEventAssembler;
use crate::model::deadline::ModelRequestDeadline;
use crate::model::error::{ModelError, ModelErrorKind};
use crate::model::event::ModelEvent;
use crate::model::generation::GenerationGuard;
use crate::model::generation_evidence::GenerationTiming;
use crate::runtime::RequestId;
use crate::runtime::identity::MessageId;
use crate::runtime::types::RuntimeError;
use futures_util::StreamExt;
use futures_util::future::{BoxFuture, pending};

pub(super) enum StreamTerminal {
    Completed,
    Failed { error: ModelError },
}

pub(super) struct ModelInvocation {
    pub(super) message_id: MessageId,
    pub(super) assembler: ModelEventAssembler,
    pub(super) terminal: StreamTerminal,
}

impl AgentExecution<'_> {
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
        let deadline = ModelRequestDeadline::new(self.model_timeout_policy, dispatch_frontier_ms);
        self.generation_timing = Some(GenerationTiming::started_at(
            dispatch_frontier_ms,
            request_start_ms,
        ));
        let guard = GenerationGuard::new(self.generation_policy);
        #[cfg(feature = "issue-387-profile")]
        let adapter_dispatch_profile = crate::model::adapter::profile::NativeScope::new(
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
        #[cfg(feature = "issue-387-profile")]
        drop(adapter_dispatch_profile);
        let mut assembler = ModelEventAssembler::new();
        let terminal = match self
            .consume_model_stream(&mut assembler, &message_id, stream, deadline, guard)
            .await
        {
            Ok(stream_terminal) => stream_terminal,
            Err(terminal) => return Err(terminal),
        };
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
        mut stream: ModelStream,
        mut deadline: ModelRequestDeadline,
        mut guard: GenerationGuard,
    ) -> Result<StreamTerminal, Terminal> {
        let mut stream_terminal = None;
        let mut stream_started = false;
        #[cfg(test)]
        let mut model_stream_item_count = 0_u32;
        loop {
            let publication_wait: BoxFuture<'static, ()> = self
                .publication
                .as_ref()
                .filter(|_| !matches!(stream_terminal, Some(StreamTerminal::Failed { .. })))
                .and_then(|publication| {
                    publication
                        .coalescer
                        .latency_deadline_millis()
                        .into_iter()
                        .chain(publication.persist_deadline)
                        .min()
                })
                .map_or_else(
                    || -> BoxFuture<'static, ()> { Box::pin(pending()) },
                    |deadline| self.monotonic_clock.wait_until_millis(deadline),
                );
            let pending_deadline = deadline.pending();
            let timeout_wait: BoxFuture<'static, ()> = match pending_deadline {
                Some((_, deadline_millis)) => {
                    self.monotonic_clock.wait_until_millis(deadline_millis)
                }
                None => Box::pin(pending::<()>()),
            };
            let next = tokio::select! {
                biased;
                item = stream.next() => item,
                () = self.cancellation.cancelled() => {
                    if let Some(terminal) = stream_terminal.take() {
                        return Ok(terminal);
                    }
                    self.hold_interrupted_output();
                    return Err(self.durable_failure_terminal_from_state().unwrap_or_else(|| self.cancelled_terminal()));
                }
                () = publication_wait => {
                    self.flush_publication();
                    if let Some(terminal) = self.durable_failure_terminal_from_state() {
                        return Err(terminal);
                    }
                    continue;
                }
                () = timeout_wait => {
                    let Some((phase, _)) = pending_deadline else {
                        return Err(Terminal::Failed {
                            failure: AttemptFailure::Runtime {
                                error: RuntimeError::ContractViolation {
                                    message: "a model request deadline expired with no pending deadline"
                                        .to_owned(),
                                },
                            },
                        });
                    };
                    drop(stream);
                    let error = ModelError::timeout(phase);
                    self.settle_model_request_failure(assembler, &error)?;
                    return Ok(StreamTerminal::Failed { error });
                }
            };
            let Some(item) = next else {
                if let Some(terminal) = stream_terminal.take() {
                    return Ok(terminal);
                }
                break;
            };
            #[cfg(test)]
            {
                model_stream_item_count = model_stream_item_count.saturating_add(1);
            }
            if stream_terminal.is_some() {
                return Err(Terminal::Failed {
                    failure: AttemptFailure::Runtime {
                        error: RuntimeError::ContractViolation {
                            message: "model stream item after the terminal event".to_owned(),
                        },
                    },
                });
            }
            if matches!(
                &item,
                ModelStreamItem::Event(ModelEvent::Failed { error })
                    if error.kind == ModelErrorKind::Cancelled
                        && self.cancellation.is_cancelled()
            ) {
                self.hold_interrupted_output();
                return Err(self
                    .durable_failure_terminal_from_state()
                    .unwrap_or_else(|| self.cancelled_terminal()));
            }
            if matches!(&item, ModelStreamItem::Progress(_)) && !stream_started {
                return Err(Terminal::Failed {
                    failure: AttemptFailure::Runtime {
                        error: RuntimeError::ContractViolation {
                            message: "model stream progress before Started".to_owned(),
                        },
                    },
                });
            }
            let observed_at_ms = self.monotonic_clock.now_millis();
            deadline.observe(&item, observed_at_ms);
            if let (ModelStreamItem::Event(event), Some(timing)) =
                (&item, self.generation_timing.as_mut())
            {
                let first = timing.first_output_ms().is_none();
                timing.observe(event, observed_at_ms);
                if first
                    && let (Some(millis), Some(observer), Some(request)) = (
                        timing.first_output_ms(),
                        self.observer,
                        self.last_request_id.as_ref(),
                    )
                {
                    observer.observe_first_output(request, millis);
                }
            }
            if let Some(failure) = guard.observe(&item) {
                drop(stream);
                let error = self.settle_generation_anomaly(assembler, failure)?;
                return Ok(StreamTerminal::Failed { error });
            }
            match item {
                ModelStreamItem::Progress(_) => {}
                ModelStreamItem::Event(event) => {
                    if let Err(error) = assembler.push(&event) {
                        return Err(Terminal::Failed {
                            failure: AttemptFailure::Runtime { error },
                        });
                    }
                    match event {
                        ModelEvent::Completed { finish_reason, .. } => {
                            if let Some(failure) =
                                GenerationGuard::classify_completion(&finish_reason)
                                    .filter(|_| !assembler.has_tool_calls())
                            {
                                let error = self.settle_generation_anomaly(assembler, failure)?;
                                stream_terminal = Some(StreamTerminal::Failed { error });
                            } else {
                                stream_terminal = Some(StreamTerminal::Completed);
                            }
                        }
                        ModelEvent::Failed { error } => {
                            self.settle_model_request_failure(assembler, &error)?;
                            stream_terminal = Some(StreamTerminal::Failed { error });
                        }
                        ModelEvent::Started => {
                            stream_started = true;
                            self.open_publication(assistant_message_id);
                            if let Some(terminal) = self.durable_failure_terminal_from_state() {
                                return Err(terminal);
                            }
                        }
                        event => {
                            self.publish_model_event(event);
                            if let Some(terminal) = self.durable_failure_terminal_from_state() {
                                return Err(terminal);
                            }
                        }
                    }
                }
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
        Err(Terminal::Failed {
            failure: AttemptFailure::Runtime {
                error: RuntimeError::ContractViolation {
                    message: "model stream ended without a terminal event".to_owned(),
                },
            },
        })
    }

    pub(super) fn settle_model_request_failure(
        &mut self,
        assembler: &ModelEventAssembler,
        error: &ModelError,
    ) -> Result<(), Terminal> {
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
        let generation = self.settle_generation_evidence();
        let failure = RuntimeEvent::ModelRequestFailed {
            owner,
            request_id,
            error: error.clone(),
            usage,
            generation,
        };
        if error.generation.is_some() || error.kind == ModelErrorKind::MalformedToolProposal {
            self.emit(failure);
        } else {
            self.hold_interrupted_output();
            if let Some(terminal) = self.durable_failure_terminal_from_state() {
                return Err(terminal);
            }
            self.settle_interrupted_output(Some(self.event_envelope(failure)))
                .map_err(|error| Terminal::Failed {
                    failure: AttemptFailure::Runtime { error },
                })?;
        }
        if let Some(terminal) = self.durable_failure_terminal_from_state() {
            return Err(terminal);
        }
        Ok(())
    }

    pub(super) fn exact_started_request_owner(
        &self,
        request_id: &RequestId,
    ) -> Option<crate::model::ModelRequestOwner> {
        let identity = self.logical_step.last_started_request.as_ref()?;
        (&identity.request_id() == request_id).then(|| crate::model::ModelRequestOwner::Agent {
            identity: identity.clone(),
        })
    }

    pub(super) fn settle_generation_evidence(
        &mut self,
    ) -> Option<crate::model::generation_evidence::GenerationEvidence> {
        let terminal_ms = self.monotonic_clock.now_millis();
        self.generation_timing
            .take()
            .map(|timing| timing.settle(terminal_ms))
    }
}
