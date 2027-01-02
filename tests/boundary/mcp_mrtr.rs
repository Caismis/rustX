use std::path::PathBuf;
use std::sync::{Arc, Mutex};

use crate::runtime::identity::{AttemptId, ConversationId, InteractionId, McpServerId, ToolCallId};
use crate::tools::mcp::MCP_MRTR_MAX_ROUNDS;
use crate::tools::mcp::fixture::{
    FIXTURE_MODE_ENV, FixtureServer, MRTR_CONFIRM_TOOL, MRTR_EXACT_LEDGER_RANGE,
    MRTR_EXACT_SCALARS_TOOL, MRTR_MIXED_TOOL, MRTR_MULTI_SELECT_TOOL, MRTR_MULTI_TOOL,
    MRTR_OBSERVATION_FILE_ENV, MRTR_OVERSIZED_STATE_TOOL, MRTR_PROGRESS_TOOL, MRTR_ROOTS_TOOL,
    MRTR_ROUNDS_ENV, MRTR_SAMPLING_TOOL, MRTR_SLOW_CONTINUATION_TOOL, MRTR_STATE_ONLY_TOOL,
    MRTR_TOOLS_ENV, MRTR_TYPED_TOOL, MRTR_UNSUPPORTED_SCHEMA_TOOL, MrtrObservation,
    TOOL_PREFIX_ENV, fixture_round_state, fixture_spawn_args, mrtr_observations,
    serve_if_fixture_mode,
};
use crate::tools::mcp::{
    McpInvalidationState, McpServerBinding, McpServerRuntime, McpTransportConfig,
};
use crate::tools::runtime::ConversationToolRuntime;
use crate::tools::workspace::Workspace;
use rustx_events::interaction::{
    AnswerSpecification, OptionAnswer, OptionSpecification, QuestionSpecification,
    QuestionnaireAnswer, QuestionnaireAnswerEntry, QuestionnaireResponse, QuestionnaireSubmission,
};
use rustx_events::types::RuntimeEventEnvelope;
use rustx_transcript::durable::canonical::TranscriptCursor;
use rustx_transcript::runtime::types::{CancellationReason, ConversationLifecycle};
use rustx_transcript::tools::types::{
    ToolExecutionResult, ToolExecutionStatus, ToolInvocation, ToolInvocationId, ToolInvocationMode,
    ToolInvocationPolicy, ToolProgress,
};
use {
    crate::runtime::interaction::{
        InteractionCoordinator, InteractionObserver, QuestionnaireRequester,
        RecordingInteractionAudit,
    },
    rustx_events::runtime::interaction::{InteractionRequest, InteractionResponse},
};
use {
    crate::tools::executor::{ToolExecutionContext, ToolExecutor},
    rustx_host::tools::ProgressReporter,
};

use crate::runtime::inbound::ConversationInboundMailbox;
use crate::tools::background::{
    BackgroundDispatchOutcome, BackgroundResources, ConversationBackgroundRegistry,
};
use {
    crate::runtime::interaction::{
        InteractionPublicationPermit, InteractionRoute, InteractionRouteEvent,
    },
    rustx_events::runtime::interaction::{
        InteractionAdmissionError, InteractionRef, InteractionRouteError,
    },
};

struct CountingExecutor {
    inner: crate::tools::mcp::McpToolExecutor,
    starts: Arc<std::sync::atomic::AtomicUsize>,
}

impl ToolExecutor for CountingExecutor {
    fn start<'a>(
        &'a self,
        invocation: ToolInvocation,
        context: ToolExecutionContext<'a>,
    ) -> rustx_host::tools::ToolExecutionHandle<'a> {
        self.starts
            .fetch_add(1, std::sync::atomic::Ordering::Release);
        self.inner.start(invocation, context)
    }

    fn progress_capability(&self) -> rustx_transcript::tools::deadline::ToolProgressCapability {
        self.inner.progress_capability()
    }
}

#[derive(Default)]
struct RecordingRoute {
    events: Mutex<Vec<String>>,
    routed: Mutex<Vec<crate::observation::interaction::ViewInteractionHeader>>,
}

impl RecordingRoute {
    fn kinds(&self) -> Vec<String> {
        self.events.lock().expect("route lock").clone()
    }

    fn routed(&self) -> Vec<crate::observation::interaction::ViewInteractionHeader> {
        self.routed.lock().expect("route lock").clone()
    }
}

impl InteractionRoute for RecordingRoute {
    fn admit_publication(
        &self,
        interaction: InteractionRef,
    ) -> futures_util::future::BoxFuture<
        'static,
        Result<InteractionPublicationPermit, InteractionAdmissionError>,
    > {
        self.events
            .lock()
            .expect("route lock")
            .push("admit".to_owned());
        Box::pin(async move { Ok(InteractionPublicationPermit::for_interaction(interaction)) })
    }

    fn publish(
        &self,
        event: InteractionRouteEvent,
    ) -> futures_util::future::BoxFuture<'static, Result<(), InteractionRouteError>> {
        self.events.lock().expect("route lock").push(match &event {
            InteractionRouteEvent::Requested(routed) => {
                self.routed
                    .lock()
                    .expect("route lock")
                    .push(*routed.clone());
                "requested".to_owned()
            }
            InteractionRouteEvent::Settled { .. } => "settled".to_owned(),
            InteractionRouteEvent::Removed { .. } => "removed".to_owned(),
        });
        Box::pin(async { Ok(()) })
    }

    fn try_publish(&self, _event: InteractionRouteEvent) -> Result<(), InteractionRouteError> {
        Ok(())
    }

    fn try_admit_publication(
        &self,
        interaction: InteractionRef,
    ) -> Result<InteractionPublicationPermit, InteractionAdmissionError> {
        Ok(InteractionPublicationPermit::for_interaction(interaction))
    }
}

struct RecordingProgress {
    reported: Mutex<Vec<ToolProgress>>,
    sender: tokio::sync::mpsc::UnboundedSender<ToolProgress>,
    receiver: tokio::sync::Mutex<tokio::sync::mpsc::UnboundedReceiver<ToolProgress>>,
}

impl Default for RecordingProgress {
    fn default() -> Self {
        let (sender, receiver) = tokio::sync::mpsc::unbounded_channel();
        Self {
            reported: Mutex::new(Vec::new()),
            sender,
            receiver: tokio::sync::Mutex::new(receiver),
        }
    }
}

impl ProgressReporter for RecordingProgress {
    fn report(&self, progress: ToolProgress) {
        self.reported
            .lock()
            .expect("progress lock")
            .push(progress.clone());
        let _ = self.sender.send(progress);
    }
}

impl RecordingProgress {
    fn reported(&self) -> Vec<ToolProgress> {
        self.reported.lock().expect("progress lock").clone()
    }

    async fn next(&self) -> ToolProgress {
        self.receiver
            .lock()
            .await
            .recv()
            .await
            .expect("one remote progress fact")
    }
}

struct PendingSink {
    sender: tokio::sync::mpsc::UnboundedSender<InteractionRequest>,
}

impl InteractionObserver for PendingSink {
    fn on_pending(
        &self,
        source: &std::sync::Arc<crate::runtime::interaction::PendingInteractionSource>,
        _audit: Option<&(RuntimeEventEnvelope, TranscriptCursor)>,
        _proof: &crate::runtime::interaction::PendingHeadProof,
    ) {
        let request = source.request();
        let _ = self.sender.send(request.clone());
    }

    fn on_settled(
        &self,
        _id: &InteractionId,
        _outcome: &rustx_events::runtime::interaction::InteractionOutcome,
        _audit: Option<&(RuntimeEventEnvelope, TranscriptCursor)>,
        _proof: &crate::runtime::interaction::PendingHeadProof,
    ) {
    }
}

