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
    surface_revision INTEGER GENERATED ALWAYS AS (record->>'$.surface_revision') VIRTUAL,
    message_id      TEXT GENERATED ALWAYS AS (record->>'$.id') STORED,
    message_object  INTEGER GENERATED ALWAYS AS (json_type(record,'$.message')='object') STORED,
    message_json    TEXT GENERATED ALWAYS AS (record->>'$.message') VIRTUAL,
    tool_result_position INTEGER GENERATED ALWAYS AS (record->>'$.tool_result.position') STORED,
    raw_tool_arguments TEXT GENERATED ALWAYS AS (coalesce(record->'$.raw_tool_arguments','{}')) VIRTUAL,
    producing_request_id TEXT GENERATED ALWAYS AS (record->>'$.producing_request_id') VIRTUAL,
    turn_ordinal     INTEGER GENERATED ALWAYS AS (record->>'$.inherited.turn') VIRTUAL,
    response_ordinal INTEGER GENERATED ALWAYS AS (record->>'$.inherited.response') VIRTUAL,
    membership_digest TEXT GENERATED ALWAYS AS (record->>'$.inherited.digest') VIRTUAL,
    observation_membership_digest BLOB CHECK(observation_membership_digest IS NULL OR length(observation_membership_digest)=32),
    observation_membership_witness BLOB CHECK(observation_membership_witness IS NULL OR length(observation_membership_witness)=32),
    observation_identity_digest BLOB CHECK(observation_identity_digest IS NULL OR length(observation_identity_digest)=32),
    transcript_kind TEXT,
    transcript_rank INTEGER,

    header_json BLOB CHECK(header_json IS NULL OR length(header_json)<=16384),
    tool_result_json BLOB CHECK(tool_result_json IS NULL OR length(tool_result_json)<=16384),
    header_journal INTEGER NOT NULL DEFAULT 0,
    human_activity_at TEXT,
    human_activity_max_seconds INTEGER,
    human_activity_max_nanos INTEGER,
    opening_preview TEXT,
    ordinary_user INTEGER NOT NULL DEFAULT 0 CHECK(ordinary_user BETWEEN 0 AND 1),
    ordinary_human INTEGER NOT NULL DEFAULT 0 CHECK(ordinary_human BETWEEN 0 AND 1),
    title_source_text TEXT CHECK(title_source_text IS NULL OR length(CAST(title_source_text AS BLOB))<=4096),
    native_todo INTEGER NOT NULL DEFAULT 0 CHECK(native_todo BETWEEN 0 AND 1),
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
    SELECT message_ordinal,header_json FROM entries INDEXED BY entries_message_ordinal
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
CREATE INDEX IF NOT EXISTS entries_terminal ON entries(conversation_id,terminal_key) WHERE terminal_key IS NOT NULL;
CREATE INDEX IF NOT EXISTS entries_related_terminal ON entries(conversation_id,related_terminal_key) WHERE related_terminal_key IS NOT NULL;
CREATE UNIQUE INDEX IF NOT EXISTS entries_wire ON entries(conversation_id,wire_sequence)
    WHERE wire_sequence IS NOT NULL;
CREATE UNIQUE INDEX IF NOT EXISTS entries_message_ordinal ON entries(conversation_id,message_ordinal)
    WHERE message_ordinal IS NOT NULL;
CREATE UNIQUE INDEX IF NOT EXISTS entries_message_id ON entries(conversation_id,message_id)
    WHERE message_id IS NOT NULL;
CREATE INDEX IF NOT EXISTS entries_tool_owner ON entries(conversation_id,message_ordinal)
    WHERE record->>'$.message.role'='assistant' AND NOT coalesce(record->>'$.message.aborted',0);
CREATE UNIQUE INDEX IF NOT EXISTS entries_by_surface_revision ON entries(conversation_id,surface_revision)
    WHERE surface_revision IS NOT NULL;
CREATE INDEX IF NOT EXISTS entries_by_inherited_turn ON entries(conversation_id,turn_ordinal,message_id)
    WHERE turn_ordinal IS NOT NULL;
CREATE INDEX IF NOT EXISTS entries_inherited_membership ON entries(conversation_id, message_id)
    WHERE membership_digest IS NOT NULL;
