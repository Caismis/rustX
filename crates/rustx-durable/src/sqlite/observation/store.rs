use crate::sqlite::canonical::ordinary_user_by_id;
use crate::sqlite::canonical::transcript::TRANSCRIPT_ATTEMPTS_SQL;
use crate::sqlite::observation_request::RequestPart;
use crate::sqlite::statements::FixedStatements;
use crate::sqlite::{
    SqliteConversationStore, content, observation, observation_delivery, observation_event,
    observation_execution, observation_identity, observation_members, observation_occupancy,
    observation_projection, observation_request, observation_state, observation_statistics,
    observation_trace, observation_turn, provenance, reading, seq_to_i64, storage,
};
use crate::sqlite::{observation_checkpoint, observation_response};
use crate::store::observation::RequestFieldSource;
use crate::{ConversationStoreError, ObservationStore, TranscriptCursor};
use rusqlite::OptionalExtension;
use rusqlite::{Connection, params};
use rustx_types::runtime::identity::{AttemptId, MessageId, RequestId};

impl SqliteConversationStore {
    #[allow(clippy::missing_errors_doc)]
    pub fn observation_entry_cut(
        &self,
        requested: &crate::reading::EntryReadCut,
        upper: Option<&crate::observation::ObservationReadCut>,
    ) -> Result<crate::observation::ObservationReadCut, ConversationStoreError> {
        self.read_transaction(|connection| self.resolve_entry(connection, requested, upper))
    }

    #[allow(clippy::missing_errors_doc)]
    pub fn content_read_entry(
        &self,
        requested: &crate::reading::EntryReadCut,
        upper: Option<&crate::observation::ObservationReadCut>,
        reference: &rustx_types::observation::content::ContentRef,
        offset: u64,
        max_bytes: u32,
    ) -> Result<rustx_types::observation::content::ContentChunk, ConversationStoreError> {
        self.read_transaction(|connection| {
            let source = self.resolve_entry(connection, requested, upper)?;
            content::read(
                connection,
                &self.conversation_id,
                reference,
                offset,
                max_bytes,
                Some(&source),
            )
        })
    }

    fn resolve_entry(
        &self,
        connection: &Connection,
        requested: &crate::reading::EntryReadCut,
        upper: Option<&crate::observation::ObservationReadCut>,
    ) -> Result<crate::observation::ObservationReadCut, ConversationStoreError> {
        let actual = observation::cut(connection, &self.conversation_id)?;
        let read = reading::at_entry(connection, &actual.read, requested)?;
        if upper.is_some_and(|bound| {
            !read.committed_within(&bound.read)
                || actual.inherited_through != bound.inherited_through
        }) {
            return Err(ConversationStoreError::ObservationCutExpired);
        }
        Ok(crate::observation::ObservationReadCut {
            ledger_through: read.ledger_through,
            transcript_total: read.transcript_total,
            surface_revision: read.surface_revision,
            inherited_through: actual.inherited_through,
            read,
        })
    }

    fn request_inspection<T>(
        &self,
        connection: &Connection,
        source: RequestFieldSource,
        through: u64,
        path: &[String],
        part: RequestPart,
        inspect: impl FnOnce(&observation_request::RequestRead) -> Result<T, ConversationStoreError>,
    ) -> Result<T, ConversationStoreError> {
        let mut cache = self
            .conn
            .request_read
            .lock()
            .map_err(|_| storage("request inspection cache poisoned"))?;
        let (RequestFieldSource::Frozen(sequence) | RequestFieldSource::Trace(sequence)) = source;
        let request = cache.get(connection, sequence, through, part)?;
        if matches!(source, RequestFieldSource::Trace(_))
            && let Some(resolved) = request.resolved_field(
                connection,
                through,
                path,
                self.lineage_request.as_deref(),
            )?
        {
            return inspect(&resolved);
        }
        inspect(request)
    }
}

