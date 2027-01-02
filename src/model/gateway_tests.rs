use std::sync::{Arc, Mutex};

use futures_util::StreamExt;
use sha2::{Digest, Sha256};
use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};
use tokio::net::TcpListener;

use crate::agent::execution::{AgentExecution, AgentExecutionRequest};
use crate::agent::lifecycle::PreToolView;
use crate::context::ContextRuntime;
use crate::context::compaction_budget::CompactionBudget;
use crate::context::summarizer::{SummaryBackend, SummaryRequest};
use crate::credentials::CredentialSnapshot;
use crate::local_runtime::configuration::UserConfigManager;
use crate::local_runtime::configuration::settings::SourceTarget;
use crate::local_runtime::model_probe::{ModelProbeOutcome, ModelProbeSource};
use crate::local_runtime::session_controller::SessionController;
use crate::local_runtime::session_runtime_manager::{
    RuntimeResidencyPolicy, SessionRuntimeManager,
};
use crate::local_runtime::{LocalRuntimeDependencies, UserConfigSources};
use crate::model::snapshot::RequestSnapshot;
use crate::runtime::auxiliary::executor::AuxiliaryExecutor;
use crate::runtime::identity::{
    AgentId, AttemptId, CapabilityRevision, CompactionOperationId, ConversationId, MessageId,
    RuntimeResourceRevision, ToolCallId, ToolId, TurnId,
};
use crate::runtime::inbound::InitialTurnTrigger;
use crate::runtime::permission::review::{
    AuxiliaryPermissionReviewer, PermissionReviewPort, PermissionReviewVerdict,
};
use crate::tools::executor::ToolRegistry;
use rustx_declarations::model::catalog::ModelRef;
use rustx_events::runtime::interaction::InteractionExecution;
use rustx_events::types::AttemptOutcome;
use rustx_host::adapter::gateway_headers::{
    GATEWAY_SESSION_HEADER, GATEWAY_USER_AGENT, GatewaySessionId,
};
use rustx_host::adapter::traits::ModelAdapter;
use rustx_host::adapter::validation::prepare_request;
use rustx_host::cancellation::AgentCancellation;
use rustx_model::event::ModelEvent;
use rustx_session::Session;
use rustx_session::working_set::WorkingSet;
use rustx_transcript::context::assembly::ContextGeneration;
use rustx_transcript::message::content::TextBlock;
use rustx_transcript::message::types::{
    InboundKind, MessageBlock, UserContentBlock, UserMessageBlock, UserSource,
};
use rustx_transcript::runtime::auxiliary::capacity::ProcessCapacity;
use rustx_transcript::runtime::cancellation::CancellationSignal;
use rustx_transcript::tools::types::{ToolInvocationId, ToolInvocationMode, ToolOrigin};
use {
    crate::runtime::permission::PermissionTaskEvidence,
    rustx_declarations::runtime::permission::resource::ResourcePermissionValue,
};
use {rustx_declarations::model::protocol::ModelProtocol, rustx_model::types::ModelRequest};
use {
    rustx_declarations::runtime::permission::mode::ExecutionPermissionMode as ApprovalMode,
    rustx_transcript::runtime::types::{
        CancellationReason, ConversationLifecycle, DurabilityGate, SystemClock,
    },
};
use {
    rustx_host::adapter::anthropic::AnthropicMessagesAdapter,
    rustx_provider::anthropic::config::AnthropicAdapterConfig,
};
use {
    rustx_host::adapter::openai::{OpenAiChatCompletionsAdapter, OpenAiResponsesAdapter},
    rustx_provider::openai::config::OpenAiAdapterConfig,
};
use {
    rustx_model::deadline::ModelTimeoutPolicy, rustx_model::input::ModelInputMessage,
    rustx_model::snapshot::RequestIdentity, rustx_model::stream::ModelStreamItem,
};

#[derive(Debug, Clone)]
struct CapturedRequest {
    request_line: String,
    headers: Vec<(String, String)>,
    body: String,
}

impl CapturedRequest {
    fn header_values(&self, name: &str) -> Vec<&str> {
        self.headers
            .iter()
            .filter_map(|(key, value)| key.eq_ignore_ascii_case(name).then_some(value.as_str()))
            .collect()
    }

