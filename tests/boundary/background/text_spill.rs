//! Issue #86: oversized textual output stays textual, and absolute
//! locators do not grant filesystem authority.
//!
//! These regressions prove the two halves of the architectural decision
//! end to end, deterministically and without sleeps:
//!
//! 1. A background Bash execution whose combined output crosses the preview
//!    bound retains the complete text in Session storage and publishes a **text-only** terminal inbound
//!    message — no `UserContentBlock::File` is ever created for textual
//!    overflow. After that message is adopted into the canonical
//!    conversation, the next text-only model invocation passes local
//!    content-modality validation and reaches the provider boundary.
//! 2. A genuine canonical `UserContentBlock::File` is still rejected
//!    locally for a text-only effective invocation, before any provider
//!    request exists — the fix is the architecture, not a weakened safety
//!    check.
//! 3. A genuine semantic artifact of a tool result still publishes as a
//!    `UserContentBlock::File` in the terminal inbound message: textual
//!    spill and semantic artifacts are separate domains.

use super::super::{common, support};

use std::sync::Arc;

use rustx::runtime::identity::{
    AgentId, ArtifactId, AttemptId, ConversationId, MessageId, ToolCallId, ToolId,
};
use rustx::tools::executor::{PreflightOutcome, ToolExecutor, ToolRegistry};
use rustx::tools::native::{NativeToolPolicies, NativeToolResources, register_native_tools};
use rustx::tools::runtime::{ConversationToolRuntime, ToolRuntimeConfig};
use rustx_events::types::AttemptOutcome;
use rustx_transcript::message::content::TextBlock;
use rustx_transcript::message::types::{
    MessageBlock, UserContentBlock, UserMessageBlock, UserSource,
};
use rustx_transcript::runtime::cancellation::{CancellationSignal, ExecutionCancellation};
use rustx_transcript::runtime::types::CancellationReason;
use rustx_transcript::tools::types::{
    ToolCall, ToolExecutionResult, ToolExecutionStatus, ToolInvocation, ToolInvocationMode,
};
use {
    rustx::agent::{AgentExecution, AgentExecutionRequest},
    rustx_host::cancellation::AgentCancellation,
};
use {
    rustx_host::adapter::openai::OpenAiChatCompletionsAdapter,
    rustx_provider::openai::config::OpenAiAdapterConfig,
};

const BIG_OUTPUT_COMMAND: &str = "for i in $(seq 1 300000); do echo line-$i; done";

struct IssueFixture {
    runtime: ConversationToolRuntime,
    registry: ToolRegistry,
    execution: crate::session_execution_support::ExecutionFixture,
    _dir: tempfile::TempDir,
}

impl IssueFixture {
    async fn read_output(
        &self,
        locator: &str,
        offset: u64,
        limit: u64,
    ) -> rustx_confined_fs::TextPage {
        if let Some(reader) = rustx::tools::capture::open(
            self.runtime.artifacts(),
            std::path::Path::new(locator),
            &execution_cancellation(),
        )
        .await
        .expect("Session capture lookup")
        {
            return reader
                .lines(offset, Some(limit))
                .expect("settled Bash output");
        }
        let operation = rustx::tools::native::bash_operation_at(std::path::Path::new(locator))
            .expect("a Client Bash output locator");
        self.execution
            .scope
            .read_bash_output(
                operation,
                self.runtime.conversation_id().as_str().to_owned(),
                offset,
                Some(limit),
                &execution_cancellation(),
            )
            .await
            .expect("Client Bash output")
    }
}

fn execution_cancellation() -> ExecutionCancellation {
    ExecutionCancellation::detached(CancellationSignal::new(), CancellationReason::UserRequested)
}

fn fixture() -> IssueFixture {
    fixture_with_policies(NativeToolPolicies::default())
}

fn fixture_with_policies(policies: NativeToolPolicies) -> IssueFixture {
    let dir = tempfile::tempdir().expect("temp dir");
    let workspace_root = dir.path().join("workspace");
    std::fs::create_dir_all(&workspace_root).expect("workspace");
    let workspace_root = workspace_root.canonicalize().expect("workspace root");
    let execution = crate::session_execution_support::ExecutionFixture::new(&workspace_root);
    let runtime = ConversationToolRuntime::from_config(
        ConversationId::new("conv_f2710279-97d1-7bb2-8e2f-9486d337458e"),
        ToolRuntimeConfig {
            execution_scope: Some(execution.scope.clone()),
            ..ToolRuntimeConfig::new(&workspace_root, dir.path().join("artifacts"))
        },
    )
    .expect("tool runtime");
    runtime
        .background()
        .bind_job_owner(AgentId::new("agent-issue86-bg"), Vec::new)
        .unwrap();
    let mut registry = ToolRegistry::new();
    register_native_tools(
        &mut registry,
        NativeToolResources {
            subagent_catalog: rustx::runtime::subagent::AgentCatalog::empty(),
            background: runtime.background().clone(),
            subagents: None,
        },
        policies,
    )
    .expect("native tools");
    IssueFixture {
        runtime,
        registry,
        execution,
        _dir: dir,
    }
}

async fn dispatch_background_bash(
    fixture: &IssueFixture,
    arguments: serde_json::Value,
    expected: rustx_transcript::tools::background::BackgroundLifecycle,
) -> (rustx::runtime::identity::ToolExecutionId, String) {
    let call = ToolCall {
        id: ToolCallId::new("call-big"),
        tool_id: ToolId::new("tool-bash"),
        name: "bash".to_owned(),
        arguments,
        arguments_error: None,
    };
    let outcome = fixture.registry.preflight(&call).expect("preflight");
    let PreflightOutcome::Ready(mut prepared) = outcome else {
        panic!("the Bash call preflights as ready");
    };
    prepared.invocation.mode = ToolInvocationMode::Background;
    let prepared_dispatch = fixture
        .runtime
        .background()
        .prepare_native_bash(
            &prepared.invocation,
            fixture.runtime.environment().clone(),
            &execution_cancellation(),
        )
        .await
        .expect("dispatch prepared");
    let committed = fixture
        .runtime
        .background()
        .commit_dispatch_owned(prepared_dispatch, &CancellationSignal::new())
        .await
        .expect("dispatch committed");
    let rustx::tools::background::BackgroundDispatchOutcome::Accepted {
        execution_id,
        job_id,
        result,
    } = committed
    else {
        panic!("the dispatch is accepted");
    };
    let advertised = match &result.content[0] {
        rustx_transcript::tools::types::ToolResultContent::Json { value } => {
            value["full_output_path"]
                .as_str()
                .expect("the accepted result advertises the live-output locator")
                .to_owned()
        }
        other => panic!("the accepted result is JSON: {other:?}"),
    };
    assert!(std::path::Path::new(&advertised).is_absolute());
    assert!(std::path::Path::new(&advertised).is_file());
    let terminal = fixture
        .runtime
        .background()
        .wait_until_terminal(&execution_id)
        .await
        .expect("the execution settles");
    assert_eq!(terminal.state, expected);
    assert_eq!(job_id, rustx::runtime::identity::JobId::FIRST);
    (execution_id, advertised)
}

