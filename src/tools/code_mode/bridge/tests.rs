use std::collections::VecDeque;
use std::sync::Mutex;
use std::time::Duration;

use rustx_code_mode_protocol::Request;
use serde_json::json;
use tokio::sync::{Barrier, Notify};

use super::*;
use crate::runtime::cancellation::CancellationSignal;
use crate::runtime::types::CancellationReason;

#[derive(Default)]
struct TestController {
    refuse_ack: Option<u32>,
    cancel_at_park: Option<CancellationSignal>,
    receipts: BTreeMap<RequestId, u64>,
    deliveries: Mutex<Vec<Delivery>>,
    replay: Mutex<VecDeque<Delivery>>,
    park: Option<Notify>,
    restarted: std::sync::atomic::AtomicBool,
}

impl Controller for TestController {
    fn completion_order(&self, id: RequestId) -> Option<u64> {
        self.receipts.get(&id).copied()
    }
    fn deadline(&self) -> Option<Instant> {
        None
    }
    fn issued(&self, _: RequestId, _: &Request) -> Result<(), Stop> {
        Ok(())
    }
    fn checkpoint(&self, frontier: Frontier, _: bool) -> Result<(), Stop> {
        if self.refuse_ack == Some(frontier.delivered) {
            return Err(Stop::Control("checkpoint refused".into()));
        }
        Ok(())
    }
    fn delivery(&self, id: RequestId, reply: Reply) -> Result<Delivery, Stop> {
        let mut deliveries = self.deliveries.lock().unwrap();
        let sequence = u32::try_from(deliveries.len() + 1).unwrap();
        let result = Delivery {
            id,
            sequence,
            time_ms: sequence.into(),
            reply,
        };
        deliveries.push(result.clone());
        Ok(result)
    }
    fn replay(&self) -> Result<Option<Delivery>, Stop> {
        Ok(self.replay.lock().unwrap().pop_front())
    }
    fn dispatch(&self, _: RequestId) -> Result<bool, Stop> {
        Ok(true)
    }
    fn park(&self) -> Result<bool, Stop> {
        if let Some(signal) = &self.cancel_at_park {
            signal.cancel();
            return Ok(true);
        }
        if let Some(wake) = &self.park {
            assert!(!self.restarted.load(std::sync::atomic::Ordering::SeqCst));
            wake.notify_one();
            return Ok(true);
        }
        Ok(false)
    }
    fn changed(&self) -> BoxFuture<'_, ()> {
        Box::pin(std::future::pending())
    }
    fn restart(&self) -> Result<(), Stop> {
        *self.replay.lock().unwrap() = self.deliveries.lock().unwrap().clone().into();
        assert!(
            !self
                .restarted
                .swap(true, std::sync::atomic::Ordering::SeqCst)
        );
        Ok(())
    }
}

fn cancellation(signal: CancellationSignal) -> ExecutionCancellation {
    ExecutionCancellation::detached(signal, CancellationReason::ParentCancelled)
        .with_hard_deadline(tokio::time::Instant::now() + Duration::from_secs(25))
}

#[tokio::test]
async fn real_worker_finishes_only_after_selected_output_and_reap() {
    let cancellation = ExecutionCancellation::detached(
        CancellationSignal::new(),
        CancellationReason::ParentCancelled,
    );
    assert!(cancellation.hard_deadline().is_none());
    let (trigger, children) = cancellation.child_execution();
    let stop = |cause| trigger.cancel(cause);
    let request = |id, request| {
        Box::pin(async move {
            assert_eq!(id, 1);
            assert!(matches!(request, Request::Call { .. }));
            Response::Reply(Reply::Fulfilled {
                value: json!({"seq":u64::MAX, "body":"x".repeat(1_500_000)}),
            })
        }) as BoxFuture<'_, Response>
    };
    let mut outputs = Vec::new();
    let terminal = Run {
            environment:Environment {start_ms:0,seed:1},
            controller:&TestController::default(),
        executable: crate::tools::code_mode::process::executable(),
        code: "const data = await tools.read({}); store('bytes', data.body.length); return [load('start'), data.seq];".into(),
        store: BTreeMap::from([("start".into(), json!(false))]),
        cancellation: &cancellation,
        child_cancellation: &children,
        request: &request,
        stop_children: &stop,
        write_pending: None,
    }
    .execute(|output| {
        outputs.push(output);
        Ok(())
    })
    .await;
    assert!(matches!(terminal, Stop::Finished(changes) if changes.set["bytes"] == 1_500_000));
    assert_eq!(
        outputs,
        vec![Output::Return {
            value: json!([false, u64::MAX])
        }]
    );
}