struct Harness {
    prefix: String,
    _directory: tempfile::TempDir,
    runtime: Arc<McpServerRuntime>,
    tool_runtime: ConversationToolRuntime,
    coordinator: Arc<InteractionCoordinator>,
    audit: Arc<RecordingInteractionAudit>,
    pending: tokio::sync::Mutex<tokio::sync::mpsc::UnboundedReceiver<InteractionRequest>>,
    observations: PathBuf,
    owner: rustx_host::cancellation::AgentCancellation,
}

#[derive(Default)]
struct FixtureOptions {
    rounds: Option<usize>,
}

fn tool_prefix(test_name: &str) -> String {
    let leaf = test_name.rsplit("::").next().unwrap_or(test_name);
    format!("{leaf}__")
}

impl Harness {
    async fn connect(test_name: &str, options: FixtureOptions) -> Self {
        let directory = tempfile::tempdir().expect("fixture root");
        let workspace_root = directory.path().join("workspace");
        std::fs::create_dir_all(&workspace_root).expect("workspace");
        let observations = directory.path().join("mrtr-observations.jsonl");
        let prefix = tool_prefix(test_name);
        let mut environment = std::collections::BTreeMap::from([
            (
                FIXTURE_MODE_ENV.to_owned(),
                "fixture-mrtr-process".to_owned(),
            ),
            (MRTR_TOOLS_ENV.to_owned(), "fixture-mrtr-tools".to_owned()),
            (TOOL_PREFIX_ENV.to_owned(), prefix.clone()),
            (
                MRTR_OBSERVATION_FILE_ENV.to_owned(),
                observations.display().to_string(),
            ),
        ]);
        if let Some(rounds) = options.rounds {
            environment.insert(
                MRTR_ROUNDS_ENV.to_owned(),
                format!("fixture-rounds:{rounds}"),
            );
        }
        let binding = McpServerBinding {
            credentials: crate::credentials::SourceCredentials::default(),
            transport: McpTransportConfig::Stdio {
                program: std::env::current_exe()
                    .expect("test executable")
                    .display()
                    .to_string(),
                args: fixture_spawn_args(test_name),
                cwd: None,
                environment,
            },
            policy: ToolInvocationPolicy::default(),
            permissions: None,
            selection: None,
            resources: true,
            paused: false,
            tool_permissions: std::collections::BTreeMap::new(),
            plugin: None,
        };
        let workspace = Workspace::new(&workspace_root).expect("workspace");
        let runtime = McpServerRuntime::connect_fixture(
            &McpServerId::new("mrtr-fixture"),
            &binding,
            &workspace,
            Arc::new(McpInvalidationState::new()),
        )
        .await
        .expect("the fixture connects");
        assert_eq!(
            runtime.protocol_version().as_str(),
            rmcp::model::ProtocolVersion::V_2026_07_28.as_str(),
            "MRTR requires the modern negotiated revision"
        );
        let tool_runtime = ConversationToolRuntime::new(
            ConversationId::new("conv_9a587f76-0a81-7e5d-8a49-fbfc515ab043"),
            workspace_root,
            directory.path().join("artifacts"),
        )
        .expect("tool runtime");
        let lifecycle = ConversationLifecycle::new();
        assert!(lifecycle.activate());
        let conversation_id = ConversationId::new("conv_9a587f76-0a81-7e5d-8a49-fbfc515ab043");
        let audit = RecordingInteractionAudit::new(conversation_id.clone());
        let coordinator = Arc::new(InteractionCoordinator::new(
            conversation_id,
            lifecycle,
            audit.clone(),
        ));
        coordinator.set_provider_available(true);
        let (sender, pending) = tokio::sync::mpsc::unbounded_channel();
        coordinator.install_observer(Arc::new(PendingSink { sender }));
        Self {
            prefix,
            _directory: directory,
            runtime,
            tool_runtime,
            coordinator,
            audit,
            pending: tokio::sync::Mutex::new(pending),
            observations,
            owner: rustx_host::cancellation::AgentCancellation::new(
                CancellationReason::UserRequested,
            ),
        }
    }

    fn requester(&self) -> QuestionnaireRequester {
        QuestionnaireRequester::new(
            Arc::clone(&self.coordinator),
            AttemptId::new("mrtr-attempt"),
            self.owner.execution_cancellation(),
            7,
        )
    }

    fn invoke<'a>(
        &'a self,
        tool: &str,
        call_id: &str,
        progress: &'a RecordingProgress,
        interaction: bool,
    ) -> impl std::future::Future<Output = ToolExecutionResult> + 'a {
        self.invoke_with(
            tool,
            call_id,
            serde_json::json!({"subject": "release"}),
            progress,
            interaction,
        )
    }

    fn invoke_with<'a>(
        &'a self,
        tool: &str,
        call_id: &str,
        arguments: serde_json::Value,
        progress: &'a RecordingProgress,
        interaction: bool,
    ) -> impl std::future::Future<Output = ToolExecutionResult> + 'a {
        let executor =
            crate::tools::mcp::McpToolExecutor::new(Arc::clone(&self.runtime), self.tool(tool));
        let invocation = ToolInvocation {
            id: ToolInvocationId::Agent {
                call_id: ToolCallId::new(call_id),
            },
            tool_id: crate::runtime::identity::ToolId::new("mcp:mrtr"),
            tool_name: tool.to_owned(),
            mode: ToolInvocationMode::Foreground,
            arguments,
        };
        let context = ToolExecutionContext::new(
            self.tool_runtime.conversation_id(),
            None,
            self.owner.execution_cancellation(),
            self.tool_runtime.workspace(),
            progress,
            self.tool_runtime.artifacts(),
            self.tool_runtime.tool_output(),
            self.tool_runtime.environment(),
        );
        let context = if interaction {
            context.with_questionnaire_requester(self.requester())
        } else {
            context
        };
        async move {
            let executor = executor;
            executor.start(invocation, context).completion.await
        }
    }

    async fn next_pending(&self) -> InteractionRequest {
        self.pending
            .lock()
            .await
            .recv()
            .await
            .expect("one pending interaction")
    }

    async fn answer(&self, request: &InteractionRequest, label: &str) {
        let questionnaire = questionnaire_of(request);
        let option_index = option_index(&questionnaire.questions[0], label);
        self.coordinator
            .respond_async(
                &request.id,
                InteractionResponse::Questionnaire {
                    response: QuestionnaireResponse::Submitted(QuestionnaireSubmission {
                        answers: vec![QuestionnaireAnswerEntry {
                            question_index: 0,
                            answer: QuestionnaireAnswer::Option(OptionAnswer { option_index }),
                        }],
                    }),
                },
            )
            .await
            .expect("the questionnaire accepts the answer");
    }

    fn tool(&self, tool: &str) -> String {
        format!("{}{tool}", self.prefix)
    }

    fn rounds(&self) -> Vec<MrtrObservation> {
        mrtr_observations(&self.observations)
    }

    async fn shutdown(&self) {
        let _ = self.runtime.close().await;
    }
}

fn questionnaire_of(
    request: &InteractionRequest,
) -> rustx_events::interaction::QuestionnaireSpecification {
    match &request.kind {
        rustx_events::runtime::interaction::InteractionKind::Questionnaire {
            questionnaire,
            ..
        } => questionnaire.clone(),
        other => panic!("MRTR publishes a Questionnaire, got {other:?}"),
    }
}

