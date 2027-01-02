use super::record::bound_record;
use super::*;
use rustx_session::Session;
use rustx_transcript::context::assembly::ContextGeneration;

use crate::observation::trace::bounds::{
    TRACE_DETAIL_TEXT_BYTES, TRACE_PREVIEW_BYTES, TRACE_SUMMARY_CONTEXT,
    TRACE_SUMMARY_CONTEXT_BYTES, TraceText,
};
use crate::observation::trace::generation::generation_metrics;
use crate::runtime::identity::{
    ArtifactId, AttemptId, CapabilityRevision, CertifiedExtensionIdentity, ConversationId, EventId,
    MessageId, RequestId, ToolCallId, ToolId, TurnId,
};
use chrono::{DateTime, TimeZone, Utc};
use rustx_events::types::RuntimeEvent as E;
use rustx_model::error::{ModelError, ModelErrorKind, ModelRetryDisposition};
use rustx_model::generation_evidence::GenerationEvidence;
use rustx_model::types::ModelUsage;
use rustx_transcript::message::content::TextBlock;
use rustx_transcript::message::types::{
    AssistantContentBlock, AssistantMessageBlock, ContentBlockIndex, ContextKind, InboundKind,
    MessageBlock, ToolCallOccurrenceRef, ToolMessageBlock, UserContentBlock, UserMessageBlock,
    UserSource,
};
use rustx_transcript::model::finish::ModelFinishReason;
use rustx_transcript::tools::types::{
    ModelToolDefinition, ToolCall, ToolExecutionResult, ToolExecutionStatus, ToolResultContent,
};
use {
    crate::model::RequestSnapshot,
    rustx_declarations::model::protocol::ModelProtocol,
    rustx_model::capabilities::{ModelCapabilities, ModelCompat},
    rustx_model::snapshot::RequestIdentity,
};
use {
    rustx_declarations::model::request_params::RequestParams,
    rustx_model::invocation_config::ModelInvocationConfig,
};

const PROVIDER_CREDENTIAL: &str = "sk-live-provider-credential";
const MCP_CREDENTIAL: &str = "mcp-server-bearer-credential";
const EXECUTOR_ENVIRONMENT: &str = "EXECUTOR_SECRET_ENVIRONMENT_VALUE";
const PROVIDER_CONTINUATION: &str = "opaque-provider-continuation-state";
const MANAGED_OUTPUT_LOCATOR: &str = "/var/rustx/managed-output/private-store";

const SYSTEM_PROMPT: &str = "You are the historical rustX agent under inspection.";
const TOOL_DESCRIPTION: &str = "Run one non-interactive command inside the workspace.";

fn timestamp(seconds: i64) -> DateTime<Utc> {
    Utc.timestamp_opt(1_700_000_000 + seconds, 0).unwrap()
}

fn store(id: &str) -> Session {
    let store = Session::in_memory(ConversationId::new(id)).unwrap();
    store.initialize(&[]).unwrap();
    store
}

fn event(store: &rustx_session::Session, kind: E, seconds: i64) -> RuntimeEventEnvelope {
    RuntimeEventEnvelope {
        tool_occurrence: None,
        observation: None,
        event_id: EventId::new(format!(
            "event-{}",
            store.presentation_frontier().unwrap() + 1
        )),
        sequence: 0,
        conversation_id: store.conversation_id().clone(),
        attempt_id: Some(AttemptId::new("attempt-a")),
        turn_id: Some(TurnId::new("1")),
        timestamp: timestamp(seconds),
        event: kind,
    }
}

fn append(store: &rustx_session::Session, kind: E, seconds: i64) {
    let envelope = event(store, kind, seconds);
    if matches!(envelope.event, E::BackgroundExecutionCommitted { .. }) {
        rustx_session::Session::append_background_ownership(
            store,
            Box::new(move |job| {
                let mut envelope = envelope;
                if let E::BackgroundExecutionCommitted { job_id, .. } = &mut envelope.event {
                    *job_id = job;
                }
                envelope
            }),
        )
        .unwrap();
        return;
    }
    match &envelope.event {
        E::BackgroundTerminalPublished {
            message_id,
            execution_id,
            ..
        } => {
            store
                .accept_inbound_with_event(
                    rustx_session::InboundDraft {
                        message_id: Some(message_id.clone()),
                        source: rustx_transcript::message::types::UserSource::Runtime,
                        kind: rustx_transcript::message::types::InboundKind::Message,
                        content: vec![UserContentBlock::Text(TextBlock {
                            text: "settled".into(),
                        })],
                        timestamp: timestamp(seconds),
                        correlation: Some(format!("background:{execution_id}")),
                    },
                    envelope,
                    None,
                )
                .unwrap();
        }
        E::WorkflowStarted { workflow_id, .. } => {
            let snapshot =
                crate::runtime::workflow::snapshot::test_run_snapshot(workflow_id.clone());
            store.publish_workflow_start(envelope, &snapshot).unwrap();
        }
        _ => {
            store.append_fixture_event(envelope).unwrap();
        }
    }
}

fn append_in_step(store: &rustx_session::Session, kind: E, seconds: i64, turn: &str) {
    let mut envelope = event(store, kind, seconds);
    envelope.turn_id = Some(TurnId::new(turn));
    store.append_fixture_event(envelope).unwrap();
}

fn start(store: &rustx_session::Session) {
    append(
        store,
        E::AttemptStarted {
            attempt_id: AttemptId::new("attempt-a"),
        },
        0,
    );
    append(store, E::TurnStarted, 1);
}

fn request(store: &rustx_session::Session, retry: u32) -> RequestSnapshot {
    request_with_tools(store, retry, None)
}

fn request_with_tools(
    store: &rustx_session::Session,
    retry: u32,
    tools: Option<Vec<ModelToolDefinition>>,
) -> RequestSnapshot {
    request_with_identity(
        store,
        retry,
        tools,
        RequestIdentity {
            attempt_id: AttemptId::new("attempt-a"),
            turn: TurnId::new("1"),
            retry_number: retry,
        },
    )
}

fn request_with_identity(
    store: &rustx_session::Session,
    retry: u32,
    tools: Option<Vec<ModelToolDefinition>>,
    identity: RequestIdentity,
) -> RequestSnapshot {
    commit_request(store, prepared_request(store, retry, tools, identity), &[])
}

fn prepared_request(
    store: &rustx_session::Session,
    retry: u32,
    tools: Option<Vec<ModelToolDefinition>>,
    identity: RequestIdentity,
) -> RequestSnapshot {
    let mut snapshot = RequestSnapshot::new(
        rustx_declarations::runtime::permission::mode::ExecutionPermissionMode::FullAccess,
        identity,
        rustx_model::context::resources::LedgerFrontier(
            (store.load_head().unwrap().revision).get(),
        ),
        SYSTEM_PROMPT.to_owned(),
        vec![],
        crate::runtime::RuntimeResourceRevision::new(1),
        ModelInvocationConfig {
            replay_binding: Some("test-binding".into()),
            model: format!("historical-model-{retry}"),
            protocol: ModelProtocol::OpenAiChatCompletions,
            max_output_tokens: 100,
            request_params: RequestParams::from_iter([
                ("temperature".into(), serde_json::json!(0.25)),
                ("api_key".into(), serde_json::json!(PROVIDER_CREDENTIAL)),
                (
                    "authorization".into(),
                    serde_json::json!(format!("Bearer {MCP_CREDENTIAL}")),
                ),
                (
                    "executor_env".into(),
                    serde_json::json!(EXECUTOR_ENVIRONMENT),
                ),
            ]),
            capabilities: ModelCapabilities::text_only(),
            compat: ModelCompat::default(),
        },
        4096,
        None,
        vec![ModelToolDefinition {
            id: ToolId::new("tool-bash"),
            name: "bash".into(),
            description: TOOL_DESCRIPTION.to_owned(),
            input_schema: serde_json::json!({
                "type": "object",
                "properties": { "command": { "type": "string" } },
            })
            .into(),
        }],
        CapabilityRevision::new(1),
        ContextGeneration {
            id: 1,
            contributors: vec![],
        },
        None,
        vec![],
    );
    if let Some(tools) = tools {
        snapshot.tool_definitions = tools;
    }
    snapshot
}

fn commit_request(
    store: &rustx_session::Session,
    snapshot: RequestSnapshot,
    context: &[MessageBlock],
) -> RequestSnapshot {
    commit_with_images(store, snapshot, context, |_| {
        let mut bytes = Vec::new();
        png::Encoder::new(&mut bytes, 1, 1)
            .write_header()
            .unwrap()
            .write_image_data(&[0])
            .unwrap();
        rustx_model::images::FrozenImage::new(bytes).unwrap()
    })
}

fn commit_with_images(
    store: &rustx_session::Session,
    mut snapshot: RequestSnapshot,
    context: &[MessageBlock],
    image: impl Fn(&ArtifactId) -> rustx_model::images::FrozenImage,
) -> RequestSnapshot {
    let canonical = store.projected_history().unwrap();
    snapshot.history_cut = canonical.cut;
    let canonical = canonical.messages;
    let messages = rustx_model::input::assemble_model_input(
        &canonical,
        context,
        snapshot.unresolved_output_carryover.as_ref(),
        snapshot.unresolved_output_carryover_anchor.as_ref(),
    )
    .unwrap();
    let mut images = rustx_model::images::ResolvedImages::new();
    for id in messages.iter().flat_map(rustx_model::images::image_ids) {
        snapshot
            .invocation
            .capabilities
            .input_modalities
            .insert(rustx_model::capabilities::Modality::Image);
        images.insert(id.clone(), image(id));
    }
    snapshot
        .freeze_input(
            store.conversation_id(),
            &rustx_model::types::ModelRequest {
                prompt_fallback_authorization:
                    rustx_model::types::PromptFallbackAuthorization::default(),
                response_schema: None,
                response_byte_limit: None,
                continuation_source: snapshot.continuation_source.clone(),
                images,
                invocation: snapshot.invocation.clone(),
                messages: messages.into(),
                tools: snapshot.tool_definitions.clone(),
                effective_system_prompt: snapshot.effective_system_prompt.clone(),
                continuation: snapshot.continuation.clone(),
            },
        )
        .unwrap();
    store
        .commit_model_turn_start(
            context,
            &snapshot,
            timestamp(2 + i64::from(snapshot.identity.retry_number) * 2),
        )
        .unwrap();
    snapshot
}

fn request_with_private_continuation(store: &rustx_session::Session) -> RequestSnapshot {
    let mut prepared = prepared_request(
        store,
        0,
        None,
        RequestIdentity {
            attempt_id: AttemptId::new("attempt-a"),
            turn: TurnId::new("1"),
            retry_number: 0,
        },
    );
    prepared.invocation.protocol = ModelProtocol::AnthropicMessages;
    let prior = commit_request(store, prepared, &[]);
    completion(store, &prior, None, None, 2);
    let native = rustx_transcript::runtime::continuation::ProviderContinuationState::Anthropic(
        rustx_transcript::runtime::continuation::AnthropicContinuation {
            opaque: serde_json::json!({"type":"thinking", "thinking":"retained native thinking", "signature":PROVIDER_CONTINUATION}).into(),
        },
    );
    let output = MessageBlock::Assistant(AssistantMessageBlock {
        aborted: false,
        id: prior.provisional_message_id.clone(),
        content: vec![AssistantContentBlock::Reasoning(
            rustx_transcript::message::types::ReasoningBlock {
                origin: None,
                text: None,
                provider_state: Some(native.clone()),
            },
        )],
    });
    store
        .append_canonical_with_event(
            &output,
            event(
                store,
                E::AssistantMessageCommitted {
                    aborted: false,
                    message_id: output.id().clone(),
                },
                3,
            ),
        )
        .unwrap();
    append_in_step(store, E::TurnStarted, 3, "2");
    let mut next = prepared_request(
        store,
        1,
        None,
        RequestIdentity {
            turn: TurnId::new("2"),
            ..prior.identity.clone()
        },
    );
    next.invocation.protocol = ModelProtocol::AnthropicMessages;
    next.continuation = Some(native);
    next.continuation_source = Some(
        rustx_model::accepted::AcceptedOutputContinuationSource::from_accepted_output(
            prior.request_id,
            store.conversation_id(),
            rustx_model::selected_input::SelectedModelInput::default().semantic_fingerprint(),
            &output,
        )
        .unwrap(),
    );
    commit_request(store, next, &[])
}

fn schedule_retry(store: &rustx_session::Session, failed: &RequestSnapshot) {
    store
        .advance_turn(
            &failed.identity.attempt_id,
            1,
            rustx_session::TurnStep::Retry {
                failed_request_id: failed.request_id.clone(),
                retry_number: failed.identity.retry_number + 1,
                retry_delay_ms: Some(0),
                recovery: rustx_events::types::ModelRetryRecovery::TransientBackoff,
                retry_index: failed.identity.retry_number + 1,
                retry_max: 40,
            },
        )
        .unwrap();
}

fn failure(store: &rustx_session::Session, request: &RequestSnapshot, kind: ModelErrorKind) {
    append_in_step(
        store,
        E::ModelRequestFailed {
            owner: rustx_model::snapshot::ModelRequestOwner::Agent {
                identity: request.identity.clone(),
            },
            request_id: request.request_id.clone(),
            usage: None,
            error: ModelError {
                kind,
                message: "the provider rejected the request".into(),
                retry_disposition: ModelRetryDisposition::Transient,
                retry_after_ms: None,
                provider_code: None,
                context_overflow: None,
                malformed_tool_proposal: None,
                timeout_phase: None,
                generation: None,
            },
            generation: None,
        },
        3 + i64::from(request.identity.retry_number) * 2,
        request.identity.turn.as_str(),
    );
}

fn completion(
    store: &rustx_session::Session,
    request: &RequestSnapshot,
    usage: Option<ModelUsage>,
    generation: Option<GenerationEvidence>,
    seconds: i64,
) {
    let mut completed = event(
        store,
        E::ModelRequestCompleted {
            owner: rustx_model::snapshot::ModelRequestOwner::Agent {
                identity: request.identity.clone(),
            },
            request_id: request.request_id.clone(),
            finish_reason: ModelFinishReason::Stop,
            usage,
            generation,
        },
        seconds,
    );
    completed.attempt_id = Some(request.identity.attempt_id.clone());
    completed.turn_id = Some(request.identity.turn.clone());
    store.append_fixture_event(completed).unwrap();
}

fn page(store: &rustx_session::Session) -> TracePage {
    TraceProjection::new(store)
        .unwrap()
        .page(None, TRACE_PAGE_LIMIT)
        .unwrap()
}

fn detail_of(store: &rustx_session::Session, id: &str) -> TraceDetail {
    TraceProjection::new(store)
        .unwrap()
        .detail(id)
        .unwrap()
        .expect("detail for a loaded record")
}

fn record_of(page: &TracePage, kind: TraceKind) -> &TraceRecord {
    page.records
        .iter()
        .find(|record| record.kind == kind)
        .unwrap_or_else(|| panic!("a {kind:?} record"))
}

fn request_record_of<'a>(page: &'a TracePage, snapshot: &RequestSnapshot) -> &'a TraceRecord {
    page.records
        .iter()
        .find(|record| {
            record
                .request
                .as_ref()
                .is_some_and(|request| request.request_id.as_ref() == Some(&snapshot.request_id))
        })
        .expect("the exact actual request record")
}

fn propose_tool_call(
    store: &rustx_session::Session,
    message_id: &str,
    call: &ToolCall,
    seconds: i64,
) {
    store
        .append_canonical_with_event(
            &MessageBlock::Assistant(AssistantMessageBlock {
                aborted: false,
                id: MessageId::new(message_id),
                content: vec![AssistantContentBlock::ToolCall(call.clone())],
            }),
            event(
                store,
                E::AssistantMessageCommitted {
                    aborted: false,
                    message_id: MessageId::new(message_id),
                },
                seconds,
            ),
        )
        .unwrap();
}

fn settle_tool_call(
    store: &rustx_session::Session,
    owner: &str,
    message_id: &str,
    call: &ToolCall,
    result: ToolExecutionResult,
    seconds: i64,
) {
    store
        .append_canonical_with_event(
            &MessageBlock::Tool(ToolMessageBlock {
                id: MessageId::new(message_id),
                occurrence: ToolCallOccurrenceRef::new(
                    MessageId::new(owner),
                    ContentBlockIndex::new(0),
                ),
                tool_call_id: call.id.clone(),
                tool_id: call.tool_id.clone(),
                result: result.into(),
            }),
            event(
                store,
                E::ToolMessageCommitted {
                    message_id: MessageId::new(message_id),
                    tool_call_id: call.id.clone(),
                },
                seconds,
            ),
        )
        .unwrap();
}

fn bash_call(call_id: &str) -> ToolCall {
    ToolCall {
        id: ToolCallId::new(call_id),
        tool_id: ToolId::new("tool-bash"),
        name: "bash".into(),
        arguments: serde_json::json!({ "command": "ls -la\necho done", "timeout_seconds": 30 }),
        arguments_error: None,
    }
}

fn code_mode_read_child(
    child_sequence: u32,
    fact: rustx_transcript::tools::invocation::NativeInvocationFact,
) -> E {
    use rustx_transcript::tools::types::ToolInvocationId;
    E::NativeToolInvocation {
        invocation_id: ToolInvocationId::Programmatic {
            attempt_id: AttemptId::new("attempt-a"),
            parent: ToolCallOccurrenceRef::new(
                MessageId::new("program"),
                ContentBlockIndex::new(0),
            ),
            child_sequence,
        },
        tool_id: ToolId::new("tool-read"),
        fact,
    }
}

fn prepared_code_mode_read() -> (Session, String) {
    use rustx_transcript::tools::invocation::NativeInvocationFact;
    let store = store("conv_829cdfa7-11c2-7c14-9270-fff65910f499");
    start(&store);
    let call = ToolCall {
        id: ToolCallId::new("parent"),
        tool_id: ToolId::new(rustx_transcript::tools::types::CODE_MODE_TOOL_ID),
        name: "codemode".into(),
        arguments: serde_json::json!({"code": "await tools.read({path:'large'})"}),
        arguments_error: None,
    };
    propose_tool_call(&store, "program", &call, 2);
    append(
        &store,
        E::ToolExecutionStarted {
            tool_call_id: call.id,
            tool_id: call.tool_id,
        },
        3,
    );
    let arguments = serde_json::json!({"path":"大".repeat(10_000)}).to_string();
    append(
        &store,
        code_mode_read_child(
            1,
            NativeInvocationFact::Prepared {
                tool_name: "read".into(),
                arguments_digest: "digest".into(),
                arguments: Some(arguments.clone()),
                display: None,
            },
        ),
        4,
    );
    (store, arguments)
}

#[test]
fn deferred_code_mode_child_reads_preserve_the_selected_native_cut() {
    use crate::session_view::trace_observation::{history_cut, history_page, history_value_read};
    use base64::Engine as _;
    use rustx_transcript::tools::invocation::NativeInvocationFact;
    let (store, arguments) = prepared_code_mode_read();
    let cut = history_cut(&store).unwrap();
    let domain = "messages.message:program.code-mode:0";
    let parent = history_page(&store, &cut, domain, 0, 1).unwrap();
    assert_eq!(parent.total, 2);
    assert_eq!(parent.next_offset, Some(1));
    let page = history_page(&store, &cut, domain, 1, 1).unwrap();
    assert_eq!(page.items[0].identity, "1");
    assert!(page.items[0].deferred && page.items[0].value.is_none());
    assert_eq!(page.next_offset, None);
    append(
        &store,
        code_mode_read_child(1, NativeInvocationFact::Started),
        5,
    );
    let mut bytes = Vec::new();
    let mut offset = 0;
    loop {
        let chunk = history_value_read(&store, &cut, domain, 1, &[], (offset, 8192)).unwrap();
        assert_eq!(chunk.cut, cut);
        bytes.extend(
            base64::engine::general_purpose::STANDARD
                .decode(chunk.bytes_base64)
                .unwrap(),
        );
        let Some(next) = chunk.next_offset else { break };
        assert_eq!(next, bytes.len() as u64);
        offset = next;
    }
    let value: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
    assert_eq!(value["state"]["type"], "prepared");
    assert_eq!(value["arguments"], arguments);
    assert_eq!(value["tool_id"], "tool-read");
    let later = history_cut(&store).unwrap();
    let state =
        history_value_read(&store, &later, domain, 1, &["state".into()], (0, 1024)).unwrap();
    let bytes = base64::engine::general_purpose::STANDARD
        .decode(state.bytes_base64)
        .unwrap();
    assert_eq!(
        serde_json::from_slice::<serde_json::Value>(&bytes).unwrap()["type"],
        "running"
    );
}

#[test]
fn code_mode_preview_requires_the_exact_successful_child() {
    use rustx_transcript::tools::invocation::NativeInvocationFact;
    let (store, _) = prepared_code_mode_read();
    append(
        &store,
        code_mode_read_child(1, NativeInvocationFact::Started),
        5,
    );
    append(
        &store,
        code_mode_read_child(
            3,
            NativeInvocationFact::Prepared {
                tool_name: "read".into(),
                arguments_digest: "digest".into(),
                arguments: Some(serde_json::json!({"path": "/client/external"}).to_string()),
                display: None,
            },
        ),
        6,
    );
    append(
        &store,
        code_mode_read_child(3, NativeInvocationFact::Started),
        7,
    );
    append(
        &store,
        code_mode_read_child(
            3,
            NativeInvocationFact::Completed {
                status: ToolExecutionStatus::Success,
                result: None,
            },
        ),
        8,
    );
    let host = crate::session_view::host::ViewHost::new_durable(&store).unwrap();
    let parent = crate::observation::tool::ViewToolOccurrence {
        locator: rustx_observation::content::CanonicalContentLocator::ByMessageId {
            message_id: MessageId::new("program"),
        },
        block_index: ContentBlockIndex::new(0),
    };
    let preview = |sequence, path: &str| {
        host.inner.tool_file_path(
            None,
            &parent,
            Some(sequence),
            std::path::Path::new("/client/workspace"),
            path,
        )
    };
    assert_eq!(preview(1, &"大".repeat(10_000)), None);
    assert_eq!(preview(2, "/client/external"), None);
    assert_eq!(preview(3, "/client/forged"), None);
    assert_eq!(
        preview(3, "/client/external"),
        Some(std::path::PathBuf::from("/client/external"))
    );
}

#[test]
fn retries_stay_actual_requests_under_one_native_step_and_reopen_identically() {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("conversation.sqlite");
    let id = ConversationId::new("conv_b05f9cb7-dcec-7fa1-8fa9-2047ae76d95f");
    let store = Session::open(id.clone(), &path).unwrap();
    store.initialize(&[]).unwrap();
    start(&store);
    let first = request(&store, 0);
    failure(&store, &first, ModelErrorKind::ContextWindowExceeded);
    schedule_retry(&store, &first);
    let second = request(&store, 1);
    failure(&store, &second, ModelErrorKind::MalformedToolProposal);
    schedule_retry(&store, &second);
    let third = request(&store, 2);
    completion(
        &store,
        &third,
        Some(ModelUsage {
            input_tokens: Some(7),
            output_tokens: Some(11),
            total_tokens: Some(18),
            details: None,
        }),
        None,
        7,
    );
    append(&store, E::TurnCompleted, 8);
    append(
        &store,
        E::AttemptCompleted {
            attempt_id: AttemptId::new("attempt-a"),
            finish_reason: ModelFinishReason::Stop,
        },
        9,
    );

    let projected = page(&store);
    assert_eq!(
        projected
            .records
            .iter()
            .filter(|record| record.kind == TraceKind::Step)
            .count(),
        1,
        "three requests share one logical Step"
    );
    let requests: Vec<_> = projected
        .records
        .iter()
        .filter_map(|record| record.request.as_ref())
        .collect();
    assert_eq!(
        requests
            .iter()
            .map(|request| request.retry_number)
            .collect::<Vec<_>>(),
        [0, 1, 2],
        "the ordinal is native, not inferred from timestamps"
    );
    assert_eq!(
        requests[1].previous_failure_kind,
        Some(ModelErrorKind::ContextWindowExceeded)
    );
    assert_eq!(
        requests[2].previous_failure_kind,
        Some(ModelErrorKind::MalformedToolProposal)
    );
    assert!(requests[0].usage.is_none(), "a failed request has no usage");
    assert_eq!(requests[2].usage.as_ref().unwrap().input_tokens, Some(7));
    assert_eq!(projected.records[0].timing.duration_ms, Some(9000));
    assert!(
        projected
            .records
            .iter()
            .all(|record| record.location.step_id == Some(TurnId::new("1")))
    );

    drop(store);
    let reopened = Session::open(id, &path).unwrap();
    assert_eq!(page(&reopened), projected, "history reopens identically");
}

