//! The record tables and their indexes (Session Format 6).
//!
//! Executed inside `create_schema`'s single birth transaction. `entries` holds
//! zero generated columns and zero JSON index predicates; cold/entity-scoped
//! indexes live in compact `WITHOUT ROWID` side tables written only when needed.

pub(crate) mod journal;

macro_rules! promotion_position {
    () => {
        "coalesce(json_extract(record, '$.promoted_after'), inbound_sequence)"
    };
}
pub(crate) use promotion_position;

macro_rules! promotion_order {
    () => {
        concat!(
            $crate::records::sql::promotion_position!(),
            ", json_extract(record, '$.promotion_revision'), inbound_sequence"
        )
    };
}
pub(crate) use promotion_order;

pub const SCHEMA: &str = concat!("
CREATE TABLE IF NOT EXISTS request_images (
    digest TEXT PRIMARY KEY CHECK(length(digest)=64),
    json_bytes INTEGER NOT NULL CHECK(json_bytes BETWEEN 2*length(png)+1 AND 4*length(png)+1),
    png BLOB NOT NULL CHECK(length(png) BETWEEN 1 AND 262144)
) STRICT, WITHOUT ROWID;

CREATE TABLE IF NOT EXISTS conversations (
    id                    INTEGER PRIMARY KEY,
    owner_conversation_id INTEGER REFERENCES conversations(id),
    owner_task_id         INTEGER,
    parent_id             INTEGER REFERENCES conversations(id),
    parent_through        INTEGER CHECK(parent_through >= 0),
    retired_at            INTEGER,
    attempt_ordinal       INTEGER,
    subagent_ordinal      INTEGER NOT NULL DEFAULT 0,
    active_attempt        TEXT,
    active_since          INTEGER,
    closed_turn           INTEGER NOT NULL DEFAULT 0,
    last_closed_start     INTEGER NOT NULL DEFAULT 0,
    turn_ordinal          INTEGER NOT NULL DEFAULT 0,
    branch_turn_rank      INTEGER NOT NULL DEFAULT 0,
    branch_excluded       INTEGER NOT NULL DEFAULT 0,
    branch_rank_start     INTEGER,
    inbound_seq           INTEGER NOT NULL DEFAULT 0,
    event_seq             INTEGER NOT NULL DEFAULT 0,
    trace_total           INTEGER NOT NULL DEFAULT 0,
    transcript            INTEGER NOT NULL DEFAULT 0,
    transcript_count      INTEGER NOT NULL DEFAULT 0,
    pending_count         INTEGER NOT NULL DEFAULT 0,
    mutation              INTEGER NOT NULL DEFAULT 0,
    surface_revision      INTEGER NOT NULL DEFAULT 0,
    primary_request       TEXT,
    task                  TEXT,
    interrupted_runs      INTEGER NOT NULL DEFAULT 0,
    stop_boundary         TEXT,
    record                TEXT NOT NULL CHECK(json_valid(record)),
    key                   TEXT NOT NULL UNIQUE,
    CHECK((parent_id IS NULL) = (parent_through IS NULL)),
    CHECK(parent_id IS NULL OR parent_id < id),
    UNIQUE(id,key)
) STRICT;

CREATE TABLE IF NOT EXISTS entries (
    id                             INTEGER PRIMARY KEY CHECK(id > 0),
    conversation_id                INTEGER NOT NULL DEFAULT (rustx_conversation_row()),
    context                        INTEGER NOT NULL CHECK(context BETWEEN 0 AND 3),
    kind                           TEXT    NOT NULL,
    head                           INTEGER,
    at                             INTEGER NOT NULL,
    wire_sequence                  INTEGER CHECK(wire_sequence > 0),
    kind_code                      INTEGER,
    attempt_num                    INTEGER,
    turn_num                       INTEGER,
    message_ordinal                INTEGER,
    message_object                 INTEGER NOT NULL DEFAULT 0,
    message_role                   INTEGER,
    tool_result_position           INTEGER,
    header_journal                 INTEGER NOT NULL DEFAULT 0,
    transcript_rank                INTEGER,
    ordinary_human                 INTEGER NOT NULL DEFAULT 0 CHECK(ordinary_human BETWEEN 0 AND 1),
    complete_input                 INTEGER CHECK(complete_input BETWEEN 0 AND 1),
    todo_publication               INTEGER NOT NULL DEFAULT 0 CHECK(todo_publication BETWEEN 0 AND 1),
    oversized_attempt_bytes        INTEGER CHECK(oversized_attempt_bytes>512),
    observation_assistant_ledger   INTEGER,
    trace_anchor_total             INTEGER CHECK(trace_anchor_total IS NULL OR trace_anchor_total > 0),
    wire_conversation_id           TEXT,
    event_id                       TEXT,
    attempt_id                     TEXT,
    turn_id                        TEXT,
    event_timestamp                TEXT,
    message_id                     TEXT,
    producing_request_id           TEXT,
    transcript_kind                TEXT,
    input_text                     TEXT    CHECK(input_text IS NULL OR length(CAST(input_text AS BLOB))<=4096),
    observation_membership_digest  BLOB    CHECK(observation_membership_digest IS NULL OR length(observation_membership_digest)=32),
    observation_membership_witness BLOB    CHECK(observation_membership_witness IS NULL OR length(observation_membership_witness)=32),
    observation_identity_digest    BLOB    CHECK(observation_identity_digest IS NULL OR length(observation_identity_digest)=32),
    header_json                    BLOB    CHECK(header_json IS NULL OR length(header_json)<=16384),
    tool_result_json               BLOB    CHECK(tool_result_json IS NULL OR length(tool_result_json)<=16384),
    observation_witness            BLOB    CHECK(observation_witness IS NULL OR length(observation_witness)<=49152),
    record                         TEXT    CHECK(json_valid(record)),
    event_json                     TEXT,
    CHECK((context = 3) = (head IS NOT NULL)),
    CHECK((wire_sequence IS NULL) = (event_json IS NULL)),
    CHECK(wire_sequence IS NULL OR event_timestamp IS NOT NULL),
    CHECK(record IS NOT NULL OR event_json IS NOT NULL),
    FOREIGN KEY(conversation_id) REFERENCES conversations(id),
    FOREIGN KEY(conversation_id,wire_conversation_id) REFERENCES conversations(id,key)
) STRICT;
CREATE INDEX IF NOT EXISTS entries_by_conversation ON entries(conversation_id, id DESC);
CREATE UNIQUE INDEX IF NOT EXISTS entries_wire ON entries(conversation_id, wire_sequence)
    WHERE wire_sequence IS NOT NULL;
CREATE UNIQUE INDEX IF NOT EXISTS entries_message_ordinal ON entries(conversation_id, message_ordinal)
    WHERE message_ordinal IS NOT NULL;
CREATE UNIQUE INDEX IF NOT EXISTS entries_message_id ON entries(conversation_id, message_id)
    WHERE message_id IS NOT NULL;
CREATE UNIQUE INDEX IF NOT EXISTS entries_producing_request_idx ON entries(conversation_id, producing_request_id)
    WHERE producing_request_id IS NOT NULL;
CREATE INDEX IF NOT EXISTS entries_kind ON entries(conversation_id, kind_code, wire_sequence)
    WHERE kind_code IS NOT NULL;
CREATE INDEX IF NOT EXISTS entries_attempt_seq ON entries(conversation_id, attempt_num, wire_sequence, kind_code)
    WHERE attempt_num IS NOT NULL;
CREATE INDEX IF NOT EXISTS entries_visible_transcript ON entries(conversation_id, id)
    WHERE transcript_kind IS NOT NULL;
CREATE INDEX IF NOT EXISTS entries_transcript_position_idx ON entries(conversation_id, message_ordinal)
    WHERE transcript_kind='message';
CREATE INDEX IF NOT EXISTS entries_trace_anchors ON entries(conversation_id, wire_sequence, trace_anchor_total)
    WHERE trace_anchor_total IS NOT NULL;

CREATE VIEW IF NOT EXISTS conversation_entries AS
    SELECT e.id AS position,
           coalesce(e.wire_conversation_id, rustx_conversation()) AS wire_conversation_id,
           e.*
    FROM entries e WHERE e.conversation_id=rustx_conversation_row();
CREATE VIEW IF NOT EXISTS ledger_entries AS SELECT * FROM conversation_entries;
CREATE VIEW IF NOT EXISTS ledger_message_headers AS
    SELECT message_ordinal, header_json, record FROM entries INDEXED BY entries_message_ordinal
    WHERE conversation_id=rustx_conversation_row();
CREATE VIEW IF NOT EXISTS visible_transcript AS
    SELECT e.id AS position, e.message_ordinal AS ledger_position, e.header_json, e.record,
           CASE WHEN e.message_ordinal IS NOT NULL THEN e.header_journal ELSE coalesce(e.wire_sequence,0) END AS journal_position,
           e.transcript_kind AS native_reference_kind,
           coalesce(e.message_id, e.event_id,
                    CASE WHEN e.wire_sequence IS NOT NULL
                         THEN coalesce(e.wire_conversation_id, rustx_conversation()) || '-event-' || e.wire_sequence END,
                    e.record->>'$.provenance_id') AS native_reference_id,
           e.transcript_rank,
           CASE WHEN e.attempt_id IS NOT NULL THEN e.attempt_id
                WHEN e.attempt_num IS NOT NULL
                THEN coalesce(e.wire_conversation_id, rustx_conversation()) || '-attempt-' || e.attempt_num END AS attempt_id
    FROM entries e INDEXED BY entries_visible_transcript
    WHERE e.conversation_id=rustx_conversation_row() AND e.transcript_kind IS NOT NULL;
CREATE VIEW IF NOT EXISTS canonical_messages AS
    SELECT m.*,
        CASE WHEN m.tool_result_position IS NULL THEN m.record->>'$.message' ELSE (
            SELECT json_set(m.record->>'$.message','$.result',e.event_json->'$.result')
            FROM entries e
            WHERE e.conversation_id=m.conversation_id AND e.id=m.tool_result_position
              AND e.kind_code=14
              AND json_type(e.event_json,'$.result')='object'
              AND rustx_content_digest(e.event_json->'$.result')=m.record->>'$.tool_result.digest'
        ) END AS resolved_message_json
    FROM conversation_entries m WHERE m.message_ordinal IS NOT NULL;

CREATE TABLE IF NOT EXISTS submissions (
    id              INTEGER PRIMARY KEY,
    conversation_id INTEGER NOT NULL REFERENCES conversations(id),
    inbound_sequence INTEGER CHECK(inbound_sequence > 0),
    channel         TEXT    NOT NULL,
    correlation     TEXT,
    status          TEXT    NOT NULL CHECK(status IN ('queued', 'adopted', 'removed', 'done')),
    record          TEXT    NOT NULL CHECK(json_valid(record)),
    CHECK((channel = 'inbound') = (inbound_sequence IS NOT NULL))
) STRICT;
CREATE INDEX IF NOT EXISTS queued_hooks ON submissions(conversation_id,id) WHERE channel='hook' AND status='queued';
CREATE UNIQUE INDEX IF NOT EXISTS submissions_by_correlation
    ON submissions(conversation_id, channel, correlation) WHERE correlation IS NOT NULL;
CREATE UNIQUE INDEX IF NOT EXISTS submissions_queued
    ON submissions(conversation_id, inbound_sequence) WHERE channel = 'inbound' AND status = 'queued';
CREATE INDEX IF NOT EXISTS submissions_followups
    ON submissions(conversation_id, ", promotion_order!(), ")
    WHERE channel = 'inbound' AND status = 'queued' AND record->>'$.kind'='queued_message';
CREATE UNIQUE INDEX IF NOT EXISTS inbound_submission_message
    ON submissions(conversation_id, json_extract(record, '$.id'))
    WHERE channel = 'inbound' AND (status = 'queued' OR correlation IS NOT NULL);

CREATE TABLE IF NOT EXISTS checkpoint_pages (
    scope INTEGER NOT NULL REFERENCES conversations(id) ON DELETE CASCADE,
    key TEXT NOT NULL,
    seq INTEGER NOT NULL,
    data BLOB NOT NULL,
    PRIMARY KEY (scope, key, seq)
) STRICT, WITHOUT ROWID;

CREATE TABLE IF NOT EXISTS content_pages (
    scope INTEGER NOT NULL REFERENCES conversations(id) ON DELETE CASCADE,
    key TEXT NOT NULL,
    seq INTEGER NOT NULL,
    total_bytes INTEGER,
    data BLOB NOT NULL,
    digest BLOB NOT NULL,
    PRIMARY KEY (scope, key, seq)
) STRICT, WITHOUT ROWID;

CREATE TABLE IF NOT EXISTS output_chunks (
    conversation_id INTEGER NOT NULL REFERENCES conversations(id) ON DELETE CASCADE,
    stream TEXT NOT NULL,
    first_frame INTEGER NOT NULL,
    generation TEXT,
    frames TEXT NOT NULL,
    PRIMARY KEY (conversation_id, stream, first_frame)
) STRICT, WITHOUT ROWID;

CREATE TABLE IF NOT EXISTS session_records (
    kind TEXT NOT NULL,
    key TEXT NOT NULL,
    record TEXT NOT NULL CHECK(json_valid(record)),
    PRIMARY KEY (kind, key)
) STRICT, WITHOUT ROWID;

CREATE TABLE IF NOT EXISTS tasks (
    id              INTEGER PRIMARY KEY,
    conversation_id INTEGER NOT NULL REFERENCES conversations(id),
    kind            TEXT NOT NULL,
    status          TEXT NOT NULL CHECK(status IN ('pending', 'running', 'waiting', 'terminal')),
    task_key        TEXT NOT NULL,
    due_at          TEXT,
    child_ordinal   INTEGER,
    record          TEXT NOT NULL CHECK(json_valid(record)),
    UNIQUE(conversation_id, kind, task_key)
) STRICT;
CREATE INDEX IF NOT EXISTS tasks_due ON tasks(conversation_id, kind, due_at, task_key) WHERE due_at IS NOT NULL;
CREATE INDEX IF NOT EXISTS tasks_open ON tasks(conversation_id, kind, due_at, task_key) WHERE status <> 'terminal';

CREATE UNIQUE INDEX IF NOT EXISTS child_rank
    ON tasks(conversation_id, child_ordinal) WHERE kind='active_child' AND child_ordinal IS NOT NULL;
CREATE UNIQUE INDEX IF NOT EXISTS child_activation
    ON tasks(conversation_id, record->>'$.activation') WHERE kind='active_child';
CREATE INDEX IF NOT EXISTS child_name
    ON tasks(conversation_id, record->>'$.name') WHERE kind='active_child';
CREATE INDEX IF NOT EXISTS child_run
    ON tasks(conversation_id, record->>'$.run', record->>'$.suffix')
    WHERE kind='active_child' AND record->>'$.run' IS NOT NULL;
CREATE INDEX IF NOT EXISTS child_workflow
    ON tasks(conversation_id, record->>'$.owner') WHERE kind='active_child' AND child_ordinal IS NULL;
CREATE INDEX IF NOT EXISTS child_creation
    ON tasks(conversation_id, record->>'$.created') WHERE kind='active_child' AND child_ordinal IS NOT NULL;
CREATE INDEX IF NOT EXISTS child_visible
    ON tasks(conversation_id, record->>'$.created') WHERE kind='active_child' AND child_ordinal IS NOT NULL
    AND (status<>'terminal' OR record->>'$.once'=0);

CREATE TABLE IF NOT EXISTS documents (
    scope    INTEGER NOT NULL REFERENCES conversations(id),
    kind     TEXT NOT NULL,
    key      TEXT NOT NULL,
    seq      INTEGER NOT NULL CHECK(seq>=1),
    position INTEGER,
    request_retry_number   INTEGER,
    request_provisional_id TEXT,
    predecessor            TEXT,
    request_catalog_digest TEXT,
    content  TEXT    NOT NULL CHECK(json_valid(content)),
    provenance_ordinal INTEGER GENERATED ALWAYS AS (content->>'$.provenance_ordinal') VIRTUAL,
    provenance_payload TEXT GENERATED ALWAYS AS (content->'$.payload') VIRTUAL,
    provenance_digest TEXT GENERATED ALWAYS AS (content->>'$.digest') VIRTUAL,
    closing_ledger_position INTEGER GENERATED ALWAYS AS (content->>'$.closing_ledger_position') VIRTUAL,
    observation_turn_display_witness BLOB CHECK(observation_turn_display_witness IS NULL OR length(observation_turn_display_witness)=32),
    observation_json_witness BLOB CHECK(observation_json_witness IS NULL OR length(observation_json_witness)=32),
    observation_turn_display BLOB CHECK(observation_turn_display IS NULL OR length(observation_turn_display)<=16384),
    display_provenance BLOB CHECK(display_provenance IS NULL OR length(display_provenance)<=16384),
    observation_json BLOB CHECK(observation_json IS NULL OR length(observation_json)<=16384),
    PRIMARY KEY(scope, kind, key, seq)
) STRICT;
CREATE UNIQUE INDEX IF NOT EXISTS documents_request_position
    ON documents(scope, position) WHERE kind='request' AND seq=1;
CREATE VIEW IF NOT EXISTS checkpoint_documents AS
    SELECT scope, position, key AS checkpoint_id, octet_length(content) AS control_bytes,
           content->'$.candidate' AS candidate_json,
           content->>'$.candidate.bytes' AS candidate_bytes,
           content->>'$.fingerprint' AS candidate_fingerprint, content->'$.occupancy' AS occupancy_json
    FROM documents WHERE scope=rustx_conversation_row() AND kind='checkpoint' AND seq=1;
CREATE VIEW IF NOT EXISTS request_documents AS
    SELECT r.key, r.scope, r.kind, r.content, r.position, ent.wire_sequence,
           r.request_retry_number, r.request_provisional_id, r.predecessor,
           (SELECT p.prompt_ordinal FROM turn_prompts p
            WHERE p.conversation_id=r.scope
              AND p.attempt_key=(CASE WHEN ent.attempt_num IS NOT NULL THEN 'n:' || ent.attempt_num
                                      WHEN ent.attempt_id IS NOT NULL THEN 't:' || ent.attempt_id
                                      ELSE '' END)
              AND p.wire_sequence<=ent.wire_sequence
            ORDER BY p.wire_sequence LIMIT 1) AS retry_position,
           r.request_catalog_digest,
           r.content->'$.summary' AS request_summary,
           r.content->'$.snapshot.request_context_ids' AS request_context_ids,
           r.content->'$.snapshot.contributions' AS request_contributions
    FROM documents r
    CROSS JOIN entries ent ON ent.conversation_id=r.scope AND ent.id=r.position
    WHERE r.scope=rustx_conversation_row() AND r.kind='request' AND r.seq=1;
CREATE INDEX IF NOT EXISTS documents_provenance_by_ordinal
    ON documents(scope,kind,provenance_ordinal) WHERE kind IN ('turn_provenance','response_provenance');
CREATE UNIQUE INDEX IF NOT EXISTS documents_inherited_turn_identity
    ON documents(scope,json_extract(provenance_payload,'$.id.conversation_id'),json_extract(provenance_payload,'$.id.attempt_id'))
    WHERE kind='turn_provenance';
CREATE UNIQUE INDEX IF NOT EXISTS documents_inherited_response_closing
    ON documents(scope,closing_ledger_position) WHERE kind='response_provenance';
CREATE INDEX IF NOT EXISTS documents_inherited_response_owner
    ON documents(scope,json_extract(provenance_payload,'$.origin.conversation_id'),json_extract(provenance_payload,'$.origin.attempt_id'),provenance_ordinal)
    WHERE kind='response_provenance';

CREATE VIEW IF NOT EXISTS checkpoint_heads AS
    SELECT e.conversation_id, e.id AS position, e.head, e.wire_sequence,
           c.activation,
           c.checkpoint_id,
           c.ledger_frontier,
           CASE WHEN e.wire_sequence IS NULL THEN 0 ELSE e.record->>'$.activation.origin.completed_journal' END AS visible_journal,
           e.record->>'$.activation.destination_installation' AS installation_id,
           e.record->'$.activation' AS activation_json,
           e.record->>'$.activation_digest' AS activation_digest,
           e.record->>'$.header_digest' AS header_digest,
           e.record->>'$.summary_detail' AS summary_detail,
           e.record->>'$.summary_detail_witness' AS summary_detail_witness,
           e.record->'$.observation_header' AS observation_header,
           e.record->>'$.observation_header_witness' AS observation_header_witness
    FROM checkpoints c CROSS JOIN entries e ON e.conversation_id=c.conversation_id AND e.id=c.entry_id
    WHERE c.conversation_id=rustx_conversation_row() AND e.context=3 AND e.head IS NOT NULL;
");
