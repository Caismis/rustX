//! The record tables and their indexes.
//!
//! The text is executed inside `create_schema`'s single birth transaction, so
//! a failure anywhere in the schema rolls the records back with everything
//! else. `STRICT` tables reject a value of the wrong type; `WITHOUT ROWID`
//! keeps the primary key as the table's only B-tree.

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
    id               INTEGER PRIMARY KEY CHECK(id > 0),
    conversation_id INTEGER NOT NULL DEFAULT (rustx_conversation_row()),
    wire_conversation_id TEXT,
    position         INTEGER GENERATED ALWAYS AS (id) VIRTUAL,
    context         INTEGER NOT NULL CHECK(context BETWEEN 0 AND 3),
    kind            TEXT    NOT NULL,
    head            INTEGER,
    at              INTEGER NOT NULL,
    record          TEXT    CHECK(json_valid(record)),
    wire_sequence   INTEGER CHECK(wire_sequence > 0),
    terminal_key    TEXT GENERATED ALWAYS AS (record->>'$.terminal_key') VIRTUAL,
    related_terminal_key TEXT GENERATED ALWAYS AS (record->>'$.related_terminal_key') VIRTUAL,
    ", journal::columns!(), "
    message_ordinal INTEGER GENERATED ALWAYS AS (record->>'$.message_ordinal') STORED,
    message_id      TEXT GENERATED ALWAYS AS (record->>'$.id') STORED,
    message_object  INTEGER GENERATED ALWAYS AS (json_type(record,'$.message')='object') STORED,
    message_json    TEXT GENERATED ALWAYS AS (record->>'$.message') VIRTUAL,
    tool_result_position INTEGER GENERATED ALWAYS AS (record->>'$.tool_result.position') STORED,
    producing_request_id TEXT GENERATED ALWAYS AS (record->>'$.producing_request_id') VIRTUAL,
    turn_ordinal     INTEGER GENERATED ALWAYS AS (record->>'$.inherited.turn') VIRTUAL,
    response_ordinal INTEGER GENERATED ALWAYS AS (record->>'$.inherited.response') VIRTUAL,
    membership_digest TEXT GENERATED ALWAYS AS (record->>'$.inherited.digest') VIRTUAL,
    observation_membership_digest BLOB CHECK(observation_membership_digest IS NULL OR length(observation_membership_digest)=32),
    observation_membership_witness BLOB CHECK(observation_membership_witness IS NULL OR length(observation_membership_witness)=32),
    observation_identity_digest BLOB CHECK(observation_identity_digest IS NULL OR length(observation_identity_digest)=32),
    transcript_kind TEXT,
    transcript_rank INTEGER,
    branch_excluded INTEGER,

    header_json BLOB CHECK(header_json IS NULL OR length(header_json)<=16384),
    tool_result_json BLOB CHECK(tool_result_json IS NULL OR length(tool_result_json)<=16384),
    header_journal INTEGER NOT NULL DEFAULT 0,
    human_activity_max_seconds INTEGER,
    human_activity_max_nanos INTEGER,
    input_text TEXT CHECK(input_text IS NULL OR length(CAST(input_text AS BLOB))<=4096),
    ordinary_human INTEGER NOT NULL DEFAULT 0 CHECK(ordinary_human BETWEEN 0 AND 1),
    -- NULL outside ordinary user messages. Zero marks a truncated preview.
    complete_input INTEGER CHECK(complete_input BETWEEN 0 AND 1),
    todo_publication INTEGER NOT NULL DEFAULT 0 CHECK(todo_publication BETWEEN 0 AND 1),
    CHECK((context = 3) = (head IS NOT NULL)),
    CHECK((wire_sequence IS NULL) = (event_json IS NULL)),
    CHECK(wire_sequence IS NULL OR wire_conversation_id IS NOT NULL),
    CHECK(record IS NOT NULL OR event_json IS NOT NULL),
    ", journal::constraint!(), ",
    FOREIGN KEY(conversation_id) REFERENCES conversations(id),
    FOREIGN KEY(conversation_id,wire_conversation_id) REFERENCES conversations(id,key)
) STRICT;
CREATE INDEX IF NOT EXISTS entries_by_conversation ON entries(conversation_id,id DESC);
CREATE VIEW IF NOT EXISTS conversation_entries AS
    SELECT id AS position, coalesce(wire_conversation_id,rustx_conversation()) AS wire_conversation_id, entries.*
    FROM entries WHERE conversation_id=rustx_conversation_row();
CREATE VIEW IF NOT EXISTS ledger_entries AS SELECT * FROM conversation_entries;
CREATE VIEW IF NOT EXISTS ledger_message_headers AS
    SELECT message_ordinal,header_json,record FROM entries INDEXED BY entries_message_ordinal
    WHERE conversation_id=rustx_conversation_row();
