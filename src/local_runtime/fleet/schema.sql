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

CREATE TABLE IF NOT EXISTS tasks (
 fleet TEXT NOT NULL REFERENCES fleets(id) ON DELETE CASCADE,
 id TEXT NOT NULL,
 title TEXT NOT NULL,
 description TEXT NOT NULL,
 creator TEXT NOT NULL,
 assignee TEXT REFERENCES memberships(id),
 progress TEXT,
 status TEXT NOT NULL CHECK(status IN ('pending','in_progress','completed','cancelled')),
 revision INTEGER NOT NULL,
 created_at INTEGER NOT NULL,
 updated_at INTEGER NOT NULL,
 PRIMARY KEY(fleet,id),
 CHECK(status <> 'pending' OR assignee IS NULL),
 CHECK(status <> 'in_progress' OR assignee IS NOT NULL)
) STRICT;
CREATE INDEX IF NOT EXISTS assigned_tasks ON tasks(fleet,assignee) WHERE status='in_progress';

CREATE TABLE IF NOT EXISTS task_receipts (
 fleet TEXT NOT NULL REFERENCES fleets(id) ON DELETE CASCADE,
 caller TEXT NOT NULL,
 operation TEXT NOT NULL,
 request TEXT NOT NULL,
 outcome TEXT NOT NULL,
 PRIMARY KEY(fleet,caller,operation)
) STRICT;

CREATE TABLE IF NOT EXISTS card_receipts (
 fleet TEXT NOT NULL REFERENCES fleets(id) ON DELETE CASCADE,
 caller TEXT NOT NULL,
 operation TEXT NOT NULL,
 request TEXT NOT NULL,
 outcome TEXT NOT NULL,
 PRIMARY KEY(fleet,caller,operation)
) STRICT;

CREATE TABLE IF NOT EXISTS member_claims (
 revision INTEGER NOT NULL DEFAULT 1,
 membership TEXT PRIMARY KEY REFERENCES memberships(id) ON DELETE CASCADE,
 name TEXT,
 duties TEXT,
 supplemental TEXT
) STRICT;

CREATE TABLE IF NOT EXISTS spawns (
 id TEXT PRIMARY KEY,
 fleet TEXT NOT NULL REFERENCES fleets(id) ON DELETE CASCADE,
 creator TEXT NOT NULL REFERENCES memberships(id),
 operation TEXT NOT NULL,
 run TEXT NOT NULL,
 payload TEXT NOT NULL,
 environment TEXT NOT NULL,
 creator_name TEXT NOT NULL,
 fleet_name TEXT NOT NULL,
 lease TEXT,
 outcome TEXT,
 UNIQUE(creator,operation),
 CHECK(lease IS NULL OR outcome IS NULL)
) STRICT;
CREATE INDEX IF NOT EXISTS spawn_capacity ON spawns(fleet) WHERE lease IS NOT NULL;

PRAGMA user_version=5;
COMMIT;
