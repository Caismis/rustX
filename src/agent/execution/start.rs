use std::sync::Arc;

use super::request::{FrozenLogicalInput, PreparedModelTurn};
use super::terminal::Terminal;
use super::{AgentExecution, DurableFailureKind};
use crate::runtime::identity::{AttemptId, MessageId};
use chrono::Utc;
use rustx_events::types::{AttemptFailure, RuntimeEvent};
use rustx_host::adapter::validation::PreparedModelRequest;
use rustx_host::cancellation::StartAdjudication;
use rustx_host::tokens::ObservedAnchor;
use rustx_host::tokens::ProviderObservedInput;
#[cfg(test)]
use rustx_model::agent::execution::attribution;
use rustx_model::types::ModelUsage;
use rustx_session::ModelTurnStartCommit;
use rustx_transcript::runtime::types::RuntimeError;

pub(super) struct StartedModelTurn {
    #[cfg(feature = "issue-387-profile")]
    pub(super) adapter_input_profile: rustx_model::adapter::profile::InputLayout,
    pub(super) request_start_ms: Option<u64>,
    pub(super) request: PreparedModelRequest,
    pub(super) message_id: MessageId,
}

#[derive(Clone, PartialEq)]
pub(super) struct RequestObservationIdentity {
    pub(super) invocation: rustx_model::invocation_config::ModelInvocationConfig,
    pub(super) continuation:
        Option<rustx_transcript::runtime::continuation::ProviderContinuationState>,
}

