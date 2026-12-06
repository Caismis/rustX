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

CREATE INDEX IF NOT EXISTS events_auxiliary_call_id_kind_idx
    ON events(event_call_id,
              event_kind)
    WHERE event_call_id IS NOT NULL;
CREATE INDEX IF NOT EXISTS events_auxiliary_audit_idx
    ON events(sequence)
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