#[test]
fn historical_request_detail_ignores_later_configuration_and_later_history() {
    let store = store("conv_1d0b6c2a-41b1-7a37-9e11-f0b6a9a8c111");
    start(&store);
    let frozen = request(&store, 0);
    completion(&store, &frozen, None, None, 4);
    let record = page(&store);
    let record = record_of(&record, TraceKind::Request);
    let before = detail_of(&store, &record.id);
    let before_request = before.request.as_ref().expect("request detail");
    assert_eq!(before_request.model, "historical-model-0");
    assert_eq!(before_request.effective_system_prompt.text, SYSTEM_PROMPT);
    assert_eq!(before_request.tools.len(), 1);
    assert_eq!(before_request.tools[0].name, "bash");
    assert_eq!(before_request.max_output_tokens, 100);
    assert_eq!(before_request.context_window_tokens, 4096);
    let historical_context = before_request.messages.len();

    store
        .append_canonical(&MessageBlock::User(
            rustx_transcript::message::types::UserMessageBlock {
                id: MessageId::new("later-user"),
                content: vec![UserContentBlock::Text(TextBlock {
                    text: "a later turn the old request never saw".into(),
                })],
                source: rustx_transcript::message::types::UserSource::Human,
                kind: rustx_transcript::message::types::InboundKind::Message,
                timestamp: None,
            },
        ))
        .unwrap();
    append(&store, E::TurnStarted, 20);
    let mut later = RequestSnapshot::new(
        rustx_declarations::runtime::permission::mode::ExecutionPermissionMode::FullAccess,
        RequestIdentity {
            attempt_id: AttemptId::new("attempt-a"),
            turn: TurnId::new("2"),
            retry_number: 0,
        },
        rustx_model::context::resources::LedgerFrontier(
            (store.load_head().unwrap().revision).get(),
        ),
        "A COMPLETELY DIFFERENT PROMPT".to_owned(),
        vec![],
        crate::runtime::RuntimeResourceRevision::new(9),
        ModelInvocationConfig {
            replay_binding: Some("test-binding".into()),
            model: "a-completely-different-model".into(),
            protocol: ModelProtocol::AnthropicMessages,
            max_output_tokens: 9999,
            request_params: RequestParams::new(),
            capabilities: ModelCapabilities::text_only(),
            compat: ModelCompat::default(),
        },
        1_000_000,
        None,
        vec![],
        CapabilityRevision::new(2),
        ContextGeneration {
            id: 2,
            contributors: vec![],
        },
        None,
        vec![],
    );
    later.continuation = None;
    let _later = commit_request(&store, later, &[]);

    let after = detail_of(&store, &record.id);
    assert_eq!(after, before, "historical detail is immutable");
    let after_request = after.request.as_ref().expect("request detail");
    assert_eq!(after_request.model, "historical-model-0");
    assert_eq!(after_request.effective_system_prompt.text, SYSTEM_PROMPT);
    assert_eq!(after_request.tools.len(), 1);
    assert_eq!(after_request.messages.len(), historical_context);
    let wire = serde_json::to_string(&after).unwrap();
    assert!(!wire.contains("a later turn the old request never saw"));
    assert!(!wire.contains("A COMPLETELY DIFFERENT PROMPT"));
    assert!(!wire.contains("a-completely-different-model"));
}

#[test]
fn tool_detail_joins_arguments_schema_and_result_from_exact_authorities() {
    let store = store("conv_5c27f0d1-93af-7a24-8e01-39d4cb3f1a22");
    start(&store);
    let frozen = request(&store, 0);
    let mut call = bash_call("call-inspect");
    call.arguments["description"] = serde_json::json!("List the workspace <safely>");
    propose_tool_call(&store, frozen.provisional_message_id.as_str(), &call, 4);
    completion(&store, &frozen, None, None, 4);
    append(
        &store,
        E::ToolExecutionStarted {
            tool_call_id: call.id.clone(),
            tool_id: call.tool_id.clone(),
        },
        5,
    );
    settle_tool_call(
        &store,
        frozen.provisional_message_id.as_str(),
        "tool-result",
        &call,
        ToolExecutionResult {
            todo_effects: Vec::new(),
            deliveries: Vec::new(),
            status: ToolExecutionStatus::Success,
            content: vec![
                ToolResultContent::Text(TextBlock {
                    text: "total 8\ndrwxr-xr-x".into(),
                }),
                ToolResultContent::Json {
                    value: serde_json::json!({ "files": 2, "hidden": false }),
                },
            ],
            duration_ms: 1234,
            exit_code: Some(0),
            artifacts: vec![],
            truncation: Some(rustx_transcript::tools::types::TruncationState {
                truncated: true,
                original_bytes: Some(98_765),
            }),
            workflow: None,
            managed_output: Some(Box::new(
                rustx_transcript::tools::types::ManagedOutputContinuation::Complete {
                    locator: std::path::PathBuf::from(MANAGED_OUTPUT_LOCATOR),
                },
            )),
        },
        7,
    );

    let projected = page(&store);
    let record = record_of(&projected, TraceKind::Tool);
    let summary = record.tool.as_ref().expect("tool summary");
    assert!(summary.started, "this record is the durable start fact");
    assert_eq!(summary.name.as_deref(), Some("bash"));
    assert_eq!(summary.outcome, Some(TraceToolOutcome::Success));

    let detail = detail_of(&store, &record.id);
    let tool = detail.tool.as_ref().expect("tool detail");
    assert_eq!(tool.lifecycle, TraceToolLifecycle::Settled);
    assert_eq!(
        tool.arguments.as_ref().unwrap().value,
        serde_json::json!({ "command": "ls -la\necho done", "timeout_seconds": 30, "description": "List the workspace <safely>" })
    );
    let definition = tool.definition.as_ref().expect("historical definition");
    assert_eq!(definition.name, "bash");
    assert_eq!(definition.description.text, TOOL_DESCRIPTION);
    assert_eq!(
        definition.input_schema.value["properties"]["command"]["type"],
        serde_json::json!("string")
    );
    let source = tool.source.as_ref().expect("native source view");
    assert_eq!(source.field, "command");
    assert_eq!(source.language.as_deref(), Some("shell"));
    assert_eq!(source.text.text, "ls -la\necho done");
    let result = tool.result.as_ref().expect("canonical result");
    assert_eq!(result.outcome, TraceToolOutcome::Success);
    assert_eq!(result.duration_ms, 1234);
    assert_eq!(result.exit_code, Some(0));
    assert_eq!(result.blocks.len(), 2);
    assert!(matches!(result.blocks[0], TraceContentBlock::Text { .. }));
    assert!(matches!(result.blocks[1], TraceContentBlock::Json { .. }));
    assert_eq!(
        result.truncation,
        Some(TraceToolTruncation {
            truncated: true,
            original_bytes: Some(98_765),
        })
    );
    let managed = result.managed_output.as_ref().expect("managed metadata");
    assert!(managed.complete && managed.available);
    assert_eq!(
        managed.locator.as_deref(),
        Some(std::path::Path::new(MANAGED_OUTPUT_LOCATOR))
    );
}

#[test]
fn damaged_request_inspection_preserves_assistant_tool_and_original_argument_bytes() {
    use base64::Engine as _;
    use rustx_observation::content::ContentRepresentation;

    let store = store("conv_5c27f0d1-93af-7a24-8e01-39d4cb3f1a22");
    start(&store);
    let frozen = request(&store, 0);
    let raw = b" { \"timeout_seconds\": 30.00, \"command\": \"ls\" } \n";
    let mut call = bash_call("call-inspect-damaged-request");
    call.arguments = serde_json::from_slice(raw).unwrap();
    propose_tool_call(&store, frozen.provisional_message_id.as_str(), &call, 4);
    completion(&store, &frozen, None, None, 4);
    append(
        &store,
        E::ToolExecutionStarted {
            tool_call_id: call.id.clone(),
            tool_id: call.tool_id,
        },
        5,
    );
    let through = store.presentation_frontier().unwrap();
    assert!(
        store
            .request_summary_header(&frozen.request_id, through)
            .is_ok()
    );
    {
        let connection = store.connection_owner().lock().unwrap();
        rustx_session::sqlite::content::store_raw_arguments(
            &connection,
            &rustx_session::CanonicalRawToolArguments {
                message_id: frozen.provisional_message_id.clone(),
                block_index: ContentBlockIndex::new(0),
                bytes: raw.to_vec(),
            },
        )
        .unwrap();
        connection
            .execute(
                "UPDATE documents SET content=json_set(content,'$.input',0) WHERE kind='request' AND key=?1",
                [frozen.request_id.as_str()],
            )
            .unwrap();
    }
    assert!(
        store
            .request_summary_header(&frozen.request_id, through)
            .is_err()
    );
    let projected = page(&store);
    let assistant = record_of(&projected, TraceKind::Assistant);
    assert_eq!(
        assistant.message_id.as_ref(),
        Some(&frozen.provisional_message_id)
    );
    assert_eq!(assistant.calls[0].call_id.as_ref(), Some(&call.id));
    let tool = record_of(&projected, TraceKind::Tool);
    let tool = tool.tool.as_ref().unwrap();
    assert_eq!(tool.call_id.as_ref(), Some(&call.id));
    let reference = tool
        .fields
        .iter()
        .find_map(|field| match field {
            TraceFieldSource::Content {
                field: TraceFieldKind::Arguments,
                binding,
            } => Some(&binding.content_ref),
            _ => None,
        })
        .expect("Tool row exposes the original arguments");
    assert_eq!(reference.representation, ContentRepresentation::RawJsonUtf8);
    let chunk = store.content_read(reference, 0, 65_536).unwrap();
    assert_eq!(
        base64::engine::general_purpose::STANDARD
            .decode(chunk.data_base64)
            .unwrap(),
        raw
    );
}

#[test]
fn a_proposed_tool_call_does_not_imply_started_execution() {
    let store = store("conv_9ab3ee6f-1dcb-71b0-8ac3-1c6e2ad77f40");
    start(&store);
    let frozen = request(&store, 0);
    let call = bash_call("call-never-started");
    propose_tool_call(&store, frozen.provisional_message_id.as_str(), &call, 4);
    completion(&store, &frozen, None, None, 4);

    let projected = page(&store);
    assert!(
        !projected
            .records
            .iter()
            .any(|record| record.kind == TraceKind::Tool),
        "a proposal creates no Tool execution record"
    );
    let assistant = record_of(&projected, TraceKind::Assistant);
    assert_eq!(assistant.calls.len(), 1);
    assert_eq!(assistant.calls[0].call_id, Some(call.id));
    assert_eq!(assistant.calls[0].name.as_deref(), Some("bash"));
    assert!(
        assistant.tool.is_none(),
        "an Assistant record carries proposals, never execution"
    );

    let anchor = TraceProjection::new(&store).unwrap();
    let detail = anchor.detail(&assistant.id).unwrap().unwrap();
    assert_eq!(detail.kind, TraceKind::Assistant);
    assert!(detail.tool.is_none());
}

#[test]
fn requested_tool_is_visible_before_execution_and_denial_keeps_the_same_record() {
    for reason in [
        "automatic review refused this request",
        "human denied this request",
    ] {
        let store = store("conv_9ab3ee6f-1dcb-71b0-8ac3-1c6e2ad77f40");
        start(&store);
        let frozen = request(&store, 0);
        let call = bash_call("call-denied");
        propose_tool_call(&store, frozen.provisional_message_id.as_str(), &call, 4);
        completion(&store, &frozen, None, None, 4);
        append(
            &store,
            E::ToolCallRequested {
                tool_call_id: call.id.clone(),
                tool_id: call.tool_id.clone(),
            },
            5,
        );
        let before = TraceProjection::new(&store).unwrap();
        let pending_page = before.page(None, 32).unwrap();
        let pending = record_of(&pending_page, TraceKind::Tool);
        assert_eq!(
            pending.state,
            TraceState::Incomplete,
            "no live actor was supplied"
        );
        assert!(!pending.tool.as_ref().unwrap().started);
        assert_eq!(pending.tool.as_ref().unwrap().name.as_deref(), Some("bash"));
        assert_eq!(pending.tool.as_ref().unwrap().outcome, None);
        let id = pending.id.clone();
        let locator = TraceToolLocator {
            occurrence: pending.tool.as_ref().unwrap().occurrence.clone().unwrap(),
            call_id: Some(call.id.clone()),
            tool_id: Some(call.tool_id.clone()),
        };
        let native_tools = store
            .transcript_tool_headers(
                &store.observation_read_cut().unwrap(),
                &locator.occurrence.locator,
                0,
                32,
            )
            .unwrap();
        assert!(
            native_tools.headers[0].started.is_none(),
            "request audit is never execution proof"
        );
        assert_eq!(before.locate_tool(&locator).unwrap().unwrap().record_id, id);
        let mut denied = crate::scripted_suites::support::fake::success_result("");
        denied.status = ToolExecutionStatus::Denied {
            reason: reason.into(),
        };
        denied.duration_ms = 0;
        settle_tool_call(
            &store,
            frozen.provisional_message_id.as_str(),
            "denied-result",
            &call,
            denied,
            8,
        );
        let after = TraceProjection::new(&store).unwrap();
        let denied_page = after.page(None, 32).unwrap();
        let record = record_of(&denied_page, TraceKind::Tool);
        assert_eq!(record.id, id);
        assert_eq!(record.state, TraceState::Denied);
        let tool = record.tool.as_ref().unwrap();
        assert!(!tool.started);
        assert_eq!(tool.outcome, Some(TraceToolOutcome::Denied));
        assert_eq!(tool.detail.as_ref().unwrap().text, reason);
        assert_eq!(record.timing.duration_ms, Some(3000));
        assert!(matches!(
            after
                .inspection_head(
                    &after
                        .inspection_anchor(record.position.sequence().unwrap())
                        .unwrap()
                )
                .unwrap()
                .content,
            super::inspection::TraceInspectionContent::Tool { .. }
        ));
        assert_eq!(after.locate_tool(&locator).unwrap().unwrap().record_id, id);
        assert_eq!(
            store
                .observation_trace_total(store.presentation_frontier().unwrap())
                .unwrap(),
            denied_page.records.len() as u64
        );
        assert_eq!(
            before.page(None, 32).unwrap(),
            pending_page,
            "the captured pre-denial cut is immutable"
        );
    }
}

#[test]
fn execution_refines_the_request_without_adding_a_second_tool_row() {
    let store = store("conv_9ab3ee6f-1dcb-71b0-8ac3-1c6e2ad77f40");
    start(&store);
    let frozen = request(&store, 0);
    let call = bash_call("call-started");
    propose_tool_call(&store, frozen.provisional_message_id.as_str(), &call, 4);
    completion(&store, &frozen, None, None, 4);
    append(
        &store,
        E::ToolCallRequested {
            tool_call_id: call.id.clone(),
            tool_id: call.tool_id.clone(),
        },
        5,
    );
    let initial = page(&store);
    let id = record_of(&initial, TraceKind::Tool).id.clone();
    append(
        &store,
        E::ToolExecutionStarted {
            tool_call_id: call.id.clone(),
            tool_id: call.tool_id.clone(),
        },
        6,
    );
    let running = page(&store);
    assert_eq!(
        running
            .records
            .iter()
            .filter(|record| record.kind == TraceKind::Tool)
            .count(),
        1
    );
    let record = record_of(&running, TraceKind::Tool);
    assert_eq!(record.id, id);
    assert!(record.tool.as_ref().unwrap().started);
    assert_eq!(
        store
            .observation_trace_total(store.presentation_frontier().unwrap())
            .unwrap(),
        running.records.len() as u64
    );
}

#[test]
fn provider_completion_does_not_imply_canonical_assistant_acceptance() {
    let store = store("conv_3f7b41c9-0a2e-7c55-93de-7cb0a2e41b90");
    start(&store);
    let frozen = request(&store, 0);
    completion(&store, &frozen, None, None, 5);
    let projected = page(&store);
    assert_eq!(
        record_of(&projected, TraceKind::Request).state,
        TraceState::Completed
    );
    assert!(
        !projected
            .records
            .iter()
            .any(|record| record.kind == TraceKind::Assistant),
        "no canonical commit, no Assistant record"
    );
    assert!(
        projected
            .records
            .iter()
            .all(|record| record.message_id.is_none())
    );
}

#[test]
fn idle_adoption_belongs_to_the_attempt_started_after_it() {
    let store = store("conv_5b2c8e14-7d3a-7f19-a0c6-2e9b41d7f3a8");
    let adopt_idle = |id: &str, seconds: i64| {
        store
            .accept_inbound(rustx_session::InboundDraft {
                message_id: Some(MessageId::new(id)),
                source: rustx_transcript::message::types::UserSource::Human,
                kind: rustx_transcript::message::types::InboundKind::Message,
                content: vec![UserContentBlock::Text(TextBlock { text: id.into() })],
                timestamp: timestamp(seconds),
                correlation: None,
            })
            .unwrap();
        let batch = store.select_pending_batch().unwrap().unwrap();
        store.adopt_pending_batch(batch.watermark, None).unwrap();
    };
    let start_attempt = |attempt: &str, seconds: i64| {
        let mut envelope = event(
            &store,
            E::AttemptStarted {
                attempt_id: AttemptId::new(attempt),
            },
            seconds,
        );
        envelope.attempt_id = Some(AttemptId::new(attempt));
        envelope.turn_id = None;
        store.append_fixture_event(envelope).unwrap();
    };
    let users = || -> Vec<Option<String>> {
        page(&store)
            .records
            .iter()
            .filter(|record| record.kind == TraceKind::User)
            .map(|record| record.location.attempt_id.as_ref().map(ToString::to_string))
            .collect()
    };

    adopt_idle("first", 0);
    assert_eq!(
        users(),
        [None],
        "unscoped until its Attempt starts at the cut"
    );
    let idle_read = TraceProjection::new(&store).unwrap();
    let first = page(&store)
        .records
        .into_iter()
        .find(|row| row.kind == TraceKind::User)
        .unwrap();
    start_attempt("attempt-a", 1);
    assert_eq!(users(), [Some("attempt-a".to_owned())]);
    assert_eq!(
        idle_read
            .refresh(std::slice::from_ref(&first.position), None)
            .unwrap()[0]
            .location
            .attempt_id,
        None
    );
    let repair = TraceProjection::new(&store)
        .unwrap()
        .refresh(std::slice::from_ref(&first.position), None)
        .unwrap();
    assert_eq!(
        repair[0].location.attempt_id,
        Some(AttemptId::new("attempt-a"))
    );
    assert_eq!(repair[0].location.step_id, None);

    rustx_session::sqlite::test_support::response_complete(&store, &AttemptId::new("attempt-a"));
    adopt_idle("second", 2);
    start_attempt("attempt-b", 3);
    assert_eq!(
        users(),
        [Some("attempt-a".to_owned()), Some("attempt-b".to_owned())],
        "the next turn's input never joins the previous turn"
    );
    let second = page(&store)
        .records
        .into_iter()
        .filter(|record| record.kind == TraceKind::User)
        .nth(1)
        .unwrap();
    assert_eq!(second.location.step_id, None);
    let read = TraceProjection::new(&store).unwrap();
    let latest = read.page(None, 1).unwrap();
    assert!(latest.records.iter().all(|row| row.kind != TraceKind::User));
    let repairs = read
        .refresh(&[first.position, second.position], None)
        .unwrap();
    assert_eq!(
        repairs
            .iter()
            .map(|row| row.location.attempt_id.clone())
            .collect::<Vec<_>>(),
        [
            Some(AttemptId::new("attempt-a")),
            Some(AttemptId::new("attempt-b"))
        ]
    );
}

#[test]
fn adopted_inbound_becomes_a_user_record_with_canonical_content() {
    let store = store("conv_7e11c0a3-55bf-7d44-8bb2-6a41f0d8e5a7");
    store
        .accept_inbound(rustx_session::InboundDraft {
            message_id: Some(MessageId::new("adopted-user")),
            source: rustx_transcript::message::types::UserSource::Human,
            kind: rustx_transcript::message::types::InboundKind::Message,
            content: vec![UserContentBlock::Text(TextBlock {
                text: "Please inspect the historical trajectory.".into(),
            })],
            timestamp: timestamp(0),
            correlation: None,
        })
        .unwrap();
    store
        .accept_inbound(rustx_session::InboundDraft {
            message_id: Some(MessageId::new("second-adopted-user")),
            source: rustx_transcript::message::types::UserSource::Human,
            kind: rustx_transcript::message::types::InboundKind::Message,
            content: vec![UserContentBlock::Text(TextBlock {
                text: "Also inspect this second message.".into(),
            })],
            timestamp: timestamp(1),
            correlation: None,
        })
        .unwrap();
    let batch = store.select_pending_batch().unwrap().unwrap();
    store
        .adopt_pending_batch(batch.watermark, Some(AttemptId::new("attempt-a")))
        .unwrap();

    let projected = page(&store);
    let record = record_of(&projected, TraceKind::User);
    assert_eq!(record.state, TraceState::Completed);
    let wire = serde_json::to_value(record).unwrap();
    assert_eq!(wire["location"]["attempt_id"], "attempt-a");
    assert_eq!(wire["location"]["step_id"], serde_json::Value::Null);
    let round_trip: TraceRecord = serde_json::from_value(wire).unwrap();
    assert_eq!(round_trip.location, record.location);

    assert_eq!(
        record.timing.duration_ms, None,
        "adoption is instantaneous, so it has no span"
    );
    assert_eq!(
        record.preview.as_ref().unwrap().text,
        "Please inspect the historical trajectory."
    );
    assert!(record.has_detail);

    let detail = detail_of(&store, &record.id);
    assert_eq!(detail.messages.len(), 2);
    assert_eq!(
        detail.messages[1].message_id,
        MessageId::new("second-adopted-user")
    );
    assert!(
        matches!(&detail.messages[1].blocks[0], TraceContentBlock::Text { text } if text.text == "Also inspect this second message.")
    );
    let message = detail.messages.first().expect("canonical message");
    assert_eq!(message.role, TraceMessageRole::User);
    assert_eq!(message.source.as_deref(), Some("human"));
    assert!(matches!(
        &message.blocks[0],
        TraceContentBlock::Text { text } if text.text == "Please inspect the historical trajectory."
    ));
}

#[test]
fn a_missing_request_terminal_stays_incomplete_after_attempt_cancellation() {
    let store = store("conv_2374d917-94b7-7f4f-84ec-9587d2cf00ae");
    start(&store);
    request(&store, 0);
    append(
        &store,
        E::AttemptCancelled {
            attempt_id: AttemptId::new("attempt-a"),
            reason: rustx_transcript::runtime::types::CancellationReason::UserRequested,
        },
        5,
    );
    let records = page(&store).records;
    assert_eq!(records[0].state, TraceState::Cancelled);
    let request = records
        .iter()
        .find(|record| record.kind == TraceKind::Request)
        .unwrap();
    assert_eq!(request.state, TraceState::Incomplete);
    assert_eq!(request.timing.duration_ms, None);
    assert!(request.request.as_ref().unwrap().generation.is_none());
    assert!(
        records
            .iter()
            .all(|record| record.kind != TraceKind::Assistant)
    );
}

