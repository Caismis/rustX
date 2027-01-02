use crate::observation::RequestFieldSource;
use crate::sqlite::canonical::ordinary_user_by_id;
use crate::sqlite::canonical::transcript::TRANSCRIPT_ATTEMPTS_SQL;
use crate::sqlite::observation_request::RequestPart;
use crate::sqlite::statements::FixedStatements;
use crate::sqlite::{
    content, observation, observation_delivery, observation_event, observation_execution,
    observation_identity, observation_members, observation_occupancy, observation_projection,
    observation_request, observation_state, observation_statistics, observation_trace,
    observation_turn, provenance, reading, seq_to_i64, storage,
};
use crate::sqlite::{observation_checkpoint, observation_response};
use rusqlite::OptionalExtension;
use rusqlite::{Connection, params};
use rustx_identity::{AttemptId, MessageId, RequestId};
use {crate::StoreError, rustx_transcript::durable::canonical::TranscriptCursor};

impl crate::SessionReader {
    #[allow(clippy::missing_errors_doc)]
    pub fn observation_entry_cut(
        &self,
        requested: &crate::reading::EntryReadCut,
        upper: Option<&crate::observation::ObservationReadCut>,
    ) -> Result<crate::observation::ObservationReadCut, StoreError> {
        self.read_transaction(|connection| self.resolve_entry(connection, requested, upper))
    }

    #[allow(clippy::missing_errors_doc)]
    pub fn content_read_entry(
        &self,
        requested: &crate::reading::EntryReadCut,
        upper: Option<&crate::observation::ObservationReadCut>,
        reference: &rustx_observation::content::ContentRef,
        offset: u64,
        max_bytes: u32,
    ) -> Result<rustx_observation::content::ContentChunk, StoreError> {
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
    ) -> Result<crate::observation::ObservationReadCut, StoreError> {
        let actual = observation::cut(connection, &self.conversation_id)?;
        let read = reading::at_entry(connection, &actual.read, requested)?;
        if upper.is_some_and(|bound| {
            !read.committed_within(&bound.read)
                || actual.inherited_through != bound.inherited_through
        }) {
            return Err(StoreError::ObservationCutExpired);
        }
        Ok(crate::observation::ObservationReadCut {
            ledger_through: read.ledger_through,
            transcript_total: read.transcript_total,
            surface_revision: read.surface_revision,
            inherited_through: actual.inherited_through,
            read,
        })
    }

    fn request_cache(
        &self,
    ) -> Result<std::sync::MutexGuard<'_, observation_request::RequestReadCache>, StoreError> {
        self.conn
            .request_read
            .lock()
            .map_err(|_| storage("request inspection cache poisoned"))
    }

    fn request_inspection<T>(
        &self,
        connection: &Connection,
        source: RequestFieldSource,
        through: u64,
        path: &[String],
        part: RequestPart,
        inspect: impl FnOnce(&observation_request::RequestRead) -> Result<T, StoreError>,
    ) -> Result<T, StoreError> {
        let mut cache = self.request_cache()?;
        let (RequestFieldSource::Frozen(sequence) | RequestFieldSource::Trace(sequence)) = source;
        let previous = if matches!(source, RequestFieldSource::Trace(_))
            && path.first().is_some_and(|field| field == "predecessor")
        {
            cache
                .predecessor(connection, sequence, through)?
                .map(|header| header.presentation(false))
                .or_else(|| {
                    self.lineage_request
                        .as_ref()
                        .map(|previous| previous.header.presentation(true))
                })
        } else {
            None
        };
        let request = cache.get(connection, sequence, through, part)?;
        if matches!(source, RequestFieldSource::Trace(_))
            && let Some(resolved) = request.resolved_field(connection, through, path, previous)?
        {
            return inspect(&resolved);
        }
        inspect(request)
    }
}