#[cfg(unix)]
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn bash_completion_wakes_follow_intent_and_reads_preserve_command_exit() {
    use rustx_transcript::tools::background::BackgroundLifecycle::{Failed, Succeeded};
    for (intent, exit, wakes) in [
        ("continue", 0, 1),
        ("continue", 7, 1),
        ("failure_only", 0, 0),
        ("failure_only", 7, 1),
        ("record_only", 0, 0),
        ("record_only", 7, 0),
    ] {
        let fixture = fixture();
        let _ = dispatch_background_bash(
            &fixture,
            serde_json::json!({"command": format!("echo once; exit {exit}"), "job_intent": intent}),
            if exit == 0 { Succeeded } else { Failed },
        )
        .await;
        let pending = fixture.runtime.mailbox().select_idle_batch().unwrap();
        if let Some(batch) = &pending {
            let [UserContentBlock::Text(block)] = batch.items[0].message.content.as_slice() else {
                panic!()
            };
            assert!(
                block
                    .text
                    .contains(&format!("Command: echo once; exit {exit}"))
            );
            assert!(block.text.contains(&format!("exit code: {exit}")));
            assert!(block.text.ends_with("Output:\nonce\n"), "{}", block.text);
        }
        assert_eq!(
            pending.map_or(0, |batch| batch.items.len()),
            wakes,
            "{intent} exit {exit}"
        );
        let jobs = fixture.runtime.background();
        assert_eq!(jobs.job_list().unwrap().jobs.len(), 1);
        let output = jobs
            .job_output(rustx::runtime::identity::JobId::FIRST, None)
            .await
            .unwrap();
        assert!(!output.timed_out);
        assert_eq!(output.job.exit_code, Some(exit));
        assert_eq!(output.output, "once\n");
    }
}

#[cfg(unix)]
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn successful_failure_only_job_stays_out_of_an_unrelated_request() {
    use support::fake::{FakeStep, fake_model};
    use {rustx_model::event::ModelEvent, rustx_transcript::model::finish::ModelFinishReason};
    let fixture = fixture();
    let supervisor =
        rustx::runtime::inbound::ConversationInboundMailbox::new(ConversationId::generate());
    fixture
        .runtime
        .background()
        .bind_supervisor(supervisor.clone(), "/root/worker".to_owned());
    let (execution, path) = dispatch_background_bash(
        &fixture,
        serde_json::json!({"command":"echo quiet-job-output", "job_intent":"failure_only"}),
        rustx_transcript::tools::background::BackgroundLifecycle::Succeeded,
    )
    .await;
    let model = fake_model(vec![vec![
        FakeStep::Emit(ModelEvent::Started),
        FakeStep::Emit(ModelEvent::TextDelta {
            block_index: rustx_transcript::message::types::ContentBlockIndex::new(0),
            text: "unrelated reply".into(),
        }),
        FakeStep::Emit(ModelEvent::Completed {
            finish_reason: ModelFinishReason::Stop,
            usage: None,
        }),
    ]]);
    let mut request = support::request(&model);
    request.conversation_id = fixture.runtime.conversation_id().clone();
    let capability = common::capability_lease(fixture.registry.clone(), &fixture.runtime).await;
    let cancellation = AgentCancellation::new(CancellationReason::UserRequested);
    let result = AgentExecution::new(
        request,
        capability.into_lease(),
        &cancellation,
        support::default_execution_policy(),
        support::context_runtime(&model),
        &fixture.runtime,
        support::full_access_lifecycle(),
    )
    .unwrap()
    .run()
    .await;
    assert!(
        matches!(result.outcome, AttemptOutcome::Completed { .. }),
        "{:?}",
        result.outcome
    );
    let requests = model.requests();
    assert_eq!(requests.len(), 1);
    let terminal = MessageId::new(format!("background-{execution}-terminal"));
    assert!(
        requests[0]
            .messages
            .iter()
            .all(|message| message.canonical_id() != Some(&terminal))
    );
    assert!(!fixture.runtime.mailbox().has_pending().unwrap());
    assert!(!supervisor.has_pending().unwrap());
    let store = fixture.runtime.durable_store();
    let output = store
        .published_job(
            rustx::runtime::identity::JobId::FIRST,
            &AgentId::new("agent-issue86-bg"),
        )
        .unwrap()
        .unwrap();
    assert_eq!(output.output, "quiet-job-output\n");
    assert_eq!(
        output.full_output_path.as_deref(),
        Some(std::path::Path::new(&path))
    );
}

fn terminal_message(fixture: &IssueFixture) -> UserMessageBlock {
    let batch = fixture
        .runtime
        .mailbox()
        .select_pending_batch()
        .expect("select")
        .expect("one pending terminal batch");
    assert_eq!(batch.items.len(), 1, "one terminal inbound message");
    batch.items[0].message.clone()
}

