//! The six generic tables and their indexes.
//!
//! The text is executed inside `create_schema`'s single birth transaction, so
//! a failure anywhere in the schema rolls the records back with everything
//! else. `STRICT` tables reject a value of the wrong type; `WITHOUT ROWID`
//! keeps the primary key as the table's only B-tree.

pub const SCHEMA: &str = "
CREATE TABLE IF NOT EXISTS conversations (
    id             TEXT PRIMARY KEY,
    parent_id      TEXT REFERENCES conversations(id),
    parent_through INTEGER,
    owner_id       TEXT REFERENCES conversations(id),
    owner_agent    TEXT,
    created_at     INTEGER NOT NULL,
    retired_at     INTEGER,
    record         TEXT NOT NULL CHECK(json_valid(record)),
    CHECK((parent_id IS NULL) = (parent_through IS NULL)),
    CHECK((owner_id IS NULL) = (owner_agent IS NULL)),
    CHECK(parent_id IS NULL OR owner_id IS NULL)
) STRICT;
CREATE INDEX IF NOT EXISTS conversations_by_parent ON conversations(parent_id) WHERE parent_id IS NOT NULL;
CREATE INDEX IF NOT EXISTS conversations_by_owner ON conversations(owner_id) WHERE owner_id IS NOT NULL;

CREATE TABLE IF NOT EXISTS entries (
    conversation_id TEXT    NOT NULL REFERENCES conversations(id),
    position        INTEGER NOT NULL CHECK(position > 0),
    context         INTEGER NOT NULL CHECK(context IN (0, 1, 2, 3)),
    kind            TEXT    NOT NULL,
    head            INTEGER,
    at              INTEGER NOT NULL,
    record          TEXT    NOT NULL CHECK(json_valid(record)),
    PRIMARY KEY(conversation_id, position),
    CHECK((context = 3) = (head IS NOT NULL))
) STRICT, WITHOUT ROWID;
CREATE INDEX IF NOT EXISTS entries_context ON entries(conversation_id, position) WHERE context <> 0;
CREATE INDEX IF NOT EXISTS entries_heads ON entries(conversation_id, position) WHERE context = 3;

CREATE TABLE IF NOT EXISTS submissions (
    conversation_id TEXT    NOT NULL REFERENCES conversations(id),
    id              INTEGER NOT NULL CHECK(id > 0),
    channel         TEXT    NOT NULL,
    correlation     TEXT,
    status          TEXT    NOT NULL CHECK(status IN ('queued', 'adopted', 'removed', 'done')),
    record          TEXT    NOT NULL CHECK(json_valid(record)),
    PRIMARY KEY(conversation_id, channel, id)
) STRICT, WITHOUT ROWID;
CREATE UNIQUE INDEX IF NOT EXISTS submissions_by_correlation
    ON submissions(conversation_id, channel, correlation) WHERE correlation IS NOT NULL;
CREATE INDEX IF NOT EXISTS submissions_queued
    ON submissions(conversation_id, channel, id) WHERE status = 'queued';
CREATE UNIQUE INDEX IF NOT EXISTS inbound_submission_message
    ON submissions(conversation_id, json_extract(record, '$.id'))
    WHERE channel = 'inbound' AND (status = 'queued' OR correlation IS NOT NULL);
CREATE INDEX IF NOT EXISTS queued_scheduled_inbound
    ON submissions(conversation_id, correlation)
    WHERE channel = 'inbound' AND status = 'queued' AND correlation GLOB 'scheduler:*';

CREATE TABLE IF NOT EXISTS tasks (
    conversation_id TEXT NOT NULL REFERENCES conversations(id),
    id              TEXT NOT NULL,
    kind            TEXT NOT NULL,
    status          TEXT NOT NULL CHECK(status IN ('pending', 'running', 'waiting', 'terminal')),
    due_at          TEXT,
    record          TEXT NOT NULL CHECK(json_valid(record)),
    PRIMARY KEY(conversation_id, kind, id)
) STRICT, WITHOUT ROWID;
CREATE INDEX IF NOT EXISTS tasks_due ON tasks(conversation_id, kind, status, due_at, id);
CREATE INDEX IF NOT EXISTS tasks_open ON tasks(conversation_id, kind, due_at, id) WHERE status <> 'terminal';

CREATE TABLE IF NOT EXISTS documents (
    scope    TEXT    NOT NULL,
    kind     TEXT    NOT NULL,
    key      TEXT    NOT NULL DEFAULT '',
    revision INTEGER NOT NULL,
    retired  INTEGER NOT NULL DEFAULT 0 CHECK(retired IN (0, 1)),
    PRIMARY KEY(scope, kind, key)
) STRICT, WITHOUT ROWID;

CREATE TABLE IF NOT EXISTS document_revisions (
    scope    TEXT    NOT NULL,
    kind     TEXT    NOT NULL,
    key      TEXT    NOT NULL,
    revision INTEGER NOT NULL,
    form     TEXT    NOT NULL CHECK(form IN ('base', 'append')),
    position INTEGER,
    due_at   TEXT,
    content  TEXT    NOT NULL CHECK(json_valid(content)),
    PRIMARY KEY(scope, kind, key, revision)
) STRICT, WITHOUT ROWID;
CREATE UNIQUE INDEX IF NOT EXISTS documents_request_position
    ON document_revisions(position) WHERE kind='request';
CREATE INDEX IF NOT EXISTS documents_schedule_due
    ON document_revisions(scope, json_extract(content, '$.state'), due_at, key)
    WHERE kind='schedule' AND due_at IS NOT NULL;
";
