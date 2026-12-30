#[cfg(test)]
use super::ProjectionStage;
use super::sources::native_actor_transition;
use super::sources::observation_domain_sources;
#[cfg(test)]
use super::sources::observation_headers;
#[cfg(test)]
use super::sources::observation_terminal_positions;
use super::sources::prepare_display_sources;
use super::sources::source_value;
use super::{
    Arc, ClientState, ConversationObservation, ConversationStore, Mutex, MutexGuard,
    NativePublicationProjection, PendingObservations, PublicationGate, RuntimeClientProjection,
};
use crate::durable::observation::NativeObservationBatch;

impl PublicationGate {
    #[cfg(test)]
    pub(super) fn worker_stage(&self, name: &'static str) {
        self.diagnostics.lock().unwrap().worker = Some(ProjectionStage::new(name));
    }

    #[cfg(test)]
    pub(super) fn preparation_stage(&self, name: &'static str) {
        self.diagnostics.lock().unwrap().preparation = Some(ProjectionStage::new(name));
    }

    #[cfg(test)]
    pub(super) fn publication_stage(&self, name: &'static str) {
        self.diagnostics.lock().unwrap().publication = Some(ProjectionStage::new(name));
    }

    #[cfg(test)]
    pub(super) fn read_stage(
        &self,
        name: &'static str,
        cut: &super::super::projection::ReadDomainCut,
    ) {
        self.diagnostics.lock().unwrap().read = Some((ProjectionStage::new(name), cut.clone()));
    }

    #[cfg(test)]
    pub(super) fn diagnostic(&self) -> String {
        let Ok(state) = self.diagnostics.try_lock() else {
            return "stage diagnostic busy or poisoned".into();
        };
        let describe =
            |value: &Option<ProjectionStage>| value.as_ref().map(ProjectionStage::describe);
        format!(
            "worker={:?} preparation={:?} publication={:?} physical_read={:?}",
            describe(&state.worker),
            describe(&state.preparation),
            describe(&state.publication),
            state
                .read
                .as_ref()
                .map(|(stage, cut)| (stage.describe(), cut))
        )
    }