#[tokio::test]
async fn two_waiting_workers_get_a_nested_result_or_immediate_capacity_failure() {
    use crate::tools::code_mode::process::{TEST_CAPACITY, executable};

    let waiting = &Barrier::new(2);
    let parent = |limited: bool| async move {
        let signal = cancellation(CancellationSignal::new());
        let (trigger, children) = signal.child_execution();
        let request = |_, call| {
            let children = &children;
            Box::pin(async move {
                assert!(matches!(call, Request::Call { .. }));
                waiting.wait().await;
                let (nested_trigger, nested_children) = children.child_execution();
                let business = |_, _| {
                    assert!(!limited, "a refused worker dispatched a business call");
                    Box::pin(async { Response::Reply(Reply::Fulfilled { value: json!(42) }) })
                        as BoxFuture<'_, Response>
                };
                let stop = |cause| nested_trigger.cancel(cause);
                let nested_controller = TestController::default();
                let nested = Run {
                    environment: Environment {
                        start_ms: 0,
                        seed: 1,
                    },
                    controller: &nested_controller,
                    executable: if limited {
                        PathBuf::new()
                    } else {
                        executable()
                    },
                    code: "store('answer', await tools.read({}));".into(),
                    store: BTreeMap::new(),
                    cancellation: children,
                    child_cancellation: &nested_children,
                    request: &business,
                    stop_children: &stop,
                    write_pending: None,
                };
                let available = if limited { 0 } else { usize::MAX };
                let result = TEST_CAPACITY
                    .scope(available, nested.execute(|_| Ok(())))
                    .await;
                let value = match result {
                    Stop::CapacityUnavailable if limited => json!("capacity"),
                    Stop::Finished(changes) if !limited => changes.set["answer"].clone(),
                    _ => panic!("nested admission or physical settlement failed"),
                };
                Response::Reply(Reply::Fulfilled { value })
            }) as BoxFuture<'_, Response>
        };
        let stop = |cause| trigger.cancel(cause);
        let result = Run {
            environment: Environment {
                start_ms: 0,
                seed: 1,
            },
            controller: &TestController::default(),
            executable: executable(),
            code: "store('result', await tools.delegate({}));".into(),
            store: BTreeMap::new(),
            cancellation: &signal,
            child_cancellation: &children,
            request: &request,
            stop_children: &stop,
            write_pending: None,
        }
        .execute(|_| Ok(()))
        .await;
        let Stop::Finished(changes) = result else {
            panic!("parent did not settle")
        };
        changes.set["result"].clone()
    };
    let results = tokio::time::timeout(Duration::from_secs(20), async {
        tokio::join!(parent(false), parent(true))
    })
    .await
    .unwrap();
    assert_eq!(results, (json!(42), json!("capacity")));
}

#[tokio::test(start_paused = true)]
async fn start_frame_uses_remaining_parent_budget() {
    let parent = ExecutionCancellation::detached(
        CancellationSignal::new(),
        CancellationReason::ParentCancelled,
    );
    let budget = Duration::from_hours(25);
    let deadline = tokio::time::Instant::now() + budget;
    let parent = parent.with_hard_deadline(deadline);
    let (_, child) = parent.child_execution();
    let child = child.with_hard_deadline(deadline + Duration::from_secs(1));
    tokio::time::advance(Duration::from_millis(500)).await;
    assert_eq!(
        remaining_timeout(child.hard_deadline().unwrap())
            .duration()
            .as_millis(),
        budget.as_millis() - 500
    );
}