CREATE UNIQUE INDEX IF NOT EXISTS entries_checkpoint_activation
    ON entries(conversation_id,CAST(record->>'$.activation.activation' AS INTEGER)) WHERE context=3;
CREATE INDEX IF NOT EXISTS entries_checkpoint_identity
    ON entries(conversation_id,record->>'$.activation.checkpoint_id',CAST(record->>'$.activation.activation' AS INTEGER)) WHERE context=3;
CREATE INDEX IF NOT EXISTS entries_checkpoint_ledger
    ON entries(conversation_id,CAST(record->>'$.activation.ledger' AS INTEGER), CAST(record->>'$.activation.activation' AS INTEGER)) WHERE context=3;
CREATE VIEW IF NOT EXISTS checkpoint_heads AS
    SELECT conversation_id, position, head, wire_sequence,
           CAST(record->>'$.activation.activation' AS INTEGER) AS activation,
           record->>'$.activation.checkpoint_id' AS checkpoint_id,
           CAST(record->>'$.activation.ledger' AS INTEGER) AS ledger_frontier,
           CASE WHEN wire_sequence IS NULL THEN 0 ELSE record->>'$.activation.origin.completed_journal' END AS visible_journal,
           record->>'$.activation.destination_installation' AS installation_id,
           record->'$.activation' AS activation_json,
           record->>'$.activation_digest' AS activation_digest,
           record->>'$.header_digest' AS header_digest,
           record->>'$.summary_detail' AS summary_detail,
           record->>'$.summary_detail_witness' AS summary_detail_witness,
           record->'$.observation_header' AS observation_header,
           record->>'$.observation_header_witness' AS observation_header_witness
    FROM conversation_entries WHERE context=3;
CREATE UNIQUE INDEX IF NOT EXISTS entries_terminal ON entries(conversation_id,terminal_key) WHERE terminal_key IS NOT NULL;
CREATE INDEX IF NOT EXISTS entries_related_terminal ON entries(conversation_id,related_terminal_key) WHERE related_terminal_key IS NOT NULL;
CREATE UNIQUE INDEX IF NOT EXISTS entries_wire ON entries(conversation_id,wire_sequence)
    WHERE wire_sequence IS NOT NULL;
CREATE UNIQUE INDEX IF NOT EXISTS entries_message_ordinal ON entries(conversation_id,message_ordinal)
    WHERE message_ordinal IS NOT NULL;
CREATE UNIQUE INDEX IF NOT EXISTS entries_message_id ON entries(conversation_id,message_id)
    WHERE message_id IS NOT NULL;
CREATE INDEX IF NOT EXISTS entries_tool_owner ON entries(conversation_id,message_ordinal)
    WHERE record->>'$.message.role'='assistant' AND NOT coalesce(record->>'$.message.aborted',0);
CREATE INDEX IF NOT EXISTS entries_by_inherited_turn ON entries(conversation_id,turn_ordinal,message_id)
    WHERE turn_ordinal IS NOT NULL;
CREATE INDEX IF NOT EXISTS entries_inherited_membership ON entries(conversation_id, message_id)
    WHERE membership_digest IS NOT NULL;
CREATE UNIQUE INDEX IF NOT EXISTS entries_producing_request_idx ON entries(conversation_id,producing_request_id) WHERE producing_request_id IS NOT NULL;
CREATE INDEX IF NOT EXISTS entries_first_human_idx ON entries(conversation_id,message_ordinal) WHERE ordinary_human=1;
CREATE INDEX IF NOT EXISTS entries_visible_transcript ON entries(conversation_id,id) WHERE transcript_kind IS NOT NULL;
CREATE INDEX IF NOT EXISTS entries_branch_excluded ON entries(conversation_id,id) WHERE branch_excluded IS NOT NULL;
CREATE INDEX IF NOT EXISTS entries_branch_terminal ON entries(conversation_id,id)
    WHERE transcript_kind IN ('attempt_terminal','inherited_turn') AND branch_excluded IS NULL;
CREATE INDEX IF NOT EXISTS entries_inherited_transcript ON entries(conversation_id,CAST(record->>'$.provenance_id' AS TEXT)) WHERE transcript_kind='inherited_turn';
CREATE VIEW IF NOT EXISTS visible_transcript AS
    SELECT id AS position, message_ordinal AS ledger_position, header_json,record,
           CASE WHEN message_ordinal IS NOT NULL THEN header_journal ELSE coalesce(wire_sequence,0) END AS journal_position,
           transcript_kind AS native_reference_kind,
           coalesce(message_id,event_id,record->>'$.provenance_id') AS native_reference_id,
           transcript_rank,attempt_id
    FROM entries INDEXED BY entries_visible_transcript
    WHERE conversation_id=rustx_conversation_row() AND transcript_kind IS NOT NULL;