    fn header(&self, name: &str) -> Option<&str> {
        let values = self.header_values(name);
        assert!(
            values.len() <= 1,
            "duplicate header {name:?} observed: {values:?}"
        );
        values.first().copied()
    }

    fn json_body(&self) -> serde_json::Value {
        serde_json::from_str(&self.body).expect("captured HTTP body is valid JSON")
    }
}

struct CaptureServer {
    base_url: String,
    captured: Arc<Mutex<Vec<CapturedRequest>>>,
    task: tokio::task::JoinHandle<()>,
}

impl CaptureServer {
    async fn start<F>(responder: F) -> Self
    where
        F: Fn(&CapturedRequest) -> String + Send + Sync + 'static,
    {
        let listener = TcpListener::bind("127.0.0.1:0")
            .await
            .expect("bind capture listener");
        let addr = listener.local_addr().expect("capture listener addr");
        let captured = Arc::new(Mutex::new(Vec::new()));
        let captured_bg = captured.clone();
        let responder = Arc::new(responder);
        let task = tokio::spawn(async move {
            while let Ok((stream, _)) = listener.accept().await {
                let captured = captured_bg.clone();
                let responder = responder.clone();
                tokio::spawn(async move {
                    let mut reader = BufReader::new(stream);
                    let mut request_line = String::new();
                    if reader.read_line(&mut request_line).await.unwrap_or(0) == 0 {
                        return;
                    }
                    let mut headers = Vec::new();
                    loop {
                        let mut line = String::new();
                        if reader.read_line(&mut line).await.unwrap_or(0) == 0 || line == "\r\n" {
                            break;
                        }
                        if let Some((name, value)) = line.split_once(':') {
                            headers.push((name.trim().to_owned(), value.trim().to_owned()));
                        }
                    }
                    let content_length = headers
                        .iter()
                        .find_map(|(name, value)| {
                            name.eq_ignore_ascii_case("content-length")
                                .then(|| value.parse::<usize>().expect("valid content-length"))
                        })
                        .unwrap_or(0);
                    let mut body_bytes = vec![0u8; content_length];
                    if content_length > 0 && reader.read_exact(&mut body_bytes).await.is_err() {
                        return;
                    }
                    let record = CapturedRequest {
                        request_line: request_line.trim().to_owned(),
                        headers,
                        body: String::from_utf8(body_bytes).expect("UTF-8 JSON body"),
                    };
                    let sse_body = responder(&record);
                    captured.lock().expect("capture lock").push(record);
                    let response = format!(
                        "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                        sse_body.len(),
                        sse_body
                    );
                    let _ = reader.get_mut().write_all(response.as_bytes()).await;
                    let _ = reader.get_mut().flush().await;
                });
            }
        });
        Self {
            base_url: format!("http://{addr}"),
            captured,
            task,
        }
    }

    fn url(&self, suffix: &str) -> String {
        format!("{}{suffix}", self.base_url)
    }

    fn requests(&self) -> Vec<CapturedRequest> {
        self.captured.lock().expect("capture lock").clone()
    }
}

impl Drop for CaptureServer {
    fn drop(&mut self) {
        self.task.abort();
    }
}

fn chat_sse(text: &str) -> String {
    let chunk = serde_json::json!({
        "id": "chatcmpl-test",
        "object": "chat.completion.chunk",
        "choices": [{
            "index": 0,
            "delta": { "role": "assistant", "content": text },
            "finish_reason": "stop"
        }]
    });
    format!("data: {chunk}\n\ndata: [DONE]\n\n")
}

fn responses_sse(text: &str) -> String {
    let delta = serde_json::json!({
        "type": "response.output_text.delta",
        "output_index": 0,
        "content_index": 0,
        "delta": text
    });
    let completed = serde_json::json!({
        "type": "response.completed",
        "response": {
            "id": "resp-test",
            "status": "completed",
            "output": [{
                "type": "message",
                "role": "assistant",
                "content": [{ "type": "output_text", "text": text }]
            }]
        }
    });
    format!(
        "event: response.output_text.delta\ndata: {delta}\n\nevent: response.completed\ndata: {completed}\n\n"
    )
}

