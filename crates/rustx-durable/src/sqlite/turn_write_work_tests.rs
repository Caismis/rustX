//! Fixed write work of one warmed completed turn through the production
//! append path. Every count is deterministic: statements executed, fresh
//! prepares, SQLite VM steps, commits and WAL frames, never timing.
use super::query_work::{self, PhaseWork};
use crate::CanonicalStore;
use std::collections::BTreeMap;

#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
struct TurnWork {
    calls: usize,
    prepares: usize,
    steps: i64,
    commits: usize,
    wal_frames: u64,
    event_index_entries: u64,
}

const WAL_HEADER: u64 = 32;
const WAL_FRAME: u64 = 24 + 512;

fn truncate_wal(store: &super::SqliteConversationStore) {
    store
        .lock()
        .unwrap()
        .query_row("PRAGMA wal_checkpoint(TRUNCATE)", [], |_| Ok(()))
        .unwrap();
}

fn measure(tool: bool) -> (TurnWork, BTreeMap<(&'static str, String), PhaseWork>) {
    // Physical page writes require stable bytes as well as stable SQL work.
    // The override is current-thread-only and restores the ordinary clock on Drop.
    let _adoption_time = crate::inbox::adoption_time::scoped(
        chrono::DateTime::from_timestamp(1_786_104_000, 123_456_789).unwrap(),
    );
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("conversation.sqlite");
    let store = super::SqliteConversationStore::open(
        rustx_types::runtime::identity::ConversationId::new(
            "conv_36524fd8-f674-7fc2-8125-06d01fee0e18",
        ),
        &path,
    )
    .unwrap();
    store.initialize(&[]).unwrap();
    super::append_completed_turns(&store, 0, 8, tool);
    truncate_wal(&store);
    let index_before = event_index_cells(&store);
    store.begin_query_work();
    super::append_completed_turns(&store, 8, 1, tool);
    let _ = store.finish_query_work();
    let wal = std::fs::metadata(path.with_extension("sqlite-wal"))
        .unwrap()
        .len();
    let phases = query_work::finish_phases();
    let index_after = event_index_cells(&store);
    let event_index_entries = index_after
        .iter()
        .map(|(name, cells)| cells - index_before.get(name).copied().unwrap_or_default())
        .sum();
    let mut work = TurnWork {
        wal_frames: wal.saturating_sub(WAL_HEADER) / WAL_FRAME,
        event_index_entries,
        ..TurnWork::default()
    };
    for ((_, sql), entry) in &phases {
        work.calls += entry.calls;
        work.prepares += entry.prepares;
        work.steps += entry.steps;
        if sql == "COMMIT" {
            work.commits += entry.calls;
        }
    }
    (work, phases)
}

fn event_index_cells(store: &super::SqliteConversationStore) -> BTreeMap<String, u64> {
    store.lock().unwrap().prepare("SELECT name,sum(ncell) FROM dbstat WHERE name IN(SELECT name FROM sqlite_schema WHERE type='index' AND name GLOB 'entries_journal_*_idx') GROUP BY name").unwrap()
        .query_map([],|row|Ok((row.get(0)?,row.get(1)?))).unwrap().collect::<Result<_,_>>().unwrap()
}

fn report(tool: bool, phases: &BTreeMap<(&'static str, String), PhaseWork>) {
    let mut totals: BTreeMap<&str, PhaseWork> = BTreeMap::new();
    for ((phase, _), entry) in phases {
        let total = totals.entry(phase).or_default();
        total.calls += entry.calls;
        total.prepares += entry.prepares;
        total.steps += entry.steps;
        total.rows += entry.rows;
    }
    for (phase, total) in &totals {
        eprintln!("PHASE tool={tool} {phase} {total:?}");
    }
    for ((phase, sql), entry) in phases {
        eprintln!(
            "STMT tool={tool} phase={phase} calls={} prepares={} steps={} rows={} sql={sql:?}",
            entry.calls, entry.prepares, entry.steps, entry.rows
        );
    }
}

/// Set `RUSTX_TURN_WORK` to print the per-phase, per-statement breakdown.
#[test]
fn warmed_turn_write_work_is_fixed() {
    // Include the bounded occurrence seeks that distinguish a requested tool
    // from actual execution, alongside adoption and Workflow indexing.
    // Schema 115's sparse Compaction Call index adds eight VM steps per
    // native INSERT (six text / twelve tool). Keep the integrated baseline exact.

    // Attempt terminalization checks the Stop frontier and seeks tool-hook obligations
    // by Attempt. These two reads add 22 VM steps and no writes to a hook-free turn.
    // Retiring tool hooks now seeks open `tasks` kind `hook_occurrence` rows and
    // filters the frozen plan in SQL, so each turn pays three more VM steps than the
    // dedicated Attempt index did. Commits, WAL frames and index entries are unchanged.
    // Native Todo lookup and Compaction event indexing change the VM work
    // without adding commits or event index entries for ordinary turns.
    // Adoption membership and Tool associations need no derived SQL writes.
    // Extracting auxiliary Call ownership from model request events adds
    // four VM steps per native INSERT and leaves WAL frames unchanged.
    // Queued submissions replace the inbox rows and temporary transcript
    // headers, saving statements and WAL frames. Using the queued index
    // also keeps the cost independent of previously adopted inputs.
    // Tool transitions use canonical ownership and skip the proposal table's
    // per-frame and per-transition statements.
    // Removing the audit transcript path simplifies the remaining transcript reads.
    // Canonical block headers are projected on read. Their removal saves WAL
    // frames for both turns and trades a few Tool reads for fewer VM steps.
    // Tool proposals read their original Assistant body. Explicit result
    // ownership saves writes to the separate per-call index and its WAL pages.
    // Surface entry positions replace the append-revision update. Until the
    // Ledger bodies move into entries, the generic context index adds WAL frames.
    // The store root records the open-call count so an attach at a settled
    // boundary can skip replay of historical tool proposals.
    // Whole-value reads remove content index writes and retain raw arguments on the message.
    // Entries own message values and Surface revisions. Their record columns add JSON
    // extraction work, and the combined rows change the pages written by this fixture.
    // The inherited membership index adds a fixed check without writing index rows
    // for ordinary turns, so validating a seed on attach can skip local messages.
    // Deriving observation from Journal facts removes per-event index writes.
    // Journal facts share entries. Fusing the row and observation writes and
    // reserving both cursors together cuts SQL calls and WAL frames.
    // A Session can hold multiple Conversations. Row and index lookups now
    // address a Conversation explicitly, and document revisions use document IDs.
    // The append reuses the trace total from the Journal tail, saving one seek.
    // The writer's savepoints add calls and prepares. Admission reuses the
    // reserved Journal tail and skips empty contribution lookups, so VM work falls.
    // Request starts reuse the Journal and document keys. Removing unused
    // indexes also saves WAL frames and skips Assistant index entries.
    // The sparse Code Mode control and parent indexes add predicate checks to
    // ordinary turn writes. These turns add no rows to the new indexes and
    // retain the same WAL frame counts. The sparse checkpoint identity index
    // and the Code Mode store index likewise check each entry without adding rows.
    // Inline reads probe the range index once and skip indexed body checks.
    // The stored message shape adds VM work without additional WAL frames.
    // The step update points to the frozen request. The smaller conversation
    // record saves two WAL frames on a tool turn without adding VM steps.
    // The sparse Job index checks its predicate on ordinary writes.
    let expected = [
        TurnWork {
            calls: 247,
            prepares: 37,
            steps: 11_869,
            commits: 7,
            wal_frames: 141,
            event_index_entries: 31,
        },
        TurnWork {
            calls: 646,
            prepares: 71,
            steps: 27_629,
            commits: 13,
            wal_frames: 317,
            event_index_entries: 63,
        },
    ];
    let actual = [false, true].map(|tool| {
        let (work, phases) = measure(tool);
        if std::env::var_os("RUSTX_TURN_WORK").is_some() {
            report(tool, &phases);
        }
        work
    });
    assert_eq!(actual, expected, "[text, tool]");
}
