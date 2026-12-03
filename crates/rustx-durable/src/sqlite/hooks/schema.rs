//! SQLite shape of lifecycle obligations and unvetted input.
use super::{Error, sql};
use rusqlite::{Connection, OptionalExtension};

const OCCURRENCES: &str = "CREATE TABLE hook_occurrences (
    occurrence_key TEXT PRIMARY KEY,
    attempt_id TEXT,
    turn_id TEXT,
    plan_digest TEXT NOT NULL,
    phase TEXT NOT NULL,
    phase_budget_ms INTEGER NOT NULL CHECK(phase_budget_ms>0),
    budget_started_at_utc INTEGER,
    budget_clock_owner TEXT,
    budget_clock_tick INTEGER,
    budget_clock_offset INTEGER NOT NULL DEFAULT 0,
    last_wall_utc INTEGER,
    spent_budget_ms INTEGER NOT NULL DEFAULT 0 CHECK(spent_budget_ms>=0)
) WITHOUT ROWID";
const ATTEMPT_INDEX: &str = "CREATE INDEX hook_occurrence_attempt ON hook_occurrences(attempt_id) WHERE attempt_id IS NOT NULL";
const SUBMISSIONS: &str = "CREATE TABLE hook_submissions (
    correlation TEXT PRIMARY KEY,
    occurrence_key TEXT NOT NULL UNIQUE REFERENCES hook_occurrences(occurrence_key),
    submission TEXT NOT NULL,
    status TEXT NOT NULL,
    gates TEXT NOT NULL
) WITHOUT ROWID";
const RUNS: &str = "CREATE TABLE hook_runs (
    occurrence_key TEXT NOT NULL REFERENCES hook_occurrences(occurrence_key),
    ordinal INTEGER NOT NULL CHECK(ordinal>=0),
    scoped_rule_id TEXT NOT NULL,
    tool_call_id TEXT NOT NULL,
    frozen TEXT NOT NULL,
    state INTEGER NOT NULL DEFAULT 0 CHECK(state BETWEEN 0 AND 3),
    owner_id TEXT,
    claim_epoch INTEGER NOT NULL DEFAULT 0 CHECK(claim_epoch>=0),
    outcome TEXT,
    evidence TEXT,
    disposition TEXT,
    PRIMARY KEY(occurrence_key,ordinal),
    UNIQUE(occurrence_key,tool_call_id,scoped_rule_id)
) WITHOUT ROWID";

pub(in crate::sqlite) fn create_schema(connection: &Connection) -> Result<(), Error> {
    for ddl in [OCCURRENCES, RUNS, SUBMISSIONS] {
        connection
            .execute_batch(&ddl.replacen("CREATE TABLE ", "CREATE TABLE IF NOT EXISTS ", 1))
            .map_err(sql)?;
    }
    connection
        .execute_batch(&ATTEMPT_INDEX.replacen("CREATE INDEX ", "CREATE INDEX IF NOT EXISTS ", 1))
        .map_err(sql)?;
    Ok(())
}
pub(in crate::sqlite) fn verify_schema(connection: &Connection) -> Result<(), Error> {
    for (name, ddl) in [
        ("hook_occurrences", OCCURRENCES),
        ("hook_runs", RUNS),
        ("hook_submissions", SUBMISSIONS),
        ("hook_occurrence_attempt", ATTEMPT_INDEX),
    ] {
        let actual: Option<String> = connection
            .query_row(
                "SELECT sql FROM sqlite_schema WHERE name=?1",
                [name],
                |row| row.get(0),
            )
            .optional()
            .map_err(sql)?;
        if actual.as_deref() != Some(ddl) {
            return Err(Error::IncompatibleSchema(format!("invalid {name} schema")));
        }
    }
    Ok(())
}