impl ObservationStore for SqliteConversationStore {
    fn observation_compaction_call_ids(
        &self,
        cut: &crate::observation::ObservationReadCut,
        operation: &rustx_types::runtime::identity::CompactionOperationId,
        after: Option<u64>,
        limit: usize,
    ) -> Result<crate::observation::TraceCompactionCallIds, ConversationStoreError> {
        self.read_at_cut(cut, |connection| {
            observation_trace::compaction_call_ids(connection, cut, operation, after, limit)
        })
    }
    fn observation_workflow_nodes(
        &self,
        cut: &crate::observation::ObservationReadCut,
        start: u64,
        offset: u64,
        limit: usize,
    ) -> Result<crate::observation::WorkflowTraceNodes, ConversationStoreError> {
        self.read_at_cut(cut, |connection| {
            super::super::workflow_trace::page(connection, cut, start, offset, limit)
        })
    }
    fn observation_workflow_node(
        &self,
        cut: &crate::observation::ObservationReadCut,
        instance: &rustx_types::runtime::workflow::WorkflowNodeInstance,
    ) -> Result<Option<crate::observation::WorkflowTraceNode>, ConversationStoreError> {
        self.read_at_cut(cut, |connection| {
            super::super::workflow_trace::visit(connection, &self.conversation_id, cut, instance)
        })
    }
    fn observation_workflow_run_snapshot_header(
        &self,
        cut: &crate::observation::ObservationReadCut,
        run_id: &rustx_types::runtime::workflow::WorkflowRunId,
    ) -> Result<Option<crate::workflow::snapshot::WorkflowRunSnapshotHeader>, ConversationStoreError>
    {
        self.read_at_cut(cut, |connection| {
            super::super::workflow_documents::read_header(
                connection,
                &self.conversation_id,
                cut.read.journal,
                run_id,
            )
        })
    }
    fn observation_workflow_run_snapshot_document(
        &self,
        cut: &crate::observation::ObservationReadCut,
        run_id: &rustx_types::runtime::workflow::WorkflowRunId,
    ) -> Result<
        Option<(
            crate::workflow::snapshot::WorkflowRunSnapshotHeader,
            rustx_workflow::workflow_file::WorkflowFileDocument,
        )>,
        ConversationStoreError,
    > {
        self.read_at_cut(cut, |connection| {
            super::super::workflow_documents::read_document(
                connection,
                &self.conversation_id,
                cut.read.journal,
                run_id,
            )
        })
    }
    fn observation_trace_facts(
        &self,
        cut: &crate::observation::ObservationReadCut,
        query: &crate::observation::TraceFactQuery,
    ) -> Result<Vec<crate::observation::TraceFactHeader>, ConversationStoreError> {
        self.read_at_cut(cut, |transaction| {
            observation_trace::facts(transaction, cut, query)
        })
    }
    fn observation_request_accepted_at(
        &self,
        cut: &crate::observation::ObservationReadCut,
        source_sequence: u64,
    ) -> Result<
        Option<rustx_types::observation::content::CanonicalContentLocator>,
        ConversationStoreError,
    > {
        self.read_at_cut(cut, |transaction| {
            observation_request::validate_start(transaction, source_sequence, cut.read.journal)?;
            let position: Option<u64> = transaction
                .query_row(
                    "SELECT m.message_ordinal FROM request_documents r
                       JOIN conversation_entries m ON m.conversation_id=r.scope AND m.producing_request_id=r.key
                       JOIN conversation_entries e ON e.event_kind='assistant_message_committed' AND e.event_message_id=m.message_id
                     WHERE r.kind='request' AND r.wire_sequence=?1 AND e.wire_sequence>?1 AND e.wire_sequence<=?2",
                    params![source_sequence, cut.read.journal],
                    |row| row.get(0),
                )
                .optional()
                .map_err(|error| crate::sqlite::sqlite_error(&error, error.to_string()))?
                .flatten();
            Ok(position
                .filter(|position| *position <= cut.ledger_through)
                .map(|position| {
                    rustx_types::observation::content::CanonicalContentLocator::ByLedgerPosition {
                        position,
                    }
                }))
        })
    }
    fn observation_request_summary_at(
        &self,
        source_sequence: u64,
        through: u64,
    ) -> Result<Option<crate::observation::RequestReadSummary>, ConversationStoreError> {
        let connection = self.lock()?;
        observation_trace::summary(&connection, source_sequence, through)
    }
    fn observation_request_predecessor_at(
        &self,
        source_sequence: u64,
        through: u64,
    ) -> Result<Option<crate::observation::TraceRequestPredecessorHeader>, ConversationStoreError>
    {
        let connection = self.lock()?;
        observation_trace::predecessor(&connection, source_sequence, through)
    }
    fn observation_request_retry_failure_at(
        &self,
        source_sequence: u64,
        through: u64,
    ) -> Result<Option<rustx_types::model::error::ModelErrorKind>, ConversationStoreError> {
        let connection = self.lock()?;
        observation_trace::retry_failure(&connection, source_sequence, through)
    }
    fn observation_trace_canonical_summary(
        &self,
        cut: &crate::observation::ObservationReadCut,
        position: u64,
    ) -> Result<crate::observation::TraceCanonicalSummary, ConversationStoreError> {
        self.read_at_cut(cut, |transaction| {
            observation_trace::canonical(transaction, cut, position)
        })
    }
    fn observation_trace_tool_result(
        &self,
        cut: &crate::observation::ObservationReadCut,
        occurrence: &rustx_types::events::types::ToolObservationOccurrence,
    ) -> Result<Option<crate::observation::TraceCanonicalSummary>, ConversationStoreError> {
        self.read_at_cut(cut, |transaction| {
            observation_trace::tool_result(transaction, cut, occurrence)
        })
    }
    fn observation_trace_tool_proposal(
        &self,
        cut: &crate::observation::ObservationReadCut,
        occurrence: &rustx_types::events::types::ToolObservationOccurrence,
    ) -> Result<crate::observation::TraceToolProposalSummary, ConversationStoreError> {
        self.read_at_cut(cut, |transaction| {
            observation_trace::proposal(transaction, cut, occurrence)
        })
    }
    fn observation_trace_tool_definition(
        &self,
        cut: &crate::observation::ObservationReadCut,
        occurrence: &rustx_types::events::types::ToolObservationOccurrence,
    ) -> Result<Option<crate::observation::trace::TraceFieldSource>, ConversationStoreError> {
        self.read_at_cut(cut, |transaction| {
            observation_trace::tool_definition(transaction, cut, occurrence)
        })
    }
    fn observation_trace_adoption(
        &self,
        cut: &crate::observation::ObservationReadCut,
        source_sequence: u64,
        offset: u64,
        limit: usize,
    ) -> Result<crate::observation::TraceAdoptionPage, ConversationStoreError> {
        self.read_at_cut(cut, |transaction| {
            observation_trace::adoption_page(transaction, cut, source_sequence, offset, limit)
        })
    }
    fn observation_request_context_at(
        &self,
        cut: &crate::observation::ObservationReadCut,
        source_sequence: u64,
        offset: u64,
        limit: usize,
    ) -> Result<crate::observation::TraceRequestContextPage, ConversationStoreError> {
        self.read_at_cut(cut, |transaction| {
            observation_trace::context(transaction, cut, source_sequence, offset, limit)
        })
    }
    fn request_preview_at(
        &self,
        source_sequence: u64,
        through: u64,
    ) -> Result<crate::observation::RequestPreview, ConversationStoreError> {
        self.read_transaction(|connection| {
            self.request_inspection(
                connection,
                RequestFieldSource::Frozen(source_sequence),
                through,
                &[],
                RequestPart::Messages(0..crate::observation::HEADER_PAGE_MAX),
                observation_request::RequestRead::preview,
            )
        })
    }
    fn request_field_header_at(
        &self,
        source: RequestFieldSource,
        through: u64,
        path: &[String],
    ) -> Result<crate::observation::RequestObservationField, ConversationStoreError> {
        self.read_transaction(|connection| {
            self.request_inspection(
                connection,
                source,
                through,
                path,
                RequestPart::field(path),
                |read| read.field(path),
            )
        })
    }
    fn request_field_page_at(
        &self,
        source: RequestFieldSource,
        through: u64,
        path: &[String],
        offset: u64,
        limit: usize,
    ) -> Result<crate::observation::RequestObservationPage, ConversationStoreError> {
        self.read_transaction(|connection| {
            self.request_inspection(
                connection,
                source,
                through,
                path,
                RequestPart::page(path, offset, limit)?,
                |read| read.page(path, offset, limit),
            )
        })
    }
    fn request_value_read_at(
        &self,
        source: RequestFieldSource,
        through: u64,
        path: &[String],
        offset: u64,
        max_bytes: u32,
    ) -> Result<crate::observation::ObservationValueChunk, ConversationStoreError> {
        self.read_transaction(|connection| {
            self.request_inspection(
                connection,
                source,
                through,
                path,
                RequestPart::field(path),
                |read| read.read(path, offset, max_bytes),
            )
        })
    }
    fn request_outcome_header_at(
        &self,
        source_sequence: u64,
        through: u64,
    ) -> Result<Option<crate::observation::RequestObservationOutcome>, ConversationStoreError> {
        let connection = self.lock()?;
        observation_request::outcome_at(&connection, source_sequence, through)
    }
    fn request_outcome_read_at(
        &self,
        source_sequence: u64,
        through: u64,
        path: &[String],
        offset: u64,
        max_bytes: u32,
    ) -> Result<crate::observation::ObservationValueChunk, ConversationStoreError> {
        let connection = self.lock()?;
        observation_request::outcome_read_at(
            &connection,
            source_sequence,
            through,
            path,
            offset,
            max_bytes,
        )
    }
    fn request_previous_identity(
        &self,
        request: &RequestId,
        through: u64,
    ) -> Result<Option<RequestId>, ConversationStoreError> {
        let connection = self.lock()?;
        let predecessor: Option<String> = connection.query_row_cached(
            "SELECT predecessor FROM request_documents WHERE kind='request' AND key=?1 AND wire_sequence<=?2
             AND scope=rustx_conversation_row()",
            params![request.as_str(), through], |row| row.get(0),
        ).optional().map_err(|error| storage(error.to_string()))?
            .ok_or_else(|| ConversationStoreError::InvalidReference("request outside native read cut".into()))?;
        Ok(predecessor.map(RequestId::new))
    }
    fn request_outcome_header(
        &self,
        request: &RequestId,
        through: u64,
    ) -> Result<Option<crate::observation::RequestObservationOutcome>, ConversationStoreError> {
        let connection = self.lock()?;
        observation_request::outcome(&connection, request, through)
    }
    fn request_outcome_read(
        &self,
        request: &RequestId,
        through: u64,
        path: &[String],
        offset: u64,
        max_bytes: u32,
    ) -> Result<crate::observation::ObservationValueChunk, ConversationStoreError> {
        let connection = self.lock()?;
        observation_request::outcome_read(&connection, request, through, path, offset, max_bytes)
    }
    fn request_field_header(
        &self,
        request: &RequestId,
        through: u64,
        path: &[String],
    ) -> Result<crate::observation::RequestObservationField, ConversationStoreError> {
        self.read_transaction(|connection| {
            let sequence = observation_request::started(connection, request, through)?;
            self.request_inspection(
                connection,
                RequestFieldSource::Frozen(sequence),
                through,
                path,
                RequestPart::field(path),
                |read| read.field(path),
            )
        })
    }
    fn request_identity_at(
        &self,
        sequence: u64,
        through: u64,
    ) -> Result<Option<RequestId>, ConversationStoreError> {
        let connection = self.lock()?;
        let request: Option<String> = connection.query_row_cached(
            "SELECT key FROM request_documents WHERE kind='request' AND wire_sequence=?1 AND ?1<=?2",
            params![sequence,through], |row| row.get(0),
        ).optional().map_err(|error| storage(error.to_string()))?;
        Ok(request.map(RequestId::new))
    }
    fn request_summary_header(
        &self,
        request: &RequestId,
        through: u64,
    ) -> Result<crate::observation::RequestObservationHeader, ConversationStoreError> {
        self.read_transaction(|connection| {
            let sequence = observation_request::started(connection, request, through)?;
            self.request_inspection(
                connection,
                RequestFieldSource::Frozen(sequence),
                through,
                &[],
                RequestPart::Complete,
                observation_request::RequestRead::header,
            )
        })
    }
    fn request_field_page(
        &self,
        request: &RequestId,
        through: u64,
        path: &[String],
        offset: u64,
        limit: usize,
    ) -> Result<crate::observation::RequestObservationPage, ConversationStoreError> {
        self.read_transaction(|connection| {
            let sequence = observation_request::started(connection, request, through)?;
            self.request_inspection(
                connection,
                RequestFieldSource::Frozen(sequence),
                through,
                path,
                RequestPart::page(path, offset, limit)?,
                |read| read.page(path, offset, limit),
            )
        })
    }
    fn request_value_read(
        &self,
        request: &RequestId,
        through: u64,
        path: &[String],
        offset: u64,
        max_bytes: u32,
    ) -> Result<crate::observation::ObservationValueChunk, ConversationStoreError> {
        self.read_transaction(|connection| {
            let sequence = observation_request::started(connection, request, through)?;
            self.request_inspection(
                connection,
                RequestFieldSource::Frozen(sequence),
                through,
                path,
                RequestPart::field(path),
                |read| read.read(path, offset, max_bytes),
            )
        })
    }
    fn observation_inherited_attempt_read(
        &self,
        cut: &crate::observation::ObservationReadCut,
        kind: crate::observation::turn::InheritedAttemptIdentityKind,
        ordinal: u64,
        offset: u64,
        max_bytes: u32,
    ) -> Result<crate::observation::ObservationValueChunk, ConversationStoreError> {
        let connection = self.lock()?;
        observation::validate(&connection, &self.conversation_id, cut)?;
        observation_identity::read(&connection, cut, kind, ordinal, offset, max_bytes)
    }
    #[cfg(any(test, feature = "test-hooks"))]
    fn observation_inherited_native_oracle(
        &self,
        messages: &[MessageId],
    ) -> Result<crate::observation::InheritedObservation, ConversationStoreError> {
        let connection = self.lock()?;
        let mut selected = provenance::observation_native_oracle(&connection, messages)?;
        if let Some(parent) = super::super::forks::history(&connection)? {
            selected
                .turns
                .extend(parent.turns.iter().cloned().filter_map(|mut turn| {
                    turn.process_message_ids.retain(|id| messages.contains(id));
                    (!turn.process_message_ids.is_empty()).then_some(turn)
                }));
            for (ordinal, response) in parent.completed_responses.iter().enumerate() {
                if response
                    .process_message_ids
                    .iter()
                    .any(|id| messages.contains(id))
                {
                    selected.responses.push(provenance::response_header(
                        &connection,
                        super::super::seq_to_i64(ordinal as u64)?,
                        response,
                    )?);
                }
            }
        }
        Ok(selected)
    }
    fn observation_inherited_models(
        &self,
        response_ordinal: u64,
        offset: u64,
        limit: usize,
    ) -> Result<crate::observation::InheritedModelPage, ConversationStoreError> {
        let connection = self.lock()?;
        provenance::observation_models(&connection, response_ordinal, offset, limit)
    }
    fn observation_inherited_model_read(
        &self,
        response_ordinal: u64,
        model_ordinal: u64,
        offset: u64,
        max_bytes: u32,
    ) -> Result<crate::observation::ObservationValueChunk, ConversationStoreError> {
        let connection = self.lock()?;
        provenance::observation_model_read(
            &connection,
            response_ordinal,
            model_ordinal,
            offset,
            max_bytes,
        )
    }
    fn observation_failure_value_read(
        &self,
        attempt: &AttemptId,
        through: u64,
        offset: u64,
        max_bytes: u32,
    ) -> Result<crate::observation::ObservationValueChunk, ConversationStoreError> {
        let mut connection = self.lock()?;
        let transaction = connection
            .transaction()
            .map_err(|error| crate::sqlite::sqlite_error(&error, error.to_string()))?;
        let chunk = observation_execution::failure_value(
            &transaction,
            attempt,
            through,
            offset,
            max_bytes,
        )?;
        transaction
            .commit()
            .map_err(|error| crate::sqlite::sqlite_error(&error, error.to_string()))?;
        Ok(chunk)
    }
    fn reclaim_idle_cache(&self) -> Result<bool, ConversationStoreError> {
        self.conn.reclaim_idle_cache(std::time::Instant::now())
    }

