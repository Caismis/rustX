use super::*;
use rustx_session::sqlite::query_work::{self, ScopeWork};

struct FixedTool;

impl ToolExecutor for FixedTool {
    fn start<'a>(
        &'a self,
        _invocation: ToolInvocation,
        context: ToolExecutionContext<'a>,
    ) -> rustx_host::tools::ToolExecutionHandle<'a> {
        rustx_host::tools::ToolExecutionHandle::settled_by_operation(
            Box::pin(async move {
                ToolExecutionResult {
                    todo_effects: Vec::new(),
                    deliveries: Vec::new(),
                    status: ToolExecutionStatus::Success,
                    content: vec![ToolResultContent::Text(TextBlock {
                        text: "fixed tool result\n".to_owned(),
                    })],
                    duration_ms: 0,
                    exit_code: None,
                    artifacts: Vec::new(),
                    truncation: None,
                    workflow: None,
                    managed_output: None,
                }
            }),
            context.cancellation.clone(),
        )
    }

    fn progress_capability(&self) -> ToolProgressCapability {
        ToolProgressCapability::None
    }
}

fn fixed_tool() -> ToolDefinition {
    ToolDefinition {
        output_schema: None,
        id: ToolId::new("tool-read"),
        name: "read".to_owned(),
        description: String::new(),
        input_schema: serde_json::json!({"type": "object"}).into(),
        execution_policy: ToolExecutionPolicy::ForegroundOnly,
        replay_policy: ToolReplayPolicy::Never,
        origin: ToolOrigin::Builtin,
    }
}

pub(super) fn tool_call_step(turn: usize, definition: &ToolDefinition) -> Vec<GatedStep> {
    let id = ToolCallId::new(format!("read-{turn:08}"));
    let arguments = r#"{"path":"fixture.txt"}"#;
    vec![
        GatedStep::Emit(ModelEvent::Started),
        GatedStep::Emit(ModelEvent::ToolCallStarted {
            block_index: ContentBlockIndex::new(0),
            call: rustx_transcript::tools::types::ToolCallStart {
                id: id.clone(),
                tool_id: definition.id.clone(),
                name: definition.name.clone(),
            },
        }),
        GatedStep::Emit(ModelEvent::ToolCallArgumentsDelta {
            block_index: ContentBlockIndex::new(0),
            call_id: id.clone(),
            arguments_delta: arguments.to_owned(),
        }),
        GatedStep::Emit(ModelEvent::ToolCallCompleted {
            block_index: ContentBlockIndex::new(0),
            call: ToolCall {
                id,
                tool_id: definition.id.clone(),
                name: definition.name.clone(),
                arguments: serde_json::from_str(arguments).unwrap(),
                arguments_error: None,
            },
        }),
        GatedStep::Emit(ModelEvent::Completed {
            finish_reason: ModelFinishReason::ToolCalls,
            usage: None,
        }),
    ]
}

#[derive(Debug, Default)]
struct TurnWork {
    sql: std::collections::BTreeMap<&'static str, ScopeWork>,
    source_signals: usize,
    views: usize,
    deltas: usize,
    full_views: usize,
    max_bytes: usize,
    delivered_bytes: usize,
    wire_bytes: usize,
    transport_bytes: usize,
    transport_payload_bytes: usize,
}

fn count_view(
    work: &mut TurnWork,
    previous: &mut Option<Arc<ViewCheckpoint>>,
    delivery: &ViewDelivery,
) {
    let view = delivery.view().expect("view or delta");
    let (bytes, payload) = crate::app_server::transport::view_notification_work(view);
    work.views += 1;
    match delivery {
        ViewDelivery::Delta {
            delta,
            encoded_delta,
            view: target,
        } => {
            if let Some(base) = previous.as_ref()
                && base.cursor == delta.base_cursor
            {
                assert_eq!(
                    delta.apply(base).expect("real turn delta applies cleanly"),
                    **target,
                    "real turn delta round-trip mismatch"
                );
            }
            work.deltas += 1;
            work.wire_bytes += encoded_delta.len();
        }
        ViewDelivery::View { encoded_view, .. } => {
            work.full_views += 1;
            work.wire_bytes += encoded_view.len();
        }
        _ => unreachable!(),
    }
    *previous = Some(Arc::clone(view));
    work.max_bytes = work.max_bytes.max(bytes);
    work.transport_bytes += bytes;
    work.transport_payload_bytes += payload;
    work.delivered_bytes += serde_json::to_vec(view.as_ref()).unwrap().len();
}

const WARM_TURNS: usize = 3;
const MEASURED_TURNS: usize = 8;

