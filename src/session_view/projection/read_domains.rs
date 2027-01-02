#[cfg(test)]
use super::ConversationObservation;
#[cfg(test)]
use super::InboundItem;
use super::ReadDemand;
#[cfg(test)]
use super::SnapshotCandidate;
#[cfg(test)]
use super::ViewCursor;
#[cfg(test)]
use super::ViewError;
#[cfg(test)]
use super::ViewSnapshot;
#[cfg(test)]
use super::views::inbound_item_view;
use super::{
    LiveProjection, LiveReadDomains, LiveReadError, ReadDomainCut, ReadDomainValues, ReadDomains,
};
use rustx_session::StoreError;

impl ReadDomainCut {
    pub(crate) fn message_gap(&self) -> bool {
        self.message_gap
    }

    pub(crate) fn try_read_in_memory(
        &self,
        store: &rustx_session::SessionReader,
    ) -> Result<Option<ReadDomainValues>, StoreError> {
        if self.message_gap {
            return Ok(None);
        }
        let Some(cut) = self.source_cut.as_ref() else {
            return Ok(None);
        };
        let Some(head) = store.try_live_checkpoint_head(
            cut,
            self.through,
            super::checkpoint::CHECKPOINT_NATIVE_HEAD_ITEMS,
        )?
        else {
            return Ok(None);
        };
        Ok(Some(ReadDomainValues {
            messages: None,
            projection_head: head.projection_head,
            transcript: head.transcript,
            transcript_rows: crate::observation::transcript::PreparedTranscriptHead::new(
                head.transcript_rows,
            ),
            occupancy: head.occupancy,
            trace: None,
            trace_total: head.trace_total,
        }))
    }

    pub(crate) fn read_live(
        &self,
        store: &rustx_session::SessionReader,
        supersession: &super::ReadSupersession,
    ) -> LiveReadDomains {
        self.read_checkpoint(store, &|| supersession.retires(self))
            .map_err(|error| {
                if matches!(error, StoreError::ObservationCutExpired)
                    && !supersession.retires(self)
                    && let Some(cut) = &self.source_cut
                    && let Ok(current) = store.observation_read_cut()
                    && current.read.mutation_revision > cut.read.mutation_revision
                    && cut.read.reconstructible_immutable_from(&current.read)
                    && cut.inherited_through == current.inherited_through
                {
                    return LiveReadError::AwaitPending(current.read.mutation_revision);
                }
                LiveReadError::Store(error)
            })
    }

