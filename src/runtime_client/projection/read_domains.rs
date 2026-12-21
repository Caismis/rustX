#[cfg(test)]
use super::ConversationObservation;
#[cfg(test)]
use super::InboundItem;
#[cfg(test)]
use super::RuntimeClientCursor;
#[cfg(test)]
use super::RuntimeClientError;
#[cfg(test)]
use super::RuntimeClientSnapshot;
#[cfg(test)]
use super::SnapshotCandidate;
#[cfg(test)]
use super::views::inbound_item_view;
use super::{
    LiveReadDomains, LiveReadError, ReadDomainCut, ReadDomainValues, ReadDomains,
    RuntimeClientEvent, RuntimeClientProjection,
};
use crate::durable::ConversationStoreError;

impl ReadDomainCut {
    pub(crate) fn read_live(
        &self,
        store: &dyn crate::durable::ConversationStore,
        supersession: &super::ReadSupersession,
    ) -> LiveReadDomains {
        let cut = self.source_cut.as_ref().ok_or_else(|| {
            LiveReadError::Store(ConversationStoreError::InvalidReference(
                "native read-domain source cut unavailable".into(),
            ))
        })?;
        let head = store
            .observation_checkpoint_head(
                cut,
                self.through,
                super::checkpoint::CHECKPOINT_NATIVE_HEAD_ITEMS,
                &|| supersession.retires(self),
            )
            .map_err(|error| {
                if matches!(error, ConversationStoreError::ObservationCutExpired)
                    && !supersession.retires(self)
                    && let Ok(current) = store.observation_read_cut()
                    && current.read.mutation_revision > cut.read.mutation_revision
                {
                    let mut advanced = cut.read.clone();
                    advanced.mutation_revision = current.read.mutation_revision;
                    if advanced.reconstructible_from(&current.read)
                        && cut.inherited_through == current.inherited_through
                    {
                        return LiveReadError::AwaitPending(advanced.mutation_revision);
                    }
                }
                LiveReadError::Store(error)
            })?;
        Ok(ReadDomainValues {
            projection_head: head.projection_head,
            transcript: head.transcript,
            transcript_rows: crate::observation::transcript::PreparedTranscriptHead::new(
                head.transcript_rows,
            ),
            occupancy: head.occupancy,
            trace: None,
            trace_total: head.trace_total,
        })
    }

    #[cfg(test)]
    pub(crate) fn read(&self, store: &dyn crate::durable::ConversationStore) -> ReadDomains {
        let mut domains = self.read_checkpoint(store)?;
        let trace_cut = self
            .source_cut
            .as_ref()
            .ok_or(crate::durable::ConversationStoreError::ObservationCutExpired)?;
        let mut trace = super::trace::TraceProjection::at_cut(store, trace_cut)?
            .page(None, super::trace::TRACE_PAGE_LIMIT)?;
        trace.read_cut = None;
        domains.trace = Some(trace);
        Ok(domains)
    }

    pub(super) fn read_checkpoint(
        &self,
        store: &dyn crate::durable::ConversationStore,
    ) -> ReadDomains {
        let mut page = if let Some(cut) = &self.source_cut {
            crate::observation::transcript::transcript_header_view(store.transcript_header_page(
                cut,
                None,
                super::checkpoint::CHECKPOINT_NATIVE_HEAD_ITEMS,
            )?)
        } else {
            return Err(crate::durable::ConversationStoreError::InvalidReference(
                "native read-domain source cut unavailable".into(),
            ));
        };
        super::response::decorate_through(store, &mut page, self.through)?;
        let occupancy = crate::observation::occupancy::read(store, self.through)?;
        let trace_total = store.observation_trace_total(self.through)?;
        Ok(ReadDomainValues {
            projection_head: projection_head_view(store, self.through)?,
            transcript_rows: crate::observation::transcript::PreparedTranscriptHead::from_entries(
                &page
                    .source_cut
                    .as_ref()
                    .expect("native source cut")
                    .read
                    .conversation_id,
                &page.entries,
            ),
            transcript: page,
            occupancy,
            trace: None,
            trace_total,
        })
    }
}
#[cfg(test)]
impl SnapshotCandidate {
    pub(crate) fn read_domains(
        &self,
        store: &dyn crate::durable::ConversationStore,
    ) -> ReadDomains {
        self.read_cut.read(store)
    }