impl crate::SessionReader {
    /// Seeks original Call starts owned by this exact Compaction at the read cut.
    pub fn observation_compaction_call_ids(
        &self,
        cut: &crate::observation::ObservationReadCut,
        operation: &rustx_identity::CompactionOperationId,
        after: Option<u64>,
        limit: usize,
    ) -> Result<crate::observation::TraceCompactionCallIds, StoreError> {
        self.read_at_cut(cut, |connection| {
            observation_trace::compaction_call_ids(connection, cut, operation, after, limit)
        })
    }
    pub fn observation_workflow_nodes(
        &self,
        cut: &crate::observation::ObservationReadCut,
        start: u64,
        offset: u64,
        limit: usize,
    ) -> Result<crate::observation::WorkflowTraceNodes, StoreError> {
        self.read_at_cut(cut, |connection| {
            super::super::workflow_trace::page(connection, cut, start, offset, limit)
        })
    }
    /// Exact bounded header lookup for one admitted node visit at this read cut.
    pub fn observation_workflow_node(
        &self,
        cut: &crate::observation::ObservationReadCut,
        instance: &rustx_transcript::runtime::workflow::WorkflowNodeInstance,
    ) -> Result<Option<crate::observation::WorkflowTraceNode>, StoreError> {
        self.read_at_cut(cut, |connection| {
            super::super::workflow_trace::visit(connection, &self.conversation_id, cut, instance)
        })
    }
    /// Compact header for an immutable admission-bound Workflow run snapshot,
    /// authorized at the caller's read cut and conversation ownership.
    pub fn observation_workflow_run_snapshot_header(
        &self,
        cut: &crate::observation::ObservationReadCut,
        run_id: &rustx_transcript::runtime::workflow::WorkflowRunId,
    ) -> Result<Option<crate::workflow::snapshot::WorkflowRunSnapshotHeader>, StoreError> {
        self.read_at_cut(cut, |connection| {
            super::super::workflow_documents::read_header(
                connection,
                &self.conversation_id,
                cut.read.journal,
                run_id,
            )
        })
    }
    /// Reads and SHA-256-verifies an immutable Workflow run snapshot document
    /// within the conversation and `cut` boundary.
    pub fn observation_workflow_run_snapshot_document(
        &self,
        cut: &crate::observation::ObservationReadCut,
        run_id: &rustx_transcript::runtime::workflow::WorkflowRunId,
    ) -> Result<
        Option<(
            crate::workflow::snapshot::WorkflowRunSnapshotHeader,
            rustx_workflow::workflow_file::WorkflowFileDocument,
        )>,
        StoreError,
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
    /// Finite typed facts from original native J rows at one authentic cut.
    pub fn observation_trace_facts(
        &self,
        cut: &crate::observation::ObservationReadCut,
        query: &crate::observation::TraceFactQuery,
    ) -> Result<Vec<crate::observation::TraceFactHeader>, StoreError> {
        self.read_at_cut(cut, |transaction| {
            observation_trace::facts(transaction, cut, query)
        })
    }
    /// None is original snapshot absence; an auxiliary summary hole is an error.
    pub fn observation_request_accepted_at(
        &self,
        cut: &crate::observation::ObservationReadCut,
        source_sequence: u64,
    ) -> Result<Option<rustx_observation::content::CanonicalContentLocator>, StoreError> {
        self.read_at_cut(cut, |transaction| {
            observation_request::validate_start(transaction, source_sequence, cut.read.journal)?;
            let position: Option<u64> = transaction
                .query_row(
                    "SELECT m.message_ordinal FROM request_documents r
                       JOIN entries m INDEXED BY entries_producing_request_idx ON m.conversation_id=r.scope AND m.producing_request_id=r.key
                       JOIN event_refs er ON er.conversation_id=m.conversation_id AND er.scope_kind=2 AND er.ref_key=m.message_id AND er.kind_code=6
                       JOIN entries e INDEXED BY entries_wire ON e.conversation_id=er.conversation_id AND e.wire_sequence=er.wire_sequence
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
                    rustx_observation::content::CanonicalContentLocator::ByLedgerPosition {
                        position,
                    }
                }))
        })
    }
    pub fn observation_request_summary_at(
        &self,
        source_sequence: u64,
        through: u64,
    ) -> Result<Option<crate::observation::RequestReadSummary>, StoreError> {
        let connection = self.lock()?;
        observation_trace::summary(&connection, source_sequence, through)
    }
    pub fn observation_request_predecessor_at(
        &self,
        source_sequence: u64,
        through: u64,
    ) -> Result<Option<crate::observation::TraceRequestPredecessorHeader>, StoreError> {
        self.read_transaction(|connection| {
            self.request_cache()?
                .predecessor(connection, source_sequence, through)
        })
    }
    pub fn observation_request_retry_failure_at(
        &self,
        source_sequence: u64,
        through: u64,
    ) -> Result<Option<rustx_model::error::ModelErrorKind>, StoreError> {
        let connection = self.lock()?;
        observation_trace::retry_failure(&connection, source_sequence, through)
    }
    pub fn observation_trace_canonical_summary(
        &self,
        cut: &crate::observation::ObservationReadCut,
        position: u64,
    ) -> Result<crate::observation::TraceCanonicalSummary, StoreError> {
        self.read_at_cut(cut, |transaction| {
            observation_trace::canonical(transaction, cut, position)
        })
    }
    /// Positive C result evidence is independent of a terminal J fact.
    pub fn observation_trace_tool_result(
        &self,
        cut: &crate::observation::ObservationReadCut,
        occurrence: &rustx_events::types::ToolObservationOccurrence,
    ) -> Result<Option<crate::observation::TraceCanonicalSummary>, StoreError> {
        self.read_at_cut(cut, |transaction| {
            observation_trace::tool_result(transaction, cut, occurrence)
        })
    }
    pub fn observation_trace_tool_proposal(
        &self,
        cut: &crate::observation::ObservationReadCut,
        occurrence: &rustx_events::types::ToolObservationOccurrence,
    ) -> Result<crate::observation::TraceToolProposalSummary, StoreError> {
        self.read_at_cut(cut, |transaction| {
            observation_trace::proposal(transaction, cut, occurrence)
        })
    }
    /// Same-original-request catalog selection; a missing optional relationship is unavailable.
    pub fn observation_trace_tool_definition(
        &self,
        cut: &crate::observation::ObservationReadCut,
        occurrence: &rustx_events::types::ToolObservationOccurrence,
    ) -> Result<Option<crate::observation::trace::TraceFieldSource>, StoreError> {
        self.read_at_cut(cut, |transaction| {
            observation_trace::tool_definition(transaction, cut, occurrence)
        })
    }
    /// Advancing original adoption ordinal membership at the exact J/C cut.
    pub fn observation_trace_adoption(
        &self,
        cut: &crate::observation::ObservationReadCut,
        source_sequence: u64,
        offset: u64,
        limit: usize,
    ) -> Result<crate::observation::TraceAdoptionPage, StoreError> {
        self.read_at_cut(cut, |transaction| {
            observation_trace::adoption_page(transaction, cut, source_sequence, offset, limit)
        })
    }
    pub fn observation_request_context_at(
        &self,
        cut: &crate::observation::ObservationReadCut,
        source_sequence: u64,
        offset: u64,
        limit: usize,
    ) -> Result<crate::observation::TraceRequestContextPage, StoreError> {
        self.read_at_cut(cut, |transaction| {
            observation_trace::context(transaction, cut, source_sequence, offset, limit)
        })
    }
    pub fn request_preview_at(
        &self,
        source_sequence: u64,
        through: u64,
    ) -> Result<crate::observation::RequestPreview, StoreError> {
        self.read_transaction(|connection| {
            self.request_inspection(
                connection,
                RequestFieldSource::Frozen(source_sequence),
                through,
                &[],
                RequestPart::Messages(0..crate::observation::HEADER_PAGE_MAX),
                |read| read.preview(connection, through),
            )
        })
    }
    pub fn request_field_header_at(
        &self,
        source: RequestFieldSource,
        through: u64,
        path: &[String],
    ) -> Result<crate::observation::RequestObservationField, StoreError> {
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
    pub fn request_field_page_at(
        &self,
        source: RequestFieldSource,
        through: u64,
        path: &[String],
        offset: u64,
        limit: usize,
    ) -> Result<crate::observation::RequestObservationPage, StoreError> {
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
    pub fn request_value_read_at(
        &self,
        source: RequestFieldSource,
        through: u64,
        path: &[String],
        offset: u64,
        max_bytes: u32,
    ) -> Result<crate::observation::ObservationValueChunk, StoreError> {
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
    /// Finite immutable field descriptor without loading its original bytes.
    pub fn request_field_header(
        &self,
        request: &RequestId,
        through: u64,
        path: &[String],
    ) -> Result<crate::observation::RequestObservationField, StoreError> {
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
    /// Exact native request start identity, without reading frozen snapshot bodies.
    pub fn request_identity_at(
        &self,
        sequence: u64,
        through: u64,
    ) -> Result<Option<RequestId>, StoreError> {
        let connection = self.lock()?;
        let request: Option<String> = connection.query_row_cached(
            "SELECT key FROM request_documents WHERE kind='request' AND wire_sequence=?1 AND ?1<=?2",
            params![sequence,through], |row| row.get(0),
        ).optional().map_err(|error| storage(error.to_string()))?;
        Ok(request.map(RequestId::new))
    }
    /// Frozen allowlisted request detail, captured at its original native start.
    pub fn request_summary_header(
        &self,
        request: &RequestId,
        through: u64,
    ) -> Result<crate::observation::RequestObservationHeader, StoreError> {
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
    /// Indexed immediate children of one immutable request detail field.
    pub fn request_field_page(
        &self,
        request: &RequestId,
        through: u64,
        path: &[String],
        offset: u64,
        limit: usize,
    ) -> Result<crate::observation::RequestObservationPage, StoreError> {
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
    /// Exact immutable allowlisted structural JSON bytes, with actual bounded physical work.
    pub fn request_value_read(
        &self,
        request: &RequestId,
        through: u64,
        path: &[String],
        offset: u64,
        max_bytes: u32,
    ) -> Result<crate::observation::ObservationValueChunk, StoreError> {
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
    /// Original immutable owner field, selected by native provenance ordinal.
    pub fn observation_inherited_attempt_read(
        &self,
        cut: &crate::observation::ObservationReadCut,
        kind: crate::observation::turn::InheritedAttemptIdentityKind,
        ordinal: u64,
        offset: u64,
        max_bytes: u32,
    ) -> Result<crate::observation::ObservationValueChunk, StoreError> {
        let connection = self.lock()?;
        observation::validate(&connection, &self.conversation_id, cut)?;
        observation_identity::read(&connection, cut, kind, ordinal, offset, max_bytes)
    }
    /// Raw native-page fixture oracle; production uses exact-cut numeric selectors.
    #[cfg(any(test, feature = "test-hooks"))]
    pub fn observation_inherited_native_oracle(
        &self,
        messages: &[MessageId],
    ) -> Result<crate::observation::InheritedObservation, StoreError> {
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
    /// Exact inherited actual model names by advancing native ordinal.
    pub fn observation_inherited_models(
        &self,
        response_ordinal: u64,
        offset: u64,
        limit: usize,
    ) -> Result<crate::observation::InheritedModelPage, StoreError> {
        let connection = self.lock()?;
        provenance::observation_models(&connection, response_ordinal, offset, limit)
    }
    /// Exact model JSON-string bytes under retained immutable lineage authority.
    pub fn observation_inherited_model_read(
        &self,
        response_ordinal: u64,
        model_ordinal: u64,
        offset: u64,
        max_bytes: u32,
    ) -> Result<crate::observation::ObservationValueChunk, StoreError> {
        let connection = self.lock()?;
        provenance::observation_model_read(
            &connection,
            response_ordinal,
            model_ordinal,
            offset,
            max_bytes,
        )
    }
    /// Exact normalized terminal diagnostic JSON bytes under the captured native J.
    pub fn observation_failure_value_read(
        &self,
        attempt: &AttemptId,
        through: u64,
        offset: u64,
        max_bytes: u32,
    ) -> Result<crate::observation::ObservationValueChunk, StoreError> {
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
    /// Resolve at most one native header page under a single validated source cut.
    #[cfg(any(test, feature = "test-hooks"))]
    pub fn observation_response_page(
        &self,
        cut: &crate::observation::ObservationReadCut,
        selections: &[crate::observation::ResponsePageSelection],
        include_statistics: bool,
    ) -> Result<crate::observation::ResponsePage, StoreError> {
        let connection = self.lock()?;
        let transaction = connection
            .unchecked_transaction()
            .map_err(|error| crate::sqlite::sqlite_error(&error, error.to_string()))?;
        observation_response::read(
            &transaction,
            &self.conversation_id,
            cut,
            selections,
            include_statistics,
        )
    }

    /// Exact finite per-Attempt request/timing/usage aggregate at native J.
    pub fn response_identity_source(
        &self,
        cut: &crate::observation::ObservationReadCut,
        transcript_cursor: u64,
    ) -> Result<Option<crate::observation::ResponseIdentitySource>, StoreError> {
        let connection = self.lock()?;
        observation::validate(&connection, &self.conversation_id, cut)?;
        if transcript_cursor > cut.read.transcript {
            return Err(StoreError::InvalidReference(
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
            let sequence:Option<u64>=connection.query_row("SELECT wire_sequence FROM entries WHERE conversation_id=rustx_conversation_row() AND id=?1 AND transcript_kind='attempt_terminal' AND wire_sequence<=?2 AND kind_code IN (8,9,10,11)",params![transcript_cursor,cut.read.journal],|row|row.get(0)).optional().map_err(|error|crate::sqlite::sqlite_error(&error,error.to_string()))?;
            return Ok(sequence
                .map(|sequence| crate::observation::ResponseIdentitySource::Attempt { sequence }));
        };
        let proposal =
            crate::sqlite::canonical::tools::result_assistant_position(&connection, position)?;
        if let Some(proposal) = proposal {
            position = proposal;
        }
        observation_response::source_at_position(&connection, cut.read.journal, position)
    }

    #[cfg(any(test, feature = "test-hooks"))]
    pub fn inherited_response_summary(
        &self,
        cut: &crate::observation::ObservationReadCut,
        ordinal: u64,
    ) -> Result<Option<crate::observation::InheritedResponseHeader>, StoreError> {
        let connection = self.lock()?;
        observation::validate(&connection, &self.conversation_id, cut)?;
        if super::super::forks::is_fork(&connection)? {
            return super::super::forks::response_header(&connection, ordinal, cut.ledger_through);
        }
        let bytes:Option<Vec<u8>>=connection.query_row("SELECT display_provenance FROM documents WHERE kind='response_provenance' AND scope=rustx_conversation_row() AND provenance_ordinal=?1 AND closing_ledger_position<=?2",params![ordinal,cut.ledger_through],|row|row.get(0)).optional().map_err(|error|crate::sqlite::sqlite_error(&error,error.to_string()))?;
        bytes
            .map(|bytes| serde_json::from_slice(&bytes).map_err(|error| storage(error.to_string())))
            .transpose()
    }
    pub fn response_identity_fields(
        &self,
        cut: &crate::observation::ObservationReadCut,
        source: &crate::observation::ResponseIdentitySource,
    ) -> Result<Vec<crate::observation::ResponseIdentityField>, StoreError> {
        let connection = self.lock()?;
        observation::validate(&connection, &self.conversation_id, cut)?;
        Ok(response_identity_fields(&connection, cut, source))
    }
    pub fn response_identity_read(
        &self,
        cut: &crate::observation::ObservationReadCut,
        source: &crate::observation::ResponseIdentitySource,
        path: &[String],
        offset: u64,
        max_bytes: u32,
    ) -> Result<crate::observation::ObservationValueChunk, StoreError> {
        let connection = self.lock()?;
        observation::validate(&connection, &self.conversation_id, cut)?;
        let field = IDENTITY_PATHS
            .iter()
            .position(|key| *key == path)
            .ok_or_else(|| {
                StoreError::InvalidReference("unknown response identity source field".into())
            })?;
        let text = response_identity_text(&connection, cut, source, field)?
            .ok_or_else(|| storage("response identity unavailable"))?;
        content::value_chunk(text.as_bytes(), offset, max_bytes)
    }
    /// Exact finite execution and member header from one original J row.
    /// Select the complete derived execution state through this authentic cut
    /// using the original numeric owner source; never an inline identity alias.
    pub fn observation_execution_at(
        &self,
        cut: &crate::observation::ObservationReadCut,
        sequence: u64,
    ) -> Result<crate::observation::AttemptExecutionSummary, StoreError> {
        let connection = self.lock()?;
        observation::validate(&connection, &self.conversation_id, cut)?;
        if sequence > cut.read.journal {
            return Err(StoreError::InvalidReference(
                "execution outside source cut".into(),
            ));
        }
        observation_execution::summary_selected(&connection, sequence, cut.read.journal)
    }
    #[cfg(any(test, feature = "test-hooks"))]
    pub fn observation_members_at(
        &self,
        cut: &crate::observation::ObservationReadCut,
        sequence: u64,
    ) -> Result<crate::observation::AttemptMemberCounts, StoreError> {
        let connection = self.lock()?;
        observation::validate(&connection, &self.conversation_id, cut)?;
        if sequence > cut.read.journal {
            return Err(StoreError::InvalidReference(
                "member outside source cut".into(),
            ));
        }
        observation_members::at_sequence(&connection, sequence)
    }
    pub fn observation_attempt_summary(
        &self,
        attempt: &AttemptId,
        through: u64,
    ) -> Result<crate::observation::AttemptExecutionSummary, StoreError> {
        let connection = self.lock()?;
        observation_execution::summary(&connection, attempt, through)
    }
    pub fn todo_observation_head(
        &self,
        cut: &crate::observation::ObservationReadCut,
    ) -> Result<Option<crate::NativeTodoObservation>, StoreError> {
        let connection = self.lock()?;
        observation::validate(&connection, &self.conversation_id, cut)?;
        observation_state::todo_head(&connection, 1, cut.ledger_through)
    }
    /// Discover a finite native source locator at the exact frozen J/L cut.
    pub fn observation_state_source(
        &self,
        domain: &str,
        cut: &crate::observation::ObservationReadCut,
    ) -> Result<Option<String>, StoreError> {
        let connection = self.lock()?;
        observation_state::source(&connection, domain, cut)
    }
    /// Finite source fields owned by current Goal, immutable canonical Todo, or Compaction J.
    pub fn observation_state_header(
        &self,
        domain: &str,
        source_id: &str,
        cut: &crate::observation::ObservationReadCut,
        path: &[String],
    ) -> Result<crate::observation::RequestObservationField, StoreError> {
        let connection = self.lock()?;
        observation_state::header(&connection, domain, source_id, cut, path)
    }
    pub fn observation_state_page(
        &self,
        domain: &str,
        source_id: &str,
        cut: &crate::observation::ObservationReadCut,
        path: &[String],
        offset: u64,
        limit: usize,
    ) -> Result<crate::observation::RequestObservationPage, StoreError> {
        let connection = self.lock()?;
        observation_state::page(&connection, domain, source_id, cut, path, offset, limit)
    }
    pub fn observation_state_value_read(
        &self,
        domain: &str,
        source_id: &str,
        cut: &crate::observation::ObservationReadCut,
        path: &[String],
        offset: u64,
        max_bytes: u32,
    ) -> Result<crate::observation::ObservationValueChunk, StoreError> {
        let connection = self.lock()?;
        observation_state::read(&connection, domain, source_id, cut, path, offset, max_bytes)
    }
    /// Native distinct actual model names, by advancing bounded ordinal.
    /// Numeric original owner selection, without loading its original identity.
    pub fn observation_models_at(
        &self,
        cut: &crate::observation::ObservationReadCut,
        sequence: u64,
        offset: u64,
        limit: usize,
    ) -> Result<crate::observation::AttemptModelNamePage, StoreError> {
        let connection = self.lock()?;
        observation::validate(&connection, &self.conversation_id, cut)?;
        if sequence > cut.read.journal {
            return Err(StoreError::InvalidReference(
                "native owner outside cut".into(),
            ));
        }
        observation_execution::models_at(&connection, sequence, cut.read.journal, offset, limit)
    }
    pub fn observation_model_read_at(
        &self,
        cut: &crate::observation::ObservationReadCut,
        sequence: u64,
        ordinal: u64,
        offset: u64,
        max_bytes: u32,
    ) -> Result<crate::observation::ObservationValueChunk, StoreError> {
        let connection = self.lock()?;
        observation::validate(&connection, &self.conversation_id, cut)?;
        if sequence > cut.read.journal {
            return Err(StoreError::InvalidReference(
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
    pub fn observation_failure_read_at(
        &self,
        cut: &crate::observation::ObservationReadCut,
        sequence: u64,
        offset: u64,
        max_bytes: u32,
    ) -> Result<crate::observation::ObservationValueChunk, StoreError> {
        let connection = self.lock()?;
        observation::validate(&connection, &self.conversation_id, cut)?;
        if sequence > cut.read.journal {
            return Err(StoreError::InvalidReference(
                "native owner outside cut".into(),
            ));
        }
        observation_execution::failure_at(&connection, sequence, offset, max_bytes)
    }
    pub fn observation_models_page(
        &self,
        attempt: &AttemptId,
        through: u64,
        offset: u64,
        limit: usize,
    ) -> Result<crate::observation::AttemptModelNamePage, StoreError> {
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
    /// Exact immutable native model name JSON-string bytes, at most two finite rows.
    pub fn observation_model_value_read(
        &self,
        attempt: &AttemptId,
        through: u64,
        ordinal: u64,
        offset: u64,
        max_bytes: u32,
    ) -> Result<crate::observation::ObservationValueChunk, StoreError> {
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
    /// Last ordinary canonical User at this request's exact native Surface cut.
    #[cfg(any(test, feature = "test-hooks"))]
    pub fn observation_request_retry_locator_at(
        &self,
        source_sequence: u64,
        through: u64,
    ) -> Result<Option<rustx_observation::content::CanonicalContentLocator>, StoreError> {
        let connection = self.lock()?;
        observation_request::validate_start(&connection, source_sequence, through)?;
        let position: Option<u64> = connection
            .query_row(
                "SELECT d.retry_position FROM request_documents d WHERE d.kind='request' AND d.wire_sequence=?1",
                [source_sequence],
                |row| row.get(0),
            )
            .map_err(|error| crate::sqlite::sqlite_error(&error, error.to_string()))?;
        Ok(position.map(|position| {
            rustx_observation::content::CanonicalContentLocator::ByLedgerPosition { position }
        }))
    }
    #[cfg(any(test, feature = "test-hooks"))]
    pub fn observation_request_retry_at(
        &self,
        source_sequence: u64,
        through: u64,
    ) -> Result<Option<MessageId>, StoreError> {
        let connection = self.lock()?;
        super::super::observation_response::retry_source(&connection, source_sequence, through)
            .map(|(_, identity)| identity)
    }
    pub fn observation_request_retry_locator(
        &self,
        request_id: &RequestId,
    ) -> Result<Option<rustx_observation::content::CanonicalContentLocator>, StoreError> {
        let connection = self.lock()?;
        let position: Option<u64> = connection
            .query_row(
                "SELECT d.retry_position FROM request_documents d WHERE d.kind='request' AND d.key=?1 AND d.scope=rustx_conversation_row()",
                [request_id.as_str()],
                |row| row.get(0),
            )
            .map_err(|error| crate::sqlite::sqlite_error(&error, error.to_string()))?;
        Ok(position.map(|position| {
            rustx_observation::content::CanonicalContentLocator::ByLedgerPosition { position }
        }))
    }
    pub fn observation_request_retry(
        &self,
        request_id: &RequestId,
    ) -> Result<Option<MessageId>, StoreError> {
        let connection = self.lock()?;
        let id: Option<String> = connection
            .query_row(
                "SELECT m.header_json->>'$.identity' FROM request_documents d LEFT JOIN conversation_entries m ON m.message_ordinal=d.retry_position
                 WHERE d.kind='request' AND d.key=?1 AND d.scope=rustx_conversation_row()",
                [request_id.as_str()],
                |row| row.get(0),
            )
            .map_err(|error| crate::sqlite::sqlite_error(&error,error.to_string()))?;
        Ok(id.map(MessageId::new))
    }
    /// Exact process count/first-position evidence, without member body reads.
    pub fn observation_member_counts(
        &self,
        message_id: &MessageId,
        through: u64,
    ) -> Result<Option<crate::observation::AttemptMemberCounts>, StoreError> {
        let connection = self.lock()?;
        let local = observation_members::message_members(&connection, message_id, through)?;
        if local.is_some() {
            return Ok(local);
        }
        super::super::forks::message_members(&connection, message_id)
    }
    /// Same-owner finite membership at the frozen original Journal cut.
    pub fn observation_attempt_members(
        &self,
        attempt: &AttemptId,
        through: u64,
    ) -> Result<crate::observation::AttemptMemberCounts, StoreError> {
        let connection = self.lock()?;
        observation_members::members(&connection, attempt, through)
    }
    pub fn observation_transcript_process(
        &self,
        cut: &crate::observation::ObservationReadCut,
        transcript: u64,
    ) -> Result<Option<crate::observation::turn::TurnProcessView>, StoreError> {
        let connection = self.lock()?;
        observation::validate(&connection, &self.conversation_id, cut)?;
        observation_members::transcript_process(&connection, cut, transcript)
    }
    pub fn observation_trace_total(&self, through: u64) -> Result<u64, StoreError> {
        let connection = self.lock()?;
        observation_statistics::trace_total(&connection, through)
    }
    /// Finite occupancy evidence at the original native reading's journal cut.
    pub fn observation_occupancy(
        &self,
        through: u64,
    ) -> Result<Option<crate::observation::occupancy::ViewContextOccupancy>, StoreError> {
        let connection = self.lock()?;
        observation_occupancy::read(&connection, through)
    }
    /// One immutable compaction or inherited reading's original model field.
    pub fn observation_occupancy_model_value_read(
        &self,
        sequence: Option<u64>,
        through: u64,
        offset: u64,
        max_bytes: u32,
    ) -> Result<crate::observation::ObservationValueChunk, StoreError> {
        let connection = self.lock()?;
        observation_occupancy::model_read(&connection, sequence, through, offset, max_bytes)
    }
    /// Native-J scalar aggregate at an exact authoritative Journal frontier.
    pub fn history_statistics(
        &self,
    ) -> Result<crate::observation::statistics::SessionStatisticsReading, StoreError> {
        self.read_transaction(|tx| {
            let (source, head) = reading::read_head(tx, &self.conversation_id)?;
            let cut = observation::from_read(source);
            let through = cut.read.journal;
            Ok(crate::observation::statistics::SessionStatisticsReading {
                conversation_id: self.conversation_id.clone(),
                occupancy: observation_occupancy::at(tx, through, head.lineage)?,
                statistics: observation_statistics::layout(tx, through, head.lineage)?.statistics(),
                read_cut: crate::observation::cut::ViewSources::history(cut),
            })
        })
    }
    pub fn observation_statistics(
        &self,
        through: u64,
    ) -> Result<crate::observation::statistics::ConversationStatistics, StoreError> {
        let connection = self.lock()?;
        observation_statistics::read(&connection, through)
    }
    /// Local child statistics and exact working intervals from same-J headers.
    pub fn observation_agent_statistics(
        &self,
        through: u64,
    ) -> Result<crate::observation::statistics::AgentStatistics, StoreError> {
        let connection = self.lock()?;
        observation_statistics::agent_read(&connection, through)
    }
    /// Mutable pending headers at one exact native mutation cut, by acceptance sequence or Followup rank.
    pub fn pending_header_page(
        &self,
        cut: &crate::reading::ConversationReadCut,
        position: crate::observation::PendingPosition,
        limit: usize,
    ) -> Result<crate::observation::PendingHeaderPage, StoreError> {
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
    /// Pure byte range over an exact still-pending `UserMessage` structural encoding.
    pub fn pending_value_read(
        &self,
        cut: &crate::reading::ConversationReadCut,
        sequence: u64,
        offset: u64,
        max_bytes: u32,
    ) -> Result<crate::observation::ObservationValueChunk, StoreError> {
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
    /// Reads the page and its response owners from one immutable transaction.
    ///
    /// # Errors
    /// Rejects stale, invalid or unavailable history.
    pub fn history_window(
        &self,
        at: &crate::reading::ConversationWindowAt,
        limit: usize,
        statistics: bool,
    ) -> Result<
        crate::observation::ObservationWindow<crate::observation::transcript::ViewTranscriptPage>,
        StoreError,
    > {
        self.read_transaction(|tx| {
            let (read, owners, head) = observation::window(tx, &self.conversation_id, at, limit)?;
            let totals = statistics && read.cut.inherited_through.get() == 0;
            let page = observation::display_page(tx, read.page, owners, totals.then_some(&head))?;
            let occupancy = if totals {
                observation_occupancy::at(tx, read.cut.read.journal, head.lineage)?
            } else {
                None
            };
            Ok(crate::observation::ObservationWindow {
                occupancy,
                cut: read.cut,
                page,
                newer_cursor: read.newer_cursor,
                target: read.target,
                target_cursor: read.target_cursor,
            })
        })
    }

    #[cfg(any(test, feature = "test-hooks"))]
    pub fn read_window_headers(
        &self,
        at: &crate::reading::ConversationWindowAt,
        limit: usize,
    ) -> Result<crate::observation::ObservationWindow, StoreError> {
        self.read_transaction(|tx| {
            observation::window(tx, &self.conversation_id, at, limit).map(|(page, _, _)| page)
        })
    }

    /// Exact native T identity assigned to this J row, without decoding event bodies.
    pub fn event_transcript_cursor_at_sequence(
        &self,
        sequence: u64,
    ) -> Result<Option<TranscriptCursor>, StoreError> {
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
    /// Latest exact bounded native Journal display headers for named semantic families.
    /// Finite same-original-J kind; authorization never parses the original body.
    pub fn observation_event_kind(
        &self,
        sequence: u64,
        through: u64,
    ) -> Result<Option<String>, StoreError> {
        let connection = self.lock()?;
        observation_event::kind(&connection, sequence, through)
    }
    pub fn observation_event_witness(
        &self,
        sequence: u64,
        through: u64,
    ) -> Result<Option<crate::observation::ObservationEventWitness>, StoreError> {
        let connection = self.lock()?;
        observation_event::journal_witness(&connection, sequence, through)
    }
    pub fn event_value_page(
        &self,
        sequence: u64,
        through: u64,
        path: &[String],
        offset: u64,
        limit: usize,
    ) -> Result<crate::observation::RequestObservationPage, StoreError> {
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
    pub fn event_value_read(
        &self,
        sequence: u64,
        through: u64,
        path: &[String],
        offset: u64,
        max_bytes: u32,
    ) -> Result<crate::observation::ObservationValueChunk, StoreError> {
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
    pub fn latest_observation_events(
        &self,
        through: u64,
        kinds: &[String],
        attempt: Option<&AttemptId>,
        limit: usize,
    ) -> Result<Vec<crate::observation::ObservationEventHeader>, StoreError> {
        let connection = self.lock()?;
        observation::latest_events(&connection, through, kinds, attempt, limit)
    }
    /// Latest foreground compaction lifecycle witness at the frozen Journal cut.
    pub fn latest_foreground_compaction(
        &self,
        through: u64,
    ) -> Result<Option<crate::observation::ObservationEventWitness>, StoreError> {
        let connection = self.lock()?;
        observation_state::latest_foreground_compaction(&connection, through)?
            .map(|sequence| {
                observation_event::witness(&connection, sequence, through)?.ok_or_else(|| {
                    StoreError::InvalidReference("missing foreground compaction witness".into())
                })
            })
            .transpose()
    }
    /// Exact bounded start mode for one operation before this Journal position.
    pub fn compaction_start_mode_before(
        &self,
        operation_id: &rustx_identity::CompactionOperationId,
        before: u64,
    ) -> Result<rustx_events::context::operation::CompactionMode, StoreError> {
        let connection = self.lock()?;
        super::super::observation_state::compaction_start_mode(&connection, operation_id, before)
    }
    /// Latest status for the two most recently admitted operations at this cut.
    pub fn latest_compaction_operations(
        &self,
        through: u64,
    ) -> Result<Vec<rustx_events::context::operation::CompactionOperationStatus>, StoreError> {
        let connection = self.lock()?;
        super::super::observation_state::latest_compaction_operations(&connection, through)
    }
    /// Exact committed call occurrence under one native Attempt and frozen read cut.
    pub fn tool_call_occurrence_at(
        &self,
        call_id: &rustx_identity::ToolCallId,
        attempt: &AttemptId,
        cut: &crate::observation::ObservationReadCut,
    ) -> Result<Option<rustx_transcript::message::types::ToolCallOccurrenceRef>, StoreError> {
        let connection = self.lock()?;
        observation::tool_occurrence(&connection, &self.conversation_id, call_id, attempt, cut)
    }
    /// Canonical occurrence associations and finite result descriptors at one native cut.
    pub fn tool_association_headers(
        &self,
        cut: &crate::observation::ObservationReadCut,
        message_id: &MessageId,
        offset: u64,
        limit: usize,
    ) -> Result<crate::observation::ToolAssociationHeaderPage, StoreError> {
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
    /// An exact native canonical descriptor seek, with no body deserialization.
    pub fn tool_association_headers_by_locator(
        &self,
        cut: &crate::observation::ObservationReadCut,
        locator: &rustx_observation::content::CanonicalContentLocator,
        offset: u64,
        limit: usize,
    ) -> Result<crate::observation::ToolAssociationHeaderPage, StoreError> {
        let connection = self.lock()?;
        observation::tools_by_locator(
            &connection,
            &self.conversation_id,
            cut,
            locator,
            offset,
            limit,
        )
        .map(|tools| tools.page)
    }
    /// Immutable canonical identity lookup from the authoritative Ledger,
    /// independent of optional display headers and body range indexes.
    pub fn ordinary_user_message(
        &self,
        locator: &rustx_observation::content::CanonicalContentLocator,
    ) -> Result<bool, StoreError> {
        let connection = self.lock()?;
        match locator {
            rustx_observation::content::CanonicalContentLocator::ByWorkflowDelivery { .. } => {
                Ok(false)
            }
            rustx_observation::content::CanonicalContentLocator::ByMessageId { message_id } => {
                ordinary_user_by_id(&connection, message_id)
            }
            rustx_observation::content::CanonicalContentLocator::ByLedgerPosition { position } => {
                connection
                    .query_row(
                        "SELECT complete_input IS NOT NULL FROM ledger_entries WHERE message_ordinal=?1",
                        [position],
                        |row| row.get(0),
                    )
                    .optional()
                    .map(|value| value.unwrap_or(false))
                    .map_err(|error| crate::sqlite::sqlite_error(&error, error.to_string()))
            }
        }
    }
    /// Read and decorate the bounded live checkpoint domains in one transaction.
    /// `through` must equal the validated native cut's Journal frontier.
    /// `retired` is consulted once the connection is owned: a caller whose
    /// result can no longer be installed gets `ObservationCutExpired` without
    /// any read.
    pub fn observation_checkpoint_head(
        &self,
        cut: &crate::observation::ObservationReadCut,
        through: u64,
        limit: usize,
        retired: &dyn Fn() -> bool,
    ) -> Result<crate::observation::CheckpointHead, StoreError> {
        self.read_checkpoint_window(cut, through, limit, retired, false)
            .map(|(head, _)| head)
    }

    pub(in crate::sqlite) fn read_checkpoint_window(
        &self,
        cut: &crate::observation::ObservationReadCut,
        through: u64,
        limit: usize,
        retired: &dyn Fn() -> bool,
        mount: bool,
    ) -> Result<
        (
            crate::observation::CheckpointHead,
            Option<crate::sqlite::mounted::Window>,
        ),
        StoreError,
    > {
        let mut connection = self.lock()?;
        if retired() {
            #[cfg(any(test, feature = "test-hooks"))]
            drop(crate::sqlite::query_work::scope("retired_checkpoint_head"));
            return Err(StoreError::ObservationCutExpired);
        }
        #[cfg(any(test, feature = "test-hooks"))]
        let _scope = crate::sqlite::query_work::scope("checkpoint_head");
        let transaction = connection
            .transaction()
            .map_err(|error| crate::sqlite::sqlite_error(&error, error.to_string()))?;
        let head = observation_checkpoint::load(
            &transaction,
            &self.conversation_id,
            cut,
            through,
            limit,
            mount,
        )?;
        transaction
            .commit()
            .map_err(|error| crate::sqlite::sqlite_error(&error, error.to_string()))?;
        Ok(head)
    }

    pub fn message_ledger_position(
        &self,
        message_id: &MessageId,
    ) -> Result<Option<u64>, StoreError> {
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
    pub fn message_header(
        &self,
        message_id: &MessageId,
    ) -> Result<Option<crate::observation::MessageHeader>, StoreError> {
        let connection = self.lock()?;
        observation::message(&connection, message_id)
    }
    /// Advancing immutable canonical content-block descriptors at the captured native cut.
    pub fn message_block_header_page(
        &self,
        cut: &crate::observation::ObservationReadCut,
        message_id: &MessageId,
        offset: u64,
        limit: usize,
    ) -> Result<crate::observation::MessageBlockHeaderPage, StoreError> {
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
    pub fn message_block_header_page_by_locator(
        &self,
        cut: &crate::observation::ObservationReadCut,
        locator: &rustx_observation::content::CanonicalContentLocator,
        offset: u64,
        limit: usize,
    ) -> Result<crate::observation::MessageBlockHeaderPage, StoreError> {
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
    pub fn observation_tool_trace_sequence(
        &self,
        cut: &crate::observation::ObservationReadCut,
        ledger_position: u64,
        block_index: rustx_transcript::message::types::ContentBlockIndex,
    ) -> Result<Option<u64>, StoreError> {
        let connection = self.lock()?;
        observation::validate(&connection, &self.conversation_id, cut)?;
        if ledger_position == 0 || ledger_position > cut.ledger_through {
            return Err(StoreError::InvalidReference(
                "tool trace source beyond captured cut".into(),
            ));
        }
        connection.query_row("SELECT te.wire_sequence FROM tool_events te CROSS JOIN entries e INDEXED BY entries_wire ON e.conversation_id=te.conversation_id AND e.wire_sequence=te.wire_sequence WHERE te.conversation_id=rustx_conversation_row() AND te.ledger=?1 AND te.block_index=?2 AND te.phase=1 AND te.wire_sequence<=?3 ORDER BY CASE e.kind_code WHEN 17 THEN 0 ELSE 1 END,te.wire_sequence DESC LIMIT 1",params![ledger_position,block_index.get(),seq_to_i64(cut.read.journal)?],|row|row.get(0)).optional().map_err(|error|crate::sqlite::sqlite_error(&error,error.to_string()))
    }
    /// Exact admitted Workflow start, without scanning unrelated Journal history.
    pub fn observation_workflow_trace_sequence(
        &self,
        cut: &crate::observation::ObservationReadCut,
        run_id: &rustx_transcript::runtime::workflow::WorkflowRunId,
    ) -> Result<Option<u64>, StoreError> {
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
    pub fn validate_history_source(
        &self,
        source: &crate::observation::ObservationReadCut,
    ) -> Result<(), StoreError> {
        self.read_transaction(|tx| observation::validate_history(tx, &self.conversation_id, source))
    }
    /// Captures only native finite metadata; never reads Surface/body JSON.
    pub fn observation_read_cut(
        &self,
    ) -> Result<crate::observation::ObservationReadCut, StoreError> {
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
    /// Canonical display headers; None selects the newest bounded tail.
    pub fn message_header_page(
        &self,
        cut: &crate::observation::ObservationReadCut,
        offset: Option<u64>,
        limit: usize,
    ) -> Result<crate::observation::MessageHeaderPage, StoreError> {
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
    /// Reads the display and any caller-selected header metadata at one checkpoint.
    ///
    /// # Errors
    /// Returns an error if the checkpoint or one of its visible sources is unavailable.
    pub fn transcript_view<T>(
        &self,
        cut: &crate::observation::ObservationReadCut,
        before: Option<TranscriptCursor>,
        limit: usize,
        metadata: impl FnOnce(&crate::observation::TranscriptHeaderPage) -> T,
    ) -> Result<(crate::observation::transcript::ViewTranscriptPage, T), StoreError> {
        self.read_transaction(|tx| {
            let proof = observation::ValidatedCut::new(tx, &self.conversation_id, cut)?;
            let (headers, evidence) = observation::transcript_at(tx, cut, before, limit)?;
            let info = metadata(&headers);
            let page = observation::display_page(tx, headers, evidence.owners, Some(&proof.head))?;
            Ok((page, info))
        })
    }

    #[cfg(any(test, feature = "test-hooks"))]
    pub fn transcript_header_page(
        &self,
        cut: &crate::observation::ObservationReadCut,
        before: Option<TranscriptCursor>,
        limit: usize,
    ) -> Result<crate::observation::TranscriptHeaderPage, StoreError> {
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
    /// Exact local execution owners of these canonical Assistant identities.
    pub fn transcript_attempts(
        &self,
        messages: &[MessageId],
        through: u64,
    ) -> Result<Vec<AttemptId>, StoreError> {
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
    /// One exact snapshot of native reading authority.
    pub fn conversation_read_cut(&self) -> Result<crate::reading::ConversationReadCut, StoreError> {
        self.read_transaction(|transaction| reading::cut(transaction, &self.conversation_id))
    }
    /// Finite original turn display headers; omitted offset selects newest page.
    pub fn observation_turns(
        &self,
        upper: Option<&crate::reading::ConversationReadCut>,
        offset: Option<u64>,
        limit: usize,
    ) -> Result<crate::observation::turn::ObservedTurnPage, StoreError> {
        self.read_transaction(|transaction| {
            observation_turn::page(transaction, &self.conversation_id, upper, offset, limit)
        })
    }
    /// Select one committed successful Tool delivery without loading its body.
    pub fn observation_file_delivery(
        &self,
        locator: &rustx_observation::content::CanonicalContentLocator,
        index: u64,
    ) -> Result<crate::observation::NativeFileDelivery, StoreError> {
        self.read_transaction(|transaction| {
            observation_delivery::selected(transaction, &self.conversation_id, locator, index)
        })
    }
    pub fn observation_deliveries(
        &self,
        cut: &crate::observation::ObservationReadCut,
        locator: &rustx_observation::content::CanonicalContentLocator,
        offset: u64,
        limit: usize,
    ) -> Result<crate::observation::delivery::ViewDeliveryHead, StoreError> {
        observation_delivery::validate_locator(locator)?;
        self.read_at_cut(cut, |transaction| {
            observation_delivery::page(transaction, cut, locator, offset, limit)
        })
    }
    pub fn observation_delivery_read(
        &self,
        cut: &crate::observation::ObservationReadCut,
        locator: &rustx_observation::content::CanonicalContentLocator,
        index: u64,
        offset: u64,
        max_bytes: u32,
    ) -> Result<crate::observation::ObservationValueChunk, StoreError> {
        observation_delivery::validate_locator(locator)?;
        self.read_at_cut(cut, |transaction| {
            observation_delivery::read(transaction, cut, locator, index, offset, max_bytes)
        })
    }
    pub fn conversation_turns(
        &self,
        offset: usize,
        limit: usize,
    ) -> Result<crate::reading::ConversationTurnPage, StoreError> {
        self.read_transaction(|transaction| {
            reading::turns(transaction, &self.conversation_id, offset, limit)
        })
    }
    /// The newest transcript page, or the page before a boundary, at the current cut.
    pub fn conversation_window(
        &self,
        at: &crate::reading::ConversationWindowAt,
        limit: usize,
    ) -> Result<crate::reading::DurableConversationWindow, StoreError> {
        self.read_transaction(|transaction| {
            reading::window(transaction, &self.conversation_id, at, limit)
        })
    }
    /// Finite same-transaction Goal display view, derived from the one Goal document.
    pub fn goal_observation_view(&self) -> Result<rustx_observation::goal::ViewGoal, StoreError> {
        let connection = self.lock()?;
        let current = super::super::inbox::read_goal(&connection, &self.conversation_id)?;
        Ok(rustx_observation::goal::ViewGoal::from_native(
            current.as_ref(),
        ))
    }
    /// Finite original activation view; never hydrates checkpoint candidate bodies.
    pub fn observation_projection_head(
        &self,
        through: u64,
    ) -> Result<Option<crate::observation::head::LiveProjectionHeadView>, StoreError> {
        self.read_transaction(|transaction| observation_projection::read(transaction, through))
    }
    /// Finite immutable display evidence for one exact activation.
    pub fn observation_projection_activation(
        &self,
        activation: rustx_model::context::checkpoint::ProjectionActivationId,
    ) -> Result<crate::observation::head::LiveProjectionHeadView, StoreError> {
        let connection = self.lock()?;
        observation_projection::read_id(&connection, activation.0, true)
    }
    /// Latest byte descriptor from a retained source, without loading its body.
    /// Exact committed frame/immutable revision evidence, never the latest staged head.
    /// Reads a native P-indexed block page at an explicitly observed release revision.
    pub fn live_block_header_page(
        &self,
        source: &rustx_observation::content::ContentSource,
        through_revision: u64,
        offset: u64,
        limit: usize,
    ) -> Result<rustx_observation::content::LiveBlockHeaderPage, StoreError> {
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
    pub fn live_tool_header_page(
        &self,
        source: &rustx_observation::content::ContentSource,
        through_revision: u64,
        offset: u64,
        limit: usize,
    ) -> Result<rustx_observation::content::LiveBlockHeaderPage, StoreError> {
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
    pub fn content_descriptor_at(
        &self,
        source: &rustx_observation::content::ContentSource,
        representation: rustx_observation::content::ContentRepresentation,
        revision: u64,
    ) -> Result<Option<rustx_observation::content::ContentRef>, StoreError> {
        if matches!(
            source,
            rustx_observation::content::ContentSource::LivePublicationPrefix { .. }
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
    pub fn content_descriptor(
        &self,
        source: &rustx_observation::content::ContentSource,
        representation: rustx_observation::content::ContentRepresentation,
    ) -> Result<Option<rustx_observation::content::ContentRef>, StoreError> {
        if matches!(
            source,
            rustx_observation::content::ContentSource::LivePublicationPrefix { .. }
        ) {
            return self.read_live_content(source, |content, start| {
                content.descriptor(&self.conversation_id, start, source, representation, None)
            });
        }
        self.read_transaction(|conn| {
            content::descriptor(conn, &self.conversation_id, source, representation)
        })
    }
    pub fn content_read_at(
        &self,
        reference: &rustx_observation::content::ContentRef,
        cut: &crate::observation::ObservationReadCut,
        offset: u64,
        max_bytes: u32,
    ) -> Result<rustx_observation::content::ContentChunk, StoreError> {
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
    /// Pure bounded physical range read. Target authorization belongs to the caller.
    pub fn content_read(
        &self,
        reference: &rustx_observation::content::ContentRef,
        offset: u64,
        max_bytes: u32,
    ) -> Result<rustx_observation::content::ContentChunk, StoreError> {
        if matches!(
            reference.source,
            rustx_observation::content::ContentSource::LivePublicationPrefix { .. }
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
) -> Result<Option<String>, StoreError> {
    match source {
        crate::observation::ResponseIdentitySource::Attempt { sequence } => {
            if *sequence > cut.read.journal {
                return Err(StoreError::InvalidReference(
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
                    "SELECT m.message_id FROM request_documents d JOIN conversation_entries m ON m.message_ordinal=d.retry_position
                     WHERE d.scope=rustx_conversation_row() AND d.kind='request' AND d.wire_sequence=?1", [sequence], |row| row.get(0),
                ).optional().map(Option::flatten).map_err(|error| crate::sqlite::sqlite_error(&error, error.to_string()))
            } else {
                let sequence = summary
                    .closing_identity_sequence
                    .ok_or_else(|| storage("response closing identity unavailable"))?;
                let event = super::super::journal::find_event_at_sequence(connection, sequence)?;
                Ok(event.and_then(|event| match event.event {
                    rustx_events::types::RuntimeEvent::AssistantMessageCommitted {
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
                let locator = rustx_observation::content::CanonicalContentLocator::ByMessageId {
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
                    "SELECT EXISTS(SELECT 1 FROM documents WHERE kind='response_provenance' AND scope=rustx_conversation_row() AND provenance_ordinal=?1 AND closing_ledger_position<=?2)",
                    params![ordinal,cut.ledger_through],
                    |row| row.get(0),
                )
                .map_err(|error| crate::sqlite::sqlite_error(&error,error.to_string()))?;
            if !exists {
                return Err(StoreError::InvalidReference(
                    "inherited response identity unavailable".into(),
                ));
            }
            let path = match field {
                0 => "$.closing_message_id",
                1 => "$.retry_message_id",
                _ => "$.origin.closing_message_id",
            };
            connection.query_row_cached(
                "SELECT json_extract(provenance_payload,?2) FROM documents WHERE kind='response_provenance' AND scope=rustx_conversation_row() AND provenance_ordinal=?1", params![ordinal, path], |row| row.get(0),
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
