#[cfg(any(test, feature = "test-hooks"))]
use super::super::CompactionFaultOperation;
use crate::StoreError;
use crate::process_death;
use crate::sqlite::request::snapshot::load_request_snapshot_bounded;
use crate::sqlite::{
    Session, compaction_resources, lineage, projection, provenance, reading, seq_to_i64, storage,
};
use crate::working_set::SurfaceRevision;
use rusqlite::OptionalExtension;
use rusqlite::params;
use rustx_events::types::RuntimeEventEnvelope;
use rustx_identity::MessageId;
use rustx_transcript::message::types::MessageBlock;
#[cfg(any(test, feature = "test-hooks"))]
use std::sync::atomic::Ordering;

impl crate::SessionReader {
    /// Freeze the immutable compaction source domains in one short read transaction.
    pub fn compaction_resource_cut(
        &self,
    ) -> Result<rustx_model::context::resources::ResourceReadCut, StoreError> {
        self.read_transaction(|transaction| {
            compaction_resources::cut(transaction, &self.conversation_id)
        })
    }
    /// Bounded detached canonical reads, through the Resource Read Cut.
    pub fn compaction_message_page(
        &self,
        cut: &rustx_model::context::resources::ResourceReadCut,
        after: rustx_model::context::resources::LedgerFrontier,
        ids: Option<&[MessageId]>,
        limits: crate::context_resources::ResourceLimits,
    ) -> Result<crate::context_resources::ResourcePage<MessageBlock>, StoreError> {
        self.read_transaction(|transaction| {
            compaction_resources::messages(
                transaction,
                &self.conversation_id,
                cut,
                after,
                ids,
                limits,
            )
        })
    }
    /// Keyed immutable provenance integrity, with body only when explicitly required.
    pub fn compaction_dependency(
        &self,
        cut: &rustx_model::context::resources::ResourceReadCut,
        source: &rustx_model::projected::CanonicalMessageRef,
        body_required: bool,
        limits: crate::context_resources::ResourceLimits,
    ) -> Result<rustx_model::context::checkpoint::CanonicalDependency, StoreError> {
        self.read_transaction(|transaction| {
            compaction_resources::validate(transaction, &self.conversation_id, cut, limits)?
                .dependency(source, body_required)
        })
    }
    /// Detached typed trajectory metadata and exact physical tool occurrences.
    pub fn compaction_trajectory_page(
        &self,
        cut: &rustx_model::context::resources::ResourceReadCut,
        after: rustx_model::context::resources::LedgerFrontier,
        limits: crate::context_resources::ResourceLimits,
    ) -> Result<
        crate::context_resources::ResourcePage<crate::context_resources::TrajectoryMessage>,
        StoreError,
    > {
        self.read_transaction(|transaction| {
            compaction_resources::trajectory(transaction, &self.conversation_id, cut, after, limits)
        })
    }
    /// Bounded real Journal facts, through the Resource Read Cut.
    pub fn compaction_event_page(
        &self,
        cut: &rustx_model::context::resources::ResourceReadCut,
        after: rustx_model::context::resources::JournalFrontier,
        limits: crate::context_resources::ResourceLimits,
    ) -> Result<crate::context_resources::ResourcePage<RuntimeEventEnvelope>, StoreError> {
        self.read_transaction(|transaction| {
            compaction_resources::events(transaction, &self.conversation_id, cut, after, limits)
        })
    }
    /// Only copied response provenance intersecting exact requested members.
    pub fn inherited_responses_for(
        &self,
        messages: &[MessageId],
    ) -> Result<Vec<crate::response::CompletedResponseProvenance>, StoreError> {
        let connection = self.lock()?;
        let mut selected = provenance::selected_responses(&connection, messages)?;
        if let Some(parent) = super::super::forks::history(&connection)? {
            selected.extend(
                parent
                    .completed_responses
                    .iter()
                    .filter(|response| {
                        response
                            .process_message_ids
                            .iter()
                            .any(|id| messages.contains(id))
                    })
                    .cloned(),
            );
        }
        Ok(selected)
    }
    pub fn load_inherited_turns(
        &self,
    ) -> Result<Vec<crate::reading::TurnReadingProvenance>, StoreError> {
        let connection = self.lock()?;
        let mut turns = reading::inherited_turns(&connection)?;
        if let Some(parent) = super::super::forks::history(&connection)? {
            turns.extend(parent.turns.iter().cloned());
        }
        Ok(turns)
    }
    pub fn inherited_turns_for(
        &self,
        messages: &[MessageId],
    ) -> Result<Vec<crate::reading::TurnReadingProvenance>, StoreError> {
        let connection = self.lock()?;
        let mut turns = provenance::selected_turns(&connection, messages)?;
        if let Some(parent) = super::super::forks::history(&connection)? {
            turns.extend(
                parent
                    .turns
                    .iter()
                    .filter(|turn| {
                        turn.process_message_ids
                            .iter()
                            .any(|id| messages.contains(id))
                    })
                    .cloned(),
            );
        }
        Ok(turns)
    }
    /// Captures lineage authority (R, C) in one native snapshot: revision R owns
    /// structure, invocation-time read cut C owns temporal provenance. The same
    /// R at a newer C may observe newer outcomes; captured (R, C) is immutable.
    /// Select a historical activation independently of its canonical Ledger frontier.
    pub fn read_projection_lineage_cut(
        &self,
        ledger: rustx_model::context::resources::LedgerFrontier,
        activation: rustx_model::context::checkpoint::ProjectionActivationId,
    ) -> Result<crate::reading::LineageReadCut, StoreError> {
        self.read_transaction(|transaction| {
            lineage::read_at(
                transaction,
                &self.conversation_id,
                SurfaceRevision::new(ledger.0),
                Some(activation),
                None,
            )
        })
    }
    pub fn read_lineage_cut(
        &self,
        revision: SurfaceRevision,
    ) -> Result<crate::reading::LineageReadCut, StoreError> {
        self.read_transaction(|transaction| {
            lineage::read(transaction, &self.conversation_id, revision)
        })
    }
    /// Read the current independent projection head; a dangling head fails closed.
    pub fn projected_history(&self) -> Result<crate::projection::HistoricalModelInput, StoreError> {
        self.select_history(super::HistoryEnd::Current)
    }