#[cfg(unix)]
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn oversized_background_bash_publishes_a_text_only_terminal_inbound() {
    let fixture = fixture();
    let (execution_id, advertised) = dispatch_background_bash(
        &fixture,
        serde_json::json!({"command":BIG_OUTPUT_COMMAND}),
        rustx_transcript::tools::background::BackgroundLifecycle::Succeeded,
    )
    .await;

    let snapshot = fixture
        .runtime
        .background()
        .snapshot(&execution_id)
        .expect("terminal snapshot");
    let result = snapshot.result.expect("terminal result");
    assert!(
        result.artifacts.is_empty(),
        "textual overflow never enters the semantic artifact domain"
    );
    for block in &result.content {
        if let rustx_transcript::tools::types::ToolResultContent::Json { value } = block {
            assert!(
                value.get("full_output").is_none()
                    && value.get("partial_output").is_none()
                    && value.get("note").is_none(),
                "the tool-owned JSON carries no continuation keys: {value}"
            );
        }
    }
    let Some(rustx_transcript::tools::types::ManagedOutputContinuation::Complete { locator }) =
        result.managed_output.as_deref()
    else {
        panic!(
            "the settled background output is typed Complete, got {:?}",
            result.managed_output
        );
    };
    let full_output = locator.to_str().expect("utf8 output locator");
    assert!(std::path::Path::new(full_output).is_absolute());
    assert_eq!(
        full_output, advertised,
        "settlement reuses the dispatch-time live-output locator: no second file for the same payload"
    );
    assert!(std::path::Path::new(full_output).is_file());
    assert!(
        std::fs::read_dir(fixture.runtime.tool_output().root().unwrap())
            .expect("results dir")
            .find(|entry| entry
                .as_ref()
                .is_ok_and(|entry| entry.file_name().to_string_lossy().starts_with("r-")))
            .is_none(),
        "background execution output never becomes a second result spill"
    );
    let first = fixture.read_output(full_output, 1, 1).await;
    let last = fixture.read_output(full_output, 300_000, 2).await;
    assert_eq!(first.text, "line-1");
    assert_eq!(last.text, "line-300000\n");
    assert_eq!(first.total_lines, 300_001);
    assert_eq!(last.total_lines, first.total_lines);
    assert_eq!(first.original_bytes, 3_488_895);
    assert_eq!(last.original_bytes, first.original_bytes);

    let message = terminal_message(&fixture);
    let mut saw_locator = false;
    for block in &message.content {
        let UserContentBlock::Text(text) = block else {
            panic!("textual overflow must never publish a non-text block: {block:?}");
        };
        assert!(
            text.text.contains("Job 1000 (bash) settled: succeeded"),
            "the compact terminal summary: {}",
            text.text
        );
        assert!(
            !text.text.contains("line-1\n"),
            "the log belongs to job_output"
        );
        if text.text.contains(full_output) {
            saw_locator = true;
            // The terminal inbound is canonical conversation state and
            // must stay bounded against the ~4 MB complete output: only
            // the bounded projection enters it, never the full text (the
            // historical Claude Code JSONL-duplication bug is the
            // negative reference here).
            assert!(
                text.text.len()
                    <= rustx_transcript::tools::limits::MAX_MODEL_TOOL_RESULT_BYTES + 256,
                "the canonical inbound is the bounded projection ({} bytes), never the complete {}-byte output",
                text.text.len(),
                first.original_bytes
            );
        }
    }
    assert!(
        saw_locator,
        "the terminal inbound text carries the exact absolute spill path {full_output}"
    );
}

/// After the text-only terminal inbound is adopted into the canonical
/// conversation, the next model invocation of a text-only effective model
/// passes local content-modality validation and reaches the provider
/// boundary. The provider is a raw fixture HTTP server behind the real
/// `OpenAI` Chat Completions adapter, so "reached the provider boundary" is
/// the server's own request count.
#[cfg(unix)]
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn adopted_textual_terminal_inbound_reaches_the_provider_for_a_text_only_model() {
    let fixture = fixture();
    fixture
        .runtime
        .durable_store()
        .initialize(&[support::user("msg-user-continue", "continue")])
        .unwrap();
    let (execution_id, _) = dispatch_background_bash(
        &fixture,
        serde_json::json!({"command":BIG_OUTPUT_COMMAND}),
        rustx_transcript::tools::background::BackgroundLifecycle::Succeeded,
    )
    .await;
    let snapshot = fixture
        .runtime
        .background()
        .snapshot(&execution_id)
        .expect("terminal snapshot");
    let result = snapshot.result.expect("terminal result");
    let Some(rustx_transcript::tools::types::ManagedOutputContinuation::Complete { locator }) =
        result.managed_output.as_deref()
    else {
        panic!(
            "the settled background output is typed Complete, got {:?}",
            result.managed_output
        );
    };
    let full_output = locator.to_str().expect("utf8 output locator").to_owned();
    let terminal_text = match &terminal_message(&fixture).content[0] {
        UserContentBlock::Text(text) => text.text.clone(),
        other => panic!("text-only terminal inbound: {other:?}"),
    };
    assert!(
        terminal_text.contains(&full_output),
        "the terminal inbound text itself carries the exact spill path"
    );

    let server = common::FixtureServer::start(|_attempt, _head| {
        common::sse_fixture("openai_chat", "plain_text.sse")
    })
    .await;
    let adapter: Arc<dyn rustx_host::adapter::ModelAdapter> = Arc::new(
        OpenAiChatCompletionsAdapter::new(OpenAiAdapterConfig::new("k", server.url("/v1"))),
    );
    let model = support::attempt_model(adapter, "spill-model");
    let capability = common::capability_lease(fixture.registry.clone(), &fixture.runtime).await;
    let cancellation = AgentCancellation::new(CancellationReason::UserRequested);
    let context_runtime = rustx::context::ContextRuntime::for_attempt(
        Arc::new(rustx_host::tokens::DefaultTokenEstimator),
        Some(rustx::context::AgentStatusEngine::default()),
        &model,
        rustx_model::deadline::ModelTimeoutPolicy::default(),
        support::default_monotonic_clock(),
    )
    .expect("context runtime");
    let (conversation, initial_turn_trigger) =
        support::domain_controls::adopt_job_followup(&fixture.runtime);
    let result = AgentExecution::new(
        AgentExecutionRequest {
            agent_id: AgentId::new("agent-issue86"),
            conversation_id: fixture.runtime.conversation_id().clone(),
            attempt_id: AttemptId::new("attempt-after-spill"),
            conversation,
            initial_turn_trigger,
            model,
        },
        capability.into_lease(),
        &cancellation,
        support::default_execution_policy(),
        context_runtime,
        &fixture.runtime,
        support::full_access_lifecycle(),
    )
    .expect("conversation identity matches the tool runtime")
    .run()
    .await;

    assert!(
        matches!(result.outcome, AttemptOutcome::Completed { .. }),
        "the text-only attempt completes after adopting the textual spill terminal: {:?}",
        result.outcome
    );
    let adopted = result.messages().iter().any(|message| {
        matches!(
            message,
            MessageBlock::User(user)
                if user.content.iter().any(|block| matches!(
                    block,
                    UserContentBlock::Text(text) if text.text == terminal_text
                ))
        )
    });
    assert!(
        adopted,
        "the terminal inbound was adopted into canonical conversation state"
    );
    assert_eq!(server.attempt_count(), 1, "one independent followup");
    let body = server.request_body(0);
    let encoded = serde_json::to_string(&terminal_text).unwrap();
    assert!(
        body.contains(&encoded[1..encoded.len() - 1]),
        "the provider request carries the adopted text-only terminal message"
    );
    assert!(
        body.contains(&full_output),
        "the exact spill path reaches the provider"
    );
}