fn anthropic_sse(text: &str) -> String {
    let start = serde_json::json!({
        "type": "message_start",
        "message": { "id": "msg-test", "type": "message", "role": "assistant", "content": [] }
    });
    let block_start = serde_json::json!({
        "type": "content_block_start",
        "index": 0,
        "content_block": { "type": "text", "text": "" }
    });
    let delta = serde_json::json!({
        "type": "content_block_delta",
        "index": 0,
        "delta": { "type": "text_delta", "text": text }
    });
    let block_stop = serde_json::json!({ "type": "content_block_stop", "index": 0 });
    let msg_delta = serde_json::json!({
        "type": "message_delta",
        "delta": { "stop_reason": "end_turn" }
    });
    let msg_stop = serde_json::json!({ "type": "message_stop" });
    format!(
        "event: message_start\ndata: {start}\n\n\
         event: content_block_start\ndata: {block_start}\n\n\
         event: content_block_delta\ndata: {delta}\n\n\
         event: content_block_stop\ndata: {block_stop}\n\n\
         event: message_delta\ndata: {msg_delta}\n\n\
         event: message_stop\ndata: {msg_stop}\n\n"
    )
}

fn expected_session_header(conversation_id: &ConversationId) -> String {
    let mut hasher = Sha256::new();
    hasher.update(b"rustX:gateway-session:v1\0");
    hasher.update(conversation_id.as_str().as_bytes());
    let digest = hasher.finalize();
    let mut hex = String::with_capacity(32);
    for byte in &digest[..16] {
        use std::fmt::Write as _;
        write!(&mut hex, "{byte:02x}").expect("write hex");
    }
    format!("rustx-sess-{hex}")
}

fn build_adapter(
    protocol: ModelProtocol,
    server: &CaptureServer,
    custom_client: Option<reqwest::Client>,
) -> Box<dyn ModelAdapter> {
    match protocol {
        ModelProtocol::OpenAiChatCompletions => {
            let mut config = OpenAiAdapterConfig::new("test-key", server.url("/v1"));
            if let Some(client) = custom_client {
                config = config.with_http_client(client);
            }
            Box::new(OpenAiChatCompletionsAdapter::new(config))
        }
        ModelProtocol::OpenAiResponses => {
            let mut config = OpenAiAdapterConfig::new("test-key", server.url("/v1"));
            if let Some(client) = custom_client {
                config = config.with_http_client(client);
            }
            Box::new(OpenAiResponsesAdapter::new(config))
        }
        ModelProtocol::AnthropicMessages => {
            let mut config = AnthropicAdapterConfig::new("test-key", server.url(""));
            if let Some(client) = custom_client {
                config = config.with_http_client(client);
            }
            Box::new(AnthropicMessagesAdapter::new(config))
        }
    }
}

pub(crate) async fn capture_bodies(
    protocol: ModelProtocol,
    requests: &[ModelRequest],
) -> Vec<serde_json::Value> {
    let server = CaptureServer::start(move |_| match protocol {
        ModelProtocol::OpenAiChatCompletions => chat_sse("ok"),
        ModelProtocol::OpenAiResponses => responses_sse("ok"),
        ModelProtocol::AnthropicMessages => anthropic_sse("ok"),
    })
    .await;
    let adapter = build_adapter(protocol, &server, None);
    for mut request in requests.iter().cloned() {
        request.invocation =
            crate::scripted_suites::common::simple_request(protocol, "test-model", "hi").invocation;
        drain_completed(adapter.stream(request, CancellationSignal::new())).await;
    }
    server
        .requests()
        .iter()
        .map(CapturedRequest::json_body)
        .collect()
}

async fn drain_completed(mut stream: rustx_model::stream::ModelStream) {
    let mut saw_completed = false;
    while let Some(item) = stream.next().await {
        match item {
            ModelStreamItem::Event(ModelEvent::Completed { .. }) => saw_completed = true,
            ModelStreamItem::Event(ModelEvent::Failed { error }) => {
                panic!("unexpected model failure: {error:?}");
            }
            _ => {}
        }
    }
    assert!(saw_completed, "stream must reach Completed");
}