#[tokio::test]
async fn real_worker_stop_drains_admitted_children_during_reply_backpressure() {
    let signal = CancellationSignal::new();
    let cancellation = cancellation(signal.clone());
    let (trigger, children) = cancellation.child_execution();
    let stop = |cause| trigger.cancel(cause);
    let child_entered = Notify::new();
    let write_pending = Arc::new(Notify::new());
    let child_stopping = Notify::new();
    let finish_child = Barrier::new(2);
    let controller = TestController::default();
    let finished = Mutex::new(false);
    let request = |_, request| {
        let child_entered = &child_entered;
        let child_stopping = &child_stopping;
        let children = &children;
        let finish_child = &finish_child;
        Box::pin(async move {
            match request {
                Request::Call { .. } => {
                    child_entered.notify_one();
                    children.cancelled().await;
                    child_stopping.notify_one();
                    finish_child.wait().await;
                    Response::Reply(Reply::Fulfilled {
                        value: json!({"status":"cancelled"}),
                    })
                }
                Request::Discover { arguments, .. } if arguments.is_empty() => {
                    Response::Reply(Reply::Fulfilled { value: json!(null) })
                }
                Request::Discover { .. } => Response::Reply(Reply::Fulfilled {
                    value: json!("x".repeat(1_500_000)),
                }),
            }
        }) as BoxFuture<'_, Response>
    };
    let run = async {
        let terminal = Run {
            environment: Environment {
                start_ms: 0,
                seed: 1,
            },
            controller: &controller,
            executable: crate::tools::code_mode::process::executable(),
            code: r"tools.blocked({}); await api('next'); for (;;) {}".into(),
            store: BTreeMap::new(),
            cancellation: &cancellation,
            child_cancellation: &children,
            request: &request,
            stop_children: &stop,
            write_pending: Some(write_pending.clone()),
        }
        .execute(|_| panic!("a stopped worker produced output"))
        .await;
        *finished.lock().unwrap() = true;
        terminal
    };
    let checkpoints = async {
        child_entered.notified().await;
        write_pending.notified().await;
        signal.cancel();
        child_stopping.notified().await;
        assert!(
            !*finished.lock().unwrap(),
            "parent completed while a child still owned settlement"
        );
        finish_child.wait().await;
    };
    let (terminal, ()) = tokio::time::timeout(Duration::from_secs(15), async {
        tokio::join!(run, checkpoints)
    })
    .await
    .expect("stop does not depend on worker reading IPC");
    assert!(matches!(
        terminal,
        Stop::Cancelled(ToolCancellationCause::Attempt(
            CancellationReason::ParentCancelled
        ))
    ));
}

#[tokio::test]
async fn real_worker_cannot_catch_and_replace_a_native_unknown_outcome() {
    let cancellation = cancellation(CancellationSignal::new());
    let (trigger, children) = cancellation.child_execution();
    let stop = |cause| trigger.cancel(cause);
    let request = |_, request| {
        Box::pin(async move {
            assert!(matches!(request, Request::Call { .. }));
            Response::Stop(Stop::Unknown("native write outcome unknown".into()))
        }) as BoxFuture<'_, Response>
    };
    let terminal = Run {
        environment: Environment {
            start_ms: 0,
            seed: 1,
        },
        controller: &TestController::default(),
        executable: crate::tools::code_mode::process::executable(),
        code: "try { await tools.write({}); } catch {} return true;".into(),
        store: BTreeMap::new(),
        cancellation: &cancellation,
        child_cancellation: &children,
        request: &request,
        stop_children: &stop,
        write_pending: None,
    }
    .execute(|_| panic!("unknown outcome cannot produce a successful return"))
    .await;
    assert!(matches!(terminal, Stop::Unknown(detail) if detail == "native write outcome unknown"));
}