#[cfg(unix)]
fn blocked_bash(fixture: &IssueFixture) -> (String, std::path::PathBuf) {
    // The deterministic barrier: the command prints marker A, blocks on a
    // FIFO read, and prints marker B only after the test releases it.
    let fifo = fixture.runtime.workspace().root().join("turn.fifo");
    nix::unistd::mkfifo(
        &fifo,
        nix::sys::stat::Mode::S_IRUSR | nix::sys::stat::Mode::S_IWUSR,
    )
    .expect("mkfifo");
    let command = format!(
        "printf 'turn-marker-A\\n'; read -r _ < '{}'; printf 'turn-marker-B\\n'",
        fifo.display()
    );
    (command, fifo)
}

#[cfg(unix)]
async fn launch_blocked_bash(
    fixture: &IssueFixture,
    run_in_background: bool,
) -> (Arc<ToolExecutionResult>, String, std::path::PathBuf) {
    let (command, fifo) = blocked_bash(fixture);
    let bash = serde_json::json!({"command": command, "timeout_seconds": 1, "run_in_background": run_in_background});
    let (result, request) =
        run_agent_bash(fixture, bash, None, support::default_monotonic_clock()).await;
    (result, request, fifo)
}

#[cfg(unix)]
async fn run_agent_bash(
    fixture: &IssueFixture,
    bash: serde_json::Value,
    hard_deadline: Option<std::time::Duration>,
    clock: Arc<dyn rustx_transcript::runtime::monotonic::MonotonicClock>,
) -> (Arc<ToolExecutionResult>, String) {
    run_bash_with_budget(
        fixture,
        bash,
        hard_deadline,
        clock,
        std::time::Duration::from_secs(10),
    )
    .await
}

#[cfg(unix)]
async fn run_bash_with_budget(
    fixture: &IssueFixture,
    bash: serde_json::Value,
    hard_deadline: Option<std::time::Duration>,
    clock: Arc<dyn rustx_transcript::runtime::monotonic::MonotonicClock>,
    budget: std::time::Duration,
) -> (Arc<ToolExecutionResult>, String) {
    let mut policy = support::default_execution_policy();
    if let Some(cap) = hard_deadline {
        policy.tool_deadline_policy =
            rustx_transcript::tools::deadline::ToolExecutionDeadlinePolicy::new(cap, None);
    }
    policy.monotonic_clock = clock.clone();
    let arguments = bash.to_string();
    // A dynamically built SSE turn-one reply with the Bash call.
    let chunk = |delta: serde_json::Value, finish: serde_json::Value| {
        serde_json::json!({
            "id": "chatcmpl-bg",
            "object": "chat.completion.chunk",
            "created": 1,
            "model": "gpt-test",
            "choices": [{"index": 0, "delta": delta, "finish_reason": finish}],
        })
    };
    let turn_one_body = [
        chunk(
            serde_json::json!({"role": "assistant", "content": null, "tool_calls": [{
                "index": 0, "id": "call_bg", "type": "function",
                "function": {"name": "bash", "arguments": ""},
            }]}),
            serde_json::Value::Null,
        ),
        chunk(
            serde_json::json!({"tool_calls": [{
                "index": 0, "function": {"arguments": arguments},
            }]}),
            serde_json::Value::Null,
        ),
        chunk(serde_json::json!({}), serde_json::json!("tool_calls")),
    ]
    .into_iter()
    .map(|event| format!("data: {}\n", serde_json::to_string(&event).expect("sse")))
    .collect::<Vec<_>>()
    .join("\n")
        + "\ndata: [DONE]\n";
    let server = common::FixtureServer::start(move |attempt, _head| {
        if attempt == 0 {
            common::FixtureReply::body(200, "OK", "text/event-stream", turn_one_body.clone())
        } else {
            common::sse_fixture("openai_chat", "plain_text.sse")
        }
    })
    .await;
    let adapter: Arc<dyn rustx_host::adapter::ModelAdapter> = Arc::new(
        OpenAiChatCompletionsAdapter::new(OpenAiAdapterConfig::new("k", server.url("/v1"))),
    );
    let model = support::attempt_model(adapter, "background-model");
    let capability = common::capability_lease(fixture.registry.clone(), &fixture.runtime).await;
    let cancellation = AgentCancellation::new(CancellationReason::UserRequested);
    let context_runtime = rustx::context::ContextRuntime::for_attempt(
        Arc::new(rustx_host::tokens::DefaultTokenEstimator),
        Some(rustx::context::AgentStatusEngine::default()),
        &model,
        rustx_model::deadline::ModelTimeoutPolicy::default(),
        clock,
    )
    .expect("context runtime");
    let result = AgentExecution::new(
        AgentExecutionRequest {
            agent_id: AgentId::new("agent-issue86-bg"),
            conversation_id: fixture.runtime.conversation_id().clone(),
            attempt_id: AttemptId::new("attempt-background"),
            conversation: rustx_session::working_set::WorkingSet::from_messages(vec![
                MessageBlock::User(UserMessageBlock {
                    id: MessageId::new("msg-user-bg"),
                    content: vec![UserContentBlock::Text(TextBlock {
                        text: "run it in the background".to_owned(),
                    })],
                    source: UserSource::Human,
                    kind: rustx_transcript::message::types::InboundKind::Message,
                    timestamp: None,
                }),
            ])
            .expect("bootstrap conversation"),
            initial_turn_trigger: rustx::agent::InitialTurnTrigger::Continuation,
            model,
        },
        capability.into_lease(),
        &cancellation,
        policy,
        context_runtime,
        &fixture.runtime,
        support::full_access_lifecycle(),
    )
    .expect("conversation identity matches the tool runtime");
    let result = tokio::time::timeout(budget, result.run())
        .await
        .expect("Bash returns while the FIFO is blocked");
    assert!(
        matches!(result.outcome, AttemptOutcome::Completed { .. }),
        "the attempt completes while the background execution runs: {:?}",
        result.outcome
    );
    assert_eq!(server.attempt_count(), 2, "exactly two provider turns");

    let tool_result = result
        .messages()
        .iter()
        .find_map(|message| match message {
            MessageBlock::Tool(tool) => Some(tool.result.clone()),
            _ => None,
        })
        .expect("the Bash tool result");
    (tool_result, server.request_body(1))
}