    /// Primary request preparation owns the committed working set. Staged
    /// inbound is appended separately after selecting the committed prefix.
    pub fn request_history(
        &self,
        revision: SurfaceRevision,
    ) -> Result<crate::projection::HistoricalModelInput, StoreError> {
        self.select_history(super::HistoryEnd::Request(revision))
    }

    fn select_history(
        &self,
        end: super::HistoryEnd,
    ) -> Result<crate::projection::HistoricalModelInput, StoreError> {
        #[cfg(any(test, feature = "test-hooks"))]
        let _stage = crate::sqlite::query_work::time_stage("projected_history");
        self.read_transaction(|transaction| {
            #[cfg(any(test, feature = "test-hooks"))]
            if Session::consume(&self.fail_projection_history_remaining)
                || self
                    .fail_projected_history_when
                    .lock()
                    .expect("projection read fault")
                    .as_ref()
                    .is_some_and(|probe| probe())
            {
                return Err(storage("fault injected: post-commit hot projection read"));
            }
            super::native_history(transaction, &self.conversation_id, &self.conn, end)
        })
    }
    /// One committed projection and its exact resource coordinates from the same snapshot.
    pub fn auxiliary_history(
        &self,
    ) -> Result<
        (
            crate::projection::HistoricalModelInput,
            rustx_model::context::resources::ResourceReadCut,
        ),
        StoreError,
    > {
        self.read_transaction(|transaction| {
            projection::auxiliary_history(transaction, &self.conversation_id, &self.conn)
        })
    }

    /// Verified activation at a journal cut or the current head. Zero denotes no checkpoint.
    pub fn projection_activation(
        &self,
        through: Option<u64>,
    ) -> Result<rustx_model::context::checkpoint::ProjectionActivationId, StoreError> {
        self.read_transaction(|transaction| self.projection_activation_tx(transaction, through))
    }

