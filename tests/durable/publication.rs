//! Model output is live until a timer persists its prefix. Ordinary completion
//! commits the provider fact and canonical assistant together. Only interruption
//! turns a partial response into an aborted assistant.

#![allow(clippy::too_many_lines)]

use chrono::{DateTime, TimeZone, Utc};
use rustx_transcript::context::assembly::ContextGeneration;

use rustx::runtime::identity::{
    AttemptId, CapabilityRevision, ConversationId, EventId, MessageId, PublicationStreamId,
    RequestId, ToolCallId, ToolId, TurnId,
};
use rustx_events::types::{RuntimeEvent, RuntimeEventEnvelope};
use rustx_model::capabilities::{ModelCapabilities, ModelCompat};
use rustx_session::recovery::inspection::{Attachment, recover};
use rustx_session::stream::{PublicationFrame, PublicationPayload, PublicationStreamStart};
use rustx_session::{Session, StoreError};
use rustx_transcript::message::content::TextBlock;
use rustx_transcript::message::types::{
    AssistantContentBlock, AssistantMessageBlock, ContentBlockIndex, MessageBlock, ToolMessageBlock,
};
use rustx_transcript::runtime::types::RuntimeClock;
use rustx_transcript::tools::types::{ToolCall, ToolCallStart};
use rustx_transcript::tools::types::{ToolExecutionResult, ToolExecutionStatus};
use tempfile::TempDir;
use {
    rustx::model::RequestSnapshot,
    rustx_declarations::model::protocol::ModelProtocol,
    rustx_declarations::model::request_params::RequestParams,
    rustx_model::invocation_config::ModelInvocationConfig,
    rustx_model::snapshot::{ModelRequestOwner, RequestIdentity},
    rustx_transcript::model::finish::ModelFinishReason,
};

const CONVERSATION: &str = "conv_601cccec-75c7-703d-af18-cdf2cb42a8a1";

fn fixed_time() -> DateTime<Utc> {
    Utc.with_ymd_and_hms(2026, 8, 24, 12, 0, 0)
        .single()
        .expect("valid fixed time")
}

#[derive(Debug, Clone, Copy)]
struct FixedClock;

impl RuntimeClock for FixedClock {
    fn now(&self) -> DateTime<Utc> {
        fixed_time()
    }
}

fn conversation_id() -> ConversationId {
    ConversationId::new(CONVERSATION)
}

struct Durable {
    _dir: TempDir,
    path: std::path::PathBuf,
}

impl Durable {
    fn new() -> Self {
        let dir = tempfile::tempdir().expect("temp dir");
        let path = dir.path().join("conversation.sqlite");
        Self { _dir: dir, path }
    }

    fn open(&self) -> Session {
        Session::open(conversation_id(), &self.path).expect("open durable store")
    }
}

fn invocation() -> ModelInvocationConfig {
    ModelInvocationConfig {
        replay_binding: Some("test-binding".into()),
        model: "model-x".to_owned(),
        protocol: ModelProtocol::OpenAiChatCompletions,
        max_output_tokens: 128,
        request_params: RequestParams::new(),
        capabilities: ModelCapabilities::text_only(),
        compat: ModelCompat::default(),
    }
}

fn attempt() -> AttemptId {
    AttemptId::new("attempt-1")
}

fn agent_owner(turn: &str) -> ModelRequestOwner {
    ModelRequestOwner::Agent {
        identity: RequestIdentity {
            attempt_id: attempt(),
            turn: TurnId::new(turn),
            retry_number: 0,
        },
    }
}

fn start_attempt(store: &Session) {
    let mut started = envelope(
        "attempt-start",
        "1",
        RuntimeEvent::AttemptStarted {
            attempt_id: attempt(),
        },
    );
    started.turn_id = None;
    store.append_fixture_event(started).unwrap();
}

fn start_request(store: &Session, turn: &str) -> RequestId {
    let head = store.load_head().expect("head");
    let mut snapshot = RequestSnapshot::new(
        rustx_declarations::runtime::permission::mode::ExecutionPermissionMode::FullAccess,
        RequestIdentity {
            attempt_id: attempt(),
            turn: TurnId::new(turn),
            retry_number: 0,
        },
        rustx_model::context::resources::LedgerFrontier((head.revision).get()),
        "the frozen effective system prompt".to_owned(),
        Vec::new(),
        rustx::runtime::RuntimeResourceRevision::new(1),
        invocation(),
        64_000,
        None,
        Vec::new(),
        CapabilityRevision::new(1),
        ContextGeneration {
            id: 1,
            contributors: Vec::new(),
        },
        None,
        Vec::new(),
    );
    let request_id = snapshot.request_id.clone();
    crate::freeze_request(store, &mut snapshot);
    store
        .append_fixture_event(envelope(
            &format!("turn-{turn}"),
            turn,
            RuntimeEvent::TurnStarted,
        ))
        .unwrap();
    store
        .commit_model_turn_start(&[], &snapshot, fixed_time())
        .expect("request start");
    request_id
}

fn envelope(event_id: &str, turn: &str, event: RuntimeEvent) -> RuntimeEventEnvelope {
    RuntimeEventEnvelope {
        tool_occurrence: None,
        observation: None,
        event_id: EventId::new(event_id),
        sequence: 0,
        conversation_id: conversation_id(),
        attempt_id: Some(attempt()),
        turn_id: Some(TurnId::new(turn)),
        timestamp: fixed_time(),
        event,
    }
}

fn settlement<'a>(
    start: &'a PublicationStreamStart,
    frames: &'a [PublicationFrame],
    message: &'a MessageBlock,
) -> rustx_session::ModelTurnSettlement<'a> {
    let turn = start.turn_id.as_str();
    let tools = matches!(message, MessageBlock::Assistant(a) if a.content.iter().any(|b| matches!(b, AssistantContentBlock::ToolCall(_))));
    let provider = envelope(
        &format!("request-completed-{turn}"),
        turn,
        RuntimeEvent::ModelRequestCompleted {
            owner: agent_owner(turn),
            request_id: start.request_id.clone(),
            finish_reason: if tools {
                ModelFinishReason::ToolCalls
            } else {
                ModelFinishReason::Stop
            },
            usage: None,
            generation: None,
        },
    );
    rustx_session::ModelTurnSettlement {
        start,
        frames,
        assistant: message,
        canonical: committed_event(&start.message_id, turn),
        provider,
        start_tools: &[],
        batch: rustx_session::work::BatchPolicy::default(),
        stop_hooks: None,
    }
}

fn checkpoint_count(durable: &Durable) -> u64 {
    rusqlite::Connection::open(&durable.path)
        .unwrap()
        .query_row("SELECT count(*) FROM output_chunks", [], |row| row.get(0))
        .unwrap()
}

fn stream_start(request_id: &RequestId, turn: &str, _message_id: &str) -> PublicationStreamStart {
    let message_id = MessageId::new(format!("{}-agent-{turn}", attempt()));
    PublicationStreamStart {
        stream_id: PublicationStreamId::for_request(&attempt(), &message_id),
        attempt_id: attempt(),
        turn_id: TurnId::new(turn),
        request_id: request_id.clone(),
        message_id,
    }
}

fn frame(
    start: &PublicationStreamStart,
    sequence: u64,
    payload: PublicationPayload,
) -> PublicationFrame {
    PublicationFrame {
        stream_id: start.stream_id.clone(),
        message_id: start.message_id.clone(),
        sequence,
        payload,
    }
}

fn text(sequence: u64, start: &PublicationStreamStart, suffix: &str) -> PublicationFrame {
    frame(
        start,
        sequence,
        PublicationPayload::TextSuffix {
            block_index: ContentBlockIndex::new(0),
            suffix: suffix.to_owned(),
        },
    )
}

fn assistant(message_id: &MessageId, body: &str) -> MessageBlock {
    MessageBlock::Assistant(AssistantMessageBlock {
        aborted: false,
        id: message_id.clone(),
        content: vec![AssistantContentBlock::Text(TextBlock {
            text: body.to_owned(),
        })],
    })
}

fn assistant_with_tool(message_id: &MessageId, call_id: &ToolCallId) -> MessageBlock {
    assistant_with_tools(
        message_id,
        vec![ToolCall {
            id: call_id.clone(),
            tool_id: ToolId::new("tool-alpha"),
            name: "alpha".to_owned(),
            arguments: serde_json::json!({}),
            arguments_error: None,
        }],
    )
}

fn assistant_with_tools(message_id: &MessageId, calls: Vec<ToolCall>) -> MessageBlock {
    MessageBlock::Assistant(AssistantMessageBlock {
        aborted: false,
        id: message_id.clone(),
        content: calls
            .into_iter()
            .map(AssistantContentBlock::ToolCall)
            .collect(),
    })
}

fn tool_message(message_id: &str, owner: &MessageId, call_id: &ToolCallId) -> MessageBlock {
    tool_message_with_tool(message_id, owner, 0, call_id, ToolId::new("tool-alpha"))
}

fn tool_message_with_tool(
    message_id: &str,
    owner: &MessageId,
    index: u32,
    call_id: &ToolCallId,
    tool_id: ToolId,
) -> MessageBlock {
    MessageBlock::Tool(ToolMessageBlock {
        occurrence: rustx_transcript::message::types::ToolCallOccurrenceRef::new(
            owner.clone(),
            rustx_transcript::message::types::ContentBlockIndex::new(index),
        ),
        id: MessageId::new(message_id),
        tool_call_id: call_id.clone(),
        tool_id,
        result: successful_tool_result().into(),
    })
}

fn successful_tool_result() -> ToolExecutionResult {
    ToolExecutionResult {
        todo_effects: Vec::new(),
        deliveries: Vec::new(),
        status: ToolExecutionStatus::Success,
        content: Vec::new(),
        duration_ms: 1,
        exit_code: Some(0),
        artifacts: Vec::new(),
        truncation: None,
        workflow: None,
        managed_output: None,
    }
}

fn proposal_start_frame(
    start: &PublicationStreamStart,
    sequence: u64,
    call_id: &ToolCallId,
) -> PublicationFrame {
    proposal_start_frame_with(
        start,
        sequence,
        ContentBlockIndex::new(0),
        call_id,
        ToolId::new("tool-alpha"),
        "alpha",
    )
}

