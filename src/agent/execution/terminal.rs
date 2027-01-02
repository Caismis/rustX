use super::{AgentExecution, DurableFailureKind};
use rustx_events::runtime::interaction::InteractionFailure;
use rustx_events::types::{AttemptFailure, AttemptOutcome, RuntimeEvent};
use rustx_model::context::error::ContextError;
use rustx_session::working_set::WorkingSetError;
use rustx_transcript::model::finish::ModelFinishReason;
use rustx_transcript::runtime::types::{CancellationReason, RuntimeError};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum TerminalCommitState {
    Ready,
    Blocked,
}

pub(super) enum Terminal {
    ActivationExhausted,
    Completed { finish_reason: ModelFinishReason },
    Cancelled { reason: CancellationReason },
    Failed { failure: AttemptFailure },
}

impl Terminal {
    pub(super) fn outcome(&self) -> AttemptOutcome {
        match self {
            Self::ActivationExhausted => AttemptOutcome::LimitExceeded {
                limit: rustx_events::types::AttemptLimit::MaxTurns,
            },
            Self::Completed { finish_reason } => AttemptOutcome::Completed {
                finish_reason: finish_reason.clone(),
            },
            Self::Cancelled { reason } => AttemptOutcome::Cancelled { reason: *reason },
            Self::Failed { failure } => AttemptOutcome::Failed {
                error: failure.clone(),
            },
        }
    }
}

#[derive(Debug)]
pub(super) enum CanonicalCommitError {
    Conversation(WorkingSetError),
    Durable(rustx_session::StoreError),
    Interaction(InteractionFailure),
}

impl core::fmt::Display for CanonicalCommitError {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        match self {
            Self::Conversation(error) => write!(f, "{error}"),
            Self::Durable(error) => write!(f, "{error}"),
            Self::Interaction(error) => write!(f, "{error}"),
        }
    }
}

impl From<WorkingSetError> for CanonicalCommitError {
    fn from(error: WorkingSetError) -> Self {
        Self::Conversation(error)
    }
}

