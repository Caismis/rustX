//! Format 6 event and lineage side tables (zero cost on unrelated `entries` inserts).

pub(crate) const SIDE_TABLES: &str = "
CREATE TABLE IF NOT EXISTS event_refs (
    conversation_id INTEGER NOT NULL REFERENCES conversations(id),
    scope_kind      INTEGER NOT NULL,
    ref_key         TEXT    NOT NULL,
    kind_code       INTEGER NOT NULL,
    wire_sequence   INTEGER NOT NULL,
    PRIMARY KEY (conversation_id, scope_kind, ref_key, kind_code, wire_sequence)
) STRICT, WITHOUT ROWID;

CREATE TABLE IF NOT EXISTS event_aliases (
    conversation_id INTEGER NOT NULL REFERENCES conversations(id),
    event_id        TEXT    NOT NULL,
    wire_sequence   INTEGER NOT NULL,
    PRIMARY KEY (conversation_id, event_id)
) STRICT, WITHOUT ROWID;

CREATE TABLE IF NOT EXISTS lifecycle_terminals (
    conversation_id INTEGER NOT NULL REFERENCES conversations(id),
    terminal_key    TEXT    NOT NULL,
    related_key     TEXT,
    wire_sequence   INTEGER NOT NULL,
    PRIMARY KEY (conversation_id, terminal_key)
) STRICT, WITHOUT ROWID;
CREATE INDEX IF NOT EXISTS lifecycle_terminals_related
    ON lifecycle_terminals(conversation_id, related_key) WHERE related_key IS NOT NULL;

CREATE TABLE IF NOT EXISTS turns (
    conversation_id  INTEGER NOT NULL REFERENCES conversations(id),
    turn_ordinal     INTEGER NOT NULL,
    attempt_num      INTEGER,
    attempt_id       TEXT,
    start_seq        INTEGER NOT NULL,
    entry_id         INTEGER NOT NULL,
    PRIMARY KEY (conversation_id, turn_ordinal)
) STRICT;
CREATE INDEX IF NOT EXISTS turns_start_seq
    ON turns(conversation_id, start_seq);
CREATE INDEX IF NOT EXISTS turns_entry_id
    ON turns(conversation_id, entry_id);

CREATE TABLE IF NOT EXISTS turn_anchors (
    conversation_id  INTEGER NOT NULL REFERENCES conversations(id),
    start_seq        INTEGER NOT NULL,
    wire_sequence    INTEGER NOT NULL,
    entry_id         INTEGER NOT NULL,
    kind_code        INTEGER NOT NULL,
    assistant_ledger INTEGER,
    branch_turn_rank INTEGER,
    PRIMARY KEY (conversation_id, start_seq, wire_sequence)
) STRICT, WITHOUT ROWID;
CREATE UNIQUE INDEX IF NOT EXISTS turn_anchors_branch_rank
    ON turn_anchors(conversation_id, branch_turn_rank) WHERE branch_turn_rank IS NOT NULL;
CREATE INDEX IF NOT EXISTS turn_anchors_branch_cut
    ON turn_anchors(conversation_id, entry_id) WHERE branch_turn_rank IS NOT NULL;

CREATE TABLE IF NOT EXISTS turn_prompts (
    conversation_id INTEGER NOT NULL REFERENCES conversations(id),
    attempt_key     TEXT    NOT NULL,
    wire_sequence   INTEGER NOT NULL,
    prompt_ordinal  INTEGER NOT NULL CHECK(prompt_ordinal > 0),
    PRIMARY KEY (conversation_id, attempt_key, wire_sequence)
) STRICT, WITHOUT ROWID;

CREATE TABLE IF NOT EXISTS tool_results (
    conversation_id      INTEGER NOT NULL REFERENCES conversations(id),
    assistant_message_id TEXT    NOT NULL,
    block_index          INTEGER NOT NULL,
    entry_id             INTEGER NOT NULL,
    PRIMARY KEY (conversation_id, assistant_message_id, block_index)
) STRICT, WITHOUT ROWID;

