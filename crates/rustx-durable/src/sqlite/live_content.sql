CREATE TABLE IF NOT EXISTS content_source_ids (
    id INTEGER PRIMARY KEY AUTOINCREMENT CHECK(id>0),
    alias TEXT NOT NULL UNIQUE
);
CREATE TABLE IF NOT EXISTS content_segments (
    source_kind TEXT NOT NULL, source_id INTEGER NOT NULL CHECK(typeof(source_id)='integer' AND source_id>-9223372036854775808), block_index INTEGER NOT NULL,
    representation TEXT NOT NULL, segment INTEGER NOT NULL, bytes BLOB NOT NULL CHECK(length(bytes)<=65536),
    PRIMARY KEY(source_kind,source_id,block_index,representation,segment)
) WITHOUT ROWID;
CREATE TABLE IF NOT EXISTS content_frontiers (
    source_kind TEXT NOT NULL, source_id INTEGER NOT NULL CHECK(typeof(source_id)='integer' AND source_id>-9223372036854775808), block_index INTEGER NOT NULL,
    representation TEXT NOT NULL, revision INTEGER NOT NULL, readable_end INTEGER NOT NULL,
    bytes BLOB CHECK(bytes IS NULL OR length(bytes)<=65536),
    PRIMARY KEY(source_id,source_kind,block_index,representation,revision)
);
CREATE INDEX IF NOT EXISTS content_frontiers_goal_idx ON content_frontiers(source_kind) WHERE source_kind='observation_goal';
CREATE TABLE IF NOT EXISTS publication_metadata_segments (
    stream_id TEXT NOT NULL,block_index INTEGER NOT NULL,revision INTEGER NOT NULL,
    segment INTEGER NOT NULL,bytes BLOB NOT NULL CHECK(length(bytes)<=65536),
    PRIMARY KEY(stream_id,block_index,revision,segment)
) WITHOUT ROWID;
CREATE TABLE IF NOT EXISTS publication_observation_blocks (
    stream_id TEXT NOT NULL, block_index INTEGER NOT NULL, opened_revision INTEGER NOT NULL,
    creation_ordinal INTEGER NOT NULL,tool_ordinal INTEGER,kind TEXT NOT NULL, PRIMARY KEY(stream_id,block_index),UNIQUE(stream_id,creation_ordinal),UNIQUE(stream_id,tool_ordinal)
) WITHOUT ROWID;
CREATE TABLE IF NOT EXISTS publication_observation_counts (
    stream_id TEXT NOT NULL, revision INTEGER NOT NULL, total INTEGER NOT NULL,tool_total INTEGER NOT NULL,
    PRIMARY KEY(stream_id,revision)
) WITHOUT ROWID;
CREATE TABLE IF NOT EXISTS publication_streams (
    stream_id TEXT PRIMARY KEY,
    attempt_id TEXT NOT NULL,
    turn_id TEXT NOT NULL,
    request_id TEXT NOT NULL,
    message_id TEXT NOT NULL,
    next_frame_sequence INTEGER NOT NULL CHECK(next_frame_sequence >= 0),
    terminal_sequence INTEGER,
    settlement TEXT
);