#[cfg(unix)]
fn assert_background_launch_receipt<'a>(
    result: &'a rustx_transcript::tools::types::ToolExecutionResult,
    provider_request: &str,
) -> &'a serde_json::Value {
    let [rustx_transcript::tools::types::ToolResultContent::Json { value }] =
        result.content.as_slice()
    else {
        panic!("expected one JSON launch receipt");
    };
    assert!(value["job_id"].is_string());
    assert!(value["wall_time_seconds"].is_number());
    assert!(value["output"].is_string());
    assert!(value["truncated"].is_boolean());
    assert!(value.get("exit_code").is_none());
    assert!(std::path::Path::new(value["full_output_path"].as_str().unwrap()).is_absolute());
    let request: serde_json::Value = serde_json::from_str(provider_request).unwrap();
    let message = request["messages"]
        .as_array()
        .unwrap()
        .iter()
        .find(|message| message["role"] == "tool" && message["tool_call_id"] == "call_bg")
        .expect("the provider receives the launch receipt");
    let projected: serde_json::Value =
        serde_json::from_str(message["content"].as_str().unwrap()).unwrap();
    assert_eq!(&projected, value);
    let note = value["note"].as_str().unwrap();
    for expected in [
        "job_id",
        "job_output",
        "wait:true",
        "job_kill",
        "Do not restart the command or poll rapidly.",
    ] {
        assert!(note.contains(expected), "missing {expected:?} in {note}");
    }
    value
}

#[cfg(unix)]
#[tokio::test]
async fn hard_deadline_during_promotion_stops_the_private_shell() {
    use std::time::Duration;

    let fixture = fixture();
    let background = fixture.runtime.background();
    let first_poll = Arc::new(rustx::tools::background::test_sync::FirstPollGate::default());
    background.install_first_poll_hook(first_poll.clone());
    let gate = Arc::new(rustx_transcript::runtime::types::DurabilityGate::new());
    let hold = gate.enter_ownership_commit().unwrap();
    background.install_durability_gate(gate.clone());
    let adoption_wait = Arc::new(tokio::sync::Notify::new());
    background.notify_on_ownership_wait(adoption_wait.clone());
    let (command, _) = blocked_bash(&fixture);
    let clock = Arc::new(rustx_transcript::runtime::monotonic::ManualMonotonicClock::new());
    let run = run_agent_bash(
        &fixture,
        serde_json::json!({"command":command,"timeout_seconds":1,"run_in_background":false}),
        Some(Duration::from_millis(1_100)),
        clock.clone(),
    );
    tokio::pin!(run);
    tokio::select! {
        () = first_poll.wait_entered() => {},
        _ = &mut run => panic!("Bash returned before reaching its private runner"),
    }
    tokio::time::pause();
    tokio::time::advance(Duration::from_millis(500)).await;
    assert!(futures_util::poll!(&mut run).is_pending());
    assert!(futures_util::poll!(std::pin::pin!(adoption_wait.notified())).is_pending());
    assert_eq!(background.listing(false, 16).matched, 0);
    first_poll.resume();
    tokio::time::resume();
    tokio::select! {
        () = adoption_wait.notified() => {},
        _ = &mut run => panic!("Bash returned before promotion was attempted"),
    }
    assert_eq!(background.listing(false, 16).matched, 0);
    clock.advance(1_100);
    assert!(futures_util::poll!(&mut run).is_pending());
    drop(hold);
    let (result, request) = run.await;
    assert_eq!(result.status, ToolExecutionStatus::TimedOut);
    assert_eq!(background.listing(false, 16).matched, 0);
    assert!(!request.contains("foreground_timeout"));
}

#[cfg(unix)]
#[tokio::test]
async fn bash_refuses_a_goal_claim_before_process_start() {
    let fixture = fixture();
    let registry = fixture.runtime.background();
    let marker = fixture.runtime.workspace().root().join("started");
    let (entered, entrance) = tokio::sync::oneshot::channel();
    let (release, released) = std::sync::mpsc::channel();
    let claiming = registry.clone();
    let goal = tokio::task::spawn_blocking(move || {
        claiming.with_goal_idle(|| {
            entered.send(()).unwrap();
            let _ = released.recv();
        })
    });
    entrance.await.unwrap();
    let mut invocation = support::domain_controls::background_invocation("bash");
    invocation.arguments = serde_json::json!({"command":"touch started"});
    let cancellation = execution_cancellation();
    assert!(matches!(
        registry
            .prepare_native_bash(
                &invocation,
                rustx::tools::environment::ToolEnvironment::new(),
                &cancellation
            )
            .await,
        Err(rustx::tools::background::BackgroundDispatchError::GoalAdmissionInProgress)
    ));
    assert_eq!(registry.job_list().unwrap().jobs.len(), 0);
    assert!(!marker.exists());
    release.send(()).unwrap();
    assert_eq!(goal.await.unwrap(), Some(()));
}