fn assert_no_raw_conversation_id(headers: &[(String, String)], conversation_id: &ConversationId) {
    for (name, value) in headers {
        assert!(
            !name.contains(conversation_id.as_str()) && !value.contains(conversation_id.as_str()),
            "raw conversation id leaked in header {name}: {value}"
        );
    }
}

fn assert_protocol_capture_batch(
    batch: &[CapturedRequest; 3],
    conv_a: &ConversationId,
    conv_b: &ConversationId,
    expected_a: &str,
    expected_b: &str,
) {
    let [with_a, with_b, without_session] = batch;
    assert_eq!(with_a.header("user-agent"), Some(GATEWAY_USER_AGENT));
    assert_eq!(with_b.header("user-agent"), Some(GATEWAY_USER_AGENT));
    assert_eq!(
        without_session.header("user-agent"),
        Some(GATEWAY_USER_AGENT)
    );

    let sess_a = with_a
        .header(GATEWAY_SESSION_HEADER)
        .expect("x-session-id present for conv_a");
    let sess_b = with_b
        .header(GATEWAY_SESSION_HEADER)
        .expect("x-session-id present for conv_b");

    assert_eq!(sess_a, expected_a);
    assert_eq!(sess_b, expected_b);
    assert_ne!(sess_a, sess_b);
    assert!(sess_a.len() <= 128);
    assert!(sess_a.starts_with("rustx-sess-"));
    assert!(
        sess_a["rustx-sess-".len()..]
            .bytes()
            .all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
    );

    assert_no_raw_conversation_id(&with_a.headers, conv_a);
    assert_no_raw_conversation_id(&with_b.headers, conv_b);
    assert_eq!(
        without_session.header(GATEWAY_SESSION_HEADER),
        None,
        "session-less request must omit x-session-id"
    );
}

#[tokio::test]
async fn all_protocols_send_user_agent_and_hashed_session_id_with_default_and_custom_clients() {
    let conv_a = ConversationId::new("conv_01950000-0000-7000-8000-000000000001");
    let conv_b = ConversationId::new("conv_01950000-0000-7000-8000-000000000002");
    let expected_a = expected_session_header(&conv_a);
    let expected_b = expected_session_header(&conv_b);
    assert_ne!(expected_a, expected_b);
    assert_eq!(expected_a.len(), 43);
    assert!(expected_a.len() <= 128);
    assert_eq!(
        GatewaySessionId::from_conversation_id(&conv_a).as_str(),
        expected_a
    );

    let mut observed_a_across_protocols = Vec::new();
    for protocol in [
        ModelProtocol::OpenAiChatCompletions,
        ModelProtocol::OpenAiResponses,
        ModelProtocol::AnthropicMessages,
    ] {
        let server = CaptureServer::start(move |_| match protocol {
            ModelProtocol::OpenAiChatCompletions => chat_sse("ok"),
            ModelProtocol::OpenAiResponses => responses_sse("ok"),
            ModelProtocol::AnthropicMessages => anthropic_sse("ok"),
        })
        .await;

        let clients = [
            None,
            Some(reqwest::Client::new()),
            Some(
                reqwest::Client::builder()
                    .user_agent("other-client/9.9")
                    .build()
                    .expect("custom reqwest client"),
            ),
        ];

        for custom_client in clients {
            let adapter = build_adapter(protocol, &server, custom_client);

            let req_a =
                crate::scripted_suites::common::simple_request(protocol, "test-model", "hi");
            let prepared_a = prepare_request(req_a, protocol)
                .expect("prepare request A")
                .with_conversation_id(&conv_a);
            drain_completed(adapter.stream_prepared(prepared_a, CancellationSignal::new())).await;

            let req_b =
                crate::scripted_suites::common::simple_request(protocol, "test-model", "hi");
            let prepared_b = prepare_request(req_b, protocol)
                .expect("prepare request B")
                .with_conversation_id(&conv_b);
            drain_completed(adapter.stream_prepared(prepared_b, CancellationSignal::new())).await;

            let req_none =
                crate::scripted_suites::common::simple_request(protocol, "test-model", "hi");
            drain_completed(adapter.stream(req_none, CancellationSignal::new())).await;
        }

        let captured = server.requests();
        assert_eq!(
            captured.len(),
            9,
            "3 client modes x 3 requests per protocol"
        );
        for batch in captured.as_chunks::<3>().0 {
            assert_protocol_capture_batch(batch, &conv_a, &conv_b, &expected_a, &expected_b);
        }

        observed_a_across_protocols.push(
            captured[0]
                .header(GATEWAY_SESSION_HEADER)
                .expect("x-session-id")
                .to_owned(),
        );
    }

    assert_eq!(
        observed_a_across_protocols,
        vec![expected_a.clone(), expected_a.clone(), expected_a],
        "same ConversationId must hash identically across all three protocols"
    );
}