CREATE UNIQUE INDEX IF NOT EXISTS entries_producing_request_idx ON entries(conversation_id,producing_request_id) WHERE producing_request_id IS NOT NULL;
CREATE INDEX IF NOT EXISTS entries_first_human_idx ON entries(conversation_id,message_ordinal) WHERE ordinary_human=1;
CREATE INDEX IF NOT EXISTS entries_visible_transcript ON entries(conversation_id,id) WHERE transcript_kind IS NOT NULL;
CREATE INDEX IF NOT EXISTS entries_inherited_transcript ON entries(conversation_id,CAST(record->>'$.provenance_id' AS TEXT)) WHERE transcript_kind='inherited_turn';
CREATE VIEW IF NOT EXISTS visible_transcript AS
    SELECT id AS position, message_ordinal AS ledger_position, header_json,
           CASE WHEN message_ordinal IS NOT NULL THEN header_journal ELSE coalesce(wire_sequence,0) END AS journal_position,
           transcript_kind AS native_reference_kind,
           coalesce(message_id,event_id,record->>'$.provenance_id') AS native_reference_id,
           transcript_rank
    FROM entries INDEXED BY entries_visible_transcript
    WHERE conversation_id=rustx_conversation_row() AND transcript_kind IS NOT NULL;
CREATE UNIQUE INDEX IF NOT EXISTS entries_tool_result_idx ON entries(conversation_id,
                json_extract(message_json,'$.occurrence.assistant_message_id'),
                json_extract(message_json,'$.occurrence.block_index')
            ) WHERE CASE WHEN json_valid(message_json) THEN json_extract(message_json,'$.role') END='tool';
CREATE INDEX IF NOT EXISTS entries_transcript_position_idx ON entries(conversation_id,message_ordinal) WHERE transcript_kind='message';
CREATE INDEX IF NOT EXISTS entries_code_mode_store ON entries(conversation_id,message_ordinal)
    WHERE message_ordinal IS NOT NULL AND json_type(record,'$.code_mode_store') IS NOT NULL;
CREATE INDEX IF NOT EXISTS entries_todo_idx ON entries(conversation_id,message_ordinal) WHERE native_todo=1;
CREATE INDEX IF NOT EXISTS entries_todo_publication_idx ON entries(conversation_id,message_ordinal) WHERE todo_publication=1;
CREATE INDEX IF NOT EXISTS entries_opening_idx ON entries(conversation_id,message_ordinal) WHERE ordinary_user=1;
CREATE INDEX IF NOT EXISTS entries_human_activity_idx ON entries(conversation_id,message_ordinal) WHERE human_activity_at IS NOT NULL;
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
CREATE INDEX IF NOT EXISTS submissions_by_channel ON submissions(conversation_id,channel,id) WHERE channel<>'inbound';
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

CREATE TABLE IF NOT EXISTS tasks (
    id              INTEGER PRIMARY KEY,
    conversation_id INTEGER NOT NULL REFERENCES conversations(id),
    kind            TEXT NOT NULL,
    status          TEXT NOT NULL CHECK(status IN ('pending', 'running', 'waiting', 'terminal')),
    task_key        TEXT NOT NULL,
    due_at          TEXT,
    record          TEXT NOT NULL CHECK(json_valid(record)),
    UNIQUE(conversation_id, kind, task_key)
) STRICT;
CREATE INDEX IF NOT EXISTS tasks_due ON tasks(conversation_id, kind, status, due_at, task_key);
CREATE INDEX IF NOT EXISTS tasks_open ON tasks(conversation_id, kind, due_at, task_key) WHERE status <> 'terminal';

CREATE TABLE IF NOT EXISTS documents (
    id         INTEGER PRIMARY KEY,
    kind       TEXT NOT NULL,
    scope_kind TEXT NOT NULL CHECK(scope_kind IN ('session', 'conversation', 'task')),
    owner_id   INTEGER NOT NULL,
    family     INTEGER NOT NULL CHECK(family IN (0, 1)),
    key_value  TEXT NOT NULL,
    created_at INTEGER NOT NULL,
    retired_at INTEGER,
    record     TEXT NOT NULL CHECK(json_valid(record)),
    UNIQUE(kind, scope_kind, owner_id, family, key_value)
) STRICT;