#[tokio::test]
async fn return_exit_and_rejection_all_drain_children_and_preserve_native_uncertainty() {
    for body in [
        "tools.ask({}); await tools.ok({}); return;",
        "tools.ask({}); await tools.ok({}); exit();",
        "await Promise.all([tools.ask({}), tools.fail({})]);",
    ] {
        let cancellation = cancellation(CancellationSignal::new());
        let (trigger, children) = cancellation.child_execution();
        let stop = |cause| trigger.cancel(cause);
        let request = |_, request| {
            let children = &children;
            Box::pin(async move {
                let Request::Call { path, .. } = request else {
                    panic!("expected tool call")
                };
                if path[0] == "ok" {
                    return Response::Reply(Reply::Fulfilled { value: json!(true) });
                }
                if path[0] == "fail" {
                    return Response::Reply(Reply::Rejected {
                        error: HostError {
                            code: "denied".into(),
                            message: "rejected".into(),
                        },
                    });
                }
                children.cancelled().await;
                Response::Stop(Stop::Unknown("late native uncertainty".into()))
            }) as BoxFuture<'_, Response>
        };
        let terminal = Run {
            environment: Environment {
                start_ms: 0,
                seed: 1,
            },
            controller: &TestController::default(),
            executable: crate::tools::code_mode::process::executable(),
            code: format!("store('discard', true); {body}"),
            store: BTreeMap::new(),
            cancellation: &cancellation,
            child_cancellation: &children,
            request: &request,
            stop_children: &stop,
            write_pending: None,
        }
        .execute(|_| panic!("unexpected output"))
        .await;
        assert!(matches!(terminal, Stop::Unknown(detail) if detail == "late native uncertainty"));
    }
}

#[test]
fn invalid_options_and_parent_cancellation_precede_worker_or_business_start() {
    let signal = CancellationSignal::new();
    let parent = cancellation(signal.clone());
    let missing = PathBuf::from("/no-such-worker");
    assert!(
        matches!(start_worker(missing.clone(), "// @options: []\ntools.write({});", None, &parent), Err(Stop::Failed(error)) if error.contains("JSON object"))
    );
    assert!(matches!(
        start_worker(
            missing.clone(),
            "tools.write({})",
            Some(Instant::now()),
            &parent
        ),
        Err(Stop::Cancelled(HARD_DEADLINE))
    ));
    signal.cancel();
    assert!(matches!(
        start_worker(missing, "tools.write({})", None, &parent),
        Err(Stop::Cancelled(_))
    ));
}

#[tokio::test]
async fn terminal_checkpoint_never_admits_unawaited_effects() {
    for body in ["return;", "exit();", "throw Error('failed');"] {
        let cancellation = cancellation(CancellationSignal::new());
        let (trigger, children) = cancellation.child_execution();
        let terminal = Run {
            environment: Environment {
                start_ms: 0,
                seed: 1,
            },
            controller: &TestController::default(),
            executable: crate::tools::code_mode::process::executable(),
            code: format!("tools.write({{}}); {body}"),
            store: BTreeMap::new(),
            cancellation: &cancellation,
            child_cancellation: &children,
            request: &|_, _| panic!("terminal script dispatched a child"),
            stop_children: &|cause| trigger.cancel(cause),
            write_pending: None,
        }
        .execute(|_| panic!("unexpected output"))
        .await;
        assert!(matches!(terminal, Stop::Finished(_) | Stop::Failed(_)));
    }
}

#[tokio::test]
async fn released_vm_replays_race_winner_and_resumes_original_loser_once() {
    let cancellation = cancellation(CancellationSignal::new());
    let (trigger, children) = cancellation.child_execution();
    let controller = TestController {
        park: Some(Notify::new()),
        ..Default::default()
    };
    let calls = Mutex::new(Vec::new());
    let wake = controller.park.as_ref().unwrap();
    let request = |id, _: Request| {
        calls.lock().unwrap().push(id);
        Box::pin(async move {
            if id == 1 {
                wake.notified().await;
            }
            Response::Reply(Reply::Fulfilled { value: json!(id) })
        }) as BoxFuture<'_, Response>
    };
    let terminal = Run {
        environment: Environment {
            start_ms: 0,
            seed: 1,
        },
        controller: &controller,
        executable: crate::tools::code_mode::process::executable(),
        code: r"
            const a = tools.ask({});
            const b = tools.read({});
            const first = await Promise.race([a,b]);
            const then = Date.now();
            const last = await a;
            store('result',[first,then,last,Date.now(),await tools.finish({})]);
        "
        .into(),
        store: BTreeMap::new(),
        cancellation: &cancellation,
        child_cancellation: &children,
        request: &request,
        stop_children: &|cause| trigger.cancel(cause),
        write_pending: None,
    }
    .execute(|_| panic!("unexpected output"))
    .await;
    assert!(
        controller
            .restarted
            .load(std::sync::atomic::Ordering::SeqCst)
    );
    assert_eq!(*calls.lock().unwrap(), [1, 2, 3]);
    assert!(
        matches!(terminal, Stop::Finished(changes) if changes.set["result"] == json!([2,1,1,2,3]))
    );
}

