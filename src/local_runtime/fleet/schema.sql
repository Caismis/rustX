BEGIN IMMEDIATE;

CREATE TABLE IF NOT EXISTS fleets (
 id TEXT PRIMARY KEY,
 name TEXT NOT NULL,
 revision INTEGER NOT NULL DEFAULT 1,
 member_limit INTEGER NOT NULL CHECK(member_limit > 0)
) STRICT;

CREATE TABLE IF NOT EXISTS memberships (
 id TEXT PRIMARY KEY,
 fleet TEXT NOT NULL REFERENCES fleets(id) ON DELETE CASCADE,
 session TEXT NOT NULL,
 conversation TEXT NOT NULL,
 departed INTEGER NOT NULL DEFAULT 0
) STRICT;
CREATE UNIQUE INDEX IF NOT EXISTS effective_session ON memberships(session) WHERE departed = 0;
CREATE INDEX IF NOT EXISTS roster ON memberships(fleet, departed);

CREATE TABLE IF NOT EXISTS edges (
 fleet TEXT NOT NULL REFERENCES fleets(id) ON DELETE CASCADE,
 source TEXT NOT NULL REFERENCES memberships(id),
 target TEXT NOT NULL REFERENCES memberships(id),
 PRIMARY KEY(fleet, source, target),
 CHECK(source <> target)
) STRICT;

CREATE TABLE IF NOT EXISTS commands (
 id TEXT PRIMARY KEY,
 action TEXT NOT NULL,
 outcome TEXT NOT NULL
) STRICT;

PRAGMA user_version=1;
COMMIT;
