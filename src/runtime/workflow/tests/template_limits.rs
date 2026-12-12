use crate::runtime::cancellation::{CancellationSignal, ExecutionCancellation};
use crate::runtime::types::CancellationReason;
use crate::runtime::workflow::transform;
use crate::runtime::workflow::{WorkflowRunError, WorkflowValue};
use rustx_process_supervisor::process_runner::{RunnerTerminalHold, RunnerTestControl};
use serde_json::json;
use std::collections::BTreeMap;
use std::time::Duration;

fn cancellation() -> (CancellationSignal, ExecutionCancellation) {
    let signal = CancellationSignal::new();
    let view = ExecutionCancellation::detached(signal.clone(), CancellationReason::UserRequested);
    (signal, view)
}

#[test]
fn empty_substring_count_uses_python_character_boundaries() {
    for (source, expected) in [
        ("{{ ''.count('') }}", "1"),
        ("{{ 'x'.count('') }}", "2"),
        ("{{ '你好'.count('') }}", "3"),
        ("{{ 'banana'.count('an') }}", "2"),
    ] {
        let result = transform::render(source, &BTreeMap::new(), |_| Ok(json!({}))).unwrap();
        assert_eq!(result["output"], expected, "{source}");
    }
}

#[test]
fn template_admission_only_parses_potentially_expanding_constants() {
    let source = "{{ ('x' * 100000000) ~ ('x' * 100000000) }}";
    let (result, effects) = crate::local_runtime::static_effects::measure(|| {
        transform::validate_template(source, &BTreeMap::new())
    });
    result.unwrap();
    assert_eq!(effects, [0; 11], "syntax admission must stay inert");
    assert!(transform::validate_template("{% if %}", &BTreeMap::new()).is_err());
}

async fn isolated(source: &str) -> Result<serde_json::Value, WorkflowRunError> {
    let (_, cancellation) = cancellation();
    tokio::time::timeout(
        Duration::from_secs(12),
        transform::render_isolated(source, &BTreeMap::new(), |_| Ok(json!({})), &cancellation),
    )
    .await
    .expect("renderer must physically settle within a finite deadline")
}

#[tokio::test]
async fn native_filter_allocations_and_long_computations_cannot_escape_the_worker() {
    for source in [
        "{{ {} | tojson(indent=9223372036854775807) }}",
        "{{ 'x' | indent(width=9223372036854775807) }}",
        "{{ ([1] * 1000000000000) | join(',') }}",
        "{{ ([1] * 1000000000000) | sum }}",
        "{{ ('x' * 100000000) ~ ('x' * 100000000) }}",
        "{% set text %}{% for i in range(10000) %}{{ 'x' * 60000 }}{% endfor %}{% endset %}{{ text }}",
    ] {
        assert!(isolated(source).await.is_err(), "{source}");
        assert_eq!(
            isolated("healthy").await.unwrap(),
            json!({"output":"healthy"})
        );
    }
}