    fn observation_response_page(
        &self,
        cut: &crate::observation::ObservationReadCut,
        selections: &[crate::observation::ResponsePageSelection],
        include_statistics: bool,
    ) -> Result<crate::observation::ResponsePage, ConversationStoreError> {
        let connection = self.lock()?;
        let transaction = connection
            .unchecked_transaction()
            .map_err(|error| crate::sqlite::sqlite_error(&error, error.to_string()))?;
        observation_response::read(
            &transaction,
            &self.conn.response,
            &self.conversation_id,
            cut,
            selections,
            include_statistics,
        )
    }

    fn response_identity_source(
        &self,
        cut: &crate::observation::ObservationReadCut,
        transcript_cursor: u64,
    ) -> Result<Option<crate::observation::ResponseIdentitySource>, ConversationStoreError> {
        let connection = self.lock()?;
        observation::validate(&connection, &self.conversation_id, cut)?;
        if transcript_cursor > cut.read.transcript {
            return Err(ConversationStoreError::InvalidReference(
                "response source beyond native transcript cut".into(),
            ));
        }
        if transcript_cursor <= cut.inherited_through.get()
            && super::super::forks::is_fork(&connection)?
        {
            return super::super::forks::response_at(&connection, transcript_cursor);
        }
        let position:Option<u64>=connection.query_row("SELECT message_ordinal FROM conversation_entries WHERE position=?1 AND transcript_kind='message' AND message_ordinal<=?2",params![transcript_cursor,cut.ledger_through],|row|row.get(0)).optional().map_err(|error|crate::sqlite::sqlite_error(&error,error.to_string()))?;
        let Some(mut position) = position else {
            let sequence:Option<u64>=connection.query_row("SELECT wire_sequence FROM conversation_entries WHERE position=?1 AND transcript_kind='attempt_terminal' AND wire_sequence<=?2 AND event_kind IN ('attempt_failed','attempt_cancelled','attempt_timed_out','attempt_limit_exceeded')",params![transcript_cursor,cut.read.journal],|row|row.get(0)).optional().map_err(|error|crate::sqlite::sqlite_error(&error,error.to_string()))?;
            return Ok(sequence
                .map(|sequence| crate::observation::ResponseIdentitySource::Attempt { sequence }));
        };
        let proposal =
            crate::sqlite::canonical::tools::result_assistant_position(&connection, position)?;
        if let Some(proposal) = proposal {
            position = proposal;
        }
        if let Some(sequence) =
            observation_members::latest_for_ledger(&connection, position, cut.read.journal)?
        {
            return Ok(Some(crate::observation::ResponseIdentitySource::Attempt {
                sequence,
            }));
        }
        let ordinal:Option<u64>=connection.query_row("SELECT provenance_ordinal FROM document_revisions WHERE kind='response_provenance' AND scope=rustx_conversation_row() AND closing_ledger_position=?1",[position],|row|row.get(0)).optional().map_err(|error|crate::sqlite::sqlite_error(&error,error.to_string()))?;
        Ok(
            ordinal
                .map(|ordinal| crate::observation::ResponseIdentitySource::Inherited { ordinal }),
        )
    }
    fn inherited_response_summary(
        &self,
        cut: &crate::observation::ObservationReadCut,
        ordinal: u64,
    ) -> Result<Option<crate::observation::InheritedResponseHeader>, ConversationStoreError> {
        let connection = self.lock()?;
        observation::validate(&connection, &self.conversation_id, cut)?;
        if super::super::forks::is_fork(&connection)? {
            return super::super::forks::response_header(&connection, ordinal, cut.ledger_through);
        }
        let bytes:Option<Vec<u8>>=connection.query_row("SELECT display_provenance FROM document_revisions WHERE kind='response_provenance' AND scope=rustx_conversation_row() AND provenance_ordinal=?1 AND closing_ledger_position<=?2",params![ordinal,cut.ledger_through],|row|row.get(0)).optional().map_err(|error|crate::sqlite::sqlite_error(&error,error.to_string()))?;
        bytes
            .map(|bytes| serde_json::from_slice(&bytes).map_err(|error| storage(error.to_string())))
            .transpose()
    }
    fn response_identity_fields(
        &self,
        cut: &crate::observation::ObservationReadCut,
        source: &crate::observation::ResponseIdentitySource,
    ) -> Result<Vec<crate::observation::ResponseIdentityField>, ConversationStoreError> {
        let connection = self.lock()?;
        observation::validate(&connection, &self.conversation_id, cut)?;
        Ok(response_identity_fields(&connection, cut, source))
    }
    fn response_identity_read(
        &self,
        cut: &crate::observation::ObservationReadCut,
        source: &crate::observation::ResponseIdentitySource,
        path: &[String],
        offset: u64,
        max_bytes: u32,
    ) -> Result<crate::observation::ObservationValueChunk, ConversationStoreError> {
        let connection = self.lock()?;
        observation::validate(&connection, &self.conversation_id, cut)?;
        let field = IDENTITY_PATHS
            .iter()
            .position(|key| *key == path)
            .ok_or_else(|| {
                ConversationStoreError::InvalidReference(
                    "unknown response identity source field".into(),
                )
            })?;
        let text = response_identity_text(&connection, cut, source, field)?
            .ok_or_else(|| storage("response identity unavailable"))?;
        content::value_chunk(text.as_bytes(), offset, max_bytes)
    }
    fn observation_execution_at(
        &self,
        cut: &crate::observation::ObservationReadCut,
        sequence: u64,
    ) -> Result<crate::observation::AttemptExecutionSummary, ConversationStoreError> {
        let connection = self.lock()?;
        observation::validate(&connection, &self.conversation_id, cut)?;
        if sequence > cut.read.journal {
            return Err(ConversationStoreError::InvalidReference(
                "execution outside source cut".into(),
            ));
        }
        observation_execution::summary_selected(&connection, sequence, cut.read.journal)
    }
    fn observation_members_at(
        &self,
        cut: &crate::observation::ObservationReadCut,
        sequence: u64,
    ) -> Result<crate::observation::AttemptMemberCounts, ConversationStoreError> {
        let connection = self.lock()?;
        observation::validate(&connection, &self.conversation_id, cut)?;
        if sequence > cut.read.journal {
            return Err(ConversationStoreError::InvalidReference(
                "member outside source cut".into(),
            ));
        }
        observation_members::at_sequence(&connection, sequence)
    }
    fn observation_attempt_summary(
        &self,
        attempt: &AttemptId,
        through: u64,
    ) -> Result<crate::observation::AttemptExecutionSummary, ConversationStoreError> {
        let connection = self.lock()?;
        observation_execution::summary(&connection, attempt, through)
    }
    fn todo_observation_head(
        &self,
        cut: &crate::observation::ObservationReadCut,
    ) -> Result<Option<crate::NativeTodoObservation>, ConversationStoreError> {
        let connection = self.lock()?;
        observation::validate(&connection, &self.conversation_id, cut)?;
        observation_state::todo_head(&connection, 1, cut.ledger_through)
    }
    fn observation_state_source(
        &self,
        domain: &str,
        cut: &crate::observation::ObservationReadCut,
    ) -> Result<Option<String>, ConversationStoreError> {
        let connection = self.lock()?;
        observation_state::source(&connection, domain, cut)
    }
    fn observation_state_header(
        &self,
        domain: &str,
        source_id: &str,
        cut: &crate::observation::ObservationReadCut,
        path: &[String],
    ) -> Result<crate::observation::RequestObservationField, ConversationStoreError> {
        let connection = self.lock()?;
        observation_state::header(&connection, domain, source_id, cut, path)
    }
    fn observation_state_page(
        &self,
        domain: &str,
        source_id: &str,
        cut: &crate::observation::ObservationReadCut,
        path: &[String],
        offset: u64,
        limit: usize,
    ) -> Result<crate::observation::RequestObservationPage, ConversationStoreError> {
        let connection = self.lock()?;
        observation_state::page(&connection, domain, source_id, cut, path, offset, limit)
    }
    fn observation_state_value_read(
        &self,
        domain: &str,
        source_id: &str,
        cut: &crate::observation::ObservationReadCut,
        path: &[String],
        offset: u64,
        max_bytes: u32,
    ) -> Result<crate::observation::ObservationValueChunk, ConversationStoreError> {
        let connection = self.lock()?;
        observation_state::read(&connection, domain, source_id, cut, path, offset, max_bytes)
    }
    fn observation_models_at(
        &self,
        cut: &crate::observation::ObservationReadCut,
        sequence: u64,
        offset: u64,
        limit: usize,
    ) -> Result<crate::observation::AttemptModelNamePage, ConversationStoreError> {
        let connection = self.lock()?;
        observation::validate(&connection, &self.conversation_id, cut)?;
        if sequence > cut.read.journal {
            return Err(ConversationStoreError::InvalidReference(
                "native owner outside cut".into(),
            ));
        }
        observation_execution::models_at(&connection, sequence, cut.read.journal, offset, limit)
    }
    fn observation_model_read_at(
        &self,
        cut: &crate::observation::ObservationReadCut,
        sequence: u64,
        ordinal: u64,
        offset: u64,
        max_bytes: u32,
    ) -> Result<crate::observation::ObservationValueChunk, ConversationStoreError> {
        let connection = self.lock()?;
        observation::validate(&connection, &self.conversation_id, cut)?;
        if sequence > cut.read.journal {
            return Err(ConversationStoreError::InvalidReference(
                "native owner outside cut".into(),
            ));
        }
        observation_execution::model_value_at(
            &connection,
            sequence,
            cut.read.journal,
            ordinal,
            offset,
            max_bytes,
        )
    }
    fn observation_failure_read_at(
        &self,
        cut: &crate::observation::ObservationReadCut,
        sequence: u64,
        offset: u64,
        max_bytes: u32,
    ) -> Result<crate::observation::ObservationValueChunk, ConversationStoreError> {
        let connection = self.lock()?;
        observation::validate(&connection, &self.conversation_id, cut)?;
        if sequence > cut.read.journal {
            return Err(ConversationStoreError::InvalidReference(
                "native owner outside cut".into(),
            ));
        }
        observation_execution::failure_at(&connection, sequence, offset, max_bytes)
    }
    fn observation_models_page(
        &self,
        attempt: &AttemptId,
        through: u64,
        offset: u64,
        limit: usize,
    ) -> Result<crate::observation::AttemptModelNamePage, ConversationStoreError> {
        let mut connection = self.lock()?;
        let transaction = connection
            .transaction()
            .map_err(|error| crate::sqlite::sqlite_error(&error, error.to_string()))?;
        let page = observation_execution::models(&transaction, attempt, through, offset, limit)?;
        transaction
            .commit()
            .map_err(|error| crate::sqlite::sqlite_error(&error, error.to_string()))?;
        Ok(page)
    }
    fn observation_model_value_read(
        &self,
        attempt: &AttemptId,
        through: u64,
        ordinal: u64,
        offset: u64,
        max_bytes: u32,
    ) -> Result<crate::observation::ObservationValueChunk, ConversationStoreError> {
        let mut connection = self.lock()?;
        let transaction = connection
            .transaction()
            .map_err(|error| crate::sqlite::sqlite_error(&error, error.to_string()))?;
        let chunk = observation_execution::model_value(
            &transaction,
            attempt,
            through,
            ordinal,
            offset,
            max_bytes,
        )?;
        transaction
            .commit()
            .map_err(|error| crate::sqlite::sqlite_error(&error, error.to_string()))?;
        Ok(chunk)
    }
    fn observation_request_retry_locator_at(
        &self,
        source_sequence: u64,
        through: u64,
    ) -> Result<
        Option<rustx_types::observation::content::CanonicalContentLocator>,
        ConversationStoreError,
    > {
        let connection = self.lock()?;
        observation_request::validate_start(&connection, source_sequence, through)?;
        let position: Option<u64> = connection
            .query_row(
                "SELECT (SELECT message_ordinal FROM conversation_entries WHERE message_id=d.retry_message_id) FROM request_documents d WHERE d.kind='request' AND d.wire_sequence=?1",
                [source_sequence],
                |row| row.get(0),
            )
            .map_err(|error| crate::sqlite::sqlite_error(&error, error.to_string()))?;
        Ok(position.map(|position| {
            rustx_types::observation::content::CanonicalContentLocator::ByLedgerPosition {
                position,
            }
        }))
    }
    fn observation_request_retry_at(
        &self,
        source_sequence: u64,
        through: u64,
    ) -> Result<Option<MessageId>, ConversationStoreError> {
        let connection = self.lock()?;
        observation_request::validate_start(&connection, source_sequence, through)?;
        let position: Option<u64> = connection
            .query_row(
                "SELECT (SELECT message_ordinal FROM conversation_entries WHERE message_id=d.retry_message_id) FROM request_documents d WHERE d.kind='request' AND d.wire_sequence=?1",
                [source_sequence],
                |row| row.get(0),
            )
            .map_err(|error| crate::sqlite::sqlite_error(&error, error.to_string()))?;
        let Some(position) = position else {
            return Ok(None);
        };
        let bytes:Vec<u8>=connection.query_row("SELECT header_json FROM conversation_entries WHERE message_ordinal=?1 AND header_json IS NOT NULL",[position],|row|row.get(0)).map_err(|error|crate::sqlite::sqlite_error(&error,"native retry message header unavailable"))?;
        let header: crate::observation::MessageHeader = serde_json::from_slice(&bytes)
            .map_err(|_| storage("native retry message header corrupt"))?;
        Ok(header.identity)
    }
    fn observation_request_retry_locator(
        &self,
        request_id: &RequestId,
    ) -> Result<
        Option<rustx_types::observation::content::CanonicalContentLocator>,
        ConversationStoreError,
    > {
        let connection = self.lock()?;
        let position: Option<u64> = connection
            .query_row(
                "SELECT (SELECT message_ordinal FROM conversation_entries WHERE message_id=d.retry_message_id) FROM addressed_revisions d WHERE d.kind='request' AND d.key=?1 AND d.scope=rustx_conversation_row()",
                [request_id.as_str()],
                |row| row.get(0),
            )
            .map_err(|error| crate::sqlite::sqlite_error(&error, error.to_string()))?;
        Ok(position.map(|position| {
            rustx_types::observation::content::CanonicalContentLocator::ByLedgerPosition {
                position,
            }
        }))
    }
    fn observation_request_retry(
        &self,
        request_id: &RequestId,
    ) -> Result<Option<MessageId>, ConversationStoreError> {
        let connection = self.lock()?;
        let id: Option<String> = connection
            .query_row(
                "SELECT CASE WHEN octet_length(retry_message_id)<=256 THEN retry_message_id END FROM addressed_revisions WHERE kind='request' AND key=?1 AND scope=rustx_conversation_row()",
                [request_id.as_str()],
                |row| row.get(0),
            )
            .map_err(|error| crate::sqlite::sqlite_error(&error,error.to_string()))?;
        Ok(id.map(MessageId::new))
    }
    fn observation_member_counts(
        &self,
        message_id: &MessageId,
        through: u64,
    ) -> Result<Option<crate::observation::AttemptMemberCounts>, ConversationStoreError> {
        let connection = self.lock()?;
        let local = observation_members::message_members(&connection, message_id, through)?;
        if local.is_some() {
            return Ok(local);
        }
        super::super::forks::message_members(&connection, message_id)
    }
    fn observation_attempt_members(
        &self,
        attempt: &AttemptId,
        through: u64,
    ) -> Result<crate::observation::AttemptMemberCounts, ConversationStoreError> {
        let connection = self.lock()?;
        observation_members::members(&connection, attempt, through)
    }
    fn observation_transcript_process(
        &self,
        cut: &crate::observation::ObservationReadCut,
        transcript: u64,
    ) -> Result<Option<crate::observation::turn::TurnProcessView>, ConversationStoreError> {
        let connection = self.lock()?;
        observation::validate(&connection, &self.conversation_id, cut)?;
        observation_members::transcript_process(&connection, cut, transcript)
    }
    fn observation_trace_total(&self, through: u64) -> Result<u64, ConversationStoreError> {
        let connection = self.lock()?;
        observation_statistics::trace_total(&connection, through)
    }
    fn observation_occupancy(
        &self,
        through: u64,
    ) -> Result<
        Option<crate::observation::occupancy::RuntimeClientContextOccupancy>,
        ConversationStoreError,
    > {
        let connection = self.lock()?;
        observation_occupancy::read(&connection, through)
    }
    fn observation_occupancy_model_value_read(
        &self,
        sequence: Option<u64>,
        through: u64,
        offset: u64,
        max_bytes: u32,
    ) -> Result<crate::observation::ObservationValueChunk, ConversationStoreError> {
        let connection = self.lock()?;
        observation_occupancy::model_read(&connection, sequence, through, offset, max_bytes)
    }
    fn observation_statistics(
        &self,
        through: u64,
    ) -> Result<crate::observation::statistics::ConversationStatistics, ConversationStoreError>
    {
        let connection = self.lock()?;
        observation_statistics::read(&connection, through)
    }
    fn observation_agent_statistics(
        &self,
        through: u64,
    ) -> Result<crate::observation::statistics::AgentStatistics, ConversationStoreError> {
        let connection = self.lock()?;
        observation_statistics::agent_read(&connection, through)
    }
    fn pending_header_page(
        &self,
        cut: &crate::reading::ConversationReadCut,
        position: crate::observation::PendingPosition,
        limit: usize,
    ) -> Result<crate::observation::PendingHeaderPage, ConversationStoreError> {
        let mut connection = self.lock()?;
        let transaction = connection
            .transaction()
            .map_err(|error| crate::sqlite::sqlite_error(&error, error.to_string()))?;
        let result =
            observation::pending_page(&transaction, &self.conversation_id, cut, position, limit)?;
        transaction
            .commit()
            .map_err(|error| crate::sqlite::sqlite_error(&error, error.to_string()))?;
        Ok(result)
    }
    fn pending_value_read(
        &self,
        cut: &crate::reading::ConversationReadCut,
        sequence: u64,
        offset: u64,
        max_bytes: u32,
    ) -> Result<crate::observation::ObservationValueChunk, ConversationStoreError> {
        let mut connection = self.lock()?;
        let transaction = connection
            .transaction()
            .map_err(|error| crate::sqlite::sqlite_error(&error, error.to_string()))?;
        let result = observation::pending_value(
            &transaction,
            &self.conversation_id,
            cut,
            sequence,
            offset,
            max_bytes,
        )?;
        transaction
            .commit()
            .map_err(|error| crate::sqlite::sqlite_error(&error, error.to_string()))?;
        Ok(result)
    }
    fn read_window_headers(
        &self,
        at: &crate::reading::ConversationWindowAt,
        limit: usize,
    ) -> Result<crate::observation::ObservationWindow, ConversationStoreError> {
        let mut connection = self.lock()?;
        let transaction = connection
            .transaction()
            .map_err(|error| crate::sqlite::sqlite_error(&error, error.to_string()))?;
        let result = observation::window(&transaction, &self.conversation_id, at, limit)?;
        transaction
            .commit()
            .map_err(|error| crate::sqlite::sqlite_error(&error, error.to_string()))?;
        Ok(result)
    }
    fn event_transcript_cursor_at_sequence(
        &self,
        sequence: u64,
    ) -> Result<Option<TranscriptCursor>, ConversationStoreError> {
        let connection = self.lock()?;
        let cursor: Option<u64> = connection
            .query_row(
                "SELECT CASE WHEN transcript_kind IS NOT NULL AND transcript_kind!='message' THEN position END FROM conversation_entries WHERE wire_sequence=?1",
                [sequence],
                |row| row.get(0),
            )
            .optional()
            .map_err(|error| crate::sqlite::sqlite_error(&error, error.to_string()))?
            .flatten();
        Ok(cursor.map(TranscriptCursor::new))
    }
    fn observation_event_kind(
        &self,
        sequence: u64,
        through: u64,
    ) -> Result<Option<String>, ConversationStoreError> {
        let connection = self.lock()?;
        observation_event::kind(&connection, sequence, through)
    }
    fn observation_event_witness(
        &self,
        sequence: u64,
        through: u64,
    ) -> Result<Option<crate::observation::ObservationEventWitness>, ConversationStoreError> {
        let connection = self.lock()?;
        observation_event::journal_witness(&connection, sequence, through)
    }
    fn event_value_page(
        &self,
        sequence: u64,
        through: u64,
        path: &[String],
        offset: u64,
        limit: usize,
    ) -> Result<crate::observation::RequestObservationPage, ConversationStoreError> {
        let connection = self.lock()?;
        let transaction = connection
            .unchecked_transaction()
            .map_err(|error| crate::sqlite::sqlite_error(&error, error.to_string()))?;
        let page = observation_event::page(&transaction, sequence, through, path, offset, limit)?;
        transaction
            .commit()
            .map_err(|error| crate::sqlite::sqlite_error(&error, error.to_string()))?;
        Ok(page)
    }
    fn event_value_read(
        &self,
        sequence: u64,
        through: u64,
        path: &[String],
        offset: u64,
        max_bytes: u32,
    ) -> Result<crate::observation::ObservationValueChunk, ConversationStoreError> {
        let connection = self.lock()?;
        let transaction = connection
            .unchecked_transaction()
            .map_err(|error| crate::sqlite::sqlite_error(&error, error.to_string()))?;
        let chunk =
            observation_event::read(&transaction, sequence, through, path, offset, max_bytes)?;
        transaction
            .commit()
            .map_err(|error| crate::sqlite::sqlite_error(&error, error.to_string()))?;
        Ok(chunk)
    }
    fn latest_observation_events(
        &self,
        through: u64,
        kinds: &[String],
        attempt: Option<&AttemptId>,
        limit: usize,
    ) -> Result<Vec<crate::observation::ObservationEventHeader>, ConversationStoreError> {
        let connection = self.lock()?;
        observation::latest_events(&connection, through, kinds, attempt, limit)
    }
    fn latest_foreground_compaction(
        &self,
        through: u64,
    ) -> Result<Option<crate::observation::ObservationEventWitness>, ConversationStoreError> {
        let connection = self.lock()?;
        observation_state::latest_foreground_compaction(&connection, through)?
            .map(|sequence| {
                observation_event::witness(&connection, sequence, through)?.ok_or_else(|| {
                    ConversationStoreError::InvalidReference(
                        "missing foreground compaction witness".into(),
                    )
                })
            })
            .transpose()
    }
    fn compaction_start_mode_before(
        &self,
        operation_id: &rustx_types::runtime::identity::CompactionOperationId,
        before: u64,
    ) -> Result<rustx_types::context::operation::CompactionMode, ConversationStoreError> {
        let connection = self.lock()?;
        super::super::observation_state::compaction_start_mode(&connection, operation_id, before)
    }
    fn latest_compaction_operations(
        &self,
        through: u64,
    ) -> Result<
        Vec<rustx_types::context::operation::CompactionOperationStatus>,
        ConversationStoreError,
    > {
        let connection = self.lock()?;
        super::super::observation_state::latest_compaction_operations(&connection, through)
    }
    fn tool_call_occurrence_at(
        &self,
        call_id: &rustx_types::runtime::identity::ToolCallId,
        attempt: &AttemptId,
        cut: &crate::observation::ObservationReadCut,
    ) -> Result<Option<rustx_types::message::types::ToolCallOccurrenceRef>, ConversationStoreError>
    {
        let connection = self.lock()?;
        observation::tool_occurrence(&connection, &self.conversation_id, call_id, attempt, cut)
    }
    fn tool_association_headers(
        &self,
        cut: &crate::observation::ObservationReadCut,
        message_id: &MessageId,
        offset: u64,
        limit: usize,
    ) -> Result<crate::observation::ToolAssociationHeaderPage, ConversationStoreError> {
        let mut connection = self.lock()?;
        let transaction = connection
            .transaction()
            .map_err(|error| crate::sqlite::sqlite_error(&error, error.to_string()))?;
        let result = observation::tools(
            &transaction,
            &self.conversation_id,
            cut,
            message_id,
            offset,
            limit,
        )?;
        transaction
            .commit()
            .map_err(|error| crate::sqlite::sqlite_error(&error, error.to_string()))?;
        Ok(result)
    }
    fn tool_association_headers_by_locator(
        &self,
        cut: &crate::observation::ObservationReadCut,
        locator: &rustx_types::observation::content::CanonicalContentLocator,
        offset: u64,
        limit: usize,
    ) -> Result<crate::observation::ToolAssociationHeaderPage, ConversationStoreError> {
        let connection = self.lock()?;
        observation::tools_by_locator(
            &connection,
            &self.conversation_id,
            cut,
            locator,
            offset,
            limit,
        )
    }
    fn ordinary_user_message(
        &self,
        locator: &rustx_types::observation::content::CanonicalContentLocator,
    ) -> Result<bool, ConversationStoreError> {
        let connection = self.lock()?;
        match locator {
            rustx_types::observation::content::CanonicalContentLocator::ByWorkflowDelivery {
                ..
            } => Ok(false),
            rustx_types::observation::content::CanonicalContentLocator::ByMessageId {
                message_id,
            } => ordinary_user_by_id(&connection, message_id),
            rustx_types::observation::content::CanonicalContentLocator::ByLedgerPosition {
                position,
            } => connection
                .query_row(
                    "SELECT ordinary_user FROM ledger_entries WHERE message_ordinal=?1",
                    [position],
                    |row| row.get(0),
                )
                .optional()
                .map(|value| value.unwrap_or(false))
                .map_err(|error| crate::sqlite::sqlite_error(&error, error.to_string())),
        }
    }
    fn observation_checkpoint_head(
        &self,
        cut: &crate::observation::ObservationReadCut,
        through: u64,
        limit: usize,
        retired: &dyn Fn() -> bool,
    ) -> Result<crate::observation::CheckpointHead, ConversationStoreError> {
        let mut connection = self.lock()?;
        if retired() {
            #[cfg(any(test, feature = "test-hooks"))]
            drop(crate::sqlite::query_work::scope("retired_checkpoint_head"));
            return Err(ConversationStoreError::ObservationCutExpired);
        }
        #[cfg(any(test, feature = "test-hooks"))]
        let _scope = crate::sqlite::query_work::scope("checkpoint_head");
        let transaction = connection
            .transaction()
            .map_err(|error| crate::sqlite::sqlite_error(&error, error.to_string()))?;
        let head = observation_checkpoint::read(
            &transaction,
            &self.conn.response,
            &self.conversation_id,
            cut,
            through,
            limit,
        )?;
        transaction
            .commit()
            .map_err(|error| crate::sqlite::sqlite_error(&error, error.to_string()))?;
        Ok(head)
    }

