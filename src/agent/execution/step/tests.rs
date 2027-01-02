use crate::agent::execution::test_fixtures::*;
use crate::agent::execution::test_sync::{ContinuationBoundaryPause, StartBoundaryPause};
use crate::agent::execution::{AgentExecution, AgentExecutionResult};
use rustx_host::cancellation::AgentCancellation;
use rustx_session::working_set::WorkingSet;

use crate::runtime::identity::{
    AttemptId, ConversationId, MessageId, RequestId, ToolCallId, ToolId,
};
use crate::runtime::inbound::InitialTurnTrigger;
use crate::scripted_suites::common::{capability_lease, tool_runtime, tool_runtime_with_store};
use crate::scripted_suites::support::audit::runtime_feedback;
use crate::scripted_suites::support::fake::inbound_message;
use crate::tools::executor::{ToolExecutor, ToolRegistry};
use rustx_events::types::{AttemptOutcome, RuntimeEvent};
use rustx_model::error::ModelErrorKind;
use rustx_model::event::ModelEvent;
use rustx_transcript::message::types::{
    ContentBlockIndex, ContextKind, InboundKind, MessageBlock, UserSource,
};
use rustx_transcript::model::finish::ModelFinishReason;
use rustx_transcript::runtime::types::CancellationReason;
use rustx_transcript::tools::types::{
    ToolCall, ToolDefinition, ToolExecutionPolicy, ToolExecutionResult, ToolExecutionStatus,
    ToolInvocation, ToolReplayPolicy,
};
use std::sync::Arc;

fn workflow_call(id: &str, name: &str, arguments: serde_json::Value) -> ToolCall {
    ToolCall {
        id: ToolCallId::new(id),
        tool_id: ToolId::new(format!("runtime-{name}")),
        name: name.to_owned(),
        arguments,
        arguments_error: None,
    }
}

fn workflow_output_schema() -> serde_json::Value {
    serde_json::json!({
        "type": "object",
        "properties": {
            "passed": {"type": "boolean"},
            "summary": {"type": "string"}
        },
        "required": ["passed", "summary"],
        "additionalProperties": false
    })
}

async fn run_workflow_output_script(
    scripts: Vec<Vec<ModelEvent>>,
    tools: ToolRegistry,
) -> (
    AgentExecutionResult,
    Arc<crate::runtime::workflow::WorkflowOutputLatch>,
    Arc<rustx_session::Session>,
    Arc<ScriptedAdapter>,
) {
    let store = Arc::new(
        rustx_session::Session::in_memory(ConversationId::new(
            "conv_36524fd8-f674-7fc2-8125-06d01fee0e18",
        ))
        .expect("store"),
    );
    let adapter = Arc::new(ScriptedAdapter::new(scripts));
    let (result, latch) = run_workflow_in(&store, &adapter, tools).await;
    (result, latch, store, adapter)
}

pub(crate) async fn workflow_tool_turn(store: Arc<rustx_session::Session>) {
    let mut tools = ToolRegistry::new();
    tools
        .register(
            InstantTool::definition("runtime-check", "check"),
            Arc::new(InstantTool),
        )
        .unwrap();
    let calls = ["left", "right"].map(|id| workflow_call(id, "check", serde_json::json!({})));
    let adapter = Arc::new(ScriptedAdapter::new(vec![workflow_output_turn(
        &calls, None,
    )]));
    run_workflow_in(&store, &adapter, tools).await;
}