#[tokio::test]
async fn recovered_ready_results_precede_live_dispatch_in_completion_order() {
    let cancellation = cancellation(CancellationSignal::new());
    let (trigger, children) = cancellation.child_execution();
    let controller = TestController {
        receipts: BTreeMap::from([(2, 8), (3, 7), (1, 8)]),
        ..Default::default()
    };
    let calls = Mutex::new(Vec::new());
    let request = |id, _: Request| {
        calls.lock().unwrap().push(id);
        Box::pin(async move { Response::Reply(Reply::Fulfilled { value: json!(id) }) })
            as BoxFuture<'_, Response>
    };
    let terminal = Run {
        environment: Environment {
            start_ms: 0,
            seed: 1,
        },
        controller: &controller,
        executable: crate::tools::code_mode::process::executable(),
        code: r"
            const calls = [1,2,3,4].map(i=>tools.read({i}));
            store('first',await Promise.race(calls));
            await Promise.allSettled(calls);
        "
        .into(),
        store: BTreeMap::new(),
        cancellation: &cancellation,
        child_cancellation: &children,
        request: &request,
        stop_children: &|cause| trigger.cancel(cause),
        write_pending: None,
    }
    .execute(|_| panic!("unexpected output"))
    .await;
    assert_eq!(*calls.lock().unwrap(), [3, 1, 2, 4]);
    assert!(matches!(terminal,Stop::Finished(changes) if changes.set["first"] == 3));
}

#[tokio::test]
async fn refused_checkpoint_blocks_initial_and_callback_effects() {
    for accepted in [0, 1] {
        let cancellation = cancellation(CancellationSignal::new());
        let (trigger, children) = cancellation.child_execution();
        let controller = TestController {
            refuse_ack: Some(accepted),
            ..Default::default()
        };
        let calls = Mutex::new(Vec::new());
        let request = |id, _: Request| {
            calls.lock().unwrap().push(id);
            Box::pin(async { Response::Reply(Reply::Fulfilled { value: Value::Null }) })
                as BoxFuture<'_, Response>
        };
        let stop = Run {
            environment: Environment {
                start_ms: 0,
                seed: 1,
            },
            controller: &controller,
            executable: crate::tools::code_mode::process::executable(),
            code: "await tools.read({}).then(() => tools.write({}));".into(),
            store: BTreeMap::new(),
            cancellation: &cancellation,
            child_cancellation: &children,
            request: &request,
            stop_children: &|cause| trigger.cancel(cause),
            write_pending: None,
        }
        .execute(|_| panic!("unexpected output"))
        .await;
        assert!(matches!(stop,Stop::Control(message) if message=="checkpoint refused"));
        assert_eq!(*calls.lock().unwrap(), (1..=accepted).collect::<Vec<_>>());
    }
}

#[tokio::test]
async fn cancellation_at_park_skips_restart_and_settles_original_child() {
    let signal = CancellationSignal::new();
    let cancellation = cancellation(signal.clone());
    let (trigger, children) = cancellation.child_execution();
    let controller = TestController {
        cancel_at_park: Some(signal),
        ..Default::default()
    };
    let finished = Mutex::new(false);
    let request = |_, _: Request| {
        Box::pin(async {
            children.cancelled().await;
            *finished.lock().unwrap() = true;
            Response::Reply(Reply::Fulfilled { value: Value::Null })
        }) as BoxFuture<'_, Response>
    };
    let stop = Run {
        environment: Environment {
            start_ms: 0,
            seed: 1,
        },
        controller: &controller,
        executable: crate::tools::code_mode::process::executable(),
        code: "await tools.ask({});".into(),
        store: BTreeMap::new(),
        cancellation: &cancellation,
        child_cancellation: &children,
        request: &request,
        stop_children: &|cause| trigger.cancel(cause),
        write_pending: None,
    }
    .execute(|_| panic!("unexpected output"))
    .await;
    assert!(matches!(
        stop,
        Stop::Cancelled(ToolCancellationCause::Attempt(_))
    ));
    assert!(*finished.lock().unwrap());
    assert!(
        !controller
            .restarted
            .load(std::sync::atomic::Ordering::SeqCst)
    );
}