#[cfg(unix)]
#[tokio::test]
async fn bash_preserves_background_only_policy_for_an_omitted_or_false_flag() {
    use rustx_transcript::tools::types::{ToolExecutionPolicy, ToolInvocationPolicy};

    for flag in [None, Some(false)] {
        let fixture = fixture_with_policies(NativeToolPolicies {
            bash: ToolInvocationPolicy::new(ToolExecutionPolicy::BackgroundOnly),
            ..NativeToolPolicies::default()
        });
        let (command, _) = blocked_bash(&fixture);
        let mut bash = serde_json::json!({"command":command});
        if let Some(flag) = flag {
            bash["run_in_background"] = serde_json::json!(flag);
        }
        let (result, request) = run_agent_bash(
            &fixture,
            bash,
            Some(std::time::Duration::from_secs(10)),
            support::default_monotonic_clock(),
        )
        .await;
        let receipt = assert_background_launch_receipt(&result, &request);
        assert_eq!(receipt["background_reason"], "requested");
        let id = serde_json::from_value(receipt["job_id"].clone()).unwrap();
        let background = fixture.runtime.background();
        background.job_kill(id, None).await.unwrap();
    }
}

#[cfg(unix)]
#[tokio::test]
async fn bash_without_timeout_keeps_the_default_soft_wait() {
    let fixture = fixture();
    let first_poll = Arc::new(rustx::tools::background::test_sync::FirstPollGate::default());
    fixture
        .runtime
        .background()
        .install_first_poll_hook(first_poll.clone());
    let clock = Arc::new(rustx_transcript::runtime::monotonic::ManualMonotonicClock::new());
    let run = run_agent_bash(
        &fixture,
        serde_json::json!({"command":"printf foreground", "run_in_background":false}),
        None,
        clock.clone(),
    );
    tokio::pin!(run);
    tokio::select! {
        () = first_poll.wait_entered() => {},
        _ = &mut run => panic!("Bash returned before reaching its private runner"),
    }
    clock.advance(101);
    assert!(futures_util::poll!(&mut run).is_pending());
    first_poll.resume();
    let (result, _) = run.await;
    let [rustx_transcript::tools::types::ToolResultContent::Json { value }] =
        result.content.as_slice()
    else {
        panic!("expected a foreground Bash result");
    };
    assert_eq!(value["output"], "foreground");
    assert_eq!(value["exit_code"], 0);
    assert_eq!(fixture.runtime.background().listing(false, 16).matched, 0);
}

#[cfg(unix)]
#[tokio::test]
async fn direct_bash_promotes_after_a_soft_wait_without_a_host_cap() {
    use std::time::Duration;

    let fixture = fixture();
    let background = fixture.runtime.background();
    let first_poll = Arc::new(rustx::tools::background::test_sync::FirstPollGate::default());
    background.install_first_poll_hook(first_poll.clone());
    let (command, _) = blocked_bash(&fixture);
    let run = run_agent_bash(
        &fixture,
        serde_json::json!({"command":command,"timeout_seconds":1,"run_in_background":false}),
        None,
        support::default_monotonic_clock(),
    );
    tokio::pin!(run);
    tokio::select! {
        () = first_poll.wait_entered() => {},
        _ = &mut run => panic!("Bash returned before reaching its private runner"),
    }
    tokio::time::pause();
    tokio::time::advance(Duration::from_millis(900)).await;
    assert!(futures_util::poll!(&mut run).is_pending());
    assert_eq!(background.listing(false, 16).matched, 0);
    first_poll.resume();
    tokio::time::resume();
    let (result, second_request) = run.await;
    let accepted = assert_background_launch_receipt(&result, &second_request);
    assert_eq!(accepted["background_reason"], "foreground_timeout");
    assert_eq!(accepted["status"], "running");
    let jobs = background.active_snapshot();
    assert_eq!(jobs.len(), 1);
    let id = &jobs[0].execution_id;
    assert_eq!(accepted["job_id"], jobs[0].job_id.to_string());
    assert!(background.cancel(id).is_some());
    tokio::time::timeout(
        std::time::Duration::from_secs(10),
        background.wait_until_terminal(id),
    )
    .await
    .expect("the promoted job settles on cancellation")
    .expect("the conversation owns the promoted job");
}

#[cfg(unix)]
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn promoted_bash_keeps_the_same_log_until_natural_completion() {
    use std::io::Write as _;

    let fixture = fixture();
    let (result, provider_request, fifo) = launch_blocked_bash(&fixture, false).await;
    let accepted = assert_background_launch_receipt(&result, &provider_request);
    assert_eq!(accepted["background_reason"], "foreground_timeout");
    let background = fixture.runtime.background();
    let jobs = background.active_snapshot();
    assert_eq!(jobs.len(), 1);
    let id = &jobs[0].execution_id;
    assert_eq!(accepted["job_id"], jobs[0].job_id.to_string());

    let mut release = std::fs::OpenOptions::new()
        .read(true)
        .write(true)
        .open(fifo)
        .unwrap();
    release.write_all(b"go\n").unwrap();
    let terminal = tokio::time::timeout(
        std::time::Duration::from_secs(10),
        background.wait_until_terminal(id),
    )
    .await
    .expect("the released job settles")
    .expect("the conversation owns the promoted job");
    assert_eq!(
        terminal.state,
        rustx_transcript::tools::background::BackgroundLifecycle::Succeeded
    );
    let path = accepted["full_output_path"].as_str().unwrap();
    assert_eq!(
        fixture.read_output(path, 1, 3).await.text,
        "turn-marker-A\nturn-marker-B\n"
    );
}

