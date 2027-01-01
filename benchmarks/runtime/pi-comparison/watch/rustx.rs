use super::test_support::{
    Arc, FakeModel, FakeStep, SessionDriver, ToolCallId, ToolId, ToolRegistry, ViewHost,
    ViewHostConfig, headless_runtime, text_content, text_turn_script,
};

use super::attempt::NativeAttemptSettlement;
use crate::agent::execution::test_fixtures::{InstantTool, event_history, tool_call_script};
use crate::observation::transcript::{ViewTranscriptEntry, ViewTranscriptItem, ViewTranscriptPage};
use crate::session_view::RuntimeAttachment;
use crate::session_view::checkpoint::ViewCheckpoint;
use crate::session_view::{ViewDelivery, ViewSubscription, snapshot::ViewAttemptPhase};
use rustx_events::types::RuntimeEvent;
use rustx_session::sqlite::query_work;
use rustx_transcript::message::types::{AssistantContentBlock, MessageBlock, UserSource};
use rustx_transcript::tools::types::{ToolCall, ToolExecutionStatus};
use std::time::Instant;
struct Measurement<'a>(&'a rustx_session::Session, Instant);
fn begin(store: &rustx_session::Session) -> Measurement<'_> {
    let db = store.lock().unwrap();
    query_work::capture_shared(&db);
    assert!(query_work::take_order().is_empty());
    drop(db);
    Measurement(store, Instant::now())
}
fn verb(sql: &str) -> String {
    sql.split_whitespace()
        .next()
        .unwrap()
        .trim_end_matches(';')
        .to_ascii_uppercase()
}

fn end(
    Measurement(store, start): Measurement<'_>,
    phase: &str,
    notifications: usize,
    entries: &[Arc<ViewTranscriptEntry>],
) {
    let elapsed_us = start.elapsed().as_micros();
    let db = store.lock().unwrap();
    let order = query_work::take_order();
    let totals = query_work::take_shared();
    query_work::finish_shared(&db);
    drop(db);
    let rows_all = totals.values().map(|w| w.rows).sum::<usize>();
    let rows = totals
        .values()
        .flat_map(|w| w.by_sql.iter())
        .filter(|(sql, _)| matches!(verb(sql).as_str(), "SELECT" | "WITH"))
        .map(|(_, (_, _, rows))| rows)
        .sum::<usize>();
    let mut vm_all = 0;
    let (mut select, mut pragma, mut dml, mut commits, mut read_commits, mut vm, mut begins) =
        (0, 0, 0, 0, 0, 0i64, 0);
    let mut writing = false;
    let mut rollbacks = 0;
    for (sql, steps) in order {
        assert!(steps > 0);
        vm_all += steps;
        let verb = verb(&sql);
        match verb.as_str() {
            "SELECT" | "WITH" => {
                select += 1;
                vm += steps;
            }
            "PRAGMA" => pragma += 1,
            "INSERT" | "DELETE" | "UPDATE" | "REPLACE" => {
                writing = true;
                vm += steps;
                dml += 1
            }
            "BEGIN" => begins += 1,
            "COMMIT" | "END" => {
                if std::mem::take(&mut writing) {
                    commits += 1
                } else {
                    read_commits += 1
                }
            }
            "ROLLBACK" => {
                assert!(!writing);
                rollbacks += 1;
            }
            _ => panic!("{sql}"),
        }
        if std::env::var_os("OBS_ORDER").is_some() {
            println!(
                "ORDER {phase} {steps} {}",
                sql.split_whitespace().collect::<Vec<_>>().join(" ")
            );
        }
    }
    assert!(!writing);
    assert_eq!(vm_all, totals.values().map(|w| w.steps).sum::<i64>());
    assert_eq!(begins, commits + read_commits + rollbacks);
    let bytes = if entries.is_empty() {
        0
    } else {
        serde_json::to_vec(entries).unwrap().len()
    };
    let encode_ns = if entries.is_empty() {
        0
    } else {
        let mut samples = [0; 11];
        for sample in &mut samples {
            let t = Instant::now();
            let size = serde_json::to_vec(entries).unwrap().len();
            *sample = t.elapsed().as_nanos();
            assert_eq!(size, bytes);
        }
        samples.sort_unstable();
        samples[5]
    };
    let older = phase.starts_with("history");
    println!(
        "\nPHASE {}",
        serde_json::json!({
            "phase":phase, "elapsed_us":elapsed_us, "notifications":notifications,
            "entries":entries.len(), "entries_bytes":bytes, "visible_entries": entries.len(),
            "visible_bytes":bytes, "encode_ns":encode_ns,
            "earlier":if older { entries.len() } else { 0 },
            "earlier_bytes":if older { bytes } else { 0 },
            "select":select, "pragma":pragma, "dml":dml, "commits":commits+read_commits,
            "write_commits":commits, "read_commits":read_commits, "rollbacks":rollbacks,
            "begins":begins, "rows":rows, "vm":vm, "rows_all":rows_all,"vm_all":vm_all,
        })
    );
}