CREATE TABLE IF NOT EXISTS tool_owners (
    conversation_id INTEGER NOT NULL REFERENCES conversations(id),
    call_id         TEXT    NOT NULL,
    message_ordinal INTEGER NOT NULL,
    message_id      TEXT    NOT NULL,
    PRIMARY KEY (conversation_id, call_id, message_ordinal)
) STRICT, WITHOUT ROWID;

CREATE TABLE IF NOT EXISTS tool_events (
    conversation_id INTEGER NOT NULL REFERENCES conversations(id),
    ledger          INTEGER NOT NULL,
    block_index     INTEGER NOT NULL,
    phase           INTEGER NOT NULL CHECK(phase BETWEEN 1 AND 2),
    wire_sequence   INTEGER NOT NULL,
    ordinal         INTEGER,
    PRIMARY KEY (conversation_id, ledger, block_index, phase, wire_sequence)
) STRICT, WITHOUT ROWID;

CREATE TABLE IF NOT EXISTS tool_call_refs (
    conversation_id INTEGER NOT NULL REFERENCES conversations(id),
    call_id         TEXT    NOT NULL,
    attempt_key     TEXT    NOT NULL,
    turn_key        TEXT    NOT NULL,
    kind_code       INTEGER NOT NULL,
    wire_sequence   INTEGER NOT NULL,
    PRIMARY KEY (conversation_id, call_id, attempt_key, turn_key, kind_code, wire_sequence)
) STRICT, WITHOUT ROWID;
CREATE INDEX IF NOT EXISTS tool_call_refs_by_kind
    ON tool_call_refs(conversation_id, call_id, attempt_key, kind_code, wire_sequence);

CREATE TABLE IF NOT EXISTS programmatic_events (
    conversation_id   INTEGER NOT NULL REFERENCES conversations(id),
    parent_message_id TEXT    NOT NULL,
    parent_block_index INTEGER NOT NULL,
    wire_sequence     INTEGER NOT NULL,
    child_seq         INTEGER NOT NULL,
    fact_kind         TEXT,
    PRIMARY KEY (conversation_id, parent_message_id, parent_block_index, wire_sequence)
) STRICT, WITHOUT ROWID;

CREATE TABLE IF NOT EXISTS programmatic_controls (
    conversation_id INTEGER NOT NULL REFERENCES conversations(id),
    ledger          INTEGER NOT NULL,
    block_index     INTEGER NOT NULL,
    wire_sequence   INTEGER NOT NULL,
    PRIMARY KEY (conversation_id, ledger, block_index, wire_sequence)
) STRICT, WITHOUT ROWID;

CREATE TABLE IF NOT EXISTS checkpoints (
    conversation_id INTEGER NOT NULL REFERENCES conversations(id),
    activation      INTEGER NOT NULL,
    entry_id        INTEGER NOT NULL,
    checkpoint_id   TEXT    NOT NULL,
    ledger_frontier INTEGER NOT NULL,
    PRIMARY KEY (conversation_id, activation)
) STRICT;
CREATE INDEX IF NOT EXISTS checkpoints_identity
    ON checkpoints(conversation_id, checkpoint_id, activation);
CREATE INDEX IF NOT EXISTS checkpoints_ledger
    ON checkpoints(conversation_id, ledger_frontier, activation);

CREATE TABLE IF NOT EXISTS compaction_completions (
    conversation_id    INTEGER NOT NULL REFERENCES conversations(id),
    wire_sequence      INTEGER NOT NULL,
    completion_conv_id TEXT    NOT NULL,
    activation_id      INTEGER NOT NULL,
    checkpoint_id      TEXT    NOT NULL,
    generation         INTEGER NOT NULL,
    PRIMARY KEY (conversation_id, wire_sequence)
) STRICT, WITHOUT ROWID;

CREATE TABLE IF NOT EXISTS background_jobs (
    job_id          INTEGER PRIMARY KEY,
    conversation_id INTEGER NOT NULL REFERENCES conversations(id),
    wire_sequence   INTEGER NOT NULL
) STRICT, WITHOUT ROWID;

CREATE TABLE IF NOT EXISTS auxiliary_submissions (
    conversation_id INTEGER NOT NULL REFERENCES conversations(id),
    correlation     TEXT    NOT NULL,
    wire_sequence   INTEGER NOT NULL,
    PRIMARY KEY (conversation_id, correlation)
) STRICT, WITHOUT ROWID;