    fn message_ledger_position(
        &self,
        message_id: &MessageId,
    ) -> Result<Option<u64>, ConversationStoreError> {
        let connection = self.lock()?;
        connection
            .query_row_cached(
                "SELECT message_ordinal FROM ledger_entries WHERE message_id=?1",
                [message_id.as_str()],
                |row| row.get(0),
            )
            .optional()
            .map_err(|error| crate::sqlite::sqlite_error(&error, error.to_string()))
    }
    fn message_header(
        &self,
        message_id: &MessageId,
    ) -> Result<Option<crate::observation::MessageHeader>, ConversationStoreError> {
        let connection = self.lock()?;
        observation::message(&connection, message_id)
    }
    fn message_block_header_page(
        &self,
        cut: &crate::observation::ObservationReadCut,
        message_id: &MessageId,
        offset: u64,
        limit: usize,
    ) -> Result<crate::observation::MessageBlockHeaderPage, ConversationStoreError> {
        let mut connection = self.lock()?;
        let transaction = connection
            .transaction()
            .map_err(|error| crate::sqlite::sqlite_error(&error, error.to_string()))?;
        let result = observation::blocks(
            &transaction,
            &self.conversation_id,
            cut,
            message_id,
            offset,
            limit,
        )?;
        transaction
            .commit()
            .map_err(|error| crate::sqlite::sqlite_error(&error, error.to_string()))?;
        Ok(result)
    }
    fn message_block_header_page_by_locator(
        &self,
        cut: &crate::observation::ObservationReadCut,
        locator: &rustx_types::observation::content::CanonicalContentLocator,
        offset: u64,
        limit: usize,
    ) -> Result<crate::observation::MessageBlockHeaderPage, ConversationStoreError> {
        let connection = self.lock()?;
        observation::blocks_by_locator(
            &connection,
            &self.conversation_id,
            cut,
            locator,
            offset,
            limit,
        )
    }
    fn observation_tool_trace_sequence(
        &self,
        cut: &crate::observation::ObservationReadCut,
        ledger_position: u64,
        block_index: rustx_types::message::types::ContentBlockIndex,
    ) -> Result<Option<u64>, ConversationStoreError> {
        let connection = self.lock()?;
        observation::validate(&connection, &self.conversation_id, cut)?;
        if ledger_position == 0 || ledger_position > cut.ledger_through {
            return Err(ConversationStoreError::InvalidReference(
                "tool trace source beyond captured cut".into(),
            ));
        }
        connection.query_row("SELECT wire_sequence FROM entries INDEXED BY entries_journal_observation_tool_lifecycle_idx WHERE conversation_id=rustx_conversation_row() AND observation_tool_ledger=?1 AND observation_tool_block=?2 AND observation_tool_phase=1 AND wire_sequence<=?3 ORDER BY CASE observation_kind WHEN 'tool_call_requested' THEN 0 ELSE 1 END,wire_sequence DESC LIMIT 1",params![ledger_position,block_index.get(),seq_to_i64(cut.read.journal)?],|row|row.get(0)).optional().map_err(|error|crate::sqlite::sqlite_error(&error,error.to_string()))
    }
    fn observation_workflow_trace_sequence(
        &self,
        cut: &crate::observation::ObservationReadCut,
        run_id: &rustx_types::runtime::workflow::WorkflowRunId,
    ) -> Result<Option<u64>, ConversationStoreError> {
        let identity =
            super::super::workflow_trace::validate_run_id(&self.conversation_id, run_id)?;
        self.read_at_cut(cut, |connection| {
            connection
                .query_row(
                    super::super::workflow_trace::RUN_START_SQL,
                    params![identity, seq_to_i64(cut.read.journal)?],
                    |row| row.get(0),
                )
                .optional()
                .map_err(|error| storage(error.to_string()))
        })
    }
    fn validate_history_source(
        &self,
        source: &crate::observation::ObservationReadCut,
    ) -> Result<(), ConversationStoreError> {
        self.read_transaction(|tx| observation::validate_history(tx, &self.conversation_id, source))
    }
    fn observation_read_cut(
        &self,
    ) -> Result<crate::observation::ObservationReadCut, ConversationStoreError> {
        let mut connection = self.lock()?;
        let transaction = connection
            .transaction()
            .map_err(|error| crate::sqlite::sqlite_error(&error, error.to_string()))?;
        let result = observation::cut(&transaction, &self.conversation_id)?;
        transaction
            .commit()
            .map_err(|error| crate::sqlite::sqlite_error(&error, error.to_string()))?;
        Ok(result)
    }
    fn message_header_page(
        &self,
        cut: &crate::observation::ObservationReadCut,
        offset: Option<u64>,
        limit: usize,
    ) -> Result<crate::observation::MessageHeaderPage, ConversationStoreError> {
        let mut connection = self.lock()?;
        let transaction = connection
            .transaction()
            .map_err(|error| crate::sqlite::sqlite_error(&error, error.to_string()))?;
        let result =
            observation::messages(&transaction, &self.conversation_id, cut, offset, limit)?;
        transaction
            .commit()
            .map_err(|error| crate::sqlite::sqlite_error(&error, error.to_string()))?;
        Ok(result)
    }
    fn transcript_header_page(
        &self,
        cut: &crate::observation::ObservationReadCut,
        before: Option<TranscriptCursor>,
        limit: usize,
    ) -> Result<crate::observation::TranscriptHeaderPage, ConversationStoreError> {
        let mut connection = self.lock()?;
        let transaction = connection
            .transaction()
            .map_err(|error| crate::sqlite::sqlite_error(&error, error.to_string()))?;
        let result =
            observation::transcript(&transaction, &self.conversation_id, cut, before, limit)?;
        transaction
            .commit()
            .map_err(|error| crate::sqlite::sqlite_error(&error, error.to_string()))?;
        Ok(result)
    }
    fn transcript_attempts(
        &self,
        messages: &[MessageId],
        through: u64,
    ) -> Result<Vec<AttemptId>, ConversationStoreError> {
        let messages: std::collections::BTreeSet<_> = messages.iter().collect();
        let connection = self.lock()?;
        if messages.is_empty() {
            return Ok(Vec::new());
        }
        let mut statement = connection
            .prepare_cached(TRANSCRIPT_ATTEMPTS_SQL)
            .map_err(|error| crate::sqlite::sqlite_error(&error, error.to_string()))?;
        let mut attempts = std::collections::BTreeSet::new();
        for message in messages {
            let rows = statement
                .query_map(params![message.as_str(), seq_to_i64(through)?], |row| {
                    row.get::<_, String>(0)
                })
                .map_err(|error| crate::sqlite::sqlite_error(&error, error.to_string()))?;
            for row in rows {
                attempts.insert(AttemptId::new(
                    row.map_err(|error| storage(error.to_string()))?,
                ));
            }
        }
        Ok(attempts.into_iter().collect())
    }
    fn conversation_read_cut(
        &self,
    ) -> Result<crate::reading::ConversationReadCut, ConversationStoreError> {
        self.read_transaction(|transaction| reading::cut(transaction, &self.conversation_id))
    }
    fn observation_turns(
        &self,
        upper: Option<&crate::reading::ConversationReadCut>,
        offset: Option<u64>,
        limit: usize,
    ) -> Result<crate::observation::turn::ObservedTurnPage, ConversationStoreError> {
        self.read_transaction(|transaction| {
            observation_turn::page(transaction, &self.conversation_id, upper, offset, limit)
        })
    }
    fn observation_file_delivery(
        &self,
        locator: &rustx_types::observation::content::CanonicalContentLocator,
        index: u64,
    ) -> Result<crate::observation::NativeFileDelivery, ConversationStoreError> {
        self.read_transaction(|transaction| {
            observation_delivery::selected(transaction, &self.conversation_id, locator, index)
        })
    }
    fn observation_deliveries(
        &self,
        cut: &crate::observation::ObservationReadCut,
        locator: &rustx_types::observation::content::CanonicalContentLocator,
        offset: u64,
        limit: usize,
    ) -> Result<crate::observation::delivery::RuntimeClientDeliveryHead, ConversationStoreError>
    {
        observation_delivery::validate_locator(locator)?;
        self.read_at_cut(cut, |transaction| {
            observation_delivery::page(transaction, cut, locator, offset, limit)
        })
    }
    fn observation_delivery_read(
        &self,
        cut: &crate::observation::ObservationReadCut,
        locator: &rustx_types::observation::content::CanonicalContentLocator,
        index: u64,
        offset: u64,
        max_bytes: u32,
    ) -> Result<crate::observation::ObservationValueChunk, ConversationStoreError> {
        observation_delivery::validate_locator(locator)?;
        self.read_at_cut(cut, |transaction| {
            observation_delivery::read(transaction, cut, locator, index, offset, max_bytes)
        })
    }
    fn conversation_turns(
        &self,
        offset: usize,
        limit: usize,
    ) -> Result<crate::reading::ConversationTurnPage, ConversationStoreError> {
        self.read_transaction(|transaction| {
            reading::turns(transaction, &self.conversation_id, offset, limit)
        })
    }
    fn conversation_window(
        &self,
        at: &crate::reading::ConversationWindowAt,
        limit: usize,
    ) -> Result<crate::reading::DurableConversationWindow, ConversationStoreError> {
        self.read_transaction(|transaction| {
            reading::window(transaction, &self.conversation_id, at, limit)
        })
    }
    fn goal_observation_view(
        &self,
    ) -> Result<rustx_types::observation::goal::RuntimeClientGoalView, ConversationStoreError> {
        let connection = self.lock()?;
        let current = super::super::inbox::read_goal(&connection, &self.conversation_id)?;
        Ok(rustx_types::observation::goal::RuntimeClientGoalView::from_native(current.as_ref()))
    }
    fn observation_projection_head(
        &self,
        through: u64,
    ) -> Result<
        Option<crate::observation::head::RuntimeClientProjectionHeadView>,
        ConversationStoreError,
    > {
        self.read_transaction(|transaction| observation_projection::read(transaction, through))
    }
    fn observation_projection_activation(
        &self,
        activation: rustx_types::context::checkpoint::ProjectionActivationId,
    ) -> Result<crate::observation::head::RuntimeClientProjectionHeadView, ConversationStoreError>
    {
        let connection = self.lock()?;
        observation_projection::read_id(&connection, activation.0, true)
    }
    fn live_block_header_page(
        &self,
        source: &rustx_types::observation::content::ContentSource,
        through_revision: u64,
        offset: u64,
        limit: usize,
    ) -> Result<rustx_types::observation::content::LiveBlockHeaderPage, ConversationStoreError>
    {
        self.read_live_content(source, |content, start| {
            content.headers(
                &self.conversation_id,
                start,
                source,
                through_revision,
                offset,
                limit,
                false,
            )
        })
    }
    fn live_tool_header_page(
        &self,
        source: &rustx_types::observation::content::ContentSource,
        through_revision: u64,
        offset: u64,
        limit: usize,
    ) -> Result<rustx_types::observation::content::LiveBlockHeaderPage, ConversationStoreError>
    {
        self.read_live_content(source, |content, start| {
            content.headers(
                &self.conversation_id,
                start,
                source,
                through_revision,
                offset,
                limit,
                true,
            )
        })
    }
    fn content_descriptor_at(
        &self,
        source: &rustx_types::observation::content::ContentSource,
        representation: rustx_types::observation::content::ContentRepresentation,
        revision: u64,
    ) -> Result<Option<rustx_types::observation::content::ContentRef>, ConversationStoreError> {
        if matches!(
            source,
            rustx_types::observation::content::ContentSource::LivePublicationPrefix { .. }
        ) {
            return self.read_live_content(source, |content, start| {
                content.descriptor(
                    &self.conversation_id,
                    start,
                    source,
                    representation,
                    Some(revision),
                )
            });
        }
        self.read_transaction(|conn| {
            content::descriptor_at(
                conn,
                &self.conversation_id,
                source,
                representation,
                revision,
            )
        })
    }
    fn content_descriptor(
        &self,
        source: &rustx_types::observation::content::ContentSource,
        representation: rustx_types::observation::content::ContentRepresentation,
    ) -> Result<Option<rustx_types::observation::content::ContentRef>, ConversationStoreError> {
        if matches!(
            source,
            rustx_types::observation::content::ContentSource::LivePublicationPrefix { .. }
        ) {
            return self.read_live_content(source, |content, start| {
                content.descriptor(&self.conversation_id, start, source, representation, None)
            });
        }
        self.read_transaction(|conn| {
            content::descriptor(conn, &self.conversation_id, source, representation)
        })
    }
    fn content_read_at(
        &self,
        reference: &rustx_types::observation::content::ContentRef,
        cut: &crate::observation::ObservationReadCut,
        offset: u64,
        max_bytes: u32,
    ) -> Result<rustx_types::observation::content::ContentChunk, ConversationStoreError> {
        self.read_transaction(|connection| {
            observation::validate_history(connection, &self.conversation_id, cut)?;
            content::read(
                connection,
                &self.conversation_id,
                reference,
                offset,
                max_bytes,
                Some(cut),
            )
        })
    }
    fn content_read(
        &self,
        reference: &rustx_types::observation::content::ContentRef,
        offset: u64,
        max_bytes: u32,
    ) -> Result<rustx_types::observation::content::ContentChunk, ConversationStoreError> {
        if matches!(
            reference.source,
            rustx_types::observation::content::ContentSource::LivePublicationPrefix { .. }
        ) {
            return self.read_live_content(&reference.source, |content, start| {
                content.read(&self.conversation_id, start, reference, offset, max_bytes)
            });
        }
        self.read_transaction(|conn| {
            content::read(
                conn,
                &self.conversation_id,
                reference,
                offset,
                max_bytes,
                None,
            )
        })
    }
}

