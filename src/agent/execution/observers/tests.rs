use super::*;
use crate::agent::cancellation::AgentCancellation;
use crate::agent::execution::test_fixtures::*;
use crate::durable::{CanonicalStore, JournalStore, RequestStore, SqliteConversationStore};
use crate::events::types::RuntimeEvent;
use crate::model::{ModelInputMessage, RequestOnlyModelContext, event::ModelEvent};
use crate::runtime::types::CancellationReason;
use crate::scripted_suites::common::{capability_lease, tool_runtime_with_store_and_execution};
use std::sync::Arc;

#[test]
fn hook_human_prefix_preserves_empty_input_and_utf8_boundaries() {
    use crate::message::TextBlock;
    let mut message =
        crate::scripted_suites::support::fake::inbound_message("new", "", UserSource::Human);
    let empty = human_event(Some(&message));
    assert_eq!(empty["user_message_id"], "new");
    assert_eq!(empty["user"], "");
    assert_eq!(human_event(None)["user_message_id"], Value::Null);
    let part = |text: &str| TextBlock { text: text.into() };
    message.content = vec![
        UserContentBlock::RuntimeArchive(part("private")),
        UserContentBlock::Text(part(&"x".repeat(8189))),
        UserContentBlock::Text(part("界")),
    ];
    let exact = human_event(Some(&message));
    assert_eq!(exact["user"], format!("{}界", "x".repeat(8189)));
    assert_eq!(exact["user_truncated"], false);
    message.content.insert(2, UserContentBlock::Text(part("!")));
    let short = human_event(Some(&message));
    assert_eq!(short["user"], format!("{}!", "x".repeat(8189)));
    assert_eq!(short["user_truncated"], true);
}

fn command(id: &str, phase: &str, script: &str) -> Value {
    json!({"id":id,"phase":phase,"deadline_seconds":5,"handler":{"type":"command","argv":["/bin/sh","-c",script]}})
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn hook_context_retries_freeze_input_and_after_run_only_observes_final_answer() {
    let adapter = Arc::new(ScriptedAdapter::new(vec![
        vec![ModelEvent::Failed {
            error: crate::model::error::ModelError::timeout(
                crate::model::deadline::ModelTimeoutPhase::ResponseStart,
            ),
        }],
        workflow_output_turn(&[], Some("intermediate")),
        workflow_output_turn(&[], Some("final")),
    ]));
    let request = request(&adapter);
    let store =
        Arc::new(SqliteConversationStore::in_memory(request.conversation_id.clone()).unwrap());
    let fixture = tool_runtime_with_store_and_execution(
        request.conversation_id.as_str(),
        Some(store.clone()),
    );
    let mut tools = (*fixture).clone();
    let rules = vec![
        command(
            "invalid",
            "before_model_request",
            "cat >/dev/null && echo invalid",
        ),
        command(
            "revision",
            "before_model_request",
            r#"cat >>lookups; echo >>lookups
if test -f seen; then rev=8; else rev=7; touch seen; fi
printf '{"version":1,"result":{"decision":"observe","additional_context":"revision %s"}}' "$rev""#,
        ),
        command(
            "check",
            "stop",
            r#"cat >/dev/null && echo '{"version":1,"result":{"decision":"continue_once","reason":"check"}}'"#,
        ),
        command("failed", "after_run", "exit 1"),
        command(
            "memory",
            "after_run",
            r#"cat >>answers; echo >>answers; echo '{"version":1,"result":{"decision":"observe"}}'"#,
        ),
    ];
    let config = crate::local_runtime::authoring::RuntimeLayer {
        hooks: Some(serde_json::from_value(json!(rules)).unwrap()),
        ..Default::default()
    };
    tools.hooks = Some(Arc::new(LifecycleHooks::new(
        Arc::new(config.resolve().unwrap()),
        crate::credentials::CredentialSnapshot::default(),
        tools.workspace().execution_scope().cloned(),
        tools.workspace().root().into(),
    )));
    let lease = capability_lease(crate::tools::executor::ToolRegistry::new(), &tools)
        .await
        .into_lease();
    let cancellation = AgentCancellation::new(CancellationReason::UserRequested);
    let result = AgentExecution::new(
        request,
        lease,
        &cancellation,
        crate::scripted_suites::support::default_execution_policy(),
        runtime(&adapter),
        &tools,
        crate::agent::AttemptLifecycle::inert(),
    )
    .unwrap()
    .run()
    .await;
    assert_eq!(result.durable_failure, None);
    let actual = adapter.requests();
    assert_eq!(actual.len(), 3, "{:?}", result.outcome);
    assert_observer_evidence(&store, &actual, tools.workspace().root());
}

fn assert_observer_evidence(
    store: &SqliteConversationStore,
    actual: &[crate::model::ModelRequest],
    root: &std::path::Path,
) {
    let snapshots = request_snapshot_history(store);
    assert_eq!(snapshots.len(), 3);
    let events = store.read_events(None, 128).unwrap().events;
    let read = |path| {
        std::fs::read_to_string(root.join(path))
            .unwrap()
            .lines()
            .filter(|s| !s.is_empty())
            .map(|line| serde_json::from_str::<Value>(line).unwrap())
            .collect::<Vec<_>>()
    };
    let lookups = read("lookups");
    assert_eq!(lookups.len(), 2);
    assert_eq!(actual[0].messages, actual[1].messages);
    for (index, (snapshot, request)) in snapshots.iter().zip(actual).enumerate() {
        assert_eq!(
            &store
                .reconstruct_model_request(&snapshot.request_id)
                .unwrap(),
            request
        );
        let step = usize::from(index == 2);
        let ModelInputMessage::RequestOnly(RequestOnlyModelContext::HookContext { run_id, text }) =
            &request.messages[request.messages.len() - 1]
        else {
            panic!("expected a hook suffix")
        };
        assert!(text.ends_with(&format!("revision {}", 7 + step)));
        assert_eq!(lookups[step]["run_id"], *run_id);
        assert_eq!(lookups[step]["turn_id"], (step + 1).to_string());
        assert_eq!(snapshot.hook_context[1].run_id, *run_id);
        assert!(snapshot.hook_context[1].included());
    }
    let answers = read("answers");
    assert_eq!(answers.len(), 1);
    assert_eq!(answers[0]["assistant"], "final");
    assert_eq!(answers[0]["finish_reason"], "stop");
    assert_eq!(answers[0]["turn_id"], "2");
    let completed = events
        .iter()
        .position(|event| matches!(event.event, RuntimeEvent::AttemptCompleted { .. }))
        .unwrap();
    let runs = events
        .iter()
        .enumerate()
        .filter_map(|(index, event)| match &event.event {
            RuntimeEvent::HookRunStarted { run, .. } if run.phase == HookPhase::AfterRun => {
                Some((index, &run.run_id))
            }
            _ => None,
        })
        .collect::<Vec<_>>();
    assert_eq!(runs.len(), 2);
    assert!(runs[0].0 > completed);
    assert_eq!(answers[0]["run_id"], *runs[1].1);
    assert!(
        !serde_json::to_string(&store.load_canonical().unwrap())
            .unwrap()
            .contains("revision 7")
    );
}
