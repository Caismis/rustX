"""Check inherited fork cuts against a materialized transcript."""
from contextlib import closing
import json
import sqlite3

from formal_checks import ROOT, check_lean


def verify_prefix(tmp, formal):
    source = (formal / "Prefix.lean").read_text()
    check_lean(tmp, "Prefix", source)
    for rule, old, new in [
        ("intersection", "min child.ledger", "min child.through"),
        ("ownerLocal", "{ parent with", "{ parent with journal := child.journal,"),
        ("sibling", "e.owner == owner", "e.owner != owner"),
        ("boundaries", "else ordinal - 1", "else ordinal"),
    ]:
        check_lean(tmp, "Prefix", source.replace(old, new, 1), rule)
    with closing(sqlite3.connect(":memory:")) as db:
        check_views(db)


def check_views(db):
    directory = ROOT / "crates/rustx-session/src/sqlite"
    views = (directory / "forks.rs").read_text()
    views = views[views.index("CREATE TEMP VIEW fork_chain AS"):
                  views.index("CREATE TEMP VIEW ledger_message_headers AS")]
    lineage = (directory / "lineage.rs").read_text()
    start = lineage.index("SELECT m.message_ordinal,c.key")
    select = lineage[start:lineage.index('"', start)]
    db.create_function("rustx_conversation_row", 0, lambda: 4)
    db.create_function("rustx_conversation", 0, lambda: "leaf")
    db.executescript("""
        CREATE TABLE conversations(id INTEGER PRIMARY KEY, key, parent_id, parent_through, record);
        CREATE TABLE entries(id INTEGER PRIMARY KEY, conversation_id, message_ordinal,
            message_id, surface_revision, transcript_kind, header_journal, wire_sequence);
        CREATE UNIQUE INDEX entries_message_ordinal ON entries(conversation_id, message_ordinal) WHERE message_ordinal IS NOT NULL;
        CREATE INDEX entries_transcript_position_idx ON entries(conversation_id, message_ordinal);
        CREATE VIEW ledger_entries AS SELECT id AS position, 'leaf' AS conversation, *
            FROM entries WHERE conversation_id=rustx_conversation_row();
    """ + views)
    # Fork once after A2, then edit U2 twice. The second edit drops the first
    # edit. A sibling has a different U2 at the same ordinal.
    for owner, name, parent, position, count, observed, journal in [
        (1, "root", None, 0, 0, 0, 0),
        (2, "after", 1, 40, 4, 45, 11),
        (3, "edit", 2, 20, 2, 50, 7),
        (4, "leaf", 3, 20, 2, 60, 3),
        (5, "sibling", 1, 20, 2, 45, 11),
    ]:
        record = json.dumps(dict(parent_ledger=count, parent_observed_through=observed,
                                 parent_journal=journal))
        db.execute("INSERT INTO conversations VALUES(?,?,?,?,?)",
                   (owner, name, parent, position, record))
    for pos, owner, ordinal, name in [
        (10, 1, 1, "U1"), (20, 1, 2, "A1"), (30, 1, 3, "U2"), (40, 1, 4, "A2"),
        (50, 2, 5, "U3"), (60, 3, 3, "first"), (70, 4, 3, "second"), (80, 5, 3, "other"),
    ]:
        db.execute("INSERT INTO entries VALUES(?,?,?,?,?,'message',NULL,NULL)",
                   (pos, owner, ordinal, name, ordinal))
    segments = db.execute("SELECT id,through,ledger,transcript,journal FROM fork_chain ORDER BY id").fetchall()
    if segments != [(1, 20, 2, 29, 11), (2, 20, 2, 49, 7), (3, 20, 2, 59, 3)]:
        raise SystemExit(f"Unexpected ancestor cuts {segments}")
    expected = [("U1", "root"), ("A1", "root"), ("second", "leaf")]
    for revision in range(4):
        for name in ("U1", "A1", "U2", "A2", "U3", "first", "second", "other"):
            oracle = [(i, owner) for i, (msg, owner) in enumerate(expected[:revision], 1)
                      if msg == name]
            rows = db.execute(select, (name, revision)).fetchall()
            if rows != oracle:
                raise SystemExit(f"At {revision}, {name}: expected {oracle}, found {rows}")
    print("SQLite fork chain and anchor lookup match materialized prefixes")