#[tokio::test]
async fn isolated_rendering_keeps_jinja_methods_unicode_and_full_sized_inputs() {
    assert_eq!(
        isolated(
            "{% set text = '你好' %}{{ text.upper() }}|{{ text.count('') }}|{{ [1,2,3] | sum }}"
        )
        .await
        .unwrap(),
        json!({"output":"你好|3|6"}),
    );
    let padding = " ".repeat(transform::MAX_TEMPLATE_SOURCE_BYTES - 30);
    let source = format!("{{# {padding} #}}{{{{ text | length }}}}");
    let text = "x".repeat(transform::MAX_VALUE_BYTES - br#"{"output":""}"#.len());
    let (_, cancellation) = cancellation();
    let result = transform::render_isolated(
        &source,
        &BTreeMap::from([("text".into(), WorkflowValue::Literal { value: json!(text) })]),
        |_| Ok(json!({"text":text})),
        &cancellation,
    )
    .await
    .unwrap();
    assert_eq!(result, json!({"output":text.len().to_string()}));
    let echoed = transform::render_isolated(
        "{{ text }}",
        &BTreeMap::from([("text".into(), WorkflowValue::Literal { value: json!(text) })]),
        |_| Ok(json!({"text":text})),
        &cancellation,
    )
    .await
    .unwrap();
    assert_eq!(echoed["output"], text);
}

#[tokio::test]
async fn cancellation_waits_for_the_owned_renderer_to_be_reaped() {
    let control = RunnerTestControl::new();
    let lifecycle = control.lifecycle.clone();
    let (signal, cancellation) = cancellation();
    let running = tokio::spawn(async move {
        transform::template_worker::render_with_control(
            "{{ ([1] * 1000000000000) | sum }}",
            &json!({}),
            &cancellation,
            Some(control),
        )
        .await
    });
    tokio::time::timeout(
        Duration::from_secs(5),
        lifecycle.await_ownership_established(),
    )
    .await
    .unwrap();
    signal.cancel();
    assert!(matches!(
        tokio::time::timeout(Duration::from_secs(12), running)
            .await
            .unwrap()
            .unwrap(),
        Err(WorkflowRunError::Cancelled(
            CancellationReason::UserRequested
        )),
    ));
    tokio::time::timeout(
        Duration::from_secs(1),
        lifecycle.await_direct_child_reaped(),
    )
    .await
    .unwrap();
}

#[tokio::test]
async fn template_process_control_failure_preserves_its_diagnostic_and_outranks_late_cancellation()
{
    for cancel_after_terminal in [false, true] {
        let hold = RunnerTerminalHold::new();
        let mut control = RunnerTestControl::new();
        control.fail_wait = true;
        control.terminal_hold = Some(hold.clone());
        let lifecycle = control.lifecycle.clone();
        let (signal, cancellation) = cancellation();
        let running = tokio::spawn(async move {
            transform::template_worker::render_with_control(
                "healthy",
                &json!({}),
                &cancellation,
                Some(control),
            )
            .await
        });
        // The injected wait failure precedes AllChildrenReaped on the same
        // control channel. Hold that authoritative physical-terminal event
        // before the runner publishes its already-determined failure intent.
        tokio::time::timeout(Duration::from_secs(12), hold.await_held())
            .await
            .expect("the failed renderer must reach physical terminality");
        assert!(!running.is_finished(), "the terminal event is still held");
        if cancel_after_terminal {
            signal.cancel();
        }
        hold.release();
        let result = tokio::time::timeout(Duration::from_secs(12), running)
            .await
            .expect("the renderer must settle after terminality is released")
            .expect("the renderer task must finish normally");
        let Err(WorkflowRunError::InvalidValue(message)) = result else {
            panic!("process-control failure must remain explicit: {result:?}");
        };
        assert!(message.contains("Template renderer supervision failed"));
        assert!(message.contains("injected bash wait failure"), "{message}");
        tokio::time::timeout(Duration::from_secs(1), lifecycle.await_terminal())
            .await
            .expect("the owned renderer group must be terminal before return");
        tokio::time::timeout(
            Duration::from_secs(1),
            lifecycle.await_direct_child_reaped(),
        )
        .await
        .expect("the direct supervisor must be reaped before return");
    }
}

#[tokio::test]
async fn dropping_the_result_waiter_does_not_drop_the_renderer_owner() {
    let control = RunnerTestControl::new();
    let lifecycle = control.lifecycle.clone();
    let (_, cancellation) = cancellation();
    let running = tokio::spawn(async move {
        transform::template_worker::render_with_control(
            "{{ ([1] * 1000000000000) | sum }}",
            &json!({}),
            &cancellation,
            Some(control),
        )
        .await
    });
    tokio::time::timeout(
        Duration::from_secs(5),
        lifecycle.await_ownership_established(),
    )
    .await
    .unwrap();
    running.abort();
    assert!(running.await.unwrap_err().is_cancelled());
    tokio::time::timeout(
        Duration::from_secs(12),
        lifecycle.await_direct_child_reaped(),
    )
    .await
    .expect("the detached physical owner must settle and reap after waiter drop");
}