fn requester_of(request: &InteractionRequest) -> rustx_events::interaction::InteractionRequester {
    match &request.kind {
        rustx_events::runtime::interaction::InteractionKind::Questionnaire {
            requester, ..
        } => requester.clone(),
        other => panic!("MRTR publishes a Questionnaire, got {other:?}"),
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
#[allow(
    clippy::too_many_lines,
    reason = "the real HTTP peer, registry preflight, and questionnaire identity form one proof"
)]
async fn workspace_http_mrtr_questionnaire_uses_the_registered_tool_origin() {
    use crate::tools::executor::{PreflightOutcome, ToolRegistry};
    use rmcp::transport::streamable_http_server::{
        StreamableHttpServerConfig, StreamableHttpService, session::local::LocalSessionManager,
    };
    use rustx_transcript::tools::types::{ToolCall, ToolOrigin};

    if serve_if_fixture_mode(FixtureServer::from_env()).await {
        return;
    }
    let harness = Harness::connect(
        "boundary_suites::mcp_mrtr::workspace_http_mrtr_questionnaire_uses_the_registered_tool_origin",
        FixtureOptions::default(),
    ).await;
    let (listener, guard) = crate::tools::mcp::streamable_http::WorkspaceFixtureGuard::bind().await;
    let peer = FixtureServer {
        mrtr_tools: true,
        ..Default::default()
    };
    let mut server_config = StreamableHttpServerConfig::default();
    server_config.sse_keep_alive = None;
    server_config.allowed_hosts = vec![guard.authority()];
    let service = StreamableHttpService::<FixtureServer, LocalSessionManager>::new(
        move || Ok(peer.clone()),
        Arc::default(),
        server_config,
    );
    let endpoint = guard.url("/mcp");
    let server = tokio::spawn(async move {
        let _guard = guard;
        axum::serve(listener, axum::Router::new().nest_service("/mcp", service))
            .await
            .unwrap();
    });
    let credentials = crate::credentials::SourceCredentials {
        client_owned: true,
        workspace_source: true,
        ..Default::default()
    };
    let binding = McpServerBinding {
        credentials,
        transport: McpTransportConfig::StreamableHttp {
            endpoint,
            headers: std::collections::BTreeMap::new(),
        },
        policy: ToolInvocationPolicy::default(),
        permissions: None,
        selection: None,
        resources: true,
        paused: false,
        tool_permissions: std::collections::BTreeMap::new(),
        plugin: None,
    };
    let server_id = McpServerId::new("workspace-http-mrtr");
    let runtime = McpServerRuntime::connect_fixture(
        &server_id,
        &binding,
        harness.tool_runtime.workspace(),
        Arc::new(McpInvalidationState::new()),
    )
    .await
    .unwrap();
    let tools = runtime.list_tools().await.unwrap();
    let (definition, executor) =
        crate::tools::mcp::definitions(&server_id, binding.policy, &runtime, tools)
            .into_iter()
            .find(|(definition, _)| definition.name == MRTR_CONFIRM_TOOL)
            .unwrap();
    let registration = crate::tools::mcp::with_binding_permissions(definition, executor, &binding);
    let expected_origin = registration.definition.origin.clone();
    assert_eq!(
        expected_origin,
        ToolOrigin::Mcp {
            server_id: server_id.clone(),
            source: Some("workspace".into()),
            annotations: None,
            plugin: None,
        }
    );
    let expected_id = registration.definition.id.clone();
    let expected_name = registration.definition.name.clone();
    let mut registry = ToolRegistry::new();
    registry.register_registration(registration).unwrap();
    let call = ToolCall {
        id: ToolCallId::new("workspace-http-questionnaire"),
        tool_id: expected_id.clone(),
        name: expected_name.clone(),
        arguments: serde_json::json!({}),
        arguments_error: None,
    };
    let outcome = registry.preflight(&call).unwrap();
    let PreflightOutcome::Ready(prepared) = outcome else {
        panic!("the registered Workspace tool must preflight: {outcome:?}");
    };
    assert_eq!(prepared.origin, expected_origin);
    let progress = RecordingProgress::default();
    let mut context = ToolExecutionContext::new(
        harness.tool_runtime.conversation_id(),
        None,
        harness.owner.execution_cancellation(),
        harness.tool_runtime.workspace(),
        &progress,
        harness.tool_runtime.artifacts(),
        harness.tool_runtime.tool_output(),
        harness.tool_runtime.environment(),
    )
    .with_questionnaire_requester(harness.requester());
    context.registered_origin = Some(&prepared.origin);
    let executor = registry.executor(&expected_id);
    let operation = executor.start(prepared.invocation, context).completion;
    tokio::pin!(operation);
    let request = tokio::select! {
        result = &mut operation => panic!("the Workspace tool settled before asking: {result:?}"),
        request = harness.next_pending() => request,
    };
    let requester = requester_of(&request);
    assert_eq!(requester.tool_id, expected_id);
    assert_eq!(requester.tool_name, expected_name);
    assert_eq!(requester.origin, expected_origin);
    harness.answer(&request, "stable").await;
    let result = operation.await;
    assert!(
        matches!(result.status, ToolExecutionStatus::Success),
        "{result:?}"
    );
    assert_eq!(text(&result), "rounds=2 choice=stable");
    runtime.close().await.unwrap();
    server.abort();
    let _ = server.await;
    harness.shutdown().await;
}

fn choice_options(question: &QuestionSpecification) -> &[OptionSpecification] {
    match &question.answer {
        AnswerSpecification::SingleChoice(single) => &single.options,
        AnswerSpecification::MultiChoice(multi) => &multi.options,
        other => panic!("the question is not a choice question: {other:?}"),
    }
}

fn option_index(question: &QuestionSpecification, label: &str) -> usize {
    choice_options(question)
        .iter()
        .position(|option| option.label == label)
        .unwrap_or_else(|| panic!("the questionnaire offers {label:?}"))
}

fn failure(result: &ToolExecutionResult) -> &str {
    match &result.status {
        ToolExecutionStatus::Failed { error } => error,
        other => panic!("expected a deterministic failure, got {other:?}"),
    }
}