#[test]
fn the_terminal_vocabulary_does_not_infer_missing_outcomes() {
    use rustx_events::types::{AttemptFailure, AttemptLimit};
    let outcomes = [
        (
            E::AttemptTimedOut {
                attempt_id: AttemptId::new("a"),
            },
            TraceState::TimedOut,
        ),
        (
            E::AttemptLimitExceeded {
                attempt_id: AttemptId::new("a"),
                limit: AttemptLimit::MaxTurns,
            },
            TraceState::Limited,
        ),
        (
            E::AttemptFailed {
                attempt_id: AttemptId::new("a"),
                error: AttemptFailure::Runtime {
                    error: rustx_transcript::runtime::types::RuntimeError::Internal {
                        message: "diagnostic".into(),
                    },
                },
            },
            TraceState::Failed,
        ),
        (E::TurnStarted, TraceState::Incomplete),
    ];
    for (event, expected) in outcomes {
        assert_eq!(super::record::terminal(&event), expected);
    }
    assert_eq!(
        super::record::tool_state(&ToolExecutionStatus::OutcomeUnknown {
            detail: "unconfirmed".into()
        }),
        TraceState::OutcomeUnknown
    );
}

#[test]
fn cancelled_and_skipped_compactions_survive_cold_trace_reconstruction() {
    use crate::runtime::identity::CompactionOperationId;

    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("conversation.sqlite");
    let id = ConversationId::generate();
    let store = Session::open(id.clone(), &path).unwrap();
    store.initialize(&[]).unwrap();
    let cancelled = CompactionOperationId::new("cancelled-compaction");
    let skipped = CompactionOperationId::new("skipped-compaction");
    append(
        &store,
        E::CompactionStarted {
            operation_id: cancelled.clone(),
            mode: rustx_events::context::operation::CompactionMode::Manual,
        },
        1,
    );
    append(
        &store,
        E::CompactionStarted {
            operation_id: skipped.clone(),
            mode: rustx_events::context::operation::CompactionMode::Manual,
        },
        2,
    );
    append(
        &store,
        E::CompactionCancelled {
            operation_id: cancelled,
        },
        3,
    );
    append(
        &store,
        E::CompactionSkipped {
            operation_id: skipped,
        },
        4,
    );

    let check = |store: &Session| {
        let records = page(store).records;
        let compactions: Vec<_> = records
            .iter()
            .filter(|r| r.kind == TraceKind::Compaction)
            .collect();
        assert_eq!(compactions.len(), 2);
        for (record, outcome, end, duration) in [
            (compactions[0], TraceState::Cancelled, 3, 2000),
            (compactions[1], TraceState::Skipped, 4, 2000),
        ] {
            assert_eq!(record.state, outcome);
            assert_eq!(record.timing.ended_at, Some(timestamp(end)));
            assert_eq!(record.timing.duration_ms, Some(duration));
            assert!(record.preview.is_none());
            assert_eq!(
                detail_of(store, &record.id).projected_messages,
                [] as [crate::observation::trace::TraceRequestMessage; 0]
            );
        }
    };
    check(&store);
    drop(store);
    let reopened = Session::open(id, &path).unwrap();
    check(&reopened);
}

#[test]
fn compaction_uses_the_next_boundary_even_far_back_in_history() {
    let store = store("conv_96847128-a59a-7bfa-8bf9-526873a32546");
    for index in 0..140 {
        append(
            &store,
            E::CompactionStarted {
                operation_id: crate::runtime::identity::CompactionOperationId::new(format!(
                    "fixture-compaction-{index}"
                )),
                mode: rustx_events::context::operation::CompactionMode::Blocking,
            },
            index * 2,
        );
        if index == 0 {
            let read = TraceProjection::new(&store).unwrap();
            let active = read.page(None, 1).unwrap().records.remove(0);
            assert!(
                active.has_detail,
                "detail remains available through lifecycle repair"
            );
            assert_eq!(
                read.detail(&active.id).unwrap().unwrap().messages,
                [] as [crate::observation::trace::types::TraceMessageDetail; 0]
            );
        }
        append(
            &store,
            E::CompactionFailed {
                operation_id: crate::runtime::identity::CompactionOperationId::new(format!(
                    "fixture-compaction-{index}"
                )),
                error: "compaction diagnostic".into(),
            },
            index * 2 + 1,
        );
    }
    let read = TraceProjection::new(&store).unwrap();
    let first = read.page(Some(&TraceCursor::at(3)), 1).unwrap();
    assert_eq!(first.records[0].state, TraceState::Failed);
    assert_eq!(first.records[0].timing.duration_ms, Some(1000));
}

fn commit_parallel_tool_owner(store: &rustx_session::Session) {
    let owner = AssistantMessageBlock {
        aborted: false,
        id: MessageId::new("canonical-tool-owner"),
        content: ["call-a", "call-b", "call-c"]
            .into_iter()
            .map(|call| {
                AssistantContentBlock::ToolCall(ToolCall {
                    id: ToolCallId::new(call),
                    tool_id: ToolId::new(if call == "call-b" { "tool-b" } else { "tool-a" }),
                    name: "same-name".into(),
                    arguments: serde_json::json!({ "index": call }),
                    arguments_error: None,
                })
            })
            .collect(),
    };
    store
        .append_canonical_with_event(
            &MessageBlock::Assistant(owner),
            event(
                store,
                E::AssistantMessageCommitted {
                    aborted: false,
                    message_id: MessageId::new("canonical-tool-owner"),
                },
                1,
            ),
        )
        .unwrap();
}

#[test]
fn parallel_tool_completion_keeps_exact_call_order_and_certainty() {
    let store = store("conv_f9d35d43-770d-7909-8a66-3e665e82ae1d");
    start(&store);
    commit_parallel_tool_owner(&store);
    for (call, tool, at) in [
        ("call-a", "tool-a", 2),
        ("call-b", "tool-b", 3),
        ("call-c", "tool-a", 4),
    ] {
        append(
            &store,
            E::ToolExecutionStarted {
                tool_call_id: ToolCallId::new(call),
                tool_id: ToolId::new(tool),
            },
            at,
        );
    }
    for (call, tool, status, at) in [
        (
            "call-b",
            "tool-b",
            ToolExecutionStatus::OutcomeUnknown {
                detail: "transport lost after dispatch".into(),
            },
            6,
        ),
        ("call-a", "tool-a", ToolExecutionStatus::Success, 7),
    ] {
        append(
            &store,
            E::ToolExecutionCompleted {
                tool_call_id: ToolCallId::new(call),
                tool_id: ToolId::new(tool),
                result: ToolExecutionResult {
                    todo_effects: Vec::new(),
                    deliveries: Vec::new(),
                    status,
                    content: vec![],
                    duration_ms: 999_999,
                    exit_code: None,
                    artifacts: vec![],
                    truncation: None,
                    workflow: None,
                    managed_output: None,
                }
                .into(),
            },
            at,
        );
    }
    let projected = page(&store);
    let tools: Vec<_> = projected
        .records
        .iter()
        .filter(|record| record.kind == TraceKind::Tool)
        .collect();
    assert_eq!(
        tools
            .iter()
            .map(|record| record
                .tool
                .as_ref()
                .unwrap()
                .call_id
                .as_ref()
                .expect("exact small call ID")
                .as_str())
            .collect::<Vec<_>>(),
        ["call-a", "call-b", "call-c"],
        "start order, never physical completion order"
    );
    assert_eq!(
        tools.iter().map(|record| record.state).collect::<Vec<_>>(),
        [
            TraceState::Completed,
            TraceState::OutcomeUnknown,
            TraceState::Incomplete
        ]
    );
    assert_eq!(tools[0].timing.duration_ms, Some(5000));
    assert_eq!(tools[1].timing.duration_ms, Some(3000));
    assert_eq!(tools[2].timing.duration_ms, None);
}

#[test]
fn workflow_runs_join_exact_native_identity_not_definition_name() {
    use rustx_transcript::runtime::workflow::{WorkflowId, WorkflowRunId};
    let store = store("conv_141ff882-0973-7251-89c7-6389cfe2e736");
    let id = WorkflowId::parse("same-workflow").unwrap();
    let runs: Vec<_> = (1..=2)
        .map(|invocation| WorkflowRunId {
            conversation_id: store.conversation_id().clone(),
            origin: (AttemptId::new("attempt-a")).into(),
            invocation,
        })
        .collect();
    for (index, run) in runs.iter().enumerate() {
        append(
            &store,
            E::WorkflowStarted {
                deadline: None,
                tool_call_id: Some(ToolCallId::new("same-call")),
                workflow_id: id.clone(),
                run_id: run.clone(),
            },
            i64::try_from(index).unwrap(),
        );
    }
    append(
        &store,
        E::WorkflowCompleted {
            workflow_id: id,
            run_id: runs[1].clone(),
        },
        10,
    );
    let records = page(&store).records;
    assert_eq!(records[0].state, TraceState::Incomplete);
    assert_eq!(records[0].timing.duration_ms, None);
    assert_eq!(records[1].state, TraceState::Completed);
    assert_eq!(records[1].timing.duration_ms, Some(9000));
    assert_eq!(
        records[1].native_id.as_deref(),
        Some(serde_json::to_string(&runs[1]).unwrap().as_str())
    );
}

#[test]
fn script_workflow_runs_project_the_exact_parent_and_child_after_reverse_completion() {
    use rustx_transcript::runtime::workflow::{
        WorkflowDeadline, WorkflowDeadlineSource, WorkflowId, WorkflowRunId, WorkflowRunOrigin,
    };
    let store = store("conv_141ff882-0973-7251-89c7-6389cfe2e736");
    let id = WorkflowId::parse("review").unwrap();
    let parent = ToolCallOccurrenceRef::new(MessageId::new("assistant"), ContentBlockIndex::new(2));
    let runs = [1_u32, 2].map(|child_sequence| WorkflowRunId {
        conversation_id: store.conversation_id().clone(),
        origin: WorkflowRunOrigin::Programmatic {
            attempt_id: AttemptId::new("attempt-a"),
            parent: parent.clone(),
            child_sequence,
        },
        invocation: u64::from(child_sequence),
    });
    for run in &runs {
        append(
            &store,
            E::WorkflowStarted {
                deadline: Some(WorkflowDeadline {
                    started_at_millis: timestamp(0).timestamp_millis().unsigned_abs(),
                    effective_millis: 15_001,
                    source: WorkflowDeadlineSource::Ancestor,
                    settled_at_millis: None,
                }),
                tool_call_id: None,
                workflow_id: id.clone(),
                run_id: run.clone(),
            },
            0,
        );
    }
    for (run, at) in [(&runs[1], 7), (&runs[0], 12)] {
        append(
            &store,
            E::WorkflowCompleted {
                workflow_id: id.clone(),
                run_id: run.clone(),
            },
            at,
        );
    }
    let records = page(&store).records;
    assert_eq!(records.len(), 2);
    for ((record, run), at) in records.iter().zip(&runs).zip([12, 7]) {
        assert_eq!(record.workflow_run_id.as_ref(), Some(run));
        assert!(record.originating_tool_call_id.is_none());
        assert_eq!(record.state, TraceState::Completed);
        let deadline = record.workflow_deadline.unwrap();
        assert_eq!(deadline.source, WorkflowDeadlineSource::Ancestor);
        assert_eq!(
            deadline.settled_at_millis,
            Some(timestamp(at).timestamp_millis().unsigned_abs())
        );
    }
}

#[test]
fn generation_metrics_use_authoritative_endpoints_only() {
    let usage = ModelUsage {
        input_tokens: Some(100),
        output_tokens: Some(250),
        total_tokens: Some(350),
        details: None,
    };
    let complete = generation_metrics(
        GenerationEvidence {
            dispatch_after_start_ms: None,
            first_output_ms: Some(400),
            last_output_ms: Some(2_300),
            terminal_ms: 2_400,
        },
        Some(&usage),
    );
    assert_eq!(
        complete.timeline, None,
        "numeric TTFT never invents a bridge"
    );
    assert_eq!(complete.ttft_ms, Some(400));
    assert_eq!(complete.generation_ms, Some(2_000));
    assert_eq!(complete.terminal_ms, 2_400);
    assert_eq!(complete.output_tokens_per_second, Some(125.0));

    let silent = generation_metrics(
        GenerationEvidence {
            dispatch_after_start_ms: None,
            first_output_ms: None,
            last_output_ms: None,
            terminal_ms: 900,
        },
        Some(&usage),
    );
    assert_eq!(silent.ttft_ms, None);
    assert_eq!(silent.generation_ms, None);
    assert_eq!(silent.output_tokens_per_second, None);
    assert_eq!(silent.terminal_ms, 900);
}

#[test]
fn throughput_requires_usage_evidence() {
    let evidence = GenerationEvidence {
        dispatch_after_start_ms: None,
        first_output_ms: Some(100),
        last_output_ms: Some(1_100),
        terminal_ms: 1_100,
    };
    assert_eq!(
        generation_metrics(evidence, None).output_tokens_per_second,
        None,
        "no usage, no rate"
    );
    let measured = generation_metrics(
        evidence,
        Some(&ModelUsage {
            input_tokens: Some(1),
            output_tokens: Some(500),
            total_tokens: Some(501),
            details: None,
        }),
    );
    assert_eq!(measured.output_tokens_per_second, Some(500.0));
}

#[test]
fn reopening_a_session_reproduces_identical_historical_timing() {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("conversation.sqlite");
    let id = ConversationId::new("conv_ce3d1a44-7f22-7bd9-8a01-5d2fa04e9b31");
    let store = Session::open(id.clone(), &path).unwrap();
    store.initialize(&[]).unwrap();
    start(&store);
    let frozen = request(&store, 0);
    completion(
        &store,
        &frozen,
        Some(ModelUsage {
            input_tokens: Some(40),
            output_tokens: Some(120),
            total_tokens: Some(160),
            details: None,
        }),
        Some(GenerationEvidence {
            dispatch_after_start_ms: Some(400),
            first_output_ms: Some(320),
            last_output_ms: Some(1_520),
            terminal_ms: 1_600,
        }),
        6,
    );
    let live = page(&store);
    let live_detail = detail_of(&store, &record_of(&live, TraceKind::Request).id);
    drop(store);

    let reopened = Session::open(id, &path).unwrap();
    let historical = page(&reopened);
    assert_eq!(historical, live);
    let generation = record_of(&historical, TraceKind::Request)
        .request
        .as_ref()
        .unwrap()
        .generation
        .expect("settled generation evidence survives reopen");
    let timeline = generation.timeline.unwrap();
    assert_eq!(timeline.dispatch_ms, 400);
    assert_eq!(timeline.first_output_ms, Some(720));
    assert_eq!(timeline.last_output_ms, Some(1_920));
    assert_eq!(timeline.terminal_ms, 2_000);
    assert_eq!(generation.ttft_ms, Some(320));
    assert_eq!(generation.generation_ms, Some(1_280));
    assert_eq!(generation.terminal_ms, 1_600);
    assert_eq!(
        generation.output_tokens_per_second,
        Some(120.0 / 1.28),
        "throughput derives from the settled decode span and reported usage"
    );
    assert_eq!(
        detail_of(&reopened, &record_of(&historical, TraceKind::Request).id),
        live_detail
    );
}

#[test]
fn a_request_without_generation_evidence_reports_no_metrics() {
    let store = store("conv_45ab90c1-0e7d-7ff2-8b7c-6d20ae91c334");
    start(&store);
    let frozen = request(&store, 0);
    completion(&store, &frozen, None, None, 5);
    let projected = page(&store);
    let request = record_of(&projected, TraceKind::Request)
        .request
        .as_ref()
        .unwrap();
    assert!(request.generation.is_none());
    assert_eq!(
        record_of(&projected, TraceKind::Request).timing.duration_ms,
        Some(3000),
        "the Journal span remains available independently"
    );
}

#[test]
fn summary_pages_carry_no_heavy_request_or_tool_payload() {
    let store = store("conv_8b336994-4dd2-73fa-839e-32d1aeb1f763");
    start(&store);
    let heavy_prompt = format!("{SYSTEM_PROMPT} {}", "P".repeat(40_000));
    let mut prepared = prepared_request(
        &store,
        0,
        None,
        RequestIdentity {
            attempt_id: AttemptId::new("attempt-a"),
            turn: TurnId::new("1"),
            retry_number: 0,
        },
    );
    prepared.effective_system_prompt.clone_from(&heavy_prompt);
    let frozen = commit_request(&store, prepared, &[]);
    let call = bash_call("call-heavy");
    propose_tool_call(&store, frozen.provisional_message_id.as_str(), &call, 4);
    completion(&store, &frozen, None, None, 4);
    append(
        &store,
        E::ToolExecutionStarted {
            tool_call_id: call.id.clone(),
            tool_id: call.tool_id.clone(),
        },
        5,
    );
    settle_tool_call(
        &store,
        frozen.provisional_message_id.as_str(),
        "heavy-result",
        &call,
        ToolExecutionResult {
            todo_effects: Vec::new(),
            deliveries: Vec::new(),
            status: ToolExecutionStatus::Success,
            content: vec![ToolResultContent::Text(TextBlock {
                text: "R".repeat(400_000),
            })],
            duration_ms: 1,
            exit_code: None,
            artifacts: vec![],
            truncation: None,
            workflow: None,
            managed_output: None,
        },
        6,
    );

    let projected = page(&store);
    let wire = serde_json::to_string(&projected).unwrap();
    assert!(
        wire.len() <= TRACE_PAGE_BYTES,
        "a page stays inside its byte bound: {}",
        wire.len()
    );
    assert!(
        !wire.contains(&heavy_prompt),
        "the complete system prompt is detail-only"
    );
    let system = record_of(&projected, TraceKind::Request)
        .request
        .as_ref()
        .unwrap()
        .system_prompt
        .clone();
    let preview = system
        .preview
        .expect("an introduced prompt carries a preview");
    assert!(preview.truncated && preview.text.len() <= TRACE_PREVIEW_BYTES);
    assert!(heavy_prompt.starts_with(&preview.text));
    assert!(
        !wire.contains(TOOL_DESCRIPTION),
        "the Tool catalog is detail-only"
    );
    let tool = record_of(&projected, TraceKind::Tool);
    let arguments = tool.tool.as_ref().unwrap().arguments.as_ref().unwrap();
    assert!(arguments.text.contains("ls -la"));
    assert!(arguments.text.len() <= TRACE_PREVIEW_BYTES);
    assert!(!arguments.truncated);
    assert!(tool.preview.as_ref().unwrap().truncated);
    assert!(tool.preview.as_ref().unwrap().text.len() <= TRACE_PREVIEW_BYTES);
    assert!(
        !wire.contains(&"R".repeat(2_000)),
        "Tool results are detail-only"
    );
    for record in &projected.records {
        assert!(
            serde_json::to_vec(record).unwrap().len() <= TRACE_RECORD_BYTES,
            "each summary record stays inside its own bound"
        );
    }
    let detail = detail_of(&store, &record_of(&projected, TraceKind::Tool).id);
    let result = detail.tool.unwrap().result.unwrap();
    assert!(matches!(
        &result.blocks[0],
        TraceContentBlock::Text { text } if text.truncated && text.text.len() <= TRACE_DETAIL_TEXT_BYTES
    ));
}

#[test]
fn detail_identity_is_exact_and_absent_records_report_absence() {
    let store = store("conv_20d19a4e-8bcf-7cb0-8b41-1ab2c9370f45");
    start(&store);
    let frozen = request(&store, 0);
    completion(&store, &frozen, None, None, 4);
    let projected = page(&store);
    let read = TraceProjection::new(&store).unwrap();
    for record in &projected.records {
        let detail = read.detail(&record.id).unwrap().expect("loaded record");
        assert_eq!(detail.id, record.id);
        assert_eq!(detail.kind, record.kind);
    }
    let occupied: std::collections::BTreeSet<_> =
        projected.records.iter().map(|r| r.id.clone()).collect();
    let free = (1..200)
        .map(|n| format!("trace:{n}"))
        .find(|id| !occupied.contains(id))
        .expect("an unoccupied sequence");
    assert!(read.detail(&free).unwrap().is_none());
    for invalid in ["1", "request:1", "transcript:1", "trace:-1", "trace:abc"] {
        assert!(read.detail(invalid).is_err(), "{invalid}");
    }
}

#[test]
fn paging_and_the_read_cut_are_finite_and_mutate_nothing() {
    let store = store("conv_26ca59cb-e63e-7f7f-8903-10861c5839ba");
    start(&store);
    for retry in 0..40 {
        let frozen = request(&store, retry);
        failure(&store, &frozen, ModelErrorKind::Transport);
        schedule_retry(&store, &frozen);
    }
    let before_head = store.load_head().unwrap();
    let transcript = store.load_transcript_page(None, 64).unwrap();
    let frontier = store.presentation_frontier().unwrap();

    let read = TraceProjection::new(&store).unwrap();
    let newest = read.page(None, 7).unwrap();
    assert_eq!(newest.records.len(), 7);
    let cursor = newest.next_cursor.clone().unwrap();
    let mut all = newest.records.clone();
    let mut next = Some(cursor.clone());
    while let Some(cursor) = next {
        let older = read.page(Some(&cursor), 7).unwrap();
        next = older.next_cursor;
        let mut records = older.records;
        records.extend(all);
        all = records;
    }
    assert_eq!(all.len(), 42);
    assert_eq!(
        all.iter()
            .map(|record| &record.id)
            .collect::<std::collections::BTreeSet<_>>()
            .len(),
        all.len(),
        "pages never repeat a record"
    );

    assert_eq!(store.load_head().unwrap(), before_head);
    assert_eq!(store.load_transcript_page(None, 64).unwrap(), transcript);
    assert_eq!(store.presentation_frontier().unwrap(), frontier);
    let _ = read.detail(&all[0].id).unwrap();
    assert_eq!(store.load_head().unwrap(), before_head);
    assert_eq!(store.presentation_frontier().unwrap(), frontier);

    let later = request(&store, 40);
    assert_eq!(read.page(None, 7).unwrap(), newest, "the cut is immutable");
    assert!(page(&store).records.iter().any(|record| {
        record
            .request
            .as_ref()
            .is_some_and(|request| request.request_id.as_ref() == Some(&later.request_id))
    }));

    assert!(read.page(None, 0).is_err());
    assert!(read.page(None, TRACE_PAGE_LIMIT + 1).is_err());
    for bad in [
        "1",
        "request:1",
        "transcript:1",
        "trace:-1",
        "trace:999_999999_999999_999999",
    ] {
        assert!(read.page(Some(&TraceCursor(bad.into())), 1).is_err());
    }
}

#[test]
fn lifecycle_refresh_is_bounded_and_repeats_no_historical_input() {
    use crate::observation::capability_source::CapabilityView;
    use crate::session_view::projection::LiveProjection;
    let store = store("conv_08e8fef2-9708-70e8-875e-0815ed73b267");
    start(&store);
    request(&store, 0);
    let projection = TraceProjection::new(&store).unwrap();
    let page = projection.page(None, 32).unwrap();
    let position = record_of(&page, TraceKind::Request).position.clone();
    let snapshot = LiveProjection::new(
        store.conversation_id().clone(),
        vec![],
        CapabilityView {
            revision: CapabilityRevision::new(1),
            tools: vec![],
            available_tools: vec![],
            skills: vec![],
            sources: vec![],
        },
        None,
    )
    .snapshot()
    .unwrap()
    .0;
    let updates = projection
        .refresh(&vec![position.clone(); TRACE_RECORD_LIMIT], Some(&snapshot))
        .unwrap();
    assert_eq!(updates.len(), TRACE_RECORD_LIMIT);
    for update in &updates {
        assert!(serde_json::to_vec(update).unwrap().len() <= 1024);
    }
    let wire = serde_json::to_string(&updates).unwrap();
    for absent in [
        SYSTEM_PROMPT,
        TOOL_DESCRIPTION,
        "effective_system_prompt",
        "input_schema",
        "messages",
    ] {
        assert!(!wire.contains(absent), "refresh repeated {absent}");
    }
    assert!(
        projection
            .refresh(&vec![position; TRACE_RECORD_LIMIT + 1], Some(&snapshot))
            .is_err()
    );
}

