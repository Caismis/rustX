//! Successful outer SQLite write commits of one warmed production turn.
//!
//! The scenario drives the same path the App Server uses for a user prompt:
//! `RuntimeClientHost::submit_inbound` accepts inbound, the Conversation
//! Runtime admits and executes the Attempt, the model settles, and a
//! registered builtin Tool executes before the answer settles. Each measured
//! turn starts from a warmed, idle Conversation (one prior text turn already
//! settled and projected) and ends after the Runtime Client reports
//! `AttemptSettled` and projection is settled.
//!
//! Counts come from [`commit_counter`], which installs one hook at every
//! file-backed SQLite connection open in `rustx-durable` and counts the path-matching
//! outer commits SQLite actually performs. Savepoint releases never reach the
//! hook, and read-only transactions never commit. The hook is compiled away
//! in production.
//!
//! The publication coalescer uses a frozen [`ManualMonotonicClock`], so the
//! 100 ms latency deadline cannot fire during a turn: partial-publication
//! flushes are exactly zero and the only publication commit is the stream
//! terminal. That removes the only wall-clock dependency from the cadence.
//!
//! Each row is one outer write commit in the warmed production turn.
//!
//! | Commit | Text turn | One-tool turn |
//! | ---: | --- | --- |
//! | 1 | Accept input, adopt the batch, start attempt and turn | Same |
//! | 2 | Start model request | Same |
//! | 3 | Settle answer, complete turn and attempt | Settle tool call, request and start authorized tool |
//! | 4 | | Complete tool, commit results, complete turn and start next turn |
//! | 5 | | Start answer request |
//! | 6 | | Settle answer, complete turn and attempt |

use super::*;
use crate::durable::sqlite::commit_counter;
use crate::runtime::ManualMonotonicClock;

/// Reads one workspace-relative text file through the real Tool lifecycle.
struct FileReadTool;

impl ToolExecutor for FileReadTool {
    fn start<'a>(
        &'a self,
        invocation: ToolInvocation,
        context: ToolExecutionContext<'a>,
    ) -> crate::tools::executor::ToolExecutionHandle<'a> {
        let cancellation = context.cancellation.clone();
        crate::tools::executor::ToolExecutionHandle::settled_by_operation(
            Box::pin(async move {
                let path = invocation
                    .arguments
                    .get("path")
                    .and_then(serde_json::Value::as_str)
                    .unwrap_or_default();
                context.progress.report(crate::tools::types::ToolProgress {
                    message: Some("reading file".into()),
                    completed: None,
                    total: None,
                });
                let text = std::fs::read_to_string(context.workspace.root().join(path))
                    .unwrap_or_else(|error| format!("read failed: {error}"));
                ToolExecutionResult {
                    todo_effects: Vec::new(),
                    deliveries: Vec::new(),
                    status: ToolExecutionStatus::Success,
                    content: vec![ToolResultContent::Text(TextBlock { text })],
                    duration_ms: 0,
                    exit_code: None,
                    artifacts: Vec::new(),
                    truncation: None,
                    workflow: None,
                    managed_output: None,
                }
            }),
            cancellation,
        )
    }

    fn progress_capability(&self) -> ToolProgressCapability {
        ToolProgressCapability::Meaningful
    }
}

fn file_read_definition() -> ToolDefinition {
    ToolDefinition {
        output_schema: None,
        id: ToolId::new("tool-commit-read"),
        name: "commit_read".to_owned(),
        description: "Read one workspace-relative UTF-8 file".to_owned(),
        input_schema: serde_json::json!({
            "type": "object",
            "properties": {"path": {"type": "string"}},
            "required": ["path"],
            "additionalProperties": false
        })
        .into(),
        execution_policy: ToolExecutionPolicy::ForegroundOnly,
        replay_policy: ToolReplayPolicy::Never,
        origin: crate::scripted_suites::common::fixture_origin("commit_read"),
    }
}

