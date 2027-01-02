//! Fixed write work of one warmed completed turn through the production
//! append path. Every count is deterministic: statements executed, fresh
//! prepares, SQLite VM steps, commits and WAL frames, never timing.
use super::query_work::{self, PhaseWork};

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
const WAL_FRAME: u64 = 24 + 1024;

fn truncate_wal(store: &super::Session) {
    store
        .lock()
        .unwrap()
        .query_row("PRAGMA wal_checkpoint(TRUNCATE)", [], |_| Ok(()))
        .unwrap();
}

fn measure(tool: bool, observed: bool) -> (TurnWork, BTreeMap<(&'static str, String), PhaseWork>) {
    let _adoption_time = crate::inbox::adoption_time::scoped(
        chrono::DateTime::from_timestamp(1_786_104_000, 123_456_789).unwrap(),
    );
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("conversation.sqlite");
    let store = super::Session::open(
        rustx_identity::ConversationId::new("conv_36524fd8-f674-7fc2-8125-06d01fee0e18"),
        &path,
    )
    .unwrap();
    store.initialize(&[]).unwrap();
    if observed {
        store.observe_commits();
    }
    super::append_completed_turns(&store, 0, 8, tool);
    truncate_wal(&store);
    let index_before = event_index_cells(&store);
    store.begin_query_work();
    super::append_completed_turns(&store, 8, 1, tool);
    let _ = store.finish_query_work();
    assert_eq!(super::observation_turn::take_previews(), 0);
    let captures = super::observation_event::take_capture_work();
    let headers = super::observation::index::take_publication_captures();
    if std::env::var_os("RUSTX_TURN_WORK").is_some() {
        eprintln!("tool={tool} observed={observed} event={captures:?} headers={headers}");
    }
    if observed {
        assert!(headers > 0, "the attached reader receives message headers");
        assert!(
            captures.1 > 0,
            "an attached reader receives native event facts"
        );
    } else {
        assert_eq!(captures, (0, 0));
        assert_eq!(headers, 0);
    }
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

fn event_index_cells(store: &super::Session) -> BTreeMap<String, u64> {
    store.lock().unwrap().prepare("SELECT name,sum(ncell) FROM dbstat WHERE name IN('event_refs','event_aliases','lifecycle_terminals','turns','turn_anchors','turn_prompts','tool_events','tool_owners','tool_results','tool_call_refs','human_marks','todo_marks','code_mode_stores','entries_trace_anchors','branch_marks','branch_terminals') GROUP BY name").unwrap()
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

#[test]
fn warmed_turn_write_work_is_fixed() {
    let expected = [
        TurnWork {
            calls: 75,
            prepares: 18,
            steps: 4_536,
            commits: 7,
            wal_frames: 103,
            event_index_entries: 28,
        },
        TurnWork {
            calls: 164,
            prepares: 36,
            steps: 9_871,
            commits: 14,
            wal_frames: 224,
            event_index_entries: 56,
        },
        TurnWork {
            calls: 76,
            prepares: 18,
            steps: 4_573,
            commits: 7,
            wal_frames: 103,
            event_index_entries: 28,
        },
        TurnWork {
            calls: 165,
            prepares: 36,
            steps: 9_908,
            commits: 14,
            wal_frames: 224,
            event_index_entries: 56,
        },
    ];
    let actual =
        [(false, false), (false, true), (true, false), (true, true)].map(|(observed, tool)| {
            let (work, phases) = measure(tool, observed);
            if std::env::var_os("RUSTX_TURN_WORK").is_some() {
                eprintln!("observed={observed}");
                report(tool, &phases);
            }
            work
        });
    assert_eq!(
        actual, expected,
        "[unobserved text, unobserved tool, observed text, observed tool]"
    );
}

#[test]
fn reopened_message_pages_only_render_the_selected_window_and_its_tool_results() {
    for tool in [false, true] {
        let mut baseline = None;
        for count in [9, 36] {
            let dir = tempfile::tempdir().unwrap();
            let path = dir.path().join("history.sqlite");
            let id = rustx_identity::ConversationId::generate();
            let writer = super::Session::open(id.clone(), &path).unwrap();
            writer.initialize(&[]).unwrap();
            super::append_completed_turns(&writer, 0, count, tool);
            let cut = writer.observation_read_cut().unwrap();
            let expected = writer.message_header_page(&cut, None, 8).unwrap();
            let transcript = writer.transcript_header_page(&cut, None, 8).unwrap();
            drop(writer);

            let reader = super::Session::open(id, &path).unwrap();
            assert_eq!(reader.observation_read_cut().unwrap(), cut);
            reader.begin_query_work();
            let page = reader.message_header_page(&cut, None, 8).unwrap();
            let work = reader.finish_query_work();
            let renders = super::observation::index::take_publication_captures();
            assert_eq!(page, expected);
            assert_eq!(page.headers.len(), 8);
            let calls = work.values().map(|&(calls, _, _)| calls).sum::<usize>();
            let steps = work.values().map(|&(_, _, steps)| steps).sum::<i64>();
            if std::env::var_os("RUSTX_TURN_WORK").is_some() {
                eprintln!(
                    "PAGE count={count} tool={tool} calls={calls} steps={steps} headers={renders}"
                );
                for (sql, (calls, _, steps)) in work {
                    eprintln!("READ calls={calls} steps={steps} sql={sql:?}");
                }
            }
            let (max_calls, max_steps, expected_renders) =
                if tool { (29, 1068, 10) } else { (5, 166, 8) };
            assert_eq!(renders, expected_renders);
            assert!(
                calls <= max_calls && steps <= max_steps,
                "calls={calls} steps={steps}"
            );
            if let Some(first) = baseline {
                assert_eq!(first, (calls, steps, renders));
            }
            baseline = Some((calls, steps, renders));
            assert_eq!(
                reader.transcript_header_page(&cut, None, 8).unwrap(),
                transcript
            );
        }
    }
}

#[test]
fn each_extra_contribution_costs_one_event_insert() {
    use super::request::configuration::CONFIGURATION_DECODES;
    use super::request::snapshot::REQUEST_SNAPSHOT_READ_WORK;
    use super::test_support::{
        agent_status_message, freeze_test_input, status_start_snapshot, store, user_message,
    };
    use chrono::{TimeZone, Utc};
    use rustx_events::types::RuntimeEvent;
    use rustx_identity::MessageId;
    use rustx_transcript::message::types::{AgentStatusModuleId, ContributionEmission};

    let measure = |count: usize| {
        let store = store();
        store.initialize(&[user_message("base", "base")]).unwrap();
        let revision = store.load_head().unwrap().revision.next();
        let status = agent_status_message(
            "todo",
            Utc.with_ymd_and_hms(2026, 8, 27, 6, 0, 0).unwrap(),
            &[AgentStatusModuleId::Todo],
        );
        let entries = (0..count)
            .map(|n| ContributionEmission {
                key: format!("key-{n}"),
                fingerprint: format!("todo-{n}"),
            })
            .collect();
        let mut snapshot = status_start_snapshot(revision, MessageId::new("todo"), entries);
        let context = [status];
        freeze_test_input(&store, &mut snapshot, &context);
        store.open_request_turn(&snapshot).unwrap();
        REQUEST_SNAPSHOT_READ_WORK.with(|cell| cell.set((0, 0)));
        CONFIGURATION_DECODES.with(|cell| cell.set(0));
        store.begin_query_work();
        let start = store
            .commit_model_turn_start(&context, &snapshot, Utc::now())
            .unwrap();
        let queries = store.finish_query_work();
        assert_eq!(
            REQUEST_SNAPSHOT_READ_WORK.with(std::cell::Cell::get),
            (0, 0)
        );
        assert_eq!(CONFIGURATION_DECODES.with(std::cell::Cell::get), 0);
        let through = count as u64 + start.started.sequence;
        assert_eq!(store.event_high_watermark().unwrap(), through);
        assert_eq!(store.current_logical_step_progress().unwrap(), 1);
        assert_eq!(start.contribution_emissions.len(), count);
        for (seq, entry) in
            (start.started.sequence + 1..=through).zip(&start.contribution_emissions)
        {
            assert_eq!(entry.sequence, seq);
            assert!(matches!(
                entry.event,
                RuntimeEvent::ContextContributionEmitted {
                    logical_step_origin: 1,
                    ..
                }
            ));
        }
        assert_eq!(
            store
                .read_events(Some(start.started.sequence - 1), 16)
                .unwrap()
                .events,
            start.events().cloned().collect::<Vec<_>>()
        );
        assert!(matches!(
            store.commit_model_turn_start(&context, &snapshot, Utc::now()),
            Err(crate::StoreError::InvalidReference(_))
        ));
        assert_eq!(store.event_high_watermark().unwrap(), through);
        queries.values().map(|work| work.0).sum::<usize>()
    };
    assert_eq!(measure(8), measure(1) + 7 * 3);
}