fn publish_model_turn_start_events(
    delivery: super::Delivery<'_>,
    attempt_id: &AttemptId,
    commit: &ModelTurnStartCommit,
) {
    for event in commit.events() {
        delivery.committed_event(attempt_id, event);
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
        batch: &rustx_session::PendingBatch,
        mailbox: &crate::runtime::inbound::ConversationInboundMailbox,
    ) -> Result<bool, rustx_session::StoreError> {
        let root = self.tool_runtime.fleet.get().map(|binding| &binding.root);
        for item in &batch.items {
            if !matches!(
                item.message.source,
                rustx_transcript::message::types::UserSource::Session { .. }
            ) {
                continue;
            }
            let Some((root, key)) = root.zip(item.correlation.as_deref()) else {
                return Err(rustx_session::StoreError::Storage(
                    "peer authority unavailable".into(),
                ));
            };
            let Some(receipt) = self
                .store
                .lookup_peer(key)?
                .filter(|r| r.inbound_sequence == item.sequence && r.message_id == item.message.id)
            else {
                return Err(rustx_session::StoreError::Storage(
                    "peer receipt unavailable".into(),
                ));
            };
            let verify = || {
                crate::local_runtime::peer::valid_input(root, &batch.conversation_id, key, &receipt)
            };
            if !verify()
                .or_else(|_| verify())
                .map_err(rustx_session::StoreError::Storage)?
            {
                let publication = mailbox.pending_publication();
                let outcome = self.store.revoke_peer(&rustx_session::PendingInboundRef {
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
    pub(super) fn start_model_turn(
        &mut self,
        mut prepared: PreparedModelTurn,
    ) -> Result<Option<StartedModelTurn>, Terminal> {
        #[cfg(test)]
        let _profile = attribution::Timer::new(attribution::Phase::Start);
        #[cfg(test)]
        if !self.queued_stop() {
            self.pause_before_start_arbitration();
        }
        prepared.snapshot.max_retries = Some(self.logical_step.max_retries);
        prepared.snapshot.transient_retries = self.logical_step.transient_retries;
        prepared.snapshot.overflow_retries = self.logical_step.overflow_retries;
        prepared
            .snapshot
            .workflow_feedback
            .clone_from(&self.logical_step.frozen_workflow_feedback);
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
            let context = prepared.context.messages();
            if (prepared.snapshot.identity.retry_number == 0
                || context
                    .iter()
                    .any(|message| message.agent_status_metadata().is_some()))
                && self.context_runtime.assembly.status_expired(
                    &self.conversation,
                    context,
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
                    rustx_session::request::StagedModelAdmission {
                        batch: Arc::clone(batch.batch()),
                        start: matches!(batch, super::StagedInbound::Initial(..)).then(|| {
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
                    prepared.context,
                    prepared.snapshot,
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
            Err(rustx_session::StoreError::ActivationExpired) => {
                return Err(Terminal::Cancelled {
                    reason:
                        rustx_transcript::runtime::types::CancellationReason::SubagentExecutionDeadlineExceeded,
                });
            }
            Err(rustx_session::StoreError::ActivationExhausted) => {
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
        let rustx_session::request::ModelStartCommit {
            request: start_commit,
            context,
            snapshot,
            admission,
        } = start_commit;
        if let Some(admission) = admission {
            self.staged_inbound = None;
            self.install_adopted_boundary(
                publication
                    .as_ref()
                    .expect("staged inbox publication")
                    .publish_adoption(admission.adopted),
            );
            for event in admission.events {
                self.record_persisted_event(&event);
            }
        }
        self.pending_post_tool_batch = None;
        self.deferred_context.clear();
        if snapshot.contributions.iter().any(|contribution| {
            contribution.producer
                == crate::runtime::identity::ContextContributorIdentity::Native(
                    crate::runtime::identity::NativeContextContributor::PermissionReminder,
                )
                && snapshot
                    .request_context_ids
                    .contains(&contribution.message_id)
        }) {
            self.permission_reminder.consume_after_start_commit();
        }
        for (commit, receipt) in context.into_commits().zip(&start_commit.context_receipts) {
            self.install_observed_canonical(commit, receipt);
        }
        for (ordinal, contribution) in snapshot.contributions.iter().enumerate() {
            if contribution.presentation.is_none()
                || !snapshot
                    .request_context_ids
                    .contains(&contribution.message_id)
            {
                continue;
            }
            // The native start batch already carries the status. A missing
            // source invalidates live delivery and requires a cold read.
            let source = start_commit.started.observation.as_ref().and_then(|_| {
                start_commit
                    .status_sources
                    .iter()
                    .find(|source| source.contribution_ordinal == ordinal as u64)
            });
            if source.is_none()
                && let Some(live) = self.delivery.live
            {
                live.missing_status_source();
            }
            #[cfg(test)]
            if let Some(capture) = self.delivery.capture {
                capture.observe_contribution_status(
                    contribution,
                    &self.request.attempt_id,
                    self.turn,
                    source,
                );
            }
        }
        publish_model_turn_start_events(self.delivery, &self.request.attempt_id, &start_commit);
        Ok(Some(self.install_input(
            FrozenLogicalInput {
                #[cfg(feature = "issue-387-profile")]
                adapter_input_profile: prepared.adapter_input_profile,
                snapshot,
                request: prepared.request,
                anchor: prepared.anchor,
                request_identity: prepared.request_identity,
                estimated_input: prepared.estimated_input,
            },
            Some(request_start_ms),
        )))
    }

    pub(super) fn install_input(
        &mut self,
        input: FrozenLogicalInput,
        request_start_ms: Option<u64>,
    ) -> StartedModelTurn {
        self.committed_permission_task_message
            .clone_from(&input.snapshot.permission_task_message);
        self.logical_step.last_started_request = Some(input.snapshot.identity.clone());
        self.measurements.started(
            input.request_identity.clone(),
            input.anchor.clone(),
            input.estimated_input,
        );
        self.last_request_id = Some(input.snapshot.request_id.clone());
        let started = StartedModelTurn {
            #[cfg(feature = "issue-387-profile")]
            adapter_input_profile: input.adapter_input_profile,
            request_start_ms,
            request: input.request.clone(),
            message_id: input.snapshot.provisional_message_id.clone(),
        };
        self.logical_step.current_input = Some(Box::new(input));
        started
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