    #[cfg(test)]
    pub(super) fn settlement_lock<'a, T>(&self, boundary: &'a Mutex<T>) -> MutexGuard<'a, T> {
        match boundary.try_lock() {
            Ok(guard) => guard,
            Err(std::sync::TryLockError::WouldBlock) => {
                let hook = self.settlement_contention_hook.lock().unwrap().take();
                if let Some(hook) = hook {
                    hook();
                }
                boundary
                    .lock()
                    .expect("test settlement publication boundary")
            }
            Err(std::sync::TryLockError::Poisoned(_)) => {
                panic!("test settlement publication boundary poisoned");
            }
        }
    }

    pub(super) fn generation(&self) -> u64 {
        *self.progress.0.lock().expect("native publication progress")
    }
    fn completed(&self) {
        let mut generation = self.progress.0.lock().expect("native publication progress");
        *generation = generation.saturating_add(1);
        self.progress.1.notify_all();
    }
    pub(super) fn wait_after(&self, generation: u64, deadline: std::time::Instant) {
        let mut current = self.progress.0.lock().expect("native publication progress");
        while *current == generation {
            let Some(remaining) = deadline.checked_duration_since(std::time::Instant::now()) else {
                break;
            };
            let (next, elapsed) = self
                .progress
                .1
                .wait_timeout(current, remaining)
                .expect("native publication progress wait");
            current = next;
            if elapsed.timed_out() {
                break;
            }
        }
    }
}
pub(super) fn commit_display<T>(
    state: &Mutex<ClientState>,
    publication: &PublicationGate,
    fold: impl FnOnce(&mut RuntimeClientProjection) -> T,
) -> T {
    #[cfg(test)]
    if let Some(hook) = publication.before_publish.lock().unwrap().take() {
        hook();
    }
    #[cfg(test)]
    publication.publication_stage("fold");
    let mut state = state.lock().expect("native display capture");
    state.projection.begin_publication();
    let installed = fold(&mut state.projection);
    #[cfg(test)]
    if let Some(hook) = publication.before_install.lock().unwrap().take() {
        hook();
    }
    state.projection.finish_publication();
    drop(state);
    publication.completed();
    #[cfg(test)]
    publication.publication_stage("idle");
    installed
}
pub(super) fn prepared_lock<'a>(
    state: &'a Mutex<ClientState>,
    preparation: &Mutex<()>,
    publication: &PublicationGate,
    pending: &PendingObservations,
    store: &dyn ConversationStore,
    workflows: Option<&crate::runtime::workflow::read_model::WorkflowReadModel>,
) -> MutexGuard<'a, ClientState> {
    let _preparation = preparation.lock().expect("projection preparation mutex");
    #[cfg(test)]
    let _scope = crate::durable::sqlite::query_work::scope("prepared_lock");
    #[cfg(test)]
    publication.preparation_stage("drain");
    let observations = {
        #[cfg(test)]
        let _scope = crate::durable::sqlite::query_work::scope("journal_drain");
        pending.drain()
    };
    #[cfg(test)]
    if !observations.is_empty() {
        let hook = publication.preparation_hook.lock().unwrap().take();
        if let Some(hook) = hook {
            hook();
        }
    }
    apply_prepared_observations(state, publication, observations, store);
    #[cfg(test)]
    publication.preparation_stage("workflow");
    if let Some(workflows) = workflows
        && !pending.has_unpublished()
    {
        let revision = state
            .lock()
            .expect("native Workflow descriptor")
            .projection
            .snapshot_ref()
            .workflows
            .revision;
        let cuts = workflows
            .published_source_cuts_after(revision)
            .into_iter()
            .filter(|cut| cut.revision > revision)
            .map(crate::observation::workflow_source::WorkflowReadSource::new)
            .collect::<Vec<_>>();
        if !cuts.is_empty() {
            apply_prepared_observations(
                state,
                publication,
                vec![ConversationObservation::Workflow(cuts)],
                store,
            );
        }
    }
    #[cfg(test)]
    publication.preparation_stage("idle");
    state.lock().expect("runtime client host lock poisoned")
}
pub(super) fn journal_preparation(
    store: &dyn ConversationStore,
    observation: &ConversationObservation,
) -> Vec<(
    u64,
    Option<crate::observation::failure::RuntimeClientAttemptFailure>,
    Option<crate::observation::tool::JournalFieldRef>,
)> {
    observation
        .facts()
        .filter_map(|fact| {
            let ConversationObservation::JournalFact(witness) = fact else {
                return None;
            };
            let failure = if witness.event_kind == "attempt_failed" {
                witness
                    .attempt_id
                    .as_ref()
                    .and_then(|attempt| {
                        store
                            .observation_attempt_summary(attempt, witness.sequence)
                            .ok()
                    })
                    .and_then(|summary| summary.failure)
            } else {
                None
            };
            let field = match witness.event_kind.as_str() {
                "tool_execution_completed" => Some("result"),
                "tool_execution_failed" => Some("error"),
                _ => None,
            };
            let source = field.and_then(|field| {
                let path = vec!["event".into(), field.into()];
                store
                    .event_value_read(witness.sequence, witness.sequence, &path, 0, 1)
                    .ok()
                    .map(|chunk| crate::observation::tool::JournalFieldRef {
                        sequence: witness.sequence,
                        path,
                        encoded_bytes: chunk.readable_end,
                    })
            });
            Some((witness.sequence, failure, source))
        })
        .take(32)
        .collect()
}
pub(super) fn apply_prepared_observations(
    state: &Mutex<ClientState>,
    publication_gate: &PublicationGate,
    observations: Vec<ConversationObservation>,
    store: &dyn ConversationStore,
) {
    for mut observation in observations {
        #[cfg(test)]
        publication_gate.preparation_stage("metadata");
        prepare_display_sources(&observation);
        let publication_content =
            super::super::checkpoint::publication_content_evidence(&observation);
        let references = super::super::checkpoint::observation_metadata(store, &observation);
        #[cfg(test)]
        let headers = observation_headers(store, &observation);
        #[cfg(test)]
        let terminals = observation_terminal_positions(store, &observation, None);
        let journal = journal_preparation(store, &observation);
        let sources = observation_domain_sources(&observation);
        super::super::checkpoint::bound_publication_payload(&mut observation);
        #[cfg(test)]
        publication_gate.preparation_stage("publish");
        commit_display(state, publication_gate, |projection| {
            projection.prepare_publication_content(publication_content);
            projection.install_content_metadata(references);
            #[cfg(test)]
            projection.prepare_message_headers(headers);
            #[cfg(test)]
            projection.prepare_terminal_positions(terminals);
            for (sequence, failure, source) in journal {
                projection.prepare_journal_fact(sequence, failure, source);
            }
            projection.apply(observation);
            projection.install_domain_sources(sources);
        });
    }
}
impl NativePublicationProjection {
    pub(super) fn commit_observation(
        &self,
        observation: ConversationObservation,
        content: Vec<super::super::checkpoint::PreparedPublicationContent>,
        receipt: Option<&crate::publication::PublicationFrameReceipt>,
    ) {
        let Some(inner) = self.inner.upgrade() else {
            return;
        };
        #[cfg(test)]
        let mut hook = matches!(&observation, ConversationObservation::Publication { .. })
            .then(|| inner.publication_commit_hook.lock().unwrap().take())
            .flatten();
        #[cfg(test)]
        if let Some(hook) = &mut hook {
            hook(&inner, std::slice::from_ref(&observation), false);
        }
        #[cfg(test)]
        let evidence = hook.as_ref().map(|_| observation.clone());
        commit_display(&inner.state, &inner.publication_gate, |projection| {
            projection.prepare_publication_content(content);
            if let Some(receipt) = receipt {
                projection.prepare_publication_frontier(receipt);
            }
            projection.apply(observation);
        });
        #[cfg(test)]
        if let Some(hook) = &mut hook {
            hook(
                &inner,
                std::slice::from_ref(evidence.as_ref().unwrap()),
                true,
            );
        }
    }
}
impl crate::runtime::observation::PublicationProjectionCommit for NativePublicationProjection {
    fn native_actor(
        &self,
        observation: &ConversationObservation,
    ) -> Option<crate::runtime::observation::NativeReceiptInstallation> {
        if !native_actor_transition(observation) {
            return None;
        }
        let Some(inner) = self.inner.upgrade() else {
            return Some(crate::runtime::observation::NativeReceiptInstallation::Unavailable);
        };
        if let Some(sink) = inner.interaction_lifecycle.get() {
            for fact in observation.facts() {
                match fact {
                    ConversationObservation::InteractionPending { interaction, .. } => {
                        sink.pending(&inner.conversation_id, interaction, Arc::downgrade(&inner));
                    }
                    ConversationObservation::InteractionSettled { interaction, .. } => {
                        sink.retired(interaction);
                    }
                    #[cfg(test)]
                    ConversationObservation::InteractionRemoved { interaction } => {
                        sink.retired(interaction);
                    }
                    ConversationObservation::SubagentLifecycle { snapshot, .. }
                        if snapshot.state.is_terminal() =>
                    {
                        sink.origin_retired(&snapshot.child_conversation_id);
                    }
                    _ => {}
                }
            }
        }
        let observation = observation.clone();
        prepare_display_sources(&observation);
        let audit_batches = observation
            .facts()
            .filter_map(|fact| match fact {
                ConversationObservation::InteractionPending {
                    audit: Some((event, _)),
                    ..
                }
                | ConversationObservation::InteractionSettled {
                    audit: Some((event, _)),
                    ..
                } => Some(
                    event
                        .observation
                        .as_ref()
                        .and_then(|ephemeral| ephemeral.get::<NativeObservationBatch>().cloned()),
                ),
                _ => None,
            })
            .collect::<Vec<_>>();
        let sources = observation_domain_sources(&observation);
        Some(commit_display(
            &inner.state,
            &inner.publication_gate,
            |projection| {
                projection.apply(observation);
                for batch in audit_batches {
                    if let Some(batch) = batch {
                        projection.apply_native_batch(&batch);
                    } else {
                        projection.mark_observation_unavailable(
                            "native Interaction audit source unavailable".into(),
                        );
                    }
                }
                projection.install_domain_sources(sources);
                projection.native_receipt_installation()
            },
        ))
    }
    fn native_owner(
        &self,
        observation: &ConversationObservation,
        batch: Option<&crate::durable::observation::NativeObservationBatch>,
    ) -> crate::runtime::observation::NativeReceiptInstallation {
        let Some(inner) = self.inner.upgrade() else {
            return crate::runtime::observation::NativeReceiptInstallation::Unavailable;
        };
        let sources = observation_domain_sources(observation);
        commit_display(&inner.state, &inner.publication_gate, |projection| {
            projection.apply(observation.clone());
            if let Some(batch) = batch {
                projection.apply_native_batch(batch);
            } else {
                projection.mark_observation_unavailable(
                    "native Registry commit source unavailable".into(),
                );
            }
            projection.install_domain_sources(sources);
            projection.native_receipt_installation()
        })
    }
    fn native_goal(
        &self,
        receipt: &crate::durable::GoalObservationReceipt,
    ) -> crate::runtime::observation::NativeReceiptInstallation {
        let Some(inner) = self.inner.upgrade() else {
            return crate::runtime::observation::NativeReceiptInstallation::Unavailable;
        };
        let sources = vec![Arc::new(super::super::domain::DomainSource::Goal(
            source_value(receipt.view.clone()),
        ))];
        commit_display(&inner.state, &inner.publication_gate, |projection| {
            projection.apply(ConversationObservation::GoalChanged(receipt.view.clone()));
            if let Some(pending) = &receipt.pending {
                projection.apply_pending_receipt(Some(pending));
            }
            if let Some(native) = &receipt.native {
                projection.apply_native_batch(native);
            } else {
                projection.mark_observation_unavailable(
                    "native Goal observation source unavailable".into(),
                );
            }
            projection.install_domain_sources(sources);
            projection.native_receipt_installation()
        })
    }
    fn native_pending(
        &self,
        receipt: Option<&crate::durable::PendingObservationReceipt>,
        _cut: &crate::durable::reading::ConversationReadCut,
    ) {
        let Some(inner) = self.inner.upgrade() else {
            return;
        };
        commit_display(&inner.state, &inner.publication_gate, |projection| {
            projection.apply_pending_receipt(receipt);
        });
    }
    fn native_manual_compaction(
        &self,
        request: Option<&crate::runtime::identity::ManualCompactionRequestId>,
        batch: Option<&crate::durable::observation::NativeObservationBatch>,
    ) -> crate::runtime::observation::NativeReceiptInstallation {
        let Some(inner) = self.inner.upgrade() else {
            return crate::runtime::observation::NativeReceiptInstallation::Unavailable;
        };
        commit_display(&inner.state, &inner.publication_gate, |projection| {
            projection.apply_manual_compaction(request, batch);
            projection.native_receipt_installation()
        })
    }

