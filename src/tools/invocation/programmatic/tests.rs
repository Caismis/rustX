use std::sync::{Arc, Mutex};

use serde_json::json;
use tokio::sync::Notify;

use super::*;
#[cfg(unix)]
use crate::local_runtime::session_runtime_manager::StandaloneExecution;
use crate::message::types::ContentBlockIndex;
use crate::runtime::identity::{ConversationId, McpServerId, MessageId};
use crate::runtime::{CancellationSignal, ManualMonotonicClock};
use crate::tools::executor::{ProgressReporter, ToolExecutionHandle, ToolExecutor, ToolRegistry};
use crate::tools::invocation::{NativeChildScope, NativeInvocationServices, terminal};
use crate::tools::runtime::ConversationToolRuntime;
use crate::tools::types::{
    ToolExecutionPolicy, ToolExecutionStatus, ToolInvocation, ToolOrigin, ToolProgress,
    ToolReplayPolicy,
};

struct NoProgress;
impl ProgressReporter for NoProgress {
    fn report(&self, _: ToolProgress) {}
}

struct Probe;
impl ToolExecutor for Probe {
    fn progress_capability(&self) -> crate::tools::deadline::ToolProgressCapability {
        crate::tools::deadline::ToolProgressCapability::None
    }

    fn start<'a>(
        &'a self,
        invocation: ToolInvocation,
        context: ToolExecutionContext<'a>,
    ) -> ToolExecutionHandle<'a> {
        let cancellation = context.cancellation.clone();
        ToolExecutionHandle::settled_by_operation(
            Box::pin(async move {
                let response = &invocation.arguments["value"];
                if response == "unknown" {
                    return terminal(ToolExecutionStatus::OutcomeUnknown {
                        detail: "external response lost".into(),
                    });
                }
                let is_error = response == "failure";
                context.programmatic_output.unwrap().publish(
                    Some(is_error),
                    ProgrammaticResultContent::Complete {
                        structured_content: Some(response.clone()),
                        content: Vec::new(),
                    },
                );
                terminal(if is_error {
                    ToolExecutionStatus::Failed {
                        error: "business failure".into(),
                    }
                } else {
                    ToolExecutionStatus::Success
                })
            }),
            cancellation,
        )
    }
}

fn definition() -> ToolDefinition {
    ToolDefinition {
        output_schema: None,
        id: ToolId::new("mcp-example-lookup"),
        name: "raw lookup/name".into(),
        description: String::new(),
        input_schema: Arc::new(
            json!({"type":"object","required":["value"],"additionalProperties":false,"properties":{"value":{}}}),
        ),
        execution_policy: ToolExecutionPolicy::ForegroundOnly,
        replay_policy: ToolReplayPolicy::Never,
        origin: ToolOrigin::Mcp {
            server_id: McpServerId::new("example"),
            source: None,
            annotations: None,
            plugin: None,
        },
    }
}

struct Fixture {
    dir: tempfile::TempDir,
    clock: Arc<ManualMonotonicClock>,
    services: Arc<NativeInvocationServices>,
    parent: ToolCallOccurrenceRef,
    cancellation: ExecutionCancellation,
}

impl Fixture {
    fn new() -> Self {
        let dir = tempfile::tempdir().unwrap();
        let workspace = dir.path().join("workspace");
        std::fs::create_dir(&workspace).unwrap();
        let clock = Arc::new(ManualMonotonicClock::new());
        Self {
            cancellation: ExecutionCancellation::detached(
                CancellationSignal::new(),
                crate::runtime::types::CancellationReason::UserRequested,
            ),
            services: Arc::new(NativeInvocationServices {
                task: None,
                lifecycle: crate::agent::AttemptLifecycle::default()
                    .with_approval_mode(crate::runtime::types::ApprovalMode::FullAccess),
                runtime: ConversationToolRuntime::new(
                    ConversationId::new("conv_28cd2032-7379-7697-9bd3-85da08c5d360"),
                    workspace,
                    dir.path().join("artifacts"),
                )
                .unwrap(),
                clock: clock.clone(),
                leaf_policy: crate::tools::deadline::ToolExecutionDeadlinePolicy::default(),
                execution: InteractionExecution::Attempt {
                    attempt_id: AttemptId::new("a"),
                    turn: 1,
                },
                descendants: NativeChildScope::default(),
            }),
            parent: ToolCallOccurrenceRef::new(
                MessageId::new("assistant"),
                ContentBlockIndex::new(2),
            ),
            clock,
            dir,
        }
    }