#[test]
fn trace_page_native_proof_matches_structural_admission_at_budget_boundaries() {
    use rustx_observation::{preflight, structural_json};

    let store = store("conv_37581a87-e638-7e20-bd27-e83b5101bc09");
    start(&store);
    request(&store, 0);
    let original = TraceProjection::new(&store)
        .unwrap()
        .page(None, 32)
        .unwrap();
    assert_ne!(
        original.records,
        [] as [crate::observation::trace::types::TraceRecord; 0]
    );
    let limit = crate::observation::bounded::CHECKPOINT_TARGET_BYTES
        - crate::observation::bounded::CHECKPOINT_ITEM_BYTES;
    assert_eq!(
        preflight::bounded_safe_integer_fit(&original, limit),
        Some(true)
    );
    let schema = structural_json::root::<TracePage>();
    let required = |page: &TracePage, structural: bool| {
        if structural {
            preflight::required_budget(
                &structural_json::Encoded {
                    value: page,
                    schema: &schema,
                    root: &schema,
                },
                usize::MAX,
            )
        } else {
            preflight::required_budget(page, usize::MAX)
        }
        .unwrap()
    };
    let compare = |page: &TracePage| {
        let mut bytes = Vec::new();
        structural_json::to_writer(&mut bytes, page).unwrap();
        let expected = preflight::with_structural_admission_only(|| ensure_page_bound(page));
        let actual = ensure_page_bound(page);
        assert_eq!(actual, expected, "identical admission and capacity errors");
        if actual.is_ok() {
            assert!(
                bytes.len() <= limit,
                "successful proof bounds actual wire bytes"
            );
        }
        let mut after = Vec::new();
        structural_json::to_writer(&mut after, page).unwrap();
        assert_eq!(
            after, bytes,
            "admission preserves complete structural bytes"
        );
        let decoded: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
        assert!(decoded["read_cut"].get("revision").is_none());
        assert_eq!(
            decoded["next_cursor"],
            serde_json::to_value(&page.next_cursor).unwrap()
        );
        actual
    };
    compare(&original).unwrap();
    for structural in [false, true] {
        for delta in [-1_isize, 0, 1] {
            let mut page = original.clone();
            page.next_cursor = Some(TraceCursor("trace:\0\n\"\\水🙂".into()));
            let target = limit.checked_add_signed(delta).unwrap();
            let padding = target.checked_sub(required(&page, structural)).unwrap();
            page.next_cursor
                .as_mut()
                .unwrap()
                .0
                .push_str(&"x".repeat(padding));
            assert_eq!(required(&page, structural), target);
            let result = compare(&page);
            if structural {
                assert_eq!(result.is_ok(), delta <= 0);
            } else {
                assert_eq!(
                    preflight::bounded_safe_integer_fit(&page, limit),
                    Some(delta <= 0)
                );
            }
        }
    }
}

#[test]
fn trace_page_bound_native_admission_preserves_full_width_cuts_and_escaped_capacity() {
    let store = store("conv_fa8cedb3-e605-7a9c-a144-4eb6059d9270");
    start(&store);
    request(&store, 0);
    let mut page = TraceProjection::new(&store)
        .unwrap()
        .page(None, 32)
        .unwrap();
    let cut = page.read_cut.as_mut().unwrap();

    cut.through = u64::MAX;
    ensure_page_bound(&page).unwrap();
    let mut bytes = Vec::new();
    rustx_observation::structural_json::to_writer(&mut bytes, &page).unwrap();
    let decoded: serde_json::Value = serde_json::from_slice(&bytes).unwrap();

    assert_eq!(decoded["read_cut"]["through"], u64::MAX.to_string());
    let limit = crate::observation::bounded::CHECKPOINT_TARGET_BYTES
        - crate::observation::bounded::CHECKPOINT_ITEM_BYTES;
    assert!(bytes.len() <= limit);

    page.next_cursor = Some(TraceCursor("\0".repeat(limit / 6 + 1)));
    assert!(matches!(
        ensure_page_bound(&page),
        Err(rustx_session::StoreError::ObservationCapacityExceeded)
    ));
}

#[test]
fn trace_refresh_page_examines_missing_and_duplicate_interests_without_publication() {
    let store = store("conv_c58ff1b4-cc51-781e-9651-d57205b2bc7a");
    start(&store);
    request(&store, 0);
    let source = store.observation_read_cut().unwrap();
    let projection = TraceProjection::at_cut(&store, &source).unwrap();
    let mut page = projection.page(None, 32).unwrap();
    let position = record_of(&page, TraceKind::Request).position.clone();
    let mut interests = vec![position.clone(); TRACE_REFRESH_LIMIT];
    interests[1] = TraceCursor("trace:1000000".into());
    let snapshot = quiet_snapshot(&store);
    let refreshed = projection
        .refresh_page(&mut page, &interests, Some(&snapshot))
        .unwrap();
    assert_eq!(refreshed, interests.len());
    assert_eq!(page.updates.len(), interests.len() - 1);
    assert!(page.updates.iter().all(|update| update.id == position.0));
    assert_eq!(store.observation_read_cut().unwrap(), source);
    ensure_page_bound(&page).unwrap();

    interests[9] = TraceCursor("invalid-cursor".into());
    let mut page = projection.page(None, 32).unwrap();
    assert!(
        projection
            .refresh_page(&mut page, &interests, Some(&snapshot))
            .is_err(),
        "a later lookup failure must not be hidden as prefix success"
    );
    assert!(
        projection
            .refresh_page(
                &mut page,
                &vec![position; TRACE_REFRESH_LIMIT + 1],
                Some(&snapshot)
            )
            .is_err()
    );
    assert_eq!(store.observation_read_cut().unwrap(), source);
}

#[test]
fn trace_refresh_page_returns_a_complete_prefix_at_the_original_byte_bound() {
    let store = store("conv_6b217f81-4fbc-744d-ac6b-cb8a025c435c");
    let attempt = AttemptId::new("\0".repeat(512));
    let mut started = event(
        &store,
        E::AttemptStarted {
            attempt_id: attempt.clone(),
        },
        0,
    );
    started.attempt_id = Some(attempt.clone());
    started.turn_id = None;
    store.append_fixture_event(started).unwrap();
    let mut turn = event(&store, E::TurnStarted, 1);
    turn.attempt_id = Some(attempt.clone());
    turn.turn_id = Some(TurnId::new("\0".repeat(512)));
    store.append_fixture_event(turn).unwrap();
    request_with_identity(
        &store,
        0,
        None,
        RequestIdentity {
            attempt_id: attempt,
            turn: TurnId::new("\0".repeat(512)),
            retry_number: 0,
        },
    );
    let source = store.observation_read_cut().unwrap();
    let projection = TraceProjection::at_cut(&store, &source).unwrap();
    let original = projection.page(None, 32).unwrap();
    let position = record_of(&original, TraceKind::Request).position.clone();
    let interests = vec![position; TRACE_REFRESH_LIMIT];
    let snapshot = quiet_snapshot(&store);
    let mut offset = 0;
    let mut replies = 0;
    while offset < interests.len() {
        let mut page = original.clone();
        let refreshed = projection
            .refresh_page(&mut page, &interests[offset..], Some(&snapshot))
            .unwrap();
        assert!(refreshed > 0);
        assert!(refreshed <= interests.len() - offset);
        assert_eq!(page.updates.len(), refreshed);
        assert!(page.updates.iter().all(|update| {
            update.location.attempt_id.as_ref().unwrap().as_str() == "\0".repeat(512)
        }));
        ensure_page_bound(&page).unwrap();
        offset += refreshed;
        replies += 1;
    }
    assert!(
        replies > 1,
        "escaped native identities must exercise actual bounded prefix paging"
    );
    assert_eq!(offset, TRACE_REFRESH_LIMIT);
    assert_eq!(store.observation_read_cut().unwrap(), source);
}

#[test]
fn trace_refresh_page_keeps_every_interest_at_its_captured_cut_after_later_terminal() {
    let store = store("conv_643280a1-d980-7f84-8f5c-72378e2a847c");
    start(&store);
    let request = request(&store, 0);
    let source = store.observation_read_cut().unwrap();
    let old = TraceProjection::at_cut(&store, &source).unwrap();
    let original = old.page(None, 32).unwrap();
    let record = record_of(&original, TraceKind::Request);
    let interests = vec![record.position.clone(); TRACE_REFRESH_LIMIT];
    let snapshot = quiet_snapshot(&store);
    completion(&store, &request, None, None, 3);
    let current = store.observation_read_cut().unwrap();
    assert_ne!(current, source);

    let mut page = original.clone();
    assert_eq!(
        old.refresh_page(&mut page, &interests, Some(&snapshot))
            .unwrap(),
        TRACE_REFRESH_LIMIT
    );
    assert_eq!(page.read_cut, original.read_cut);
    assert_eq!(page.updates.len(), TRACE_REFRESH_LIMIT);
    assert!(
        page.updates
            .iter()
            .all(|update| update.state == record.state && update.timing == record.timing)
    );

    let fresh = TraceProjection::at_cut(&store, &current).unwrap();
    let mut page = fresh.page(None, 32).unwrap();
    assert_eq!(
        fresh
            .refresh_page(&mut page, &interests, Some(&snapshot))
            .unwrap(),
        TRACE_REFRESH_LIMIT
    );
    assert!(page.updates.iter().all(|update| update.state == TraceState::Completed && update.timing.ended_at.is_some()));
    assert_eq!(store.observation_read_cut().unwrap(), current);
}

// ---------------------------------------------------------------------------
// Safety
// ---------------------------------------------------------------------------

#[test]
fn frozen_input_exposes_continuation_scope_without_opaque_replay_state() {
    use crate::session_view::trace_observation::{history_page, history_value_read};
    use base64::Engine as _;
    let store = store("conv_61fd83b0-2f3a-70b6-8e4d-8c9e2a5d7103");
    start(&store);
    let frozen = request_with_private_continuation(&store);
    let cut = TraceProjection::new(&store).unwrap().history_cut().unwrap();
    let sequence = request_record_of(&page(&store), &frozen)
        .position
        .sequence()
        .unwrap();
    let request = format!("trace.records.{sequence}.detail.request");
    let value = |domain: &str, item, path: &[&str]| {
        let path: Vec<_> = path.iter().map(|part| (*part).to_owned()).collect();
        let chunk = history_value_read(
            &store,
            &cut,
            &format!("{request}.{domain}"),
            item,
            &path,
            (0, 65_536),
        )
        .unwrap();
        assert!(chunk.next_offset.is_none());
        let bytes = base64::engine::general_purpose::STANDARD
            .decode(chunk.bytes_base64)
            .unwrap();
        serde_json::from_slice::<serde_json::Value>(&bytes).unwrap()
    };
    let source = frozen.continuation_source.unwrap().request_id;
    assert_eq!(
        value("input_header.continuation.source_request_id", 0, &[]),
        source.as_str()
    );
    let messages = history_page(&store, &cut, &format!("{request}.messages"), 0, 8).unwrap();
    let assistant = messages
        .items
        .iter()
        .find(|item| item.value.as_ref().unwrap()["role"] == "assistant")
        .unwrap();
    let reasoning = value("messages", assistant.offset, &["blocks", "0"]);
    assert_eq!(reasoning["text_absent"], true);
    assert_eq!(reasoning["has_provider_state"], true);
    assert!(
        !value("messages", assistant.offset, &[])
            .to_string()
            .contains(PROVIDER_CONTINUATION)
    );
}

#[test]
fn the_inspection_allowlist_exposes_session_facts_and_withholds_infrastructure() {
    let store = store("conv_61fd83b0-2f3a-70b6-8e4d-8c9e2a5d7103");
    start(&store);
    let frozen = request_with_private_continuation(&store);
    let call = bash_call("call-allowlist");
    propose_tool_call(&store, frozen.provisional_message_id.as_str(), &call, 4);
    failure(&store, &frozen, ModelErrorKind::Authentication);
    append(
        &store,
        E::ToolExecutionStarted {
            tool_call_id: call.id.clone(),
            tool_id: call.tool_id.clone(),
        },
        5,
    );
    settle_tool_call(
        &store,
        frozen.provisional_message_id.as_str(),
        "allowlist-result",
        &call,
        ToolExecutionResult {
            todo_effects: Vec::new(),
            deliveries: Vec::new(),
            status: ToolExecutionStatus::Failed {
                error: "exit status 2".into(),
            },
            content: vec![ToolResultContent::Text(TextBlock {
                text: "command not found".into(),
            })],
            duration_ms: 12,
            exit_code: Some(2),
            artifacts: vec![],
            truncation: None,
            workflow: None,
            managed_output: Some(Box::new(
                rustx_transcript::tools::types::ManagedOutputContinuation::Complete {
                    locator: std::path::PathBuf::from(MANAGED_OUTPUT_LOCATOR),
                },
            )),
        },
        7,
    );

    let projected = page(&store);
    let record = request_record_of(&projected, &frozen);
    let request_detail = detail_of(&store, &record.id);
    let tool_detail = detail_of(&store, &record_of(&projected, TraceKind::Tool).id);
    let mut payload = serde_json::to_value(&projected).unwrap();
    assert!(
        payload
            .as_object_mut()
            .unwrap()
            .remove("read_cut")
            .is_some()
    );
    let exposed = format!(
        "{}{}{}",
        serde_json::to_string(&payload).unwrap(),
        serde_json::to_string(&request_detail).unwrap(),
        serde_json::to_string(&tool_detail).unwrap()
    );

    for present in [
        SYSTEM_PROMPT,
        TOOL_DESCRIPTION,
        "ls -la",
        "command not found",
        "exit status 2",
        "temperature",
        MANAGED_OUTPUT_LOCATOR,
    ] {
        assert!(exposed.contains(present), "withheld {present}");
    }

    for absent in [
        PROVIDER_CREDENTIAL,
        MCP_CREDENTIAL,
        EXECUTOR_ENVIRONMENT,
        PROVIDER_CONTINUATION,
        "api_key",
        "authorization",
        "executor_env",
        "capability_revision",
        "context_generation",
        "runtime_resource_revision",
        "\"input\":",
        "\"images\":",
        "system_sections",
        "surface_revision",
    ] {
        assert!(!exposed.contains(absent), "leaked {absent}");
    }

    let request = request_detail.request.as_ref().unwrap();
    assert_eq!(request.options.len(), 1, "only the allowlisted option");
    assert_eq!(request.options[0].name, "temperature");
    assert_eq!(
        request.omitted_option_count, 3,
        "the omission is visible without naming what was omitted"
    );
    assert_eq!(
        request.failure.as_ref().unwrap().kind,
        ModelErrorKind::Authentication
    );
}

#[test]
fn oversized_values_are_explicitly_truncated() {
    let store = store("conv_be417d20-6ab4-70a2-8b23-30c4e8f95cd2");
    start(&store);
    let frozen = request(&store, 0);
    let call = ToolCall {
        id: ToolCallId::new("call-oversized"),
        tool_id: ToolId::new("tool-bash"),
        name: "bash".into(),
        arguments: serde_json::json!({ "command": "x".repeat(200_000) }),
        arguments_error: None,
    };
    propose_tool_call(&store, frozen.provisional_message_id.as_str(), &call, 4);
    completion(&store, &frozen, None, None, 4);
    append(
        &store,
        E::ToolExecutionStarted {
            tool_call_id: call.id.clone(),
            tool_id: call.tool_id.clone(),
        },
        5,
    );
    let projected = page(&store);
    let detail = detail_of(&store, &record_of(&projected, TraceKind::Tool).id);
    let tool = detail.tool.as_ref().unwrap();
    assert!(
        tool.arguments.as_ref().unwrap().truncated,
        "oversized arguments say so"
    );
    let source = tool.source.as_ref().unwrap();
    assert!(source.text.truncated);
    assert!(source.text.text.len() <= TRACE_DETAIL_TEXT_BYTES);
    assert!(serde_json::to_vec(&detail).unwrap().len() <= TRACE_DETAIL_BYTES);

    let bounded = TraceText::bounded(&"界".repeat(10_000), TRACE_DETAIL_TEXT_BYTES);
    assert!(bounded.truncated);
    assert!(bounded.text.len() <= TRACE_DETAIL_TEXT_BYTES);
}

#[test]
fn record_bounds_account_for_escaping_and_omit_oversized_identities() {
    let store = store("conv_480c9ce8-b0e2-70c4-882d-ae5878fe0801");
    start(&store);
    request(&store, 0);
    let mut record = page(&store).records.pop().unwrap();
    let escaped = "\0".repeat(600);
    record.location.attempt_id = Some(AttemptId::new(escaped.clone()));
    record.location.step_id = Some(TurnId::new(escaped.clone()));
    record.native_id = Some(escaped.clone());
    record.message_id = Some(MessageId::new(escaped.clone()));
    record.calls = (0..8)
        .map(|_| TraceToolCall {
            call_id: Some(ToolCallId::new(escaped.clone())),
            tool_id: Some(ToolId::new(escaped.clone())),
            name: Some("x".repeat(4096)),
            occurrence: crate::observation::tool::ViewToolOccurrence {
                locator: rustx_observation::content::CanonicalContentLocator::ByMessageId {
                    message_id: MessageId::new("bounded-fixture"),
                },
                block_index: ContentBlockIndex::new(0),
            },
            fields: Vec::new(),
        })
        .collect();
    let request = record.request.as_mut().unwrap();
    request.request_id = Some(RequestId::new(escaped.clone()));
    request.assistant_message_id = Some(MessageId::new(escaped));
    request.model = Some("\0".repeat(4096));
    record.attachments.push(TraceArtifact {
        artifact_id: ArtifactId::new("oversized".repeat(1000)),
        image: true,
        name: None,
        mime_type: None,
    });
    bound_record(&mut record);
    assert!(record.truncated);
    assert_eq!(
        record.attachments,
        [] as [crate::observation::trace::types::TraceArtifact; 0]
    );
    assert!(record.location.attempt_id.is_none());
    assert!(serde_json::to_vec(&record).unwrap().len() <= TRACE_RECORD_BYTES);
}

#[test]
fn request_failure_preserves_native_cancellation_and_timeout_classes() {
    for (kind, state) in [
        (ModelErrorKind::Cancelled, TraceState::Cancelled),
        (ModelErrorKind::Timeout, TraceState::TimedOut),
    ] {
        let store = store("conv_05d689cd-d3ca-7d01-8056-d79aaff8d9da");
        start(&store);
        let frozen = request(&store, 0);
        failure(&store, &frozen, kind);
        assert_eq!(page(&store).records.last().unwrap().state, state);
    }
}

#[test]
fn live_labels_require_exact_runtime_identity_and_never_supply_timing() {
    use crate::observation::capability_source::CapabilityView;
    use crate::session_view::projection::LiveProjection;
    use crate::session_view::snapshot::ViewJob;
    use rustx_transcript::tools::background::BackgroundLifecycle;
    let store = store("conv_da5c0fef-42f3-73f9-8f7f-b6878d9b0cbd");
    start(&store);
    let mut snapshot = LiveProjection::new(
        store.conversation_id().clone(),
        vec![],
        CapabilityView {
            revision: CapabilityRevision::new(1),
            tools: vec![],
            available_tools: vec![],
            skills: vec![],
            sources: vec![],
        },
        None,
    )
    .snapshot()
    .unwrap()
    .0;
    let mut record = TraceProjection::new(&store)
        .unwrap()
        .page(None, 32)
        .unwrap()
        .records
        .remove(0);
    record.kind = TraceKind::Background;
    record.native_id = Some("exec_db47f954-a31a-74a3-8706-22baacdc0747".into());
    snapshot.trace.records = vec![record];
    snapshot.jobs.push(ViewJob {
        deferred_fields: Vec::new(),
        bash: None,
        handle: crate::runtime::identity::JobId::FIRST,
        job_id: crate::runtime::identity::ToolExecutionId::new(
            "exec_68344812-64a3-79bc-815f-6c3b32dfac91",
        ),
        tool_id: Some(ToolId::new("same-tool")),
        tool_name: "same-name".into(),
        state: BackgroundLifecycle::Running,
        progress: None,
        result: None,
    });
    repair_live(&mut snapshot);
    assert_eq!(
        snapshot.trace.records[0].state,
        TraceState::Incomplete,
        "a different execution identity proves nothing"
    );
    snapshot.jobs[0].job_id =
        crate::runtime::identity::ToolExecutionId::new("exec_db47f954-a31a-74a3-8706-22baacdc0747");
    repair_live(&mut snapshot);
    assert_eq!(snapshot.trace.records[0].state, TraceState::Running);
    assert_eq!(
        snapshot.trace.records[0].timing.duration_ms, None,
        "running is not a duration"
    );
    snapshot.trace.records[0].state = TraceState::OutcomeUnknown;
    repair_live(&mut snapshot);
    assert_eq!(
        snapshot.trace.records[0].state,
        TraceState::OutcomeUnknown,
        "a durable terminal wins over a current label"
    );
}

#[test]
#[allow(clippy::too_many_lines)]
fn older_records_are_repaired_and_settle_by_identity() {
    use crate::observation::capability_source::CapabilityView;
    use crate::runtime::identity::{RuntimeResourceRevision, ToolExecutionId};
    use crate::runtime::workflow::read_model::{WorkflowRunView, WorkflowState};
    use crate::session_view::projection::LiveProjection;
    use crate::session_view::snapshot::ViewJob;
    use rustx_transcript::runtime::workflow::{WorkflowId, WorkflowRunId};
    use rustx_transcript::tools::background::BackgroundLifecycle;
    let store = store("conv_7cc9b826-cbd4-78d6-87f0-53569f654a7b");
    let execution = ToolExecutionId::new("exec_6600d36f-a2f9-7057-8735-85a8c316b8af");
    let workflow = WorkflowId::parse("old-workflow").unwrap();
    let run = WorkflowRunId {
        conversation_id: store.conversation_id().clone(),
        origin: (AttemptId::new("attempt-a")).into(),
        invocation: 1,
    };
    append(
        &store,
        E::BackgroundExecutionCommitted {
            intent: rustx_transcript::tools::background::JobIntent::Continue,
            execution_id: execution.clone(),
            job_id: crate::runtime::identity::JobId::FIRST,
            invocation_id: rustx_transcript::tools::types::ToolInvocationId::Agent {
                call_id: ToolCallId::new("background-call"),
            },
            tool_id: ToolId::new("tool"),
            tool_name: "tool".into(),
        },
        0,
    );
    append(
        &store,
        E::WorkflowStarted {
            deadline: None,
            tool_call_id: Some(ToolCallId::new("workflow-call")),
            workflow_id: workflow.clone(),
            run_id: run.clone(),
        },
        1,
    );
    let positions: Vec<_> = page(&store)
        .records
        .iter()
        .map(|record| record.position.clone())
        .collect();
    for n in 2..70 {
        append(&store, E::TurnStarted, n);
    }
    let mut snapshot = LiveProjection::new(
        store.conversation_id().clone(),
        vec![],
        CapabilityView {
            revision: CapabilityRevision::new(1),
            tools: vec![],
            available_tools: vec![],
            skills: vec![],
            sources: vec![],
        },
        None,
    )
    .snapshot()
    .unwrap()
    .0;
    snapshot.jobs.push(ViewJob {
        deferred_fields: Vec::new(),
        bash: None,
        handle: crate::runtime::identity::JobId::FIRST,
        job_id: execution.clone(),
        tool_id: Some(ToolId::new("tool")),
        tool_name: "tool".into(),
        state: BackgroundLifecycle::Running,
        progress: None,
        result: None,
    });
    snapshot.workflows.runs.push(WorkflowRunView {
        deadline: None,
        id: run.clone(),
        workflow_id: workflow.clone(),
        program_digest: "digest".into(),
        resource_revision: RuntimeResourceRevision::new(1),
        tool_call_id: Some(ToolCallId::new("workflow-call")),
        state: WorkflowState::Running,
        instances: vec![],
        omitted_instances: 0,
        steps_consumed: 0,
        steps_max: 10,
        agents_consumed: 0,
        model_calls_consumed: 0,
    });
    let projection = TraceProjection::new(&store).unwrap();
    snapshot.trace = projection.page(None, 32).unwrap();
    assert!(
        snapshot
            .trace
            .records
            .iter()
            .all(|record| !positions.contains(&record.position)),
        "the old records are outside the newest window"
    );

    let inactive = projection.refresh(&positions, None).unwrap();
    assert!(
        inactive
            .iter()
            .all(|update| update.state == TraceState::Incomplete),
        "a durable start alone stays incomplete without a live view"
    );
    let live = projection.refresh(&positions, Some(&snapshot)).unwrap();
    assert!(
        live.iter()
            .all(|update| update.state == TraceState::Running)
    );
    assert!(
        live.iter()
            .all(|update| update.timing.duration_ms.is_none())
    );

    append(
        &store,
        E::BackgroundTerminalPublished {
            execution_id: execution,
            message_id: MessageId::new("terminal"),
            state: rustx_events::types::BackgroundTerminalState::Succeeded,
        },
        100,
    );
    append(
        &store,
        E::WorkflowCompleted {
            workflow_id: workflow,
            run_id: run,
        },
        101,
    );
    assert_eq!(
        projection.refresh(&positions, Some(&snapshot)).unwrap(),
        live,
        "the captured cut cannot see later terminals"
    );
    let settled = TraceProjection::new(&store)
        .unwrap()
        .refresh(&positions, Some(&snapshot))
        .unwrap();
    assert_eq!(settled.len(), 2);
    assert!(
        settled
            .iter()
            .all(|update| update.state == TraceState::Completed
                && update.timing.duration_ms == Some(100_000))
    );
}