#[cfg(unix)]
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn the_background_live_output_path_reaches_the_provider_before_completion() {
    let fixture = fixture();
    let (result, second_request, fifo) = launch_blocked_bash(&fixture, true).await;
    let accepted = assert_background_launch_receipt(&result, &second_request);
    assert_eq!(accepted["background_reason"], "requested");
    assert_eq!(accepted["status"], "starting");
    let output_path = accepted["full_output_path"]
        .as_str()
        .expect("the accepted result advertises the live-output locator")
        .to_owned();
    assert!(std::path::Path::new(&output_path).is_absolute());
    let job = &fixture.runtime.background().all_snapshots()[0];
    assert_eq!(accepted["job_id"], job.job_id.to_string());
    let execution_id = job.execution_id.clone();
    assert!(std::path::Path::new(&output_path).is_file());
    let running = fixture
        .runtime
        .background()
        .snapshot(&execution_id)
        .expect("snapshot");
    assert!(
        running.state.is_active(),
        "the execution is still running: {:?}",
        running.state
    );

    // The FIFO keeps the command alive while the Client capture catches up.
    tokio::time::timeout(std::time::Duration::from_secs(10), async {
        loop {
            let page = fixture.read_output(&output_path, 1, 2).await;
            if !page.text.is_empty() {
                assert_eq!(page.text, "turn-marker-A\n");
                break;
            }
            tokio::task::yield_now().await;
        }
    })
    .await
    .expect("initial output becomes readable before FIFO release");

    // Release the barrier; the terminal runtime message references the
    // EXACT same path as the complete output.
    let fifo_path = fifo.clone();
    tokio::task::spawn_blocking(move || std::fs::write(fifo_path, "go\n"))
        .await
        .expect("fifo writer")
        .expect("release the barrier");
    let terminal = tokio::time::timeout(
        std::time::Duration::from_mins(2),
        fixture
            .runtime
            .background()
            .wait_until_terminal(&execution_id),
    )
    .await
    .expect("the execution settles (liveness guard)")
    .expect("terminal snapshot");
    assert_eq!(
        terminal.state,
        rustx_transcript::tools::background::BackgroundLifecycle::Succeeded
    );
    let batch = fixture
        .runtime
        .mailbox()
        .select_pending_batch()
        .expect("select")
        .expect("one pending terminal batch");
    let terminal_message = &batch.items[0].message;
    let terminal_text = match &terminal_message.content[..] {
        [UserContentBlock::Text(text)] => text.text.clone(),
        blocks => panic!("the terminal inbound is text-only: {blocks:?}"),
    };
    assert!(
        terminal_text.ends_with("Output:\nturn-marker-A\nturn-marker-B\n"),
        "{terminal_text}"
    );
    assert_eq!(
        fixture.read_output(&output_path, 1, 3).await.text,
        "turn-marker-A\nturn-marker-B\n",
        "the Session returns the complete settled output"
    );
}