impl AgentExecution<'_> {
    pub(super) fn durable_failure_terminal(
        &mut self,
        context: &str,
        error: &dyn core::fmt::Display,
    ) -> Terminal {
        let message = format!("{context}: {error}");
        self.durable_failure_kind = Some(DurableFailureKind::CanonicalCommit);
        self.durable_failure = Some(message.clone());
        Terminal::Failed {
            failure: AttemptFailure::Runtime {
                error: RuntimeError::DurableStore { message },
            },
        }
    }

    pub(super) fn durable_failure_terminal_from_state(&self) -> Option<Terminal> {
        self.durable_failure
            .clone()
            .map(|message| Terminal::Failed {
                failure: AttemptFailure::Runtime {
                    error: RuntimeError::DurableStore { message },
                },
            })
    }

    pub(super) fn durable_failure_commit_error(&self) -> Option<CanonicalCommitError> {
        self.durable_failure.clone().map(|message| {
            CanonicalCommitError::Durable(rustx_session::StoreError::Storage(message))
        })
    }

    pub(super) fn commit_failure_terminal(
        &mut self,
        context: &str,
        error: CanonicalCommitError,
    ) -> Terminal {
        match error {
            CanonicalCommitError::Durable(error) => self.durable_failure_terminal(context, &error),
            CanonicalCommitError::Conversation(error) => Terminal::Failed {
                failure: AttemptFailure::Runtime {
                    error: RuntimeError::ContractViolation {
                        message: format!("{context}: {error}"),
                    },
                },
            },
            CanonicalCommitError::Interaction(error) => Terminal::Failed {
                failure: AttemptFailure::Runtime {
                    error: RuntimeError::Internal {
                        message: format!("{context}: {error}"),
                    },
                },
            },
        }
    }

    pub(super) fn interaction_failure_terminal() -> Terminal {
        Terminal::Failed {
            failure: AttemptFailure::Runtime {
                error: RuntimeError::Internal {
                    message: "the reliable interaction control path failed".to_owned(),
                },
            },
        }
    }

    /// The `AttemptFailed` terminal of a context-plane failure that occurred
    /// while preparing model context **before any compaction began**: an
    /// invalid pending fresh-inbound state discovered during status
    /// preparation or projection preparation that is not itself a compaction
    /// operation. Agent Status module failures are isolated by the closed
    /// engine before this boundary. These are never mislabeled as compaction
    /// failures: [`RuntimeError::ContextCompactionFailed`] is reserved for an
    /// actual proactive compaction pipeline failure.
    pub(super) fn context_failure_terminal(error: &ContextError) -> Terminal {
        Terminal::Failed {
            failure: AttemptFailure::Runtime {
                error: RuntimeError::ContextPreparationFailed {
                    message: error.message.clone(),
                },
            },
        }
    }

    pub(super) fn cancelled_terminal(&self) -> Terminal {
        Terminal::Cancelled {
            reason: self.cancellation.reason(),
        }
    }

    pub(super) fn deferred_rejected(message: String) -> Terminal {
        Terminal::Failed {
            failure: AttemptFailure::Runtime {
                error: RuntimeError::DeferredContextRejected { message },
            },
        }
    }

    pub(super) fn settle(&mut self, terminal: &Terminal) {
        if let Terminal::Cancelled { reason } = terminal
            && let Some(workflow_output) = self.role.workflow_output()
        {
            let _ = workflow_output.cancel(*reason);
        }
    }

    pub(super) fn record_event_failure(&mut self, error: &rustx_session::StoreError) {
        self.durable_failure_kind = Some(DurableFailureKind::EventJournal);
        self.durable_failure = Some(format!(
            "runtime event could not be persisted before publication: {error}"
        ));
    }

    pub(super) fn emit_terminal(&mut self, terminal: &Terminal) {
        let event = match terminal {
            Terminal::ActivationExhausted => RuntimeEvent::AttemptLimitExceeded {
                attempt_id: self.request.attempt_id.clone(),
                limit: rustx_events::types::AttemptLimit::MaxTurns,
            },
            Terminal::Completed { finish_reason } => RuntimeEvent::AttemptCompleted {
                attempt_id: self.request.attempt_id.clone(),
                finish_reason: finish_reason.clone(),
            },
            Terminal::Cancelled { reason } => RuntimeEvent::AttemptCancelled {
                attempt_id: self.request.attempt_id.clone(),
                reason: *reason,
            },
            Terminal::Failed { failure } => RuntimeEvent::AttemptFailed {
                attempt_id: self.request.attempt_id.clone(),
                error: failure.clone(),
            },
        };
        if let Some(committed) = self.precommitted_terminal.take() {
            assert_eq!(
                committed, event,
                "the native final-commit winner cannot be reclassified"
            );
            debug_assert!(
                self.terminal_emitted,
                "committed terminal published under mailbox ownership"
            );
            return;
        }
        debug_assert!(!self.terminal_emitted, "exactly one terminal event");
        if matches!(
            self.logical_step.terminal_commit_state,
            TerminalCommitState::Blocked
        ) {
            return;
        }
        self.terminal_emitted = true;
        let envelope = self.event_envelope(event);
        if let Some(super::StagedInbound::Initial(_, received)) = self.staged_inbound.take() {
            if self.durable_failure.is_some() {
                return;
            }
            let attempt = self.event_envelope(RuntimeEvent::AttemptStarted {
                attempt_id: self.request.attempt_id.clone(),
            });
            let turn = (self.turn != 0).then(|| self.event_envelope(RuntimeEvent::TurnStarted));
            match self
                .store
                .settle_model_admission(attempt, turn, envelope, received)
            {
                Ok(events) => {
                    for event in events {
                        self.record_persisted_event(&event);
                    }
                }
                Err(error) => self.record_event_failure(&error),
            }
            return;
        }
        match self.store.commit_attempt_boundary(envelope) {
            Ok(envelope) => self.record_persisted_event(&envelope),
            Err(error) => {
                self.durable_failure_kind = Some(DurableFailureKind::EventJournal);
                self.durable_failure = Some(format!(
                    "terminal event could not be persisted before publication: {error}"
                ));
            }
        }
    }
}

#[cfg(test)]
mod tests;