fn proposal_start_frame_with(
    start: &PublicationStreamStart,
    sequence: u64,
    block_index: ContentBlockIndex,
    call_id: &ToolCallId,
    tool_id: ToolId,
    name: &str,
) -> PublicationFrame {
    frame(
        start,
        sequence,
        PublicationPayload::ProposedToolCallStarted {
            block_index,
            call: ToolCallStart {
                id: call_id.clone(),
                tool_id,
                name: name.to_owned(),
            },
        },
    )
}

fn proposal_arguments_frame(
    start: &PublicationStreamStart,
    sequence: u64,
    block_index: ContentBlockIndex,
    call_id: &ToolCallId,
    suffix: &str,
) -> PublicationFrame {
    frame(
        start,
        sequence,
        PublicationPayload::ProposedToolCallArgumentsSuffix {
            block_index,
            call_id: call_id.clone(),
            suffix: suffix.to_owned(),
        },
    )
}

fn proposal_complete_frame_with(
    start: &PublicationStreamStart,
    sequence: u64,
    block_index: ContentBlockIndex,
    call_id: &ToolCallId,
    tool_id: ToolId,
    name: &str,
) -> PublicationFrame {
    frame(
        start,
        sequence,
        PublicationPayload::ProposedToolCallCompleted {
            block_index,
            call: ToolCall {
                id: call_id.clone(),
                tool_id,
                name: name.to_owned(),
                arguments: serde_json::json!({}),
                arguments_error: None,
            },
        },
    )
}

fn stage_completed_proposal(
    store: &Session,
    start: &PublicationStreamStart,
    sequence: u64,
    block_index: ContentBlockIndex,
    call_id: &ToolCallId,
    tool_id: ToolId,
    name: &str,
) -> u64 {
    store
        .hold_publication_frames(
            start,
            vec![proposal_start_frame_with(
                start,
                sequence,
                block_index,
                call_id,
                tool_id.clone(),
                name,
            )],
        )
        .expect("proposal Started");
    store
        .hold_publication_frames(
            start,
            vec![proposal_complete_frame_with(
                start,
                sequence + 1,
                block_index,
                call_id,
                tool_id,
                name,
            )],
        )
        .expect("proposal Completed");
    sequence + 2
}

fn committed_event(message_id: &MessageId, turn: &str) -> RuntimeEventEnvelope {
    envelope(
        &format!("assistant-committed-{turn}"),
        turn,
        RuntimeEvent::AssistantMessageCommitted {
            aborted: false,
            message_id: message_id.clone(),
        },
    )
}

fn recover_reopened(durable: &Durable) -> Attachment {
    let store = durable.open();
    recover(&store, &FixedClock).expect("recovery succeeds")
}

fn prepared_test_stream(store: &Session, turn: &str) -> (RequestId, PublicationStreamStart) {
    let request_id = start_request(store, turn);
    let start = stream_start(&request_id, turn, "ignored");

    (request_id, start)
}

fn event_count(store: &Session) -> usize {
    store.read_events(None, 256).expect("events").events.len()
}

#[test]
fn canonical_multiple_proposals_execute_and_commit_results() {
    let store = Session::in_memory(conversation_id()).expect("store");
    store.initialize(&[]).expect("initialize");
    start_attempt(&store);
    let (_, start) = prepared_test_stream(&store, "canonical-multiple");
    let first = ToolCallId::new("call-multiple-a");
    let second = ToolCallId::new("call-multiple-b");
    let next = stage_completed_proposal(
        &store,
        &start,
        0,
        ContentBlockIndex::new(0),
        &first,
        ToolId::new("tool-alpha"),
        "alpha",
    );
    let next = stage_completed_proposal(
        &store,
        &start,
        next,
        ContentBlockIndex::new(1),
        &second,
        ToolId::new("tool-beta"),
        "beta",
    );

    let assistant = assistant_with_tools(
        &start.message_id,
        vec![
            ToolCall {
                id: first.clone(),
                tool_id: ToolId::new("tool-alpha"),
                name: "alpha".to_owned(),
                arguments: serde_json::json!({}),
                arguments_error: None,
            },
            ToolCall {
                id: second.clone(),
                tool_id: ToolId::new("tool-beta"),
                name: "beta".to_owned(),
                arguments: serde_json::json!({}),
                arguments_error: None,
            },
        ],
    );
    store
        .settle_model_turn(settlement(
            &start,
            &[text(next, &start, "done")],
            &assistant,
        ))
        .expect("commit provider and assistant");

    let before_wrong_tool_event = event_count(&store);
    let rejected = store.append_fixture_event(envelope(
        "multiple-wrong-tool-id",
        "canonical-multiple",
        RuntimeEvent::ToolExecutionStarted {
            tool_call_id: first.clone(),
            tool_id: ToolId::new("tool-beta"),
        },
    ));
    assert!(
        matches!(rejected, Err(StoreError::PublicationViolation(_))),
        "canonical owner accepted a foreign tool ID"
    );
    assert_eq!(event_count(&store), before_wrong_tool_event);

    for (event_id, call_id, tool_id) in [
        ("multiple-start-a", first.clone(), ToolId::new("tool-alpha")),
        ("multiple-start-b", second.clone(), ToolId::new("tool-beta")),
    ] {
        store
            .append_fixture_event(envelope(
                event_id,
                "canonical-multiple",
                RuntimeEvent::ToolExecutionStarted {
                    tool_call_id: call_id,
                    tool_id,
                },
            ))
            .expect("ToolExecutionStarted");
    }
    let first_result = tool_message_with_tool(
        "multiple-result-a",
        &start.message_id,
        0,
        &first,
        ToolId::new("tool-alpha"),
    );
    let second_result = tool_message_with_tool(
        "multiple-result-b",
        &start.message_id,
        1,
        &second,
        ToolId::new("tool-beta"),
    );
    store
        .append_canonical_batch_with_events(
            &[first_result, second_result],
            &[
                envelope(
                    "multiple-result-event-a",
                    "canonical-multiple",
                    RuntimeEvent::ToolMessageCommitted {
                        message_id: MessageId::new("multiple-result-a"),
                        tool_call_id: first,
                    },
                ),
                envelope(
                    "multiple-result-event-b",
                    "canonical-multiple",
                    RuntimeEvent::ToolMessageCommitted {
                        message_id: MessageId::new("multiple-result-b"),
                        tool_call_id: second,
                    },
                ),
            ],
        )
        .expect("atomic multi ToolResult batch");
    assert_eq!(store.load_canonical().expect("canonical").len(), 3);
}

#[test]
fn failed_settlement_rolls_back_provider_assistant_and_checkpoint_removal() {
    let durable = Durable::new();
    let store = durable.open();
    store.initialize(&[]).unwrap();
    start_attempt(&store);
    let (_, start) = prepared_test_stream(&store, "rollback");
    let (_, began) = store
        .hold_publication_frames(&start, vec![text(0, &start, "part")])
        .unwrap();
    assert!(began);
    assert_eq!(checkpoint_count(&durable), 0);
    store.persist_held_publication(&start).unwrap();
    let before = event_count(&store);
    let answer = assistant(&start.message_id, "partial");
    let tail = [text(1, &start, "ial")];
    let mut invalid = settlement(&start, &tail, &answer);
    invalid.canonical.turn_id = Some(TurnId::new("foreign-turn"));
    assert!(store.settle_model_turn(invalid).is_err());
    assert_eq!(event_count(&store), before);
    assert_eq!(store.load_canonical().unwrap(), []);
    assert_eq!(checkpoint_count(&durable), 1);
    store
        .settle_model_turn(settlement(&start, &tail, &answer))
        .unwrap();
    assert_eq!(
        store.load_canonical().unwrap(),
        std::slice::from_ref(&answer)
    );
    assert_eq!(checkpoint_count(&durable), 0);
    assert!(
        store
            .settle_model_turn(settlement(&start, &tail, &answer))
            .is_err()
    );
    assert_eq!(store.load_canonical().unwrap(), [answer]);
}
#[test]
fn canonical_acceptance_clears_the_checkpoint() {
    let durable = Durable::new();
    {
        let store = durable.open();
        store.initialize(&[]).expect("initialize");
        start_attempt(&store);
        let request_id = start_request(&store, "1");
        let start = stream_start(&request_id, "1", "msg-1");

        for (sequence, chunk) in ["a", "b", "c"].into_iter().enumerate() {
            store
                .hold_publication_frames(&start, vec![text(sequence as u64, &start, chunk)])
                .expect("hold output");
        }
        store.persist_held_publication(&start).unwrap();
        assert_eq!(checkpoint_count(&durable), 1);

        store
            .settle_model_turn(settlement(
                &start,
                &[text(3, &start, "d")],
                &assistant(&start.message_id, "abcd"),
            ))
            .expect("commit provider and assistant");
        assert!(
            store
                .load_unsettled_publication_streams()
                .expect("unsettled")
                .is_empty(),
            "the canonical transition settled the stream"
        );
    }

    let report = recover_reopened(&durable);
    assert!(
        report.publications.is_empty(),
        "a settled stream is never reclassified"
    );
    assert_eq!(report.committed.discarded_publications, []);
    let store = durable.open();
    assert_eq!(store.load_canonical().expect("canonical").len(), 1);
}