fn tool_call_step(definition: &ToolDefinition) -> Vec<GatedStep> {
    let id = ToolCallId::new("commit-read-call");
    let arguments = serde_json::json!({"path": "commit-count.txt"});
    vec![
        GatedStep::Emit(ModelEvent::Started),
        GatedStep::Emit(ModelEvent::ToolCallStarted {
            block_index: ContentBlockIndex::new(0),
            call: crate::tools::types::ToolCallStart {
                id: id.clone(),
                tool_id: definition.id.clone(),
                name: definition.name.clone(),
            },
        }),
        GatedStep::Emit(ModelEvent::ToolCallArgumentsDelta {
            block_index: ContentBlockIndex::new(0),
            call_id: id.clone(),
            arguments_delta: arguments.to_string(),
        }),
        GatedStep::Emit(ModelEvent::ToolCallCompleted {
            block_index: ContentBlockIndex::new(0),
            call: ToolCall {
                id,
                tool_id: definition.id.clone(),
                name: definition.name.clone(),
                arguments,
                arguments_error: None,
            },
        }),
        GatedStep::Emit(ModelEvent::Completed {
            finish_reason: ModelFinishReason::ToolCalls,
            usage: None,
        }),
    ]
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct TurnCommits {
    commits: u64,
    wal_bytes: u64,
}

#[allow(clippy::too_many_lines)] // one complete deterministic fixture boundary
async fn measure_turn(tool: bool, queue_follow_up: bool, edit_and_remove: bool) -> TurnCommits {
    let definition = file_read_definition();
    let mut registry = ToolRegistry::new();
    if tool {
        registry
            .register(definition.clone(), Arc::new(FileReadTool))
            .expect("register the fixture read tool");
    }
    let (release, gate) = model_release();
    let scripts = if tool {
        vec![
            one_turn_stop(),
            tool_call_step(&definition),
            one_turn_stop(),
        ]
    } else if queue_follow_up {
        let mut busy = one_turn_stop();
        busy.insert(1, GatedStep::ParkUntilReleased(gate));
        vec![one_turn_stop(), busy, one_turn_stop()]
    } else {
        vec![one_turn_stop(), one_turn_stop()]
    };
    let (adapter, fixture) = host_fixture_before_activation(
        scripts,
        registry,
        status_engine(),
        false,
        Some(Arc::new(ManualMonotonicClock::new())),
        None,
    )
    .await;
    fixture.runtime.activate();
    await_fixture_activation(&fixture.host).await;

    // The real Tool reads a real file, so the measured turn includes a
    // successful builtin read rather than a fabricated result.
    std::fs::write(
        fixture.directory.path().join("workspace/commit-count.txt"),
        "warmed turn read\n",
    )
    .expect("write the fixture source file");

    let (attachment, _) = fixture
        .host
        .attach(crate::runtime_client::RUNTIME_CLIENT_PROTOCOL_VERSION)
        .expect("attach");
    let checkpoint = fixture.host.checkpoint().expect("checkpoint");
    let subscription = attachment
        .subscribe_events(checkpoint.cursor)
        .expect("subscribe");

    // Warm the Conversation: one complete text turn settles and projects.
    fixture
        .host
        .submit_inbound(submit_content("warm the conversation"))
        .await
        .expect("warm inbound");
    receive_until(&subscription, |event| {
        matches!(
            event.event.as_ref(),
            RuntimeClientEvent::AttemptSettled { .. }
        )
    })
    .await;
    fixture.host.projection_settled().await;
    while let EventDelivery::Event(_) = subscription.try_next() {}

    // Start each measured turn from an empty WAL so the byte delta is the
    // turn's own physical write volume. The checkpoint is outside the
    // observation and outside the measured turn.
    fixture
        .store
        .as_ref()
        .expect("durable store")
        .lock()
        .expect("store lock")
        .query_row("PRAGMA wal_checkpoint(TRUNCATE)", [], |_| Ok(()))
        .expect("truncate WAL");
    let observation = commit_counter::observe(fixture.directory.path());

    fixture
        .host
        .submit_inbound(submit_content(if tool {
            "use the read tool, then answer"
        } else {
            "answer briefly"
        }))
        .await
        .expect("measured inbound");
    if queue_follow_up {
        await_adapter_request_count(&adapter, 2).await;
        let queue = |text: &str| {
            let RuntimeClientResult::InboundAccepted {
                inbound_sequence, ..
            } = fixture
                .host
                .inner
                .queue_inbound(
                    vec![crate::message::UserContentBlock::Text(TextBlock {
                        text: text.into(),
                    })],
                    &uuid::Uuid::new_v4().to_string(),
                )
                .expect("queue while the measured request is busy")
            else {
                panic!("expected inbound acceptance")
            };
            crate::durable::PendingInboundRef {
                sequence: inbound_sequence,
                revision: 0,
            }
        };
        let editable = queue("answer the follow-up");
        assert_eq!(adapter.requests().len(), 2);
        if edit_and_remove {
            let removable = queue("discard this follow-up");
            let mut pause = fixture.runtime.pause_next_attempt_before_request_start();
            release.send_replace(true);
            pause.await_park(1).await;
            assert!(matches!(
                fixture
                    .host
                    .inner
                    .edit_pending(&editable, "edited follow-up", "fixture-edit")
                    .unwrap(),
                crate::durable::PendingMutationOutcome::Applied { .. }
            ));
            assert!(matches!(
                fixture.host.inner.remove_pending(&removable).unwrap(),
                crate::durable::PendingMutationOutcome::Applied { .. }
            ));
            assert_eq!(adapter.requests().len(), 2);
            pause.release();
            pause.await_park(2).await;
            pause.release();
        } else {
            release.send_replace(true);
        }
    }
    for _ in 0..=usize::from(queue_follow_up) {
        receive_until(&subscription, |event| {
            matches!(
                event.event.as_ref(),
                RuntimeClientEvent::AttemptSettled { .. }
            )
        })
        .await;
    }
    fixture.host.projection_settled().await;
    while let EventDelivery::Event(_) = subscription.try_next() {}

    let measured = TurnCommits {
        commits: observation.commits(),
        wal_bytes: observation.wal_bytes(),
    };
    drop(observation);

    let requests = adapter.requests();
    assert_eq!(requests.len(), 2 + usize::from(tool || queue_follow_up));
    if edit_and_remove {
        let request = requests.last().expect("follow-up request");
        let mut text = request.messages.iter().filter_map(|message| {
            let Some(crate::message::MessageBlock::User(user)) = message.as_canonical() else {
                return None;
            };
            let [crate::message::UserContentBlock::Text(block)] = user.content.as_slice() else {
                return None;
            };
            block
                .text
                .contains("follow-up")
                .then_some(block.text.as_str())
        });
        assert_eq!(text.next(), Some("edited follow-up"));
        assert_eq!(text.next(), None);
    }
    fixture.runtime.shutdown().await.expect("shutdown");
    measured
}

/// Hold each provider segment open while advancing the same clock as the
/// publication timer. The oversized delta forces a live release immediately.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn held_partials_commit_once_per_elapsed_second() {
    for seconds in [0, 2] {
        let clock = Arc::new(ManualMonotonicClock::new());
        let mut script = vec![GatedStep::Emit(ModelEvent::Started)];
        let mut boundaries = Vec::new();
        for _ in 0..=seconds {
            let (signal, reached) = tokio::sync::oneshot::channel();
            let (release, gate) = model_release();
            script.extend([
                GatedStep::Emit(ModelEvent::TextDelta {
                    block_index: ContentBlockIndex::new(0),
                    text: "x".repeat(65_536),
                }),
                GatedStep::Signal(signal),
                GatedStep::ParkUntilReleased(gate),
            ]);
            boundaries.push((reached, release));
        }
        script.push(GatedStep::Emit(ModelEvent::Completed {
            finish_reason: ModelFinishReason::Stop,
            usage: None,
        }));
        let (_, fixture) = host_fixture_before_activation(
            vec![script],
            ToolRegistry::new(),
            status_engine(),
            false,
            Some(clock.clone()),
            None,
        )
        .await;
        fixture.runtime.activate();
        await_fixture_activation(&fixture.host).await;
        let counter = commit_counter::observe(fixture.directory.path());
        fixture
            .host
            .submit_inbound(submit_content("stream"))
            .await
            .unwrap();
        for (index, (reached, release)) in boundaries.into_iter().enumerate() {
            reached.await.unwrap();
            let expected = 2 + index as u64;
            clock.advance(999);
            assert_eq!(
                counter.commits(),
                expected,
                "live release before the deadline"
            );
            if index < seconds {
                clock.advance(1);
                tokio::time::timeout(std::time::Duration::from_secs(5), async {
                    while counter.commits() == expected {
                        tokio::task::yield_now().await;
                    }
                })
                .await
                .expect("held prefix checkpoint");
                assert_eq!(counter.commits(), expected + 1);
            }
            release.send_replace(true);
        }
        fixture.runtime.attempt_settlement(0).await;
        assert_eq!(
            counter.commits(),
            3 + seconds as u64,
            "settlement replaces the last held prefix"
        );
        fixture.runtime.shutdown().await.unwrap();
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn warmed_production_turn_commits_are_fixed() {
    let text = measure_turn(false, false, false).await;
    let tool = measure_turn(true, false, false).await;
    eprintln!(
        "production turn commits: text={} wal_bytes={} tool={} wal_bytes={}",
        text.commits, text.wal_bytes, tool.commits, tool.wal_bytes
    );
    assert_eq!(text.commits, 3, "one warmed text turn");
    assert_eq!(tool.commits, 6, "one warmed one-tool turn");
    assert!((1..=57_384).contains(&text.wal_bytes));
    assert!((1..=124_384).contains(&tool.wal_bytes));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn warmed_busy_turn_and_queued_follow_up_commits_are_fixed() {
    let busy = measure_turn(false, true, false).await;
    eprintln!(
        "production busy-path commits: busy={} wal_bytes={}",
        busy.commits, busy.wal_bytes
    );
    assert_eq!(
        busy.commits, 6,
        "text turn plus input queued while busy and its follow-up"
    );
    assert!((1..=117_952).contains(&busy.wal_bytes));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn edited_and_removed_busy_inputs_discard_prepared_request() {
    measure_turn(false, true, true).await;
}
