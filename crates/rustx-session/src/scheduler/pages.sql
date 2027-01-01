CREATE TABLE IF NOT EXISTS scheduler_pages (
    owner TEXT NOT NULL,
    digest TEXT NOT NULL,
    ordinal INTEGER NOT NULL CHECK(ordinal >= 0),
    body BLOB NOT NULL CHECK(length(body) BETWEEN 1 AND 65536),
    PRIMARY KEY(owner, digest, ordinal)
) STRICT, WITHOUT ROWID;