struct Observer {
    sub: ViewSubscription,
    attachment: RuntimeAttachment,
}
fn answer(i: u64) -> String {
    format!("a{i:03}")
}

fn shows_answer(view: &ViewCheckpoint, answer: &str) -> bool {
    let Some(last) = view.snapshot.transcript.entries.last() else {
        return false;
    };
    let ViewTranscriptItem::Message {
        message: MessageBlock::Assistant(a),
    } = &last.item
    else {
        return false;
    };
    !a.aborted && matches!(&a.content[..], [AssistantContentBlock::Text(t)] if t.text == answer)
}

async fn through_answer(
    sub: &ViewSubscription,
    first: Option<ViewCheckpoint>,
    turn: u64,
) -> (usize, Arc<ViewCheckpoint>) {
    let expected = answer(turn);
    let mut initial = first.map(Arc::new);
    let mut received = 0;
    let mut cursor = None;
    loop {
        let view = match initial.take() {
            Some(view) => view,
            None => {
                let ViewDelivery::View(view) = sub.next_display(None).await else {
                    panic!("lost subscription before answer {expected}")
                };
                view
            }
        };
        received += 1;
        assert!(cursor.is_none_or(|last| view.cursor > last));
        if view
            .snapshot
            .attempt
            .as_ref()
            .is_some_and(|a| matches!(a.phase, ViewAttemptPhase::Settled { .. }))
            && shows_answer(&view, &expected)
        {
            return (received, view);
        }
        cursor = Some(view.cursor.clone());
    }
}

fn confirmed_page<'a>(
    view: &'a ViewCheckpoint,
    expected: &NativeAttemptSettlement,
) -> &'a ViewTranscriptPage {
    assert_eq!(
        view.snapshot.attempt.as_ref().unwrap().attempt_id.as_ref(),
        Some(&expected.attempt_id)
    );
    &view.snapshot.transcript
}

async fn mount(
    store: &rustx_session::Session,
    host: &ViewHost,
    watch: &mut Vec<Observer>,
    phase: &str,
    n: usize,
    expected: &NativeAttemptSettlement,
) -> ViewTranscriptPage {
    let start = begin(store);
    let mut received = 0;
    let mut snapshots = Vec::new();
    for _ in 0..n {
        let attachment = host.attach().unwrap();
        let view = attachment.checkpoint().unwrap();
        let sub = attachment.subscribe_view(view.cursor.clone()).unwrap();
        let (delivered, confirmed) = tokio::time::timeout(
            std::time::Duration::from_secs(15),
            through_answer(&sub, Some(view), expected.ordinal - 1),
        )
        .await
        .unwrap();
        received += delivered;
        snapshots.push(confirmed_page(&confirmed, expected).clone());
        watch.push(Observer { sub, attachment });
    }
    let page = snapshots.pop().unwrap();
    end(start, phase, received, &page.entries);
    for other in snapshots {
        assert_eq!(other.entries, page.entries);
    }
    page
}
fn verify(page: &ViewTranscriptPage, ids: &[crate::runtime::MessageId]) {
    let mut seen = vec![];
    let mut answers = Vec::new();
    for entry in page.entries.iter() {
        if let ViewTranscriptItem::Message { message } = &entry.item {
            match message {
                MessageBlock::User(u) if u.source == UserSource::Human => seen.push(u.id.clone()),
                MessageBlock::Assistant(a) => {
                    if let [AssistantContentBlock::Text(t)] = &a.content[..] {
                        assert!(!a.aborted);
                        answers.push(&t.text);
                    }
                }
                _ => {}
            }
        }
    }
    assert!(!seen.is_empty());
    assert!(
        ids.ends_with(&seen),
        "ids={ids:?} seen={seen:?} answers={answers:?}"
    );
    assert_eq!(answers.len(), seen.len());
    for (index, actual) in (ids.len() - seen.len()..ids.len()).zip(answers) {
        assert_eq!(*actual, answer(index as u64));
    }
    if ids.len() <= 4 {
        assert_eq!(ids, seen);
    }
}
async fn submit(
    runtime: &SessionDriver,
    host: &ViewHost,
    i: u64,
) -> (
    crate::runtime::MessageId,
    super::attempt::NativeAttemptSettlement,
) {
    let admission = host
        .submit_inbound(text_content(&format!("question {i}")))
        .await
        .unwrap();
    let receipt = runtime.attempt_settlement(i).await;
    assert_eq!(receipt.ordinal, i + 1);
    assert!(
        matches!(
            receipt.outcome,
            super::attempt::NativeAttemptOutcome::Completed
        ),
        "{receipt:?}"
    );
    (admission.message_id, receipt)
}