async fn run_main_agent_turn(
    conversation_id: &ConversationId,
    store: Arc<Session>,
    adapter: Arc<OpenAiChatCompletionsAdapter>,
    root_dir: &std::path::Path,
) {
    std::fs::create_dir_all(root_dir.join("workspace")).expect("workspace dir");
    let tool_runtime = crate::tools::runtime::ConversationToolRuntime::from_config(
        conversation_id.clone(),
        crate::tools::runtime::ToolRuntimeConfig {
            durable_binding: Some(store),
            ..crate::tools::runtime::ToolRuntimeConfig::new(
                root_dir.join("workspace"),
                root_dir.join("artifacts"),
            )
        },
    )
    .expect("tool runtime");
    let lease =
        crate::scripted_suites::common::capability_lease(ToolRegistry::new(), &tool_runtime)
            .await
            .into_lease();
    let session_model = crate::boundary_suites::support::model::scripted_session_model(adapter)
        .snapshot()
        .expect("session model snapshot");
    let mut context_runtime = ContextRuntime::for_attempt(
        Arc::new(rustx_host::tokens::DefaultTokenEstimator),
        Some(crate::context::AgentStatusEngine::default()),
        &session_model,
        ModelTimeoutPolicy::default(),
        crate::scripted_suites::support::default_monotonic_clock(),
    )
    .expect("context runtime");
    context_runtime.native_system.core_runtime_identity =
        Some("Verify gateway headers on main agent turn.".into());

    let execution_request = AgentExecutionRequest {
        agent_id: AgentId::new("agent-gateway-headers"),
        conversation_id: conversation_id.clone(),
        attempt_id: AttemptId::new("attempt-gateway-headers"),
        conversation: WorkingSet::new(),
        initial_turn_trigger: InitialTurnTrigger::Continuation,
        model: session_model,
    };
    let cancellation = AgentCancellation::new(CancellationReason::UserRequested);
    let outcome = AgentExecution::new(
        execution_request,
        lease,
        &cancellation,
        crate::scripted_suites::support::default_execution_policy(),
        context_runtime,
        &tool_runtime,
        crate::agent::AttemptLifecycle::full_access(),
    )
    .expect("agent execution")
    .run()
    .await;
    assert!(
        matches!(outcome.outcome, AttemptOutcome::Completed { .. }),
        "main agent execution failed: {:?}",
        outcome.outcome
    );
}

async fn run_summary_sideband(
    executor: &AuxiliaryExecutor,
    aux_invocation: crate::model::ResolvedModelInvocation,
    clock: Arc<rustx_transcript::runtime::monotonic::ManualMonotonicClock>,
) {
    let budget = CompactionBudget::new(
        CompactionOperationId::new("compaction-gateway-headers"),
        clock,
    );
    budget.admit_work(1).expect("admit summary work");
    let summary_op = executor
        .operation(
            aux_invocation,
            ModelTimeoutPolicy::default(),
            1,
            budget,
            CancellationSignal::new(),
        )
        .expect("summary operation");
    let prepared_summary = summary_op.prepare().expect("prepare summary");
    let summary_req = SummaryRequest {
        retired: vec![ModelInputMessage::Canonical(MessageBlock::User(
            UserMessageBlock {
                id: MessageId::new("retired-user-1"),
                content: vec![UserContentBlock::Text(TextBlock {
                    text: "Summarize our gateway header work.".into(),
                })],
                source: UserSource::Human,
                kind: InboundKind::Message,
                timestamp: None,
            },
        ))],
        fragment: None,
        previous: None,
        focus: None,
        output_tokens: Some(512),
        cue_provenance: crate::context::summary_content::SummaryCueProvenance::default(),
        history_guidance: rustx_declarations::capabilities::selection::SourceExposure::Disabled,
    };
    let generated_summary = prepared_summary
        .summarize(summary_req, None)
        .await
        .expect("summary sideband completes");
    assert_ne!(generated_summary.text, "");
    summary_op.close().await;
}