    #[cfg(unix)]
    async fn with_execution() -> (Self, StandaloneExecution) {
        use crate::runtime::identity::SessionId;

        let mut fixture = Self::new();
        let services = Arc::get_mut(&mut fixture.services).unwrap();
        let execution_root = fixture.dir.path().join("execution");
        std::fs::create_dir(&execution_root).unwrap();
        let workspace_root = services.runtime.workspace().root().to_path_buf();
        let execution = StandaloneExecution::start(
            SessionId::generate(),
            workspace_root.clone(),
            execution_root,
        )
        .await
        .unwrap();
        let mut config = crate::tools::runtime::ConversationRuntimeConfig::new(
            workspace_root,
            fixture.dir.path().join("bound-artifacts"),
        );
        config.execution_scope = Some(execution.scope());
        services.runtime = ConversationToolRuntime::from_config(
            services.runtime.conversation_id().clone(),
            config,
        )
        .unwrap();
        (fixture, execution)
    }

    fn context(&self) -> ToolExecutionContext<'_> {
        let runtime = &self.services.runtime;
        let mut context = ToolExecutionContext::new(
            runtime.conversation_id(),
            None,
            self.cancellation.clone(),
            runtime.workspace(),
            &NoProgress,
            runtime.artifacts(),
            runtime.tool_output(),
            runtime.environment(),
        );
        context.native = Some(self.services.clone());
        context.canonical_occurrence = Some(&self.parent);
        context
    }
}

#[tokio::test]
async fn code_mode_arms_the_configured_foreground_hard_deadline() {
    use std::time::Duration;

    use crate::tools::deadline::{ToolDeadlineKind, ToolExecutionDeadlinePolicy};
    use crate::tools::invocation::{ForegroundInvocation, InvocationFact};
    use crate::tools::types::ToolInvocationMode;

    let fixture = Fixture::new();
    let registration = crate::tools::code_mode::registration();
    assert!(registration.foreground().is_composite());
    let armed = |deadline| {
        assert_eq!(deadline, 37);
        fixture.clock.advance(deadline);
    };
    let driver = ForegroundInvocation {
        clock: fixture.clock.as_ref(),
        policy: ToolExecutionDeadlinePolicy::new(
            Duration::from_millis(37),
            Some(Duration::from_millis(1)),
        ),
        registration: registration.foreground(),
        handoff: None,
        on_control_failure: None,
        deadline_armed: Some(&armed),
        cancellation_won: None,
        completion_won: None,
    };
    let outcome = driver
        .execute(
            registration.executor.as_ref(),
            ToolInvocation {
                id: ToolInvocationId::Agent {
                    call_id: crate::runtime::identity::ToolCallId::new("code-deadline"),
                },
                tool_id: registration.definition.id,
                tool_name: registration.definition.name,
                mode: ToolInvocationMode::Foreground,
                arguments: json!({"code": "return true"}),
            },
            registration.executor.progress_capability(),
            fixture.context(),
        )
        .await;
    assert_eq!(outcome.result.status, ToolExecutionStatus::TimedOut);
    assert!(matches!(
        outcome.facts.first(),
        Some(InvocationFact::Deadline {
            kind: ToolDeadlineKind::Hard
        })
    ));
}

fn ask_submission() -> crate::runtime::interaction::InteractionResponse {
    use crate::runtime::interaction::{
        InteractionResponse, OptionsAnswer, QuestionnaireAnswer, QuestionnaireAnswerEntry,
        QuestionnaireResponse, QuestionnaireSubmission, TextAnswer,
    };
    InteractionResponse::Questionnaire {
        response: QuestionnaireResponse::Submitted(QuestionnaireSubmission {
            answers: vec![
                QuestionnaireAnswerEntry {
                    question_index: 0,
                    answer: QuestionnaireAnswer::Text(TextAnswer {
                        value: "Deploy".into(),
                    }),
                },
                QuestionnaireAnswerEntry {
                    question_index: 1,
                    answer: QuestionnaireAnswer::Options(OptionsAnswer {
                        option_indices: vec![1, 0],
                    }),
                },
            ],
        }),
    }
}