    fn native_batch(
        &self,
        batch: &crate::durable::observation::NativeObservationBatch,
    ) -> crate::runtime::observation::NativeReceiptInstallation {
        let Some(inner) = self.inner.upgrade() else {
            return crate::runtime::observation::NativeReceiptInstallation::Unavailable;
        };
        commit_display(&inner.state, &inner.publication_gate, |projection| {
            projection.apply_native_batch(batch);
            projection.native_receipt_installation()
        })
    }
    fn opened(
        &self,
        attempt: &crate::runtime::identity::AttemptId,
        start: &crate::publication::PublicationStreamStart,
    ) {
        self.commit_observation(
            ConversationObservation::PublicationOpened {
                attempt_id: attempt.clone(),
                start: start.clone(),
            },
            Vec::new(),
            None,
        );
    }
    fn frame(
        &self,
        attempt: &crate::runtime::identity::AttemptId,
        frame: &crate::publication::PublicationFrame,
        receipt: &crate::publication::PublicationFrameReceipt,
    ) {
        if receipt.unavailable {
            if let Some(inner) = self.inner.upgrade() {
                inner
                    .state
                    .lock()
                    .expect("native publication source fence")
                    .projection
                    .mark_observation_unavailable(
                        "native publication display source unavailable".into(),
                    );
            }
            return;
        }
        assert_eq!(
            frame.stream_id, receipt.stream_id,
            "frozen native staging stream"
        );
        assert_eq!(
            frame.sequence, receipt.sequence,
            "frozen native staging sequence"
        );
        let content = receipt
            .content
            .iter()
            .filter_map(|reference| {
                let crate::observation::content::ContentSource::LivePublicationPrefix {
                    component,
                    block_index,
                    ..
                } = &reference.source
                else {
                    return None;
                };
                Some(super::super::checkpoint::PreparedPublicationContent {
                    suffix: receipt.suffix_bytes.is_some()
                        && *component
                            == crate::observation::content::PublicationContentComponent::Payload,
                    stream_id: receipt.stream_id.clone(),
                    block_index: *block_index,
                    revision: reference.content_revision,
                    component: *component,
                    representation: reference.representation,
                    base_length: receipt
                        .suffix_bytes
                        .filter(|_| {
                            *component
                                == crate::observation::content::PublicationContentComponent::Payload
                        })
                        .map(|bytes| {
                            reference
                                .readable_end
                                .checked_sub(bytes)
                                .expect("frozen staged suffix frontier")
                        }),
                    readable_end: reference.readable_end,
                })
            })
            .collect();
        let frame = super::super::checkpoint::bounded_publication_frame(frame);
        self.commit_observation(
            ConversationObservation::Publication {
                attempt_id: attempt.clone(),
                frame,
            },
            content,
            Some(receipt),
        );
    }
}
