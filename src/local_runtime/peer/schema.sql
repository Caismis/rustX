BEGIN IMMEDIATE;
CREATE TABLE IF NOT EXISTS peer_policy (
 session TEXT PRIMARY KEY,
 replies_only INTEGER NOT NULL DEFAULT 0,
 epoch INTEGER NOT NULL DEFAULT 0,
 revision INTEGER NOT NULL DEFAULT 0
) STRICT;

CREATE TRIGGER IF NOT EXISTS peer_binding AFTER INSERT ON memberships
BEGIN
 INSERT INTO peer_policy(session,epoch) VALUES(new.session,1)
 ON CONFLICT(session) DO UPDATE SET epoch=epoch+1;
END;

CREATE TABLE IF NOT EXISTS peer_sends (
 seq INTEGER PRIMARY KEY,
 operation TEXT NOT NULL UNIQUE,
 sender TEXT NOT NULL,
 target TEXT NOT NULL,
 source_session TEXT NOT NULL,
 target_session TEXT NOT NULL,
 payload TEXT NOT NULL,
 reply_to INTEGER REFERENCES peer_sends(seq),
 state TEXT NOT NULL CHECK(state IN ('pending','accepted','rejected')),
 receipt TEXT,
 CHECK((state='accepted')=(receipt IS NOT NULL))
) STRICT;
CREATE UNIQUE INDEX IF NOT EXISTS peer_spend ON peer_sends(reply_to)
 WHERE reply_to IS NOT NULL AND state!='rejected';
CREATE INDEX IF NOT EXISTS peer_grants ON peer_sends(target,sender,seq)
 WHERE state='accepted' AND reply_to IS NULL;
CREATE INDEX IF NOT EXISTS peer_pending ON peer_sends(seq) WHERE state='pending';
COMMIT;