CREATE TABLE IF NOT EXISTS trace_anchors (
    conversation_id INTEGER NOT NULL REFERENCES conversations(id),
    wire_sequence   INTEGER NOT NULL,
    total           INTEGER NOT NULL CHECK(total > 0),
    PRIMARY KEY (conversation_id, wire_sequence)
) STRICT, WITHOUT ROWID;

CREATE TABLE IF NOT EXISTS unavailable_observations (
    conversation_id INTEGER NOT NULL REFERENCES conversations(id),
    wire_sequence   INTEGER NOT NULL,
    PRIMARY KEY (conversation_id, wire_sequence)
) STRICT, WITHOUT ROWID;

CREATE TABLE IF NOT EXISTS human_marks (
    conversation_id      INTEGER NOT NULL REFERENCES conversations(id),
    message_ordinal      INTEGER NOT NULL,
    ordinary_human       INTEGER NOT NULL DEFAULT 0 CHECK(ordinary_human BETWEEN 0 AND 1),
    complete_input       INTEGER CHECK(complete_input BETWEEN 0 AND 1),
    activity_max_seconds INTEGER,
    activity_max_nanos   INTEGER,
    PRIMARY KEY (conversation_id, message_ordinal)
) STRICT, WITHOUT ROWID;
CREATE INDEX IF NOT EXISTS human_marks_ordinary
    ON human_marks(conversation_id, message_ordinal) WHERE ordinary_human=1;
CREATE INDEX IF NOT EXISTS human_marks_opening
    ON human_marks(conversation_id, message_ordinal) WHERE complete_input IS NOT NULL;
CREATE INDEX IF NOT EXISTS human_marks_activity
    ON human_marks(conversation_id, message_ordinal) WHERE activity_max_seconds IS NOT NULL;

CREATE TABLE IF NOT EXISTS todo_marks (
    conversation_id INTEGER NOT NULL REFERENCES conversations(id),
    message_ordinal INTEGER NOT NULL,
    PRIMARY KEY (conversation_id, message_ordinal)
) STRICT, WITHOUT ROWID;

CREATE TABLE IF NOT EXISTS code_mode_stores (
    conversation_id INTEGER NOT NULL REFERENCES conversations(id),
    message_ordinal INTEGER NOT NULL,
    PRIMARY KEY (conversation_id, message_ordinal)
) STRICT, WITHOUT ROWID;

CREATE TABLE IF NOT EXISTS inherited_turns (
    conversation_id   INTEGER NOT NULL REFERENCES conversations(id),
    entry_id          INTEGER NOT NULL,
    turn_ordinal      INTEGER,
    message_id        TEXT,
    provenance_id     TEXT,
    membership_digest TEXT,
    PRIMARY KEY (conversation_id, entry_id)
) STRICT;
CREATE INDEX IF NOT EXISTS inherited_turns_by_turn
    ON inherited_turns(conversation_id, turn_ordinal, message_id) WHERE turn_ordinal IS NOT NULL;
CREATE INDEX IF NOT EXISTS inherited_turns_by_provenance
    ON inherited_turns(conversation_id, provenance_id) WHERE provenance_id IS NOT NULL;
CREATE INDEX IF NOT EXISTS inherited_turns_membership
    ON inherited_turns(conversation_id, message_id) WHERE membership_digest IS NOT NULL;

CREATE TABLE IF NOT EXISTS branch_marks (
    conversation_id INTEGER NOT NULL REFERENCES conversations(id),
    entry_id        INTEGER NOT NULL,
    branch_excluded INTEGER NOT NULL,
    PRIMARY KEY (conversation_id, entry_id)
) STRICT, WITHOUT ROWID;

CREATE TABLE IF NOT EXISTS branch_terminals (
    conversation_id INTEGER NOT NULL REFERENCES conversations(id),
    entry_id        INTEGER NOT NULL,
    transcript_kind TEXT    NOT NULL,
    wire_sequence   INTEGER,
    PRIMARY KEY (conversation_id, entry_id)
) STRICT, WITHOUT ROWID;
";