CREATE UNIQUE INDEX IF NOT EXISTS entries_tool_result_idx ON entries(conversation_id,
                json_extract(message_json,'$.occurrence.assistant_message_id'),
                json_extract(message_json,'$.occurrence.block_index')
            ) WHERE CASE WHEN json_valid(message_json) THEN json_extract(message_json,'$.role') END='tool';
CREATE INDEX IF NOT EXISTS entries_transcript_position_idx ON entries(conversation_id,message_ordinal) WHERE transcript_kind='message';
CREATE INDEX IF NOT EXISTS entries_code_mode_store ON entries(conversation_id,message_ordinal)
    WHERE message_ordinal IS NOT NULL AND json_type(record,'$.code_mode_store') IS NOT NULL;
CREATE INDEX IF NOT EXISTS entries_todo_publication_idx ON entries(conversation_id,message_ordinal) WHERE todo_publication=1;
CREATE INDEX IF NOT EXISTS entries_opening_idx ON entries(conversation_id,message_ordinal) WHERE complete_input IS NOT NULL;
CREATE INDEX IF NOT EXISTS entries_human_activity_idx ON entries(conversation_id,message_ordinal) WHERE human_activity_max_seconds IS NOT NULL;
CREATE VIEW IF NOT EXISTS canonical_messages AS
    SELECT m.*,
        CASE WHEN m.tool_result_position IS NULL THEN m.message_json ELSE (
            SELECT json_set(m.message_json,'$.result',e.event_json->'$.event.result')
            FROM entries e
            WHERE e.conversation_id=m.conversation_id AND e.id=m.tool_result_position
              AND e.event_kind='tool_execution_completed'
              AND json_type(e.event_json,'$.event.result')='object'
              AND rustx_content_digest(e.event_json->'$.event.result')=m.record->>'$.tool_result.digest'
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
    -- Keep read-side fields before the payload so SQLite can skip overflow pages.
    request_retry_number INTEGER GENERATED ALWAYS AS (CASE WHEN kind='request' THEN content->>'$.snapshot.identity.retry_number' END) STORED,
    request_provisional_id TEXT GENERATED ALWAYS AS (CASE WHEN kind='request' THEN content->>'$.snapshot.provisional_message_id' END) STORED,
    predecessor TEXT GENERATED ALWAYS AS (CASE WHEN kind='request' THEN content->>'$.predecessor' END) STORED,
    request_catalog_digest TEXT GENERATED ALWAYS AS (CASE WHEN kind='request' THEN content->>'$.snapshot.catalog_digest' END) STORED,
    request_summary TEXT GENERATED ALWAYS AS (CASE WHEN kind='request' THEN content->'$.summary' END) STORED,
    request_contributions TEXT GENERATED ALWAYS AS (CASE WHEN kind='request' THEN content->'$.snapshot.contributions' END) STORED,
    request_context_ids TEXT GENERATED ALWAYS AS (CASE WHEN kind='request' THEN content->'$.snapshot.request_context_ids' END) STORED,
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
CREATE VIEW IF NOT EXISTS checkpoint_documents AS
    SELECT scope, position, key AS checkpoint_id, octet_length(content) AS control_bytes,
           content->'$.candidate' AS candidate_json,
           content->>'$.candidate.bytes' AS candidate_bytes,
           content->>'$.fingerprint' AS candidate_fingerprint, content->'$.occupancy' AS occupancy_json
    FROM documents WHERE scope=rustx_conversation_row() AND kind='checkpoint' AND seq=1;
-- Start from the journal key so both request ID and wire sequence lookups can seek.
CREATE VIEW IF NOT EXISTS request_documents AS
    SELECT e.event_request_id AS key,e.conversation_id AS scope,r.kind,r.content,r.position,e.wire_sequence,
           r.request_retry_number,r.request_provisional_id,r.predecessor,
           (SELECT p.observation_turn_prompt FROM entries p INDEXED BY entries_journal_observation_turn_prompt_idx
            WHERE p.conversation_id=e.conversation_id AND p.attempt_key=e.attempt_key
              AND p.observation_turn_prompt IS NOT NULL AND p.wire_sequence<=e.wire_sequence
            ORDER BY p.wire_sequence LIMIT 1) AS retry_position,
           r.request_catalog_digest,r.request_summary,r.request_context_ids,r.request_contributions
    FROM entries e
    CROSS JOIN documents r ON r.scope=e.conversation_id AND r.kind='request'
       AND r.key=e.event_request_id AND r.seq=1 AND r.position=e.id
    WHERE e.conversation_id=rustx_conversation_row() AND e.event_kind='model_request_started'
      AND e.event_owner_kind='agent';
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
");