#[test]
fn canonical_proposal_can_execute_and_commit_its_tool_result() {
    let store = Session::in_memory(conversation_id()).expect("store");
    store.initialize(&[]).expect("initialize");
    start_attempt(&store);
    let request_id = start_request(&store, "1");
    let start = stream_start(&request_id, "1", "msg-1");
    let call_id = ToolCallId::new("call-canonical");

    store
        .hold_publication_frames(&start, vec![proposal_start_frame(&start, 0, &call_id)])
        .expect("proposal");
    store
        .hold_publication_frames(
            &start,
            vec![proposal_complete_frame_with(
                &start,
                1,
                ContentBlockIndex::new(0),
                &call_id,
                ToolId::new("tool-alpha"),
                "alpha",
            )],
        )
        .expect("complete proposal");

    let assistant = assistant_with_tool(&start.message_id, &call_id);
    store
        .settle_model_turn(settlement(&start, &[text(2, &start, "done")], &assistant))
        .expect("commit provider and assistant");

    store
        .append_fixture_event(envelope(
            "canonical-tool-start",
            "1",
            RuntimeEvent::ToolExecutionStarted {
                tool_call_id: call_id.clone(),
                tool_id: ToolId::new("tool-alpha"),
            },
        ))
        .expect("tool start");
    store
        .append_fixture_event(envelope(
            "canonical-tool-completed",
            "1",
            RuntimeEvent::ToolExecutionCompleted {
                tool_call_id: call_id.clone(),
                tool_id: ToolId::new("tool-alpha"),
                result: ToolExecutionResult {
                    todo_effects: Vec::new(),
                    deliveries: Vec::new(),
                    status: ToolExecutionStatus::Denied {
                        reason: "policy".to_owned(),
                    },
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
        ))
        .expect("tool outcome");
    let result = tool_message("canonical-tool-result", &start.message_id, &call_id);
    store
        .append_canonical_with_event(
            &result,
            envelope(
                "canonical-tool-message",
                "1",
                RuntimeEvent::ToolMessageCommitted {
                    message_id: MessageId::new("canonical-tool-result"),
                    tool_call_id: call_id,
                },
            ),
        )
        .expect("canonical ToolResult");
    assert_eq!(store.load_canonical().expect("canonical").len(), 2);
}

#[test]
fn recovery_repairs_a_canonical_proposal_without_audit_aliasing() {
    let store = Session::in_memory(conversation_id()).expect("store");
    store.initialize(&[]).expect("initialize");
    store
        .append_fixture_event(RuntimeEventEnvelope {
            tool_occurrence: None,
            observation: None,
            event_id: EventId::new("attempt-start-repair"),
            sequence: 0,
            conversation_id: conversation_id(),
            attempt_id: Some(attempt()),
            turn_id: None,
            timestamp: fixed_time(),
            event: RuntimeEvent::AttemptStarted {
                attempt_id: attempt(),
            },
        })
        .expect("attempt start");
    let request_id = start_request(&store, "1");
    let start = stream_start(&request_id, "1", "msg-1");
    let call_id = ToolCallId::new("call-repair");

    store
        .hold_publication_frames(&start, vec![proposal_start_frame(&start, 0, &call_id)])
        .expect("proposal");
    store
        .hold_publication_frames(
            &start,
            vec![proposal_complete_frame_with(
                &start,
                1,
                ContentBlockIndex::new(0),
                &call_id,
                ToolId::new("tool-alpha"),
                "alpha",
            )],
        )
        .expect("complete proposal");

    store
        .settle_model_turn(settlement(
            &start,
            &[text(2, &start, "done")],
            &assistant_with_tool(&start.message_id, &call_id),
        ))
        .expect("commit provider and assistant");
    store
        .append_fixture_event(envelope(
            "repair-tool-start",
            "1",
            RuntimeEvent::ToolExecutionStarted {
                tool_call_id: call_id.clone(),
                tool_id: ToolId::new("tool-alpha"),
            },
        ))
        .expect("tool start");

    let report = recover(&store, &FixedClock).expect("recovery");
    assert_eq!(report.committed.repaired_tool_results, vec![call_id]);
    assert!(store.load_canonical().expect("canonical").iter().any(|message| {
        matches!(message, MessageBlock::Tool(tool) if tool.tool_call_id == ToolCallId::new("call-repair"))
    }));
}

#[test]
fn reused_tool_call_id_keeps_publication_ownership_exact() {
    let store = Session::in_memory(conversation_id()).expect("store");
    store.initialize(&[]).expect("initialize");
    let call_id = ToolCallId::new("provider-reused-call");

    start_attempt(&store);
    let first_request = start_request(&store, "1");
    let first = stream_start(&first_request, "1", "msg-1");

    store
        .hold_publication_frames(&first, vec![proposal_start_frame(&first, 0, &call_id)])
        .expect("first proposal");
    store
        .hold_publication_frames(
            &first,
            vec![proposal_complete_frame_with(
                &first,
                1,
                ContentBlockIndex::new(0),
                &call_id,
                ToolId::new("tool-alpha"),
                "alpha",
            )],
        )
        .expect("first complete proposal");

    store
        .abort_publication(&first, fixed_time())
        .expect("abort first publication");
    store
        .append_fixture_event(envelope(
            "provider-finished",
            "1",
            RuntimeEvent::ModelRequestCompleted {
                owner: agent_owner("1"),
                request_id: first_request,
                finish_reason: ModelFinishReason::ToolCalls,
                usage: None,
                generation: None,
            },
        ))
        .unwrap();

    let second_request = start_request(&store, "2");
    let second = stream_start(&second_request, "2", "msg-2");
    assert!(
        store
            .hold_publication_frames(&first, vec![text(0, &first, "late")])
            .is_err()
    );

    store
        .hold_publication_frames(&second, vec![proposal_start_frame(&second, 0, &call_id)])
        .expect("same provider call id has a distinct owner");
    store
        .hold_publication_frames(
            &second,
            vec![proposal_complete_frame_with(
                &second,
                1,
                ContentBlockIndex::new(0),
                &call_id,
                ToolId::new("tool-alpha"),
                "alpha",
            )],
        )
        .expect("second complete proposal");

    store
        .settle_model_turn(settlement(
            &second,
            &[text(2, &second, "second")],
            &assistant_with_tool(&second.message_id, &call_id),
        ))
        .expect("second C");

    store
        .append_fixture_event(envelope(
            "reused-call-second-start",
            "2",
            RuntimeEvent::ToolExecutionStarted {
                tool_call_id: call_id.clone(),
                tool_id: ToolId::new("tool-alpha"),
            },
        ))
        .expect("the accepted second proposal resolves exactly");
    let rejected = store.append_fixture_event(envelope(
        "reused-call-first-start",
        "1",
        RuntimeEvent::ToolExecutionStarted {
            tool_call_id: call_id,
            tool_id: ToolId::new("tool-alpha"),
        },
    ));
    assert!(
        matches!(rejected, Err(StoreError::PublicationViolation(ref detail)) if detail.contains("has no canonical Assistant owner")),
        "the audited first owner must remain forbidden: {rejected:?}"
    );
}

#[test]
fn cold_reopen_classifies_the_old_stream_from_its_frozen_request() {
    let durable = Durable::new();
    let old_stream;
    let old_request;
    {
        let store = durable.open();
        store.initialize(&[]).expect("initialize");
        start_attempt(&store);
        old_request = start_request(&store, "1");
        let start = stream_start(&old_request, "1", "msg-1");
        old_stream = start.stream_id.clone();

        store
            .hold_publication_frames(&start, vec![text(0, &start, "old generation")])
            .expect("hold output");

        store.persist_held_publication(&start).unwrap();
    }

    let store = durable.open();
    let unsettled = store
        .load_unsettled_publication_streams()
        .expect("unsettled");
    assert_eq!(unsettled.len(), 1);
    assert_eq!(unsettled[0].request_id, old_request);
    assert_eq!(unsettled[0].turn_id, TurnId::new("1"));
    drop(store);

    let report = recover_reopened(&durable);
    assert_eq!(report.publications[0].request_id, old_request);
    assert_eq!(report.committed.discarded_publications, vec![old_stream]);

    let store = durable.open();
    assert_eq!(store.load_unsettled_publication_streams().unwrap(), []);
    let history = store.load_canonical().unwrap();
    assert!(matches!(history.as_slice(),[MessageBlock::Assistant(old)] if old.aborted));
    let stale = &report.publications[0];
    assert!(
        store
            .hold_publication_frames(stale, vec![text(1, stale, "late")])
            .is_err()
    );
    assert_eq!(store.load_canonical().unwrap(), history);
    drop(store);
    assert_eq!(recover_reopened(&durable).publications, []);
}

#[test]
fn a_publication_stream_is_pinned_to_its_opening_generation() {
    let store = Session::in_memory(conversation_id()).expect("store");
    store.initialize(&[]).expect("initialize");
    start_attempt(&store);
    let first = start_request(&store, "1");
    let start = stream_start(&first, "1", "msg-1");

    assert_eq!(
        store.load_unsettled_publication_streams().unwrap(),
        [] as [rustx_session::stream::PublicationStreamStart; 0]
    );
    store
        .hold_publication_frames(&start, vec![text(0, &start, "opened")])
        .unwrap();

    let second = RequestId::new("different-request");
    let mut spliced = start.clone();
    spliced.request_id = second;
    let rejected = store.hold_publication_frames(&spliced, vec![text(1, &start, "spliced")]);
    assert!(
        matches!(&rejected, Err(StoreError::PublicationViolation(_))),
        "a newer generation must never splice into an in-flight stream, got {rejected:?}"
    );

    let mut foreign = text(1, &start, "x");
    foreign.message_id = MessageId::new("msg-other");
    assert!(matches!(
        store.hold_publication_frames(&start, vec![foreign]),
        Err(StoreError::PublicationViolation(_))
    ));

    assert!(
        matches!(
            store.hold_publication_frames(&start, vec![text(7, &start, "x")]),
            Err(StoreError::PublicationViolation(_))
        ),
        "publication frame ordering is deterministic and gapless"
    );
    let (output, began) = store
        .hold_publication_frames(&start, vec![text(1, &start, "x")])
        .expect("the next contiguous sequence is accepted");
    assert!(!began);
    assert_eq!(
        read_content_bytes(
            &store,
            &output.head(output.revision(), 1, 256).unwrap().rows[0].content[0]
        ),
        b"openedx"
    );
}

#[test]
fn stale_interruption_cannot_consume_a_checkpoint_for_the_same_stream() {
    let durable = Durable::new();
    let start = {
        let store = durable.open();
        store.initialize(&[]).unwrap();
        start_attempt(&store);
        let (_, start) = prepared_test_stream(&store, "interrupted");
        store
            .hold_publication_frames(&start, vec![text(0, &start, "current")])
            .unwrap();
        store.persist_held_publication(&start).unwrap();
        start
    };
    let reopened = durable.open();
    let mut stale = start.clone();
    stale.request_id = RequestId::new("obsolete");
    let before = event_count(&reopened);
    assert!(reopened.abort_publication(&stale, fixed_time()).is_err());
    assert_eq!(event_count(&reopened), before);
    assert_eq!(reopened.load_canonical().unwrap(), []);
    assert_eq!(checkpoint_count(&durable), 1);
    let aborted = reopened
        .abort_publication(&start, fixed_time())
        .unwrap()
        .unwrap();
    assert!(
        matches!(aborted.message,MessageBlock::Assistant(a) if a.aborted && a.id == start.message_id)
    );
    assert_eq!(checkpoint_count(&durable), 0);
}

#[test]
fn publication_generation_rejections_are_side_effect_free() {
    let durable = Durable::new();
    let store = durable.open();
    store.initialize(&[]).unwrap();
    start_attempt(&store);
    let (_, start) = prepared_test_stream(&store, "exact");
    let before = event_count(&store);
    let answer = assistant(&start.message_id, "body");
    let frames = [text(0, &start, "body")];
    for field in 0..5 {
        let mut foreign = start.clone();
        match field {
            0 => foreign.request_id = RequestId::new("foreign"),
            1 => foreign.attempt_id = AttemptId::new("foreign"),
            2 => foreign.turn_id = TurnId::new("foreign"),
            3 => foreign.message_id = MessageId::new("foreign"),
            _ => foreign.stream_id = PublicationStreamId::new("foreign"),
        }
        let forged = [text(0, &foreign, "foreign")];
        assert!(
            store
                .hold_publication_frames(&foreign, forged.to_vec())
                .is_err(),
            "foreign field {field}"
        );
        assert_eq!(checkpoint_count(&durable), 0);
        let invalid = settlement(&foreign, &forged, &answer);
        assert!(
            store.settle_model_turn(invalid).is_err(),
            "foreign field {field}"
        );
        assert_eq!(event_count(&store), before);
        assert_eq!(store.load_canonical().unwrap(), []);
    }
    for field in 0..5 {
        let mut invalid = settlement(&start, &frames, &answer);
        match field {
            0 => invalid.provider.attempt_id = Some(AttemptId::new("foreign")),
            1 => invalid.provider.turn_id = Some(TurnId::new("foreign")),
            2 => invalid.canonical.attempt_id = Some(AttemptId::new("foreign")),
            3 => invalid.canonical.turn_id = Some(TurnId::new("foreign")),
            _ => invalid.canonical = committed_event(&MessageId::new("foreign"), "exact"),
        }
        assert!(store.settle_model_turn(invalid).is_err());
        assert_eq!(event_count(&store), before);
    }
    store
        .settle_model_turn(settlement(&start, &frames, &answer))
        .unwrap();
    assert_eq!(store.load_canonical().unwrap(), [answer]);
}
#[test]
fn the_event_journal_does_not_grow_per_streamed_increment() {
    fn journal_rows(frame_count: u64) -> usize {
        let store = Session::in_memory(conversation_id()).expect("store");
        store.initialize(&[]).expect("initialize");
        start_attempt(&store);
        let initial = event_count(&store);
        let request_id = start_request(&store, "1");
        let start = stream_start(&request_id, "1", "msg-1");

        for sequence in 0..frame_count {
            store
                .hold_publication_frames(&start, vec![text(sequence, &start, "token ")])
                .expect("hold output");
        }

        store
            .settle_model_turn(settlement(
                &start,
                &[text(frame_count, &start, "!")],
                &assistant(&start.message_id, "body"),
            ))
            .expect("commit provider and assistant");
        let mut rows = 0;
        let mut cursor = None;
        loop {
            let page = store.read_events(cursor, 64).expect("event page");
            if page.events.is_empty() {
                break;
            }
            rows += page.events.len();
            cursor = page.next_sequence;
        }
        rows - initial
    }

    let quiet = journal_rows(0);
    let chatty = journal_rows(500);
    assert_eq!(
        quiet, chatty,
        "500 released increments cost zero additional Event Journal rows"
    );
    assert_eq!(
        quiet, 6,
        "one completed turn journals turn start, request, provider, assistant, turn end and attempt end"
    );
}

// Issue #467 byte-observation contracts. Real file-backed SQLite and reopen
// are the boundary; prefix checkpoints and assistant acceptance are separate transactions.
fn live_content_source(
    start: &PublicationStreamStart,
    block: u32,
) -> rustx_observation::content::ContentSource {
    rustx_observation::content::ContentSource::LivePublicationPrefix {
        component: rustx_observation::content::PublicationContentComponent::Payload,
        stream_id: start.stream_id.clone(),
        message_id: start.message_id.clone(),
        attempt_id: start.attempt_id.clone(),
        turn_id: start.turn_id.clone(),
        publication_request_id: start.request_id.clone(),
        block_index: ContentBlockIndex::new(block),
    }
}
fn read_content_bytes(
    store: &Session,
    reference: &rustx_observation::content::ContentRef,
) -> Vec<u8> {
    use base64::Engine;
    let mut offset = 0;
    let mut bytes = Vec::new();
    loop {
        let chunk = store
            .content_read(reference, offset, 65_536)
            .expect("bounded byte read");
        let decoded = base64::engine::general_purpose::STANDARD
            .decode(chunk.data_base64)
            .expect("base64");
        assert!(decoded.len() <= 65_536);
        assert_eq!(chunk.end_offset, offset + decoded.len() as u64);
        bytes.extend(decoded);
        if chunk.complete {
            assert_eq!(chunk.next_offset, None);
            break;
        }
        assert!(chunk.end_offset > offset);
        offset = chunk.next_offset.expect("advancing continuation");
    }
    bytes
}
#[test]
fn t08_large_canonical_content_exact_byte_chunks_survive_restart() {
    use rustx_observation::content::{ContentRepresentation as Rep, ContentSource};
    let durable = Durable::new();
    let original = format!("a{}", "水🙂".repeat(600_000));
    let message_id = MessageId::new("large-canonical");
    {
        let store = durable.open();
        store
            .initialize(&[assistant(&message_id, &original)])
            .expect("canonical commit");
    }
    let store = durable.open();
    let reference = store
        .content_descriptor(
            &ContentSource::CanonicalMessageBlock {
                component: rustx_observation::content::CanonicalContentComponent::Payload,
                locator: rustx_observation::content::CanonicalContentLocator::ByMessageId {
                    message_id,
                },
                block_index: ContentBlockIndex::new(0),
            },
            Rep::Utf8Text,
        )
        .unwrap()
        .unwrap();
    assert_eq!(reference.readable_end, original.len() as u64);
    assert_eq!(read_content_bytes(&store, &reference), original.as_bytes());
    assert!(store.content_read(&reference, 0, 65_537).is_err());
    assert!(
        store
            .content_read(&reference, 9_007_199_254_740_992, 1)
            .is_err()
    );
    assert!(
        store
            .content_read(&reference, reference.readable_end + 1, 1)
            .is_err()
    );
    assert!(store.content_read(&reference, 0, 0).is_err());
}
#[test]
fn t09_t12_t19_committed_live_prefix_fixed_identity_and_frontier() {
    use rustx_observation::content::ContentRepresentation as Rep;
    let durable = Durable::new();
    let (start, reference) = {
        let store = durable.open();
        store.initialize(&[]).unwrap();
        start_attempt(&store);
        let (_, start) = prepared_test_stream(&store, "1");
        store
            .hold_publication_frames(&start, vec![text(0, &start, "α")])
            .unwrap();
        let reference = store
            .content_descriptor(&live_content_source(&start, 0), Rep::Utf8Text)
            .unwrap()
            .unwrap();
        assert!(
            store
                .hold_publication_frames(&start, vec![text(2, &start, "secret")])
                .is_err()
        );
        assert_eq!(
            store
                .content_descriptor(&live_content_source(&start, 0), Rep::Utf8Text)
                .unwrap()
                .unwrap(),
            reference
        );

        store.persist_held_publication(&start).unwrap();
        assert_eq!(checkpoint_count(&durable), 1);
        store
            .hold_publication_frames(&start, vec![text(1, &start, "🙂")])
            .unwrap();
        assert_eq!(read_content_bytes(&store, &reference), "α".as_bytes());

        store.persist_held_publication(&start).unwrap();
        assert_eq!(checkpoint_count(&durable), 2);
        (start, reference)
    };
    let store = durable.open();
    assert_eq!(read_content_bytes(&store, &reference), "α".as_bytes());
    let latest = store
        .content_descriptor(&live_content_source(&start, 0), Rep::Utf8Text)
        .unwrap()
        .unwrap();
    assert_eq!(read_content_bytes(&store, &latest), "α🙂".as_bytes());
    for mutate in 0..5 {
        let mut forged = reference.clone();
        match mutate {
            0 => forged.readable_end = latest.readable_end,
            1 => forged.content_revision = latest.content_revision,
            2 => forged.representation = Rep::RawJsonUtf8,
            3 => {
                forged.conversation_id =
                    ConversationId::new("conv_601cccec-75c7-703d-af18-cdf2cb42a8a3");
            }
            _ => {
                if let rustx_observation::content::ContentSource::LivePublicationPrefix {
                    attempt_id,
                    ..
                } = &mut forged.source
                {
                    *attempt_id = AttemptId::new("foreign-attempt");
                }
            }
        }
        assert!(
            store.content_read(&forged, 0, 1).is_err(),
            "forged evidence {mutate}"
        );
    }
    let facts = event_count(&store);
    let streams = store.load_unsettled_publication_streams().unwrap();
    store.content_read(&latest, 1, 1).unwrap();
    assert_eq!(event_count(&store), facts);
    assert_eq!(store.load_unsettled_publication_streams().unwrap(), streams);
    store.abort_publication(&start, fixed_time()).unwrap();
    assert!(
        store.content_read(&reference, 0, 1).is_err(),
        "expired live ref must not redirect"
    );
}
#[test]
fn t19_raw_tool_json_retains_original_bytes_after_canonical_commit() {
    use rustx_observation::content::{ContentRepresentation as Rep, ContentSource};
    let durable = Durable::new();
    let raw = "{ \n}\t";
    let (message_id, live) = {
        let store = durable.open();
        store.initialize(&[]).unwrap();
        start_attempt(&store);
        let (_, start) = prepared_test_stream(&store, "1");
        let call = ToolCallId::new("raw-call");
        store
            .hold_publication_frames(&start, vec![proposal_start_frame(&start, 0, &call)])
            .unwrap();
        store
            .hold_publication_frames(
                &start,
                vec![proposal_arguments_frame(
                    &start,
                    1,
                    ContentBlockIndex::new(0),
                    &call,
                    raw,
                )],
            )
            .unwrap();
        store.persist_held_publication(&start).unwrap();
        assert_eq!(checkpoint_count(&durable), 1);
        let live = store
            .content_descriptor(&live_content_source(&start, 0), Rep::RawJsonUtf8)
            .unwrap()
            .unwrap();
        assert_eq!(read_content_bytes(&store, &live), raw.as_bytes());
        store
            .hold_publication_frames(
                &start,
                vec![proposal_complete_frame_with(
                    &start,
                    2,
                    ContentBlockIndex::new(0),
                    &call,
                    ToolId::new("tool-alpha"),
                    "alpha",
                )],
            )
            .unwrap();

        let message = assistant_with_tool(&start.message_id, &call);
        store
            .settle_model_turn(settlement(
                &start,
                &[frame(&start, 3, PublicationPayload::TerminalOnly)],
                &message,
            ))
            .unwrap();
        (start.message_id, live)
    };
    let store = durable.open();
    assert!(store.content_read(&live, 0, 1).is_err());
    let source = ContentSource::CanonicalMessageBlock {
        component: rustx_observation::content::CanonicalContentComponent::Payload,
        locator: rustx_observation::content::CanonicalContentLocator::ByMessageId { message_id },
        block_index: ContentBlockIndex::new(0),
    };
    let raw_ref = store
        .content_descriptor(&source, Rep::RawJsonUtf8)
        .unwrap()
        .unwrap();
    assert_eq!(read_content_bytes(&store, &raw_ref), raw.as_bytes());
    let structural = store
        .content_descriptor(&source, Rep::CanonicalJsonV1)
        .unwrap()
        .unwrap();
    assert_eq!(read_content_bytes(&store, &structural), b"{}");
    assert!(
        store
            .content_descriptor(&source, Rep::BinaryBytes)
            .unwrap()
            .is_none(),
        "artifact references do not grant transcript binary bytes"
    );
}

#[test]
fn t19_parsed_only_tool_value_never_invents_canonical_raw_json() {
    use rustx_observation::content::{ContentRepresentation as Rep, ContentSource};
    let durable = Durable::new();
    let store = durable.open();
    store.initialize(&[]).unwrap();
    start_attempt(&store);
    let (_, start) = prepared_test_stream(&store, "1");
    let call = ToolCallId::new("parsed-only-call");
    store
        .hold_publication_frames(
            &start,
            vec![
                proposal_start_frame(&start, 0, &call),
                proposal_complete_frame_with(
                    &start,
                    1,
                    ContentBlockIndex::new(0),
                    &call,
                    ToolId::new("tool-alpha"),
                    "alpha",
                ),
            ],
        )
        .unwrap();
    let provisional = store
        .content_descriptor(&live_content_source(&start, 0), Rep::RawJsonUtf8)
        .unwrap()
        .unwrap();
    assert_eq!(
        provisional.readable_end, 0,
        "an opened raw stream has a real empty provisional prefix"
    );

    store
        .settle_model_turn(settlement(
            &start,
            &[frame(&start, 2, PublicationPayload::TerminalOnly)],
            &assistant_with_tool(&start.message_id, &call),
        ))
        .unwrap();
    let source = ContentSource::CanonicalMessageBlock {
        component: rustx_observation::content::CanonicalContentComponent::Payload,
        locator: rustx_observation::content::CanonicalContentLocator::ByMessageId {
            message_id: start.message_id,
        },
        block_index: ContentBlockIndex::new(0),
    };
    assert!(
        store
            .content_descriptor(&source, Rep::RawJsonUtf8)
            .unwrap()
            .is_none(),
        "a parsed Value cannot manufacture an original raw JSON representation"
    );
    let structural = store
        .content_descriptor(&source, Rep::CanonicalJsonV1)
        .unwrap()
        .unwrap();
    assert_eq!(read_content_bytes(&store, &structural), b"{}");
    assert!(store.content_read(&provisional, 0, 1).is_err());
}

#[test]
fn t08_t09_t19_lineage_keeps_original_raw_bytes_after_parent_removal() {
    use rustx_observation::content::{
        CanonicalContentComponent as Component, ContentRepresentation as Rep, ContentSource,
    };
    use rustx_session::LineageSeed;
    use rustx_transcript::message::types::{
        InboundKind, UserContentBlock, UserMessageBlock, UserSource,
    };
    let parent = Durable::new();
    let original = "λ🙂".repeat(350_000);
    let raw = format!(
        "{{ \n \"text\" : {} \n}}\t",
        serde_json::to_string(&original).unwrap()
    );
    let store = parent.open();
    store.initialize(&[]).unwrap();
    start_attempt(&store);
    let (_, start) = prepared_test_stream(&store, "1");
    let call = ToolCall {
        id: ToolCallId::new("lineage-raw-call"),
        tool_id: ToolId::new("tool-alpha"),
        name: "alpha".into(),
        arguments: serde_json::from_str(&raw).unwrap(),
        arguments_error: None,
    };
    store
        .hold_publication_frames(
            &start,
            vec![
                proposal_start_frame(&start, 0, &call.id),
                proposal_arguments_frame(&start, 1, ContentBlockIndex::new(0), &call.id, &raw),
                frame(
                    &start,
                    2,
                    PublicationPayload::ProposedToolCallCompleted {
                        block_index: ContentBlockIndex::new(0),
                        call: call.clone(),
                    },
                ),
            ],
        )
        .unwrap();

    store
        .settle_model_turn(settlement(
            &start,
            &[frame(&start, 3, PublicationPayload::TerminalOnly)],
            &MessageBlock::Assistant(AssistantMessageBlock {
                aborted: false,
                id: start.message_id.clone(),
                content: vec![AssistantContentBlock::ToolCall(call)],
            }),
        ))
        .unwrap();
    let inbound = MessageId::new("inherited-large-user");
    store
        .append_canonical(&MessageBlock::User(UserMessageBlock {
            id: inbound.clone(),
            content: vec![UserContentBlock::Text(TextBlock {
                text: original.clone(),
            })],
            source: UserSource::Human,
            kind: InboundKind::Message,
            timestamp: None,
        }))
        .unwrap();
    let parent_source = ContentSource::CanonicalMessageBlock {
        component: Component::Payload,
        locator: rustx_observation::content::CanonicalContentLocator::ByMessageId {
            message_id: start.message_id.clone(),
        },
        block_index: ContentBlockIndex::new(0),
    };
    let parent_ref = store
        .content_descriptor(&parent_source, Rep::RawJsonUtf8)
        .unwrap()
        .unwrap();
    let captured = store
        .read_lineage_cut(store.load_head().unwrap().revision)
        .unwrap();
    assert_eq!(captured.raw_tool_arguments.len(), 1);
    assert_eq!(captured.raw_tool_arguments[0].bytes, raw.as_bytes());
    let seed = LineageSeed::history(captured.canonical)
        .with_completed_responses(captured.completed_responses)
        .unwrap()
        .with_turns(captured.turns)
        .unwrap()
        .with_projections(captured.projections)
        .unwrap()
        .with_raw_tool_arguments(captured.raw_tool_arguments)
        .unwrap();
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("child.sqlite");
    let child_id = ConversationId::generate();
    let child = Session::open(child_id.clone(), &path).unwrap();
    child.initialize_lineage(&seed).unwrap();
    drop(store);
    drop(parent);
    drop(child);
    let child = Session::open(child_id.clone(), &path).unwrap();
    assert!(child.content_read(&parent_ref, 0, 1).is_err());
    let child_ref = child
        .content_descriptor(&parent_source, Rep::RawJsonUtf8)
        .unwrap()
        .unwrap();
    assert_eq!(child_ref.conversation_id, child_id);
    assert_eq!(read_content_bytes(&child, &child_ref), raw.as_bytes());
    let user_ref = child
        .content_descriptor(
            &ContentSource::CanonicalMessageBlock {
                component: Component::Payload,
                locator: rustx_observation::content::CanonicalContentLocator::ByMessageId {
                    message_id: inbound,
                },
                block_index: ContentBlockIndex::new(0),
            },
            Rep::Utf8Text,
        )
        .unwrap()
        .unwrap();
    assert_eq!(read_content_bytes(&child, &user_ref), original.as_bytes());
    let heads = child
        .message_header_page(&child.observation_read_cut().unwrap(), None, 32)
        .unwrap();
    assert!(
        heads
            .headers
            .iter()
            .flat_map(|header| &header.content)
            .all(|binding| binding.content_ref.conversation_id == child_id)
    );
    assert!(
        heads
            .headers
            .iter()
            .flat_map(|header| &header.content)
            .any(|binding| binding.content_ref.representation == Rep::RawJsonUtf8)
    );
}

#[test]
fn t08_t12_t19_live_tool_metadata_keeps_exact_components_and_frame_frontiers() {
    use rustx_observation::content::{
        ContentRepresentation as Rep, ContentSource, PublicationContentComponent as Component,
    };
    let durable = Durable::new();
    let store = durable.open();
    store.initialize(&[]).unwrap();
    start_attempt(&store);
    let (_, start) = prepared_test_stream(&store, "1");
    let name = "工具 name ".repeat(250_000);
    let call_id = ToolCallId::new("large-name");
    store
        .hold_publication_frames(
            &start,
            vec![proposal_start_frame_with(
                &start,
                0,
                ContentBlockIndex::new(0),
                &call_id,
                ToolId::new("tool-alpha"),
                &name,
            )],
        )
        .unwrap();
    let mut source = live_content_source(&start, 0);
    let ContentSource::LivePublicationPrefix { component, .. } = &mut source else {
        unreachable!()
    };
    *component = Component::BlockMetadata;
    let first = store
        .content_descriptor_at(&source, Rep::CanonicalJsonV1, 1)
        .unwrap()
        .unwrap();
    assert!(first.readable_end > 1_048_576);
    assert!(
        store
            .content_descriptor_at(&source, Rep::CanonicalJsonV1, 2)
            .unwrap()
            .is_none()
    );
    let metadata: serde_json::Value =
        serde_json::from_slice(&read_content_bytes(&store, &first)).unwrap();
    assert_eq!(metadata["name"], name);
    assert_eq!(metadata["id"], call_id.as_str());
    assert!(metadata.get("arguments").is_none());
    let mut forged = first.clone();
    let ContentSource::LivePublicationPrefix { component, .. } = &mut forged.source else {
        unreachable!()
    };
    *component = Component::Payload;
    assert!(store.content_read(&forged, 0, 1).is_err());
    store.abort_publication(&start, fixed_time()).unwrap();
    assert!(store.content_read(&first, 0, 1).is_err());
}

#[test]
fn t08_t15_t20_request_detail_ranges_are_frozen_allowlisted_and_bounded() {
    let durable = Durable::new();
    let prompt = "λ🙂".repeat(700_000);
    let body = "model context ".repeat(10_000);
    let store = durable.open();
    let messages: Vec<_> = (0..73)
        .map(|index| {
            MessageBlock::Assistant(AssistantMessageBlock {
                aborted: false,
                id: MessageId::new(format!("frozen-context-{index}")),
                content: vec![AssistantContentBlock::Text(TextBlock {
                    text: body.clone(),
                })],
            })
        })
        .collect();
    assert!(
        messages
            .iter()
            .all(|message| serde_json::to_vec(message).unwrap().len() < 1_048_576)
    );
    assert!(messages.len() * body.len() > 9 * 1_048_576);
    store.initialize(&messages).unwrap();
    let head = store.load_head().unwrap();
    let mut configured = invocation();
    configured
        .request_params
        .insert("top_p".into(), serde_json::json!(0.9));
    configured.request_params.insert(
        "api_key".into(),
        serde_json::json!("secret-key".repeat(200_000)),
    );
    let mut snapshot = RequestSnapshot::new(
        rustx_declarations::runtime::permission::mode::ExecutionPermissionMode::FullAccess,
        RequestIdentity {
            attempt_id: attempt(),
            turn: TurnId::new("trace-source"),
            retry_number: 0,
        },
        rustx_model::context::resources::LedgerFrontier(head.revision.get()),
        prompt.clone(),
        Vec::new(),
        rustx::runtime::RuntimeResourceRevision::new(1),
        configured,
        64_000,
        None,
        Vec::new(),
        CapabilityRevision::new(1),
        ContextGeneration {
            id: 1,
            contributors: Vec::new(),
        },
        None,
        Vec::new(),
    );
    crate::freeze_request(&store, &mut snapshot);
    start_attempt(&store);
    store
        .append_fixture_event(envelope(
            "turn",
            snapshot.identity.turn.as_str(),
            RuntimeEvent::TurnStarted,
        ))
        .unwrap();
    let started = store
        .commit_model_turn_start(&[], &snapshot, fixed_time())
        .unwrap()
        .started;
    let request = snapshot.request_id;
    let header = store
        .request_summary_header(&request, started.sequence)
        .unwrap();
    assert!(header.deferred);
    assert!(serde_json::to_vec(&header).unwrap().len() < 16_384);
    assert_eq!(
        store
            .request_identity_at(started.sequence, started.sequence)
            .unwrap(),
        Some(request.clone())
    );
    assert!(
        store
            .request_summary_header(&request, started.sequence - 1)
            .is_err()
    );
    drop(store);
    let store = durable.open();
    let prompt_path = vec!["effective_system_prompt".into(), "text".into()];
    let mut offset = 0;
    let mut bytes = Vec::new();
    loop {
        let chunk = store
            .request_value_read(&request, started.sequence, &prompt_path, offset, 65_536)
            .unwrap();
        assert!(chunk.bytes.len() <= 65_536);
        bytes.extend_from_slice(&chunk.bytes);
        if let Some(next) = chunk.next_offset {
            assert!(next > offset);
            offset = next;
        } else {
            break;
        }
    }
    assert_eq!(serde_json::from_slice::<String>(&bytes).unwrap(), prompt);
    let mut offset = 0;
    let mut count = 0;
    loop {
        let page = store
            .request_field_page(&request, started.sequence, &["messages".into()], offset, 32)
            .unwrap();
        assert_eq!(page.total, 73);
        assert!(page.fields.len() <= 32);
        assert!(serde_json::to_vec(&page).unwrap().len() < 786_432);
        count += page.fields.len();
        if let Some(next) = page.next_offset {
            assert!(next > offset);
            offset = next;
        } else {
            break;
        }
    }
    assert_eq!(count, 73);
    let option = store
        .request_value_read(&request, started.sequence, &["options".into()], 0, 65_536)
        .unwrap();
    let decoded = String::from_utf8(option.bytes).unwrap();
    assert!(decoded.contains("top_p"));
    assert!(!decoded.contains("api_key") && !decoded.contains("secret-key"));
    assert!(
        store
            .request_value_read(&request, started.sequence, &["api_key".into()], 0, 1)
            .is_err()
    );
    assert!(
        store
            .request_value_read(
                &request,
                started.sequence,
                &prompt_path,
                bytes.len() as u64 + 1,
                1
            )
            .is_err()
    );
    assert!(
        store
            .request_value_read(&request, started.sequence, &prompt_path, 0, 65_537)
            .is_err()
    );
}

#[test]
fn t08_t15_request_field_pages_advance_past_large_keys_without_losing_source_bytes() {
    let durable = Durable::new();
    let store = durable.open();
    store.initialize(&[]).unwrap();
    let huge_key = "ζ🙂".repeat(400_000);
    let mut schema = serde_json::Map::new();
    for index in 0..80 {
        schema.insert(format!("field-{index:03}"), serde_json::json!(index));
    }
    schema.insert("@80".into(), serde_json::json!("reserved-looking-key"));
    schema.insert(huge_key.clone(), serde_json::json!("large-key-value"));
    let mut snapshot = RequestSnapshot::new(
        rustx_declarations::runtime::permission::mode::ExecutionPermissionMode::FullAccess,
        RequestIdentity {
            attempt_id: attempt(),
            turn: TurnId::new("source-large-key"),
            retry_number: 0,
        },
        rustx_model::context::resources::LedgerFrontier(store.load_head().unwrap().revision.get()),
        "prompt".into(),
        Vec::new(),
        rustx::runtime::RuntimeResourceRevision::new(1),
        invocation(),
        64_000,
        None,
        vec![rustx_transcript::tools::types::ModelToolDefinition {
            id: ToolId::new("schema-tool"),
            name: "schema_tool".into(),
            description: "description".into(),
            input_schema: serde_json::Value::Object(schema).into(),
        }],
        CapabilityRevision::new(1),
        ContextGeneration {
            id: 1,
            contributors: Vec::new(),
        },
        None,
        Vec::new(),
    );
    crate::freeze_request(&store, &mut snapshot);
    start_attempt(&store);
    store
        .append_fixture_event(envelope(
            "turn",
            snapshot.identity.turn.as_str(),
            RuntimeEvent::TurnStarted,
        ))
        .unwrap();
    let sequence = store
        .commit_model_turn_start(&[], &snapshot, fixed_time())
        .unwrap()
        .started
        .sequence;
    let request = snapshot.request_id;
    drop(store);
    let store = durable.open();
    let parent = vec![
        "tools".into(),
        "0".into(),
        "input_schema".into(),
        "value".into(),
    ];
    let mut offset = 0;
    let mut count = 0;
    let mut large = None;
    let mut reserved = None;
    loop {
        let page = store
            .request_field_page(&request, sequence, &parent, offset, 32)
            .unwrap();
        assert_eq!(page.total, 82);
        assert!(page.fields.len() <= 32);
        assert!(serde_json::to_vec(&page).unwrap().len() < 786_432);
        for field in &page.fields {
            assert!(serde_json::to_vec(&field.path).unwrap().len() < 4096);
            if let Some(key) = &field.key {
                if key.encoded_bytes > 65_536 {
                    large = Some(key.clone());
                    assert_eq!(field.value, serde_json::json!("large-key-value"));
                } else {
                    reserved = Some(key.clone());
                }
            }
        }
        count += page.fields.len();
        if let Some(next) = page.next_offset {
            assert!(next > offset);
            offset = next;
        } else {
            break;
        }
    }
    assert_eq!(count, 82);
    let large = large.unwrap();
    let mut offset = 0;
    let mut bytes = Vec::new();
    loop {
        let chunk = store
            .request_value_read(&request, sequence, &large.path, offset, 65_536)
            .unwrap();
        assert!(chunk.bytes.len() <= 65_536);
        bytes.extend_from_slice(&chunk.bytes);
        if let Some(next) = chunk.next_offset {
            assert!(next > offset);
            offset = next;
        } else {
            break;
        }
    }
    assert_eq!(serde_json::from_slice::<String>(&bytes).unwrap(), huge_key);
    let reserved = reserved.unwrap();
    let bytes = store
        .request_value_read(&request, sequence, &reserved.path, 0, 65_536)
        .unwrap()
        .bytes;
    assert_eq!(serde_json::from_slice::<String>(&bytes).unwrap(), "@80");
    assert!(
        store
            .request_value_read(
                &request,
                sequence,
                &[
                    "tools".into(),
                    "0".into(),
                    "input_schema".into(),
                    "value".into(),
                    huge_key
                ],
                0,
                1
            )
            .is_err()
    );
}

#[test]
fn t19_live_receipts_pin_each_held_frame_without_later_source_reads() {
    let durable = Durable::new();
    let store = durable.open();
    store.initialize(&[]).unwrap();
    start_attempt(&store);
    let (_, start) = prepared_test_stream(&store, "1");
    let data = |frame: &PublicationFrame| match &frame.payload {
        PublicationPayload::TextSuffix { suffix, .. } => suffix.as_ptr(),
        _ => panic!("expected text"),
    };
    let first = text(0, &start, "α");
    let ptr = data(&first);
    let (output, _) = store
        .hold_publication_frames(&start, vec![first, text(1, &start, "🙂")])
        .unwrap();
    assert_eq!(data(output.frame(0).unwrap()), ptr);
    assert_eq!(output.revision(), 2);
    assert_eq!(output.indexed_frames(), 0);
    for index in 0..2 {
        let frame = output.frame(index).unwrap();
        assert_eq!(frame.stream_id, start.stream_id);
        assert_eq!(frame.sequence, index);
        let head = output.head(index + 1, 1, 256).unwrap();
        assert_eq!(output.indexed_frames() as u64, index + 1);
        assert_eq!(head.rows[0].content.len(), 1);
        assert_eq!(head.rows[0].content[0].content_revision, index + 1);
    }
    let first = output.head(1, 1, 256).unwrap();
    let second = output.head(2, 1, 256).unwrap();
    let initial = &first.rows[0].content[0];
    let appended = &second.rows[0].content[0];
    assert_eq!(initial.readable_end, 2);
    assert_eq!(appended.readable_end - initial.readable_end, 4);
    assert_eq!(appended.readable_end, 6);
    assert_eq!(read_content_bytes(&store, initial), "α".as_bytes());

    assert!(
        store
            .hold_publication_frames(&start, vec![text(3, &start, "gap")])
            .is_err()
    );
    assert_eq!(read_content_bytes(&store, appended), "α🙂".as_bytes());

    let (terminal, began) = store
        .hold_publication_frames(&start, vec![text(2, &start, "!")])
        .unwrap();
    assert!(!began);
    assert_eq!(terminal.indexed_frames(), 2);
    let last = terminal.head(3, 1, 256).unwrap();
    let reference = &last.rows[0].content[0];
    assert_eq!(reference.readable_end, 7);
    assert_eq!(reference.content_revision, 3);
    assert_eq!(reference.readable_end - appended.readable_end, 1);
    assert!(output.head(3, 1, 256).is_err());
    assert_eq!(output.head(1, 1, 256).unwrap().rows[0].preview, "α");
    assert_eq!(read_content_bytes(&store, initial), "α".as_bytes());
}

#[test]
fn t15_t19_t20_live_native_pages_seek_sparse_block_and_tool_ordinals_at_fixed_p_frontier() {
    use rustx_observation::content::{ContentSource, PublicationContentComponent};
    let durable = Durable::new();
    let store = durable.open();
    store.initialize(&[]).unwrap();
    start_attempt(&store);
    let (_, start) = prepared_test_stream(&store, "1");
    let mut frames = Vec::new();
    for index in 0..73_u32 {
        let block = ContentBlockIndex::new((72 - index) * 3);
        let payload = if index % 3 == 0 {
            PublicationPayload::ProposedToolCallStarted {
                block_index: block,
                call: rustx_transcript::tools::types::ToolCallStart {
                    id: ToolCallId::new(format!("sparse-live-{index}")),
                    tool_id: ToolId::new("sparse-tool"),
                    name: "sparse".into(),
                },
            }
        } else {
            PublicationPayload::TextSuffix {
                block_index: block,
                suffix: format!("text-{index}"),
            }
        };
        frames.push(PublicationFrame {
            stream_id: start.stream_id.clone(),
            message_id: start.message_id.clone(),
            sequence: u64::from(index),
            payload,
        });
    }
    let count = frames.len();
    let (output, _) = store.hold_publication_frames(&start, frames).unwrap();
    for index in 0..count {
        let head = output.head(index as u64 + 1, count, 256).unwrap();
        assert_eq!(head.rows[index].ordinal, index);
        assert_eq!(head.blocks, index + 1);
        assert_eq!(head.tools, (index + 3) / 3);
        assert_eq!(
            head.rows[index].tool_ordinal,
            if index % 3 == 0 {
                Some(index as u64 / 3)
            } else {
                None
            }
        );
    }
    let source = ContentSource::LivePublicationPrefix {
        component: PublicationContentComponent::Payload,
        stream_id: start.stream_id.clone(),
        message_id: start.message_id.clone(),
        attempt_id: start.attempt_id.clone(),
        turn_id: start.turn_id.clone(),
        publication_request_id: start.request_id.clone(),
        block_index: ContentBlockIndex::new(216),
    };
    let first = store.live_block_header_page(&source, 33, 0, 32).unwrap();
    assert_eq!(first.total, 33);
    assert_eq!(first.headers.len(), 32);
    assert_eq!(first.next_offset, Some(32));
    for (ordinal, header) in first.headers.iter().enumerate() {
        assert_eq!(header.position, ordinal as u64);
        assert_eq!(
            header.block_index.get(),
            (72 - u32::try_from(ordinal).unwrap()) * 3
        );
        assert!(
            header
                .content
                .iter()
                .all(|reference| reference.content_revision <= 33)
        );
    }
    let second = store.live_block_header_page(&source, 33, 32, 32).unwrap();
    assert_eq!(second.headers.len(), 1);
    assert!(second.next_offset.is_none());
    let tools = store.live_tool_header_page(&source, 33, 0, 32).unwrap();
    assert_eq!(tools.total, 11);
    assert_eq!(tools.headers.len(), 11);
    assert!(tools.next_offset.is_none());
    for (ordinal, header) in tools.headers.iter().enumerate() {
        assert_eq!(header.position, ordinal as u64);
        assert_eq!(header.kind, "tool_call");
        assert!(!header.assembled);
        assert_eq!(header.content.len(), 2);
        assert!(
            header
                .content
                .iter()
                .all(|reference| reference.content_revision <= 33)
        );
    }
    let mut forged = source;
    let ContentSource::LivePublicationPrefix { attempt_id, .. } = &mut forged else {
        unreachable!();
    };
    *attempt_id = AttemptId::new("different-owner");
    assert!(store.live_block_header_page(&forged, 33, 0, 32).is_err());
}

#[test]
fn t09_t19_live_metadata_revisions_keep_exact_frame_evidence() {
    let durable = Durable::new();
    let store = durable.open();
    store.initialize(&[]).unwrap();
    start_attempt(&store);
    let (_, start) = prepared_test_stream(&store, "1");
    let block = ContentBlockIndex::new(0);
    let id = ToolCallId::new("metadata-revision");
    let tool = ToolId::new("metadata-tool");
    let (first, _) = store
        .hold_publication_frames(
            &start,
            vec![PublicationFrame {
                stream_id: start.stream_id.clone(),
                message_id: start.message_id.clone(),
                sequence: 0,
                payload: PublicationPayload::ProposedToolCallStarted {
                    block_index: block,
                    call: rustx_transcript::tools::types::ToolCallStart {
                        id: id.clone(),
                        tool_id: tool.clone(),
                        name: "alpha".into(),
                    },
                },
            }],
        )
        .unwrap();
    let (second, _) = store
        .hold_publication_frames(
            &start,
            vec![PublicationFrame {
                stream_id: start.stream_id.clone(),
                message_id: start.message_id.clone(),
                sequence: 1,
                payload: PublicationPayload::ProposedToolCallCompleted {
                    block_index: block,
                    call: rustx_transcript::tools::types::ToolCall {
                        id,
                        tool_id: tool,
                        name: "alpha".into(),
                        arguments: serde_json::json!({}),
                        arguments_error: None,
                    },
                },
            }],
        )
        .unwrap();
    let previous = first.head(1, 1, 256).unwrap();
    let current = second.head(2, 1, 256).unwrap();
    let old = previous.rows[0].content.last().unwrap();
    let new = current.rows[0].content.last().unwrap();
    assert_eq!(old.readable_end, new.readable_end);
    assert_ne!(old.content_revision, new.content_revision);
    let original: serde_json::Value =
        serde_json::from_slice(&read_content_bytes(&store, old)).unwrap();
    let replaced: serde_json::Value =
        serde_json::from_slice(&read_content_bytes(&store, new)).unwrap();
    assert_eq!(original["name"], "alpha");
    assert_eq!(replaced["name"], "alpha");
    assert_eq!(original, replaced);
    store.persist_held_publication(&start).unwrap();
    drop(store);
    let store = durable.open();
    assert_eq!(
        serde_json::from_slice::<serde_json::Value>(&read_content_bytes(&store, old)).unwrap()["name"],
        "alpha"
    );
}

#[test]
fn t10_t19_live_document_avoids_derived_display_writes_and_preserves_original_raw_json() {
    use rustx_observation::content::{
        CanonicalContentComponent, CanonicalContentLocator, ContentRepresentation, ContentSource,
    };
    let durable = Durable::new();
    let store = durable.open();
    store.initialize(&[]).unwrap();
    start_attempt(&store);
    let (_, start) = prepared_test_stream(&store, "layout-failure");
    let call = ToolCallId::new("raw-layout-failure");
    let connection = rusqlite::Connection::open(&durable.path).unwrap();
    let derived_tables: u64 = connection.query_row(
        "SELECT count(*) FROM sqlite_schema WHERE name IN ('content_source_ids','content_segments','content_frontiers')", [], |row| row.get(0),
    ).unwrap();
    assert_eq!(derived_tables, 0);
    let (first, _) = store
        .hold_publication_frames(&start, vec![proposal_start_frame(&start, 0, &call)])
        .unwrap();
    assert_eq!(first.head(1, 1, 256).unwrap().tools, 1);
    let raw = " { \n } ";
    let (rest, _) = store
        .hold_publication_frames(
            &start,
            vec![
                proposal_arguments_frame(&start, 1, ContentBlockIndex::new(0), &call, raw),
                proposal_complete_frame_with(
                    &start,
                    2,
                    ContentBlockIndex::new(0),
                    &call,
                    ToolId::new("tool-alpha"),
                    "alpha",
                ),
            ],
        )
        .unwrap();
    assert_eq!(rest.head(2, 1, 256).unwrap().rows[0].preview, raw);
    assert!(rest.head(3, 1, 256).unwrap().rows[0].assembled);

    let message = assistant_with_tool(&start.message_id, &call);
    store
        .settle_model_turn(settlement(
            &start,
            &[frame(&start, 3, PublicationPayload::TerminalOnly)],
            &message,
        ))
        .unwrap();
    assert_eq!(store.load_canonical().unwrap(), vec![message]);
    let reference = store
        .content_descriptor(
            &ContentSource::CanonicalMessageBlock {
                locator: CanonicalContentLocator::ByMessageId {
                    message_id: start.message_id.clone(),
                },
                component: CanonicalContentComponent::Payload,
                block_index: ContentBlockIndex::new(0),
            },
            ContentRepresentation::RawJsonUtf8,
        )
        .unwrap()
        .unwrap();
    assert_eq!(read_content_bytes(&store, &reference), raw.as_bytes());
    drop(store);
    let reopened = durable.open();
    assert_eq!(read_content_bytes(&reopened, &reference), raw.as_bytes());
}

#[test]
fn t10_t19_statistics_source_failure_does_not_refuse_native_request() {
    let durable = Durable::new();
    let store = durable.open();
    store.initialize(&[]).unwrap();
    start_attempt(&store);
    let (request, start) = prepared_test_stream(&store, "source-family-failure");
    let connection = rusqlite::Connection::open(&durable.path).unwrap();
    let witness = store.observation_event_witness(1, 1).unwrap().unwrap();
    assert_eq!(witness.event_kind, "attempt_started");
    assert!(store.observation_statistics(1).is_ok());
    connection
        .execute(
            "UPDATE entries SET event_json=json_set(event_json,'$.timestamp','not-a-time') WHERE wire_sequence=1",
            [],
        )
        .unwrap();
    assert!(store.observation_statistics(1).is_err());
    assert_eq!(
        store.load_request_snapshot(&request).unwrap().request_id,
        request
    );
    store
        .hold_publication_frames(
            &start,
            vec![text(0, &start, "semantic execution continues")],
        )
        .unwrap();

    let message = assistant(&start.message_id, "semantic execution continues");
    store
        .settle_model_turn(settlement(
            &start,
            &[frame(&start, 1, PublicationPayload::TerminalOnly)],
            &message,
        ))
        .unwrap();
    assert_eq!(store.load_canonical().unwrap(), vec![message]);
}

#[test]
fn t08_t19_native_usage_u64_frontier_and_opaque_canonical_bytes_remain_exact() {
    use rustx_model::types::{ModelUsage, UsageDetails};
    use rustx_observation::content::{
        CanonicalContentComponent, CanonicalContentLocator, ContentRepresentation, ContentSource,
    };
    let store = Session::in_memory(conversation_id()).unwrap();
    store.initialize(&[]).unwrap();
    start_attempt(&store);
    let request = start_request(&store, "wide-usage");
    let event = store
        .append_fixture_event(envelope(
            "wide-usage",
            "wide-usage",
            RuntimeEvent::ModelRequestCompleted {
                owner: agent_owner("wide-usage"),
                request_id: request,
                finish_reason: ModelFinishReason::Stop,
                usage: Some(ModelUsage {
                    input_tokens: Some(u64::MAX),
                    output_tokens: Some(u64::MAX),
                    total_tokens: Some(u64::MAX),
                    details: Some(UsageDetails {
                        reasoning_tokens: Some(u64::MAX),
                        cached_input_tokens: Some(u64::MAX),
                        cache_write_input_tokens: None,
                    }),
                }),
                generation: None,
            },
        ))
        .unwrap();
    let witness = store
        .observation_event_witness(event.sequence, event.sequence)
        .unwrap()
        .unwrap();
    assert!(!witness.source_unavailable);
    assert_eq!(
        witness.value["usage"]["output_tokens"],
        u64::MAX.to_string()
    );
    let chunk = store
        .event_value_read(
            event.sequence,
            event.sequence,
            &["event".into(), "usage".into(), "output_tokens".into()],
            0,
            65_536,
        )
        .unwrap();
    assert_eq!(
        serde_json::from_slice::<String>(&chunk.bytes).unwrap(),
        u64::MAX.to_string()
    );
    let message = assistant_with_tools(
        &MessageId::new("wide-canonical"),
        vec![ToolCall {
            id: ToolCallId::new("wide-call"),
            tool_id: ToolId::new("wide-tool"),
            name: "wide".into(),
            arguments: serde_json::json!({"reported":u64::MAX}),
            arguments_error: None,
        }],
    );
    store.append_canonical(&message).unwrap();
    let reference = store
        .content_descriptor(
            &ContentSource::CanonicalMessageBlock {
                locator: CanonicalContentLocator::ByMessageId {
                    message_id: message.id().clone(),
                },
                component: CanonicalContentComponent::Payload,
                block_index: ContentBlockIndex::new(0),
            },
            ContentRepresentation::CanonicalJsonV1,
        )
        .unwrap()
        .unwrap();
    assert_eq!(
        read_content_bytes(&store, &reference),
        format!("{{\"reported\":{}}}", u64::MAX).as_bytes()
    );
}

#[test]
fn interruption_commits_held_partial_output_and_excludes_it_from_model_input() {
    let durable = Durable::new();
    let store = durable.open();
    store.initialize(&[]).unwrap();
    start_attempt(&store);
    let (_, start) = prepared_test_stream(&store, "aborted-prefix");
    store
        .hold_publication_frames(&start, vec![text(0, &start, "visible prefix")])
        .unwrap();

    store.persist_held_publication(&start).unwrap();
    assert_eq!(checkpoint_count(&durable), 1);
    store
        .hold_publication_frames(&start, vec![text(1, &start, " and held suffix")])
        .unwrap();

    let aborted = store
        .abort_publication(&start, fixed_time())
        .unwrap()
        .unwrap();
    assert!(matches!(
        aborted.event.event,
        RuntimeEvent::AssistantMessageCommitted { aborted: true, .. }
    ));
    let MessageBlock::Assistant(assistant) = aborted.message else {
        panic!("expected an Assistant entry")
    };
    assert!(assistant.aborted);
    assert_eq!(
        assistant.content,
        vec![AssistantContentBlock::Text(TextBlock {
            text: "visible prefix and held suffix".into()
        })]
    );
    drop(store);

    let reopened = durable.open();
    let header = reopened.message_header(&assistant.id).unwrap().unwrap();
    assert_eq!(header.kind, "aborted_assistant");
    assert_eq!(
        header.display,
        Some(MessageBlock::Assistant(assistant.clone()))
    );
    let page = reopened.load_transcript_page(None, 16).unwrap();
    assert!(page.entries.iter().any(|entry| matches!(&entry.item,
        rustx_session::TranscriptItem::Message { message: MessageBlock::Assistant(stored) } if stored == &assistant
    )));
    assert_eq!(reopened.load_unsettled_publication_streams().unwrap(), []);
    let history = reopened.projected_history().unwrap();
    assert!(history.messages.iter().all(|message| !matches!(message,
        rustx_model::input::ModelInputMessage::Canonical(MessageBlock::Assistant(message)) if message.aborted
    )));
}

#[test]
fn restart_interruption_classifies_the_retained_draft() {
    use rustx::observation::model_recovery::AbortedDraftProvenance;

    let durable = Durable::new();
    let store = durable.open();
    store.initialize(&[]).unwrap();
    store
        .append_fixture_event(envelope(
            "restart-start",
            "restart-draft",
            RuntimeEvent::AttemptStarted {
                attempt_id: attempt(),
            },
        ))
        .unwrap();
    let (request_id, start) = prepared_test_stream(&store, "restart-draft");
    store
        .hold_publication_frames(&start, vec![text(0, &start, "interrupted draft")])
        .unwrap();

    store.persist_held_publication(&start).unwrap();
    drop(store);

    recover_reopened(&durable);
    let store = durable.open();
    let cut = store.observation_read_cut().unwrap();
    let (page, ()) = store.transcript_view(&cut, None, 16, |_| ()).unwrap();
    let recovery = page.model_recovery.unwrap();
    let [draft] = recovery.drafts.as_slice() else {
        panic!("expected one interrupted draft: {recovery:?}");
    };
    assert_eq!(draft.provenance, Some(AbortedDraftProvenance::Interrupted));
    assert_eq!(draft.request_id, request_id);
    assert_eq!(draft.step.attempt_id, attempt());
    assert_eq!(recovery.chains, []);
}

#[test]
fn failed_checkpoint_keeps_the_prefix_available_for_one_retry() {
    let durable = Durable::new();
    let store = durable.open();
    store.initialize(&[]).unwrap();
    start_attempt(&store);
    let (_, start) = prepared_test_stream(&store, "checkpoint");
    let frames = vec![text(0, &start, "prefix")];
    let (output, began) = store.hold_publication_frames(&start, frames).unwrap();
    assert!(began);
    let db = rusqlite::Connection::open(&durable.path).unwrap();
    db.execute_batch("CREATE TRIGGER fail_frame BEFORE INSERT ON output_chunks BEGIN SELECT RAISE(ABORT,'checkpoint failure'); END;").unwrap();
    assert!(store.persist_held_publication(&start).is_err());
    assert_eq!(checkpoint_count(&durable), 0);
    assert_eq!(
        read_content_bytes(
            &store,
            &output.head(output.revision(), 1, 256).unwrap().rows[0].content[0]
        ),
        b"prefix"
    );
    db.execute_batch("DROP TRIGGER fail_frame").unwrap();
    store.persist_held_publication(&start).unwrap();
    store.persist_held_publication(&start).unwrap();
    assert_eq!(checkpoint_count(&durable), 1);
    drop(store);
    let report = recover_reopened(&durable);
    assert_eq!(report.publications, [start]);
    assert_eq!(checkpoint_count(&durable), 0);
}

#[test]
fn crash_before_the_first_checkpoint_leaves_no_partial_output() {
    for held in [false, true] {
        let durable = Durable::new();
        {
            let store = durable.open();
            store.initialize(&[]).unwrap();
            start_attempt(&store);
            let (_, start) = prepared_test_stream(&store, "no-output");
            if held {
                store
                    .hold_publication_frames(&start, vec![text(0, &start, "volatile")])
                    .unwrap();
            }
            assert_eq!(checkpoint_count(&durable), 0);
        }
        for _ in 0..2 {
            let report = recover_reopened(&durable);
            assert_eq!(report.publications, []);
            assert_eq!(report.committed.discarded_publications, []);
            assert_eq!(durable.open().load_canonical().unwrap(), []);
            assert_eq!(checkpoint_count(&durable), 0);
        }
    }
}
