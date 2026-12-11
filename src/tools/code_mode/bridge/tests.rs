use std::sync::Mutex;
use std::time::Duration;

use rustx_code_mode_protocol::Request;
use serde_json::json;
use tokio::sync::{Barrier, Notify};

use super::*;
use crate::runtime::cancellation::CancellationSignal;
use crate::runtime::types::CancellationReason;

fn cancellation(signal: CancellationSignal) -> ExecutionCancellation {
    ExecutionCancellation::detached(signal, CancellationReason::ParentCancelled)
        .with_hard_deadline(tokio::time::Instant::now() + Duration::from_secs(25))
}

#[tokio::test]
async fn real_worker_finishes_only_after_selected_output_and_reap() {
    let cancellation = cancellation(CancellationSignal::new());
    let (trigger, children) = cancellation.child_execution();
    let stop = |cause| trigger.cancel(cause);
    let request = |id, request| {
        Box::pin(async move {
            assert_eq!(id, 1);
            assert!(matches!(request, Request::Sources { cursor: None }));
            Response::Reply(Reply::Fulfilled {
                value: json!(u64::MAX),
            })
        }) as BoxFuture<'_, Response>
    };
    let mut outputs = Vec::new();
    let terminal = Run {
        executable: crate::tools::code_mode::process::executable(),
        code: "return await sources()".into(),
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
    assert!(matches!(terminal, Stop::Finished));
    assert_eq!(
        outputs,
        vec![Output::Return {
            value: json!(u64::MAX)
        }]
    );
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
    let (tx, mut rx) = mpsc::channel(1);
    let bytes = Arc::new(Semaphore::new(MAX_BRIDGE_BYTES));
    queue_start(&tx, &bytes, String::new(), child.hard_deadline().unwrap()).unwrap();
    let frame = rx.try_recv().unwrap();
    let message = rustx_code_mode_protocol::decode_host(frame.payload.as_bytes()).unwrap();
    assert!(matches!(
        message,
        HostMessage::Start { timeout_ms, .. } if u128::from(timeout_ms) == budget.as_millis() - 500
    ));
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
                Request::Sources { cursor: None } => {
                    Response::Reply(Reply::Fulfilled { value: json!(null) })
                }
                Request::Sources { cursor: Some(_) } => Response::Reply(Reply::Fulfilled {
                    value: json!("x".repeat(768 * 1024)),
                }),
                _ => panic!("unexpected worker request"),
            }
        }) as BoxFuture<'_, Response>
    };
    let run = async {
        let terminal = Run {
            executable: crate::tools::code_mode::process::executable(),
            code: r"tools.call({source:'fixture',tool:'blocked'}, {}); sources(); sources({cursor:'next'}); for (;;) {}".into(),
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
        executable: crate::tools::code_mode::process::executable(),
        code: "try { await tools.call({source:'fixture',tool:'write'}, {}); } catch {} await sources(); return true;".into(),
        cancellation: &cancellation,
        child_cancellation: &children,
        request: &request,
        stop_children: &stop,
        write_pending: None,
    }.execute(|_| panic!("unknown outcome cannot produce a successful return")).await;
    assert!(matches!(terminal, Stop::Unknown(detail) if detail == "native write outcome unknown"));
}