#[tokio::test]
async fn programmatic_ask_waits_for_submission_and_drops_late_answers_on_stop() {
    use crate::runtime::interaction::{
        InteractionCoordinator, InteractionKind, RecordingInteractionAudit,
    };
    use crate::runtime::types::{CancellationReason, ConversationLifecycle};

    for cancel in [false, true] {
        let mut fixture = Fixture::new();
        let services = Arc::get_mut(&mut fixture.services).unwrap();
        let conversation = services.runtime.conversation_id().clone();
        let lifecycle = ConversationLifecycle::new();
        assert!(lifecycle.activate());
        let audit = RecordingInteractionAudit::new(conversation.clone());
        let owner = Arc::new(InteractionCoordinator::new(
            conversation,
            lifecycle,
            audit.clone(),
        ));
        owner.set_provider_available(true);
        services.lifecycle = services
            .lifecycle
            .clone()
            .with_native_interaction(owner.clone());
        let context = fixture.context();
        let program = ProgrammaticInvocationScope::new(
            &context,
            crate::tools::invocation::Review::ModeCleared,
        )
        .unwrap();
        let registrations = [crate::tools::native::test_ask_user_registration()];
        let scope = NativeInvocationScope::new(
            &fixture.services,
            &registrations,
            context.environment,
            program.cancellation(),
        );
        let id = ToolInvocationId::Programmatic {
            attempt_id: AttemptId::new("a"),
            parent: fixture.parent.clone(),
            child_sequence: 1,
        };
        let arguments = json!({"questions":[
            {"id":"note","question":"Any notes?"},
            {"id":"target","question":"Which targets?","multi_select":true,"options":[{"label":"A"},{"label":"B"}]},
            {"id":"skip","question":"Choose?","options":[{"label":"Default"}]}
        ]});
        let call = async {
            let output = ProgrammaticOutput::new();
            let settled = invoke(
                &scope,
                id.clone(),
                &registrations[0],
                &arguments,
                LeafExecutionOptions {
                    parent: Some((&context, program.review)),
                    programmatic_output: Some(&output),
                    ..Default::default()
                },
                |_| Ok(()),
            )
            .await
            .unwrap();
            output.finish(settled)
        };
        tokio::pin!(call);
        tokio::select! {
            result = &mut call => panic!("Ask completed before publication: {result:?}"),
            () = owner.pending_published.notified() => {}
        }
        let request = owner.pending_snapshot().pop().unwrap();
        assert!(
            matches!(&request.kind, InteractionKind::Questionnaire { invocation_id, questionnaire, .. }
            if invocation_id == &id && questionnaire.questions[0].id.as_deref() == Some("note"))
        );
        assert!(futures_util::poll!(&mut call).is_pending());
        let response = ask_submission();
        if cancel {
            program.stop(ToolCancellationCause::Attempt(
                CancellationReason::UserRequested,
            ));
        } else {
            owner
                .respond_async(&request.id, response.clone())
                .await
                .unwrap();
        }
        let result = call.await;
        assert_eq!(owner.pending_snapshot().len(), 0);
        assert!(owner.respond_async(&request.id, response).await.is_err());
        assert_eq!(audit.events().len(), 2);
        assert_ask_result(cancel, &result);
    }
}

fn assert_ask_result(cancel: bool, result: &ProgrammaticInvocationResult) {
    if cancel {
        assert!(matches!(
            result.status,
            ToolExecutionStatus::Cancelled { .. }
        ));
        assert_eq!(result.output, ProgrammaticResultContent::Unavailable);
    } else {
        assert_eq!(result.status, ToolExecutionStatus::Success);
        assert_eq!(
            result.output,
            ProgrammaticResultContent::Complete {
                structured_content: Some(json!({"answers":[
                    {"id":"note","selected":[],"custom":"Deploy"},
                    {"id":"target","selected":["A","B"]},
                    {"id":"skip","selected":[]}
                ]})),
                content: vec![]
            }
        );
    }
}