/// The safety check is not weakened: a genuine canonical
/// `UserContentBlock::File` in the conversation is still rejected by local
/// content-modality validation for a text-only effective invocation, and
/// the provider never sees a request.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_genuine_file_block_is_still_rejected_locally_for_a_text_only_model() {
    let fixture = fixture();
    let server = common::FixtureServer::start(|_attempt, _head| {
        common::sse_fixture("openai_chat", "plain_text.sse")
    })
    .await;
    let adapter: Arc<dyn rustx_host::adapter::ModelAdapter> = Arc::new(
        OpenAiChatCompletionsAdapter::new(OpenAiAdapterConfig::new("k", server.url("/v1"))),
    );
    let model = support::attempt_model(adapter, "spill-model");
    let capability = common::capability_lease(fixture.registry.clone(), &fixture.runtime).await;
    let cancellation = AgentCancellation::new(CancellationReason::UserRequested);
    let context_runtime = rustx::context::ContextRuntime::for_attempt(
        Arc::new(rustx_host::tokens::DefaultTokenEstimator),
        Some(rustx::context::AgentStatusEngine::default()),
        &model,
        rustx_model::deadline::ModelTimeoutPolicy::default(),
        support::default_monotonic_clock(),
    )
    .expect("context runtime");
    let result = AgentExecution::new(
        AgentExecutionRequest {
            agent_id: AgentId::new("agent-issue86"),
            conversation_id: fixture.runtime.conversation_id().clone(),
            attempt_id: AttemptId::new("attempt-genuine-file"),
            conversation: rustx_session::working_set::WorkingSet::from_messages(vec![
                MessageBlock::User(UserMessageBlock {
                    id: MessageId::new("msg-user-file"),
                    content: vec![
                        UserContentBlock::Text(TextBlock {
                            text: "summarize the report".to_owned(),
                        }),
                        UserContentBlock::File(rustx_transcript::message::content::FileReference {
                            artifact_id: ArtifactId::new("artifact-report"),
                            name: Some("report.pdf".to_owned()),
                            mime_type: Some("application/pdf".to_owned()),
                            description: None,
                        }),
                    ],
                    source: UserSource::Human,
                    kind: rustx_transcript::message::types::InboundKind::Message,
                    timestamp: None,
                }),
            ])
            .expect("bootstrap conversation"),
            initial_turn_trigger: rustx::agent::InitialTurnTrigger::Continuation,
            model,
        },
        capability.into_lease(),
        &cancellation,
        support::default_execution_policy(),
        context_runtime,
        &fixture.runtime,
        support::full_access_lifecycle(),
    )
    .expect("conversation identity matches the tool runtime")
    .run()
    .await;

    assert!(
        matches!(result.outcome, AttemptOutcome::Failed { .. }),
        "a genuine File block against text-only capabilities fails locally: {:?}",
        result.outcome
    );
    assert_eq!(
        server.attempt_count(),
        0,
        "the provider receives zero requests"
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn genuine_artifacts_still_publish_as_file_blocks_in_the_terminal_inbound() {
    struct ArtifactExecutor;
    impl ToolExecutor for ArtifactExecutor {
        fn start<'a>(
            &'a self,
            _invocation: ToolInvocation,
            context: rustx::tools::executor::ToolExecutionContext<'a>,
        ) -> rustx_host::tools::ToolExecutionHandle<'a> {
            rustx_host::tools::ToolExecutionHandle::settled_by_operation(
                Box::pin(async move {
                    ToolExecutionResult {
                        todo_effects: Vec::new(),
                        deliveries: Vec::new(),
                        status: ToolExecutionStatus::Success,
                        content: Vec::new(),
                        duration_ms: 0,
                        exit_code: None,
                        artifacts: vec![rustx_transcript::message::content::FileReference {
                            artifact_id: ArtifactId::new("artifact-report"),
                            name: Some("report.pdf".to_owned()),
                            mime_type: Some("application/pdf".to_owned()),
                            description: None,
                        }],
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

    let fixture = fixture();
    let invocation = ToolInvocation {
        id: rustx_transcript::tools::types::ToolInvocationId::Agent {
            call_id: ToolCallId::new("call-artifact"),
        },
        tool_id: ToolId::new("tool-artifact"),
        tool_name: "artifact".to_owned(),
        mode: ToolInvocationMode::Background,
        arguments: serde_json::json!({}),
    };
    let executor: Arc<dyn ToolExecutor> = Arc::new(ArtifactExecutor);
    let prepared = fixture
        .runtime
        .background()
        .prepare_dispatch(
            &invocation,
            &executor,
            rustx::tools::environment::ToolEnvironment::new(),
        )
        .expect("dispatch prepared");
    let committed = fixture
        .runtime
        .background()
        .commit_dispatch(prepared, &CancellationSignal::new())
        .expect("dispatch committed");
    let rustx::tools::background::BackgroundDispatchOutcome::Accepted { execution_id, .. } =
        committed
    else {
        panic!("the dispatch is accepted");
    };
    fixture
        .runtime
        .background()
        .wait_until_terminal(&execution_id)
        .await
        .expect("the execution settles");

    let message = terminal_message(&fixture);
    assert!(
        message.content.iter().any(|block| matches!(
            block,
            UserContentBlock::File(reference)
                if reference.artifact_id.as_str() == "artifact-report"
        )),
        "a genuine semantic artifact still publishes as a File block"
    );
}

#[cfg(unix)]
#[tokio::test]
async fn an_inline_foreground_result_never_allocates_a_session_artifact() {
    let limit = rustx_execution_protocol::process::BASH_PREVIEW_BYTES;
    for (command, expected) in [
        (":".to_owned(), String::new()),
        (
            format!("printf '%0{}d' 0", limit - 1),
            "0".repeat(limit - 1),
        ),
        (format!("printf '%0{limit}d' 0"), "0".repeat(limit)),
        (
            "awk 'BEGIN {for(i=0;i<2001;i++) print 1}'".into(),
            "1\n".repeat(2001),
        ),
    ] {
        let fixture = fixture();
        let (result, _) = run_agent_bash(
            &fixture,
            serde_json::json!({"command": format!("{command}; exit 7"), "run_in_background": false}),
            None,
            support::default_monotonic_clock(),
        ).await;
        assert_eq!(result.exit_code, Some(7));
        let [rustx_transcript::tools::types::ToolResultContent::Json { value }] =
            result.content.as_slice()
        else {
            panic!("expected a complete inline command result");
        };
        assert_eq!(value["output"], expected);
        assert_eq!(value["truncated"], false);
        assert!(value.get("full_output_path").is_none());
        assert!(result.managed_output.is_none());
        assert!(
            std::fs::read_dir(fixture.runtime.artifacts().root())
                .unwrap()
                .next()
                .is_none()
        );
    }
}

#[cfg(target_os = "linux")]
#[tokio::test]
#[ignore = "manual execution output measurement"]
async fn measure_bash_capture_publication() {
    let size: usize = std::env::var("RUSTX_CAPTURE_BYTES")
        .expect("capture size")
        .parse()
        .unwrap();
    verify_capture_publication(size).await;
}

#[cfg(target_os = "linux")]
#[tokio::test]
async fn the_first_byte_past_the_preview_keeps_the_full_original() {
    verify_capture_publication(rustx_execution_protocol::process::BASH_PREVIEW_BYTES + 1).await;
}

#[cfg(target_os = "linux")]
async fn verify_capture_publication(size: usize) {
    use std::io::Read as _;
    use std::time::Instant;

    let fixture = fixture();
    let command = format!("head -c {size} /dev/zero | tr '\\000' x");
    let before = Instant::now();
    let (result, _) = run_bash_with_budget(
        &fixture,
        serde_json::json!({"command": command, "timeout_seconds": 3600, "run_in_background": false}),
        None,
        support::default_monotonic_clock(),
        std::time::Duration::from_secs(600),
    )
    .await;
    let elapsed = before.elapsed().as_micros();
    let value = result
        .content
        .iter()
        .find_map(|block| match block {
            rustx_transcript::tools::types::ToolResultContent::Json { value } => Some(value),
            _ => None,
        })
        .unwrap_or_else(|| panic!("expected Bash result: {result:?}"));
    assert_eq!(value["exit_code"], 0);
    let text = value["output"].as_str().expect("command preview");
    let files = std::fs::read_dir(fixture.runtime.artifacts().root())
        .unwrap()
        .flatten()
        .filter(|entry| entry.file_type().unwrap().is_file())
        .count();
    let truncated = size > rustx_execution_protocol::process::BASH_PREVIEW_BYTES;
    assert_eq!(value["truncated"], truncated);
    eprintln!(
        "capture_measurement {}",
        serde_json::json!({"bytes":size,"elapsed_us":elapsed,"artifact_files":files,"preview_bytes":text.len(),"truncated":truncated})
    );
    if truncated {
        let Some(rustx_transcript::tools::types::ManagedOutputContinuation::Complete { locator }) =
            result.managed_output.as_deref()
        else {
            panic!(
                "missing continuation for {size} bytes: {:?}",
                result.managed_output
            )
        };
        if std::env::var_os("RUSTX_CAPTURE_REUSE").is_some() {
            use sha2::{Digest as _, Sha256};

            let mut digest = Sha256::new();
            let block = vec![b'x'; 64 * 1024];
            for offset in (0..size).step_by(block.len()) {
                digest.update(&block[..block.len().min(size - offset)]);
            }
            let mut observed = 0;
            let id = rustx::tools::capture::read_existing(
                fixture.runtime.artifacts(),
                locator,
                size as u64,
                digest.finalize().into(),
                true,
                |bytes| {
                    assert!(bytes.iter().all(|byte| *byte == b'x'));
                    observed += bytes.len();
                    Ok(())
                },
            )
            .unwrap();
            assert!(id.is_some());
            assert_eq!(observed, size);
            eprintln!("receipt_measurement {observed}");
        }
        let mut reader = rustx::tools::capture::open(
            fixture.runtime.artifacts(),
            locator,
            &execution_cancellation(),
        )
        .await
        .unwrap()
        .unwrap();
        assert!(reader.complete);
        let mut received = 0;
        let mut bytes = vec![0; 64 * 1024];
        loop {
            let n = reader.read(&mut bytes).unwrap();
            if n == 0 {
                break;
            }
            assert!(bytes[..n].iter().all(|&b| b == b'x'));
            received += n;
        }
        assert_eq!(received, size);
    } else {
        assert_eq!(text, "x".repeat(size));
        assert!(result.managed_output.is_none());
    }
}
