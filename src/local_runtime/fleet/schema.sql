BEGIN IMMEDIATE;

CREATE TABLE IF NOT EXISTS fleets (
 id TEXT PRIMARY KEY,
 name TEXT NOT NULL,
 run TEXT,
 closing TEXT,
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
 fleet TEXT,
 action TEXT,
 outcome TEXT,
 CHECK ((action IS NULL) = (outcome IS NULL))
) STRICT;
CREATE INDEX IF NOT EXISTS command_owner ON commands(fleet);

CREATE TABLE IF NOT EXISTS board (
 seq INTEGER PRIMARY KEY AUTOINCREMENT,
 fleet TEXT NOT NULL REFERENCES fleets(id) ON DELETE CASCADE,
 run TEXT NOT NULL,
 message TEXT NOT NULL UNIQUE,
 published TEXT NOT NULL,
 settled INTEGER NOT NULL CHECK(settled IN (0,1))
) STRICT;
CREATE INDEX IF NOT EXISTS history ON board(fleet,seq);
CREATE INDEX IF NOT EXISTS pending ON board(seq) WHERE settled=0;
CREATE UNIQUE INDEX IF NOT EXISTS closing_command ON fleets(json_extract(closing,'$.command.command_id')) WHERE closing IS NOT NULL;

PRAGMA user_version=2;
COMMIT;