    pub(crate) fn materialize(
        mut self,
        store: &dyn crate::durable::ConversationStore,
    ) -> Result<Self, RuntimeClientError> {
        let domains = self
            .read_domains(store)
            .map_err(|e| RuntimeClientError::RuntimeFailure {
                message: e.to_string(),
            })?;
        self.snapshot.transcript = domains.transcript;
        self.snapshot.context.occupancy = domains.occupancy;
        self.snapshot.context.projection_head = domains.projection_head;
        self.snapshot.trace =
            domains
                .trace
                .ok_or_else(|| RuntimeClientError::ObservationUnavailable {
                    message: "complete snapshot Trace head unavailable".into(),
                })?;
        Ok(self)
    }
}
pub(super) fn projection_head_view(
    store: &dyn crate::durable::ConversationStore,
    through: u64,
) -> Result<
    Option<crate::observation::head::RuntimeClientProjectionHeadView>,
    crate::durable::ConversationStoreError,
> {
    store.observation_projection_head(through)
}

impl RuntimeClientProjection {
    #[cfg(test)]
    pub(crate) fn snapshot_candidate(&self) -> Result<SnapshotCandidate, RuntimeClientError> {
        #[cfg(test)]
        self.probe_snapshot_enter();
        self.capture_candidate()
    }

    pub(crate) fn request_failed_read_domains(&mut self) -> Option<(ReadDomainCut, bool)> {
        self.read_failure.as_ref()?;
        self.request_read_domains()
    }

    pub(crate) fn request_read_domains(&mut self) -> Option<(ReadDomainCut, bool)> {
        if self.exhausted
            || (!self.read_domains_dirty && self.read_failure.is_none())
            || self.validate_source_prefix().is_err()
        {
            return None;
        }
        let newly_requested = !self.read_domains_requested;
        self.read_domains_requested = true;
        self.read_domains_dirty = true;
        self.read_domain_cut().map(|cut| (cut, newly_requested))
    }

    pub(crate) fn read_domain_candidate(&self) -> Option<ReadDomainCut> {
        if self.subscribers.is_empty() && !self.read_domains_requested {
            return None;
        }
        self.read_domain_cut()
    }

    #[cfg(test)]
    pub(super) fn capture_candidate(&self) -> Result<SnapshotCandidate, RuntimeClientError> {
        if self.exhausted {
            return Err(RuntimeClientError::ProjectionExhausted);
        }
        Ok(SnapshotCandidate {
            snapshot: self.checkpoint_candidate()?.snapshot,
            cursor: self.cursor,
            trace_through: self.journal_through,
            read_cut: self.read_domain_fence(),
        })
    }

    pub(super) fn advance_read_revision(&mut self) -> bool {
        let Some(revision) = self.read_revision.checked_add(1) else {
            self.publication_failed(&super::RuntimeClientError::ProjectionExhausted);
            return false;
        };
        self.read_revision = revision;
        self.latest_read_revision
            .store(revision, std::sync::atomic::Ordering::Release);
        true
    }

    pub(crate) fn read_supersession(&self) -> super::ReadSupersession {
        super::ReadSupersession(std::sync::Arc::clone(&self.latest_read_revision))
    }

    pub(crate) fn read_domain_fence(&self) -> ReadDomainCut {
        ReadDomainCut {
            revision: self.read_revision,
            through: self.read_through,
            source_cut: self.working_read_cut().source_cut,
        }
    }

    #[cfg(test)]
    pub(crate) fn request_read_domains_for_test(&mut self) {
        self.read_domains_requested = true;
        self.read_domains_dirty = true;
    }

    pub(crate) fn read_domain_cut(&self) -> Option<ReadDomainCut> {
        (self.read_domains_dirty && !self.exhausted && !self.native_source_pending())
            .then(|| self.read_domain_fence())
    }

    pub(crate) fn install_live_read_domains(&mut self, cut: &ReadDomainCut, read: LiveReadDomains) {
        let domains = match read {
            Ok(value) => Ok(value),
            Err(LiveReadError::Store(error)) => Err(error),
            Err(LiveReadError::AwaitPending(revision)) => {
                if !self.exhausted && self.read_domain_fence() == *cut {
                    self.await_pending_epoch(revision);
                }
                return;
            }
        };
        self.install_read_domains(cut, domains, true);
    }