#[test]
fn canonical_tool_artifacts_merge_by_identity_with_first_occurrence_typing() {
    use rustx_transcript::message::content::{FileReference, ImageReference};
    let store = store("conv_ac56fc5d-a6f5-7885-8745-ac1fad19bb38");
    start(&store);
    let file = |id: &str| FileReference {
        artifact_id: ArtifactId::new(id),
        name: Some("report.png".into()),
        mime_type: Some("application/octet-stream".into()),
        description: Some("producer metadata".into()),
    };
    for (index, content) in [
        vec![],
        vec![ToolResultContent::Image(ImageReference {
            artifact_id: ArtifactId::new("artifact-one"),
            alt: None,
        })],
    ]
    .into_iter()
    .enumerate()
    {
        let call = ToolCall {
            id: ToolCallId::new(format!("artifact-call-{index}")),
            tool_id: ToolId::new("artifact-tool"),
            name: "files".into(),
            arguments: serde_json::json!({}),
            arguments_error: None,
        };
        let owner = format!("artifact-owner-{index}");
        propose_tool_call(&store, &owner, &call, 1);
        append(
            &store,
            E::ToolExecutionStarted {
                tool_call_id: call.id.clone(),
                tool_id: call.tool_id.clone(),
            },
            2,
        );
        settle_tool_call(
            &store,
            &owner,
            &format!("artifact-result-{index}"),
            &call,
            ToolExecutionResult {
                todo_effects: Vec::new(),
                deliveries: Vec::new(),
                status: ToolExecutionStatus::Success,
                content,
                duration_ms: 0,
                exit_code: None,
                artifacts: vec![file("artifact-one"), file("artifact-two")],
                truncation: None,
                workflow: None,
                managed_output: None,
            },
            3,
        );
        let projected = page(&store);
        let record = projected
            .records
            .iter()
            .find(|record| {
                record
                    .tool
                    .as_ref()
                    .is_some_and(|view| view.call_id.as_ref() == Some(&call.id))
            })
            .unwrap();
        assert_eq!(
            record
                .attachments
                .iter()
                .map(|artifact| artifact.artifact_id.as_str())
                .collect::<Vec<_>>(),
            ["artifact-one", "artifact-two"]
        );
        assert_eq!(
            record.attachments[0].image,
            index == 1,
            "canonical block type owns image typing, not the filename"
        );
        assert!(!record.attachments[1].image);
    }
}

#[test]
#[allow(clippy::too_many_lines)]
fn identity_bounds_make_canonical_trace_details_explicitly_partial() {
    use rustx_transcript::message::content::{FileReference, ImageReference};
    for oversized in [false, true] {
        let store = store("conv_ac56fc5d-a6f5-7885-8745-ac1fad19bb38");
        let identity = if oversized {
            "x".repeat(crate::observation::trace::bounds::TRACE_IDENTITY_BYTES + 1)
        } else {
            "valid-identity".to_owned()
        };
        let image = ImageReference {
            artifact_id: ArtifactId::new(&identity),
            alt: None,
        };
        let file = FileReference {
            artifact_id: ArtifactId::new(&identity),
            name: None,
            mime_type: None,
            description: None,
        };
        store
            .accept_inbound(rustx_session::InboundDraft {
                message_id: Some(MessageId::new("bounded-user")),
                source: rustx_transcript::message::types::UserSource::Human,
                kind: rustx_transcript::message::types::InboundKind::Message,
                content: vec![
                    UserContentBlock::Text(TextBlock {
                        text: "retained".into(),
                    }),
                    UserContentBlock::Image(image.clone()),
                    UserContentBlock::File(file.clone()),
                ],
                timestamp: timestamp(0),
                correlation: None,
            })
            .unwrap();
        let batch = store.select_pending_batch().unwrap().unwrap();
        start(&store);
        store
            .adopt_pending_batch(batch.watermark, Some(AttemptId::new("attempt-a")))
            .unwrap();
        let frozen = request_with_tools(
            &store,
            0,
            Some(vec![ModelToolDefinition {
                id: ToolId::new(&identity),
                name: "historical".into(),
                description: "frozen".into(),
                input_schema: serde_json::json!({}).into(),
            }]),
        );
        let call = bash_call("bounded-call");
        propose_tool_call(&store, frozen.provisional_message_id.as_str(), &call, 3);
        append(
            &store,
            E::ToolExecutionStarted {
                tool_call_id: call.id.clone(),
                tool_id: call.tool_id.clone(),
            },
            4,
        );
        settle_tool_call(
            &store,
            frozen.provisional_message_id.as_str(),
            "bounded-result",
            &call,
            ToolExecutionResult {
                todo_effects: Vec::new(),
                deliveries: Vec::new(),
                status: ToolExecutionStatus::Success,
                content: vec![
                    ToolResultContent::Image(image.clone()),
                    ToolResultContent::File(file),
                ],
                duration_ms: 0,
                exit_code: None,
                artifacts: vec![],
                truncation: None,
                workflow: None,
                managed_output: None,
            },
            5,
        );
        let assistant_id = MessageId::new("bounded-assistant");
        let mut bounded_call = bash_call(&identity);
        bounded_call.tool_id = ToolId::new(&identity);
        store
            .append_canonical_with_event(
                &MessageBlock::Assistant(AssistantMessageBlock {
                    aborted: false,
                    id: assistant_id.clone(),
                    content: vec![
                        AssistantContentBlock::ToolCall(bounded_call),
                        AssistantContentBlock::Image(image),
                    ],
                }),
                event(
                    &store,
                    E::AssistantMessageCommitted {
                        aborted: false,
                        message_id: assistant_id.clone(),
                    },
                    6,
                ),
            )
            .unwrap();
        let projected = page(&store);
        let user = detail_of(&store, &record_of(&projected, TraceKind::User).id);
        assert_eq!(user.messages[0].truncated, oversized);
        assert_eq!(user.messages[0].blocks.len(), if oversized { 1 } else { 3 });
        let request = detail_of(&store, &record_of(&projected, TraceKind::Request).id)
            .request
            .unwrap();
        assert_eq!(request.tools_truncated, oversized);
        assert_eq!(request.tools.len(), usize::from(!oversized));
        assert_eq!(request.messages[0].truncated, oversized);
        let tool_detail = detail_of(&store, &record_of(&projected, TraceKind::Tool).id);
        assert!(!tool_detail.truncated);
        let tool = tool_detail.tool.unwrap();
        let tool = tool.result.unwrap();
        assert_eq!(tool.blocks_truncated, oversized);
        assert_eq!(tool.blocks.len(), if oversized { 0 } else { 2 });
        let record = projected
            .records
            .iter()
            .find(|record| record.message_id.as_ref() == Some(&assistant_id))
            .unwrap();
        assert_eq!(record.truncated, oversized);
        let assistant = detail_of(&store, &record.id);
        assert_eq!(assistant.messages[0].truncated, oversized);
        assert_eq!(
            assistant.messages[0].blocks.len(),
            if oversized { 0 } else { 2 }
        );
    }
}

#[test]
fn managed_storage_failure_diagnostics_preserve_native_execution_facts() {
    use crate::tools::managed_output::ManagedToolOutput;
    use crate::tools::output::{ForegroundOutputCapture, continuation_for_capture};
    let private_path = "temporary-output-allocation";
    for available in [false, true] {
        let store = store("conv_ac56fc5d-a6f5-7885-8745-ac1fad19bb38");
        let directory = tempfile::tempdir().unwrap();
        let output = ManagedToolOutput::new(
            store.conversation_id().clone(),
            directory.path().join(private_path.trim_start_matches('/')),
        )
        .unwrap();
        if available {
            output.fail_writes_after(0);
        } else {
            output.set_force_open_failures(true);
        }
        let mut capture = ForegroundOutputCapture::with_limit(1);
        let diagnostic = capture.push("retained output", &output).unwrap_err();
        let captured = capture.finish(false);
        start(&store);
        let call = bash_call("storage-failure");
        propose_tool_call(&store, "storage-owner", &call, 2);
        append(
            &store,
            E::ToolExecutionStarted {
                tool_call_id: call.id.clone(),
                tool_id: call.tool_id.clone(),
            },
            3,
        );
        settle_tool_call(
            &store,
            "storage-owner",
            "storage-result",
            &call,
            ToolExecutionResult {
                todo_effects: Vec::new(),
                deliveries: Vec::new(),
                status: ToolExecutionStatus::Failed {
                    error: diagnostic.clone(),
                },
                content: vec![],
                duration_ms: 0,
                exit_code: None,
                artifacts: vec![],
                truncation: None,
                workflow: None,
                managed_output: continuation_for_capture(&captured, available, Some(&diagnostic))
                    .map(Box::new),
            },
            4,
        );
        let detail = detail_of(&store, &record_of(&page(&store), TraceKind::Tool).id);
        let result = detail.tool.as_ref().unwrap().result.as_ref().unwrap();
        assert_eq!(result.outcome, TraceToolOutcome::Failed);
        assert_eq!(result.detail.as_ref().unwrap().text, diagnostic);
        let managed = result.managed_output.as_ref().unwrap();
        assert!(!managed.complete);
        assert_eq!(managed.available, available);
        assert_eq!(managed.diagnostic.as_ref().unwrap().text, diagnostic);
        assert_eq!(managed.locator, captured.output_locator);
        if available {
            assert!(diagnostic.contains("test-forced output write failure"));
        } else {
            assert!(diagnostic.contains("test-forced output open failure"));
            assert!(
                serde_json::to_string(&detail)
                    .unwrap()
                    .contains("test-forced output open failure")
            );
        }
    }
}

#[test]
fn mandatory_tool_identities_bound_whole_details_and_historical_result_blocks() {
    for oversized in [None, Some("call"), Some("tool")] {
        let store = store("conv_ac56fc5d-a6f5-7885-8745-ac1fad19bb38");
        start(&store);
        let sentinel =
            "opaque-identity-".repeat(crate::observation::trace::bounds::TRACE_IDENTITY_BYTES);
        let mut call = bash_call("ordinary-call");
        if oversized == Some("call") {
            call.id = ToolCallId::new(&sentinel);
        }
        if oversized == Some("tool") {
            call.tool_id = ToolId::new(&sentinel);
        }
        let frozen = request(&store, 0);
        propose_tool_call(&store, frozen.provisional_message_id.as_str(), &call, 3);
        completion(&store, &frozen, None, None, 4);
        append(
            &store,
            E::ToolExecutionStarted {
                tool_call_id: call.id.clone(),
                tool_id: call.tool_id.clone(),
            },
            5,
        );
        settle_tool_call(
            &store,
            frozen.provisional_message_id.as_str(),
            "identity-result",
            &call,
            ToolExecutionResult {
                todo_effects: Vec::new(),
                deliveries: Vec::new(),
                status: ToolExecutionStatus::Success,
                content: vec![],
                duration_ms: 1,
                exit_code: None,
                artifacts: vec![],
                truncation: None,
                workflow: None,
                managed_output: None,
            },
            6,
        );
        append_in_step(&store, E::TurnStarted, 7, "2");
        let next = request_with(&store, "2", 0, "next", &[]);
        let projected = page(&store);
        let detail = detail_of(&store, &record_of(&projected, TraceKind::Tool).id);
        assert_eq!(detail.kind, TraceKind::Tool);
        assert_eq!(detail.truncated, oversized.is_some());
        assert_eq!(detail.tool.is_none(), oversized.is_some());
        assert!(!serde_json::to_string(&detail).unwrap().contains(&sentinel));
        let record = projected
            .records
            .iter()
            .find(|r| {
                r.request
                    .as_ref()
                    .is_some_and(|r| r.request_id.as_ref() == Some(&next.request_id))
            })
            .unwrap();
        let detail = detail_of(&store, &record.id);
        let message = detail
            .request
            .as_ref()
            .unwrap()
            .messages
            .iter()
            .find(|m| m.role == TraceMessageRole::Tool)
            .unwrap();
        assert_eq!(message.truncated, oversized.is_some());
        assert_eq!(message.blocks.len(), usize::from(oversized.is_none()));
        assert!(!serde_json::to_string(&detail).unwrap().contains(&sentinel));
        if let Some(tool) = detail_of(&store, &record_of(&projected, TraceKind::Tool).id).tool {
            assert_eq!(tool.call_id, call.id);
            assert_eq!(tool.tool_id, call.tool_id);
        }
    }
}

#[test]
fn managed_output_locators_and_diagnostics_are_exact_recorded_facts() {
    use rustx_transcript::tools::types::ManagedOutputContinuation as M;
    let locator =
        std::path::PathBuf::from("/private/rustx-managed-output/example/tasks/result.output");
    let diagnostic = format!(
        "cannot append {}: recorded storage failure",
        locator.display()
    );
    for continuation in [
        M::Complete {
            locator: locator.clone(),
        },
        M::Partial {
            locator: locator.clone(),
            diagnostic: diagnostic.clone(),
        },
        M::Unavailable {
            diagnostic: diagnostic.clone(),
        },
    ] {
        let complete = matches!(continuation, M::Complete { .. });
        let available = !matches!(continuation, M::Unavailable { .. });
        let store = store("conv_ac56fc5d-a6f5-7885-8745-ac1fad19bb38");
        start(&store);
        let call = bash_call("locator-call");
        propose_tool_call(&store, "locator-owner", &call, 2);
        append(
            &store,
            E::ToolExecutionStarted {
                tool_call_id: call.id.clone(),
                tool_id: call.tool_id.clone(),
            },
            3,
        );
        settle_tool_call(
            &store,
            "locator-owner",
            "locator-result",
            &call,
            ToolExecutionResult {
                todo_effects: Vec::new(),
                deliveries: Vec::new(),
                status: ToolExecutionStatus::Failed {
                    error: diagnostic.clone(),
                },
                content: vec![],
                duration_ms: 1,
                exit_code: None,
                artifacts: vec![],
                truncation: None,
                workflow: None,
                managed_output: Some(Box::new(continuation)),
            },
            4,
        );
        let detail = detail_of(&store, &record_of(&page(&store), TraceKind::Tool).id);
        let result = detail.tool.as_ref().unwrap().result.as_ref().unwrap();
        let output = result.managed_output.as_ref().unwrap();
        assert_eq!(output.complete, complete);
        assert_eq!(output.available, available);
        assert_eq!(output.locator.as_ref(), available.then_some(&locator));
        assert_eq!(
            output.diagnostic.as_ref().map(|d| d.text.as_str()),
            (!complete).then_some(diagnostic.as_str())
        );
        assert_eq!(result.detail.as_ref().unwrap().text, diagnostic);
        let wire = serde_json::to_value(&detail).unwrap();
        assert_eq!(
            wire["tool"]["result"]["managed_output"]["locator"],
            if available {
                serde_json::json!(locator)
            } else {
                serde_json::Value::Null
            }
        );
    }
}

#[test]
fn mandatory_request_identities_bound_the_entire_request_detail() {
    let bound = crate::observation::trace::bounds::TRACE_IDENTITY_BYTES;
    for (attempt_len, step_len) in [(bound + 1, 1), (1, bound + 1), (bound / 2, bound / 2)] {
        let store = store("conv_ac56fc5d-a6f5-7885-8745-ac1fad19bb38");
        let identity = RequestIdentity {
            attempt_id: AttemptId::new("a".repeat(attempt_len)),
            turn: TurnId::new("s".repeat(step_len)),
            retry_number: 0,
        };
        let prepared = prepared_request(&store, 0, None, identity);
        store.open_request_turn(&prepared).unwrap();
        let snapshot = commit_request(&store, prepared, &[]);
        let record = record_of(&page(&store), TraceKind::Request).clone();
        let detail = detail_of(&store, &record.id);
        assert!(detail.truncated);
        assert!(detail.request.is_none());
        assert!(
            !serde_json::to_string(&detail)
                .unwrap()
                .contains(snapshot.request_id.as_str())
        );
    }
}

fn context_message(id: &str, source: UserSource, kind: ContextKind, text: &str) -> MessageBlock {
    MessageBlock::User(UserMessageBlock {
        id: MessageId::new(id),
        content: vec![UserContentBlock::Text(TextBlock { text: text.into() })],
        source,
        kind: InboundKind::Context(kind),
        timestamp: None,
    })
}

fn runtime_context(id: &str, kind: ContextKind, text: &str) -> MessageBlock {
    context_message(id, UserSource::Runtime, kind, text)
}

fn extension_context(id: &str, extension: &str, text: &str) -> MessageBlock {
    context_message(
        id,
        UserSource::Extension {
            contributor: CertifiedExtensionIdentity::new(extension).expect("extension identity"),
        },
        ContextKind::ExtensionEnvironment,
        text,
    )
}

fn extension_source(extension: &str) -> TraceContextSource {
    TraceContextSource::CertifiedExtension {
        contributor: CertifiedExtensionIdentity::new(extension).expect("extension identity"),
    }
}

fn goal_status(objective: &str) -> ContextKind {
    ContextKind::GoalStatus(Box::new(rustx_transcript::goal::GoalSnapshot {
        reference: rustx_transcript::goal::GoalRef {
            id: "goal-1".into(),
            revision: 3,
        },
        objective: objective.to_owned(),
        phase: rustx_transcript::goal::GoalPhase::Active,
        activation: rustx_transcript::goal::GoalActivation::Armed,
        blocked_reason: None,
        autonomous_round_budget: 8,
        autonomous_rounds_consumed: 2,
        origin: rustx_transcript::goal::GoalOrigin::RuntimeControl,
        last_round_message_id: None,
    }))
}

fn identity_of(turn: &str, retry: u32) -> RequestIdentity {
    RequestIdentity {
        attempt_id: AttemptId::new("attempt-a"),
        turn: TurnId::new(turn),
        retry_number: retry,
    }
}

fn request_with(
    store: &rustx_session::Session,
    turn: &str,
    retry: u32,
    prompt: &str,
    context: &[MessageBlock],
) -> RequestSnapshot {
    let mut prepared = prepared_request(store, retry, None, identity_of(turn, retry));
    prompt.clone_into(&mut prepared.effective_system_prompt);
    prepared.request_context_ids = context.iter().map(|message| message.id().clone()).collect();
    prepared.contributions = context
        .iter()
        .filter_map(|message| {
            let MessageBlock::User(user) = message else {
                return None;
            };
            let InboundKind::Context(metadata) = &user.kind else {
                return None;
            };
            let producer = match &user.source {
                UserSource::Runtime => {
                    crate::runtime::identity::ContextContributorIdentity::Native(
                        metadata.native_contribution_owner()?.0,
                    )
                }
                UserSource::Extension { contributor } => {
                    crate::runtime::identity::ContextContributorIdentity::CertifiedExtension(
                        contributor.clone(),
                    )
                }
                _ => return None,
            };
            prepared.context_generation.contributors.push(
                rustx_transcript::context::assembly::ContributorGeneration {
                    identity: producer.clone(),
                    attestation: None,
                },
            );
            Some(rustx_model::context::contribution::ContributionStart {
                message_id: user.id.clone(),
                producer,
                metadata: metadata.clone(),
                presentation: None,
                emissions: vec![],
                opportunities:
                    rustx_model::context::contribution::ContributionOpportunities::default(),
                post_tool_batch_anchor: None,
            })
        })
        .collect();
    commit_request(store, prepared, context)
}

fn system_of(page: &TracePage, index: usize) -> TraceSystemPromptPresentation {
    page.records
        .iter()
        .filter(|record| record.kind == TraceKind::Request)
        .nth(index)
        .expect("a request record")
        .request
        .as_ref()
        .expect("a request summary")
        .system_prompt
        .clone()
}

fn context_of(page: &TracePage, index: usize) -> Vec<TraceContextPresentation> {
    page.records
        .iter()
        .filter(|record| record.kind == TraceKind::Request)
        .nth(index)
        .expect("a request record")
        .request
        .as_ref()
        .expect("a request summary")
        .context_additions
        .clone()
}

#[test]
fn system_prompt_state_follows_the_previous_actual_request() {
    let store = store("conv_5f1d0f60-2f4e-7a11-9b02-6b8cf1a0d301");
    start(&store);
    let first = request_with(&store, "1", 0, "prompt-A", &[]);
    completion(&store, &first, None, None, 4);
    append_in_step(&store, E::TurnStarted, 4, "2");
    let second = request_with(&store, "2", 0, "prompt-A", &[]);
    completion(&store, &second, None, None, 6);
    append_in_step(&store, E::TurnStarted, 5, "3");
    let third = request_with(&store, "3", 0, "prompt-B", &[]);
    completion(&store, &third, None, None, 8);

    let projected = page(&store);
    assert_eq!(
        system_of(&projected, 0).state,
        TraceSystemPromptState::Initial
    );
    assert_eq!(
        system_of(&projected, 1).state,
        TraceSystemPromptState::Unchanged
    );
    assert_eq!(
        system_of(&projected, 2).state,
        TraceSystemPromptState::Changed
    );
    assert!(system_of(&projected, 1).preview.is_none());
    assert_eq!(
        system_of(&projected, 0).preview.unwrap().text,
        "prompt-A",
        "the request that introduced the prompt previews it"
    );
    assert_eq!(system_of(&projected, 2).preview.unwrap().text, "prompt-B");
}

#[test]
fn a_fresh_step_at_retry_zero_is_still_compared_with_the_previous_request() {
    let store = store("conv_61ab8f2c-9d7a-7c41-8f13-2a9c0e5f1b22");
    start(&store);
    let first = request_with(&store, "1", 0, "prompt-A", &[]);
    completion(&store, &first, None, None, 4);
    append(&store, E::TurnCompleted, 5);
    append_in_step(&store, E::TurnStarted, 6, "2");
    let second = request_with(&store, "2", 0, "prompt-B", &[]);
    append_in_step(
        &store,
        E::ModelRequestCompleted {
            owner: rustx_model::snapshot::ModelRequestOwner::Agent {
                identity: second.identity.clone(),
            },
            request_id: second.request_id.clone(),
            finish_reason: ModelFinishReason::Stop,
            usage: None,
            generation: None,
        },
        9,
        "2",
    );

    let projected = page(&store);
    assert_eq!(second.identity.retry_number, 0);
    assert_eq!(
        system_of(&projected, 1).state,
        TraceSystemPromptState::Changed,
        "a new Step's initial request still has a previous actual request"
    );
}

