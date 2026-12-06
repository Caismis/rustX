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
