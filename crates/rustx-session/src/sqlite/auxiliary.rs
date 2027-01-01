//! SQLite owner of the auxiliary Call/request domain: schema, validation,
//! index writes, commits, confirmations, and bounded audit reads. Every
//! helper runs inside the transaction its caller opened; this module root
//! names the shared vocabulary its children use.

use std::collections::BTreeSet;

use chrono::{DateTime, Utc};
use rusqlite::{Connection, OptionalExtension, Transaction, params};

use crate::StoreError;
use crate::auxiliary::{
    AuxiliaryCallStartCommit, AuxiliaryRequestStartCommit, AuxiliarySettlementCommit,
    AuxiliaryWriteFailure, call_settled_event_id, request_terminal_event_id,
};
use crate::context_resources::ResourceLimits;
use rustx_events::types::{RuntimeEvent, RuntimeEventEnvelope};
use rustx_identity::{
    AuxiliaryCallId, CompactionOperationId, ConversationId, EventId, MessageId, RequestId,
};
use rustx_model::auxiliary::{
    AUXILIARY_AUDIT_PAGE_LIMIT_MAX, AUXILIARY_AUDIT_RECORD_ENCODED_MAX,
    AUXILIARY_CALL_START_ENCODED_MAX, AUXILIARY_INPUT_MESSAGE_REF_LIMIT_MAX,
    AUXILIARY_REQUEST_ID_BYTES_MAX, AUXILIARY_REQUEST_MODEL_BYTES_MAX,
    AUXILIARY_REQUEST_START_ENCODED_MAX, AUXILIARY_TERMINAL_ENVELOPE_ENCODED_MAX,
    AuxiliaryAuditCut, AuxiliaryAuditFact, AuxiliaryAuditPage, AuxiliaryAuditRecord,
    AuxiliaryBusinessSource, AuxiliaryCallAudit, AuxiliaryCallOutcome, AuxiliaryCallStart,
    AuxiliaryCommitConfirmation, AuxiliaryCommitDisposition, AuxiliaryFinishReason,
    AuxiliaryInputEvidence, AuxiliaryObservedProviderTerminal, AuxiliaryRequestAudit,
    AuxiliaryRequestEvidence, AuxiliaryRequestStart, AuxiliaryRequestTerminal,
    AuxiliaryUsageCompleteness,
};
use rustx_model::generation_evidence::GenerationEvidence;
use rustx_model::snapshot::ModelRequestOwner;
use rustx_model::types::ModelUsage;

use super::journal::persist_event_tx;
use super::{Session, decode, journal_prefix, seq_to_i64, sequence_from_i64, storage};

mod authority;
mod commit;
mod confirm;
mod index;
mod read;
pub(super) mod retry;
pub(super) mod rows;
mod schema;
mod sources;
pub(super) mod title;
mod validation;

use commit::settlement_ids;
pub(super) use read::call_audit_at_tx;
use read::{
    audit_fact_bytes, audit_record_bytes, has_call_journal_fact_tx, has_call_settlement_journal_tx,
    has_request_terminal_journal_tx, request_audit_at_tx,
};
use rows::{
    RequestRow, audit_fact_row, call_row_query, call_row_tx, event_at_connection,
    next_request_ordinal_tx, open_request_query, owner_row_query, owner_row_tx, request_row_query,
    request_row_tx, request_snapshot_exists, request_snapshot_started_sequence, require_audit_fact,
    validate_owner_row_tx, validate_request_terminal_for_row,
};
use schema::AUXILIARY_SEQUENCE_ENCODING_DIGITS_MAX;
use validation::{
    bounded_encoded_len, call_outcome_for_terminal, call_start_matches, call_started_event_id,
    request_start_matches, request_started_event_id, same_terminal_envelope, terminal_kind,
    validate_call_start_input, validate_request_evidence, validate_request_start_coordinates,
    validate_request_start_input, validate_settlement_pair, validate_terminal_envelope_shape,
};

pub use authority::{
    validate_call_event_tx, validate_request_start_event_tx, validate_request_terminal_event_tx,
};
pub use index::{index_event_tx, load_request_owner_tx};
#[cfg(any(test, feature = "test-hooks"))]
pub use read::install_after_request_row_read_hook;
pub use retry::validate_retry_event_tx;
pub use schema::create_schema;

impl Session {
    /// Publish immutable Summary source pages in the same transaction as `CallStart`.
    pub fn commit_auxiliary_call_start_with_sources(
        &self,
        start: &AuxiliaryCallStart,
        ranges: std::sync::Arc<[rustx_model::auxiliary::AuxiliarySourceRange]>,
        timestamp: DateTime<Utc>,
    ) -> Result<AuxiliaryCallStartCommit, AuxiliaryWriteFailure> {
        self.commit_auxiliary_call_start_bound(start, timestamp, None, ranges)
    }

    /// Atomically binds a native Title source while committing its first Call.
    pub fn commit_auxiliary_title_call_start(
        &self,
        start: &AuxiliaryCallStart,
        source: &crate::auxiliary::AuxiliaryTitleSourceBinding,
        timestamp: DateTime<Utc>,
    ) -> Result<AuxiliaryCallStartCommit, AuxiliaryWriteFailure> {
        self.commit_auxiliary_call_start_bound(
            start,
            timestamp,
            Some(source),
            std::sync::Arc::default(),
        )
    }
}

#[cfg(test)]
mod tests;

#[cfg(any(test, feature = "test-hooks"))]
pub use read::install_lookup_hook;
