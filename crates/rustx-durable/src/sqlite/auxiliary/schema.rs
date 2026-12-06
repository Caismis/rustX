//! Auxiliary audit tables, indexes, and their creation.

use super::{Connection, ConversationStoreError};

pub const AUXILIARY_SCHEMA: &str = concat!(
    "CREATE INDEX IF NOT EXISTS events_primary_trace_kind_idx ON events",
    crate::sql!("observation_kind"),
    " WHERE observation_trace_fact_required=1;",
    r"
CREATE UNIQUE INDEX IF NOT EXISTS events_auxiliary_submission_idx
    ON events(json_extract(event_json,'$.event.business_source.identity.correlation'))
    WHERE event_kind='auxiliary_call_started'
      AND json_extract(event_json,'$.event.business_source.kind')='submission';

CREATE TABLE IF NOT EXISTS auxiliary_audit_facts (
    sequence INTEGER PRIMARY KEY REFERENCES events(sequence),
    audit_offset INTEGER NOT NULL CHECK(audit_offset >= 1),
    kind TEXT NOT NULL CHECK(kind IN (
        'call_started','request_started','request_settled','call_settled','retry_scheduled'
    )),
    call_id TEXT NOT NULL,
    request_id TEXT
        CHECK(request_id IS NULL OR length(CAST(request_id AS BLOB)) BETWEEN 1 AND 512),
    ordinal INTEGER,
    CHECK(
        (kind IN ('call_started','call_settled')
         AND request_id IS NULL AND ordinal IS NULL)
        OR
        (kind IN ('request_started','request_settled','retry_scheduled')
         AND request_id IS NOT NULL
         AND ordinal IS NOT NULL
         AND ordinal BETWEEN 0 AND 4294967295)
    )
);

CREATE UNIQUE INDEX IF NOT EXISTS auxiliary_audit_offset_idx
    ON auxiliary_audit_facts(audit_offset);
CREATE INDEX IF NOT EXISTS auxiliary_audit_call_idx
    ON auxiliary_audit_facts(call_id,sequence);
CREATE INDEX IF NOT EXISTS events_auxiliary_call_id_kind_idx
    ON events(event_call_id,
              event_kind)
    WHERE event_call_id IS NOT NULL;
CREATE INDEX IF NOT EXISTS events_auxiliary_fact_type_idx
    ON events(event_kind)
    WHERE (
        event_kind IN
            ('model_request_started','model_request_completed','model_request_failed')
        AND event_owner_kind='auxiliary'
    )
    OR event_kind IN
        ('auxiliary_call_started','auxiliary_call_settled','auxiliary_retry_scheduled');
"
);

pub const AUXILIARY_SEQUENCE_ENCODING_DIGITS_MAX: usize = 20;

pub fn create_schema(connection: &Connection) -> Result<(), ConversationStoreError> {
    connection.execute_batch(AUXILIARY_SCHEMA).map_err(|error| {
        crate::sqlite::sqlite_error(&error, format!("create auxiliary owner schema: {error}"))
    })
}