async fn run_permission_review_sideband(
    executor: AuxiliaryExecutor,
    aux_invocation: crate::model::ResolvedModelInvocation,
    conversation_id: &ConversationId,
    workspace_root: &std::path::Path,
) {
    let reviewer = AuxiliaryPermissionReviewer::new(
        executor,
        aux_invocation,
        ModelTimeoutPolicy::default(),
        1,
        CancellationSignal::new(),
    );
    let task_message = MessageBlock::User(UserMessageBlock {
        id: MessageId::new("perm-task-1"),
        source: UserSource::Human,
        kind: InboundKind::Message,
        timestamp: None,
        content: vec![UserContentBlock::Text(TextBlock {
            text: "Inspect Cargo.toml".into(),
        })],
    });
    let task = PermissionTaskEvidence::canonical(&task_message).expect("task evidence");
    let attempt_id = AttemptId::new("attempt-perm-review");
    let invocation_id = ToolInvocationId::Agent {
        call_id: ToolCallId::new("call-perm-review"),
    };
    let tool_id = ToolId::new("tool-bash");
    let origin = ToolOrigin::Builtin;
    let arguments = serde_json::json!({ "command": "cat Cargo.toml" });
    let view = PreToolView {
        bash_analysis: None,
        task: Some(&task),
        conversation_id,
        execution: InteractionExecution::Attempt {
            attempt_id,
            turn: 1,
        },
        invocation_id: &invocation_id,
        tool_id: &tool_id,
        tool_name: "bash",
        origin: &origin,
        mode: ToolInvocationMode::Foreground,
        arguments: &arguments,
        audit_arguments: &arguments,
        workspace_root: Some(workspace_root),
        mutation_target: None,
        resource_permission: ResourcePermissionValue::Default,
    };
    let verdict = reviewer
        .review(
            &view,
            "bash command requires automatic review",
            &CancellationSignal::new(),
        )
        .await;
    assert!(
        matches!(verdict, PermissionReviewVerdict::Allow { .. }),
        "permission review sideband verdict: {verdict:?}"
    );
}