CREATE TABLE IF NOT EXISTS document_revisions (
    document_id INTEGER NOT NULL REFERENCES documents(id),
    seq      INTEGER NOT NULL,
    version  INTEGER NOT NULL,
    scope    INTEGER NOT NULL,
    kind     TEXT    NOT NULL,
    key      TEXT    NOT NULL,
    form     TEXT    NOT NULL CHECK(form IN ('base', 'delta')),
    position INTEGER,
    due_at   TEXT,
    -- Keep read-side fields before the payload so SQLite can skip overflow pages.
    request_retry_number INTEGER GENERATED ALWAYS AS (CASE WHEN kind='request' THEN content->>'$.snapshot.identity.retry_number' END) STORED,
    request_provisional_id TEXT GENERATED ALWAYS AS (CASE WHEN kind='request' THEN content->>'$.snapshot.provisional_message_id' END) STORED,
    retry_message_id TEXT GENERATED ALWAYS AS (CASE WHEN kind='request' THEN content->>'$.retry_message_id' END) STORED,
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
    PRIMARY KEY(document_id, seq)
) STRICT, WITHOUT ROWID;
CREATE VIEW IF NOT EXISTS addressed_revisions AS
    SELECT d.kind,d.owner_id AS scope,d.key_value AS key,r.document_id,r.seq,r.position,r.content,r.retry_message_id
    FROM documents d CROSS JOIN document_revisions r ON r.document_id=d.id
    WHERE d.scope_kind='conversation' AND d.family=0;
CREATE VIEW IF NOT EXISTS checkpoint_documents AS
    SELECT d.owner_id AS scope, r.position, d.key_value AS checkpoint_id, d.id AS document_id,
           octet_length(r.content) AS control_bytes,
           r.content->'$.candidate' AS candidate_json,
           r.content->>'$.candidate.bytes' AS candidate_bytes,
           r.content->>'$.fingerprint' AS candidate_fingerprint, r.content->'$.occupancy' AS occupancy_json,
           d.record->>'$.revision' AS last_revision
    FROM documents d CROSS JOIN document_revisions r ON r.document_id=d.id AND r.seq=1
    WHERE d.scope_kind='conversation' AND d.owner_id=rustx_conversation_row() AND d.family=0
      AND d.kind='checkpoint' AND d.retired_at IS NULL AND r.form='base' AND r.version=1
      AND r.scope=d.owner_id AND r.kind=d.kind AND r.key=d.key_value;
-- Start from the journal key so both request ID and wire sequence lookups can seek.
CREATE VIEW IF NOT EXISTS request_documents AS
    SELECT e.event_request_id AS key,e.conversation_id AS scope,r.kind,r.content,r.position,e.wire_sequence,
           r.request_retry_number,r.request_provisional_id,r.retry_message_id,r.predecessor,
           r.request_catalog_digest,r.request_summary,r.request_context_ids,r.request_contributions
    FROM entries e
    CROSS JOIN documents h ON h.kind='request' AND h.scope_kind='conversation'
       AND h.owner_id=e.conversation_id AND h.family=0 AND h.key_value=e.event_request_id
    CROSS JOIN document_revisions r ON r.document_id=h.id AND r.seq=1
       AND r.scope=e.conversation_id AND r.position=e.id
    WHERE e.conversation_id=rustx_conversation_row() AND e.event_kind='model_request_started'
      AND e.event_owner_kind='agent' AND r.kind='request';
CREATE INDEX IF NOT EXISTS documents_provenance_by_ordinal
    ON document_revisions(scope,kind,provenance_ordinal) WHERE kind IN ('turn_provenance','response_provenance');
CREATE UNIQUE INDEX IF NOT EXISTS documents_inherited_turn_identity
    ON document_revisions(scope,json_extract(provenance_payload,'$.id.conversation_id'),json_extract(provenance_payload,'$.id.attempt_id'))
    WHERE kind='turn_provenance';
CREATE UNIQUE INDEX IF NOT EXISTS documents_inherited_response_closing
    ON document_revisions(scope,closing_ledger_position) WHERE kind='response_provenance';
CREATE INDEX IF NOT EXISTS documents_inherited_response_owner
    ON document_revisions(scope,json_extract(provenance_payload,'$.origin.conversation_id'),json_extract(provenance_payload,'$.origin.attempt_id'),provenance_ordinal)
    WHERE kind='response_provenance';
");