#[test]
fn a_page_boundary_cannot_turn_changed_into_initial() {
    let store = store("conv_7c4f2b80-1e55-7d20-8a64-0cb4e2d7f911");
    start(&store);
    let first = request_with(&store, "1", 0, "prompt-A", &[]);
    completion(&store, &first, None, None, 4);
    append_in_step(&store, E::TurnStarted, 4, "2");
    let second = request_with(&store, "2", 0, "prompt-B", &[]);
    completion(&store, &second, None, None, 6);

    let whole = page(&store);
    let read = TraceProjection::new(&store).unwrap();
    let newest = read.page(None, 1).unwrap();
    assert_eq!(newest.records.len(), 1);
    let only = newest.records[0]
        .request
        .as_ref()
        .expect("the newest row is the second request");
    assert_eq!(only.request_id, Some(second.request_id));
    assert_eq!(
        only.system_prompt.state,
        TraceSystemPromptState::Changed,
        "the predecessor is outside this page, not outside history"
    );
    assert_eq!(only.system_prompt, system_of(&whole, 1));
}

#[test]
fn historical_system_classification_survives_reopen_and_later_requests() {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("conversation.sqlite");
    let id = ConversationId::new("conv_9b2e77c4-53a0-7ef1-8d26-41ba7c0e5d38");
    let store = Session::open(id.clone(), &path).unwrap();
    store.initialize(&[]).unwrap();
    start(&store);
    let first = request_with(&store, "1", 0, "prompt-A", &[]);
    completion(&store, &first, None, None, 4);
    append_in_step(&store, E::TurnStarted, 4, "2");
    let second = request_with(&store, "2", 0, "prompt-B", &[]);
    completion(&store, &second, None, None, 6);
    let historical = page(&store);

    append_in_step(&store, E::TurnStarted, 5, "3");
    let third = request_with(&store, "3", 0, "prompt-C", &[]);
    completion(&store, &third, None, None, 8);
    let extended = page(&store);
    assert_eq!(system_of(&extended, 0), system_of(&historical, 0));
    assert_eq!(system_of(&extended, 1), system_of(&historical, 1));
    assert_eq!(
        system_of(&extended, 2).state,
        TraceSystemPromptState::Changed
    );

    drop(store);
    let reopened = Session::open(id, &path).unwrap();
    assert_eq!(page(&reopened).records, extended.records);
}

#[test]
fn canonical_context_is_projected_from_the_frozen_request_identities() {
    let store = store("conv_2d90c1af-6b34-7a05-8e77-9f1c4b6a2e50");
    start(&store);
    let context = [
        runtime_context("ctx-goal", goal_status("ship the release"), "Goal: active"),
        runtime_context(
            "ctx-observation",
            ContextKind::RuntimeToolObservation,
            "The tool batch settled.",
        ),
        extension_context(
            "ctx-environment",
            "vendor.observability",
            "Environment facts.",
        ),
    ];
    let frozen = request_with(&store, "1", 0, "prompt-A", &context);
    completion(&store, &frozen, None, None, 8);

    let additions = context_of(&page(&store), 0);
    assert_eq!(
        additions
            .iter()
            .map(|addition| addition
                .message_id
                .as_ref()
                .expect("exact normal Context identity")
                .as_str()
                .to_owned())
            .collect::<Vec<_>>(),
        vec!["ctx-goal", "ctx-observation", "ctx-environment"],
        "the frozen snapshot order is preserved exactly"
    );
    assert_eq!(
        additions
            .iter()
            .map(|addition| addition.context_kind)
            .collect::<Vec<_>>(),
        vec![
            TraceContextKind::GoalStatus,
            TraceContextKind::RuntimeToolObservation,
            TraceContextKind::ExtensionEnvironment,
        ]
    );
    assert_eq!(
        additions
            .iter()
            .map(|addition| addition.source.clone())
            .collect::<Vec<_>>(),
        vec![
            TraceContextSource::Runtime,
            TraceContextSource::Runtime,
            extension_source("vendor.observability"),
        ],
        "provenance is the canonical message's own UserSource, not the family"
    );
    for addition in &additions {
        assert!(!addition.truncated);
        assert_eq!(
            addition.attachments,
            [] as [crate::observation::trace::types::TraceArtifact; 0]
        );
    }
    assert_eq!(additions[0].preview.as_ref().unwrap().text, "Goal: active");
    let wire = serde_json::to_string(&page(&store)).unwrap();
    assert!(!wire.contains("ship the release"));
    assert!(!wire.contains("autonomous_round_budget"));
}

#[test]
fn retry_and_recovery_requests_introduce_no_duplicate_context() {
    let store = store("conv_4e77b013-8c2a-7f39-9d54-3b6a1c8e70df");
    start(&store);
    let introduced = [runtime_context(
        "ctx-observation",
        ContextKind::RuntimeToolObservation,
        "The tool batch settled.",
    )];
    let first = request_with(&store, "1", 0, "prompt-A", &introduced);
    failure(&store, &first, ModelErrorKind::Transport);
    schedule_retry(&store, &first);
    let retry = request_with(&store, "1", 1, "prompt-A", &[]);
    failure(&store, &retry, ModelErrorKind::ContextWindowExceeded);
    schedule_retry(&store, &retry);
    let recovery = request_with(&store, "1", 2, "prompt-A", &[]);
    completion(&store, &recovery, None, None, 10);

    let projected = page(&store);
    assert_eq!(context_of(&projected, 0).len(), 1);
    assert_eq!(
        context_of(&projected, 1),
        [] as [crate::observation::trace::types::TraceContextPresentation; 0]
    );
    assert_eq!(
        context_of(&projected, 2),
        [] as [crate::observation::trace::types::TraceContextPresentation; 0]
    );
    assert_eq!(
        serde_json::to_string(&projected)
            .unwrap()
            .matches("ctx-observation")
            .count(),
        1,
        "the identity appears at exactly one request boundary"
    );
}

#[test]
fn compaction_and_request_only_input_never_become_context_facts() {
    use rustx_model::input::{
        CarryoverBlockKind, CarryoverOmissionCounts, RenderedCarryoverRecord,
        RenderedCarryoverText, RenderedUnresolvedOutputCarryover, RequestOnlyInsertionAnchor,
        UnresolvedOutputSettlement,
    };
    let store = store("conv_8a15d3e9-70cb-7c62-8b90-5e24f7c1a063");
    start(&store);
    let introduced = [extension_context(
        "ctx-environment",
        "vendor.observability",
        "Environment facts.",
    )];
    let first = request_with(&store, "1", 0, "prompt-A", &introduced);
    completion(&store, &first, None, None, 4);
    append(
        &store,
        E::CompactionStarted {
            operation_id: crate::runtime::identity::CompactionOperationId::new(
                "fixture-compaction",
            ),
            mode: rustx_events::context::operation::CompactionMode::Blocking,
        },
        5,
    );

    let stream = crate::runtime::identity::PublicationStreamId::new("stream-1");
    append_in_step(&store, E::TurnStarted, 4, "2");
    let mut prepared = prepared_request(&store, 1, None, identity_of("2", 0));
    "prompt-A".clone_into(&mut prepared.effective_system_prompt);
    prepared.unresolved_output_carryover_source = Some(stream.clone());
    prepared.unresolved_output_carryover = Some(RenderedUnresolvedOutputCarryover {
        source_stream_id: stream,
        source_settlement: UnresolvedOutputSettlement::Incomplete,
        records: vec![RenderedCarryoverRecord::Text(RenderedCarryoverText {
            kind: CarryoverBlockKind::Text,
            text: Some("unresolved-output-carryover".to_owned()),
            omitted_prefix_bytes: 0,
            omitted_detail_bytes: 0,
        })],
        omitted_blocks: CarryoverOmissionCounts::default(),
    });
    prepared.unresolved_output_carryover_anchor = Some(RequestOnlyInsertionAnchor::AfterCanonical);
    let second = commit_request(&store, prepared, &[]);
    completion(&store, &second, None, None, 9);

    let projected = page(&store);
    assert_eq!(context_of(&projected, 0).len(), 1);
    assert!(
        context_of(&projected, 1).is_empty(),
        "request-only carryover is never canonical Context presentation"
    );
    let detail = detail_of(
        &store,
        &projected
            .records
            .iter()
            .filter(|record| record.kind == TraceKind::Request)
            .nth(1)
            .unwrap()
            .id,
    );
    let carryover = detail
        .request
        .as_ref()
        .unwrap()
        .messages
        .iter()
        .find(|message| {
            matches!(
                message.provenance,
                crate::observation::trace::TraceInputProvenance::RequestOnly
            )
        })
        .expect("the request-only item remains request detail");
    assert!(carryover.message_id.is_none());
    assert_eq!(carryover.role, TraceMessageRole::User);
    let compaction = record_of(&projected, TraceKind::Compaction);
    assert!(compaction.request.is_none());
    assert_eq!(
        serde_json::to_string(&projected)
            .unwrap()
            .matches("ctx-environment")
            .count(),
        1
    );
}

#[test]
fn context_presentation_is_reproducible_and_bounded() {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("conversation.sqlite");
    let id = ConversationId::new("conv_ce31f6a8-2b74-7d09-8a15-6c0fb3e94d27");
    let store = Session::open(id.clone(), &path).unwrap();
    store.initialize(&[]).unwrap();
    start(&store);
    let context: Vec<MessageBlock> = (0..(TRACE_SUMMARY_CONTEXT + 8))
        .map(|index| {
            extension_context(
                &format!("ctx-{index:03}"),
                "vendor.observability",
                &"E".repeat(8_000),
            )
        })
        .collect();
    let frozen = request_with(&store, "1", 0, "prompt-A", &context);
    completion(&store, &frozen, None, None, 8);

    let projected = page(&store);
    let record = record_of(&projected, TraceKind::Request);
    let summary = record.request.as_ref().unwrap();
    assert!(summary.context_truncated);
    assert_ne!(
        summary.context_additions,
        [] as [crate::observation::trace::types::TraceContextPresentation; 0]
    );
    assert!(
        serde_json::to_vec(&summary.context_additions)
            .unwrap()
            .len()
            <= TRACE_SUMMARY_CONTEXT_BYTES
    );
    assert!(serde_json::to_vec(record).unwrap().len() <= TRACE_RECORD_BYTES);
    assert!(serde_json::to_vec(&projected).unwrap().len() <= TRACE_PAGE_BYTES);
    for (index, addition) in summary.context_additions.iter().enumerate() {
        assert_eq!(
            addition
                .message_id
                .as_ref()
                .expect("exact normal Context identity")
                .as_str(),
            format!("ctx-{index:03}")
        );
    }
    drop(store);
    let reopened = Session::open(id, &path).unwrap();
    assert_eq!(page(&reopened).records, projected.records);
}

#[test]
fn an_oversized_context_identity_is_omitted_whole() {
    let store = store("conv_0f6b52d7-9a48-7bc3-8e01-74d3fa26c519");
    start(&store);
    let oversized = "x".repeat(crate::observation::trace::bounds::TRACE_IDENTITY_BYTES + 1);
    let context = [
        extension_context(&oversized, "vendor.observability", "Oversized."),
        extension_context("ctx-kept", "vendor.observability", "Kept."),
    ];
    let frozen = request_with(&store, "1", 0, "prompt-A", &context);
    completion(&store, &frozen, None, None, 8);

    let projected = page(&store);
    let summary = record_of(&projected, TraceKind::Request)
        .request
        .as_ref()
        .unwrap()
        .clone();
    assert!(summary.context_truncated);
    assert_eq!(summary.context_additions.len(), 2);
    let deferred = &summary.context_additions[0];
    assert!(deferred.message_id.is_none());
    assert!(matches!(
        deferred.locator,
        rustx_observation::content::CanonicalContentLocator::ByLedgerPosition { .. }
    ));
    let original_identity = deferred
        .fields
        .iter()
        .find_map(|field| match field {
            TraceFieldSource::Content {
                field: TraceFieldKind::MessageId,
                binding,
            } => Some(binding),
            _ => None,
        })
        .expect("positive original canonical identity remains selected");
    assert_eq!(
        original_identity.source_path.as_deref(),
        Some(&["id".to_owned()][..])
    );
    assert_eq!(summary.context_total, 2);
    assert!(summary.context_next_offset.is_none());
    assert_eq!(
        summary.context_additions[1]
            .message_id
            .as_ref()
            .expect("exact normal Context identity")
            .as_str(),
        "ctx-kept"
    );
    assert!(
        !serde_json::to_string(&projected)
            .unwrap()
            .contains(&oversized[..64])
    );
}

#[test]
fn request_scoped_context_that_is_not_an_admitted_context_fact_never_commits() {
    let store = store("conv_36c0a4e1-8f27-7d5a-9b34-1e78cd05f2a6");
    start(&store);
    let ordinary = MessageBlock::User(UserMessageBlock {
        id: MessageId::new("not-context"),
        content: vec![UserContentBlock::Text(TextBlock {
            text: "An ordinary inbound message.".into(),
        })],
        source: UserSource::Human,
        kind: InboundKind::Message,
        timestamp: None,
    });
    let mut prepared = prepared_request(&store, 0, None, identity_of("1", 0));
    prepared.request_context_ids = vec![MessageId::new("not-context")];
    let error = store
        .commit_model_turn_start(std::slice::from_ref(&ordinary), &prepared, timestamp(2))
        .expect_err("the durable start transition rejects it");
    assert!(matches!(
        error,
        StoreError::InvalidReference(ref detail)
            if detail.contains("canonical context has no accepted contribution record")
    ));
    assert!(
        !page(&store)
            .records
            .iter()
            .any(|record| record.kind == TraceKind::Request)
    );
}

#[test]
#[allow(clippy::too_many_lines)]
fn tool_owned_domains_carry_their_exact_originating_tool_call() {
    let store = store("conv_a7f34b28-5c91-7e06-8d42-3fb8c0e17d54");
    start(&store);
    append(
        &store,
        E::BackgroundExecutionCommitted {
            intent: rustx_transcript::tools::background::JobIntent::Continue,
            job_id: crate::runtime::identity::JobId::FIRST,
            execution_id: crate::runtime::identity::ToolExecutionId::new(
                "exec_6600d36f-a2f9-7057-8735-85a8c316b8af",
            ),
            invocation_id: rustx_transcript::tools::types::ToolInvocationId::Agent {
                call_id: ToolCallId::new("call-background"),
            },
            tool_id: ToolId::new("tool-shared"),
            tool_name: "shared".into(),
        },
        2,
    );
    let subagent =
        crate::runtime::identity::SubagentId::for_conversation(store.conversation_id(), 1);
    let mut ownership = event(
        &store,
        E::SubagentOwnershipCommitted {
            task_name: Some(
                rustx_events::runtime::subagent::AgentTaskName::parse("shared_1").unwrap(),
            ),
            subagent_id: subagent.clone(),
            child_agent_id: crate::runtime::identity::AgentId::new("agent-child"),
            child_conversation_id: ConversationId::new("conv_1d5e2a90-7b41-7c38-8a02-64f0be93c175"),
            origin: rustx_events::runtime::subagent::AgentActivationOrigin::CreationTool {
                delivery: None,
                invocation_id: rustx_transcript::tools::types::ToolInvocationId::Agent {
                    call_id: ToolCallId::new("call-subagent"),
                },
            },
            agent: "shared".into(),
            definition_digest: "digest".into(),
            profile_digest: "profile".into(),
            admitted_authority: None,
            expires_at: chrono::Utc::now() + chrono::TimeDelta::hours(1),
            parent_agent_id: crate::runtime::identity::AgentId::new("agent-parent"),
            ownership: rustx_events::types::SubagentOwnershipKind::Normal,
            workspace: std::path::PathBuf::from("/workspace"),
        },
        3,
    );
    ownership.event_id = EventId::new(format!("subagent-committed-event:{subagent}"));
    let mut resumed_ownership = ownership.clone();
    let mut client_ownership = ownership.clone();
    let (ownership, authority) =
        crate::local_runtime::session::tests::deletion_tests::admit_agent(ownership);
    store.admit_agent_fixture(ownership, &authority).unwrap();
    append(
        &store,
        E::WorkflowStarted {
            deadline: None,
            tool_call_id: Some(ToolCallId::new("call-workflow")),
            workflow_id: rustx_transcript::runtime::workflow::WorkflowId::parse("shared").unwrap(),
            run_id: rustx_transcript::runtime::workflow::WorkflowRunId {
                conversation_id: store.conversation_id().clone(),
                origin: (AttemptId::new("attempt-a")).into(),
                invocation: 1,
            },
        },
        4,
    );

    let finish = |activation| {
        let (report, event) = rustx_session::sqlite::test_support::success_publication(
            &store,
            activation,
            &crate::runtime::identity::AgentId::new("agent-child"),
            "done",
        );
        store.accept_subagent_terminal(report, event).unwrap();
    };
    finish(&subagent);
    let next_activation =
        crate::runtime::identity::SubagentId::for_conversation(store.conversation_id(), 2);
    if let E::SubagentOwnershipCommitted {
        subagent_id,
        origin,
        ..
    } = &mut resumed_ownership.event
    {
        *subagent_id = next_activation.clone();
        *origin = rustx_events::runtime::subagent::AgentActivationOrigin::MessageTool {
            delivery: None,
            invocation_id: rustx_transcript::tools::types::ToolInvocationId::Agent {
                call_id: ToolCallId::new("call-message"),
            },
        };
    }
    resumed_ownership.event_id =
        EventId::new(format!("subagent-committed-event:{next_activation}"));
    if let E::SubagentOwnershipCommitted {
        child_agent_id,
        subagent_id,
        origin,
        ..
    } = &resumed_ownership.event
    {
        store
            .append_fixture_event(crate::runtime::subagent::admission_event(
                store.conversation_id(),
                child_agent_id,
                subagent_id,
                origin,
                rustx_events::types::AgentActivationAdmissionPhase::Reserved,
                timestamp(4),
            ))
            .unwrap();
    }
    store.append_fixture_event(resumed_ownership).unwrap();
    finish(&next_activation);
    let client_activation =
        crate::runtime::identity::SubagentId::for_conversation(store.conversation_id(), 3);
    if let E::SubagentOwnershipCommitted {
        subagent_id,
        origin,
        ..
    } = &mut client_ownership.event
    {
        *subagent_id = client_activation.clone();
        *origin = rustx_events::runtime::subagent::AgentActivationOrigin::ClientControl;
    }
    client_ownership.event_id =
        EventId::new(format!("subagent-committed-event:{client_activation}"));
    if let E::SubagentOwnershipCommitted {
        child_agent_id,
        subagent_id,
        origin,
        ..
    } = &client_ownership.event
    {
        store
            .append_fixture_event(crate::runtime::subagent::admission_event(
                store.conversation_id(),
                child_agent_id,
                subagent_id,
                origin,
                rustx_events::types::AgentActivationAdmissionPhase::Reserved,
                timestamp(4),
            ))
            .unwrap();
    }
    store.append_fixture_event(client_ownership).unwrap();
    let projected = page(&store);
    let activations: Vec<_> = projected
        .records
        .iter()
        .filter(|r| r.kind == TraceKind::Subagent)
        .collect();
    assert_eq!(activations.len(), 3);
    for activation in &activations {
        assert_eq!(
            activation
                .agent_id
                .as_ref()
                .map(crate::runtime::identity::AgentId::as_str),
            Some("agent-child")
        );
        assert!(activation.activation_id.is_some());
    }
    assert_ne!(activations[0].activation_id, activations[1].activation_id);
    for activation in &activations {
        let origin = activation
            .activation_origin
            .as_ref()
            .expect("frozen origin");
        assert_eq!(
            activation.originating_tool_call_id.as_ref(),
            origin.tool_call_id()
        );
    }
    let client = activations
        .iter()
        .find(|record| record.activation_id.as_ref() == Some(&client_activation))
        .unwrap();
    assert_eq!(
        client.activation_origin,
        Some(rustx_events::runtime::subagent::AgentActivationOrigin::ClientControl)
    );
    assert!(client.originating_tool_call_id.is_none());
    let resumed = activations
        .iter()
        .find(|record| record.activation_id.as_ref() == Some(&next_activation))
        .unwrap();
    assert_eq!(
        resumed
            .originating_tool_call_id
            .as_ref()
            .map(ToolCallId::as_str),
        Some("call-message")
    );
    let correlated = |kind| {
        record_of(&projected, kind)
            .originating_tool_call_id
            .clone()
            .map(|id| id.as_str().to_owned())
    };
    assert_eq!(
        correlated(TraceKind::Background).as_deref(),
        Some("call-background")
    );
    assert_eq!(
        correlated(TraceKind::Subagent).as_deref(),
        Some("call-subagent")
    );
    assert_eq!(
        correlated(TraceKind::Workflow).as_deref(),
        Some("call-workflow")
    );
    for record in &projected.records {
        if !matches!(
            record.kind,
            TraceKind::Background | TraceKind::Subagent | TraceKind::Workflow
        ) {
            assert!(record.originating_tool_call_id.is_none());
        }
    }
}

#[test]
fn tool_correlation_survives_paging_and_lifecycle_refresh() {
    let store = store("conv_b0925de4-4a13-7f87-8c56-2d7e9a0b1f64");
    start(&store);
    let frozen = request_with(
        &store,
        "1",
        0,
        "prompt-A",
        &[extension_context(
            "ctx-environment",
            "vendor.observability",
            "Environment facts.",
        )],
    );
    let call = bash_call("call-parent");
    propose_tool_call(&store, frozen.provisional_message_id.as_str(), &call, 4);
    completion(&store, &frozen, None, None, 4);
    append(
        &store,
        E::ToolExecutionStarted {
            tool_call_id: call.id.clone(),
            tool_id: call.tool_id.clone(),
        },
        5,
    );
    append(
        &store,
        E::BackgroundExecutionCommitted {
            intent: rustx_transcript::tools::background::JobIntent::Continue,
            job_id: crate::runtime::identity::JobId::FIRST,
            execution_id: crate::runtime::identity::ToolExecutionId::new(
                "exec_6600d36f-a2f9-7057-8735-85a8c316b8af",
            ),
            invocation_id: rustx_transcript::tools::types::ToolInvocationId::Agent {
                call_id: call.id.clone(),
            },
            tool_id: call.tool_id.clone(),
            tool_name: "bash".into(),
        },
        6,
    );

    let read = TraceProjection::new(&store).unwrap();
    let newest = read.page(None, 1).unwrap();
    let background = &newest.records[0];
    assert_eq!(background.kind, TraceKind::Background);
    assert!(
        !newest
            .records
            .iter()
            .any(|record| record.kind == TraceKind::Tool),
        "the parent Tool row is outside this page"
    );
    assert_eq!(
        background
            .originating_tool_call_id
            .as_ref()
            .map(ToString::to_string),
        Some("call-parent".to_owned())
    );

    let updates = read
        .refresh(
            &page(&store)
                .records
                .iter()
                .map(|record| record.position.clone())
                .collect::<Vec<_>>(),
            None,
        )
        .unwrap();
    let wire = serde_json::to_string(&updates).unwrap();
    for immutable in [
        "originating_tool_call_id",
        "system_prompt",
        "context_additions",
        "ctx-environment",
    ] {
        assert!(
            !wire.contains(immutable),
            "a lifecycle update must not repeat {immutable}"
        );
    }
    assert_eq!(
        page(&store)
            .records
            .iter()
            .find(|record| record.kind == TraceKind::Background)
            .and_then(|record| record.originating_tool_call_id.clone())
            .map(|id| id.as_str().to_owned()),
        Some("call-parent".to_owned()),
        "a refresh changes no immutable relation"
    );
}

