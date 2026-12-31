#[cfg(any(test, feature = "test-hooks"))]
use super::super::CompactionFaultOperation;
use crate::process_death;
use crate::sqlite::request::snapshot::load_request_snapshot_bounded;
use crate::sqlite::{
    SqliteConversationStore, compaction_resources, lineage, projection, provenance, reading,
    seq_to_i64, storage,
};
use crate::{ConversationStoreError, ProjectionStore};
use rusqlite::OptionalExtension;
use rusqlite::params;
use rustx_conversation::SurfaceRevision;
use rustx_types::events::types::RuntimeEventEnvelope;
use rustx_types::message::types::MessageBlock;
use rustx_types::runtime::identity::MessageId;
#[cfg(any(test, feature = "test-hooks"))]
use std::sync::atomic::Ordering;

impl ProjectionStore for SqliteConversationStore {
    fn compaction_resource_cut(
        &self,
    ) -> Result<rustx_types::context::resources::ResourceReadCut, ConversationStoreError> {
        self.read_transaction(|transaction| {
            compaction_resources::cut(
                transaction,
                &self.conversation_id,
                Some(&self.conn.history_cache),
            )
        })
    }
    fn compaction_message_page(
        &self,
        cut: &rustx_types::context::resources::ResourceReadCut,
        after: rustx_types::context::resources::LedgerFrontier,
        ids: Option<&[MessageId]>,
        limits: crate::context_resources::ResourceLimits,
    ) -> Result<crate::context_resources::ResourcePage<MessageBlock>, ConversationStoreError> {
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
    fn compaction_dependency(
        &self,
        cut: &rustx_types::context::resources::ResourceReadCut,
        source: &rustx_types::model::projected::CanonicalMessageRef,
        body_required: bool,
        limits: crate::context_resources::ResourceLimits,
    ) -> Result<rustx_types::context::checkpoint::CanonicalDependency, ConversationStoreError> {
        self.read_transaction(|transaction| {
            compaction_resources::validate(transaction, &self.conversation_id, cut, limits, None)?
                .dependency(source, body_required)
        })
    }
    fn compaction_trajectory_page(
        &self,
        cut: &rustx_types::context::resources::ResourceReadCut,
        after: rustx_types::context::resources::LedgerFrontier,
        limits: crate::context_resources::ResourceLimits,
    ) -> Result<
        crate::context_resources::ResourcePage<crate::context_resources::TrajectoryMessage>,
        ConversationStoreError,
    > {
        self.read_transaction(|transaction| {
            compaction_resources::trajectory(transaction, &self.conversation_id, cut, after, limits)
        })
    }
    fn compaction_event_page(
        &self,
        cut: &rustx_types::context::resources::ResourceReadCut,
        after: rustx_types::context::resources::JournalFrontier,
        limits: crate::context_resources::ResourceLimits,
    ) -> Result<crate::context_resources::ResourcePage<RuntimeEventEnvelope>, ConversationStoreError>
    {
        self.read_transaction(|transaction| {
            compaction_resources::events(transaction, &self.conversation_id, cut, after, limits)
        })
    }
    fn inherited_responses_for(
        &self,
        messages: &[MessageId],
    ) -> Result<Vec<crate::response::CompletedResponseProvenance>, ConversationStoreError> {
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
    fn load_inherited_turns(
        &self,
    ) -> Result<Vec<crate::reading::TurnReadingProvenance>, ConversationStoreError> {
        let connection = self.lock()?;
        let mut turns = reading::inherited_turns(&connection)?;
        if let Some(parent) = super::super::forks::history(&connection)? {
            turns.extend(parent.turns.iter().cloned());
        }
        Ok(turns)
    }
    fn inherited_turns_for(
        &self,
        messages: &[MessageId],
    ) -> Result<Vec<crate::reading::TurnReadingProvenance>, ConversationStoreError> {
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
    fn read_projection_lineage_cut(
        &self,
        ledger: rustx_types::context::resources::LedgerFrontier,
        activation: rustx_types::context::checkpoint::ProjectionActivationId,
    ) -> Result<crate::reading::LineageReadCut, ConversationStoreError> {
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
    fn read_lineage_cut(
        &self,
        revision: SurfaceRevision,
    ) -> Result<crate::reading::LineageReadCut, ConversationStoreError> {
        self.read_transaction(|transaction| {
            lineage::read(transaction, &self.conversation_id, revision)
        })
    }
    fn projected_history(
        &self,
    ) -> Result<crate::projection::HistoricalModelInput, ConversationStoreError> {
        #[cfg(any(test, feature = "test-hooks"))]
        let _stage = crate::sqlite::query_work::time_stage("projected_history");
        self.read_transaction(|transaction| {
            #[cfg(any(test, feature = "test-hooks"))]
            if Self::consume(&self.fail_projection_history_remaining)
                || self
                    .fail_projected_history_when
                    .lock()
                    .expect("projection read fault")
                    .as_ref()
                    .is_some_and(|probe| probe())
            {
                return Err(storage("fault injected: post-commit hot projection read"));
            }
            projection::selected_history(
                transaction,
                &self.conversation_id,
                &self.conn.history_cache,
            )
        })
    }
    fn auxiliary_history(
        &self,
    ) -> Result<
        (
            crate::projection::HistoricalModelInput,
            rustx_types::context::resources::ResourceReadCut,
        ),
        ConversationStoreError,
    > {
        self.read_transaction(|transaction| {
            projection::auxiliary_history(
                transaction,
                &self.conversation_id,
                &self.conn.history_cache,
            )
        })
    }

    fn projection_activation(
        &self,
        through: Option<u64>,
    ) -> Result<rustx_types::context::checkpoint::ProjectionActivationId, ConversationStoreError>
    {
        self.read_transaction(|transaction| {
            let originals = projection::history_originals(
                transaction,
                through,
                Some(&self.conn.history_cache),
            )?;
            Ok(originals.map_or_else(Default::default, |head| {
                rustx_types::context::checkpoint::ProjectionActivationId(head.generation)
            }))
        })
    }
    fn projection_at_journal_cut(
        &self,
        through: u64,
    ) -> Result<Option<crate::projection::ProjectionCheckpoint>, ConversationStoreError> {
        self.read_transaction(|transaction| projection::at_journal_cut(transaction, through))
    }
    fn compaction_checkpoint_at(
        &self,
        cut: &rustx_types::context::resources::ResourceReadCut,
        id: &rustx_types::runtime::identity::CheckpointId,
        limits: crate::context_resources::ResourceLimits,
    ) -> Result<crate::projection::ProjectionCheckpoint, ConversationStoreError> {
        limits.validate()?;
        if cut.conversation_id != self.conversation_id {
            return Err(ConversationStoreError::InvalidReference(
                "foreign checkpoint resource cut".into(),
            ));
        }
        self.read_transaction(|transaction| {
            compaction_resources::validate(transaction, &self.conversation_id, cut, limits, Some(&self.conn.history_cache))?;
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
                ConversationStoreError::InvalidReference(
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
    fn compaction_request(
        &self,
        cut: &rustx_types::context::resources::ResourceReadCut,
        request: &rustx_types::runtime::identity::RequestId,
        limits: crate::context_resources::ResourceLimits,
    ) -> Result<crate::model::snapshot::RequestSnapshot, ConversationStoreError> {
        limits.validate()?;
        self.read_transaction(|transaction| {
            if cut.conversation_id != self.conversation_id {
                return Err(ConversationStoreError::InvalidReference(
                    "foreign frozen request Resource Read Cut".into(),
                ));
            }
            if crate::sqlite::request::document::wire_sequence(transaction, request)?
                .is_none_or(|sequence| sequence > cut.journal.0)
            {
                return Err(ConversationStoreError::InvalidReference(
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
    fn projection_head(
        &self,
    ) -> Result<Option<crate::projection::ProjectionCheckpoint>, ConversationStoreError> {
        self.read_transaction(|transaction| projection::head(transaction))
    }
    fn projection_checkpoint(
        &self,
        id: &rustx_types::runtime::identity::CheckpointId,
    ) -> Result<crate::projection::ProjectionCheckpoint, ConversationStoreError> {
        self.read_transaction(|transaction| projection::checkpoint(transaction, id))
    }
    fn projection_trace(
        &self,
        completed: &rustx_types::events::types::RuntimeEventEnvelope,
    ) -> Result<(Vec<crate::observation::trace::TraceRequestMessage>, bool), ConversationStoreError>
    {
        self.read_transaction(|transaction| projection::trace(transaction, completed))
    }
    fn projection_timeline(
        &self,
        after: rustx_types::context::checkpoint::ProjectionActivationId,
        limit: usize,
    ) -> Result<Vec<crate::projection::ProjectionRecord>, ConversationStoreError> {
        self.read_transaction(|transaction| projection::timeline(transaction, after, limit))
    }
    fn projection_timeline_at_journal_cut(
        &self,
        through: u64,
        after: rustx_types::context::checkpoint::ProjectionActivationId,
        limit: usize,
    ) -> Result<crate::projection::ProjectionTimelinePage, ConversationStoreError> {
        self.read_transaction(|transaction| {
            projection::timeline_at_journal_cut(transaction, through, after, limit)
        })
    }
    fn projection_owner(
        &self,
        attempt: Option<&rustx_types::runtime::identity::AttemptId>,
    ) -> Result<crate::projection::ProjectionOwner, ConversationStoreError> {
        projection::owner(&*self.lock()?, attempt)
    }
    fn projection_receipt(
        &self,
        operation: &rustx_types::runtime::identity::CompactionOperationId,
        fingerprint: &str,
    ) -> Result<Option<crate::projection::ProjectionCommitReceipt>, ConversationStoreError> {
        self.read_transaction(|transaction| {
            projection::receipt(transaction, operation, fingerprint)
        })
    }
    fn compaction_restart_evidence(
        &self,
        operation: &rustx_types::runtime::identity::CompactionOperationId,
    ) -> Result<crate::projection::CompactionRestartEvidence, ConversationStoreError> {
        self.read_transaction(|transaction| {
            projection::restart_evidence(transaction, &self.conversation_id, operation)
        })
    }
    fn commit_projection(
        &self,
        input: crate::projection::ProjectionCommitInput,
    ) -> Result<crate::projection::ProjectionCommitReceipt, ConversationStoreError> {
        let store = self.clone();
        let result = self.write_batch(move |transaction| {
            let result = projection::commit(
                &store.conn.event_guard,
                transaction,
                &store.conversation_id,
                input,
                |stage| {
                    #[cfg(any(test, feature = "test-hooks"))]
                    if store.consume_compaction_fault(stage)
                        || Self::consume(&store.fail_event_remaining)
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

impl SqliteConversationStore {
    /// Select projection eligibility at the message boundary inside the same read transaction.
    pub fn read_message_lineage_cut(
        &self,
        revision: SurfaceRevision,
        message: &MessageId,
        include: bool,
    ) -> Result<crate::reading::LineageReadCut, ConversationStoreError> {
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
