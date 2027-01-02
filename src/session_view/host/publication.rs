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
    Arc, ClientState, ConversationObservation, LiveProjection, Mutex, MutexGuard,
    NativePublicationProjection, PendingObservations, PublicationGate,
};
use rustx_session::observation::NativeObservationBatch;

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
fn commit_display_inner<T>(
    state: &Mutex<ClientState>,
    publication: &PublicationGate,
    store: Option<&rustx_session::SessionReader>,
    fold: impl FnOnce(&mut LiveProjection) -> T,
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
    if let Some(store) = store
        && state.projection.can_advance_read_domains_in_memory()
        && let Some(cut) = state.projection.read_domain_cut()
        && !cut.message_gap()
        && let Ok(Some(values)) = cut.try_read_in_memory(store)
    {
        // Pass publish=true while staging is still active so any updated
        // transcript/occupancy sets batch.changed for the finish_publication() below.
        state.projection.install_read_domains(&cut, Ok(values), true);
    }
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
pub(super) fn commit_display<T>(
    state: &Mutex<ClientState>,
    publication: &PublicationGate,
    fold: impl FnOnce(&mut LiveProjection) -> T,
) -> T {
    commit_display_inner(state, publication, None, fold)
}
pub(super) fn commit_display_with_store<T>(
    state: &Mutex<ClientState>,
    publication: &PublicationGate,
    store: &rustx_session::SessionReader,
    fold: impl FnOnce(&mut LiveProjection) -> T,
) -> T {
    commit_display_inner(state, publication, Some(store), fold)
}
pub(super) fn prepared_lock<'a>(
    state: &'a Mutex<ClientState>,
    preparation: &Mutex<()>,
    publication: &PublicationGate,
    pending: &PendingObservations,
    store: &rustx_session::SessionReader,
    workflows: Option<&crate::runtime::workflow::read_model::WorkflowReadModel>,
) -> MutexGuard<'a, ClientState> {
    let _preparation = preparation.lock().expect("projection preparation mutex");
    #[cfg(test)]
    let _scope = rustx_session::sqlite::query_work::scope("prepared_lock");
    #[cfg(test)]
    publication.preparation_stage("drain");
    let observations = {
        #[cfg(test)]
        let _scope = rustx_session::sqlite::query_work::scope("journal_drain");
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
            .published_workflow_revision();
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
fn journal_failures(
    state: &Mutex<ClientState>,
    store: &rustx_session::SessionReader,
    observation: &ConversationObservation,
) -> Vec<(u64, crate::observation::failure::ViewAttemptFailure)> {
    observation
        .facts()
        .filter_map(|fact| {
            let ConversationObservation::JournalFact(witness) = fact else {
                return None;
            };
            if witness.event_kind != "attempt_failed"
                || !state
                    .lock()
                    .expect("native journal projection")
                    .projection
                    .needs_journal_failure(witness)
            {
                return None;
            }
            let failure = store
                .observation_attempt_summary(witness.attempt_id.as_ref()?, witness.sequence)
                .ok()?
                .failure?;
            Some((witness.sequence, failure))
        })
        .take(32)
        .collect()
}
pub(super) fn apply_prepared_observations(
    state: &Mutex<ClientState>,
    publication_gate: &PublicationGate,
    observations: Vec<ConversationObservation>,
    store: &rustx_session::SessionReader,
) {
    for observation in observations {
        #[cfg(test)]
        publication_gate.preparation_stage("metadata");
        prepare_display_sources(&observation);
        let references = super::super::checkpoint::observation_metadata(store, &observation);
        #[cfg(test)]
        let headers = observation_headers(store, &observation);
        #[cfg(test)]
        let terminals = observation_terminal_positions(store, &observation, None);
        let failures = journal_failures(state, store, &observation);
        let sources = observation_domain_sources(&observation);
        #[cfg(test)]
        publication_gate.preparation_stage("publish");
        commit_display_with_store(state, publication_gate, store, |projection| {
            projection.install_content_metadata(references);
            #[cfg(test)]
            projection.prepare_message_headers(headers);
            #[cfg(test)]
            projection.prepare_terminal_positions(terminals);
            for (sequence, failure) in failures {
                projection.prepare_failure(sequence, failure);
            }
            projection.apply(observation);
            projection.install_domain_sources(sources);
        });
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
        Some(commit_display_with_store(
            &inner.state,
            &inner.publication_gate,
            &inner.read_store,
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
        batch: Option<&rustx_session::observation::NativeObservationBatch>,
    ) -> crate::runtime::observation::NativeReceiptInstallation {
        let Some(inner) = self.inner.upgrade() else {
            return crate::runtime::observation::NativeReceiptInstallation::Unavailable;
        };
        let sources = observation_domain_sources(observation);
        commit_display_with_store(&inner.state, &inner.publication_gate, &inner.read_store, |projection| {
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
        receipt: &rustx_session::GoalObservationReceipt,
    ) -> crate::runtime::observation::NativeReceiptInstallation {
        let Some(inner) = self.inner.upgrade() else {
            return crate::runtime::observation::NativeReceiptInstallation::Unavailable;
        };
        let sources = vec![Arc::new(super::super::domain::DomainSource::Goal(
            source_value(receipt.view.clone()),
        ))];
        commit_display_with_store(&inner.state, &inner.publication_gate, &inner.read_store, |projection| {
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
        receipt: Option<&rustx_session::PendingObservationReceipt>,
        _cut: &rustx_session::reading::ConversationReadCut,
    ) {
        let Some(inner) = self.inner.upgrade() else {
            return;
        };
        commit_display_with_store(&inner.state, &inner.publication_gate, &inner.read_store, |projection| {
            projection.apply_pending_receipt(receipt);
        });
    }
    fn native_manual_compaction(
        &self,
        request: Option<&crate::runtime::identity::ManualCompactionRequestId>,
        batch: Option<&rustx_session::observation::NativeObservationBatch>,
    ) -> crate::runtime::observation::NativeReceiptInstallation {
        let Some(inner) = self.inner.upgrade() else {
            return crate::runtime::observation::NativeReceiptInstallation::Unavailable;
        };
        commit_display_with_store(&inner.state, &inner.publication_gate, &inner.read_store, |projection| {
            projection.apply_manual_compaction(request, batch);
            projection.native_receipt_installation()
        })
    }

    fn native_batch(
        &self,
        batch: &rustx_session::observation::NativeObservationBatch,
    ) -> crate::runtime::observation::NativeReceiptInstallation {
        let Some(inner) = self.inner.upgrade() else {
            return crate::runtime::observation::NativeReceiptInstallation::Unavailable;
        };
        commit_display_with_store(&inner.state, &inner.publication_gate, &inner.read_store, |projection| {
            projection.apply_native_batch(batch);
            projection.native_receipt_installation()
        })
    }
    fn opened(
        &self,
        attempt: &crate::runtime::identity::AttemptId,
        start: &rustx_session::stream::PublicationStreamStart,
    ) {
        if let Some(inner) = self.inner.upgrade() {
            commit_display_with_store(&inner.state, &inner.publication_gate, &inner.read_store, |projection| {
                projection.apply(ConversationObservation::PublicationOpened {
                    attempt_id: attempt.clone(),
                    start: start.clone(),
                });
            });
        }
    }
    fn frame(
        &self,
        _attempt: &crate::runtime::identity::AttemptId,
        frame: &rustx_session::stream::PublicationFrame,
        output: &rustx_session::stream::ReleasedOutput,
    ) {
        let Some(inner) = self.inner.upgrade() else {
            return;
        };
        #[cfg(test)]
        let mut hook = inner.publication_commit_hook.lock().unwrap().take();
        #[cfg(test)]
        if let Some(hook) = &mut hook {
            hook(&inner, frame, false);
        }
        commit_display_with_store(&inner.state, &inner.publication_gate, &inner.read_store, |projection| {
            projection.release_frame(frame, output);
        });
        #[cfg(test)]
        if let Some(hook) = &mut hook {
            hook(&inner, frame, true);
        }
    }
}
