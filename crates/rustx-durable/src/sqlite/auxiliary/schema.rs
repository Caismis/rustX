//! Auxiliary audit tables, indexes, and their creation.

use super::{Connection, ConversationStoreError};

pub const AUXILIARY_SCHEMA: &str = r"
CREATE UNIQUE INDEX IF NOT EXISTS entries_journal_auxiliary_submission_idx
    ON entries(conversation_id,json_extract(event_json,'$.event.business_source.identity.correlation'))
    WHERE event_kind='auxiliary_call_started'
      AND json_extract(event_json,'$.event.business_source.kind')='submission';

CREATE INDEX IF NOT EXISTS entries_journal_auxiliary_call_id_kind_idx
    ON entries(conversation_id,event_call_id,
              event_kind, wire_sequence)
    WHERE event_call_id IS NOT NULL;
CREATE INDEX IF NOT EXISTS entries_journal_auxiliary_audit_idx
    ON entries(conversation_id,wire_sequence)
    WHERE (
        event_kind IN
            ('model_request_started','model_request_completed','model_request_failed')
        AND event_owner_kind='auxiliary'
    )
    OR event_kind IN
        ('auxiliary_call_started','auxiliary_call_settled','auxiliary_retry_scheduled');
";

pub const AUXILIARY_SEQUENCE_ENCODING_DIGITS_MAX: usize = 20;

pub fn create_schema(connection: &Connection) -> Result<(), ConversationStoreError> {
    connection.execute_batch(AUXILIARY_SCHEMA).map_err(|error| {
        crate::sqlite::sqlite_error(&error, format!("create auxiliary owner schema: {error}"))
    })
}