async fn run_auxiliary_sidebands(
    conversation_id: &ConversationId,
    store: Arc<Session>,
    adapter: Arc<OpenAiChatCompletionsAdapter>,
    workspace_root: &std::path::Path,
) {
    let clock = Arc::new(rustx_transcript::runtime::monotonic::ManualMonotonicClock::new());
    let lifecycle = ConversationLifecycle::new();
    assert!(lifecycle.activate());
    let process = ProcessCapacity::new();
    let executor = AuxiliaryExecutor::new(
        store,
        Arc::new(SystemClock),
        clock.clone(),
        lifecycle,
        Arc::new(DurabilityGate::new()),
        process.conversation(),
    )
    .expect("auxiliary executor");
    let aux_invocation = crate::scripted_suites::support::attempt_model_with_window(
        adapter,
        "aux-model",
        32_768,
        512,
    )
    .summary_invocation()
    .clone();

    run_summary_sideband(&executor, aux_invocation.clone(), clock).await;
    run_permission_review_sideband(executor, aux_invocation, conversation_id, workspace_root).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn agent_execution_and_auxiliary_sidebands_share_gateway_session_id() {
    let conversation_id = ConversationId::new("conv_01950000-0000-7000-8000-000000000099");
    let expected_session = GatewaySessionId::from_conversation_id(&conversation_id);

    let summary_json = serde_json::json!({
        "goal": "Verify gateway headers",
        "constraints_and_preferences": ["Keep transport metadata out of durable state"],
        "progress": {
            "done": ["Added gateway headers"],
            "in_progress": [],
            "blocked": []
        },
        "key_decisions": ["Use SHA-256 derived x-session-id"],
        "next_steps": ["Run verification"],
        "critical_context": ["All sidebands share the conversation session id"],
        "retrieval_cues": []
    })
    .to_string();
    let review_json = serde_json::json!({
        "decision": "allow",
        "explanation": "Read-only inspection matches task"
    })
    .to_string();

    let server = CaptureServer::start(move |req| {
        if req.body.contains("permission reviewer") {
            chat_sse(&review_json)
        } else if req.body.contains("compaction_summary") || req.body.contains("summary") {
            chat_sse(&summary_json)
        } else {
            chat_sse("Main turn completed.")
        }
    })
    .await;

    let adapter = Arc::new(OpenAiChatCompletionsAdapter::new(OpenAiAdapterConfig::new(
        "test-key",
        server.url("/v1"),
    )));
    let store = Arc::new(Session::in_memory(conversation_id.clone()).expect("in-memory store"));
    let dir = tempfile::tempdir().expect("tempdir");

    run_main_agent_turn(&conversation_id, store.clone(), adapter.clone(), dir.path()).await;
    run_auxiliary_sidebands(&conversation_id, store, adapter, dir.path()).await;

    let requests = server.requests();
    assert_eq!(
        requests.len(),
        3,
        "expected 1 main agent turn + 2 auxiliary sideband requests"
    );

    for req in &requests {
        assert_eq!(req.header("user-agent"), Some(GATEWAY_USER_AGENT));
        assert_eq!(
            req.header(GATEWAY_SESSION_HEADER),
            Some(expected_session.as_str())
        );
        assert_no_raw_conversation_id(&req.headers, &conversation_id);
    }

    for sideband in &requests[1..] {
        let json = sideband.json_body();
        assert!(
            json.get("tools").is_none(),
            "auxiliary sideband request must omit tools: {json}"
        );
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn probe_model_sends_user_agent_and_omits_session_id() {
    let server = CaptureServer::start(|_| responses_sse("OK")).await;
    let root = tempfile::tempdir().expect("tempdir");
    let home = root.path().join("home");
    let runtime = root.path().join("runtime");
    let config_path = home.join("rustx").join("rustx.toml");
    std::fs::create_dir_all(config_path.parent().expect("config parent")).expect("config dir");
    std::fs::create_dir_all(&runtime).expect("runtime dir");
    let toml_text = format!(
        r#"[providers.local]
protocol = "openai_responses"
base_url = "{}"
api_key = "probe-test-key"

[models."local/probe"]
provider = "local"
id = "wire-probe"
context_window = 32768
max_output_tokens = 1024

[models."local/probe".capabilities]
input_modalities = ["text"]
output_modalities = ["text"]
"#,
        server.url("/v1")
    );
    std::fs::write(&config_path, &toml_text).expect("write rustx.toml");

    let user_config = UserConfigManager::new(UserConfigSources {
        home_directory: home,
        config_path,
        runtime_root: runtime.clone(),
    })
    .expect("user config manager");
    let controller = SessionController::open(&runtime).expect("session controller");
    let manager = SessionRuntimeManager::new(
        controller,
        user_config,
        CredentialSnapshot::default(),
        LocalRuntimeDependencies::default(),
        RuntimeResidencyPolicy {
            max_resident_runtimes: Some(4),
            idle_grace: std::time::Duration::from_secs(60),
        },
    )
    .expect("session runtime manager");

    let user_revision = manager
        .source_settings(&SourceTarget::User)
        .await
        .expect("source settings")
        .user
        .revision;
    let outcome = manager
        .probe_model(
            SourceTarget::User,
            ModelRef::parse("local/probe").expect("valid model ref"),
            ModelProbeSource {
                user_revision,
                workspace_revision: None,
            },
        )
        .await;
    assert_eq!(outcome, ModelProbeOutcome::Connected);

    let requests = server.requests();
    assert_eq!(requests.len(), 1);
    assert!(
        requests[0].request_line.starts_with("POST /v1/responses "),
        "unexpected request line: {}",
        requests[0].request_line
    );
    assert_eq!(requests[0].header("user-agent"), Some(GATEWAY_USER_AGENT));
    assert_eq!(
        requests[0].header(GATEWAY_SESSION_HEADER),
        None,
        "session-less probe_model must omit x-session-id"
    );
}

#[test]
fn gateway_session_id_preserves_wire_body_serialization_fingerprint_and_durable_snapshot() {
    let conv_a = ConversationId::new("conv_01950000-0000-7000-8000-0000000000aa");
    let conv_b = ConversationId::new("conv_01950000-0000-7000-8000-0000000000bb");

    for protocol in [
        ModelProtocol::OpenAiChatCompletions,
        ModelProtocol::OpenAiResponses,
        ModelProtocol::AnthropicMessages,
    ] {
        let request = crate::scripted_suites::common::simple_request(
            protocol,
            "invariance-model",
            "Verify durable invariance",
        );
        let ModelInputMessage::Canonical(canonical_message) = &request.messages[0] else {
            panic!("fixture starts with canonical message");
        };
        let canonical_message = canonical_message.clone();
        let message_id = rustx_session::working_set::message_id_of(&canonical_message);
        let mut conversation = WorkingSet::new();
        conversation
            .commit(canonical_message)
            .expect("commit canonical message");

        let prepared_plain =
            prepare_request(request.clone(), protocol).expect("prepare plain request");
        let prepared_with_a = prepare_request(request.clone(), protocol)
            .expect("prepare request with conv_a")
            .with_conversation_id(&conv_a);
        let prepared_with_b = prepare_request(request, protocol)
            .expect("prepare request with conv_b")
            .with_conversation_id(&conv_b);

        assert_eq!(
            prepared_plain.encoded_body(),
            prepared_with_a.encoded_body()
        );
        assert_eq!(
            prepared_plain.encoded_body(),
            prepared_with_b.encoded_body()
        );

        assert_eq!(prepared_plain.input(), prepared_with_a.input());
        assert_eq!(
            serde_json::to_vec(prepared_plain.input()).expect("serialize plain"),
            serde_json::to_vec(prepared_with_a.input()).expect("serialize with_a")
        );
        assert_eq!(
            prepared_plain.input().semantic_input_fingerprint(),
            prepared_with_a.input().semantic_input_fingerprint()
        );
        assert_eq!(
            prepared_with_a.input().semantic_input_fingerprint(),
            prepared_with_b.input().semantic_input_fingerprint()
        );

        let build_snapshot = |input: &ModelRequest| {
            let manifest = input.messages.freeze(&conv_a);
            RequestSnapshot::from_selected(
                ApprovalMode::default(),
                RequestIdentity {
                    attempt_id: AttemptId::new("attempt-invariance"),
                    turn: TurnId::new("1"),
                    retry_number: 0,
                },
                rustx_model::context::resources::LedgerFrontier(1),
                Vec::new(),
                RuntimeResourceRevision::new(1),
                32_768,
                None,
                CapabilityRevision::new(1),
                ContextGeneration {
                    id: 1,
                    contributors: Vec::new(),
                },
                vec![message_id.clone()],
                input,
                &manifest,
            )
            .expect("build request snapshot")
        };

        let snapshot_plain = build_snapshot(prepared_plain.input());
        let snapshot_with_a = build_snapshot(prepared_with_a.input());
        assert_eq!(snapshot_plain, snapshot_with_a);
        assert_eq!(
            serde_json::to_vec(&snapshot_plain).expect("serialize snapshot plain"),
            serde_json::to_vec(&snapshot_with_a).expect("serialize snapshot with_a")
        );

        let reconstructed_plain = snapshot_plain
            .reconstruct(&conversation)
            .expect("reconstruct plain");
        let reconstructed_with_a = snapshot_with_a
            .reconstruct(&conversation)
            .expect("reconstruct with_a");
        assert_eq!(reconstructed_plain, reconstructed_with_a);
        assert_eq!(&reconstructed_with_a, prepared_plain.input());
    }
}