fn quiet_snapshot(store: &rustx_session::Session) -> crate::session_view::snapshot::ViewSnapshot {
    use crate::observation::capability_source::CapabilityView;
    use crate::session_view::projection::LiveProjection;
    LiveProjection::new(
        store.conversation_id().clone(),
        vec![],
        CapabilityView {
            revision: CapabilityRevision::new(1),
            tools: vec![],
            available_tools: vec![],
            skills: vec![],
            sources: vec![],
        },
        None,
    )
    .snapshot()
    .unwrap()
    .0
}

fn related_request(store: &rustx_session::Session, retry: u32, prompt: &str) -> RequestSnapshot {
    let context = [
        runtime_context(
            &format!("ctx-{retry}-observation"),
            ContextKind::RuntimeToolObservation,
            "The tool batch settled.",
        ),
        extension_context(
            &format!("ctx-{retry}-environment"),
            "vendor.observability",
            "Environment facts.",
        ),
    ];
    if retry > 0 {
        append_in_step(
            store,
            E::TurnStarted,
            2 + i64::from(retry) * 2,
            &(retry + 1).to_string(),
        );
    }
    let frozen = request_with(store, &(retry + 1).to_string(), 0, prompt, &context);
    completion(store, &frozen, None, None, 3 + i64::from(retry) * 2);
    frozen
}

#[test]
fn a_lifecycle_refresh_resolves_no_immutable_presentation_relationship() {
    use super::summary::probe;
    let store = store("conv_7c1a0b52-3d68-7e41-9a07-2f5b8d6e04c3");
    start(&store);
    related_request(&store, 0, "prompt-A");
    let frozen = related_request(&store, 1, "prompt-B");
    let projection = TraceProjection::new(&store).unwrap();

    probe::reset();
    let page = projection.page(None, TRACE_PAGE_LIMIT).unwrap();
    let (system, context) = probe::counts();
    assert_eq!(system, 2, "each request row classifies its own predecessor");
    assert_eq!(context, 2, "each request row joins its own frozen Context");
    let record = page
        .records
        .iter()
        .filter(|record| record.kind == TraceKind::Request)
        .nth(1)
        .expect("the second request row");
    let summary = record.request.as_ref().expect("a request summary");
    assert_eq!(summary.system_prompt.state, TraceSystemPromptState::Changed);
    assert_eq!(summary.context_additions.len(), 2);

    probe::reset();
    let updates = projection
        .refresh(
            std::slice::from_ref(&record.position),
            Some(&quiet_snapshot(&store)),
        )
        .unwrap();
    assert_eq!(
        probe::counts(),
        (0, 0),
        "lifecycle refresh entered an immutable presentation path"
    );

    assert_eq!(updates.len(), 1);
    let update = &updates[0];
    assert_eq!(update.id, record.id);
    assert_eq!(update.state, TraceState::Completed);
    assert_eq!(update.timing, record.timing);
    assert!(
        update
            .request
            .as_ref()
            .expect("a request outcome")
            .failure_kind
            .is_none()
    );
    let wire = serde_json::to_string(update).unwrap();
    for immutable in [
        "system_prompt",
        "context_additions",
        "certified_extension",
        frozen.effective_system_prompt.as_str(),
    ] {
        assert!(!wire.contains(immutable), "lifecycle carried {immutable}");
    }
}

#[test]
fn refreshing_many_request_cursors_reconstructs_no_immutable_presentation() {
    use super::summary::probe;
    let store = store("conv_3b8e46d1-5f70-7c29-8d63-4a1e9c70b528");
    start(&store);
    for retry in 0..12 {
        related_request(&store, retry, &format!("prompt-{retry}"));
    }
    let projection = TraceProjection::new(&store).unwrap();
    let cursors: Vec<TraceCursor> = projection
        .page(None, TRACE_PAGE_LIMIT)
        .unwrap()
        .records
        .iter()
        .filter(|record| record.kind == TraceKind::Request)
        .map(|record| record.position.clone())
        .collect();
    assert_eq!(cursors.len(), 12);

    probe::reset();
    let quiet = quiet_snapshot(&store);
    let mut updates = Vec::new();
    for batch in cursors.chunks(TRACE_RECORD_LIMIT) {
        updates.extend(projection.refresh(batch, Some(&quiet)).unwrap());
    }
    assert_eq!(updates.len(), 12);
    assert_eq!(
        updates
            .iter()
            .map(|update| update.id.as_str())
            .collect::<Vec<_>>(),
        cursors
            .iter()
            .map(|cursor| cursor.0.as_str())
            .collect::<Vec<_>>()
    );
    assert_eq!(
        probe::counts(),
        (0, 0),
        "a wider interest set reintroduced immutable reconstruction"
    );
    assert!(
        projection
            .refresh(
                &vec![cursors[0].clone(); TRACE_RECORD_LIMIT + 1],
                Some(&quiet_snapshot(&store))
            )
            .is_err()
    );
}

#[test]
fn a_lifecycle_update_restates_its_summary_rows_mutable_facts_exactly() {
    let store = store("conv_9d47f0ba-1c35-7b84-8e20-6f3a5d1c9e74");
    start(&store);
    let frozen = related_request(&store, 0, "prompt-A");
    let call = bash_call("call-lifecycle");
    propose_tool_call(&store, frozen.provisional_message_id.as_str(), &call, 5);
    append(
        &store,
        E::ToolExecutionStarted {
            tool_call_id: call.id.clone(),
            tool_id: call.tool_id.clone(),
        },
        6,
    );
    settle_tool_call(
        &store,
        frozen.provisional_message_id.as_str(),
        "lifecycle-result",
        &call,
        ToolExecutionResult {
            todo_effects: Vec::new(),
            deliveries: Vec::new(),
            status: ToolExecutionStatus::Success,
            content: vec![ToolResultContent::Text(TextBlock {
                text: "done".into(),
            })],
            duration_ms: 12,
            exit_code: Some(0),
            artifacts: vec![],
            truncation: None,
            workflow: None,
            managed_output: None,
        },
        7,
    );

    let projection = TraceProjection::new(&store).unwrap();
    let page = projection.page(None, TRACE_PAGE_LIMIT).unwrap();
    let cursors: Vec<TraceCursor> = page
        .records
        .iter()
        .map(|record| record.position.clone())
        .collect();
    let updates = projection
        .refresh(&cursors, Some(&quiet_snapshot(&store)))
        .unwrap();

    assert_eq!(updates.len(), page.records.len());
    for (record, update) in page.records.iter().zip(&updates) {
        assert_eq!(update.id, record.id);
        assert_eq!(update.location, record.location);
        assert_eq!(update.state, record.state);
        assert_eq!(update.timing, record.timing);
        assert_eq!(update.message_id, record.message_id);
        assert_eq!(update.attachments, record.attachments);
        assert_eq!(update.truncated, record.truncated);
        assert_eq!(
            update.request.as_ref().map(|outcome| (
                outcome.failure_kind.clone(),
                outcome.usage.clone(),
                outcome.generation
            )),
            record.request.as_ref().map(|summary| (
                summary.failure_kind.clone(),
                summary.usage.clone(),
                summary.generation
            ))
        );
        assert_eq!(
            update.tool.as_ref().map(|outcome| (
                outcome.started,
                outcome.outcome,
                outcome.detail.clone()
            )),
            record.tool.as_ref().map(|summary| (
                summary.started,
                summary.outcome,
                summary.detail.clone()
            ))
        );
    }
    assert!(
        updates
            .iter()
            .any(|update| update.tool.is_some() && update.request.is_none()),
        "the Tool row's own outcome still travels"
    );
}

#[test]
fn two_certified_extensions_stay_distinguishable_by_exact_contributor_identity() {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("conversation.sqlite");
    let id = ConversationId::new("conv_5a2c7e93-4b16-7d80-9f35-8e07b2c4d169");
    let store = Session::open(id.clone(), &path).unwrap();
    store.initialize(&[]).unwrap();
    start(&store);
    let context = [
        runtime_context(
            "ctx-observation",
            ContextKind::RuntimeToolObservation,
            "The tool batch settled.",
        ),
        extension_context("ctx-extension-a", "vendor-a.environment", "Facts from A."),
        extension_context("ctx-extension-b", "vendor-b.environment", "Facts from B."),
    ];
    let frozen = request_with(&store, "1", 0, "prompt-A", &context);
    completion(&store, &frozen, None, None, 8);

    let additions = context_of(&page(&store), 0);
    assert_eq!(
        additions
            .iter()
            .map(|addition| addition
                .message_id
                .as_ref()
                .expect("exact normal Context identity")
                .as_str()
                .to_owned())
            .collect::<Vec<_>>(),
        vec!["ctx-observation", "ctx-extension-a", "ctx-extension-b"],
        "native order is exactly request_context_ids"
    );
    assert_eq!(
        additions
            .iter()
            .map(|addition| addition.context_kind)
            .collect::<Vec<_>>(),
        vec![
            TraceContextKind::RuntimeToolObservation,
            TraceContextKind::ExtensionEnvironment,
            TraceContextKind::ExtensionEnvironment,
        ]
    );
    assert_eq!(additions[0].source, TraceContextSource::Runtime);
    assert_eq!(
        additions[1].source,
        extension_source("vendor-a.environment")
    );
    assert_eq!(
        additions[2].source,
        extension_source("vendor-b.environment")
    );
    assert_ne!(
        additions[1].source, additions[2].source,
        "two extensions of one family must not collapse to one provenance"
    );
    let wire = serde_json::to_string(&page(&store)).unwrap();
    assert!(wire.contains("vendor-a.environment"));
    assert!(wire.contains("vendor-b.environment"));
    assert!(!wire.contains("agent_status_metadata"));
    let projected = page(&store);
    let record = record_of(&projected, TraceKind::Request);
    assert!(
        serde_json::to_vec(&record.request.as_ref().unwrap().context_additions)
            .unwrap()
            .len()
            <= TRACE_SUMMARY_CONTEXT_BYTES
    );
    assert!(serde_json::to_vec(record).unwrap().len() <= TRACE_RECORD_BYTES);

    drop(store);
    let reopened = Session::open(id, &path).unwrap();
    assert_eq!(
        context_of(&page(&reopened), 0),
        additions,
        "reopening the durable store reproduces the same typed provenance"
    );
}

fn agent_status_context_kind() -> ContextKind {
    ContextKind::AgentStatus(
        rustx_transcript::message::types::AgentStatusGenerationMetadata::new(
            timestamp(1),
            [rustx_transcript::message::types::AgentStatusModuleId::Time],
        )
        .unwrap(),
    )
}

#[test]
fn all_context_assembly_semantic_pairs_project_from_durable_request_start() {
    let store = store("conv_5a2c7e93-4b16-7d80-9f35-8e07b2c4d169");
    start(&store);
    let context = [
        runtime_context("goal", goal_status("ship"), "goal"),
        runtime_context("tool", ContextKind::RuntimeToolObservation, "tool"),
        runtime_context("status", agent_status_context_kind(), "status"),
        extension_context("extension", "vendor-a.environment", "extension"),
    ];
    let frozen = request_with(&store, "1", 0, "prompt", &context);
    let additions = context_of(&page(&store), 0);
    assert_eq!(
        additions
            .iter()
            .map(|item| item
                .message_id
                .clone()
                .expect("exact normal Context identity"))
            .collect::<Vec<_>>(),
        frozen.request_context_ids
    );
    assert_eq!(
        additions
            .iter()
            .map(|item| (item.source.clone(), item.context_kind))
            .collect::<Vec<_>>(),
        vec![
            (TraceContextSource::Runtime, TraceContextKind::GoalStatus),
            (
                TraceContextSource::Runtime,
                TraceContextKind::RuntimeToolObservation
            ),
            (TraceContextSource::Runtime, TraceContextKind::AgentStatus),
            (
                extension_source("vendor-a.environment"),
                TraceContextKind::ExtensionEnvironment
            ),
        ]
    );
}

fn assert_context_pair_rejected(source: UserSource, kind: ContextKind) {
    let store = store("conv_5a2c7e93-4b16-7d80-9f35-8e07b2c4d169");
    start(&store);
    let message = context_message(
        "contradictory-context",
        source.clone(),
        kind.clone(),
        "context",
    );
    let mut snapshot = prepared_request(&store, 0, None, identity_of("1", 0));
    snapshot.request_context_ids = vec![message.id().clone()];
    let producer = match source {
        UserSource::Extension { contributor } => {
            crate::runtime::identity::ContextContributorIdentity::CertifiedExtension(contributor)
        }
        _ => crate::runtime::identity::ContextContributorIdentity::Native(
            crate::runtime::identity::NativeContextContributor::RuntimeToolObservation,
        ),
    };
    snapshot.context_generation.contributors.push(
        rustx_transcript::context::assembly::ContributorGeneration {
            identity: producer.clone(),
            attestation: None,
        },
    );
    snapshot
        .contributions
        .push(rustx_model::context::contribution::ContributionStart {
            message_id: message.id().clone(),
            producer,
            metadata: kind,
            presentation: None,
            emissions: vec![],
            opportunities: rustx_model::context::contribution::ContributionOpportunities::default(),
            post_tool_batch_anchor: None,
        });
    assert!(matches!(
        store.commit_model_turn_start(&[message], &snapshot, timestamp(2)),
        Err(StoreError::InvalidReference(_))
    ));
    assert_eq!(
        store.read_request_snapshots(None, 10).unwrap().snapshots,
        [] as [crate::model::snapshot::RequestSnapshot; 0]
    );
}

#[test]
fn runtime_extension_environment_is_rejected_after_durable_request_start() {
    assert_context_pair_rejected(UserSource::Runtime, ContextKind::ExtensionEnvironment);
}

fn certified_source() -> UserSource {
    UserSource::Extension {
        contributor: CertifiedExtensionIdentity::new("vendor-a.environment").unwrap(),
    }
}

#[test]
fn extension_runtime_tool_observation_is_rejected_after_durable_request_start() {
    assert_context_pair_rejected(certified_source(), ContextKind::RuntimeToolObservation);
}

#[test]
fn extension_goal_status_is_rejected_after_durable_request_start() {
    assert_context_pair_rejected(certified_source(), goal_status("ship"));
}

#[test]
fn extension_agent_status_is_rejected_after_durable_request_start() {
    assert_context_pair_rejected(certified_source(), agent_status_context_kind());
}

#[test]
fn non_admitted_context_provenance_is_rejected_after_durable_request_start() {
    for source in [
        UserSource::Human,
        UserSource::Agent {
            agent_id: crate::runtime::identity::AgentId::new("agent-a"),
        },
        UserSource::Fleet,
        UserSource::ExternalSystem,
    ] {
        assert_context_pair_rejected(source, ContextKind::RuntimeToolObservation);
    }
}

#[test]
fn predecessor_presentation_state_matrix() {
    use super::oracle_summary::OriginalPreviousRequest as PreviousRequest;
    use TraceSystemPromptState as S;
    use TraceToolCatalogState as T;

    let store = store("conv_7c1a0b52-3d68-7e41-9a07-2f5b8d6e04c3");
    start(&store);
    let current = prepared_request(&store, 0, None, identity_of("1", 0));
    let mut predecessors = vec![
        (PreviousRequest::None, S::Initial, T::Initial),
        (
            PreviousRequest::Unavailable(current.request_id.clone()),
            S::PreviousUnavailable,
            T::PreviousUnavailable,
        ),
    ];
    for (prompt, tools) in [(false, false), (true, false), (false, true), (true, true)] {
        let mut previous = current.clone();
        if prompt {
            previous.effective_system_prompt.push_str("different");
        }
        if tools {
            previous.tool_definitions.clear();
        }
        predecessors.push((
            PreviousRequest::Frozen(Box::new(previous)),
            if prompt { S::Changed } else { S::Unchanged },
            if tools { T::Changed } else { T::Unchanged },
        ));
    }
    for (previous, prompt, tools) in predecessors {
        let (presentation, catalog) = previous.presentation(&current);
        assert_eq!((presentation.state, catalog), (prompt, tools));
    }
}

#[test]
fn shared_predecessor_compares_complete_prompt_and_tool_definitions() {
    use super::summary::probe;
    for (prompt_changed, tools_changed) in
        [(false, false), (true, false), (false, true), (true, true)]
    {
        let store = store("conv_7c1a0b52-3d68-7e41-9a07-2f5b8d6e04c3");
        start(&store);
        let prefix = "p".repeat(TRACE_DETAIL_TEXT_BYTES + 1);
        let mut first = prepared_request(&store, 0, None, identity_of("1", 0));
        first.effective_system_prompt = prefix.clone();
        first.tool_definitions[0].description = "t".repeat(TRACE_DETAIL_TEXT_BYTES + 1);
        first.tool_definitions[0].input_schema =
            serde_json::json!({"value": "s".repeat(8192)}).into();
        let first = commit_request(&store, first, &[]);
        completion(&store, &first, None, None, 4);
        append_in_step(&store, E::TurnStarted, 4, "2");
        let mut second = prepared_request(&store, 1, None, identity_of("2", 0));
        second.effective_system_prompt =
            format!("{prefix}{}", if prompt_changed { "different" } else { "" });
        second.tool_definitions.clone_from(&first.tool_definitions);
        if tools_changed {
            std::sync::Arc::make_mut(&mut second.tool_definitions[0].input_schema)["value"] =
                serde_json::json!(format!("{}different", "s".repeat(8192)));
        }
        let second = commit_request(&store, second, &[]);
        completion(&store, &second, None, None, 6);
        let projection = TraceProjection::new(&store).unwrap();
        probe::reset();
        let newest = projection.page(None, 1).unwrap();
        assert_eq!(probe::counts(), (1, 0));
        assert_eq!(probe::tool_count(), 1);
        let record = &newest.records[0];
        let summary = record.request.as_ref().unwrap();
        assert_eq!(summary.request_id, Some(second.request_id));
        assert_eq!(
            summary.predecessor,
            TraceRequestPredecessor::Available {
                request_id: Some(first.request_id.clone()),
                request_id_source: None
            }
        );
        assert_eq!(
            summary.system_prompt.state,
            if prompt_changed {
                TraceSystemPromptState::Changed
            } else {
                TraceSystemPromptState::Unchanged
            }
        );
        assert_eq!(
            summary.tool_catalog,
            if tools_changed {
                TraceToolCatalogState::Changed
            } else {
                TraceToolCatalogState::Unchanged
            }
        );
        probe::reset();
        let detail = projection.detail(&record.id).unwrap().unwrap();
        assert_eq!(probe::counts(), (1, 0));
        assert_eq!(probe::tool_count(), 0);
        assert!(crate::observation::trace::bounds::encoded_len(&detail) <= TRACE_DETAIL_BYTES);
        let detail = detail.request.unwrap();
        assert_eq!(detail.predecessor, summary.predecessor);
        assert!(detail.effective_system_prompt.truncated);
        let previous = detail.previous_system_prompt.unwrap();
        assert!(previous.truncated);
        assert_eq!(previous.text, detail.effective_system_prompt.text);
        probe::reset();
        projection
            .refresh(std::slice::from_ref(&record.position), None)
            .unwrap();
        assert_eq!(probe::counts(), (0, 0));
        assert_eq!(probe::tool_count(), 0);
        assert_eq!(
            store.request_snapshot_page_reads(),
            0,
            "no all-history snapshot reads"
        );
    }
}

#[test]
fn predecessor_prompt_bounds_are_independent_and_empty_is_available() {
    for (previous_long, current_long) in
        [(false, false), (true, false), (false, true), (true, true)]
    {
        let store = store("conv_7c1a0b52-3d68-7e41-9a07-2f5b8d6e04c3");
        start(&store);
        let long = "\u{0001}".repeat(TRACE_DETAIL_TEXT_BYTES + 2);
        let first = request_with(&store, "1", 0, if previous_long { &long } else { "" }, &[]);
        completion(&store, &first, None, None, 4);
        let initial = page(&store)
            .records
            .into_iter()
            .find(|r| r.kind == TraceKind::Request)
            .unwrap();
        assert_eq!(
            initial.request.as_ref().unwrap().predecessor,
            TraceRequestPredecessor::NotApplicable
        );
        assert_eq!(
            initial.request.as_ref().unwrap().tool_catalog,
            TraceToolCatalogState::Initial
        );
        assert!(
            detail_of(&store, &initial.id)
                .request
                .unwrap()
                .previous_system_prompt
                .is_none()
        );
        append_in_step(&store, E::TurnStarted, 4, "2");
        let second = request_with(&store, "2", 0, if current_long { &long } else { "" }, &[]);
        completion(&store, &second, None, None, 6);
        let newest = TraceProjection::new(&store).unwrap().page(None, 1).unwrap();
        let detail = detail_of(&store, &newest.records[0].id);
        assert!(crate::observation::trace::bounds::encoded_len(&detail) <= TRACE_DETAIL_BYTES);
        let request = detail.request.unwrap();
        assert_eq!(request.effective_system_prompt.truncated, current_long);
        let previous = request.previous_system_prompt.unwrap();
        assert_eq!(previous.truncated, previous_long);
        if !previous_long {
            assert_eq!(previous.text, "");
        }
    }
}

fn remove_retained_request_authority(connection: &rusqlite::Connection, request: &RequestId) {
    let deleted = connection
        .execute(
            "DELETE FROM documents WHERE kind='request' AND key=?1",
            [request.as_str()],
        )
        .unwrap();
    assert_eq!(deleted, 1);
}

/// T1-01/02/14: exercise real `SQLite` corruption, not an error synthesized by the
/// browser or a clock. Each mutation commits before the next exact read cut.
#[test]
fn unavailable_predecessor_and_durable_read_failure_are_distinct() {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("conversation.sqlite");
    let store = Session::open(
        ConversationId::new("conv_7c1a0b52-3d68-7e41-9a07-2f5b8d6e04c3"),
        &path,
    )
    .unwrap();
    store.initialize(&[]).unwrap();
    start(&store);
    let first = request_with(&store, "1", 0, "", &[]);
    completion(&store, &first, None, None, 4);
    append_in_step(&store, E::TurnStarted, 4, "2");
    let second = request_with(&store, "2", 0, "next", &[]);
    completion(&store, &second, None, None, 6);
    let projection = TraceProjection::new(&store).unwrap();
    let current = projection.page(None, 1).unwrap().records.remove(0);
    let connection = rusqlite::Connection::open(&path).unwrap();
    let original: String = connection
        .query_row(
            "SELECT content FROM documents WHERE kind='request' AND key=?1",
            [first.request_id.as_str()],
            |row| row.get(0),
        )
        .unwrap();
    connection.execute(
        "UPDATE documents SET content=json_set(content,'$.snapshot','{','$.summary','{') WHERE kind='request' AND key=?1",
        [first.request_id.as_str()],
    ).unwrap();
    assert!(
        projection.page(None, 1).is_err(),
        "corrupt consumed finite source evidence is an error"
    );
    assert!(
        projection.detail(&current.id).is_err(),
        "detail cannot downgrade the same error"
    );
    super::summary::probe::reset();
    assert_eq!(
        projection
            .refresh(std::slice::from_ref(&current.position), None)
            .unwrap()
            .len(),
        1
    );
    assert_eq!(super::summary::probe::counts(), (0, 0));
    assert_eq!(super::summary::probe::tool_count(), 0);
    connection
        .execute(
            "UPDATE documents SET content=?1 WHERE kind='request' AND key=?2",
            rusqlite::params![original, first.request_id.as_str()],
        )
        .unwrap();
    remove_retained_request_authority(&connection, &first.request_id);
    assert!(
        store
            .request_summary_header(&first.request_id, store.presentation_frontier().unwrap())
            .is_err(),
        "an orphan display index never substitutes for unavailable native input"
    );
    let newest = projection.page(None, 1).unwrap();
    let summary = newest.records[0].request.as_ref().unwrap();
    assert_eq!(
        summary.system_prompt.state,
        TraceSystemPromptState::PreviousUnavailable
    );
    assert_eq!(
        summary.tool_catalog,
        TraceToolCatalogState::PreviousUnavailable
    );
    assert_eq!(
        summary.predecessor,
        TraceRequestPredecessor::Unavailable {
            request_id: Some(first.request_id),
            request_id_source: None
        }
    );
    let detail = projection
        .detail(&current.id)
        .unwrap()
        .unwrap()
        .request
        .unwrap();
    assert_eq!(detail.predecessor, summary.predecessor);
    assert!(detail.previous_system_prompt.is_none());
}