async fn measure_turns(tool: bool) -> TurnWork {
    let turns = WARM_TURNS + MEASURED_TURNS;
    let definition = fixed_tool();
    let mut registry = ToolRegistry::new();
    if tool {
        registry
            .register(definition.clone(), Arc::new(FixedTool))
            .unwrap();
    }
    let scripts = (0..turns)
        .flat_map(|turn| {
            if tool {
                vec![tool_call_step(turn, &definition), one_turn_stop()]
            } else {
                vec![one_turn_stop()]
            }
        })
        .collect();
    let (adapter, fixture) = host_fixture(scripts, registry, status_engine()).await;
    let inner = fixture.host.weak_inner().upgrade().unwrap();

    let store = fixture.store.clone().unwrap();
    let attachment = fixture.host.attach().unwrap();
    let initial = fixture.host.checkpoint().unwrap();
    let subscription = attachment.subscribe_view(initial.cursor).unwrap();
    let mut work = TurnWork::default();
    let mut previous = None;
    let mut initial_signals = 0;
    for turn in 0..turns {
        if turn == WARM_TURNS {
            fixture.host.projection_settled().await;
            while let delivery @ (ViewDelivery::View { .. } | ViewDelivery::Delta { .. }) =
                subscription.try_next()
            {
                previous = delivery.view().cloned();
            }
            store.begin_shared_query_work();

            work = TurnWork::default();
            initial_signals = inner.pending.source_signal_count();
        }
        fixture
            .host
            .submit_inbound(submit_content(&format!("turn {turn}")))
            .await
            .unwrap();
        tokio::time::timeout(STREAM_LIVENESS_GUARD, async {
            loop {
                let delivery = subscription.next().await;
                let view = delivery.view().expect("turn view").clone();
                count_view(&mut work, &mut previous, &delivery);
                if settled(&view) {
                    break;
                }
            }
        })
        .await
        .unwrap();
        fixture.host.projection_settled().await;
        while let delivery @ (ViewDelivery::View { .. } | ViewDelivery::Delta { .. }) =
            subscription.try_next()
        {
            count_view(&mut work, &mut previous, &delivery);
        }
    }
    for (scope, measured) in query_work::take_shared() {
        work.sql.insert(scope, measured);
    }
    store.finish_shared_query_work();
    work.source_signals = inner.pending.source_signal_count() - initial_signals;

    assert_eq!(adapter.requests().len(), turns * if tool { 2 } else { 1 });
    fixture.runtime.shutdown().await.unwrap();
    work
}

#[allow(
    clippy::cast_precision_loss,
    reason = "per-turn averages of small test counts"
)]
fn report(kind: &str, work: &TurnWork) {
    let per_turn = |value: f64| value / MEASURED_TURNS as f64;
    for (scope, sql) in &work.sql {
        eprintln!(
            "{kind} turn work scope={scope} calls/turn={:.2} statements/turn={:.1} steps/turn={:.1} rows/turn={:.1} transactions/turn={:.2}",
            per_turn(sql.entries as f64),
            per_turn(sql.statements as f64),
            per_turn(sql.steps as f64),
            per_turn(sql.rows as f64),
            per_turn(sql.transactions as f64),
        );
        if std::env::var_os("RUSTX_TURN_WORK_SQL").is_some() {
            let mut statements: Vec<_> = sql.by_sql.iter().collect();
            statements.sort_by_key(|(_, work)| std::cmp::Reverse(work.1));
            for (text, (calls, steps, rows)) in statements.into_iter().take(60) {
                eprintln!(
                    "  {kind}/{scope} calls/turn={:.2} steps/turn={:.1} rows/turn={:.1} {}",
                    per_turn(*calls as f64),
                    per_turn(*steps as f64),
                    per_turn(*rows as f64),
                    text.chars().take(220).collect::<String>()
                );
            }
        }
    }
    eprintln!(
        "{kind} turn work views/turn={:.2} (deltas/turn={:.2} full/turn={:.2}) wire_bytes/turn={:.1} delivered_json_bytes/turn={:.1} transport_json_bytes/turn={:.1} transport_payload_bytes/turn={:.1} max_frame_bytes={}",
        per_turn(work.views as f64),
        per_turn(work.deltas as f64),
        per_turn(work.full_views as f64),
        per_turn(work.wire_bytes as f64),
        per_turn(work.delivered_bytes as f64),
        per_turn(work.transport_bytes as f64),
        per_turn(work.transport_payload_bytes as f64),
        work.max_bytes
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn fixed_turn_observation_work() {
    for (kind, tool) in [("text", false), ("tool", true)] {
        let work = measure_turns(tool).await;
        report(kind, &work);
        assert!(work.views >= MEASURED_TURNS);
        assert!(work.max_bytes <= crate::app_server::transport::MAX_MESSAGE_BYTES);
        assert!(work.transport_bytes > work.transport_payload_bytes);
        let events: usize = work
            .sql
            .values()
            .flat_map(|scope| &scope.by_sql)
            .filter(|(sql, _)| sql.starts_with("INSERT INTO entries("))
            .map(|(_, work)| work.0)
            .sum();
        let drains = work
            .sql
            .get("journal_drain")
            .map_or(0, |scope| scope.transactions);
        eprintln!(
            "{kind} measured source work: events={events} signals={} drain_transactions={drains}",
            work.source_signals
        );
        // Bound actual SQL reads by this queue's signals, not event count or
        // the scheduling-dependent amount of coalescing between them.
        assert!(
            drains <= work.source_signals,
            "{kind}: {drains} source read transactions for {} signals and {events} events",
            work.source_signals
        );
        assert_eq!(
            work.sql
                .get("prepared_lock")
                .map_or(0, |scope| scope.transactions),
            0,
            "{kind}: committed witnesses already carry the tool field extent"
        );
        assert_eq!(
            work.sql
                .get("retired_checkpoint_head")
                .map_or(0, |scope| scope.statements),
            0
        );
    }
}
