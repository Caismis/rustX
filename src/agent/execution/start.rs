use std::sync::Arc;

#[cfg(test)]
use super::attribution;
use super::request::{FrozenLogicalInput, PreparedModelTurn};
use super::terminal::Terminal;
use super::{AgentExecution, DurableFailureKind};
use crate::agent::cancellation::StartAdjudication;
use crate::agent::observer::AgentExecutionObserver;
use crate::context::tokens::ObservedAnchor;
use crate::context::tokens::ProviderObservedInput;
use crate::durable::observation::NativeObservationBatch;
use crate::durable::{ModelTurnStartCommit, ModelTurnStartCommitDisposition};
use crate::events::types::{AttemptFailure, RuntimeEvent};
use crate::message::types::MessageBlock;
use crate::model::adapter::validation::PreparedModelRequest;
use crate::model::types::ModelUsage;
use crate::runtime::identity::{AttemptId, MessageId};
use crate::runtime::types::RuntimeError;
use chrono::Utc;

pub(super) struct StartedModelTurn {
    #[cfg(feature = "issue-387-profile")]
    pub(super) adapter_input_profile: crate::model::adapter::profile::InputLayout,
    pub(super) request_start_ms: Option<u64>,
    pub(super) request: PreparedModelRequest,
    pub(super) message_id: MessageId,
}

#[derive(Clone, PartialEq)]
pub(super) struct RequestObservationIdentity {
    pub(super) invocation: crate::model::ModelInvocationConfig,
    pub(super) continuation: Option<crate::runtime::continuation::ProviderContinuationState>,
}

fn publish_model_turn_start_events(
    observer: Option<&dyn AgentExecutionObserver>,
    attempt_id: &AttemptId,
    commit: &ModelTurnStartCommit,
) {
    if commit.disposition != ModelTurnStartCommitDisposition::NewlyCommitted {
        return;
    }
    for event in commit.events() {
        if let Some(observer) = observer {
            observer.observe_event(
                attempt_id,
                &event.event,
                event.sequence,
                event.tool_occurrence.as_ref(),
                event
                    .observation
                    .as_ref()
                    .and_then(|ephemeral| ephemeral.get::<NativeObservationBatch>()),
            );
        }
    }
}

#[derive(Default)]
pub(super) struct RequestMeasurements {
    pub(super) observed: Option<ProviderObservedInput>,
    pub(super) observed_request_identity: Option<Arc<RequestObservationIdentity>>,
    pub(super) last_request_identity: Option<Arc<RequestObservationIdentity>>,
    pub(super) last_request_anchor: Option<ObservedAnchor>,
    pub(super) last_request_estimated_input: Option<u64>,
}

impl RequestMeasurements {
    fn started(
        &mut self,
        identity: Arc<RequestObservationIdentity>,
        anchor: ObservedAnchor,
        estimated_input: u64,
    ) {
        self.last_request_identity = Some(identity);
        self.last_request_anchor = Some(anchor);
        self.last_request_estimated_input = Some(estimated_input);
    }