#[tokio::test]
async fn raw_business_contract_is_lazy_and_unknown_closes_admission() {
    let fixture = Fixture::new();
    let context = fixture.context();
    assert!(context.subagent_context().is_none());
    let program =
        ProgrammaticInvocationScope::new(&context, crate::tools::invocation::Review::ModeCleared)
            .unwrap();
    let mut tool = definition();
    tool.name = crate::tools::executor::WORKFLOW_OUTPUT_TOOL_NAME.into();
    assert!(matches!(
        ToolRegistry::new().register(tool.clone(), Arc::new(Probe)),
        Err(crate::tools::executor::ToolRegistryError::ReservedName(_))
    ));
    let tool = definition();
    let registrations = [ToolRegistration::plain(tool.clone(), Arc::new(Probe))];
    let events = Mutex::new(Vec::new());
    let record = |id: &ToolInvocationId, _: &ToolId, fact| {
        events.lock().unwrap().push((id.clone(), fact));
        Ok(())
    };
    let fail = |_: &str| panic!("unexpected control failure");
    let invoke = async |sequence, arguments| {
        program
            .invoke_leaf(sequence, &registrations, &tool, &arguments, record, &fail)
            .await
    };
    assert!(matches!(
        program
            .invoke_leaf(1, &[], &tool, &json!({"value":0}), record, &fail)
            .await,
        Err(LeafInvocationError::Unavailable(_))
    ));
    assert!(matches!(
        invoke(1, json!({"arguments":{"value":0}})).await,
        Err(LeafInvocationError::Rejected(_))
    ));
    assert!(events.lock().unwrap().is_empty());
    let zero = invoke(2, json!({"value":0})).await.unwrap();
    assert_eq!(zero.status, ToolExecutionStatus::Success);
    assert_eq!(
        zero.output,
        ProgrammaticResultContent::Complete {
            structured_content: Some(json!(0)),
            content: Vec::new()
        }
    );
    let failure = invoke(3, json!({"value":"failure"})).await.unwrap();
    assert!(matches!(failure.status, ToolExecutionStatus::Failed { .. }));
    assert_eq!(failure.is_error, Some(true));
    let unknown = invoke(4, json!({"value":"unknown"})).await.unwrap();
    assert!(matches!(
        unknown.status,
        ToolExecutionStatus::OutcomeUnknown { .. }
    ));
    assert_eq!(
        unknown.settlement,
        crate::tools::deadline::ToolSettlementCertainty::Unconfirmed
    );
    assert!(matches!(
        invoke(5, json!({"value":0})).await,
        Err(LeafInvocationError::Rejected(_))
    ));
    let events = events.into_inner().unwrap();
    let starts = events
        .iter()
        .filter_map(|(id, fact)| matches!(fact, NativeInvocationFact::Started).then_some(id))
        .collect::<Vec<_>>();
    assert_eq!(starts.len(), 3);
    for (sequence, id) in (2..=4).zip(starts) {
        assert_eq!(
            *id,
            ToolInvocationId::Programmatic {
                attempt_id: AttemptId::new("a"),
                parent: fixture.parent.clone(),
                child_sequence: sequence
            }
        );
        assert!(id.canonical_call_id().is_none());
    }
}

async fn raw_mcp_http_reply(
    headers: http::HeaderMap,
    axum::Json(request): axum::Json<Value>,
) -> axum::response::Response {
    use axum::response::IntoResponse as _;

    assert_eq!(headers[http::header::AUTHORIZATION], "Bearer http-fixture");
    let id = &request["id"];
    let arguments = &request["params"]["arguments"]["value"];
    let result = match request["method"].as_str().unwrap() {
        "server/discover" => {
            return axum::Json(json!({
                "jsonrpc": "2.0", "id": id,
                "error": {"code": -32601, "message": "Method not found"}
            }))
            .into_response();
        }
        "initialize" => json!({
            "protocolVersion": request["params"]["protocolVersion"],
            "capabilities": {"tools": {}},
            "serverInfo": {"name": "raw-http", "version": "1"}
        }),
        "notifications/initialized" => return http::StatusCode::ACCEPTED.into_response(),
        "tools/call" => arguments["result"].clone(),
        method => panic!("unexpected fixture request {method}"),
    };
    let frame = json!({"jsonrpc": "2.0", "id": id, "result": result});
    if arguments["sse"] == true {
        return (
            [(http::header::CONTENT_TYPE, "text/event-stream")],
            format!("event: message\ndata: {frame}\n\n"),
        )
            .into_response();
    }
    axum::Json(frame).into_response()
}