    pub(crate) fn install_read_domains(
        &mut self,
        cut: &ReadDomainCut,
        read: ReadDomains,
        publish: bool,
    ) -> bool {
        if self.exhausted
            || self.read_domain_fence() != *cut
            || (!self.read_domains_dirty && self.read_failure.is_none())
        {
            return false;
        }
        self.read_domains_requested = false;
        let ReadDomainValues {
            projection_head,
            transcript,
            transcript_rows,
            occupancy,
            mut trace,
            trace_total,
        } = match read {
            Ok(value) => value,
            Err(error) => {
                self.read_domains_dirty = false;
                let mut message = error.to_string();
                if message.len() > 1024 {
                    let mut end = 1024;
                    while !message.is_char_boundary(end) {
                        end -= 1;
                    }
                    message.truncate(end);
                }
                self.read_failure = Some(message);
                self.wake_subscribers();
                return true;
            }
        };
        let recovered_failure = self.read_failure.take().is_some();
        if recovered_failure {
            self.wake_subscribers();
        }
        self.read_domains_dirty = false;
        let trace_changed = trace.as_mut().is_some_and(|trace| {
            super::super::trace::repair_records(&mut trace.records, &self.snapshot);
            trace.read_cut.clone_from(&self.snapshot.trace.read_cut);
            self.snapshot.trace != *trace
        });
        if let Some(trace) = &trace {
            self.source_frontiers.insert(
                "trace.records".into(),
                super::super::trace::checkpoint_frontier(
                    trace_total,
                    trace.records.len() as u64,
                    trace.next_cursor.as_ref(),
                ),
            );
        } else {
            self.install_native_trace_total(Some(trace_total));
        }
        let occupancy_changed = self.snapshot.context.occupancy != occupancy;
        let projection_head_changed = self.snapshot.context.projection_head != projection_head;
        if recovered_failure
            || self.snapshot.transcript != transcript
            || occupancy_changed
            || projection_head_changed
            || trace_changed
        {
            if self.transcript_bindings.values() != transcript.content.as_slice() {
                self.transcript_bindings = transcript.content.clone().into();
            }
            self.transcript_head.replace(transcript_rows);
            self.snapshot.transcript.install(&transcript);
            if let Some(trace) = &mut trace {
                if trace_changed {
                    trace.read_cut = None;
                }
                if self.snapshot.trace.records != trace.records {
                    self.trace_head = super::super::checkpoint::PreparedTraceHead::default();
                }
                self.snapshot.trace.install(trace);
            }
            if occupancy_changed {
                self.snapshot.context.occupancy.clone_from(&occupancy);
            }
            if projection_head_changed {
                self.snapshot
                    .context
                    .projection_head
                    .clone_from(&projection_head);
            }
            if publish {
                self.publish(RuntimeClientEvent::ReadDomainsUpdated {
                    projection_head,
                    transcript: Box::new(transcript),
                    trace: trace_changed.then_some(trace).flatten().map(Box::new),
                    occupancy,
                    todos: self.snapshot.todos.owned(),
                });
            }
        }
        true
    }

    pub(crate) fn initialize_read_domains(
        &mut self,
        store: &dyn crate::durable::ConversationStore,
    ) {
        self.read_domains_dirty = true;
        if let Some(cut) = self.read_domain_cut() {
            self.install_read_domains(&cut, cut.read_checkpoint(store), false);
        }
    }

    #[cfg(test)]
    pub(crate) fn snapshot(
        &self,
    ) -> Result<(RuntimeClientSnapshot, RuntimeClientCursor), RuntimeClientError> {
        #[cfg(test)]
        self.probe_snapshot_enter();
        if self.exhausted {
            return Err(RuntimeClientError::ProjectionExhausted);
        }
        if let Some(message) = &self.read_failure {
            return Err(RuntimeClientError::ObservationUnavailable {
                message: message.clone(),
            });
        }
        Ok((self.snapshot_ref().materialize(), self.cursor))
    }

    #[cfg(test)]
    pub(crate) fn snapshot_cut(
        &self,
    ) -> Result<(RuntimeClientSnapshot, RuntimeClientCursor, u64), RuntimeClientError> {
        let (snapshot, cursor) = self.snapshot()?;
        Ok((snapshot, cursor, self.journal_through))
    }

    #[cfg(test)]
    pub(crate) fn repair_pending(&mut self, items: Vec<InboundItem>) {
        let pending: Vec<_> = items.iter().map(inbound_item_view).collect();
        if self.snapshot.inbound.pending != pending {
            self.apply(ConversationObservation::PendingInboundChanged(items));
        }
    }
}