    pub(super) fn withdraw(&mut self) {
        self.observed = None;
        self.observed_request_identity = None;
    }
}
impl AgentExecution<'_> {
    fn validate_peer_inputs(
        &self,
        batch: &crate::runtime::inbound::InboundBatch,
        mailbox: &crate::runtime::inbound::ConversationInboundMailbox,
    ) -> Result<bool, crate::durable::ConversationStoreError> {
        if !batch.items().iter().any(|item| {
            matches!(
                item.message().source,
                crate::message::UserSource::Session { .. }
            )
        }) {
            return Ok(true);
        }
        let root = self.tool_runtime.fleet.get().map(|binding| &binding.root);
        let pending = self.store.load_pending()?;
        for item in pending {
            if !matches!(
                item.message.source,
                crate::message::UserSource::Session { .. }
            ) || !batch
                .items()
                .iter()
                .any(|selected| selected.sequence == item.sequence)
            {
                continue;
            }
            let Some((root, key)) = root.zip(item.correlation.as_deref()) else {
                return Err(crate::durable::ConversationStoreError::Storage(
                    "peer authority unavailable".into(),
                ));
            };
            let Some(receipt) = self
                .store
                .lookup_peer(key)?
                .filter(|r| r.inbound_sequence == item.sequence && r.message_id == item.message.id)
            else {
                return Err(crate::durable::ConversationStoreError::Storage(
                    "peer receipt unavailable".into(),
                ));
            };
            let verify = || {
                crate::local_runtime::peer::valid_input(
                    root,
                    batch.conversation_id(),
                    key,
                    &receipt,
                )
            };
            if !verify()
                .or_else(|_| verify())
                .map_err(crate::durable::ConversationStoreError::Storage)?
            {
                let publication = mailbox.pending_publication();
                let outcome = self.store.revoke_peer(&crate::durable::PendingInboundRef {
                    sequence: item.sequence,
                    revision: item.revision,
                })?;
                publication.publish_mutation(&outcome);
                return Ok(false);
            }
        }
        Ok(true)
    }

    #[allow(clippy::too_many_lines)]
    fn start_model_turn(
        &mut self,
        prepared: PreparedModelTurn,
    ) -> Result<Option<StartedModelTurn>, Terminal> {
        #[cfg(test)]
        let _profile = attribution::Timer::new(attribution::Phase::Start);
        #[cfg(test)]
        if !self.queued_stop() {
            self.pause_before_start_arbitration();
        }
        let store = std::sync::Arc::clone(&self.store);
        let mailbox = self.tool_runtime.mailbox();
        let mut publication = None;
        let arbitration = self.cancellation.arbitrate_model_turn_start(|| {
            #[cfg(test)]
            if let Some(pause) = self
                .pauses
                .start_boundary_pause
                .lock()
                .expect("start boundary pause lock")
                .as_ref()
            {
                pause.park_before_start_commit();
            }
            let context: Vec<MessageBlock> = prepared
                .context
                .iter()
                .map(|commit| commit.message().clone())
                .collect();
            if (prepared.snapshot.identity.retry_number == 0
                || context
                    .iter()
                    .any(|message| message.agent_status_metadata().is_some()))
                && self.context_runtime.assembly.status_expired(
                    &self.conversation,
                    &context,
                    self.logical_step.accepted_context.as_ref(),
                )
            {
                return Ok(None);
            }
            let request_start_ms = self.monotonic_clock.now_millis();
            let timestamp = Utc::now();
            let committed = {
                #[cfg(test)]
                let _profile = attribution::Timer::new(attribution::Phase::Commit);
                if let Some(batch) = &self.staged_inbound
                    && !self.validate_peer_inputs(batch.batch(), &mailbox)?
                {
                    return Ok(None);
                }
                let admission = self.staged_inbound.as_ref().map(|batch| {
                    publication = Some(mailbox.pending_publication());
                    crate::durable::store::request::StagedModelAdmission {
                        batch: batch.batch(),
                        start: matches!(batch, super::StagedInbound::Initial(_)).then(|| {
                            [
                                self.event_envelope(RuntimeEvent::AttemptStarted {
                                    attempt_id: self.request.attempt_id.clone(),
                                }),
                                self.event_envelope(RuntimeEvent::TurnStarted),
                            ]
                        }),
                    }
                });
                store.commit_model_start_with_admission(
                    &context,
                    &prepared.snapshot,
                    timestamp,
                    admission,
                )
            };
            committed.map(|commit| commit.map(|commit| (commit, request_start_ms)))
        });
        let (start_commit, request_start_ms) = match arbitration {
            Ok(StartAdjudication::CancelledBeforeStart) => {
                return Err(Terminal::Cancelled {
                    reason: self.cancellation.reason(),
                });
            }
            Ok(StartAdjudication::Started(Some(start_commit))) => start_commit,
            Ok(StartAdjudication::Started(None)) => return Ok(None),
            Err(crate::durable::ConversationStoreError::ActivationExpired) => {
                return Err(Terminal::Cancelled {
                    reason:
                        crate::runtime::types::CancellationReason::SubagentExecutionDeadlineExceeded,
                });
            }
            Err(crate::durable::ConversationStoreError::ActivationExhausted) => {
                return Err(Terminal::ActivationExhausted);
            }
            Err(error) => {
                self.durable_failure_kind = Some(DurableFailureKind::RequestStart);
                self.durable_failure = Some(format!(
                    "request start could not be committed durably: {error}"
                ));
                return Err(Terminal::Failed {
                    failure: AttemptFailure::Runtime {
                        error: RuntimeError::DurableStore {
                            message: format!(
                                "request start could not be committed durably: {error}"
                            ),
                        },
                    },
                });
            }
        };
        if let Some(admission) = start_commit.admission {
            self.staged_inbound = None;
            self.install_adopted_boundary(
                publication
                    .as_ref()
                    .expect("staged inbox publication")
                    .publish_adoption(admission.adopted),
            );
            for event in admission.events {
                self.record_persisted_event(event);
            }
        }
        self.pending_post_tool_batch = None;
        self.deferred_context.clear();
        let start_commit = start_commit.request;
        if prepared.snapshot.contributions.iter().any(|contribution| {
            contribution.producer
                == crate::runtime::identity::ContextContributorIdentity::Native(
                    crate::runtime::identity::NativeContextContributor::PermissionReminder,
                )
                && prepared
                    .snapshot
                    .request_context_ids
                    .contains(&contribution.message_id)
        }) {
            self.permission_reminder.consume_after_start_commit();
        }
        self.committed_permission_task_message
            .clone_from(&prepared.snapshot.permission_task_message);
        self.logical_step.last_started_request = Some(prepared.snapshot.identity.clone());
        for (commit, receipt) in prepared
            .context
            .into_iter()
            .zip(&start_commit.context_receipts)
        {
            let block = commit.message().clone();
            self.conversation.install_prepared(commit);
            if let Some(observer) = self.observer {
                observer.observe_committed(&self.request.attempt_id, &block, receipt);
            }
        }
        if let Some(observer) = self.observer {
            for (ordinal, contribution) in prepared.snapshot.contributions.iter().enumerate() {
                if prepared
                    .snapshot
                    .request_context_ids
                    .contains(&contribution.message_id)
                {
                    crate::context::contribution::observe_contribution(
                        contribution,
                        observer,
                        &self.request.attempt_id,
                        self.turn,
                        start_commit.started.observation.as_ref().and_then(|_| {
                            start_commit
                                .status_sources
                                .iter()
                                .find(|source| source.contribution_ordinal == ordinal as u64)
                        }),
                    );
                }
            }
        }
        publish_model_turn_start_events(self.observer, &self.request.attempt_id, &start_commit);
        self.measurements.started(
            prepared.request_identity.clone(),
            prepared.anchor.clone(),
            prepared.estimated_input,
        );
        self.last_request_id = Some(prepared.snapshot.request_id.clone());
        let accepts_prepared = {
            #[cfg(test)]
            let _profile = attribution::Timer::new(attribution::Phase::CommitEvidence);
            start_commit.accepts_prepared(&prepared.snapshot, prepared.request.input())
        };
        if !accepts_prepared {
            self.durable_failure_kind = Some(DurableFailureKind::RequestStart);
            let message =
                "durable request commit evidence differs from the immutable prepared input"
                    .to_owned();
            self.durable_failure = Some(message.clone());
            return Err(Terminal::Failed {
                failure: AttemptFailure::Runtime {
                    error: RuntimeError::DurableStore { message },
                },
            });
        }
        self.logical_step.current_input = Some(Box::new(FrozenLogicalInput {
            #[cfg(feature = "issue-387-profile")]
            adapter_input_profile: prepared.adapter_input_profile,
            snapshot: prepared.snapshot.clone(),
            request: prepared.request.clone(),
            anchor: prepared.anchor.clone(),
            request_identity: prepared.request_identity.clone(),
            estimated_input: prepared.estimated_input,
        }));
        Ok(Some(StartedModelTurn {
            #[cfg(feature = "issue-387-profile")]
            adapter_input_profile: prepared.adapter_input_profile,
            request_start_ms: (start_commit.disposition
                == ModelTurnStartCommitDisposition::NewlyCommitted)
                .then_some(request_start_ms),
            request: prepared.request,
            message_id: prepared.snapshot.provisional_message_id,
        }))
    }

    pub(super) fn start_actual_model_request(
        &mut self,
        prepared: PreparedModelTurn,
        next_request_ordinal: &mut u32,
    ) -> Result<Option<StartedModelTurn>, Terminal> {
        let started = self.start_model_turn(prepared)?;
        if started.is_some() {
            *next_request_ordinal = next_request_ordinal
                .checked_add(1)
                .expect("actual request ordinal cannot overflow");
        }
        Ok(started)
    }

    pub(super) fn reusable_observation(&self) -> Option<&ProviderObservedInput> {
        let observed = self.measurements.observed.as_ref()?;
        let identity = self.measurements.observed_request_identity.as_deref()?;
        (identity.invocation == self.request.model.primary().invocation_config()
            && identity.continuation == self.pending_continuation)
            .then_some(observed)
    }

    pub(super) fn record_provider_observation(&mut self, usage: &ModelUsage) {
        let Some(input_tokens) = usage.input_tokens else {
            return;
        };
        let Some(anchor) = self.measurements.last_request_anchor.take() else {
            return;
        };
        self.measurements.observed = Some(ProviderObservedInput {
            input_tokens,
            anchor,
        });
        self.measurements
            .observed_request_identity
            .clone_from(&self.measurements.last_request_identity);
    }
}

#[cfg(test)]
mod tests;