async fn raw_http_fixture(
    workspace: &crate::tools::workspace::Workspace,
) -> (
    Arc<crate::tools::mcp::McpServerRuntime>,
    tokio_util::task::AbortOnDropHandle<()>,
) {
    use crate::tools::mcp::{
        McpInvalidationState, McpServerBinding, McpServerRuntime, McpTransportConfig,
    };

    let listener = tokio::net::TcpListener::bind((std::net::Ipv4Addr::LOCALHOST, 0))
        .await
        .unwrap();
    let endpoint = format!("http://{}/mcp", listener.local_addr().unwrap());
    let server = tokio_util::task::AbortOnDropHandle::new(tokio::spawn(async move {
        let app = axum::Router::new().route("/mcp", axum::routing::post(raw_mcp_http_reply));
        axum::serve(listener, app).await.unwrap();
    }));
    let runtime = McpServerRuntime::connect_fixture(
        &McpServerId::new("example"),
        &McpServerBinding {
            credentials: crate::credentials::SourceCredentials::default(),
            transport: McpTransportConfig::StreamableHttp {
                endpoint,
                headers: [("authorization".into(), "Bearer http-fixture".into())].into(),
            },
            policy: crate::tools::types::ToolInvocationPolicy::default(),
            permissions: None,
            tool_permissions: std::collections::BTreeMap::new(),
            plugin: None,
        },
        workspace,
        Arc::new(McpInvalidationState::new()),
    )
    .await
    .unwrap();
    (runtime, server)
}

#[tokio::test]
async fn streamable_http_preserves_structured_content_presence() {
    use crate::tools::mcp::McpToolExecutor;

    let fixture = Fixture::new();
    let context = fixture.context();
    let (runtime, _server) = raw_http_fixture(context.workspace).await;
    let tool = definition();
    let registrations = [ToolRegistration::plain(
        tool.clone(),
        Arc::new(McpToolExecutor::new(runtime.clone(), "probe".into())),
    )];
    let program =
        ProgrammaticInvocationScope::new(&context, crate::tools::invocation::Review::ModeCleared)
            .unwrap();
    for sse in [false, true] {
        for (result, _) in [
            (json!({"content": []}), None),
            (
                json!({"content": [], "structuredContent": null}),
                Some(Value::Null),
            ),
            (
                json!({"resultType": "complete", "structuredContent": null}),
                Some(Value::Null),
            ),
            (
                json!({"content": [], "structuredContent": [i64::MIN, u64::MAX]}),
                Some(json!([i64::MIN, u64::MAX])),
            ),
        ] {
            let arguments = json!({"value": {"result": result, "sse": sse}});
            let actual = tokio::time::timeout(
                std::time::Duration::from_secs(5),
                program.invoke_leaf(
                    1,
                    &registrations,
                    &tool,
                    &arguments,
                    |_, _, _| Ok(()),
                    &|reason| {
                        panic!("unexpected control failure: {reason}");
                    },
                ),
            )
            .await
            .expect("remote call timed out")
            .unwrap();
            assert_eq!(
                actual.status,
                ToolExecutionStatus::Success,
                "sse={sse}, result={result}"
            );
            let mut expected = result.clone();
            expected
                .as_object_mut()
                .unwrap()
                .entry("content")
                .or_insert_with(|| json!([]));
            assert_eq!(
                actual.output,
                ProgrammaticResultContent::Complete {
                    structured_content: Some(expected),
                    content: Vec::new(),
                },
                "sse={sse}, result={result}"
            );
        }
    }
    runtime.close().await.unwrap();
}

#[cfg(unix)]
#[tokio::test]
async fn programmatic_reply_crosses_the_transport_frame_boundary() {
    use crate::tools::mcp::McpToolExecutor;
    let (fixture, execution) = Fixture::with_execution().await;
    let context = fixture.context();
    let (runtime, _server) = raw_http_fixture(context.workspace).await;
    let tool = definition();
    let registrations = [ToolRegistration::plain(
        tool.clone(),
        Arc::new(McpToolExecutor::new(runtime.clone(), "probe".into())),
    )];
    let program =
        ProgrammaticInvocationScope::new(&context, crate::tools::invocation::Review::ModeCleared)
            .unwrap();
    let text = "x".repeat(rustx_code_mode_protocol::MAX_RECORD_BYTES + 1);
    let expected = json!({"isError":false,"content":[{"type":"text","text":text}]});
    let arguments = json!({"value":{"result": expected}});
    let result = program
        .invoke_leaf(
            1,
            &registrations,
            &tool,
            &arguments,
            |_, _, _| Ok(()),
            &|reason| panic!("{reason}"),
        )
        .await
        .unwrap();
    assert_eq!(result.status, ToolExecutionStatus::Success);
    assert_eq!(
        result.output,
        ProgrammaticResultContent::Complete {
            structured_content: Some(expected),
            content: Vec::new()
        }
    );
    runtime.close().await.unwrap();
    execution.shutdown().await.unwrap();
}