fn text(result: &ToolExecutionResult) -> String {
    result
        .content
        .iter()
        .filter_map(|content| match content {
            rustx_transcript::tools::types::ToolResultContent::Text(text) => {
                Some(text.text.clone())
            }
            _ => None,
        })
        .collect::<Vec<_>>()
        .join("\n")
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn an_ordinary_one_round_tool_publishes_no_interaction() {
    if serve_if_fixture_mode(FixtureServer::from_env()).await {
        return;
    }
    let harness = Harness::connect(
        "boundary_suites::mcp_mrtr::an_ordinary_one_round_tool_publishes_no_interaction",
        FixtureOptions::default(),
    )
    .await;
    let progress = RecordingProgress::default();
    let result = harness.invoke("echo", "echo-1", &progress, true).await;
    assert!(matches!(result.status, ToolExecutionStatus::Success));
    assert_eq!(harness.coordinator.pending_count(), 0);
    assert!(harness.rounds().is_empty(), "echo is not an MRTR tool");
    assert!(
        harness.audit.events().is_empty(),
        "an ordinary call commits no interaction facts"
    );
    harness.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn one_supported_elicitation_drives_exactly_one_interaction_and_one_result() {
    if serve_if_fixture_mode(FixtureServer::from_env()).await {
        return;
    }
    let harness = Harness::connect(
        "boundary_suites::mcp_mrtr::one_supported_elicitation_drives_exactly_one_interaction_and_one_result",
        FixtureOptions::default(),
    )
    .await;
    let progress = RecordingProgress::default();
    let call = harness.invoke(MRTR_CONFIRM_TOOL, "confirm-1", &progress, true);
    tokio::pin!(call);
    let result = tokio::select! {
        result = &mut call => panic!("the call settled before asking: {result:?}"),
        request = harness.next_pending() => request,
    };
    assert_eq!(harness.coordinator.pending_count(), 1);
    let rustx_events::runtime::interaction::InteractionKind::Questionnaire {
        invocation_id,
        requester,
        questionnaire,
    } = &result.kind
    else {
        panic!("MRTR publishes a Questionnaire, got {:?}", result.kind);
    };
    assert_eq!(
        invocation_id,
        &ToolInvocationId::Agent {
            call_id: ToolCallId::new("confirm-1"),
        },
        "the interaction names the one invocation that is running"
    );
    assert_eq!(requester.tool_name, MRTR_CONFIRM_TOOL);
    assert_eq!(requester.tool_id.as_str(), "mcp:mrtr");
    assert_eq!(
        requester.origin,
        rustx_transcript::tools::types::ToolOrigin::Mcp {
            server_id: McpServerId::new("mrtr-fixture"),
            source: None,
            annotations: None,
            plugin: None,
        }
    );
    assert_eq!(
        requester.mcp_server().map(ToString::to_string),
        Some("mrtr-fixture".to_owned())
    );
    assert_eq!(questionnaire.questions.len(), 1);
    let AnswerSpecification::SingleChoice(choice) = &questionnaire.questions[0].answer else {
        panic!("an MCP enum is a single choice");
    };
    assert!(!choice.allow_custom);
    assert_eq!(
        choice
            .options
            .iter()
            .map(|option| option.label.as_str())
            .collect::<Vec<_>>(),
        vec!["stable", "beta"]
    );
    harness.answer(&result, "beta").await;
    let settled = call.await;
    assert!(matches!(settled.status, ToolExecutionStatus::Success));
    assert_eq!(text(&settled), "rounds=2 choice=beta");
    assert_eq!(harness.coordinator.pending_count(), 0);

    let rounds = harness.rounds();
    assert_eq!(rounds.len(), 2, "exactly two physical tools/call rounds");
    assert_eq!(rounds[0].request_state, None);
    assert!(
        rounds[0].elicitation_advertised,
        "an invocation with interaction authority advertises elicitation per request"
    );
    assert_eq!(
        rounds[1].request_state.as_deref(),
        Some(fixture_round_state(1).as_str())
    );
    assert_eq!(
        rounds[1].input_responses,
        Some(serde_json::json!({"ask": {"action": "accept", "content": {"channel": "beta"}}}))
    );
    assert_eq!(
        rounds[0].arguments,
        serde_json::json!({"subject": "release"})
    );
    assert_eq!(rounds[1].arguments, rounds[0].arguments);
    harness.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn several_input_requests_in_one_round_stay_one_questionnaire() {
    if serve_if_fixture_mode(FixtureServer::from_env()).await {
        return;
    }
    let harness = Harness::connect(
        "boundary_suites::mcp_mrtr::several_input_requests_in_one_round_stay_one_questionnaire",
        FixtureOptions::default(),
    )
    .await;
    let progress = RecordingProgress::default();
    let call = harness.invoke(MRTR_MULTI_TOOL, "multi-1", &progress, true);
    tokio::pin!(call);
    let request = tokio::select! {
        result = &mut call => panic!("the call settled before asking: {result:?}"),
        request = harness.next_pending() => request,
    };
    assert_eq!(harness.coordinator.pending_count(), 1, "one questionnaire");
    let rustx_events::runtime::interaction::InteractionKind::Questionnaire {
        questionnaire, ..
    } = &request.kind
    else {
        panic!("MRTR publishes a Questionnaire");
    };
    assert_eq!(questionnaire.questions.len(), 3);
    let AnswerSpecification::SingleChoice(link) = &questionnaire.questions[2].answer else {
        panic!("expected external link decision");
    };
    assert_eq!(
        link.external_url.as_deref(),
        Some("https://example.test/login")
    );
    harness
        .coordinator
        .respond_async(
            &request.id,
            InteractionResponse::Questionnaire {
                response: QuestionnaireResponse::Submitted(QuestionnaireSubmission {
                    answers: vec![
                        QuestionnaireAnswerEntry {
                            question_index: 0,
                            answer: QuestionnaireAnswer::Option(OptionAnswer {
                                option_index: option_index(&questionnaire.questions[0], "stable"),
                            }),
                        },
                        QuestionnaireAnswerEntry {
                            question_index: 1,
                            answer: QuestionnaireAnswer::Option(OptionAnswer {
                                option_index: option_index(&questionnaire.questions[1], "beta"),
                            }),
                        },
                        QuestionnaireAnswerEntry {
                            question_index: 2,
                            answer: QuestionnaireAnswer::Option(OptionAnswer {
                                option_index: option_index(
                                    &questionnaire.questions[2],
                                    "Completed",
                                ),
                            }),
                        },
                    ],
                }),
            },
        )
        .await
        .expect("all answers are accepted");
    let settled = call.await;
    assert!(matches!(settled.status, ToolExecutionStatus::Success));
    assert_eq!(text(&settled), "stable+beta");
    let rounds = harness.rounds();
    assert_eq!(rounds.len(), 2);
    assert_eq!(
        rounds[1].input_responses,
        Some(serde_json::json!({
            "first": {"action": "accept", "content": {"channel": "stable"}},
            "second": {"action": "accept", "content": {"fallback": "beta"}},
            "third": {"action": "accept"},
        }))
    );
    harness.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_state_only_round_continues_without_any_interaction() {
    if serve_if_fixture_mode(FixtureServer::from_env()).await {
        return;
    }
    let harness = Harness::connect(
        "boundary_suites::mcp_mrtr::a_state_only_round_continues_without_any_interaction",
        FixtureOptions { rounds: Some(3) },
    )
    .await;
    let progress = RecordingProgress::default();
    let result = harness
        .invoke(MRTR_STATE_ONLY_TOOL, "state-only-1", &progress, true)
        .await;
    assert!(matches!(result.status, ToolExecutionStatus::Success));
    assert_eq!(text(&result), "state-only rounds: 3");
    assert_eq!(harness.coordinator.pending_count(), 0);
    assert!(
        harness.audit.events().is_empty(),
        "no interaction fact is committed for a state-only continuation"
    );
    let rounds = harness.rounds();
    assert_eq!(rounds.len(), 3);
    assert_eq!(
        rounds[2].request_state.as_deref(),
        Some(fixture_round_state(2).as_str())
    );
    harness.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn the_round_bound_admits_the_maximum_and_refuses_one_more() {
    if serve_if_fixture_mode(FixtureServer::from_env()).await {
        return;
    }
    let harness = Harness::connect(
        "boundary_suites::mcp_mrtr::the_round_bound_admits_the_maximum_and_refuses_one_more",
        FixtureOptions {
            rounds: Some(MCP_MRTR_MAX_ROUNDS),
        },
    )
    .await;
    let progress = RecordingProgress::default();
    let call = harness.invoke(MRTR_CONFIRM_TOOL, "bound-1", &progress, true);
    tokio::pin!(call);
    let mut answered = 0usize;
    let settled = loop {
        tokio::select! {
            result = &mut call => break result,
            request = harness.next_pending() => {
                answered += 1;
                harness.answer(&request, "stable").await;
            }
        }
    };
    assert!(matches!(settled.status, ToolExecutionStatus::Success));
    assert_eq!(answered, MCP_MRTR_MAX_ROUNDS - 1);
    assert_eq!(harness.rounds().len(), MCP_MRTR_MAX_ROUNDS);
    harness.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn one_round_past_the_bound_fails_before_publishing_an_interaction() {
    if serve_if_fixture_mode(FixtureServer::from_env()).await {
        return;
    }
    let harness = Harness::connect(
        "boundary_suites::mcp_mrtr::one_round_past_the_bound_fails_before_publishing_an_interaction",
        FixtureOptions {
            rounds: Some(MCP_MRTR_MAX_ROUNDS + 1),
        },
    )
    .await;
    let progress = RecordingProgress::default();
    let call = harness.invoke(MRTR_CONFIRM_TOOL, "bound-2", &progress, true);
    tokio::pin!(call);
    let mut answered = 0usize;
    let settled = loop {
        tokio::select! {
            result = &mut call => break result,
            request = harness.next_pending() => {
                answered += 1;
                harness.answer(&request, "stable").await;
            }
        }
    };
    let error = failure(&settled);
    assert!(
        error.contains("multi-round-trip bound"),
        "the bound is named in the diagnostic: {error}"
    );
    assert_eq!(
        answered,
        MCP_MRTR_MAX_ROUNDS - 1,
        "the refused round publishes no interaction of its own"
    );
    assert_eq!(harness.rounds().len(), MCP_MRTR_MAX_ROUNDS);
    assert_eq!(harness.coordinator.pending_count(), 0);
    harness.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_mixed_typed_form_round_trips_every_supported_scalar_kind() {
    if serve_if_fixture_mode(FixtureServer::from_env()).await {
        return;
    }
    let harness = Harness::connect(
        "boundary_suites::mcp_mrtr::a_mixed_typed_form_round_trips_every_supported_scalar_kind",
        FixtureOptions::default(),
    )
    .await;
    let progress = RecordingProgress::default();
    let call = harness.invoke(MRTR_TYPED_TOOL, "typed-1", &progress, true);
    tokio::pin!(call);
    let request = tokio::select! {
        result = &mut call => panic!("the call settled before asking: {result:?}"),
        request = harness.next_pending() => request,
    };
    let questionnaire = questionnaire_of(&request);
    assert_eq!(questionnaire.questions.len(), 4);
    let AnswerSpecification::SingleChoice(channel) = &questionnaire.questions[0].answer else {
        panic!("the enum property is a single choice");
    };
    assert!(!channel.allow_custom, "an MCP enum offers no custom answer");
    assert_eq!(
        questionnaire.questions[1].answer,
        AnswerSpecification::Text(rustx_events::interaction::TextAnswerSpecification {
            min_length: Some(1),
            max_length: Some(39),
            format: None,
        }),
        "the string schema's own length bounds are preserved"
    );
    assert_eq!(questionnaire.questions[1].header, "Operator");
    assert_eq!(
        questionnaire.questions[2].answer,
        AnswerSpecification::Integer(rustx_events::interaction::IntegerAnswerSpecification {
            minimum: Some(rustx_events::interaction::ExactInteger::new(1)),
            maximum: Some(rustx_events::interaction::ExactInteger::new(5)),
        }),
    );
    assert_eq!(
        questionnaire.questions[3].answer,
        AnswerSpecification::Boolean
    );

    for invalid in [
        typed_answers(&questionnaire, "", 3),
        typed_answers(&questionnaire, &"x".repeat(40), 3),
        typed_answers(&questionnaire, "octocat", 6),
        typed_answers(&questionnaire, "octocat", 0),
    ] {
        assert!(
            harness
                .coordinator
                .respond_async(&request.id, invalid)
                .await
                .is_err(),
            "an out-of-bound answer is refused"
        );
        assert_eq!(
            harness.coordinator.pending_count(),
            1,
            "a refused response is an interaction problem, not a terminal failure"
        );
    }

    harness
        .coordinator
        .respond_async(&request.id, typed_answers(&questionnaire, "octocat", 3))
        .await
        .expect("the typed response is accepted");
    let settled = call.await;
    assert!(
        matches!(settled.status, ToolExecutionStatus::Success),
        "{settled:?}"
    );
    assert_eq!(
        serde_json::from_str::<serde_json::Value>(&text(&settled)).expect("content JSON"),
        serde_json::json!({
            "channel": "beta",
            "operator": "octocat",
            "attempts": 3,
            "notify": true,
        })
    );
    assert_eq!(harness.rounds().len(), 2);
    assert_eq!(harness.coordinator.pending_count(), 0);
    harness.shutdown().await;
}

fn typed_answers(
    questionnaire: &rustx_events::interaction::QuestionnaireSpecification,
    operator: &str,
    attempts: i64,
) -> InteractionResponse {
    InteractionResponse::Questionnaire {
        response: QuestionnaireResponse::Submitted(QuestionnaireSubmission {
            answers: vec![
                QuestionnaireAnswerEntry {
                    question_index: 0,
                    answer: QuestionnaireAnswer::Option(OptionAnswer {
                        option_index: option_index(&questionnaire.questions[0], "beta"),
                    }),
                },
                QuestionnaireAnswerEntry {
                    question_index: 1,
                    answer: QuestionnaireAnswer::Text(rustx_events::interaction::TextAnswer {
                        value: operator.to_owned(),
                    }),
                },
                QuestionnaireAnswerEntry {
                    question_index: 2,
                    answer: QuestionnaireAnswer::Integer(
                        rustx_events::interaction::IntegerAnswer {
                            value: rustx_events::interaction::ExactInteger::new(attempts),
                        },
                    ),
                },
                QuestionnaireAnswerEntry {
                    question_index: 3,
                    answer: QuestionnaireAnswer::Boolean(
                        rustx_events::interaction::BooleanAnswer { value: true },
                    ),
                },
            ],
        }),
    }
}

/// The end-to-end proof of the repaired scalar contract against a real MCP
/// peer: an exact whole number above the JavaScript safe-integer range, and a
/// number at the binary64 precision frontier, reach the server **unrounded**.
///
/// The server declares the bounds, the runtime publishes a typed question, a
/// session view response crosses the protocol, the runtime validates it, and
/// the server echoes back exactly what it received. Every stage is the shipped
/// one, so nothing here can be true of a mock and false of the product.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn exact_scalars_reach_a_real_server_without_rounding() {
    if serve_if_fixture_mode(FixtureServer::from_env()).await {
        return;
    }
    let harness = Harness::connect(
        "boundary_suites::mcp_mrtr::exact_scalars_reach_a_real_server_without_rounding",
        FixtureOptions::default(),
    )
    .await;
    let progress = RecordingProgress::default();
    let call = harness.invoke(MRTR_EXACT_SCALARS_TOOL, "exact-1", &progress, true);
    tokio::pin!(call);
    let request = tokio::select! {
        result = &mut call => panic!("the call settled before asking: {result:?}"),
        request = harness.next_pending() => request,
    };
    let questionnaire = questionnaire_of(&request);
    assert_eq!(questionnaire.questions.len(), 2);
    assert_eq!(
        questionnaire.questions[0].answer,
        AnswerSpecification::Integer(rustx_events::interaction::IntegerAnswerSpecification {
            minimum: Some(rustx_events::interaction::ExactInteger::new(
                MRTR_EXACT_LEDGER_RANGE.0
            )),
            maximum: Some(rustx_events::interaction::ExactInteger::new(
                MRTR_EXACT_LEDGER_RANGE.1
            )),
        }),
    );
    // And the whole published question survives the session view protocol:
    // its integer bounds are decimal text, not JavaScript numbers.
    let projected = serde_json::to_value(&questionnaire).expect("projects");
    assert_eq!(
        projected["questions"][0]["answer"]["minimum"],
        serde_json::json!(MRTR_EXACT_LEDGER_RANGE.0.to_string())
    );
    // The server's `number` bounds cross that protocol in the `Number`
    // domain's own representation — canonical binary64 text — so the bound a
    // client compares against is the bound the server declared, bit for bit,
    // with no JSON number for a JavaScript serializer to re-spell.
    assert_eq!(
        projected["questions"][1]["answer"],
        serde_json::json!({
            "type": "number",
            "minimum": rustx_events::interaction::FiniteNumber::try_new(-1.0e18)
                .expect("finite")
                .to_wire(),
            "maximum": "4340000000000000",
        })
    );

    // A whole number two above the frontier — the value binary64 cannot hold.
    let ledger = 9_007_199_254_740_993_i64;
    let amount = 9_007_199_254_740_992.0_f64;
    let answers = |ledger: i64, amount: f64| InteractionResponse::Questionnaire {
        response: QuestionnaireResponse::Submitted(QuestionnaireSubmission {
            answers: vec![
                QuestionnaireAnswerEntry {
                    question_index: 0,
                    answer: QuestionnaireAnswer::Integer(
                        rustx_events::interaction::IntegerAnswer {
                            value: rustx_events::interaction::ExactInteger::new(ledger),
                        },
                    ),
                },
                QuestionnaireAnswerEntry {
                    question_index: 1,
                    answer: QuestionnaireAnswer::Number(rustx_events::interaction::NumberAnswer {
                        value: rustx_events::interaction::FiniteNumber::try_new(amount)
                            .expect("finite"),
                    }),
                },
            ],
        }),
    };

    for (ledger, amount) in [
        (MRTR_EXACT_LEDGER_RANGE.0 - 1, amount),
        (ledger, 9_007_199_254_740_994.0),
    ] {
        assert!(
            harness
                .coordinator
                .respond_async(&request.id, answers(ledger, amount))
                .await
                .is_err(),
            "({ledger}, {amount}) is outside a declared bound"
        );
        assert_eq!(harness.coordinator.pending_count(), 1);
    }

    harness
        .coordinator
        .respond_async(&request.id, answers(ledger, amount))
        .await
        .expect("the exact answers are accepted");
    let settled = call.await;
    assert!(
        matches!(settled.status, ToolExecutionStatus::Success),
        "{settled:?}"
    );
    let echoed = serde_json::from_str::<serde_json::Value>(&text(&settled)).expect("content JSON");
    assert_eq!(echoed["ledger"].as_i64(), Some(ledger));
    assert_eq!(echoed["ledger"].to_string(), ledger.to_string());
    // And the number arrived as the very binary64 the runtime range-checked.
    assert_eq!(echoed["amount"].as_f64(), Some(amount));
    assert_eq!(harness.rounds().len(), 2);
    assert_eq!(harness.coordinator.pending_count(), 0);
    harness.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn multi_select_cardinality_is_enforced_before_any_continuation() {
    if serve_if_fixture_mode(FixtureServer::from_env()).await {
        return;
    }
    let harness = Harness::connect(
        "boundary_suites::mcp_mrtr::multi_select_cardinality_is_enforced_before_any_continuation",
        FixtureOptions::default(),
    )
    .await;
    let progress = RecordingProgress::default();
    let call = harness.invoke_with(
        MRTR_MULTI_SELECT_TOOL,
        "multi-select-1",
        serde_json::json!({"min_items": 2, "max_items": 2}),
        &progress,
        true,
    );
    tokio::pin!(call);
    let request = tokio::select! {
        result = &mut call => panic!("the call settled before asking: {result:?}"),
        request = harness.next_pending() => request,
    };
    let questionnaire = questionnaire_of(&request);
    let AnswerSpecification::MultiChoice(multi) = &questionnaire.questions[0].answer else {
        panic!("an array enum is a multi choice");
    };
    assert_eq!((multi.min_selected, multi.max_selected), (2, 2));
    assert!(!multi.allow_custom);

    let selection = |indices: Vec<usize>| InteractionResponse::Questionnaire {
        response: QuestionnaireResponse::Submitted(QuestionnaireSubmission {
            answers: vec![QuestionnaireAnswerEntry {
                question_index: 0,
                answer: QuestionnaireAnswer::Options(rustx_events::interaction::OptionsAnswer {
                    option_indices: indices,
                }),
            }],
        }),
    };
    for invalid in [vec![0], vec![0, 1, 2]] {
        assert!(
            harness
                .coordinator
                .respond_async(&request.id, selection(invalid.clone()))
                .await
                .is_err(),
            "selecting {} options violates the schema's own bounds",
            invalid.len()
        );
        assert_eq!(harness.coordinator.pending_count(), 1);
    }
    assert_eq!(
        harness.rounds().len(),
        1,
        "no refused response ever reaches an MCP continuation"
    );
    harness
        .coordinator
        .respond_async(&request.id, selection(vec![1, 0]))
        .await
        .expect("exactly two selections are valid");
    let settled = call.await;
    assert!(
        matches!(settled.status, ToolExecutionStatus::Success),
        "{settled:?}"
    );
    assert_eq!(
        serde_json::from_str::<serde_json::Value>(&text(&settled)).expect("content JSON"),
        serde_json::json!({"regions": ["eu", "us"]}),
        "selections reach the server in canonical schema order, by value"
    );
    assert_eq!(harness.rounds().len(), 2);
    harness.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn unsupported_input_requests_fail_without_publishing_anything() {
    if serve_if_fixture_mode(FixtureServer::from_env()).await {
        return;
    }
    let harness = Harness::connect(
        "boundary_suites::mcp_mrtr::unsupported_input_requests_fail_without_publishing_anything",
        FixtureOptions::default(),
    )
    .await;
    for (tool, call_id, expected) in [
        (MRTR_SAMPLING_TOOL, "sampling-1", "sampling"),
        (MRTR_ROOTS_TOOL, "roots-1", "roots"),
        (MRTR_MIXED_TOOL, "mixed-1", "sampling"),
        (MRTR_UNSUPPORTED_SCHEMA_TOOL, "schema-1", "minLength"),
        (MRTR_OVERSIZED_STATE_TOOL, "state-1", "retention bound"),
    ] {
        let progress = RecordingProgress::default();
        let result = harness.invoke(tool, call_id, &progress, true).await;
        let error = failure(&result);
        assert!(
            error.contains(expected),
            "{tool} names why it is unsupported: {error}"
        );
        assert_eq!(
            harness.coordinator.pending_count(),
            0,
            "{tool} publishes no interaction"
        );
    }
    assert!(
        harness.audit.events().is_empty(),
        "no unsupported round commits an interaction fact"
    );
    harness.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn an_execution_without_interaction_authority_advertises_nothing_and_refuses() {
    if serve_if_fixture_mode(FixtureServer::from_env()).await {
        return;
    }
    let harness = Harness::connect(
        "boundary_suites::mcp_mrtr::an_execution_without_interaction_authority_advertises_nothing_and_refuses",
        FixtureOptions::default(),
    )
    .await;
    let progress = RecordingProgress::default();
    let result = harness
        .invoke(MRTR_CONFIRM_TOOL, "no-authority-1", &progress, false)
        .await;
    let error = failure(&result);
    assert!(
        error.contains("no runtime-owned interaction authority"),
        "the refusal is explicit about ownership: {error}"
    );
    let rounds = harness.rounds();
    assert_eq!(rounds.len(), 1, "no continuation round is dispatched");
    assert!(
        !rounds[0].elicitation_advertised,
        "an execution that cannot settle elicitation never advertises it"
    );
    assert_eq!(harness.coordinator.pending_count(), 0);
    harness.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn cancellation_before_the_first_dispatch_sends_no_round() {
    if serve_if_fixture_mode(FixtureServer::from_env()).await {
        return;
    }
    let harness = Harness::connect(
        "boundary_suites::mcp_mrtr::cancellation_before_the_first_dispatch_sends_no_round",
        FixtureOptions::default(),
    )
    .await;
    assert!(
        harness
            .owner
            .request_cancel(CancellationReason::UserRequested)
    );
    let progress = RecordingProgress::default();
    let result = harness
        .invoke(MRTR_CONFIRM_TOOL, "cancel-0", &progress, true)
        .await;
    assert!(
        matches!(result.status, ToolExecutionStatus::Cancelled { .. }),
        "{:?}",
        result.status
    );
    assert!(harness.rounds().is_empty(), "no remote round is dispatched");
    harness.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn cancellation_while_the_interaction_is_pending_sends_no_continuation() {
    if serve_if_fixture_mode(FixtureServer::from_env()).await {
        return;
    }
    let harness = Harness::connect(
        "boundary_suites::mcp_mrtr::cancellation_while_the_interaction_is_pending_sends_no_continuation",
        FixtureOptions::default(),
    )
    .await;
    let progress = RecordingProgress::default();
    let call = harness.invoke(MRTR_CONFIRM_TOOL, "cancel-pending", &progress, true);
    tokio::pin!(call);
    let request = tokio::select! {
        result = &mut call => panic!("the call settled before asking: {result:?}"),
        request = harness.next_pending() => request,
    };
    assert!(
        harness
            .owner
            .request_cancel(CancellationReason::RuntimeShutdown)
    );
    let settled = call.await;
    assert!(
        matches!(
            settled.status,
            ToolExecutionStatus::Cancelled {
                reason: CancellationReason::RuntimeShutdown,
                ..
            }
        ),
        "{:?}",
        settled.status
    );
    assert_eq!(harness.rounds().len(), 1, "no continuation round is sent");
    assert_eq!(harness.coordinator.pending_count(), 0);
    assert!(
        harness
            .coordinator
            .respond_async(
                &request.id,
                InteractionResponse::Questionnaire {
                    response: QuestionnaireResponse::Declined,
                },
            )
            .await
            .is_err(),
        "a late answer finds no pending interaction"
    );
    harness.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn cancellation_winning_the_continuation_frontier_dispatches_nothing() {
    if serve_if_fixture_mode(FixtureServer::from_env()).await {
        return;
    }
    let harness = Harness::connect(
        "boundary_suites::mcp_mrtr::cancellation_winning_the_continuation_frontier_dispatches_nothing",
        FixtureOptions::default(),
    )
    .await;
    let (barrier, _guard) = crate::tools::mcp::test_sync::MrtrContinuationBarrier::install(
        &harness.tool(MRTR_CONFIRM_TOOL),
    );
    let progress = RecordingProgress::default();
    let call = harness.invoke(MRTR_CONFIRM_TOOL, "race-cancel", &progress, true);
    tokio::pin!(call);
    let request = tokio::select! {
        result = &mut call => panic!("the call settled before asking: {result:?}"),
        request = harness.next_pending() => request,
    };
    harness.answer(&request, "stable").await;
    tokio::select! {
        result = &mut call => panic!("the call settled at the barrier: {result:?}"),
        () = barrier.wait_arrived(1) => {}
    }
    assert_eq!(barrier.answered_requests(), vec![1]);
    assert_eq!(harness.rounds().len(), 1);
    assert!(
        harness
            .owner
            .request_cancel(CancellationReason::RuntimeShutdown)
    );
    barrier.release();
    let settled = call.await;
    assert!(
        matches!(
            settled.status,
            ToolExecutionStatus::Cancelled {
                reason: CancellationReason::RuntimeShutdown,
                phase: rustx_transcript::tools::types::ToolCancellationPhase::DuringExecution,
            }
        ),
        "{:?}",
        settled.status
    );
    assert_eq!(
        harness.rounds().len(),
        1,
        "the late human response created no new remote round"
    );
    harness.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_continuation_that_wins_the_frontier_keeps_ordinary_mcp_semantics() {
    if serve_if_fixture_mode(FixtureServer::from_env()).await {
        return;
    }
    let harness = Harness::connect(
        "boundary_suites::mcp_mrtr::a_continuation_that_wins_the_frontier_keeps_ordinary_mcp_semantics",
        FixtureOptions::default(),
    )
    .await;
    let progress = RecordingProgress::default();
    let call = harness.invoke(
        MRTR_SLOW_CONTINUATION_TOOL,
        "race-dispatch",
        &progress,
        true,
    );
    tokio::pin!(call);
    let request = tokio::select! {
        result = &mut call => panic!("the call settled before asking: {result:?}"),
        request = harness.next_pending() => request,
    };
    harness.answer(&request, "stable").await;
    tokio::select! {
        result = &mut call => panic!("the call settled before the continuation: {result:?}"),
        _ = progress.next() => {}
    }
    assert!(
        harness
            .owner
            .request_cancel(CancellationReason::RuntimeShutdown)
    );
    let settled = call.await;
    assert!(
        matches!(
            settled.status,
            ToolExecutionStatus::Success | ToolExecutionStatus::OutcomeUnknown { .. }
        ),
        "a dispatched continuation keeps ordinary MCP effect-certainty semantics: {:?}",
        settled.status
    );
    assert_eq!(harness.rounds().len(), 2, "the continuation was dispatched");
    harness.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn an_explicit_decline_reaches_the_server_as_a_protocol_decline() {
    if serve_if_fixture_mode(FixtureServer::from_env()).await {
        return;
    }
    let harness = Harness::connect(
        "boundary_suites::mcp_mrtr::an_explicit_decline_reaches_the_server_as_a_protocol_decline",
        FixtureOptions::default(),
    )
    .await;
    let progress = RecordingProgress::default();
    let call = harness.invoke(MRTR_CONFIRM_TOOL, "decline-1", &progress, true);
    tokio::pin!(call);
    let request = tokio::select! {
        result = &mut call => panic!("the call settled before asking: {result:?}"),
        request = harness.next_pending() => request,
    };
    harness
        .coordinator
        .respond_async(
            &request.id,
            InteractionResponse::Questionnaire {
                response: QuestionnaireResponse::Declined,
            },
        )
        .await
        .expect("an explicit decline is accepted");
    let settled = call.await;
    assert!(matches!(settled.status, ToolExecutionStatus::Success));
    assert_eq!(text(&settled), "rounds=2 choice=<none>");
    let rounds = harness.rounds();
    assert_eq!(rounds.len(), 2);
    assert_eq!(
        rounds[1].input_responses,
        Some(serde_json::json!({"ask": {"action": "decline"}}))
    );
    harness.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn no_capable_interaction_client_uses_the_existing_coordinator_contract() {
    if serve_if_fixture_mode(FixtureServer::from_env()).await {
        return;
    }
    let harness = Harness::connect(
        "boundary_suites::mcp_mrtr::no_capable_interaction_client_uses_the_existing_coordinator_contract",
        FixtureOptions::default(),
    )
    .await;
    harness.coordinator.set_provider_available(false);
    let progress = RecordingProgress::default();
    let result = harness
        .invoke(MRTR_CONFIRM_TOOL, "unavailable-1", &progress, true)
        .await;
    let error = failure(&result);
    assert!(
        error.contains("no capable human interaction provider was admitted"),
        "the coordinator's own diagnostic is preserved: {error}"
    );
    assert_eq!(harness.rounds().len(), 1, "no continuation is dispatched");
    assert!(
        harness.audit.events().is_empty(),
        "an unavailable provider commits no requested fact"
    );
    harness.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn progress_from_every_round_belongs_to_one_invocation() {
    if serve_if_fixture_mode(FixtureServer::from_env()).await {
        return;
    }
    let harness = Harness::connect(
        "boundary_suites::mcp_mrtr::progress_from_every_round_belongs_to_one_invocation",
        FixtureOptions { rounds: Some(3) },
    )
    .await;
    let progress = RecordingProgress::default();
    let call = harness.invoke(MRTR_PROGRESS_TOOL, "progress-1", &progress, true);
    tokio::pin!(call);
    let mut answered = 0usize;
    let settled = loop {
        tokio::select! {
            result = &mut call => break result,
            request = harness.next_pending() => {
                answered += 1;
                harness.answer(&request, "stable").await;
            }
        }
    };
    assert!(matches!(settled.status, ToolExecutionStatus::Success));
    assert_eq!(answered, 2);
    assert_eq!(harness.rounds().len(), 3);
    let reported = progress.reported();
    assert!(
        reported.len() >= 2,
        "progress from more than one round reaches the one invocation reporter: {reported:?}"
    );
    harness.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn no_mrtr_protocol_state_escapes_into_any_published_fact() {
    if serve_if_fixture_mode(FixtureServer::from_env()).await {
        return;
    }
    let harness = Harness::connect(
        "boundary_suites::mcp_mrtr::no_mrtr_protocol_state_escapes_into_any_published_fact",
        FixtureOptions { rounds: Some(3) },
    )
    .await;
    let progress = RecordingProgress::default();
    let call = harness.invoke(MRTR_PROGRESS_TOOL, "leak-1", &progress, true);
    tokio::pin!(call);
    let settled = loop {
        tokio::select! {
            result = &mut call => break result,
            request = harness.next_pending() => harness.answer(&request, "stable").await,
        }
    };
    assert!(matches!(settled.status, ToolExecutionStatus::Success));
    let rounds = harness.rounds();
    assert_eq!(rounds.len(), 3);
    assert!(rounds[1].request_state.is_some());

    let markers = [
        "requestState",
        "request_state",
        "inputResponses",
        "input_responses",
        "inputRequests",
        "input_required",
        crate::tools::mcp::fixture::FIXTURE_ROUND_STATE_PREFIX,
    ];
    let result_text = format!("{:?}{:?}", settled.status, settled.content);
    for marker in markers {
        assert!(
            !result_text.contains(marker),
            "the terminal result leaks {marker}: {result_text}"
        );
    }
    let progress_text = format!("{:?}", progress.reported());
    for marker in markers {
        assert!(
            !progress_text.contains(marker),
            "a progress fact leaks {marker}: {progress_text}"
        );
    }
    let committed = format!("{:?}", harness.audit.committed());
    for marker in markers {
        assert!(
            !committed.contains(marker),
            "a durable interaction fact leaks {marker}: {committed}"
        );
    }
    assert_eq!(
        harness.audit.events().len(),
        4,
        "two rounds commit one requested and one settled fact each"
    );
    harness.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn several_rounds_are_still_exactly_one_executor_start() {
    if serve_if_fixture_mode(FixtureServer::from_env()).await {
        return;
    }
    let harness = Harness::connect(
        "boundary_suites::mcp_mrtr::several_rounds_are_still_exactly_one_executor_start",
        FixtureOptions { rounds: Some(4) },
    )
    .await;
    let starts = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let executor = CountingExecutor {
        inner: crate::tools::mcp::McpToolExecutor::new(
            Arc::clone(&harness.runtime),
            harness.tool(MRTR_CONFIRM_TOOL),
        ),
        starts: Arc::clone(&starts),
    };
    let progress = RecordingProgress::default();
    let context = ToolExecutionContext::new(
        harness.tool_runtime.conversation_id(),
        None,
        harness.owner.execution_cancellation(),
        harness.tool_runtime.workspace(),
        &progress,
        harness.tool_runtime.artifacts(),
        harness.tool_runtime.tool_output(),
        harness.tool_runtime.environment(),
    )
    .with_questionnaire_requester(harness.requester());
    let call = executor.start(
        ToolInvocation {
            id: ToolInvocationId::Agent {
                call_id: ToolCallId::new("one-start"),
            },
            tool_id: crate::runtime::identity::ToolId::new("mcp:mrtr"),
            tool_name: harness.tool(MRTR_CONFIRM_TOOL),
            mode: ToolInvocationMode::Foreground,
            arguments: serde_json::json!({"subject": "release"}),
        },
        context,
    );
    let completion = call.completion;
    tokio::pin!(completion);
    let mut answered = 0usize;
    let settled = loop {
        tokio::select! {
            result = &mut completion => break result,
            request = harness.next_pending() => {
                answered += 1;
                harness.answer(&request, "stable").await;
            }
        }
    };
    assert!(matches!(settled.status, ToolExecutionStatus::Success));
    assert_eq!(answered, 3, "three input-required rounds");
    assert_eq!(harness.rounds().len(), 4, "four physical tools/call rounds");
    assert_eq!(
        starts.load(std::sync::atomic::Ordering::Acquire),
        1,
        "one ToolCall is one executor start, so approval cannot be re-evaluated per round"
    );
    harness.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_routed_child_coordinator_still_owns_the_mrtr_questionnaire() {
    if serve_if_fixture_mode(FixtureServer::from_env()).await {
        return;
    }
    let harness = Harness::connect(
        "boundary_suites::mcp_mrtr::a_routed_child_coordinator_still_owns_the_mrtr_questionnaire",
        FixtureOptions::default(),
    )
    .await;
    let route = Arc::new(RecordingRoute::default());
    harness.coordinator.install_route(route.clone());
    harness.coordinator.set_provider_available(false);
    let progress = RecordingProgress::default();
    let call = harness.invoke(MRTR_CONFIRM_TOOL, "routed-1", &progress, true);
    tokio::pin!(call);
    let request = tokio::select! {
        result = &mut call => panic!("the call settled before asking: {result:?}"),
        request = harness.next_pending() => request,
    };
    harness.answer(&request, "beta").await;
    let settled = call.await;
    assert!(matches!(settled.status, ToolExecutionStatus::Success));
    assert_eq!(text(&settled), "rounds=2 choice=beta");
    assert_eq!(
        route.kinds(),
        vec!["admit", "requested", "settled"],
        "MRTR uses the existing routed publication/settlement path unchanged"
    );
    let routed = route.routed();
    assert_eq!(routed.len(), 1);
    assert_eq!(routed[0].interaction, request.interaction_ref());
    assert_eq!(
        routed[0].kind,
        crate::observation::interaction::ViewInteractionKind::Questionnaire
    );
    assert!(routed[0].body_complete);
    assert_eq!(routed[0].body.as_ref(), Some(&request));
    let routed_requester = requester_of(routed[0].body.as_ref().unwrap());
    assert_eq!(routed_requester.tool_name, MRTR_CONFIRM_TOOL);
    assert_eq!(
        routed_requester.origin,
        rustx_transcript::tools::types::ToolOrigin::Mcp {
            server_id: McpServerId::new("mrtr-fixture"),
            source: None,
            annotations: None,
            plugin: None,
        },
        "a routed child interaction still names the MCP server that asked"
    );
    harness.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_background_mcp_invocation_has_no_remote_round_and_settles_once() {
    if serve_if_fixture_mode(FixtureServer::from_env()).await {
        return;
    }
    let harness = Harness::connect(
        "boundary_suites::mcp_mrtr::a_background_mcp_invocation_has_no_remote_round_and_settles_once",
        FixtureOptions::default(),
    )
    .await;
    let directory = tempfile::tempdir().expect("background root");
    let workspace_root = directory.path().join("workspace");
    std::fs::create_dir_all(&workspace_root).expect("workspace");
    let artifacts = directory.path().join("artifacts");
    let conversation = ConversationId::new("conv_ed938929-581c-7959-8bf3-27b8f33fa2e8");
    let mailbox = ConversationInboundMailbox::new(conversation.clone());
    let lifecycle = ConversationLifecycle::new();
    mailbox.bind_inactive(&lifecycle);
    assert!(lifecycle.activate());
    let registry = ConversationBackgroundRegistry::new(
        conversation.clone(),
        BackgroundResources {
            mailbox,
            workspace: Workspace::new(&workspace_root).expect("workspace"),
            artifacts: crate::tools::artifacts::ArtifactStore::new(
                conversation.clone(),
                &artifacts,
            )
            .expect("artifacts"),
            tool_output: crate::tools::managed_output::ManagedToolOutput::new(
                conversation,
                artifacts.join("tool-output"),
            )
            .expect("managed tool output"),
            clock: Arc::new(rustx_transcript::runtime::types::SystemClock),
        },
    );
    let executor: Arc<dyn ToolExecutor> = Arc::new(crate::tools::mcp::McpToolExecutor::new(
        Arc::clone(&harness.runtime),
        harness.tool(MRTR_CONFIRM_TOOL),
    ));
    let invocation = ToolInvocation {
        id: ToolInvocationId::Agent {
            call_id: ToolCallId::new("background-mrtr"),
        },
        tool_id: crate::runtime::identity::ToolId::new("mcp:mrtr"),
        tool_name: harness.tool(MRTR_CONFIRM_TOOL),
        mode: ToolInvocationMode::Background,
        arguments: serde_json::json!({"subject": "release"}),
    };
    let prepared = registry
        .prepare_dispatch(
            &invocation,
            &executor,
            crate::tools::environment::ToolEnvironment::new(),
        )
        .expect("the background dispatch prepares");
    let BackgroundDispatchOutcome::Accepted { execution_id, .. } = registry
        .commit_dispatch(
            prepared,
            &rustx_transcript::runtime::cancellation::CancellationSignal::new(),
        )
        .expect("the background dispatch commits")
    else {
        panic!("accepted");
    };
    let snapshot = registry
        .wait_until_terminal(&execution_id)
        .await
        .expect("the detached execution settles");
    assert_eq!(snapshot.execution_id, execution_id);
    let result = snapshot.result.expect("one terminal result");
    let error = failure(&result);
    assert_eq!(error, "MCP tools require foreground execution");
    assert!(harness.rounds().is_empty(), "no MCP round is dispatched");
    assert_eq!(harness.coordinator.pending_count(), 0);
    assert_eq!(
        harness.audit.events(),
        [] as [rustx_events::types::RuntimeEvent; 0]
    );
    harness.shutdown().await;
}
