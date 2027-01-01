use crate::agent::execution::AgentExecution;
use crate::agent::execution::test_fixtures::*;
use crate::scripted_suites::common::{capability_lease, tool_runtime};
use crate::tools::executor::ToolRegistry;
use rustx_events::types::{AttemptOutcome, RuntimeEvent};
use rustx_host::cancellation::AgentCancellation;
use rustx_model::error::ModelErrorKind;
use rustx_model::event::ModelEvent;
use rustx_transcript::runtime::types::CancellationReason;
use std::sync::Arc;

#[tokio::test]
async fn invalid_request_size_failure_never_compacts_or_retries() {
    let adapter = Arc::new(ScriptedAdapter::new(vec![vec![ModelEvent::Failed {
        error: rustx_model::error::ModelError {
            kind: ModelErrorKind::InvalidRequest,
            message: "Request exceeds the maximum size of 32 MB".to_owned(),
            retry_disposition: rustx_model::error::ModelRetryDisposition::Never,
            retry_after_ms: None,
            provider_code: Some("request_too_large".to_owned()),
            context_overflow: None,
            malformed_tool_proposal: None,
            timeout_phase: None,
            generation: None,
        },
    }]]));
    let tool_runtime = tool_runtime("conv_36524fd8-f674-7fc2-8125-06d01fee0e18");
    let lease = capability_lease(ToolRegistry::new(), &tool_runtime)
        .await
        .into_lease();
    let cancellation = AgentCancellation::new(CancellationReason::UserRequested);
    let result = AgentExecution::new(
        request(&adapter),
        lease,
        &cancellation,
        crate::scripted_suites::support::default_execution_policy(),
        runtime(&adapter),
        &tool_runtime,
        crate::agent::AttemptLifecycle::full_access(),
    )
    .expect("execution construction")
    .run()
    .await;

    assert_eq!(
        adapter.request_count(),
        1,
        "no summary request or overflow retry is issued"
    );
    assert!(matches!(result.outcome, AttemptOutcome::Failed { .. }));
    let events = tool_runtime
        .durable_store()
        .read_events(None, 128)
        .expect("event journal")
        .events;
    assert!(
        !events.iter().any(|event| matches!(
            event.event,
            RuntimeEvent::CompactionStarted { .. }
                | RuntimeEvent::CompactionCompleted { .. }
                | RuntimeEvent::CompactionFailed { .. }
        )),
        "generic request-size failure produces no compaction lifecycle"
    );
    assert!(
        tool_runtime
            .durable_store()
            .projection_head()
            .unwrap()
            .is_none()
    );
}

#[tokio::test]
async fn persisted_retry_checks_the_wall_clock_again_after_each_monotonic_wake() {
    let mut wall = [8_000, 0, 10_000].into_iter();
    let mut waits = Vec::new();
    super::wait_for_due(
        10_000,
        || wall.next().unwrap(),
        |delay| {
            waits.push(delay);
            std::future::ready(Ok::<_, ()>(()))
        },
    )
    .await
    .unwrap();
    assert_eq!(waits, [2_000, 10_000]);
    assert_eq!(
        super::wait_for_due(10_000, || 8_000, |_| std::future::ready(Err("stopped"))).await,
        Err("stopped")
    );
}
