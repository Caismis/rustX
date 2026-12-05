//! Auxiliary audit tables, indexes, and their creation.

use super::{Connection, ConversationStoreError};

pub const AUXILIARY_SCHEMA: &str = concat!(
    "CREATE INDEX IF NOT EXISTS events_primary_trace_kind_idx ON events",
    crate::sql!("observation_kind"),
    " WHERE observation_trace_fact_required=1;",
    r"
CREATE TABLE IF NOT EXISTS request_owners (
    request_id TEXT NOT NULL UNIQUE
        CHECK(length(CAST(request_id AS BLOB)) >= 1),
    owner_kind TEXT NOT NULL CHECK(owner_kind IN ('agent','auxiliary')),
    attempt_id TEXT,
    turn_id TEXT,
    retry_number INTEGER,
    call_id TEXT REFERENCES auxiliary_calls(call_id),
    auxiliary_ordinal INTEGER,
    start_sequence INTEGER PRIMARY KEY REFERENCES events(sequence) DEFERRABLE INITIALLY DEFERRED,
    terminal_sequence INTEGER REFERENCES events(sequence),
    terminal_kind TEXT CHECK(terminal_kind IN ('completed','failed')),
    CHECK(owner_kind='agent'
          OR length(CAST(request_id AS BLOB)) <= 512),
    CHECK(
        (owner_kind='agent'
         AND attempt_id IS NOT NULL AND turn_id IS NOT NULL
         AND retry_number IS NOT NULL
         AND retry_number BETWEEN 0 AND 4294967295
         AND call_id IS NULL AND auxiliary_ordinal IS NULL)
        OR
        (owner_kind='auxiliary'
         AND attempt_id IS NULL AND turn_id IS NULL AND retry_number IS NULL
         AND call_id IS NOT NULL
         AND auxiliary_ordinal IS NOT NULL
         AND auxiliary_ordinal BETWEEN 0 AND 2)
    ),
    CHECK((terminal_sequence IS NULL) = (terminal_kind IS NULL))
);

CREATE UNIQUE INDEX IF NOT EXISTS events_auxiliary_submission_idx
    ON events(json_extract(event_json,'$.event.business_source.identity.correlation'))
    WHERE event_kind='auxiliary_call_started'
      AND json_extract(event_json,'$.event.business_source.kind')='submission';

CREATE TABLE IF NOT EXISTS auxiliary_calls (
    call_id TEXT NOT NULL UNIQUE
        CHECK(length(CAST(call_id AS BLOB)) BETWEEN 1 AND 64),
    started_sequence INTEGER PRIMARY KEY REFERENCES events(sequence),
    settled_sequence INTEGER REFERENCES events(sequence),
    outcome TEXT CHECK(outcome IN ('completed','failed','cancelled')),
    CHECK((settled_sequence IS NULL) = (outcome IS NULL))
);

CREATE TABLE IF NOT EXISTS auxiliary_requests (
    call_id TEXT NOT NULL REFERENCES auxiliary_calls(call_id),
    ordinal INTEGER NOT NULL CHECK(ordinal BETWEEN 0 AND 2),
    request_id TEXT NOT NULL UNIQUE
        CHECK(length(CAST(request_id AS BLOB)) BETWEEN 1 AND 512),
    model TEXT NOT NULL CHECK(length(CAST(model AS BLOB)) BETWEEN 1 AND 512),
    invocation_json TEXT NOT NULL CHECK(json_valid(invocation_json) AND length(CAST(invocation_json AS BLOB)) <= 2048),
    started_sequence INTEGER PRIMARY KEY REFERENCES events(sequence),
    terminal_sequence INTEGER REFERENCES events(sequence),
    terminal_kind TEXT CHECK(terminal_kind IN ('completed','failed')),
    UNIQUE(call_id,ordinal),
    CHECK((terminal_sequence IS NULL) = (terminal_kind IS NULL))
);

CREATE UNIQUE INDEX IF NOT EXISTS auxiliary_requests_open_idx
    ON auxiliary_requests(call_id) WHERE terminal_sequence IS NULL;
CREATE INDEX IF NOT EXISTS auxiliary_requests_terminal_idx
    ON auxiliary_requests(call_id,terminal_sequence);

CREATE TABLE IF NOT EXISTS auxiliary_retries (
    request_id TEXT NOT NULL UNIQUE REFERENCES auxiliary_requests(request_id),
    call_id TEXT NOT NULL REFERENCES auxiliary_calls(call_id),
    next_ordinal INTEGER NOT NULL CHECK(next_ordinal BETWEEN 1 AND 2),
    sequence INTEGER PRIMARY KEY REFERENCES events(sequence),
    UNIQUE(call_id,next_ordinal)
);
CREATE TABLE IF NOT EXISTS auxiliary_title_calls (
    call_sequence INTEGER PRIMARY KEY REFERENCES auxiliary_calls(started_sequence),
    ledger_position INTEGER NOT NULL REFERENCES message_ledger(position)
);
CREATE INDEX IF NOT EXISTS auxiliary_title_calls_source_idx ON auxiliary_title_calls(ledger_position,call_sequence);
CREATE TABLE IF NOT EXISTS auxiliary_title_sources (
    ledger_position INTEGER PRIMARY KEY REFERENCES message_ledger(position),
    call_sequence INTEGER UNIQUE REFERENCES auxiliary_calls(started_sequence),
    consumed INTEGER NOT NULL CHECK(consumed IN (0,1))
);
CREATE TABLE IF NOT EXISTS auxiliary_audit_facts (
    sequence INTEGER PRIMARY KEY REFERENCES events(sequence),
    audit_offset INTEGER NOT NULL CHECK(audit_offset >= 1),
    kind TEXT NOT NULL CHECK(kind IN (
        'call_started','request_started','request_settled','call_settled','retry_scheduled'
    )),
    call_id TEXT NOT NULL REFERENCES auxiliary_calls(call_id),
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
CREATE UNIQUE INDEX IF NOT EXISTS request_owners_terminal_idx
    ON request_owners(terminal_sequence) WHERE terminal_sequence IS NOT NULL;
CREATE UNIQUE INDEX IF NOT EXISTS auxiliary_calls_terminal_idx
    ON auxiliary_calls(settled_sequence) WHERE settled_sequence IS NOT NULL;
CREATE UNIQUE INDEX IF NOT EXISTS auxiliary_requests_outcome_idx
    ON auxiliary_requests(terminal_sequence) WHERE terminal_sequence IS NOT NULL;
CREATE INDEX IF NOT EXISTS request_owners_source_idx
    ON request_owners(owner_kind,call_id,auxiliary_ordinal)
    WHERE owner_kind='auxiliary';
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