#[test]
fn tool_summary_one_exact_proposal_and_no_lifecycle_resolution() {
    use super::summary::probe;
    let store = store("conv_b0925de4-4a13-7f87-8c56-2d7e9a0b1f64");
    start(&store);
    for (step, prefix) in [("1", "first"), ("2", "second")] {
        if step == "2" {
            append_in_step(&store, E::TurnStarted, 5, step);
        }
        let mut call = bash_call("reused-provider-call");
        call.arguments = serde_json::json!({"command": format!("{prefix}{}", "界".repeat(1000))});
        let id = MessageId::new(format!("assistant-{step}"));
        let mut proposal = event(
            &store,
            E::AssistantMessageCommitted {
                aborted: false,
                message_id: id.clone(),
            },
            6,
        );
        proposal.turn_id = Some(TurnId::new(step));
        store
            .append_canonical_with_event(
                &MessageBlock::Assistant(AssistantMessageBlock {
                    aborted: false,
                    id,
                    content: vec![AssistantContentBlock::ToolCall(call.clone())],
                }),
                proposal,
            )
            .unwrap();
        append_in_step(
            &store,
            E::ToolExecutionStarted {
                tool_call_id: call.id,
                tool_id: call.tool_id,
            },
            7,
            step,
        );
    }
    let projection = TraceProjection::new(&store).unwrap();
    probe::reset();
    let page = projection.page(None, 32).unwrap();
    let tools: Vec<_> = page
        .records
        .iter()
        .filter(|record| record.kind == TraceKind::Tool)
        .collect();
    assert_eq!(tools.len(), 2);
    assert_eq!(
        probe::proposal_count(),
        2,
        "one relationship per materialization, not per field"
    );
    for (record, prefix) in tools.iter().zip(["first", "second"]) {
        let tool = record.tool.as_ref().unwrap();
        assert_eq!(tool.name.as_deref(), Some("bash"));
        let arguments = tool.arguments.as_ref().unwrap();
        assert!(arguments.text.contains(prefix));
        assert!(arguments.text.len() <= crate::observation::trace::bounds::TRACE_PREVIEW_BYTES);
        assert!(arguments.truncated);
    }
    probe::reset();
    let single = projection.page(None, 1).unwrap();
    assert_eq!(single.records[0].kind, TraceKind::Tool);
    assert_eq!(probe::proposal_count(), 1);
    probe::reset();
    for _ in 0..3 {
        projection
            .refresh(
                &tools
                    .iter()
                    .map(|record| record.position.clone())
                    .collect::<Vec<_>>(),
                None,
            )
            .unwrap();
    }
    assert_eq!(
        probe::proposal_count(),
        0,
        "refresh never resolves immutable arguments"
    );
}

#[test]
fn lifecycle_location_preserves_bounded_escaped_native_identities() {
    let store = store("conv_5b2c8e14-7d3a-7f19-a0c6-2e9b41d7f3a9");
    let anchor = event(
        &store,
        E::AttemptStarted {
            attempt_id: AttemptId::new("attempt-a"),
        },
        0,
    );
    store.append_fixture_event(anchor).unwrap();
    let read = TraceProjection::new(&store).unwrap();
    let header = read.anchor_at(&TraceCursor::at(1)).unwrap().unwrap();
    let mut facts = read.anchor_facts(&header).unwrap();
    let escaped = "\u{0001}".repeat(crate::observation::trace::bounds::TRACE_IDENTITY_BYTES);
    facts.location.attempt_id = Some(AttemptId::new(escaped.clone()));
    facts.location.step_id = Some(TurnId::new(escaped.clone()));
    let update = facts.lifecycle().unwrap();
    assert_eq!(
        update.location.attempt_id,
        Some(AttemptId::new(escaped.clone()))
    );
    assert_eq!(update.location.step_id, Some(TurnId::new(escaped)));
    assert!(serde_json::to_vec(&update).unwrap().len() <= 8192);
    assert!(!update.truncated);
}

#[test]
fn adopted_agent_messages_expose_sender_without_mislabeling_human_or_mixed_batches() {
    let store = store("conv_5b2c8e14-7d3a-7f19-a0c6-2e9b41d7f3a8");
    let sender = crate::runtime::identity::AgentId::new("child-research");
    for (batch, sources) in [
        vec![UserSource::Agent {
            agent_id: sender.clone(),
        }],
        vec![UserSource::Human],
        vec![UserSource::Runtime],
        vec![UserSource::Human; 12],
        vec![
            UserSource::Agent {
                agent_id: sender.clone(),
            },
            UserSource::Human,
        ],
    ]
    .into_iter()
    .enumerate()
    {
        for (index, source) in sources.into_iter().enumerate() {
            store
                .accept_inbound(rustx_session::InboundDraft {
                    message_id: Some(MessageId::new(format!("input-{batch}-{index}"))),
                    source,
                    kind: InboundKind::Message,
                    content: vec![UserContentBlock::Text(TextBlock {
                        text: "identical preview".into(),
                    })],
                    timestamp: timestamp(0),
                    correlation: None,
                })
                .unwrap();
        }
        let pending = store.select_pending_batch().unwrap().unwrap();
        store.adopt_pending_batch(pending.watermark, None).unwrap();
    }
    let records: Vec<_> = page(&store)
        .records
        .into_iter()
        .filter(|record| matches!(record.kind, TraceKind::User | TraceKind::Context))
        .collect();
    assert_eq!(records.len(), 5);
    assert_eq!(
        records.iter().map(|record| record.kind).collect::<Vec<_>>(),
        vec![
            TraceKind::Context,
            TraceKind::User,
            TraceKind::Context,
            TraceKind::User,
            TraceKind::Context
        ]
    );
    assert_eq!(records[0].agent_id.as_ref(), Some(&sender));
    assert!(records[1].agent_id.is_none());
    assert!(records[2].agent_id.is_none());
    assert!(records[3].agent_id.is_none());
}

#[test]
fn child_lifecycle_repair_uses_exact_attempt_and_request_and_never_revives_terminal() {
    use crate::runtime::subagent::{AgentState, SubagentActivity};
    let store = store("conv_00000000-0000-7000-8000-000000000002");
    start(&store);
    let request = request(&store, 0);
    let mut agent: crate::session_view::snapshot::ViewAgent = serde_json::from_value(serde_json::json!({
        "title": "Child task", "parent_agent_id": "parent", "agent_id": "child", "child_conversation_id": "conv_00000000-0000-7000-8000-000000000002",
        "activation_id": "activation", "current_activation": "activation", "agent": "worker", "definition_digest": "d", "profile_digest": "p",
        "state": "active", "activation_state": "running", "started_at": "2026-10-10T00:00:00Z",
        "observation": { "revision": 1, "attempt_id": "attempt-a", "activity": { "type": "model", "request_id": request.request_id, "retry": 0 }, "counters": { "model_requests": 1, "model_retries": 0, "tool_executions": 0 } },
        "workspace": "/workspace"
    })).unwrap();
    let original = page(&store).records;
    let mut records = original.clone();
    repair_agent_records(&mut records, &agent);
    assert!(
        records
            .iter()
            .filter(|record| matches!(record.kind, TraceKind::Attempt | TraceKind::Request))
            .all(|record| record.state == TraceState::Running)
    );
    let projection = TraceProjection::new(&store).unwrap();
    let updates = projection
        .refresh_agent(
            &records
                .iter()
                .map(|record| record.position.clone())
                .collect::<Vec<_>>(),
            &agent,
        )
        .unwrap();
    assert_eq!(updates.len(), records.len());
    for update in updates {
        assert_eq!(
            update.state,
            records
                .iter()
                .find(|record| record.id == update.id)
                .unwrap()
                .state
        );
    }
    agent.observation.activity = SubagentActivity::Model {
        request_id: RequestId::new("different-request"),
        retry: 0,
    };
    records = original.clone();
    repair_agent_records(&mut records, &agent);
    assert_eq!(records.last().unwrap().state, TraceState::Incomplete);
    agent.observation.attempt_id = Some(AttemptId::new("later-attempt"));
    records = original.clone();
    repair_agent_records(&mut records, &agent);
    assert!(
        records
            .iter()
            .all(|record| record.state != TraceState::Running)
    );
    agent.observation.attempt_id = Some(AttemptId::new("attempt-a"));
    agent.state = AgentState::Unavailable;
    records = original.clone();
    repair_agent_records(&mut records, &agent);
    assert!(
        records
            .iter()
            .all(|record| record.state != TraceState::Running)
    );
    agent.state = AgentState::Active;
    records = original;
    records.last_mut().unwrap().state = TraceState::Failed;
    repair_agent_records(&mut records, &agent);
    assert_eq!(records.last().unwrap().state, TraceState::Failed);
}

fn reused_tool_history() -> (
    Session,
    rustx_session::observation::ObservationReadCut,
    ToolCall,
) {
    let store = store("conv_1c21f5be-5204-7123-aabd-32d315c81672");
    start(&store);
    let call = bash_call("reused-call");
    let mut first_cut = None;
    for index in 0..2048 {
        let message_id = MessageId::new(format!("assistant-{index}"));
        let mut committed = event(
            &store,
            E::AssistantMessageCommitted {
                aborted: false,
                message_id: message_id.clone(),
            },
            index + 4,
        );
        committed.turn_id = Some(TurnId::new(format!("step-{index}")));
        store
            .append_canonical_with_event(
                &MessageBlock::Assistant(AssistantMessageBlock {
                    aborted: false,
                    id: message_id,
                    content: vec![
                        AssistantContentBlock::Text(TextBlock {
                            text: "reasoning".into(),
                        }),
                        AssistantContentBlock::ToolCall(call.clone()),
                    ],
                }),
                committed,
            )
            .unwrap();
        if index == 0 {
            first_cut = Some(store.observation_read_cut().unwrap());
        }
        append_in_step(
            &store,
            E::ToolExecutionStarted {
                tool_call_id: call.id.clone(),
                tool_id: call.tool_id.clone(),
            },
            index + 5,
            &format!("step-{index}"),
        );
    }
    (store, first_cut.expect("first canonical native cut"), call)
}

fn native_numeric_tool_locator(store: &Session, locator: &TraceToolLocator) -> TraceToolLocator {
    let ledger_position = store
        .message_ledger_position(&MessageId::new("assistant-0"))
        .unwrap()
        .unwrap();
    TraceToolLocator {
        occurrence: crate::observation::tool::ViewToolOccurrence {
            locator: rustx_observation::content::CanonicalContentLocator::ByLedgerPosition {
                position: ledger_position,
            },
            block_index: locator.occurrence.block_index,
        },
        ..locator.clone()
    }
}

mod scale {
    use super::*;

    #[test]
    fn tool_locator_searches_complete_history_and_disambiguates_reused_call_ids() {
        let (store, first_cut, call) = reused_tool_history();
        let locator = TraceToolLocator {
            occurrence: crate::observation::tool::ViewToolOccurrence {
                locator: rustx_observation::content::CanonicalContentLocator::ByMessageId {
                    message_id: MessageId::new("assistant-0"),
                },
                block_index: ContentBlockIndex::new(1),
            },
            call_id: Some(call.id.clone()),
            tool_id: Some(call.tool_id.clone()),
        };
        assert!(
            TraceProjection::at_cut(&store, &first_cut)
                .unwrap()
                .locate_tool_at(&locator, &first_cut)
                .unwrap()
                .is_none(),
            "a proposal is not an execution at the captured cut"
        );
        let projection = TraceProjection::new(&store).unwrap();
        let latest = projection.page(None, TRACE_PAGE_LIMIT).unwrap();
        let location = projection.locate_tool(&locator).unwrap().unwrap();
        assert!(
            !latest
                .records
                .iter()
                .any(|record| record.id == location.record_id),
            "the located call was never in the latest page"
        );
        let numeric_locator = native_numeric_tool_locator(&store, &locator);
        assert_eq!(
            projection.locate_tool(&numeric_locator).unwrap().unwrap(),
            location,
            "both typed source locators resolve exactly one immutable native occurrence"
        );
        assert_eq!(location.page.records.last().unwrap().id, location.record_id);
        assert!(location.page.records.len() <= TRACE_PAGE_LIMIT);
        let record = location.page.records.last().unwrap();
        assert_eq!(record.location.step_id, Some(TurnId::new("step-0")));
        let detail = projection.detail(&location.record_id).unwrap().unwrap();
        assert_eq!(
            detail.tool.unwrap().arguments.unwrap().value["command"],
            call.arguments["command"]
        );
        let wrong_block = TraceToolLocator {
            occurrence: crate::observation::tool::ViewToolOccurrence {
                locator: rustx_observation::content::CanonicalContentLocator::ByMessageId {
                    message_id: MessageId::new("assistant-0"),
                },
                block_index: ContentBlockIndex::new(0),
            },
            ..locator.clone()
        };
        assert!(projection.locate_tool(&wrong_block).unwrap().is_none());
        let wrong_tool = TraceToolLocator {
            tool_id: Some(ToolId::new("tool-read")),
            ..locator.clone()
        };
        assert!(projection.locate_tool(&wrong_tool).unwrap().is_none());
        let wrong_message = TraceToolLocator {
            occurrence: crate::observation::tool::ViewToolOccurrence {
                locator: rustx_observation::content::CanonicalContentLocator::ByMessageId {
                    message_id: MessageId::new("unrelated-assistant"),
                },
                block_index: ContentBlockIndex::new(1),
            },
            ..locator.clone()
        };
        assert!(matches!(
            projection.locate_tool(&wrong_message),
            Err(StoreError::InvalidReference(message))
                if message == "content source or read evidence unavailable"
        ));
        let wrong_call = TraceToolLocator {
            call_id: Some(ToolCallId::new("different-call")),
            ..locator.clone()
        };
        assert!(projection.locate_tool(&wrong_call).unwrap().is_none());
        let second = projection
            .locate_tool(&TraceToolLocator {
                occurrence: crate::observation::tool::ViewToolOccurrence {
                    locator: rustx_observation::content::CanonicalContentLocator::ByMessageId {
                        message_id: MessageId::new("assistant-2047"),
                    },
                    block_index: ContentBlockIndex::new(1),
                },
                ..locator
            })
            .unwrap()
            .unwrap();
        assert_ne!(second.record_id, location.record_id);
        assert_eq!(
            second.page.records.last().unwrap().location.step_id,
            Some(TurnId::new("step-2047"))
        );
    }
}

#[test]
fn t12_t14_t19_trace_constructor_keeps_native_cut_across_later_canonical_and_journal_commits() {
    let store = store("conv_1c21f5be-5204-7123-aabd-32d315c81675");
    start(&store);
    let first = bash_call("captured-proposal");
    propose_tool_call(&store, "captured-assistant", &first, 2);
    let captured = TraceProjection::new(&store).unwrap();
    let cut = captured.source_cut.clone().unwrap();
    let page = captured.page(None, TRACE_PAGE_LIMIT).unwrap();
    let locator = trace_proposal_locator("captured-assistant", &first);
    let later = bash_call("later-proposal");
    propose_tool_call(&store, "later-assistant", &later, 3);
    append(
        &store,
        E::ToolExecutionStarted {
            tool_call_id: first.id.clone(),
            tool_id: first.tool_id.clone(),
        },
        4,
    );
    append(
        &store,
        E::ToolExecutionStarted {
            tool_call_id: later.id.clone(),
            tool_id: later.tool_id.clone(),
        },
        5,
    );
    assert_eq!(captured.source_cut.as_ref(), Some(&cut));
    assert!(captured.locate_tool(&locator).unwrap().is_none());
    let future = trace_proposal_locator("later-assistant", &later);
    assert!(matches!(
        captured.locate_tool(&future),
        Err(StoreError::InvalidReference(_)),
    ));
    let latest = TraceProjection::new(&store).unwrap();
    assert!(latest.locate_tool(&locator).unwrap().is_some());
    assert!(latest.locate_tool(&future).unwrap().is_some());
    let journal_only = TraceProjection::through(&store, cut.read.journal);
    assert!(matches!(
        journal_only.locate_tool(&locator),
        Err(StoreError::InvalidReference(_)),
    ));
    assert!(matches!(
        journal_only.locate_tool_at(&locator, &cut),
        Err(StoreError::InvalidReference(_))
    ));
    let explicit = TraceProjection::at_cut(&store, &cut).unwrap();
    assert!(explicit.locate_tool_at(&locator, &cut).unwrap().is_none());
    assert_eq!(captured.page(None, TRACE_PAGE_LIMIT).unwrap(), page);
    assert!(matches!(
        journal_only.page(None, TRACE_PAGE_LIMIT),
        Err(StoreError::InvalidReference(_))
    ));
    assert_eq!(explicit.page(None, TRACE_PAGE_LIMIT).unwrap(), page);
}

fn trace_proposal_locator(message: &str, call: &ToolCall) -> TraceToolLocator {
    TraceToolLocator {
        occurrence: crate::observation::tool::ViewToolOccurrence {
            locator: rustx_observation::content::CanonicalContentLocator::ByMessageId {
                message_id: MessageId::new(message),
            },
            block_index: ContentBlockIndex::new(0),
        },
        call_id: Some(call.id.clone()),
        tool_id: Some(call.tool_id.clone()),
    }
}

#[test]
fn tool_locator_never_fabricates_execution_for_proposals_or_inherited_history() {
    let source = store("conv_1c21f5be-5204-7123-aabd-32d315c81673");
    start(&source);
    let call = bash_call("proposal-only");
    propose_tool_call(&source, "proposal", &call, 2);
    let locator = TraceToolLocator {
        occurrence: crate::observation::tool::ViewToolOccurrence {
            locator: rustx_observation::content::CanonicalContentLocator::ByMessageId {
                message_id: MessageId::new("proposal"),
            },
            block_index: ContentBlockIndex::new(0),
        },
        call_id: Some(call.id.clone()),
        tool_id: Some(call.tool_id.clone()),
    };
    assert!(
        TraceProjection::new(&source)
            .unwrap()
            .locate_tool(&locator)
            .unwrap()
            .is_none()
    );
    append(
        &source,
        E::ToolExecutionStarted {
            tool_call_id: call.id.clone(),
            tool_id: call.tool_id.clone(),
        },
        3,
    );
    assert!(
        TraceProjection::new(&source)
            .unwrap()
            .locate_tool(&locator)
            .unwrap()
            .is_some()
    );
    let seed = rustx_session::LineageSeed::replayed(
        source.load_canonical().unwrap(),
        source
            .load_surface_history(source.load_head().unwrap().revision)
            .unwrap(),
    )
    .unwrap();
    let child = Session::in_memory(ConversationId::new(
        "conv_1c21f5be-5204-7123-aabd-32d315c81674",
    ))
    .unwrap();
    child.initialize_lineage(&seed).unwrap();
    assert!(
        TraceProjection::new(&child)
            .unwrap()
            .locate_tool(&locator)
            .unwrap()
            .is_none()
    );
    assert_eq!(child.presentation_frontier().unwrap(), 0);
}

mod compaction_tests;
mod frozen_tests;
mod header_tests;
mod image_checkpoint;
mod inspection_tests;

#[test]
#[allow(clippy::too_many_lines)]
fn workflow_node_frontiers_refresh_at_the_original_tool_step_without_reading_bodies() {
    use base64::Engine;
    let store = store("conv_a7f34b28-5c91-7e06-8d42-3fb8c0e17d54");
    start(&store);
    let frozen = request(&store, 0);
    let mut call = bash_call("workflow-call");
    call.tool_id = ToolId::new("tool-workflow-test_flow");
    call.name = "test_flow".into();
    propose_tool_call(&store, frozen.provisional_message_id.as_str(), &call, 2);
    completion(&store, &frozen, None, None, 2);
    append(
        &store,
        E::ToolCallRequested {
            tool_call_id: call.id.clone(),
            tool_id: call.tool_id.clone(),
        },
        2,
    );
    append(
        &store,
        E::ToolExecutionStarted {
            tool_call_id: ToolCallId::new("workflow-call"),
            tool_id: ToolId::new("tool-workflow-test_flow"),
        },
        2,
    );
    let mut instance = rustx_transcript::runtime::workflow::test_instance("test_flow", "transform");
    instance.block.run.conversation_id = store.conversation_id().clone();
    instance.block.run.origin = AttemptId::new("attempt-a").into();
    append(
        &store,
        E::WorkflowStarted {
            deadline: None,
            tool_call_id: Some(ToolCallId::new("workflow-call")),
            workflow_id: rustx_transcript::runtime::workflow::WorkflowId::parse("test_flow")
                .unwrap(),
            run_id: instance.block.run.clone(),
        },
        3,
    );
    let cut = store.observation_read_cut().unwrap();
    let initial = TraceProjection::at_cut(&store, &cut).unwrap();
    let root = initial
        .page(None, 32)
        .unwrap()
        .records
        .into_iter()
        .find(|record| record.kind == TraceKind::Workflow)
        .unwrap();
    let call = initial
        .page(None, 32)
        .unwrap()
        .records
        .into_iter()
        .find(|record| record.kind == TraceKind::Tool)
        .unwrap();
    assert_eq!(root.location, call.location);
    assert_eq!(root.collections[0].total, 0);
    append(
        &store,
        E::WorkflowNodeStarted {
            instance: instance.clone(),
        },
        4,
    );
    let input = r#"{"args":{"integer":18446744073709551615},"variables":{}}"#;
    append(
        &store,
        E::WorkflowNodeInputRecorded {
            instance,
            kind: rustx_transcript::runtime::workflow::read_model::WorkflowNodeKind::Template,
            value: Some(input.into()),
        },
        5,
    );
    let current = store.observation_read_cut().unwrap();
    let refreshed = TraceProjection::at_cut(&store, &current)
        .unwrap()
        .refresh(std::slice::from_ref(&root.position), None)
        .unwrap();
    assert_eq!(refreshed[0].location, call.location);
    assert_eq!(refreshed[0].collections[0].total, 1);
    let nodes = store
        .observation_workflow_nodes(&current, root.position.sequence().unwrap(), 0, 32)
        .unwrap();
    assert_eq!(
        nodes.parent_sequence,
        Some(call.position.sequence().unwrap())
    );
    let Some(TraceFieldSource::Value { domain, path, .. }) = &nodes.nodes[0].input else {
        panic!("original input selector")
    };
    let cut = TraceProjection::at_cut(&store, &current)
        .unwrap()
        .history_cut()
        .unwrap();
    let body = crate::session_view::journal_observation::value_read(
        &store, &cut, domain, 0, path, 0, 65_536,
    )
    .unwrap();
    let bytes = base64::engine::general_purpose::STANDARD
        .decode(body.bytes_base64)
        .unwrap();
    assert_eq!(serde_json::from_slice::<String>(&bytes).unwrap(), input);
    assert!(
        crate::session_view::journal_observation::value_read(
            &store,
            &cut,
            domain,
            0,
            &["event".into(), "instance".into()],
            0,
            65_536
        )
        .is_err()
    );
    assert_eq!(
        initial
            .record(
                &initial
                    .inspection_anchor(root.position.sequence().unwrap())
                    .unwrap()
            )
            .unwrap()
            .collections[0]
            .total,
        0
    );
}
