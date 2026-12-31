use crate::runtime::conversation_runtime::test_support::*;
use crate::runtime::hooks::lifecycle::LifecycleHooks;
use serde_json::{Value, json};
use std::fs;

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn hook_after_run_publishes_completion_before_releasing_queued_human_input() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().join("workspace");
    fs::create_dir(&root).unwrap();
    let root = root.canonicalize().unwrap();
    let execution = crate::session_execution_support::ExecutionFixture::new(&root);
    let config = crate::local_runtime::authoring::RuntimeLayer {
        hooks: Some(serde_json::from_value(json!([{
            "id":"memory", "phase":"after_run", "deadline_seconds":20,
            "handler":{"type":"command", "argv":["/bin/sh", "-c", r#"cat >>answers; echo >>answers; touch entered
while ! test -e release; do sleep 0.05; done
echo '{"version":1,"result":{"decision":"observe"}}'"#]}
        }])).unwrap()), ..Default::default()
    };
    let options = HeadlessRuntimeOptions {
        hooks: Some(Arc::new(LifecycleHooks::new(
            Arc::new(config.resolve().unwrap()),
            crate::credentials::CredentialSnapshot::default(),
            Some(execution.scope.clone()),
            root.clone(),
        ))),
        execution_scope: Some(execution.scope.clone()),
        ..Default::default()
    };
    let (runtime, model) = headless_runtime_with_options(
        &dir,
        vec![
            text_turn_script("first answer"),
            text_turn_script("second answer"),
        ],
        None,
        None,
        options,
    )
    .await;
    let pending = Arc::new(PendingObservations::new());
    runtime
        .install_fixture_observation_bridge(&pending)
        .unwrap();
    runtime.activate();
    runtime.submit_inbound(text_content("first")).await.unwrap();
    within_liveness_guard(
        "published answer",
        await_observation(&pending, |item| {
            matches!(
                item,
                ConversationObservation::Event {
                    event: RuntimeEvent::AttemptCompleted { .. },
                    ..
                }
            )
        }),
    )
    .await;
    within_liveness_guard("memory write", async {
        while !root.join("entered").exists() {
            tokio::time::sleep(std::time::Duration::from_millis(10)).await;
        }
    })
    .await;
    assert!(matches!(
        runtime.start_or_steer_vetted(text_content("too late"), None, "steer", None),
        Err(InboundAdmissionError::NotSteerable)
    ));
    runtime
        .queue_inbound(text_content("second"), "queued")
        .unwrap();
    let completed = runtime.cancel_active_attempt().unwrap();
    assert_eq!(model.requests().len(), 1);
    let independent = tempfile::tempdir().unwrap();
    let (other, other_model) =
        headless_runtime(&independent, vec![one_turn_script()], None, None).await;
    other.activate();
    other
        .submit_inbound(text_content("independent"))
        .await
        .unwrap();
    within_liveness_guard("other conversation", other.attempt_settlement(0)).await;
    assert_eq!(other_model.requests().len(), 1);
    other.shutdown().await.unwrap();
    assert_eq!(runtime.settlement_ordinal_for_test(), 0);
    fs::write(root.join("release"), "").unwrap();
    within_liveness_guard("queued attempt", runtime.attempt_settlement(1)).await;
    assert_eq!(model.requests().len(), 2);
    let answers = fs::read_to_string(root.join("answers"))
        .unwrap()
        .lines()
        .filter(|s| !s.is_empty())
        .map(|line| serde_json::from_str::<Value>(line).unwrap())
        .collect::<Vec<_>>();
    assert_eq!(answers.len(), 2);
    assert_eq!(answers[0]["attempt_id"], json!(completed));
    assert_eq!(answers[0]["user"], "first");
    assert_eq!(answers[0]["assistant"], "first answer");
    assert_eq!(answers[1]["user"], "second");
    assert_eq!(answers[1]["assistant"], "second answer");
    runtime.shutdown().await.unwrap();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn hook_shutdown_drains_the_active_writer_and_leaves_only_unclaimed_work_for_reopen() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().join("workspace");
    fs::create_dir(&root).unwrap();
    let root = root.canonicalize().unwrap();
    let execution = crate::session_execution_support::ExecutionFixture::new(&root);
    let config = crate::local_runtime::authoring::RuntimeLayer {
        hooks: Some(serde_json::from_value(json!([
            {"id":"active", "phase":"after_run", "deadline_seconds":20,
             "handler":{"type":"command", "argv":["/bin/sh", "-c", "cat >/dev/null; echo active >>writes; exec sleep 60"]}},
            {"id":"pending", "phase":"after_run", "deadline_seconds":10,
             "handler":{"type":"command", "argv":["/bin/sh", "-c", r#"cat >/dev/null; echo pending >>writes; echo '{"version":1,"result":{"decision":"observe"}}'"#]}}
        ])).unwrap()), ..Default::default()
    };
    let policy = Arc::new(config.resolve().unwrap());
    let options = || HeadlessRuntimeOptions {
        hooks: Some(Arc::new(LifecycleHooks::new(
            policy.clone(),
            crate::credentials::CredentialSnapshot::default(),
            Some(execution.scope.clone()),
            root.clone(),
        ))),
        execution_scope: Some(execution.scope.clone()),
        ..Default::default()
    };
    let (runtime, _) =
        headless_runtime_with_options(&dir, vec![one_turn_script()], None, None, options()).await;
    runtime.activate();
    runtime
        .submit_inbound(text_content("remember"))
        .await
        .unwrap();
    let writes = root.join("writes");
    within_liveness_guard("active writer", async {
        while !writes.exists() {
            tokio::time::sleep(std::time::Duration::from_millis(10)).await;
        }
    })
    .await;
    within_liveness_guard("writer drain", runtime.shutdown())
        .await
        .unwrap();
    assert_eq!(fs::read_to_string(&writes).unwrap(), "active\n");
    assert!(runtime.store().unfinished_after_run().unwrap().is_some());
    drop(runtime);
    let (reopened, model) =
        headless_runtime_with_options(&dir, vec![], None, None, options()).await;
    reopened.activate();
    within_liveness_guard("pending writer", async {
        while reopened.store().unfinished_after_run().unwrap().is_some() {
            tokio::time::sleep(std::time::Duration::from_millis(10)).await;
        }
    })
    .await;
    assert_eq!(fs::read_to_string(writes).unwrap(), "active\npending\n");
    assert_eq!(model.requests().len(), 0);
    reopened.shutdown().await.unwrap();
}