async fn run_workflow_in(
    store: &Arc<rustx_session::Session>,
    adapter: &Arc<ScriptedAdapter>,
    tools: ToolRegistry,
) -> (
    AgentExecutionResult,
    Arc<crate::runtime::workflow::WorkflowOutputLatch>,
) {
    let tool_runtime =
        tool_runtime_with_store(store.conversation_id().as_str(), Some(store.clone()));
    let lease = capability_lease(tools, &tool_runtime).await.into_lease();
    let latch = Arc::new(
        crate::runtime::workflow::WorkflowOutputLatch::new(workflow_output_schema())
            .expect("workflow output schema"),
    );
    let mut policy = crate::scripted_suites::support::default_execution_policy();
    let terminal: Arc<dyn crate::runtime::workflow::WorkflowOutputTerminal> = latch.clone();
    policy.role = crate::runtime::ConversationRole::WorkflowAgentRun {
        output: Some(terminal),
    };
    let cancellation = AgentCancellation::new(CancellationReason::UserRequested);
    let mut input = request(adapter);
    input.conversation_id = store.conversation_id().clone();
    let result = AgentExecution::new(
        input,
        lease,
        &cancellation,
        policy,
        runtime(adapter),
        &tool_runtime,
        crate::agent::AttemptLifecycle::full_access(),
    )
    .expect("workflow execution construction")
    .run()
    .await;
    (result, latch)
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn empty_tool_calls_finish_is_a_terminal_contract_failure() {
    let adapter = Arc::new(ScriptedAdapter::new(vec![vec![
        ModelEvent::Started,
        ModelEvent::Completed {
            finish_reason: ModelFinishReason::ToolCalls,
            usage: None,
        },
    ]]));
    let store = Arc::new(
        rustx_session::Session::in_memory(ConversationId::new(
            "conv_36524fd8-f674-7fc2-8125-06d01fee0e18",
        ))
        .expect("store"),
    );
    let tool_runtime = tool_runtime_with_store(
        "conv_36524fd8-f674-7fc2-8125-06d01fee0e18",
        Some(store.clone()),
    );
    let lease = capability_lease(ToolRegistry::new(), &tool_runtime)
        .await
        .into_lease();
    let cancellation = AgentCancellation::new(CancellationReason::UserRequested);
    let observer = RecordingObserver::default();
    let mut execution = AgentExecution::new(
        request(&adapter),
        lease,
        &cancellation,
        crate::scripted_suites::support::default_execution_policy(),
        runtime(&adapter),
        &tool_runtime,
        crate::agent::AttemptLifecycle::full_access(),
    )
    .expect("execution construction");
    execution.observe(&observer);

    let result = execution.run().await;

    assert!(matches!(
        &result.outcome,
        AttemptOutcome::Failed {
            error: rustx_events::types::AttemptFailure::Runtime {
                error: rustx_transcript::runtime::types::RuntimeError::ContractViolation { message }
            }
        } if message.contains("ToolCalls")
            && message.contains("no complete canonical tool call")
    ));
    assert_eq!(
        adapter.request_count(),
        1,
        "the invalid stream is consumed once"
    );

    let events = event_history(store.as_ref());
    let terminal_events = events
        .iter()
        .filter(|event| AttemptOutcome::from_terminal_event(event).is_some())
        .collect::<Vec<_>>();
    assert_eq!(terminal_events.len(), 1, "exactly one terminal event");
    assert!(matches!(
        events.last(),
        Some(RuntimeEvent::AttemptFailed {
            error: rustx_events::types::AttemptFailure::Runtime {
                error: rustx_transcript::runtime::types::RuntimeError::ContractViolation { message }
            },
            ..
        }) if message.contains("no complete canonical tool call")
    ));
    assert!(events.iter().all(|event| !matches!(
        event,
        RuntimeEvent::ModelRequestCompleted { .. }
            | RuntimeEvent::AssistantMessageCommitted { .. }
            | RuntimeEvent::ToolExecutionStarted { .. }
            | RuntimeEvent::ToolMessageCommitted { .. }
            | RuntimeEvent::TurnCompleted
            | RuntimeEvent::AttemptCompleted { .. }
    )));
    assert!(
        store
            .load_canonical()
            .expect("canonical history")
            .iter()
            .all(MessageBlock::is_agent_status),
        "an invalid model turn is not committed as assistant history"
    );

    let observed_events = observer.events();
    assert_eq!(
        observed_events
            .iter()
            .filter(|event| AttemptOutcome::from_terminal_event(event).is_some())
            .count(),
        1,
        "the observer sees exactly one terminal event"
    );
    assert!(matches!(
        observed_events.last(),
        Some(RuntimeEvent::AttemptFailed { .. })
    ));
}

#[tokio::test]
async fn workflow_output_requires_the_reserved_terminal_protocol() {
    let valid = workflow_call(
        "workflow-valid",
        "workflow_output",
        serde_json::json!({
            "passed": true,
            "summary": "corrected output"
        }),
    );
    let (result, latch, store, adapter) = run_workflow_output_script(
        vec![
            workflow_output_turn(&[], Some("ordinary final")),
            workflow_output_turn(&[valid], None),
        ],
        ToolRegistry::new(),
    )
    .await;

    assert!(
        matches!(
            result.outcome,
            AttemptOutcome::Completed {
                finish_reason: ModelFinishReason::ToolCalls
            }
        ),
        "unexpected Workflow Agent outcome: {:?}",
        result.outcome
    );
    assert_eq!(adapter.request_count(), 2);
    assert_eq!(
        latch.committed_value(),
        Some(serde_json::json!({
            "passed": true,
            "summary": "corrected output"
        }))
    );
    assert!(
        store
            .load_canonical()
            .expect("canonical history")
            .iter()
            .all(MessageBlock::is_agent_status),
        "Workflow Agent text and terminal values are not parent history"
    );
    let requests = adapter.requests();
    for request in &requests {
        assert_eq!(
            request
                .tools
                .iter()
                .filter(|tool| tool.name
                    == rustx_transcript::runtime::workflow::WORKFLOW_OUTPUT_TOOL_NAME)
                .count(),
            1,
            "a Workflow Agent request exposes exactly one reserved protocol definition"
        );
    }
    assert!(
        requests
            .iter()
            .all(|request| request.effective_system_prompt == requests[0].effective_system_prompt),
        "Workflow feedback stays request-only"
    );
    assert!(
        runtime_feedback(&requests[1])
            .expect("the Workflow correction is the request-only tail")
            .contains("workflow_output(value)")
    );
    let events = event_history(store.as_ref());
    assert_eq!(
        events
            .iter()
            .filter(|event| matches!(event, RuntimeEvent::AssistantMessageCommitted { .. }))
            .count(),
        0
    );
}

fn transient_failure() -> Vec<ModelEvent> {
    vec![ModelEvent::Failed {
        error: rustx_model::error::ModelError {
            kind: ModelErrorKind::Transport,
            message: "transient".into(),
            retry_disposition: rustx_model::error::ModelRetryDisposition::Transient,
            retry_after_ms: None,
            provider_code: None,
            context_overflow: None,
            malformed_tool_proposal: None,
            timeout_phase: None,
            generation: None,
        },
    }]
}

#[tokio::test]
async fn workflow_output_retry_does_not_replenish_the_correction() {
    let (result, _, _, adapter) = run_workflow_output_script(
        vec![
            workflow_output_turn(&[], Some("first")),
            transient_failure(),
            workflow_output_turn(&[], Some("still no submission")),
        ],
        ToolRegistry::new(),
    )
    .await;
    assert!(matches!(
        result.outcome,
        AttemptOutcome::Failed {
            error: rustx_events::types::AttemptFailure::Runtime {
                error: rustx_transcript::runtime::types::RuntimeError::MissingWorkflowOutput
            }
        }
    ));
    let requests = adapter.requests();
    assert_eq!(requests.len(), 3);
    assert_eq!(
        runtime_feedback(&requests[1]),
        runtime_feedback(&requests[2])
    );
}

#[tokio::test]
async fn workflow_output_second_plain_final_is_terminal() {
    let (result, latch, store, adapter) = run_workflow_output_script(
        vec![
            workflow_output_turn(&[], Some("first")),
            workflow_output_turn(&[], Some("second")),
        ],
        ToolRegistry::new(),
    )
    .await;
    assert!(matches!(
        result.outcome,
        AttemptOutcome::Failed {
            error: rustx_events::types::AttemptFailure::Runtime {
                error: rustx_transcript::runtime::types::RuntimeError::MissingWorkflowOutput
            }
        }
    ));
    assert_eq!(adapter.request_count(), 2);
    assert_eq!(latch.committed_value(), None);
    assert_eq!(store.workflow_correction_turn().unwrap(), Some(1));
}

#[tokio::test]
async fn workflow_output_rejections_are_atomic_and_correctable() {
    let invalid = workflow_call(
        "workflow-invalid",
        "workflow_output",
        serde_json::json!({"passed": "not a boolean", "summary": "bad"}),
    );
    let ordinary = workflow_call("ordinary-side-effect", "write", serde_json::json!({}));
    let terminal = workflow_call(
        "workflow-terminal",
        "workflow_output",
        serde_json::json!({"passed": true, "summary": "committed"}),
    );
    let duplicate = workflow_call(
        "workflow-duplicate",
        "workflow_output",
        serde_json::json!({"passed": false, "summary": "duplicate"}),
    );
    let (result, latch, store, adapter) = run_workflow_output_script(
        vec![
            workflow_output_turn(&[invalid], None),
            workflow_output_turn(&[ordinary, terminal.clone()], None),
            workflow_output_turn(&[terminal.clone(), duplicate], None),
            workflow_output_turn(&[terminal], None),
        ],
        ToolRegistry::new(),
    )
    .await;

    assert!(
        matches!(
            result.outcome,
            AttemptOutcome::Completed {
                finish_reason: ModelFinishReason::ToolCalls
            }
        ),
        "unexpected Workflow Agent outcome: {:?}",
        result.outcome
    );
    assert_eq!(adapter.request_count(), 4);
    assert_eq!(
        latch.committed_value(),
        Some(serde_json::json!({
            "passed": true,
            "summary": "committed"
        }))
    );
    let events = event_history(store.as_ref());
    assert!(
        events
            .iter()
            .all(|event| !matches!(event, RuntimeEvent::ToolExecutionStarted { .. }))
    );
    assert_eq!(
        events
            .iter()
            .filter(|event| matches!(event, RuntimeEvent::ToolMessageCommitted { .. }))
            .count(),
        0,
        "mixed and duplicate protocol turns dispatch no ordinary tool"
    );
    let requests = adapter.requests();
    assert!(
        requests
            .iter()
            .all(|request| request.effective_system_prompt == requests[0].effective_system_prompt),
        "Workflow feedback stays request-only"
    );
    assert!(
        runtime_feedback(&requests[1])
            .expect("the Workflow correction is the request-only tail")
            .contains("frozen Agent output schema")
    );
}

#[tokio::test]
async fn length_truncated_mixed_workflow_turns_count_toward_the_limit() {
    let mixed = |index: usize| {
        let mut events = workflow_output_turn(
            &[
                workflow_call(
                    &format!("workflow-output-{index}"),
                    "workflow_output",
                    serde_json::json!({"passed": true, "summary": "partial"}),
                ),
                workflow_call(
                    &format!("workflow-sibling-{index}"),
                    "check",
                    serde_json::json!({}),
                ),
            ],
            None,
        );
        let Some(ModelEvent::Completed { finish_reason, .. }) = events.last_mut() else {
            unreachable!("the fixture ends with its terminal");
        };
        *finish_reason = ModelFinishReason::Length;
        events
    };
    let (result, latch, _store, adapter) = run_workflow_output_script(
        vec![mixed(0), mixed(1), mixed(2), mixed(3)],
        ToolRegistry::new(),
    )
    .await;

    assert!(
        matches!(
            result.outcome,
            AttemptOutcome::Failed {
                error: rustx_events::types::AttemptFailure::Runtime {
                    error: rustx_transcript::runtime::types::RuntimeError::MalformedToolCallLimit {
                        batches: 3
                    }
                }
            }
        ),
        "truncated mixed Workflow turns are malformed batches: {:?}",
        result.outcome
    );
    assert_eq!(adapter.request_count(), 3);
    assert_eq!(latch.committed_value(), None);
}

#[tokio::test]
async fn mixed_workflow_turns_with_only_unrunnable_calls_count_toward_the_limit() {
    let mixed = |index: usize| {
        let mut output = workflow_call(
            &format!("workflow-output-{index}"),
            "workflow_output",
            serde_json::json!({}),
        );
        output.arguments_error = Some("EOF while parsing an object".into());
        let mut undeclared = workflow_call(
            &format!("workflow-undeclared-{index}"),
            "no_such_tool",
            serde_json::json!({}),
        );
        undeclared.tool_id = ToolId::new(rustx_transcript::tools::types::UNDECLARED_TOOL_ID);
        workflow_output_turn(&[output, undeclared], None)
    };
    let (result, latch, store, adapter) = run_workflow_output_script(
        vec![mixed(0), mixed(1), mixed(2), mixed(3)],
        ToolRegistry::new(),
    )
    .await;

    assert!(
        matches!(
            result.outcome,
            AttemptOutcome::Failed {
                error: rustx_events::types::AttemptFailure::Runtime {
                    error: rustx_transcript::runtime::types::RuntimeError::MalformedToolCallLimit {
                        batches: 3
                    }
                }
            }
        ),
        "mixed turns of unrunnable calls are malformed batches: {:?}",
        result.outcome
    );
    assert_eq!(adapter.request_count(), 3);
    assert_eq!(latch.committed_value(), None);
    assert!(event_history(store.as_ref()).iter().all(|event| !matches!(
        event,
        RuntimeEvent::ToolCallRequested { .. }
            | RuntimeEvent::ToolExecutionStarted { .. }
            | RuntimeEvent::AssistantMessageCommitted { .. }
    )));
}

#[tokio::test]
async fn a_mixed_workflow_turn_with_a_declared_call_resets_the_malformed_streak() {
    let malformed_output = |index: usize| {
        let mut output = workflow_call(
            &format!("workflow-output-{index}"),
            "workflow_output",
            serde_json::json!({}),
        );
        output.arguments_error = Some("EOF while parsing an object".into());
        workflow_output_turn(&[output], None)
    };
    let declared = ToolCall {
        id: ToolCallId::new("workflow-declared"),
        tool_id: ToolId::new("tool-check"),
        name: "check".into(),
        arguments: serde_json::json!({}),
        arguments_error: None,
    };
    let mut bad_output = workflow_call(
        "workflow-mixed-output",
        "workflow_output",
        serde_json::json!({}),
    );
    bad_output.arguments_error = Some("EOF while parsing an object".into());
    let committed = workflow_call(
        "workflow-committed",
        "workflow_output",
        serde_json::json!({"passed": true, "summary": "done"}),
    );
    let mut tools = ToolRegistry::new();
    tools
        .register(
            super::super::test_fixtures::InstantTool::definition("tool-check", "check"),
            Arc::new(super::super::test_fixtures::InstantTool),
        )
        .expect("register the declared tool");
    let (result, latch, store, adapter) = run_workflow_output_script(
        vec![
            malformed_output(0),
            malformed_output(1),
            workflow_output_turn(&[bad_output, declared], None),
            malformed_output(2),
            malformed_output(3),
            workflow_output_turn(&[committed], None),
        ],
        tools,
    )
    .await;

    assert!(
        matches!(result.outcome, AttemptOutcome::Completed { .. }),
        "a declared well-formed call breaks the malformed streak: {:?}",
        result.outcome
    );
    assert_eq!(adapter.request_count(), 6);
    assert!(latch.committed_value().is_some());
    assert!(event_history(&store).iter().all(|event| !matches!(
        event,
        RuntimeEvent::ToolCallRequested { .. } | RuntimeEvent::ToolExecutionStarted { .. }
    )));
}

#[tokio::test]
async fn a_well_formed_workflow_output_resets_the_malformed_streak() {
    let malformed = |id: &str| {
        let mut call = workflow_call(id, "workflow_output", serde_json::json!({}));
        call.arguments_error = Some("EOF while parsing an object".into());
        call
    };
    let schema_invalid = workflow_call(
        "workflow-schema-invalid",
        "workflow_output",
        serde_json::json!({"passed": "not a boolean"}),
    );
    let committed = workflow_call(
        "workflow-committed",
        "workflow_output",
        serde_json::json!({"passed": true, "summary": "done"}),
    );
    let (result, latch, _store, adapter) = run_workflow_output_script(
        vec![
            workflow_output_turn(&[malformed("workflow-malformed-0")], None),
            workflow_output_turn(&[schema_invalid], None),
            workflow_output_turn(&[malformed("workflow-malformed-1")], None),
            workflow_output_turn(&[malformed("workflow-malformed-2")], None),
            workflow_output_turn(&[committed], None),
        ],
        ToolRegistry::new(),
    )
    .await;

    assert!(
        matches!(result.outcome, AttemptOutcome::Completed { .. }),
        "a schema rejection breaks the malformed streak: {:?}",
        result.outcome
    );
    assert_eq!(adapter.request_count(), 5);
    assert!(latch.committed_value().is_some());
}

#[tokio::test]
async fn malformed_workflow_output_turns_are_bounded() {
    let mut malformed = [
        workflow_call(
            "workflow-malformed-0",
            "workflow_output",
            serde_json::json!({}),
        ),
        workflow_call(
            "workflow-malformed-1",
            "workflow_output",
            serde_json::json!({}),
        ),
        workflow_call(
            "workflow-malformed-2",
            "workflow_output",
            serde_json::json!({}),
        ),
    ];
    for (index, call) in malformed.iter_mut().enumerate() {
        call.arguments_error = Some(format!("EOF while parsing object in call {index}"));
    }
    let committed = workflow_call(
        "workflow-must-not-commit",
        "workflow_output",
        serde_json::json!({"passed": true, "summary": "must not commit"}),
    );
    let (result, latch, store, adapter) = run_workflow_output_script(
        vec![
            workflow_output_turn(&[malformed[0].clone()], None),
            workflow_output_turn(&[malformed[1].clone()], None),
            workflow_output_turn(&[malformed[2].clone()], None),
            workflow_output_turn(&[committed], None),
        ],
        ToolRegistry::new(),
    )
    .await;

    assert!(
        matches!(
            result.outcome,
            AttemptOutcome::Failed {
                error: rustx_events::types::AttemptFailure::Runtime {
                    error: rustx_transcript::runtime::types::RuntimeError::MalformedToolCallLimit {
                        batches: 3
                    }
                }
            }
        ),
        "unexpected Workflow Agent outcome: {:?}",
        result.outcome
    );
    assert_eq!(adapter.request_count(), 3);
    assert_eq!(latch.committed_value(), None);
    assert!(
        store
            .load_canonical()
            .expect("canonical history")
            .iter()
            .all(MessageBlock::is_agent_status),
        "no malformed or post-limit Workflow output is committed"
    );

    let requests = adapter.requests();
    assert_eq!(requests.len(), 3);
    assert!(
        requests
            .iter()
            .all(|request| request.effective_system_prompt == requests[0].effective_system_prompt),
        "Workflow feedback stays request-only"
    );
    assert_eq!(runtime_feedback(&requests[0]), None);
    for request in &requests[1..] {
        assert!(
            runtime_feedback(request)
                .expect("the Workflow correction is the request-only tail")
                .contains("[runtime Workflow output feedback]")
        );
    }
    let events = event_history(store.as_ref());
    assert!(events.iter().all(|event| !matches!(
        event,
        RuntimeEvent::AssistantMessageCommitted { .. } | RuntimeEvent::AttemptCompleted { .. }
    )));
}

fn expected_trace(adopted: Option<&str>) -> Vec<rustx_events::types::RuntimeEvent> {
    use rustx_events::types::RuntimeEvent;
    let mut events = vec![
        RuntimeEvent::AttemptStarted {
            attempt_id: AttemptId::new("attempt-1"),
        },
        RuntimeEvent::TurnStarted,
        RuntimeEvent::ModelRequestStarted {
            owner: rustx_model::snapshot::ModelRequestOwner::Agent {
                identity: rustx_model::snapshot::RequestIdentity {
                    attempt_id: AttemptId::new("attempt-1"),
                    turn: crate::runtime::identity::TurnId::new("1"),
                    retry_number: 0,
                },
            },
            request_id: RequestId::new("request:9:attempt-1:1:1:0"),
            model: "scripted".to_owned(),
        },
        RuntimeEvent::ModelRequestCompleted {
            owner: rustx_model::snapshot::ModelRequestOwner::Agent {
                identity: rustx_model::snapshot::RequestIdentity {
                    attempt_id: AttemptId::new("attempt-1"),
                    turn: crate::runtime::identity::TurnId::new("1"),
                    retry_number: 0,
                },
            },
            request_id: RequestId::new("request:9:attempt-1:1:1:0"),
            finish_reason: ModelFinishReason::ToolCalls,
            usage: None,
            generation: None,
        },
        RuntimeEvent::AssistantMessageCommitted {
            aborted: false,
            message_id: MessageId::new("attempt-1-agent-1"),
        },
        RuntimeEvent::ToolCallRequested {
            tool_call_id: ToolCallId::new("call-1"),
            tool_id: ToolId::new("tool-alpha"),
        },
        RuntimeEvent::ToolExecutionStarted {
            tool_call_id: ToolCallId::new("call-1"),
            tool_id: ToolId::new("tool-alpha"),
        },
        RuntimeEvent::ToolExecutionCompleted {
            tool_call_id: ToolCallId::new("call-1"),
            tool_id: ToolId::new("tool-alpha"),
            result: ToolExecutionResult {
                todo_effects: Vec::new(),
                deliveries: Vec::new(),
                status: ToolExecutionStatus::Success,
                content: Vec::new(),
                duration_ms: 0,
                exit_code: None,
                artifacts: Vec::new(),
                truncation: None,
                workflow: None,
                managed_output: None,
            }
            .into(),
        },
        RuntimeEvent::ToolMessageCommitted {
            message_id: MessageId::new("attempt-1-tool-1-0"),
            tool_call_id: ToolCallId::new("call-1"),
        },
        RuntimeEvent::TurnCompleted,
        RuntimeEvent::TurnStarted,
    ];
    if let Some(message_id) = adopted {
        events.push(RuntimeEvent::InboundTurnAdopted {
            message_ids: vec![MessageId::new(message_id)],
        });
    }
    events.push(RuntimeEvent::AttemptCancelled {
        attempt_id: AttemptId::new("attempt-1"),
        reason: CancellationReason::UserRequested,
    });
    events
}

fn boundary_controller(
    mut reached_rx: tokio::sync::watch::Receiver<bool>,
    release_tx: std::sync::mpsc::Sender<()>,
    cancellation: AgentCancellation,
) -> tokio::task::JoinHandle<()> {
    tokio::spawn(async move {
        reached_rx
            .wait_for(|reached| *reached)
            .await
            .expect("continuation boundary reached");
        cancellation.cancel();
        release_tx.send(()).expect("release the execution");
    })
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn cancellation_before_continuation_start_stops_the_tool_turn() {
    let call = ToolCall {
        id: ToolCallId::new("call-1"),
        tool_id: ToolId::new("tool-alpha"),
        name: "alpha".to_owned(),
        arguments: serde_json::json!({}),
        arguments_error: None,
    };
    let adapter = Arc::new(ScriptedAdapter::new(vec![
        tool_call_script(&call),
        vec![ModelEvent::Completed {
            finish_reason: ModelFinishReason::Stop,
            usage: None,
        }],
    ]));
    let mut tools = ToolRegistry::new();
    tools
        .register(
            InstantTool::definition("tool-alpha", "alpha"),
            std::sync::Arc::new(InstantTool),
        )
        .expect("register tool");
    let cancellation = AgentCancellation::new(CancellationReason::UserRequested);
    let (pause, pre_start, _) = StartBoundaryPause::install(true, false);
    let mut pre_start = pre_start.expect("pre-start phase installed");
    let tool_runtime = tool_runtime("conv_36524fd8-f674-7fc2-8125-06d01fee0e18");
    let lease = capability_lease(tools, &tool_runtime).await.into_lease();
    let mut execution = AgentExecution::new(
        request(&adapter),
        lease,
        &cancellation,
        crate::scripted_suites::support::default_execution_policy(),
        runtime(&adapter),
        &tool_runtime,
        crate::agent::AttemptLifecycle::full_access(),
    )
    .expect("conversation identity matches the tool runtime");
    execution.install_start_boundary_pause(pause);
    let controller_cancellation = cancellation.clone();
    let controller = tokio::spawn(async move {
        pre_start.await_park(1).await;
        pre_start.release();
        pre_start.await_park(2).await;
        controller_cancellation.cancel();
        pre_start.release();
    });
    let result = execution.run().await;
    controller.await.expect("controller task");
    let events = event_history(tool_runtime.durable_store().as_ref());

    assert_eq!(
        adapter.request_count(),
        1,
        "the second provider request never started"
    );
    assert_eq!(
        events
            .iter()
            .filter(|event| matches!(event, RuntimeEvent::ModelRequestStarted { .. }))
            .count(),
        1,
        "exactly one ModelRequestStarted: the continuation start never committed"
    );
    assert!(
        result
            .messages()
            .iter()
            .any(|message| matches!(message, MessageBlock::Tool(_))),
        "the first request's Tool message remains a durable fact"
    );
    assert!(
        matches!(
            result.outcome,
            rustx_events::types::AttemptOutcome::Cancelled {
                reason: CancellationReason::UserRequested
            }
        ),
        "the continuation settles cancelled before its start"
    );
    assert!(
        matches!(events.last(), Some(RuntimeEvent::AttemptCancelled { .. }))
            && events
                .iter()
                .filter(|event| matches!(event, RuntimeEvent::AttemptCancelled { .. }))
                .count()
                == 1,
        "the cancellation terminal is unique and last: {events:?}"
    );
}

#[tokio::test]
async fn post_start_provider_failure_preserves_historical_facts() {
    let adapter = Arc::new(ScriptedAdapter::new(vec![vec![ModelEvent::Failed {
        error: rustx_model::error::ModelError {
            kind: ModelErrorKind::ProviderError,
            message: "provider failed after start".to_owned(),
            retry_disposition: rustx_model::error::ModelRetryDisposition::Never,
            retry_after_ms: None,
            provider_code: None,
            context_overflow: None,
            malformed_tool_proposal: None,
            timeout_phase: None,
            generation: None,
        },
    }]]));
    let mut request = request(&adapter);
    let inbound = inbound_message("fresh-1", "fresh input", UserSource::Human);
    let fresh = crate::runtime::inbound::FreshInboundTurn::new(vec![MessageId::new("fresh-1")])
        .expect("fresh trigger");
    request.conversation = WorkingSet::from_messages(vec![MessageBlock::User(inbound)])
        .expect("canonical inbound history");
    request.initial_turn_trigger = InitialTurnTrigger::FreshInbound(fresh);
    let cancellation = AgentCancellation::new(CancellationReason::UserRequested);
    let tool_runtime = tool_runtime("conv_36524fd8-f674-7fc2-8125-06d01fee0e18");
    let lease = capability_lease(ToolRegistry::new(), &tool_runtime)
        .await
        .into_lease();
    let result = AgentExecution::new(
        request,
        lease,
        &cancellation,
        crate::scripted_suites::support::default_execution_policy(),
        runtime(&adapter),
        &tool_runtime,
        crate::agent::AttemptLifecycle::full_access(),
    )
    .expect("conversation identity matches the tool runtime")
    .run()
    .await;
    let snapshots = request_snapshot_history(tool_runtime.durable_store().as_ref());

    assert!(matches!(
        result.outcome,
        rustx_events::types::AttemptOutcome::Failed { .. }
    ));
    assert_eq!(adapter.request_count(), 1);
    assert_eq!(snapshots.len(), 1);
    assert_eq!(result.conversation.revision().get(), 2);
    assert!(result.messages().iter().any(|message| {
        matches!(
            message,
            MessageBlock::User(user)
                if matches!(
                    &user.kind,
                    InboundKind::Context(ContextKind::AgentStatus(_))
                )
        )
    }));
    let reconstructed = tool_runtime
        .durable_store()
        .reconstruct_model_request(&snapshots[0].request_id)
        .expect("historical reconstruction");
    assert_eq!(reconstructed, adapter.requests()[0]);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn cancellation_at_turn_boundary_stops_next_model_request_without_mailbox() {
    let call = ToolCall {
        id: ToolCallId::new("call-1"),
        tool_id: ToolId::new("tool-alpha"),
        name: "alpha".to_owned(),
        arguments: serde_json::json!({}),
        arguments_error: None,
    };
    let adapter = Arc::new(ScriptedAdapter::new(vec![tool_call_script(&call)]));
    let mut tools = ToolRegistry::new();
    tools
        .register(
            InstantTool::definition("tool-alpha", "alpha"),
            std::sync::Arc::new(InstantTool),
        )
        .expect("register tool");
    let cancellation = AgentCancellation::new(CancellationReason::UserRequested);
    let (pause, reached_rx, release_tx) = ContinuationBoundaryPause::install();
    let controller = boundary_controller(reached_rx, release_tx, cancellation.clone());

    let tool_runtime = tool_runtime("conv_36524fd8-f674-7fc2-8125-06d01fee0e18");
    let lease = capability_lease(tools, &tool_runtime).await.into_lease();
    let execution = AgentExecution::new(
        request(&adapter),
        lease,
        &cancellation,
        crate::scripted_suites::support::default_execution_policy(),
        runtime(&adapter),
        &tool_runtime,
        crate::agent::AttemptLifecycle::full_access(),
    )
    .expect("conversation identity matches the tool runtime");
    execution
        .pauses
        .continuation_pause
        .lock()
        .expect("continuation pause lock")
        .replace(pause);
    let result = execution.run().await;
    controller.await.expect("controller task");
    let events = event_history(tool_runtime.durable_store().as_ref());

    assert_eq!(
        adapter.request_count(),
        1,
        "exactly one model request total: the second model turn never begins"
    );
    assert_eq!(
        events
            .iter()
            .filter(|event| matches!(event, rustx_events::types::RuntimeEvent::TurnStarted))
            .count(),
        2,
        "tool settlement durably handed over to the next turn"
    );
    assert_eq!(
        events
            .iter()
            .filter(|event| {
                matches!(
                    event,
                    rustx_events::types::RuntimeEvent::ModelRequestStarted { .. }
                )
            })
            .count(),
        1,
        "exactly one ModelRequestStarted total"
    );
    assert_eq!(
        events,
        expected_trace(None),
        "the exact trace ends with the single AttemptCancelled terminal event"
    );
    assert_eq!(
        result.outcome,
        rustx_events::types::AttemptOutcome::Cancelled {
            reason: CancellationReason::UserRequested,
        }
    );
    assert_eq!(
        result
            .messages()
            .iter()
            .filter(|message| message.is_agent_status())
            .count(),
        1,
        "only the initial request committed Time"
    );
    assert!(
        events
            .iter()
            .all(|event| !matches!(event, RuntimeEvent::ContextContributionEmitted { .. })),
        "cancellation before the next start leaves no durable status emission"
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn cancellation_after_drain_append_stops_before_the_next_turn() {
    let call = ToolCall {
        id: ToolCallId::new("call-1"),
        tool_id: ToolId::new("tool-alpha"),
        name: "alpha".to_owned(),
        arguments: serde_json::json!({}),
        arguments_error: None,
    };
    let adapter = Arc::new(ScriptedAdapter::new(vec![tool_call_script(&call)]));
    let mut tools = ToolRegistry::new();
    tools
        .register(
            InstantTool::definition("tool-alpha", "alpha"),
            std::sync::Arc::new(InstantTool),
        )
        .expect("register tool");
    let store = Arc::new(
        rustx_session::Session::in_memory(ConversationId::new(
            "conv_36524fd8-f674-7fc2-8125-06d01fee0e18",
        ))
        .expect("in-memory store"),
    );
    let tool_runtime = tool_runtime_with_store(
        "conv_36524fd8-f674-7fc2-8125-06d01fee0e18",
        Some(store.clone()),
    );
    let mailbox = tool_runtime.mailbox();
    mailbox
        .enqueue(inbound_message("msg-a", "A", UserSource::Human))
        .expect("enqueue A before the attempt");
    let cancellation = AgentCancellation::new(CancellationReason::UserRequested);
    let (pause, reached_rx, release_tx) = ContinuationBoundaryPause::install();
    let controller = boundary_controller(reached_rx, release_tx, cancellation.clone());

    let lease = capability_lease(tools, &tool_runtime).await.into_lease();
    let execution = AgentExecution::new(
        request(&adapter),
        lease,
        &cancellation,
        crate::scripted_suites::support::default_execution_policy(),
        runtime(&adapter),
        &tool_runtime,
        crate::agent::AttemptLifecycle::full_access(),
    )
    .expect("conversation identity matches the tool runtime");
    execution
        .pauses
        .continuation_pause
        .lock()
        .expect("continuation pause lock")
        .replace(pause);
    let result = execution.run().await;
    controller.await.expect("controller task");
    let events = event_history(store.as_ref());

    assert_eq!(
        adapter.request_count(),
        1,
        "no next model turn begins after the drained batch is committed"
    );
    assert_eq!(
        events,
        expected_trace(Some("msg-a")),
        "the exact trace ends with the single AttemptCancelled terminal event"
    );
    assert_eq!(
        result.outcome,
        rustx_events::types::AttemptOutcome::Cancelled {
            reason: CancellationReason::UserRequested,
        }
    );
    let current_messages = result.messages();
    let committed: Vec<&MessageBlock> = current_messages
        .iter()
        .filter(
            |block| matches!(block, MessageBlock::User(user) if user.id == MessageId::new("msg-a")),
        )
        .collect();
    assert_eq!(
        committed.len(),
        1,
        "the drained batch appears exactly once in canonical history"
    );
    assert!(
        mailbox.select_pending_batch().expect("select").is_none(),
        "the adopted batch is consumed from the durable inbox and never requeued"
    );
}

struct ParkingBackgroundTool {
    definition: ToolDefinition,
    started: tokio::sync::watch::Sender<bool>,
    release: tokio::sync::watch::Sender<bool>,
}

impl ParkingBackgroundTool {
    fn new() -> (
        Self,
        tokio::sync::watch::Receiver<bool>,
        tokio::sync::watch::Sender<bool>,
    ) {
        let (started, started_rx) = tokio::sync::watch::channel(false);
        let (release, _release_rx) = tokio::sync::watch::channel(false);
        (
            Self {
                definition: ToolDefinition {
                    output_schema: None,
                    id: ToolId::new("tool-bg"),
                    name: "bg".to_owned(),
                    description: String::new(),
                    input_schema: serde_json::json!({"type": "object"}).into(),
                    execution_policy: ToolExecutionPolicy::BackgroundOnly,
                    replay_policy: ToolReplayPolicy::Never,
                    origin: crate::scripted_suites::common::fixture_origin("bg"),
                },
                started,
                release: release.clone(),
            },
            started_rx,
            release,
        )
    }
}

impl ToolExecutor for ParkingBackgroundTool {
    fn start<'a>(
        &'a self,
        _invocation: ToolInvocation,
        context: crate::tools::executor::ToolExecutionContext<'a>,
    ) -> rustx_host::tools::ToolExecutionHandle<'a> {
        let started = self.started.clone();
        let mut release = self.release.subscribe();
        rustx_host::tools::ToolExecutionHandle::settled_by_operation(
            Box::pin(async move {
                started.send_replace(true);
                release
                    .wait_for(|released| *released)
                    .await
                    .expect("release channel stays open");
                ToolExecutionResult {
                    todo_effects: Vec::new(),
                    deliveries: Vec::new(),
                    status: ToolExecutionStatus::Success,
                    content: Vec::new(),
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

    fn progress_capability(&self) -> rustx_transcript::tools::deadline::ToolProgressCapability {
        rustx_transcript::tools::deadline::ToolProgressCapability::None
    }
}

const LIVENESS_GUARD: std::time::Duration = std::time::Duration::from_mins(2);

/// Exact deterministic proof for the background terminal inbound.
///
/// The production finite-watermark contract under test (Issue #63):
///
/// ```text
/// once a safe-boundary selection froze its finite watermark, an inbound
/// whose durable acceptance linearizes after that selection can never
/// join the selected batch — it belongs to the next safe boundary
/// ```
///
/// The test constructs the exact happens-before chain using only the
/// test-only continuation-boundary pause and the parking background
/// executor; no sleep or scheduler-timing assumption participates in the
/// proof:
///
/// ```text
/// [human] durably accepted before the attempt starts (sequence 1)
/// turn 1 (continuation) dispatches the parking background tool
/// turn 1 completes → safe-boundary selection/adoption #1 commits
///   [human] (sequence 1) — the first finite batch is frozen forever
/// Agent Loop parks at the continuation boundary before turn 2
/// background runner settled → terminal durably accepted (sequence 2)
///   — provably after adoption #1 (the loop is parked)
/// Agent Loop released → turn 2 request observes [human], no terminal
/// turn 3 request observes the terminal exactly once
/// ```
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
#[allow(clippy::too_many_lines)]
async fn terminal_inbound_after_snapshot_can_never_join_the_first_batch() {
    let store = Arc::new(
        rustx_session::Session::in_memory(ConversationId::new(
            "conv_36524fd8-f674-7fc2-8125-06d01fee0e18",
        ))
        .expect("in-memory store"),
    );
    let tool_runtime = tool_runtime_with_store(
        "conv_36524fd8-f674-7fc2-8125-06d01fee0e18",
        Some(store.clone()),
    );
    let mailbox = tool_runtime.mailbox();
    mailbox
        .enqueue(inbound_message("msg-human", "hello", UserSource::Human))
        .expect("accept the human message");

    let call = ToolCall {
        id: ToolCallId::new("call-bg"),
        tool_id: ToolId::new("tool-bg"),
        name: "bg".to_owned(),
        arguments: serde_json::json!({}),
        arguments_error: None,
    };
    let adapter = Arc::new(ScriptedAdapter::new(vec![
        tool_call_script(&call),
        vec![
            ModelEvent::Started,
            ModelEvent::TextDelta {
                block_index: ContentBlockIndex::new(0),
                text: "turn two".to_owned(),
            },
            ModelEvent::Completed {
                finish_reason: ModelFinishReason::Stop,
                usage: None,
            },
        ],
        vec![
            ModelEvent::Started,
            ModelEvent::TextDelta {
                block_index: ContentBlockIndex::new(0),
                text: "turn three".to_owned(),
            },
            ModelEvent::Completed {
                finish_reason: ModelFinishReason::Stop,
                usage: None,
            },
        ],
    ]));
    let (tool, mut started, release) = ParkingBackgroundTool::new();
    let mut tools = ToolRegistry::new();
    tools
        .register(tool.definition.clone(), Arc::new(tool))
        .expect("register bg tool");
    let cancellation = AgentCancellation::new(CancellationReason::UserRequested);
    let background = tool_runtime.background().clone();
    let (pause, mut pause_reached, pause_release) = ContinuationBoundaryPause::install();
    let controller = tokio::spawn(async move {
        tokio::time::timeout(LIVENESS_GUARD, started.wait_for(|started| *started))
            .await
            .expect("bg runner start wait exceeded liveness guard")
            .expect("bg runner started");
        tokio::time::timeout(LIVENESS_GUARD, pause_reached.wait_for(|reached| *reached))
            .await
            .expect("continuation wait exceeded liveness guard")
            .expect("continuation boundary reached");
        // 3. Settle the runner: its terminal inbound is durably accepted
        //    after adoption #1 already froze the first finite batch. The
        //    registry terminal observation proves the durable enqueue
        //    completed (finish publishes before notifying state).
        release.send_replace(true);
        let execution_id = background
            .all_snapshots()
            .into_iter()
            .next()
            .unwrap()
            .execution_id;
        background
            .wait_until_terminal(&execution_id)
            .await
            .expect("the terminal state is durably published");
        pause_release
            .send(())
            .expect("release the first continuation boundary");
        pause_release
            .send(())
            .expect("release the second continuation boundary");
        format!("background-{execution_id}-terminal")
    });
    let lease = capability_lease(tools, &tool_runtime).await.into_lease();
    let execution = AgentExecution::new(
        request(&adapter),
        lease,
        &cancellation,
        crate::scripted_suites::support::default_execution_policy(),
        runtime(&adapter),
        &tool_runtime,
        crate::agent::AttemptLifecycle::full_access(),
    )
    .expect("conversation identity matches the tool runtime");
    execution
        .pauses
        .continuation_pause
        .lock()
        .expect("continuation pause lock")
        .replace(pause);
    let _result = tokio::time::timeout(LIVENESS_GUARD, execution.run())
        .await
        .expect("the attempt terminates");
    let terminal_id = tokio::time::timeout(LIVENESS_GUARD, controller)
        .await
        .expect("the controller terminates")
        .expect("controller task");

    assert_eq!(adapter.requests.lock().unwrap().len(), 2);
    let mut followup = request(&adapter);
    followup.attempt_id = AttemptId::new("terminal-followup");
    (followup.conversation, followup.initial_turn_trigger) =
        crate::scripted_suites::support::domain_controls::adopt_job_followup(&tool_runtime);
    let lease = capability_lease(ToolRegistry::new(), &tool_runtime)
        .await
        .into_lease();
    let continued = AgentExecution::new(
        followup,
        lease,
        &cancellation,
        crate::scripted_suites::support::default_execution_policy(),
        runtime(&adapter),
        &tool_runtime,
        crate::agent::AttemptLifecycle::full_access(),
    )
    .unwrap()
    .run()
    .await;
    assert!(
        matches!(continued.outcome, AttemptOutcome::Completed { .. }),
        "{:?}",
        continued.outcome
    );
    let requests = adapter.requests.lock().expect("requests lock").clone();
    assert_eq!(
        requests.len(),
        3,
        "the terminal owns a separate followup after the first attempt stops"
    );
    let second_request = &requests[1];
    assert!(
        second_request.messages.iter().any(|message| {
            matches!(message, rustx_model::input::ModelInputMessage::Canonical(MessageBlock::User(user)) if user.id == MessageId::new("msg-human"))
        }),
        "the human message joins the second request"
    );
    assert!(
        !second_request.messages.iter().any(|message| {
            matches!(message, rustx_model::input::ModelInputMessage::Canonical(MessageBlock::User(user)) if user.id.as_str() == terminal_id)
        }),
        "the terminal can never appear in the first drained batch"
    );
    assert!(
        requests[2]
            .messages
            .iter()
            .any(|message| matches!(message, rustx_model::input::ModelInputMessage::Canonical(MessageBlock::User(user)) if user.id.as_str() == terminal_id)),
        "the terminal inbound waits for the next drained batch"
    );
    let terminal_occurrences = requests
        .iter()
        .flat_map(|request| &request.messages)
        .filter(|message| {
            matches!(message, rustx_model::input::ModelInputMessage::Canonical(MessageBlock::User(user)) if user.id.as_str() == terminal_id)
        })
        .count();
    assert_eq!(
        terminal_occurrences, 1,
        "the terminal inbound is drained and committed exactly once"
    );
    assert!(
        mailbox.select_pending_batch().expect("select").is_none(),
        "the durable inbox is drained"
    );
}

fn seed_activation_budget(path: &std::path::Path) -> (ConversationId, ToolRegistry) {
    use crate::runtime::identity::{AgentId, SubagentId};
    use rustx_session::Session;
    use rustx_session::sqlite::test_support::{child_conversation_id, own_normal_subagent};

    let parent = Session::open(
        ConversationId::new("conv_36524fd8-f674-7fc2-8125-06d01fee0e18"),
        path,
    )
    .unwrap();
    let activation = SubagentId::for_conversation(parent.conversation_id(), 1);
    own_normal_subagent(&parent, &activation, &AgentId::new("agent-a"));
    let child = child_conversation_id(activation.as_str());
    let mut tools = ToolRegistry::new();
    tools
        .register(
            InstantTool::definition("runtime-check", "check"),
            Arc::new(InstantTool),
        )
        .unwrap();
    let store = Session::open(child.clone(), path).unwrap();
    store.initialize(&[]).unwrap();
    crate::scripted_suites::durable::seed_completed_requests(
        &store,
        98,
        &tools.model_definitions(),
    );
    drop(store);
    (child, tools)
}

#[tokio::test]
async fn activation_budget_charges_parallel_work_once_and_reserves_the_final_report() {
    use rustx_session::Session;

    let value = serde_json::json!({"passed": true, "summary": "done"});
    let check = |id| workflow_call(id, "check", serde_json::json!({}));
    for (workflow, valid) in [(false, true), (false, false), (true, true), (true, false)] {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("session.sqlite");
        let (child, tools) = seed_activation_budget(&path);
        let store = Arc::new(Session::open(child.clone(), &path).unwrap());
        let final_turn = match (workflow, valid) {
            (true, true) => {
                tool_call_script(&workflow_call("report", "workflow_output", value.clone()))
            }
            (false, false) => tool_call_script(&check("forbidden")),
            _ => workflow_output_turn(&[], Some("done")),
        };
        let adapter = Arc::new(ScriptedAdapter::new(vec![
            workflow_output_turn(&[check("left"), check("right")], None),
            transient_failure(),
            final_turn,
        ]));
        let tool_runtime = tool_runtime_with_store(child.as_str(), Some(store.clone()));
        let lease = capability_lease(tools, &tool_runtime).await.into_lease();
        let cancellation = AgentCancellation::new(CancellationReason::UserRequested);
        let mut policy = crate::scripted_suites::support::default_execution_policy();
        let latch = Arc::new(
            crate::runtime::workflow::WorkflowOutputLatch::new(workflow_output_schema()).unwrap(),
        );
        policy.role = if workflow {
            crate::runtime::ConversationRole::WorkflowAgentRun {
                output: Some(latch.clone()),
            }
        } else {
            crate::runtime::ConversationRole::SubagentChild
        };
        let mut input = request(&adapter);
        input.conversation_id = child;
        let result = AgentExecution::new(
            input,
            lease,
            &cancellation,
            policy,
            runtime(&adapter),
            &tool_runtime,
            crate::agent::AttemptLifecycle::full_access(),
        )
        .unwrap()
        .run()
        .await;
        assert_eq!(result.durable_failure, None);
        assert!(
            matches!(
                (&result.outcome, valid),
                (AttemptOutcome::Completed { .. }, true)
                    | (AttemptOutcome::LimitExceeded { .. }, false)
            ),
            "workflow={workflow}, valid={valid}, outcome={:?}",
            result.outcome
        );
        assert_eq!(
            latch.committed_value(),
            (workflow && valid).then(|| value.clone())
        );
        let requests = adapter.requests();
        assert_eq!(requests.len(), 3);
        assert!(requests[0].tools.iter().any(|tool| tool.name == "check"));
        for report in &requests[1..] {
            assert_eq!(report.tools.len(), usize::from(workflow));
            assert!(
                report
                    .tools
                    .iter()
                    .all(|tool| tool.name == "workflow_output")
            );
        }
        assert_eq!(store.activation_budget().unwrap().unwrap().calls, 100);
        if workflow && !valid {
            assert!(
                store.workflow_correction_turn().unwrap().is_none(),
                "an exhausted activation cannot request a correction"
            );
        }
        let events = event_history(&store);
        let requested = events.iter().filter_map(|event| match event {
            RuntimeEvent::ToolCallRequested { tool_call_id, .. } => Some(tool_call_id.as_str()),
            _ => None,
        });
        assert!(requested.eq(["left", "right"]));
        assert_eq!(
            events
                .iter()
                .filter(|e| matches!(e, RuntimeEvent::ToolExecutionStarted { .. }))
                .count(),
            2
        );
    }
}