#[tokio::test(flavor = "current_thread")]
#[ignore]
async fn measure_submitted_turn() {
    let mode = std::env::var("OBS_MODE").unwrap_or_else(|_| "text".into());
    let count = std::env::var("OBS_COUNT")
        .unwrap_or_else(|_| "1".into())
        .parse::<usize>()
        .unwrap();
    assert!(matches!(mode.as_str(), "text" | "probe" | "history"));
    let history = mode == "history";
    let tool = mode == "probe";
    let warm = if history { 32 } else { 4 };
    let dir = tempfile::tempdir().unwrap();
    let (runtime, model) = scripted_driver(&dir, tool, warm).await;
    let host = ViewHost::new(ViewHostConfig {
        runtime: runtime.clone(),
    })
    .unwrap();
    runtime.activate();
    let store = runtime.store();
    let mut ids = vec![];
    let mut watch = vec![];
    for i in 0..warm - 1 {
        ids.push(submit(&runtime, &host, i).await.0);
    }
    let (id, mut latest) = submit(&runtime, &host, warm - 1).await;
    ids.push(id);
    if count > 0 || history {
        let page = mount(&store, &host, &mut watch, "first", 1, &latest).await;
        verify(&page, &ids);
        if count > 1 {
            verify(
                &mount(&store, &host, &mut watch, "more", count - 1, &latest).await,
                &ids,
            );
        }
        if history {
            let read = |p: &ViewTranscriptPage| {
                watch[0]
                    .attachment
                    .transcript_page(Some(p.next_cursor.clone().unwrap()), 32)
                    .unwrap()
            };
            let start = begin(&store);
            let older = read(&page);
            end(start, "history", 1, &older.entries);
            assert_eq!(older.entries.len(), 32);
            let start = begin(&store);
            let first = read(&older);
            end(start, "history-rest", 1, &first.entries);
            assert_eq!(first.entries.len(), 24);
            assert!(first.next_cursor.is_none());
            let entries: Vec<_> = [first, older, page]
                .into_iter()
                .flat_map(|p| p.entries)
                .collect();
            assert_eq!(entries.len(), 64);
            assert!(entries.windows(2).all(|w| w[0].cursor < w[1].cursor));
            for (i, pair) in entries.chunks_exact(2).enumerate() {
                let ViewTranscriptItem::Message {
                    message: MessageBlock::User(u),
                } = &pair[0].item
                else {
                    panic!("missing user")
                };
                assert_eq!(u.id, ids[i]);
                assert_eq!(u.content, text_content(&format!("question {i}")));
                let ViewTranscriptItem::Message {
                    message: MessageBlock::Assistant(a),
                } = &pair[1].item
                else {
                    panic!("missing answer")
                };
                assert!(
                    !a.aborted
                        && matches!(&a.content[..],[AssistantContentBlock::Text(t)] if t.text==answer(i as u64))
                );
            }
        }
    }
    if !history {
        let readers =
            futures_util::future::join_all(watch.iter().map(|o| through_answer(&o.sub, None, 4)));
        let start = begin(&store);
        let ((id, receipt), views) =
            tokio::time::timeout(std::time::Duration::from_secs(15), async {
                tokio::join!(submit(&runtime, &host, 4), readers)
            })
            .await
            .unwrap();
        end(
            start,
            "live",
            views.iter().map(|(n, _)| n).sum(),
            views
                .first()
                .map_or(&[][..], |(_, v)| &v.snapshot.transcript.entries[..]),
        );
        ids.push(id);
        for (_, v) in views {
            let page = confirmed_page(&v, &receipt);
            verify(page, &ids);
            let mut results = page.entries.iter().filter_map(|entry| match &entry.item {
                ViewTranscriptItem::Message {
                    message: MessageBlock::Tool(result),
                } => Some(result),
                _ => None,
            });
            if tool {
                let result = results.next().expect("probe result");
                assert_eq!(result.tool_call_id.as_str(), "call-probe");
                assert_eq!(result.tool_id.as_str(), "tool-probe");
                assert_eq!(result.result.status, ToolExecutionStatus::Success);
                assert!(result.result.content.is_empty());
            }
            assert!(results.next().is_none());
        }
        if count > 0 {
            let start = begin(&store);
            watch.clear();
            end(start, "detach", 0, &[]);
        }
        let start = begin(&store);
        let (id, receipt) = submit(&runtime, &host, 5).await;
        ids.push(id);
        latest = receipt;
        end(start, "gap", 0, &[]);
        if count > 0 {
            verify(
                &mount(&store, &host, &mut watch, "reconnect", 1, &latest).await,
                &ids,
            );
        }
    }

    if count > 0 {
        watch.clear();
        verify(
            &mount(&store, &host, &mut watch, "reopen", 1, &latest).await,
            &ids,
        );
    }
    assert_eq!(model.requests().len(), ids.len() + usize::from(tool));
    let events = event_history(&store);
    assert_eq!(events.iter().filter(|e|matches!(e,RuntimeEvent::ToolExecutionCompleted{result,..} if result.status==ToolExecutionStatus::Success&&result.content.is_empty())).count(),usize::from(tool));
    let canonical = store.load_canonical().unwrap();
    let users: Vec<_> = canonical
        .iter()
        .filter_map(|m| match m {
            MessageBlock::User(u) if u.source == UserSource::Human => Some(u.id.clone()),
            _ => None,
        })
        .collect();
    assert_eq!(users, ids);
    drop(watch);
    runtime.shutdown().await.unwrap();
}
async fn scripted_driver(
    dir: &tempfile::TempDir,
    tool: bool,
    warm: u64,
) -> (SessionDriver, Arc<FakeModel>) {
    let mut registry = ToolRegistry::new();
    registry
        .register(
            InstantTool::definition("tool-probe", "probe"),
            Arc::new(InstantTool),
        )
        .unwrap();
    let mut scripts: Vec<_> = (0..warm).map(|i| text_turn_script(&answer(i))).collect();
    if tool {
        scripts.push(
            tool_call_script(&ToolCall {
                id: ToolCallId::new("call-probe"),
                tool_id: ToolId::new("tool-probe"),
                name: "probe".into(),
                arguments: serde_json::json!({}),
                arguments_error: None,
            })
            .into_iter()
            .map(FakeStep::Emit)
            .collect(),
        );
    }
    scripts.extend([warm, warm + 1].map(|i| text_turn_script(&answer(i))));
    headless_runtime(dir, scripts, Some(registry), None).await
}

#[tokio::test(flavor = "current_thread")]
async fn reconnect_follows_a_checkpoint_behind_the_committed_attempt() {
    let dir = tempfile::tempdir().unwrap();
    let (runtime, _) = scripted_driver(&dir, false, 4).await;
    let host = ViewHost::new(ViewHostConfig {
        runtime: runtime.clone(),
    })
    .unwrap();
    runtime.activate();
    let mut ids = Vec::new();
    for i in 0..4 {
        ids.push(submit(&runtime, &host, i).await.0);
    }
    let attachment = host.attach().unwrap();
    host.projection_settled().await;
    let checkpoint = attachment.checkpoint().unwrap();
    verify(&checkpoint.snapshot.transcript, &ids);
    let (id, receipt) = submit(&runtime, &host, 4).await;
    ids.push(id);
    let sub = attachment
        .subscribe_view(checkpoint.cursor.clone())
        .unwrap();
    let (received, page) = tokio::time::timeout(
        std::time::Duration::from_secs(15),
        through_answer(&sub, Some(checkpoint), 4),
    )
    .await
    .unwrap();
    assert!(received > 1);
    verify(confirmed_page(&page, &receipt), &ids);
    runtime.shutdown().await.unwrap();
}