    pub(in crate::sqlite) fn projection_activation_tx(
        &self,
        transaction: &rusqlite::Transaction<'_>,
        through: Option<u64>,
    ) -> Result<rustx_model::context::checkpoint::ProjectionActivationId, StoreError> {
        let originals = projection::history_originals(transaction, through, Some(&self.conn))?;
        Ok(originals.map_or_else(Default::default, |head| {
            rustx_model::context::checkpoint::ProjectionActivationId(head.generation)
        }))
    }
    pub fn projection_at_journal_cut(
        &self,
        through: u64,
    ) -> Result<Option<crate::projection::ProjectionCheckpoint>, StoreError> {
        self.read_transaction(|transaction| projection::at_journal_cut(transaction, through))
    }
    /// Read one immutable checkpoint at the frozen resource cut with early byte admission.
    pub fn compaction_checkpoint_at(
        &self,
        cut: &rustx_model::context::resources::ResourceReadCut,
        id: &rustx_identity::CheckpointId,
        limits: crate::context_resources::ResourceLimits,
    ) -> Result<crate::projection::ProjectionCheckpoint, StoreError> {
        limits.validate()?;
        if cut.conversation_id != self.conversation_id {
            return Err(StoreError::InvalidReference(
                "foreign checkpoint resource cut".into(),
            ));
        }
        self.read_transaction(|transaction| {
            compaction_resources::validate(transaction, &self.conversation_id, cut, limits)?;
            let sizes: Option<(usize, usize, usize, u64)> = transaction.query_row(
                "SELECT c.control_bytes, octet_length(a.activation_json), c.candidate_bytes, a.activation
                 FROM checkpoint_documents c JOIN checkpoint_heads a
                   ON a.checkpoint_id=?1 AND a.conversation_id=c.scope
                 WHERE c.checkpoint_id=?1 AND a.activation<=?2 AND c.scope=rustx_conversation_row()
                 ORDER BY a.activation DESC LIMIT 1",
                params![id.as_str(),seq_to_i64(cut.projection_activation.0)?],
                |row| Ok((row.get(0)?,row.get(1)?,row.get(2)?,row.get(3)?)),
            ).optional().map_err(|e|storage(e.to_string()))?;
            let (header, activation, body, selected) = sizes.ok_or_else(|| {
                StoreError::InvalidReference(
                    "checkpoint is absent at Resource Read Cut".into(),
                )
            })?;
            let largest = header.max(activation).max(super::pages::largest_page_bytes(body));
            if largest > limits.record_bytes.min(limits.page_bytes)
                || body.saturating_add(header).saturating_add(activation) > limits.total_bytes {
                return Err(crate::context_resources::bound(
                    "checkpoint exceeds resource materialization bound",
                ));
            }
            projection::activated(transaction, selected)
        })
    }
    pub fn compaction_request(
        &self,
        cut: &rustx_model::context::resources::ResourceReadCut,
        request: &rustx_identity::RequestId,
        limits: crate::context_resources::ResourceLimits,
    ) -> Result<crate::model::snapshot::RequestSnapshot, StoreError> {
        limits.validate()?;
        self.read_transaction(|transaction| {
            if cut.conversation_id != self.conversation_id {
                return Err(StoreError::InvalidReference(
                    "foreign frozen request Resource Read Cut".into(),
                ));
            }
            if crate::sqlite::request::document::wire_sequence(transaction, request)?
                .is_none_or(|sequence| sequence > cut.journal.0)
            {
                return Err(StoreError::InvalidReference(
                    "request is absent at the Resource Read Cut".into(),
                ));
            }
            load_request_snapshot_bounded(
                transaction,
                &self.conversation_id,
                request,
                limits.record_bytes.min(limits.page_bytes),
            )
        })
    }
    pub fn projection_head(
        &self,
    ) -> Result<Option<crate::projection::ProjectionCheckpoint>, StoreError> {
        self.read_transaction(|transaction| projection::head(transaction))
    }
    pub fn projection_checkpoint(
        &self,
        id: &rustx_identity::CheckpointId,
    ) -> Result<crate::projection::ProjectionCheckpoint, StoreError> {
        self.read_transaction(|transaction| projection::checkpoint(transaction, id))
    }
    /// Verify the exact completed activation and project only its Trace detail prefix.
    pub fn projection_trace(
        &self,
        completed: &rustx_events::types::RuntimeEventEnvelope,
    ) -> Result<(Vec<crate::observation::trace::TraceRequestMessage>, bool), StoreError> {
        self.read_transaction(|transaction| projection::trace(transaction, completed))
    }
    pub fn projection_timeline(
        &self,
        after: rustx_model::context::checkpoint::ProjectionActivationId,
        limit: usize,
    ) -> Result<Vec<crate::projection::ProjectionRecord>, StoreError> {
        self.read_transaction(|transaction| projection::timeline(transaction, after, limit))
    }
    /// Decide published-cut eligibility before immutable checkpoint hydration.
    pub fn projection_timeline_at_journal_cut(
        &self,
        through: u64,
        after: rustx_model::context::checkpoint::ProjectionActivationId,
        limit: usize,
    ) -> Result<crate::projection::ProjectionTimelinePage, StoreError> {
        self.read_transaction(|transaction| {
            projection::timeline_at_journal_cut(transaction, through, after, limit)
        })
    }
    pub fn projection_owner(
        &self,
        attempt: Option<&rustx_identity::AttemptId>,
    ) -> Result<crate::projection::ProjectionOwner, StoreError> {
        projection::owner(&*self.lock()?, attempt)
    }
    pub fn projection_receipt(
        &self,
        operation: &rustx_identity::CompactionOperationId,
        fingerprint: &str,
    ) -> Result<Option<crate::projection::ProjectionCommitReceipt>, StoreError> {
        self.read_transaction(|transaction| {
            projection::receipt(transaction, operation, fingerprint)
        })
    }
    /// Indexed, bounded restart evidence for one known Compaction operation.
    /// A completion without an intact matching receipt is a durable error.
    pub fn compaction_restart_evidence(
        &self,
        operation: &rustx_identity::CompactionOperationId,
    ) -> Result<crate::projection::CompactionRestartEvidence, StoreError> {
        self.read_transaction(|transaction| {
            projection::restart_evidence(transaction, &self.conversation_id, operation)
        })
    }
}
impl Session {
    pub fn commit_projection(
        &self,
        input: crate::projection::ProjectionCommitInput,
    ) -> Result<crate::projection::ProjectionCommitReceipt, StoreError> {
        let store = self.clone();
        let result = self.write_batch(move |transaction| {
            let result = projection::commit(
                &store.conn,
                transaction,
                &store.conversation_id,
                input,
                |stage| {
                    #[cfg(any(test, feature = "test-hooks"))]
                    if store.consume_compaction_fault(stage)
                        || Session::consume(&store.fail_event_remaining)
                    {
                        return Err(storage("fault injected: checkpoint transaction"));
                    }
                    #[cfg(not(any(test, feature = "test-hooks")))]
                    let _ = stage;
                    Ok(())
                },
            )?;
            process_death::reach("before:commit_projection");
            Ok(result)
        })?;
        process_death::reach("after:commit_projection");
        #[cfg(any(test, feature = "test-hooks"))]
        {
            let probe = self
                .projection_commit_return_probe
                .lock()
                .expect("projection return probe")
                .take();
            if let Some(probe) = probe {
                probe();
            }
        }
        #[cfg(any(test, feature = "test-hooks"))]
        for (stage, count) in [
            (CompactionFaultOperation::AfterCommitOneHotReadFailure, 1),
            (CompactionFaultOperation::AfterCommitTwoHotReadFailures, 2),
        ] {
            if self.consume_compaction_fault(stage) {
                self.fail_projection_history_remaining
                    .store(count, Ordering::SeqCst);
            }
        }
        #[cfg(any(test, feature = "test-hooks"))]
        if self.consume_compaction_fault(CompactionFaultOperation::AfterCommit) {
            return Err(storage("fault injected: lost checkpoint commit receipt"));
        }
        Ok(result)
    }
}

impl crate::SessionReader {
    /// Select projection eligibility at the message boundary inside the same read transaction.
    pub fn read_message_lineage_cut(
        &self,
        revision: SurfaceRevision,
        message: &MessageId,
        include: bool,
    ) -> Result<crate::reading::LineageReadCut, StoreError> {
        self.read_transaction(|transaction| {
            lineage::read_at(
                transaction,
                &self.conversation_id,
                revision,
                None,
                Some((message, include)),
            )
        })
    }
}