    pub(super) fn read_checkpoint(
        &self,
        store: &rustx_session::SessionReader,
        retired: &dyn Fn() -> bool,
    ) -> ReadDomains {
        let cut = self.source_cut.as_ref().ok_or_else(|| {
            StoreError::InvalidReference("native read-domain source cut unavailable".into())
        })?;
        let head = store.live_checkpoint_head(
            cut,
            self.through,
            super::checkpoint::CHECKPOINT_NATIVE_HEAD_ITEMS,
            retired,
        )?;
        let messages = self
            .message_gap
            .then(|| super::read::MessageWindow::read(store, cut, true))
            .transpose()?;
        Ok(ReadDomainValues {
            messages,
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
    pub(crate) fn read(&self, store: &rustx_session::SessionReader) -> ReadDomains {
        let mut domains = self.read_checkpoint(store, &|| false)?;
        let trace_cut = self
            .source_cut
            .as_ref()
            .ok_or(rustx_session::StoreError::ObservationCutExpired)?;
        let mut trace = super::trace::TraceProjection::at_cut(store, trace_cut)?
            .page(None, super::trace::TRACE_PAGE_LIMIT)?;
        trace.read_cut = None;
        domains.trace = Some(trace);
        Ok(domains)
    }
}
#[cfg(test)]
impl SnapshotCandidate {
    pub(crate) fn read_domains(&self, store: &rustx_session::SessionReader) -> ReadDomains {
        self.read_cut.read(store)
    }

    pub(crate) fn materialize(
        mut self,
        store: &rustx_session::SessionReader,
    ) -> Result<Self, ViewError> {
        let domains = self
            .read_domains(store)
            .map_err(|e| ViewError::RuntimeFailure {
                message: e.to_string(),
            })?;
        self.snapshot.transcript = domains.transcript;
        self.snapshot.context.occupancy = domains.occupancy;
        self.snapshot.context.projection_head = domains.projection_head;
        self.snapshot.trace = domains
            .trace
            .ok_or_else(|| ViewError::ObservationUnavailable {
                message: "complete snapshot Trace head unavailable".into(),
            })?;
        Ok(self)
    }
}
impl LiveProjection {
    #[cfg(test)]
    pub(crate) fn snapshot_candidate(&self) -> Result<SnapshotCandidate, ViewError> {
        #[cfg(test)]
        self.probe_snapshot_enter();
        self.capture_candidate()
    }

    pub(crate) fn request_failed_read_domains(&mut self) -> Option<(ReadDomainCut, bool)> {
        self.read_failure.as_ref()?;
        self.request_read_domains()
    }

    pub(crate) fn can_install_checkpoint(
        &self,
        seed: &super::CheckpointSeed,
        cut: &ReadDomainCut,
    ) -> bool {
        !self.batch.staging
            && !self.snapshot.shutting_down
            && self
                .visible_seed()
                .is_some_and(|current| std::ptr::eq(current.as_ref(), seed))
            && self.read_domain_cut().as_ref() == Some(cut)
    }

    pub(crate) fn request_read_domains(&mut self) -> Option<(ReadDomainCut, bool)> {
        if self.exhausted
            || self.snapshot.shutting_down
            || (self.read_demand == ReadDemand::Current && self.read_failure.is_none())
            || self.validate_source_prefix().is_err()
        {
            return None;
        }
        let newly_requested = self.read_demand != ReadDemand::Requested;
        self.read_demand = ReadDemand::Requested;
        self.read_domain_cut().map(|cut| (cut, newly_requested))
    }

    pub(crate) fn display_read_dirty(&self) -> bool {
        self.read_demand == ReadDemand::Dirty
    }

    pub(crate) fn can_advance_read_domains_in_memory(&self) -> bool {
        self.read_demand == ReadDemand::Dirty && self.read_failure.is_none()
    }

    pub(crate) fn display_read_deferred(&self) -> bool {
        self.display_read_dirty()
            && self
                .subscribers
                .iter()
                .all(|s| s.coalescing && s.consumed < self.cursor)
    }

    pub(crate) fn read_domain_candidate(&self) -> Option<ReadDomainCut> {
        if self.display_read_deferred() {
            return None;
        }
        self.read_domain_cut()
    }

    #[cfg(test)]
    pub(super) fn capture_candidate(&self) -> Result<SnapshotCandidate, ViewError> {
        if self.exhausted {
            return Err(ViewError::ProjectionExhausted);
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
            self.publication_failed(&super::ViewError::ProjectionExhausted);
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
            message_gap: self.message_gap,
            revision: self.read_revision,
            through: self.read_through,
            source_cut: self.working_read_cut().source_cut,
        }
    }

    #[cfg(test)]
    pub(crate) fn request_read_domains_for_test(&mut self) {
        self.read_demand = ReadDemand::Requested;
    }

    pub(crate) fn read_domain_cut(&self) -> Option<ReadDomainCut> {
        (self.read_demand != ReadDemand::Current
            && !self.exhausted
            && !self.native_source_pending())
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
            || (self.read_demand == ReadDemand::Current && self.read_failure.is_none())
        {
            return false;
        }
        self.read_demand = ReadDemand::Current;
        let ReadDomainValues {
            messages,
            projection_head,
            transcript,
            transcript_rows,
            occupancy,
            mut trace,
            trace_total,
        } = match read {
            Ok(value) => value,
            Err(error) => {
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
        let restored_messages = messages.is_some();
        if let Some(messages) = messages {
            self.install_window(&messages);
        }
        let recovered_failure = self.read_failure.take().is_some();
        if recovered_failure {
            self.wake_subscribers();
        }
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
            || restored_messages
            || self.snapshot.transcript != transcript
            || occupancy_changed
            || projection_head_changed
            || trace_changed
        {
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
            if publish
                && (self.batch.staging
                    || self.subscribers.iter().any(|s| s.consumed == self.cursor))
            {
                self.publish();
                return true;
            }
        }
        if publish && !self.batch.staging {
            // Only readers that already saw a partial view need a new cursor.
            self.initialize_publication_view();
        }
        true
    }

    pub(crate) fn initialize_read_domains(&mut self, store: &rustx_session::SessionReader) {
        self.read_demand.invalidate();
        if let Some(cut) = self.read_domain_cut() {
            self.install_read_domains(&cut, cut.read_checkpoint(store, &|| false), false);
        }
    }

    #[cfg(test)]
    pub(crate) fn snapshot(&self) -> Result<(ViewSnapshot, ViewCursor), ViewError> {
        #[cfg(test)]
        self.probe_snapshot_enter();
        if self.exhausted {
            return Err(ViewError::ProjectionExhausted);
        }
        if let Some(message) = &self.read_failure {
            return Err(ViewError::ObservationUnavailable {
                message: message.clone(),
            });
        }
        Ok((self.snapshot_ref().materialize(), self.cursor))
    }

    #[cfg(test)]
    pub(crate) fn snapshot_cut(&self) -> Result<(ViewSnapshot, ViewCursor, u64), ViewError> {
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