const IDENTITY_PATHS: [&[&str]; 3] = [
    &["closing_message_id"],
    &["retry_message_id"],
    &["origin", "closing_message_id"],
];

fn response_identity_text(
    connection: &Connection,
    cut: &crate::observation::ObservationReadCut,
    source: &crate::observation::ResponseIdentitySource,
    field: usize,
) -> Result<Option<String>, ConversationStoreError> {
    match source {
        crate::observation::ResponseIdentitySource::Attempt { sequence } => {
            if *sequence > cut.read.journal {
                return Err(ConversationStoreError::InvalidReference(
                    "response outside source cut".into(),
                ));
            }
            let summary = observation_execution::summary_at_sequence(connection, *sequence)?
                .ok_or_else(|| storage("native response execution header unavailable"))?;
            if field == 1 {
                let sequence = summary
                    .last_request_sequence
                    .ok_or_else(|| storage("response request identity unavailable"))?;
                connection.query_row_cached(
                    "SELECT retry_message_id FROM request_documents WHERE scope=rustx_conversation_row() AND kind='request' AND wire_sequence=?1", [sequence], |row| row.get(0),
                ).optional().map(Option::flatten).map_err(|error| crate::sqlite::sqlite_error(&error, error.to_string()))
            } else {
                let sequence = summary
                    .closing_identity_sequence
                    .ok_or_else(|| storage("response closing identity unavailable"))?;
                let event = super::super::journal::find_event_at_sequence(connection, sequence)?;
                Ok(event.and_then(|event| match event.event {
                    rustx_types::events::types::RuntimeEvent::AssistantMessageCommitted {
                        message_id,
                        ..
                    } => Some(message_id.to_string()),
                    _ => None,
                }))
            }
        }
        crate::observation::ResponseIdentitySource::Inherited { ordinal } => {
            if super::super::forks::is_fork(connection)? {
                let response = super::super::forks::response(connection, *ordinal)?
                    .ok_or_else(|| storage("inherited response identity unavailable"))?;
                let locator =
                    rustx_types::observation::content::CanonicalContentLocator::ByMessageId {
                        message_id: response.closing_message_id.clone(),
                    };
                if content::canonical_position(connection, &locator)? > cut.ledger_through {
                    return Err(storage("inherited response identity outside cut"));
                }
                return Ok(match field {
                    0 => Some(response.closing_message_id.to_string()),
                    1 => response.retry_message_id.map(|id| id.to_string()),
                    _ => Some(response.origin.closing_message_id.to_string()),
                });
            }
            let exists: bool = connection
                .query_row(
                    "SELECT EXISTS(SELECT 1 FROM document_revisions WHERE kind='response_provenance' AND scope=rustx_conversation_row() AND provenance_ordinal=?1 AND closing_ledger_position<=?2)",
                    params![ordinal,cut.ledger_through],
                    |row| row.get(0),
                )
                .map_err(|error| crate::sqlite::sqlite_error(&error,error.to_string()))?;
            if !exists {
                return Err(ConversationStoreError::InvalidReference(
                    "inherited response identity unavailable".into(),
                ));
            }
            let path = match field {
                0 => "$.closing_message_id",
                1 => "$.retry_message_id",
                _ => "$.origin.closing_message_id",
            };
            connection.query_row_cached(
                "SELECT json_extract(provenance_payload,?2) FROM document_revisions WHERE kind='response_provenance' AND scope=rustx_conversation_row() AND provenance_ordinal=?1", params![ordinal, path], |row| row.get(0),
            ).map_err(|error| crate::sqlite::sqlite_error(&error, error.to_string()))
        }
    }
}

pub fn response_identity_fields(
    connection: &Connection,
    cut: &crate::observation::ObservationReadCut,
    source: &crate::observation::ResponseIdentitySource,
) -> Vec<crate::observation::ResponseIdentityField> {
    identity_fields_from_lengths(|field| {
        response_identity_text(connection, cut, source, field)
            .ok()
            .flatten()
            .map(|text| text.len() as u64)
    })
}

pub(in crate::sqlite) fn identity_fields_from_lengths(
    length: impl Fn(usize) -> Option<u64>,
) -> Vec<crate::observation::ResponseIdentityField> {
    IDENTITY_PATHS
        .into_iter()
        .enumerate()
        .filter_map(|(field, path)| {
            length(field).map(|readable_end| crate::observation::ResponseIdentityField {
                path: path.iter().map(|s| (*s).to_owned()).collect(),
                readable_end,
            })
        })
        .collect()
}