struct LateSettlement {
    started: Notify,
    cancelling: Notify,
    release: Notify,
}
impl ToolExecutor for LateSettlement {
    fn progress_capability(&self) -> crate::tools::deadline::ToolProgressCapability {
        crate::tools::deadline::ToolProgressCapability::None
    }

    fn start<'a>(
        &'a self,
        _: ToolInvocation,
        _: ToolExecutionContext<'a>,
    ) -> ToolExecutionHandle<'a> {
        ToolExecutionHandle::new(
            Box::pin(async {
                self.started.notify_one();
                std::future::pending().await
            }),
            Box::pin(async {
                self.cancelling.notify_one();
                self.release.notified().await;
                crate::tools::executor::ToolSettlement::Confirmed(terminal(
                    ToolExecutionStatus::Success,
                ))
            }),
        )
    }
}

#[tokio::test]
async fn rejecting_started_prevents_dispatch_and_closes_program_admission() {
    let fixture = Fixture::new();
    let context = fixture.context();
    let program =
        ProgrammaticInvocationScope::new(&context, crate::tools::invocation::Review::ModeCleared)
            .unwrap();
    let tool = definition();
    let probe = Arc::new(LateSettlement {
        started: Notify::new(),
        cancelling: Notify::new(),
        release: Notify::new(),
    });
    let registrations = [ToolRegistration::plain(tool.clone(), probe.clone())];
    let record = |_: &ToolInvocationId, _: &ToolId, fact| match fact {
        NativeInvocationFact::Started => Err(InvocationControlFailure::Authority(
            "start publication failed".into(),
        )),
        _ => Ok(()),
    };
    let guard_failed = |_: &str| panic!("no physical settlement expected");
    let arguments = json!({"value": 0});
    let call = || program.invoke_leaf(1, &registrations, &tool, &arguments, record, &guard_failed);
    let result = tokio::select! {
        () = probe.started.notified() => panic!("dispatched without a committed start"),
        result = call() => result,
    };
    assert!(matches!(
        result,
        Err(LeafInvocationError::Control(InvocationControlFailure::Authority(reason)))
            if reason == "start publication failed"
    ));
    assert!(matches!(
        call().await,
        Err(LeafInvocationError::Rejected(_))
    ));
}

#[tokio::test]
async fn closing_admission_rejects_new_calls_and_drains_physical_cleanup() {
    use crate::tools::invocation::InvocationFact;
    let fixture = Fixture::new();
    let context = fixture.context();
    let program =
        ProgrammaticInvocationScope::new(&context, crate::tools::invocation::Review::ModeCleared)
            .unwrap();
    let tool = definition();
    let probe = Arc::new(LateSettlement {
        started: Notify::new(),
        cancelling: Notify::new(),
        release: Notify::new(),
    });
    let registrations = [ToolRegistration::plain(tool.clone(), probe.clone())];
    let facts = Mutex::new(Vec::new());
    let record = |_: &ToolInvocationId, _: &ToolId, fact| {
        facts.lock().unwrap().push(fact);
        Ok(())
    };
    let failed = Notify::new();
    let report = |_: &str| failed.notify_one();
    let arguments = json!({"value":0});
    let call = program.invoke_leaf(1, &registrations, &tool, &arguments, record, &report);
    let exercise = async {
        probe.started.notified().await;
        program.stop(ToolCancellationCause::Attempt(
            crate::runtime::types::CancellationReason::UserRequested,
        ));
        probe.cancelling.notified().await;
        fixture.clock.advance(30_000);
        failed.notified().await;
        assert_eq!(fixture.services.descendants.active_for_test(), 1);
        assert!(matches!(
            program
                .invoke_leaf(1, &registrations, &tool, &arguments, record, &report)
                .await,
            Err(LeafInvocationError::Rejected(_))
        ));
        probe.release.notify_one();
    };
    let (outcome, ()) = tokio::join!(call, exercise);
    assert!(matches!(
        outcome,
        Err(LeafInvocationError::Control(
            InvocationControlFailure::TerminalityUnproven(_)
        ))
    ));
    assert_eq!(fixture.services.descendants.active_for_test(), 0);
    let facts = facts.into_inner().unwrap();
    assert!(facts.iter().any(|fact| matches!(
        fact,
        NativeInvocationFact::Lifecycle {
            fact: InvocationFact::SettlementControlFailed { .. }
        }
    )));
    assert!(
        !facts
            .iter()
            .any(|fact| matches!(fact, NativeInvocationFact::Completed { .. }))
    );
}
