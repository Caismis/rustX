//! A root Host attaches to committed foreground work. Without an execution
//! owner, passive recovery closes abandoned effects without repeating them.

use std::sync::Arc;

use chrono::{DateTime, TimeZone, Utc};
use rustx::runtime::identity::{
    AgentId, AttemptId, CapabilityRevision, ConversationId, EventId, MessageId, SubagentId,
    ToolCallId, ToolExecutionId, ToolId, TurnId,
};
use rustx_events::types::{
    AttemptFailure, BackgroundTerminalState, RuntimeEvent, RuntimeEventEnvelope,
    SubagentTerminalState,
};
use rustx_model::capabilities::{ModelCapabilities, ModelCompat};
use rustx_session::recovery::inspection::{Attachment, inspect, recover};
use rustx_session::work::{Step, Task};
use rustx_session::working_set::message_id_of;
use rustx_session::{InboundDraft, Session};
use rustx_transcript::context::assembly::ContextGeneration;
use rustx_transcript::message::content::TextBlock;
use rustx_transcript::message::types::{
    AssistantContentBlock, AssistantMessageBlock, InboundKind, MessageBlock, ToolMessageBlock,
    UserContentBlock, UserMessageBlock, UserSource,
};
use rustx_transcript::message::types::{ContentBlockIndex, ToolCallOccurrenceRef};
use rustx_transcript::runtime::types::{
    CancellationReason, RuntimeClock, RuntimeError, SystemClock,
};
use rustx_transcript::tools::types::{ToolCall, ToolExecutionResult, ToolExecutionStatus};
use tempfile::TempDir;
use {
    rustx::model::RequestSnapshot,
    rustx_declarations::model::protocol::ModelProtocol,
    rustx_declarations::model::request_params::RequestParams,
    rustx_model::invocation_config::ModelInvocationConfig,
    rustx_model::snapshot::{ModelRequestOwner, RequestIdentity},
    rustx_transcript::model::finish::ModelFinishReason,
};

const CONVERSATION: &str = "conv_913f99b1-8948-7c08-a391-6a5251940cc1";

fn fixed_time() -> DateTime<Utc> {
    Utc.with_ymd_and_hms(2026, 8, 7, 12, 0, 0)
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

fn text(text: &str) -> Vec<UserContentBlock> {
    vec![UserContentBlock::Text(TextBlock {
        text: text.to_owned(),
    })]
}

fn human(body: &str) -> InboundDraft {
    InboundDraft {
        message_id: None,
        source: UserSource::Human,
        kind: InboundKind::Message,
        content: text(body),
        timestamp: fixed_time(),
        correlation: None,
    }
}

fn user_block(id: &str, body: &str) -> MessageBlock {
    MessageBlock::User(UserMessageBlock {
        id: MessageId::new(id),
        content: text(body),
        source: UserSource::Human,
        kind: InboundKind::Message,
        timestamp: Some(fixed_time()),
    })
}

fn assistant_with_calls(id: &str, calls: &[&str]) -> MessageBlock {
    MessageBlock::Assistant(AssistantMessageBlock {
        aborted: false,
        id: MessageId::new(id),
        content: calls
            .iter()
            .map(|call| {
                AssistantContentBlock::ToolCall(ToolCall {
                    id: ToolCallId::new(*call),
                    tool_id: ToolId::new("tool-a"),
                    name: "alpha".to_owned(),
                    arguments: serde_json::json!({}),
                    arguments_error: None,
                })
            })
            .collect(),
    })
}

fn success_result(body: &str) -> ToolExecutionResult {
    ToolExecutionResult {
        todo_effects: Vec::new(),
        deliveries: Vec::new(),
        status: ToolExecutionStatus::Success,
        content: vec![rustx_transcript::tools::types::ToolResultContent::Text(
            TextBlock {
                text: body.to_owned(),
            },
        )],
        duration_ms: 7,
        exit_code: Some(0),
        artifacts: Vec::new(),
        truncation: None,
        workflow: None,
        managed_output: None,
    }
}

fn commit_recovery_tool_repair(
    store: &Session,
    assistant_message_id: &str,
    block_index: u32,
    call_id: &str,
    result: ToolExecutionResult,
) {
    let message_id = MessageId::new(format!("{assistant_message_id}-recovered-tool-{call_id}"));
    let block = MessageBlock::Tool(ToolMessageBlock {
        occurrence: rustx_transcript::message::types::ToolCallOccurrenceRef::new(
            rustx::runtime::identity::MessageId::new(assistant_message_id),
            rustx_transcript::message::types::ContentBlockIndex::new(block_index),
        ),
        id: message_id.clone(),
        tool_call_id: ToolCallId::new(call_id),
        tool_id: ToolId::new("tool-a"),
        result: result.into(),
    });
    let event = envelope(
        &format!("recovery-tool-committed:{message_id}"),
        None,
        None,
        RuntimeEvent::ToolMessageCommitted {
            message_id,
            tool_call_id: ToolCallId::new(call_id),
        },
    );
    store
        .append_canonical_batch_with_events(&[block], &[event])
        .expect("recovery tool repair commits atomically");
}

fn envelope(
    event_id: &str,
    attempt_id: Option<AttemptId>,
    turn_id: Option<TurnId>,
    event: RuntimeEvent,
) -> RuntimeEventEnvelope {
    RuntimeEventEnvelope {
        tool_occurrence: None,
        observation: None,
        event_id: EventId::new(event_id),
        sequence: 0,
        conversation_id: conversation_id(),
        attempt_id,
        turn_id,
        timestamp: fixed_time(),
        event,
    }
}

fn invocation(model: &str) -> ModelInvocationConfig {
    ModelInvocationConfig {
        replay_binding: Some("test-binding".into()),
        model: model.to_owned(),
        protocol: ModelProtocol::OpenAiChatCompletions,
        max_output_tokens: 128,
        request_params: RequestParams::new(),
        capabilities: ModelCapabilities::text_only(),
        compat: ModelCompat::default(),
    }
}

fn snapshot_at(
    store: &Session,
    attempt_id: &AttemptId,
    turn: &str,
    model: &str,
) -> RequestSnapshot {
    let head = store.load_head().expect("head");
    let mut snapshot = RequestSnapshot::new(
        rustx_declarations::runtime::permission::mode::ExecutionPermissionMode::FullAccess,
        RequestIdentity {
            attempt_id: attempt_id.clone(),
            turn: TurnId::new(turn),
            retry_number: 0,
        },
        rustx_model::context::resources::LedgerFrontier((head.revision).get()),
        "the frozen effective system prompt".to_owned(),
        Vec::new(),
        rustx::runtime::RuntimeResourceRevision::new(1),
        invocation(model),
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
    crate::freeze_request(store, &mut snapshot);
    snapshot
}

fn recover_reopened(durable: &Durable) -> Attachment {
    let store = durable.open();
    recover(&store, &FixedClock).expect("recovery succeeds")
}

fn all_events(store: &Session) -> Vec<RuntimeEvent> {
    let mut events = Vec::new();
    let mut cursor = None;
    loop {
        let page = store.read_events(cursor, 64).expect("events");
        if page.events.is_empty() {
            break;
        }
        events.extend(page.events.into_iter().map(|envelope| envelope.event));
        cursor = page.next_sequence;
        if cursor.is_none() {
            break;
        }
    }
    events
}

fn terminal_count(events: &[RuntimeEvent], attempt_id: &AttemptId) -> usize {
    events
        .iter()
        .filter(|event| match event {
            RuntimeEvent::AttemptCompleted { attempt_id: id, .. }
            | RuntimeEvent::AttemptCancelled { attempt_id: id, .. }
            | RuntimeEvent::AttemptTimedOut { attempt_id: id }
            | RuntimeEvent::AttemptLimitExceeded { attempt_id: id, .. }
            | RuntimeEvent::AttemptFailed { attempt_id: id, .. } => id == attempt_id,
            _ => false,
        })
        .count()
}

fn foreground(store: &Session, attempt: &AttemptId) -> Task {
    let task = store
        .dispatch_state(None)
        .unwrap()
        .task
        .expect("foreground task");
    assert_eq!(task.attempt.as_ref(), Some(attempt));
    assert_eq!(store.open_work().unwrap().task.as_ref(), Some(&task));
    task
}

fn assert_unowned_tools(
    store: &Session,
    attempt: &AttemptId,
    started: &[&str],
    pending: Option<(u32, &str)>,
) {
    let task = foreground(store, attempt);
    assert_eq!(task.step, Step::Complete);
    assert!(task.request.is_none());
    assert_tool_evidence(store, started, pending);
}

fn assert_tool_evidence(store: &Session, started: &[&str], pending: Option<(u32, &str)>) {
    let assistant = MessageId::new("assistant-1");
    let expected: Vec<_> = pending
        .into_iter()
        .map(|(index, call)| {
            (
                ToolCallOccurrenceRef::new(assistant.clone(), ContentBlockIndex::new(index)),
                ToolCallId::new(call),
            )
        })
        .collect();
    assert_eq!(
        store.unsettled_canonical_tool_calls(None).unwrap(),
        expected
    );
    let events = all_events(store);
    let starts: Vec<_> = events
        .iter()
        .filter_map(|event| match event {
            RuntimeEvent::ToolExecutionStarted { tool_call_id, .. } => Some(tool_call_id.as_str()),
            _ => None,
        })
        .collect();
    assert_eq!(starts, started);
}

#[test]
fn accepted_pending_inbound_survives_a_crash_unchanged() {
    let durable = Durable::new();
    let accepted = {
        let store = durable.open();
        store.initialize(&[]).expect("bootstrap");
        store
            .accept_inbound(InboundDraft {
                correlation: Some("producer-correlation-1".to_owned()),
                ..human("still pending")
            })
            .expect("accept")
    };
    assert_eq!(accepted.sequence.get(), 1);

    let report = recover_reopened(&durable);
    assert!(report.before.task.is_none());
    assert_eq!(report.pending_before, 1);
    assert!(
        report.committed.is_empty(),
        "an untouched pending item needs no recovery fact"
    );

    let store = durable.open();
    let pending = store.load_pending().expect("pending");
    assert_eq!(pending.len(), 1, "the item is still pending");
    let item = &pending[0];
    assert_eq!(
        item.sequence, accepted.sequence,
        "InboundSequence preserved"
    );
    assert_eq!(item.message_id, accepted.message_id, "MessageId preserved");
    assert_eq!(
        item.message.source,
        UserSource::Human,
        "provenance preserved"
    );
    assert_eq!(
        item.message.content,
        text("still pending"),
        "content preserved"
    );
    assert_eq!(
        item.message.timestamp,
        Some(fixed_time()),
        "the producer timestamp is preserved, never restamped"
    );
    assert_eq!(
        item.correlation.as_deref(),
        Some("producer-correlation-1"),
        "producer correlation preserved"
    );
    assert!(
        store.load_canonical().expect("canonical").is_empty(),
        "recovery never adopts on its own"
    );
}

#[test]
fn a_seeded_lineage_owes_no_answer_for_its_bootstrap_prefix() {
    let durable = Durable::new();
    {
        let store = durable.open();
        store
            .initialize(&[
                user_block("seed-user-1", "the forked question"),
                assistant_with_calls("seed-assistant-1", &[]),
                user_block("seed-user-2", "the trailing forked question"),
            ])
            .expect("bootstrap the forked lineage");
    }

    let report = recover_reopened(&durable);
    assert!(report.before.task.is_none(), "bootstrap history is context");
    assert!(report.committed.is_empty());

    {
        let store = durable.open();
        let batch = {
            store
                .accept_inbound(human("my own first turn"))
                .expect("accept");
            store
                .select_pending_batch()
                .expect("select")
                .expect("batch")
        };
        adopt_through(&store, batch.watermark);
    }
    let store = durable.open();
    let task = store.dispatch_state(None).unwrap().task.unwrap();
    assert!(task.attempt.is_none());
    assert!(matches!(task.step, Step::Begin { .. }));
    let canonical = store.load_canonical().unwrap();
    assert_eq!(
        store.task_input(task.adoptions()).unwrap(),
        [canonical.last().unwrap().id().clone()]
    );
}

#[test]
fn crash_after_adoption_keeps_the_user_message_canonical_exactly_once() {
    let durable = Durable::new();
    let accepted = {
        let store = durable.open();
        store.initialize(&[]).expect("bootstrap");
        let accepted = store.accept_inbound(human("adopt me")).expect("accept");
        let batch = store
            .select_pending_batch()
            .expect("select")
            .expect("batch");
        adopt_through(&store, batch.watermark);
        accepted
    };

    let report = recover_reopened(&durable);
    assert_eq!(report.pending_before, 0, "the adopted item is not pending");
    assert!(report.committed.is_empty());

    let store = durable.open();
    assert_eq!(
        store.load_pending().expect("pending"),
        [] as [rustx_session::PendingInboundItem; 0]
    );
    let canonical = store.load_canonical().expect("canonical");
    let occurrences = canonical
        .iter()
        .filter(|block| message_id_of(block) == accepted.message_id)
        .count();
    assert_eq!(occurrences, 1, "canonical exactly once, by identity");
    assert_eq!(
        canonical.iter().map(message_id_of).collect::<Vec<_>>(),
        vec![accepted.message_id.clone()],
    );
    assert!(
        adopt_through(&store, accepted.sequence).is_empty(),
        "an adopted item can never re-enter adoption"
    );
}

#[test]
fn attaching_before_request_start_preserves_the_attempt_and_its_input() {
    let durable = Durable::new();
    let attempt = AttemptId::for_conversation(&conversation_id(), 0);
    {
        let store = durable.open();
        store.initialize(&[]).expect("bootstrap");
        let accepted = store.accept_inbound(human("answer me")).expect("accept");
        adopt_through(&store, accepted.sequence);
        store
            .append_fixture_event(envelope(
                "attempt-started",
                Some(attempt.clone()),
                None,
                RuntimeEvent::AttemptStarted {
                    attempt_id: attempt.clone(),
                },
            ))
            .expect("attempt started");
    }

    let store = durable.open();
    let task = foreground(&store, &attempt);
    assert!(matches!(task.step, Step::Begin { .. }));
    assert!(task.request.is_none());
    assert_eq!(
        store.task_input(task.adoptions()).unwrap(),
        [store.load_canonical().unwrap()[0].id().clone()]
    );
    let report = inspect(&store, &FixedClock, true).unwrap();
    assert!(report.committed.is_empty());
    assert_eq!(foreground(&store, &attempt), task);
    let events = all_events(&store);
    assert!(
        !events
            .iter()
            .any(|event| matches!(event, RuntimeEvent::ModelRequestStarted { .. })),
        "restart never claims a request started"
    );
    assert!(
        !events
            .iter()
            .any(|event| matches!(event, RuntimeEvent::ModelRequestFailed { .. })),
        "no fake provider failure is invented for lifecycle symmetry"
    );
    assert_eq!(terminal_count(&events, &attempt), 0);
    assert_eq!(store.load_canonical().expect("canonical").len(), 1);
    assert_eq!(
        store.load_pending().expect("pending"),
        [] as [rustx_session::PendingInboundItem; 0]
    );
}

#[test]
fn repeated_host_restarts_keep_one_adoption_and_one_attempt() {
    let durable = Durable::new();
    let attempt = AttemptId::for_conversation(&conversation_id(), 0);

    let input = {
        let store = durable.open();
        store.initialize(&[]).expect("bootstrap");
        let rustx_session::inbox::Submitted::Started(accepted, _) = store
            .accept_and_start_attempt(human("answer me"), false)
            .unwrap()
        else {
            panic!("ordinary input must start an attempt")
        };
        accepted.message_id
    };
    for restart in 0..3 {
        let store = durable.open();
        let report = inspect(&store, &FixedClock, true).unwrap();
        assert!(report.committed.is_empty());
        assert_eq!(store.dispatch_state(None).unwrap().next_attempt, 1);
        let task = foreground(&store, &attempt);
        assert_eq!(task.interrupted_runs, restart);
        assert!(matches!(task.step, Step::Prepare { .. }));
        assert_eq!(task.adoptions().len(), 1);
        let ready = task
            .claim(
                &store,
                &AgentId::new("agent-parent"),
                &FixedClock,
                store.dispatch_state(None).unwrap().next_attempt,
            )
            .unwrap()
            .unwrap();
        assert_eq!(ready.attempt, attempt);
        assert_eq!(ready.closed_turn, 0);
        assert!(matches!(
            ready.action,
            rustx_session::claim::Action::Prepare
        ));
        assert_eq!(ready.input, std::slice::from_ref(&input));
        let events = all_events(&store);
        assert_eq!(terminal_count(&events, &attempt), 0);
        assert_eq!(
            events
                .iter()
                .filter(|e| matches!(e, RuntimeEvent::AttemptStarted { .. }))
                .count(),
            1
        );
        assert_eq!(
            events
                .iter()
                .filter(|e| matches!(e, RuntimeEvent::TurnStarted))
                .count(),
            1
        );
    }

    let store = durable.open();
    assert_eq!(store.load_canonical().expect("canonical").len(), 1);
    assert_eq!(
        store.load_pending().expect("pending"),
        [] as [rustx_session::PendingInboundItem; 0]
    );
    let events = all_events(&store);
    assert!(
        !events
            .iter()
            .any(|event| matches!(event, RuntimeEvent::ModelRequestStarted { .. })),
        "no chain of restarts ever sends anything"
    );
    assert_eq!(
        events
            .iter()
            .filter(|event| matches!(event, RuntimeEvent::InboundTurnAdopted { .. }))
            .count(),
        1,
        "one adoption, one obligation, however many restarts"
    );
}

#[test]
fn a_decided_terminal_still_consumes_the_answer_obligation() {
    let durable = Durable::new();
    let attempt = AttemptId::for_conversation(&conversation_id(), 0);
    {
        let store = durable.open();
        store.initialize(&[]).expect("bootstrap");
        let accepted = store.accept_inbound(human("answer me")).expect("accept");
        adopt_through(&store, accepted.sequence);
        store
            .append_fixture_event(envelope(
                "attempt-started",
                Some(attempt.clone()),
                None,
                RuntimeEvent::AttemptStarted {
                    attempt_id: attempt.clone(),
                },
            ))
            .expect("attempt started");
        store
            .append_fixture_event(envelope(
                "attempt-cancelled",
                Some(attempt.clone()),
                None,
                RuntimeEvent::AttemptCancelled {
                    attempt_id: attempt.clone(),
                    reason: CancellationReason::UserRequested,
                },
            ))
            .expect("attempt cancelled");
    }

    let report = recover_reopened(&durable);
    assert!(report.before.task.is_none());
    assert_eq!(terminal_count(&all_events(&durable.open()), &attempt), 1);
    assert!(report.committed.is_empty());
}

#[test]
fn adopting_after_a_completed_request_schedules_only_the_new_input() {
    let durable = Durable::new();
    let attempt = AttemptId::for_conversation(&conversation_id(), 0);
    {
        let store = durable.open();
        store.initialize(&[]).expect("bootstrap");
        let first = store.accept_inbound(human("first")).expect("accept");
        adopt_through(&store, first.sequence);
        store
            .append_fixture_event(envelope(
                "attempt-started",
                Some(attempt.clone()),
                None,
                RuntimeEvent::AttemptStarted {
                    attempt_id: attempt.clone(),
                },
            ))
            .expect("attempt started");
        store
            .advance_turn(&attempt, 0, rustx_session::TurnStep::Start)
            .unwrap();
        let snapshot = snapshot_at(&store, &attempt, "0", "model-a");
        let request_id = snapshot.request_id.clone();
        store
            .commit_model_turn_start(&[], &snapshot, fixed_time())
            .expect("request start");
        store
            .append_fixture_event(envelope(
                "request-completed",
                Some(attempt.clone()),
                Some(TurnId::new("0")),
                RuntimeEvent::ModelRequestCompleted {
                    owner: ModelRequestOwner::Agent {
                        identity: snapshot.identity.clone(),
                    },
                    request_id,
                    finish_reason: ModelFinishReason::Stop,
                    usage: None,
                    generation: None,
                },
            ))
            .expect("request completed");
        let second = store.accept_inbound(human("second")).expect("accept");
        adopt_through(&store, second.sequence);
    }

    for _ in 0..2 {
        let store = durable.open();
        let report = inspect(&store, &FixedClock, true).unwrap();
        assert!(report.committed.is_empty());
        let task = foreground(&store, &attempt);
        assert!(matches!(task.step, Step::Begin { .. }));
        let canonical = store.load_canonical().unwrap();
        assert_eq!(canonical.len(), 2);
        assert_eq!(
            store.task_input(task.adoptions()).unwrap(),
            [canonical[1].id().clone()]
        );
        let events = all_events(&store);
        assert_eq!(terminal_count(&events, &attempt), 0);
        assert_eq!(events.iter().filter(|e|matches!(e,RuntimeEvent::ModelRequestCompleted{request_id,..} if Some(request_id)==task.request.as_ref())).count(),1);
    }
}

#[test]
fn passive_recovery_never_resends_a_started_request_with_unknown_outcome() {
    let durable = Durable::new();
    let attempt = AttemptId::for_conversation(&conversation_id(), 0);
    let request_id;
    let historical;
    {
        let store = durable.open();
        store.initialize(&[]).expect("bootstrap");
        let accepted = store
            .accept_inbound(human("ask the model"))
            .expect("accept");
        adopt_through(&store, accepted.sequence);
        store
            .append_fixture_event(envelope(
                "attempt-started",
                Some(attempt.clone()),
                None,
                RuntimeEvent::AttemptStarted {
                    attempt_id: attempt.clone(),
                },
            ))
            .expect("attempt started");
        store
            .advance_turn(&attempt, 0, rustx_session::TurnStep::Start)
            .unwrap();
        let snapshot = snapshot_at(&store, &attempt, "0", "model-before-restart");
        request_id = snapshot.request_id.clone();
        store
            .commit_model_turn_start(&[], &snapshot, fixed_time())
            .expect("request start");
        historical = store
            .reconstruct_model_request(&request_id)
            .expect("historical request");
    }

    let store = durable.open();
    let task = foreground(&store, &attempt);
    assert_eq!(task.request.as_ref(), Some(&request_id));
    assert_eq!(
        task.step,
        Step::Request {
            poll: None,
            correction: None
        }
    );
    assert_eq!(store.unsettled_canonical_tool_calls(None).unwrap().len(), 0);

    let reconstructed = store
        .reconstruct_model_request(&request_id)
        .expect("reconstruct after restart");
    assert_eq!(
        reconstructed, historical,
        "the historical provider-neutral request reconstructs exactly"
    );
    assert_eq!(reconstructed.invocation.model, "model-before-restart");

    let report = recover(&store, &FixedClock).expect("reconcile");
    assert_eq!(report.committed.attempt_terminal.as_ref(), Some(&attempt));

    let events = all_events(&store);
    assert_eq!(
        events
            .iter()
            .filter(|event| matches!(event, RuntimeEvent::ModelRequestStarted { .. }))
            .count(),
        1,
        "recovery starts no second request"
    );
    assert!(
        !events
            .iter()
            .any(|event| matches!(event, RuntimeEvent::ModelRequestCompleted { .. })),
        "recovery never invents a provider success"
    );
    assert!(
        !events
            .iter()
            .any(|event| matches!(event, RuntimeEvent::ModelRequestFailed { .. })),
        "recovery never invents a provider failure"
    );
    let terminal = events
        .iter()
        .find_map(|event| match event {
            RuntimeEvent::AttemptFailed { attempt_id, error } if attempt_id == &attempt => {
                Some(error.clone())
            }
            _ => None,
        })
        .expect("one interrupted recovery terminal");
    let AttemptFailure::Runtime {
        error: RuntimeError::RestartInterrupted { message },
    } = terminal
    else {
        panic!("the recovery terminal is an explicit restart interruption");
    };
    assert!(
        message.contains("outcome is unknown"),
        "the diagnostic states the ambiguity: {message}"
    );
}

#[test]
#[allow(clippy::too_many_lines)]
fn completed_request_before_assistant_commit_preserves_the_completion_without_inventing_output() {
    let durable = Durable::new();
    let attempt = AttemptId::for_conversation(&conversation_id(), 0);
    let request_id;
    {
        let store = durable.open();
        store.initialize(&[]).expect("bootstrap");
        let accepted = store
            .accept_inbound(human("the model answered"))
            .expect("accept");
        adopt_through(&store, accepted.sequence);
        store
            .append_fixture_event(envelope(
                "attempt-started",
                Some(attempt.clone()),
                None,
                RuntimeEvent::AttemptStarted {
                    attempt_id: attempt.clone(),
                },
            ))
            .expect("attempt started");
        store
            .advance_turn(&attempt, 0, rustx_session::TurnStep::Start)
            .unwrap();
        let snapshot = snapshot_at(&store, &attempt, "0", "model-before-restart");
        request_id = snapshot.request_id.clone();
        store
            .commit_model_turn_start(&[], &snapshot, fixed_time())
            .expect("request start");
        store
            .append_fixture_event(envelope(
                "request-completed",
                Some(attempt.clone()),
                Some(TurnId::new("0")),
                RuntimeEvent::ModelRequestCompleted {
                    owner: ModelRequestOwner::Agent {
                        identity: snapshot.identity.clone(),
                    },
                    request_id: snapshot.request_id.clone(),
                    finish_reason: rustx_transcript::model::finish::ModelFinishReason::Stop,
                    usage: None,
                    generation: None,
                },
            ))
            .expect("request completed");
    }

    let store = durable.open();
    let task = foreground(&store, &attempt);
    assert_eq!(task.request.as_ref(), Some(&request_id));
    assert_eq!(task.step, Step::Complete);
    assert_eq!(store.unsettled_canonical_tool_calls(None).unwrap().len(), 0);

    let report = recover(&store, &FixedClock).expect("reconcile");
    assert_eq!(
        report.committed.attempt_terminal.as_ref(),
        Some(&attempt),
        "the dead attempt settles exactly once"
    );
    assert!(
        report.committed.repaired_tool_results.is_empty(),
        "no tool repair applies"
    );

    let events = all_events(&store);
    assert_eq!(
        events
            .iter()
            .filter(|event| matches!(event, RuntimeEvent::ModelRequestStarted { .. }))
            .count(),
        1,
        "recovery performs zero automatic resend"
    );
    assert!(
        !events
            .iter()
            .any(|event| matches!(event, RuntimeEvent::AssistantMessageCommitted { .. })),
        "a known request outcome never fabricates an Assistant body"
    );
    let canonical = store.load_canonical().expect("canonical");
    assert_eq!(canonical.len(), 1, "only the User turn is canonical");
    let terminal = events.iter().find_map(|event| match event {
        RuntimeEvent::AttemptFailed { attempt_id, error } if attempt_id == &attempt => {
            Some(error.clone())
        }
        _ => None,
    });
    let AttemptFailure::Runtime {
        error: RuntimeError::RestartInterrupted { message },
    } = terminal.expect("one interrupted recovery terminal")
    else {
        panic!("the recovery terminal is an explicit restart interruption");
    };
    assert!(
        message.contains("completed durably") && message.contains("no response body is fabricated"),
        "the diagnostic records the durable completion and the non-fabrication: {message}"
    );
    assert_eq!(terminal_count(&events, &attempt), 1, "terminal is unique");
}

#[test]
#[allow(clippy::too_many_lines)]
fn failed_model_request_before_terminal_is_not_retried() {
    let durable = Durable::new();
    let attempt = AttemptId::for_conversation(&conversation_id(), 0);
    let request_id;
    {
        let store = durable.open();
        store.initialize(&[]).expect("bootstrap");
        let accepted = store.accept_inbound(human("ask")).expect("accept");
        adopt_through(&store, accepted.sequence);
        store
            .append_fixture_event(envelope(
                "attempt-started",
                Some(attempt.clone()),
                None,
                RuntimeEvent::AttemptStarted {
                    attempt_id: attempt.clone(),
                },
            ))
            .expect("attempt started");
        store
            .advance_turn(&attempt, 0, rustx_session::TurnStep::Start)
            .unwrap();
        let snapshot = snapshot_at(&store, &attempt, "0", "model-before-restart");
        request_id = snapshot.request_id.clone();
        store
            .commit_model_turn_start(&[], &snapshot, fixed_time())
            .expect("request start");
        store
            .append_fixture_event(envelope(
                "request-failed",
                Some(attempt.clone()),
                Some(TurnId::new("0")),
                RuntimeEvent::ModelRequestFailed {
                    owner: ModelRequestOwner::Agent {
                        identity: snapshot.identity.clone(),
                    },
                    request_id: snapshot.request_id.clone(),
                    error: rustx_model::error::ModelError {
                        kind: rustx_model::error::ModelErrorKind::ProviderError,
                        message: "durable provider failure".to_owned(),
                        retry_disposition: rustx_model::error::ModelRetryDisposition::Never,
                        retry_after_ms: None,
                        provider_code: None,
                        context_overflow: None,
                        malformed_tool_proposal: None,
                        timeout_phase: None,
                        generation: None,
                    },
                    usage: None,
                    generation: None,
                },
            ))
            .expect("request failed");
    }

    let store = durable.open();
    let task = foreground(&store, &attempt);
    assert_eq!(task.request.as_ref(), Some(&request_id));
    assert_eq!(task.step, Step::Failed { poll: None });
    assert_eq!(store.unsettled_canonical_tool_calls(None).unwrap().len(), 0);

    let report = recover(&store, &FixedClock).expect("reconcile");
    assert_eq!(report.committed.attempt_terminal.as_ref(), Some(&attempt));

    let events = all_events(&store);
    assert_eq!(
        events
            .iter()
            .filter(|event| matches!(event, RuntimeEvent::ModelRequestStarted { .. }))
            .count(),
        1,
        "the failed request is never re-issued"
    );
    assert!(
        !events
            .iter()
            .any(|event| matches!(event, RuntimeEvent::ModelRetryScheduled { .. })),
        "M9a has no generic retry engine"
    );
    assert!(
        events
            .iter()
            .any(|event| matches!(event, RuntimeEvent::ModelRequestFailed { .. })),
        "the historical request failure stays a durable fact"
    );
    let terminal = events.iter().find_map(|event| match event {
        RuntimeEvent::AttemptFailed { attempt_id, error } if attempt_id == &attempt => {
            Some(error.clone())
        }
        _ => None,
    });
    let AttemptFailure::Runtime {
        error: RuntimeError::RestartInterrupted { message },
    } = terminal.expect("one interrupted recovery terminal")
    else {
        panic!("the recovery terminal is an explicit restart interruption");
    };
    assert!(
        message.contains("failed durably") && message.contains("was not retried"),
        "the diagnostic preserves the historical failure: {message}"
    );
    assert_eq!(terminal_count(&events, &attempt), 1, "terminal is unique");
}

#[test]
fn a_durable_attempt_terminal_is_never_created_twice() {
    let durable = Durable::new();
    let attempt = AttemptId::for_conversation(&conversation_id(), 0);
    {
        let store = durable.open();
        store.initialize(&[]).expect("bootstrap");
        store
            .append_fixture_event(envelope(
                "attempt-started",
                Some(attempt.clone()),
                None,
                RuntimeEvent::AttemptStarted {
                    attempt_id: attempt.clone(),
                },
            ))
            .expect("attempt started");
        store
            .append_fixture_event(envelope(
                "attempt-completed",
                Some(attempt.clone()),
                None,
                RuntimeEvent::AttemptCompleted {
                    attempt_id: attempt.clone(),
                    finish_reason: rustx_transcript::model::finish::ModelFinishReason::Stop,
                },
            ))
            .expect("attempt completed");
    }

    for restart in 0..3 {
        let report = recover_reopened(&durable);
        assert!(report.before.task.is_none());
        assert!(
            report.committed.is_empty(),
            "restart #{restart} committed no new fact"
        );
        let store = durable.open();
        assert_eq!(
            terminal_count(&all_events(&store), &attempt),
            1,
            "still exactly one terminal after restart #{restart}"
        );
    }

    let store = durable.open();
    let refused = store.append_fixture_event(envelope(
        "second-terminal",
        Some(attempt.clone()),
        None,
        RuntimeEvent::AttemptTimedOut {
            attempt_id: attempt.clone(),
        },
    ));
    assert!(
        matches!(
            refused,
            Err(rustx_session::StoreError::TerminalViolation(_))
        ),
        "a conflicting second terminal is a typed durable violation: {refused:?}"
    );
}

#[test]
fn started_tool_with_unknown_outcome_becomes_outcome_unknown_and_is_never_replayed() {
    let durable = Durable::new();
    let attempt = AttemptId::for_conversation(&conversation_id(), 0);
    {
        let store = durable.open();
        store
            .initialize(&[user_block("msg-u0", "run the tool")])
            .expect("bootstrap");
        store
            .append_fixture_event(envelope(
                "attempt-started",
                Some(attempt.clone()),
                None,
                RuntimeEvent::AttemptStarted {
                    attempt_id: attempt.clone(),
                },
            ))
            .expect("attempt started");
        let assistant = assistant_with_calls("assistant-1", &["call-1"]);
        store
            .append_canonical_with_event(
                &assistant,
                envelope(
                    "assistant-committed",
                    Some(attempt.clone()),
                    Some(TurnId::new("0")),
                    RuntimeEvent::AssistantMessageCommitted {
                        aborted: false,
                        message_id: MessageId::new("assistant-1"),
                    },
                ),
            )
            .expect("assistant tool-call turn");
        store
            .append_fixture_event(envelope(
                "tool-started",
                Some(attempt.clone()),
                Some(TurnId::new("0")),
                RuntimeEvent::ToolExecutionStarted {
                    tool_call_id: ToolCallId::new("call-1"),
                    tool_id: ToolId::new("tool-a"),
                },
            ))
            .expect("tool started");
    }

    let store = durable.open();
    assert_unowned_tools(&store, &attempt, &["call-1"], Some((0, "call-1")));
    let report = recover(&store, &FixedClock).expect("reconcile");
    assert_eq!(
        report.committed.repaired_tool_results,
        vec![ToolCallId::new("call-1")]
    );

    let canonical = store.load_canonical().expect("canonical");
    let repaired = canonical
        .iter()
        .find_map(|block| match block {
            MessageBlock::Tool(tool) if tool.tool_call_id == ToolCallId::new("call-1") => {
                Some(tool.clone())
            }
            _ => None,
        })
        .expect("the missing sibling is canonical after recovery");
    assert_eq!(
        repaired.result.status,
        ToolExecutionStatus::OutcomeUnknown {
            detail: "execution started, then the runtime restarted before a durable outcome was committed".to_owned(),
        },
        "unknown is preserved as unknown"
    );
    assert!(
        repaired.result.content.is_empty(),
        "recovery never invents output that was never durably known"
    );
    let projection = repaired.result.model_facing_projection();
    assert!(
        !projection.is_empty(),
        "the repaired unknown outcome is visible to the model"
    );
    assert!(
        projection.byte_len() <= rustx_transcript::tools::limits::MAX_MODEL_TOOL_RESULT_BYTES,
        "the model-facing repair stays within the tool-result byte budget"
    );
    let projection_text = projection.as_text();
    assert!(
        projection_text.contains("could not establish its final external outcome"),
        "the projection communicates that the final external outcome is unknown"
    );
    assert!(
        projection_text.contains("may have partially or fully completed"),
        "the projection warns that side effects may have occurred"
    );
    let active_ids = store.load_head().expect("head").active_message_ids;
    let active = store.load_messages(&active_ids).expect("active");
    rustx_session::working_set::recovery_safety(&active)
        .expect("the reconciled Surface is at a safe boundary");
    assert_eq!(
        all_events(&store)
            .iter()
            .filter(|event| matches!(event, RuntimeEvent::ToolExecutionStarted { .. }))
            .count(),
        1,
        "no tool is silently replayed"
    );
}

fn interrupted_owned_tool() -> (Durable, AttemptId) {
    let durable = Durable::new();
    let attempt = AttemptId::for_conversation(&conversation_id(), 0);
    {
        let store = durable.open();
        store
            .initialize(&[user_block("msg-u0", "run the tool")])
            .expect("bootstrap");
        store
            .append_fixture_event(envelope(
                "attempt-started",
                Some(attempt.clone()),
                None,
                RuntimeEvent::AttemptStarted {
                    attempt_id: attempt.clone(),
                },
            ))
            .expect("attempt started");
        store
            .advance_turn(&attempt, 0, rustx_session::TurnStep::Start)
            .unwrap();
        let snapshot = snapshot_at(&store, &attempt, "0", "model-before-restart");
        store
            .commit_model_turn_start(&[], &snapshot, fixed_time())
            .expect("request start");
        store
            .append_fixture_event(envelope(
                "request-completed",
                Some(attempt.clone()),
                Some(TurnId::new("0")),
                RuntimeEvent::ModelRequestCompleted {
                    owner: ModelRequestOwner::Agent {
                        identity: snapshot.identity.clone(),
                    },
                    request_id: snapshot.request_id.clone(),
                    finish_reason: rustx_transcript::model::finish::ModelFinishReason::ToolCalls,
                    usage: None,
                    generation: None,
                },
            ))
            .expect("request completed");
        store
            .append_canonical_with_event(
                &assistant_with_calls("assistant-1", &["call-1"]),
                envelope(
                    "assistant-committed",
                    Some(attempt.clone()),
                    Some(TurnId::new("0")),
                    RuntimeEvent::AssistantMessageCommitted {
                        aborted: false,
                        message_id: MessageId::new("assistant-1"),
                    },
                ),
            )
            .expect("assistant tool-call turn");
        store
            .append_fixture_event(envelope(
                "tool-started",
                Some(attempt.clone()),
                Some(TurnId::new("0")),
                RuntimeEvent::ToolExecutionStarted {
                    tool_call_id: ToolCallId::new("call-1"),
                    tool_id: ToolId::new("tool-a"),
                },
            ))
            .expect("tool started");
    }

    (durable, attempt)
}

#[test]
fn committed_tool_results_without_a_successor_never_reenter_tools() {
    for repair in [false, true] {
        let (durable, attempt) = interrupted_owned_tool();
        {
            let store = durable.open();
            let tool = ToolCallId::new("call-1");
            let result = std::sync::Arc::new(success_result("settled once"));
            let (store, order) = if repair {
                let mut order = store
                    .active_tool_batch(&attempt, &MessageId::new("assistant-1"))
                    .unwrap()
                    .1;
                store
                    .complete_sibling(&mut order, 0, vec![], result.clone())
                    .unwrap();
                drop(store);
                let reopened = durable.open();
                let selection = reopened.dispatch_state(None).unwrap();
                let ready = selection
                    .task
                    .unwrap()
                    .claim(
                        &reopened,
                        &AgentId::new("worker"),
                        &FixedClock,
                        selection.next_attempt,
                    )
                    .unwrap()
                    .unwrap();
                let rustx_session::claim::Action::Tools(batch) = ready.action else {
                    panic!("missing tool batch")
                };
                assert!(
                    matches!(&batch.calls[..],[rustx_session::claim::Call::Completed(saved)] if saved==&result)
                );
                (reopened, batch.order)
            } else {
                let order = store
                    .active_tool_batch(&attempt, &MessageId::new("assistant-1"))
                    .unwrap()
                    .1;
                (store, order)
            };
            let message = ToolMessageBlock {
                id: MessageId::new("result"),
                occurrence: ToolCallOccurrenceRef::new(
                    MessageId::new("assistant-1"),
                    ContentBlockIndex::new(0),
                ),
                tool_call_id: tool,
                tool_id: ToolId::new("tool-a"),
                result,
            };
            store
                .settle_tools(
                    rustx_session::ToolRound {
                        order,
                        outputs: vec![rustx_session::ToolOutput {
                            message,
                            completion: (!repair).then(Vec::new),
                        }],
                        code_mode_store: None,
                        advance: false,
                    },
                    rustx_session::hooks::ToolBatchHooks::None,
                )
                .unwrap();
        }
        let reopened = durable.open();
        assert_eq!(
            foreground(&reopened, &attempt).step,
            Step::Complete,
            "repair={repair}"
        );
        let selection = reopened.dispatch_state(None).unwrap();
        assert!(
            selection
                .task
                .unwrap()
                .claim(
                    &reopened,
                    &AgentId::new("worker"),
                    &FixedClock,
                    selection.next_attempt
                )
                .unwrap()
                .is_none()
        );
        assert!(reopened.dispatch_state(None).unwrap().task.is_none());
        assert_tool_evidence(&reopened, &["call-1"], None);
    }
}

#[test]
fn a_completed_model_request_does_not_resolve_an_unknown_tool_outcome() {
    let (durable, attempt) = interrupted_owned_tool();
    let store = durable.open();
    let task = foreground(&store, &attempt);
    assert_eq!(
        task.step,
        Step::Tools {
            assistant: MessageId::new("assistant-1"),
            pre: None,
            post: None,
        }
    );
    assert!(task.request.is_some());
    assert_tool_evidence(&store, &["call-1"], Some((0, "call-1")));
    let report = recover(&store, &FixedClock).expect("reconcile");
    assert_eq!(
        report.committed.repaired_tool_results,
        vec![ToolCallId::new("call-1")],
        "the unknown call is repaired as outcome-unknown"
    );
    let canonical = store.load_canonical().expect("canonical");
    let repaired = canonical
        .iter()
        .find_map(|block| match block {
            MessageBlock::Tool(tool) if tool.tool_call_id == ToolCallId::new("call-1") => {
                Some(tool.result.clone())
            }
            _ => None,
        })
        .expect("the repair result");
    assert!(matches!(
        repaired.status,
        ToolExecutionStatus::OutcomeUnknown { .. }
    ));
}

#[test]
#[allow(clippy::too_many_lines)]
fn mixed_sibling_batch_is_recovered_only_from_durable_evidence() {
    let durable = Durable::new();
    let attempt = AttemptId::for_conversation(&conversation_id(), 0);
    {
        let store = durable.open();
        store
            .initialize(&[user_block("msg-u0", "run three")])
            .expect("bootstrap");
        store
            .append_fixture_event(envelope(
                "attempt-started",
                Some(attempt.clone()),
                None,
                RuntimeEvent::AttemptStarted {
                    attempt_id: attempt.clone(),
                },
            ))
            .expect("attempt started");
        store
            .append_canonical_with_event(
                &assistant_with_calls("assistant-1", &["call-a", "call-b", "call-c"]),
                envelope(
                    "assistant-committed",
                    Some(attempt.clone()),
                    Some(TurnId::new("0")),
                    RuntimeEvent::AssistantMessageCommitted {
                        aborted: false,
                        message_id: MessageId::new("assistant-1"),
                    },
                ),
            )
            .expect("assistant tool-call turn");
        for call in ["call-a", "call-b"] {
            store
                .append_fixture_event(envelope(
                    &format!("tool-started-{call}"),
                    Some(attempt.clone()),
                    Some(TurnId::new("0")),
                    RuntimeEvent::ToolExecutionStarted {
                        tool_call_id: ToolCallId::new(call),
                        tool_id: ToolId::new("tool-a"),
                    },
                ))
                .expect("tool started");
        }
        store
            .append_fixture_event(envelope(
                "tool-completed-b",
                Some(attempt.clone()),
                Some(TurnId::new("0")),
                RuntimeEvent::ToolExecutionCompleted {
                    tool_call_id: ToolCallId::new("call-b"),
                    tool_id: ToolId::new("tool-a"),
                    result: success_result("durably known output").into(),
                },
            ))
            .expect("tool completed");
    }

    let store = durable.open();
    let report = recover(&store, &FixedClock).expect("recovery");
    assert_eq!(
        report.committed.repaired_tool_results,
        vec![
            ToolCallId::new("call-a"),
            ToolCallId::new("call-b"),
            ToolCallId::new("call-c"),
        ],
        "the batch is built in canonical model-call order, not completion order"
    );

    let canonical = store.load_canonical().expect("canonical");
    let results: Vec<(ToolCallId, ToolExecutionStatus)> = canonical
        .iter()
        .filter_map(|block| match block {
            MessageBlock::Tool(tool) => {
                Some((tool.tool_call_id.clone(), tool.result.status.clone()))
            }
            _ => None,
        })
        .collect();
    assert_eq!(
        results,
        vec![
            (
                ToolCallId::new("call-a"),
                ToolExecutionStatus::OutcomeUnknown {
                    detail: "execution started, then the runtime restarted before a durable outcome was committed".to_owned(),
                }
            ),
            (ToolCallId::new("call-b"), ToolExecutionStatus::Success),
            (
                ToolCallId::new("call-c"),
                ToolExecutionStatus::Cancelled {
                    reason: CancellationReason::ParentCancelled,
                    phase: rustx_transcript::tools::types::ToolCancellationPhase::BeforeStart,
                }
            ),
        ],
        "started/unknown, durably known, and provably never started stay distinct"
    );
    let known = canonical
        .iter()
        .find_map(|block| match block {
            MessageBlock::Tool(tool) if tool.tool_call_id == ToolCallId::new("call-b") => {
                Some(tool.result.clone())
            }
            _ => None,
        })
        .expect("call-b");
    assert_eq!(
        known.as_ref(),
        &success_result("durably known output"),
        "the durable result is used verbatim, never re-derived"
    );
    let active_ids = store.load_head().expect("head").active_message_ids;
    let active = store.load_messages(&active_ids).expect("active");
    rustx_session::working_set::recovery_safety(&active).expect("safe boundary");
}

#[test]
fn a_failed_sibling_repair_commits_no_prefix() {
    let durable = Durable::new();
    {
        let store = durable.open();
        store
            .initialize(&[user_block("msg-u0", "run two")])
            .expect("bootstrap");
        store
            .append_canonical(&assistant_with_calls("assistant-1", &["call-a", "call-b"]))
            .expect("assistant tool-call turn");
    }
    let store = durable.open();
    store
        .append_canonical(&MessageBlock::Assistant(AssistantMessageBlock {
            aborted: false,
            id: MessageId::new("assistant-1-recovered-tool-call-b"),
            content: vec![AssistantContentBlock::Text(TextBlock {
                text: "collides with the second recovery identity".to_owned(),
            })],
        }))
        .expect("seed the colliding identity");

    let failed = recover(&store, &FixedClock);
    assert!(failed.is_err(), "the repair fails closed: {failed:?}");
    let canonical = store.load_canonical().expect("canonical");
    assert!(
        !canonical
            .iter()
            .any(|block| message_id_of(block).as_str() == "assistant-1-recovered-tool-call-a"),
        "no member of the failed batch became canonical"
    );
}

#[test]
#[allow(clippy::too_many_lines)]
fn known_foreground_tool_result_is_recovered_verbatim_and_never_replayed() {
    let durable = Durable::new();
    let attempt = AttemptId::for_conversation(&conversation_id(), 0);
    let exact = success_result("the exact durable output");
    {
        let store = durable.open();
        store
            .initialize(&[user_block("msg-u0", "run the tool")])
            .expect("bootstrap");
        store
            .append_fixture_event(envelope(
                "attempt-started",
                Some(attempt.clone()),
                None,
                RuntimeEvent::AttemptStarted {
                    attempt_id: attempt.clone(),
                },
            ))
            .expect("attempt started");
        store
            .append_canonical_with_event(
                &assistant_with_calls("assistant-1", &["call-1"]),
                envelope(
                    "assistant-committed",
                    Some(attempt.clone()),
                    Some(TurnId::new("0")),
                    RuntimeEvent::AssistantMessageCommitted {
                        aborted: false,
                        message_id: MessageId::new("assistant-1"),
                    },
                ),
            )
            .expect("assistant tool-call turn");
        store
            .append_fixture_event(envelope(
                "tool-started",
                Some(attempt.clone()),
                Some(TurnId::new("0")),
                RuntimeEvent::ToolExecutionStarted {
                    tool_call_id: ToolCallId::new("call-1"),
                    tool_id: ToolId::new("tool-a"),
                },
            ))
            .expect("tool started");
        store
            .append_fixture_event(envelope(
                "tool-completed",
                Some(attempt.clone()),
                Some(TurnId::new("0")),
                RuntimeEvent::ToolExecutionCompleted {
                    tool_call_id: ToolCallId::new("call-1"),
                    tool_id: ToolId::new("tool-a"),
                    result: exact.clone().into(),
                },
            ))
            .expect("tool completed");
    }

    let store = durable.open();
    assert_unowned_tools(&store, &attempt, &["call-1"], Some((0, "call-1")));

    let report = recover(&store, &FixedClock).expect("reconcile");
    assert_eq!(
        report.committed.repaired_tool_results,
        vec![ToolCallId::new("call-1")]
    );
    assert_eq!(report.committed.attempt_terminal.as_ref(), Some(&attempt));

    let canonical = store.load_canonical().expect("canonical");
    let repaired = canonical
        .iter()
        .find_map(|block| match block {
            MessageBlock::Tool(tool) if tool.tool_call_id == ToolCallId::new("call-1") => {
                Some(tool.result.clone())
            }
            _ => None,
        })
        .expect("the missing sibling is canonical after recovery");
    assert_eq!(
        repaired.as_ref(),
        &exact,
        "the durable result is used verbatim"
    );
    assert_eq!(repaired.duration_ms, 7, "the durable duration is preserved");
    assert!(
        !repaired.content.is_empty(),
        "the durable result body is preserved"
    );
    assert_eq!(
        all_events(&store)
            .iter()
            .filter(|event| matches!(event, RuntimeEvent::ToolExecutionStarted { .. }))
            .count(),
        1,
        "no tool is silently replayed"
    );
    let active_ids = store.load_head().expect("head").active_message_ids;
    let active = store.load_messages(&active_ids).expect("active");
    rustx_session::working_set::recovery_safety(&active).expect("safe boundary");
}

/// The current PR review finding, deterministically: a crash **after** the
/// recovery tool-turn repair committed but **before** the attempt terminal
/// commits must not erase the historical `ToolExecutionStarted`.
///
/// ```text
/// prefix 1: AttemptStarted, Assistant ToolCall canonical, ToolExecutionStarted, CRASH #1
/// repair committed: ToolMessage(OutcomeUnknown) + ToolMessageCommitted   (no attempt terminal)
/// CRASH #2
/// ```

#[test]
#[allow(clippy::too_many_lines)]
fn second_crash_after_tool_repair_preserves_external_start_evidence() {
    let durable = Durable::new();
    let attempt = AttemptId::for_conversation(&conversation_id(), 0);
    {
        let store = durable.open();
        store
            .initialize(&[user_block("msg-u0", "run the tool")])
            .expect("bootstrap");
        store
            .append_fixture_event(envelope(
                "attempt-started",
                Some(attempt.clone()),
                None,
                RuntimeEvent::AttemptStarted {
                    attempt_id: attempt.clone(),
                },
            ))
            .expect("attempt started");
        store
            .append_canonical_with_event(
                &assistant_with_calls("assistant-1", &["call-1"]),
                envelope(
                    "assistant-committed",
                    Some(attempt.clone()),
                    Some(TurnId::new("0")),
                    RuntimeEvent::AssistantMessageCommitted {
                        aborted: false,
                        message_id: MessageId::new("assistant-1"),
                    },
                ),
            )
            .expect("assistant tool-call turn");
        store
            .append_fixture_event(envelope(
                "tool-started",
                Some(attempt.clone()),
                Some(TurnId::new("0")),
                RuntimeEvent::ToolExecutionStarted {
                    tool_call_id: ToolCallId::new("call-1"),
                    tool_id: ToolId::new("tool-a"),
                },
            ))
            .expect("tool started");
    }

    {
        let store = durable.open();
        assert_unowned_tools(&store, &attempt, &["call-1"], Some((0, "call-1")));
        commit_recovery_tool_repair(
            &store,
            "assistant-1",
            0,
            "call-1",
            ToolExecutionResult {
                todo_effects: Vec::new(),
                deliveries: Vec::new(),
                status: ToolExecutionStatus::OutcomeUnknown {
                    detail: "execution started, then the runtime restarted before a durable outcome was committed".to_owned(),
                },
                content: Vec::new(),
                duration_ms: 0,
                exit_code: None,
                artifacts: Vec::new(),
                truncation: None,
                workflow: None,
                managed_output: None,
            },
        );
    }

    let store = durable.open();
    assert_unowned_tools(&store, &attempt, &["call-1"], None);
    let report = recover(&store, &FixedClock).expect("reconcile");
    assert!(
        report.committed.repaired_tool_results.is_empty(),
        "the repair already committed; no second ToolResult is created"
    );
    assert_eq!(
        report.committed.attempt_terminal.as_ref(),
        Some(&attempt),
        "the second recovery writes the missing attempt terminal"
    );
    let canonical = store.load_canonical().expect("canonical");
    assert_eq!(
        canonical
            .iter()
            .filter(|block| matches!(block, MessageBlock::Tool(_)))
            .count(),
        1,
        "exactly one canonical ToolResult exists"
    );
    let repaired = canonical
        .iter()
        .find_map(|block| match block {
            MessageBlock::Tool(tool) if tool.tool_call_id == ToolCallId::new("call-1") => {
                Some(tool.result.clone())
            }
            _ => None,
        })
        .expect("the repair result");
    assert_eq!(
        repaired.status,
        ToolExecutionStatus::OutcomeUnknown {
            detail: "execution started, then the runtime restarted before a durable outcome was committed".to_owned(),
        },
        "the unknown external outcome stays represented as outcome-unknown"
    );

    for restart in 0..2 {
        let report = recover_reopened(&durable);
        assert!(
            report.committed.is_empty(),
            "restart #{restart} committed a new fact"
        );
        assert!(report.before.task.is_none());
        let store = durable.open();
        assert_eq!(terminal_count(&all_events(&store), &attempt), 1);
    }
}

#[test]
#[allow(clippy::too_many_lines)]
fn second_crash_after_known_outcome_repair_preserves_external_start() {
    let durable = Durable::new();
    let attempt = AttemptId::for_conversation(&conversation_id(), 0);
    let exact = success_result("the exact durable output");
    {
        let store = durable.open();
        store
            .initialize(&[user_block("msg-u0", "run the tool")])
            .expect("bootstrap");
        store
            .append_fixture_event(envelope(
                "attempt-started",
                Some(attempt.clone()),
                None,
                RuntimeEvent::AttemptStarted {
                    attempt_id: attempt.clone(),
                },
            ))
            .expect("attempt started");
        store
            .append_canonical_with_event(
                &assistant_with_calls("assistant-1", &["call-1"]),
                envelope(
                    "assistant-committed",
                    Some(attempt.clone()),
                    Some(TurnId::new("0")),
                    RuntimeEvent::AssistantMessageCommitted {
                        aborted: false,
                        message_id: MessageId::new("assistant-1"),
                    },
                ),
            )
            .expect("assistant tool-call turn");
        for (index, event) in [
            RuntimeEvent::ToolExecutionStarted {
                tool_call_id: ToolCallId::new("call-1"),
                tool_id: ToolId::new("tool-a"),
            },
            RuntimeEvent::ToolExecutionCompleted {
                tool_call_id: ToolCallId::new("call-1"),
                tool_id: ToolId::new("tool-a"),
                result: exact.clone().into(),
            },
        ]
        .into_iter()
        .enumerate()
        {
            store
                .append_fixture_event(envelope(
                    &format!("tool-fact-{index}"),
                    Some(attempt.clone()),
                    Some(TurnId::new("0")),
                    event,
                ))
                .expect("tool fact");
        }
        commit_recovery_tool_repair(&store, "assistant-1", 0, "call-1", exact.clone());
    }

    let store = durable.open();
    assert_unowned_tools(&store, &attempt, &["call-1"], None);
    let report = recover(&store, &FixedClock).expect("reconcile");
    assert!(
        report.committed.repaired_tool_results.is_empty(),
        "no replay and no second ToolResult"
    );
    assert_eq!(report.committed.attempt_terminal.as_ref(), Some(&attempt));
    let canonical = store.load_canonical().expect("canonical");
    let repaired = canonical
        .iter()
        .find_map(|block| match block {
            MessageBlock::Tool(tool) if tool.tool_call_id == ToolCallId::new("call-1") => {
                Some(tool.result.clone())
            }
            _ => None,
        })
        .expect("the repair result");
    assert_eq!(
        repaired.as_ref(),
        &exact,
        "the exact durable result is preserved"
    );
    assert_eq!(
        all_events(&store)
            .iter()
            .filter(|event| matches!(event, RuntimeEvent::ToolExecutionStarted { .. }))
            .count(),
        1,
        "no tool is re-executed across the second crash"
    );
}

#[test]
fn recovery_repairs_exact_occurrences_when_provider_ids_repeat_on_the_surface() {
    let durable = Durable::new();
    {
        let store = durable.open();
        store.initialize(&[user_block("user", "run")]).unwrap();
        for (ordinal, owner) in [(0, "assistant-A"), (1, "assistant-B")] {
            let attempt = AttemptId::for_conversation(&conversation_id(), ordinal);
            store
                .append_fixture_event(envelope(
                    &format!("start-{ordinal}"),
                    Some(attempt.clone()),
                    None,
                    RuntimeEvent::AttemptStarted {
                        attempt_id: attempt.clone(),
                    },
                ))
                .unwrap();
            store
                .append_canonical_with_event(
                    &assistant_with_calls(owner, &["call-1"]),
                    envelope(
                        &format!("commit-{ordinal}"),
                        Some(attempt.clone()),
                        Some(TurnId::new("0")),
                        RuntimeEvent::AssistantMessageCommitted {
                            aborted: false,
                            message_id: MessageId::new(owner),
                        },
                    ),
                )
                .unwrap();
            if ordinal == 0 {
                commit_recovery_tool_repair(
                    &store,
                    owner,
                    0,
                    "call-1",
                    success_result("old-result"),
                );
                store
                    .append_fixture_event(envelope(
                        "terminal-A",
                        Some(attempt.clone()),
                        None,
                        RuntimeEvent::AttemptFailed {
                            attempt_id: attempt,
                            error: AttemptFailure::Runtime {
                                error: RuntimeError::Internal {
                                    message: "settled A".into(),
                                },
                            },
                        },
                    ))
                    .unwrap();
            }
        }
    }
    let store = durable.open();
    let report = recover(&store, &FixedClock).unwrap();
    assert_eq!(
        report.committed.repaired_tool_results,
        vec![ToolCallId::new("call-1")]
    );
    let canonical = store.load_canonical().unwrap();
    let results: Vec<_> = canonical
        .iter()
        .filter_map(|message| match message {
            MessageBlock::Tool(tool) => Some(tool),
            _ => None,
        })
        .collect();
    assert_eq!(results.len(), 2);
    assert_eq!(
        results[0].occurrence.assistant_message_id,
        MessageId::new("assistant-A")
    );
    assert_eq!(results[0].result.as_ref(), &success_result("old-result"));
    assert_eq!(
        results[1].occurrence.assistant_message_id,
        MessageId::new("assistant-B")
    );
    assert_eq!(results[1].occurrence.block_index.get(), 0);
    assert!(matches!(
        results[1].result.status,
        ToolExecutionStatus::Cancelled { .. }
    ));
    assert!(
        !serde_json::to_string(results[1])
            .unwrap()
            .contains("old-result")
    );
    store.projected_history().unwrap();
}

#[test]
fn recovery_preserves_surface_order_for_multiple_unsettled_assistants() {
    let durable = Durable::new();
    {
        let store = durable.open();
        store
            .initialize(&[
                assistant_with_calls("z-first", &["first-call"]),
                assistant_with_calls("a-second", &["second-call"]),
            ])
            .unwrap();
    }
    let store = durable.open();
    let report = recover(&store, &FixedClock).unwrap();
    assert_eq!(
        report.committed.repaired_tool_results,
        vec![
            ToolCallId::new("first-call"),
            ToolCallId::new("second-call")
        ]
    );
    let repaired: Vec<_> = store
        .load_canonical()
        .unwrap()
        .into_iter()
        .filter_map(|message| match message {
            MessageBlock::Tool(tool) => Some(tool.occurrence.assistant_message_id),
            _ => None,
        })
        .collect();
    assert_eq!(
        repaired,
        vec![MessageId::new("z-first"), MessageId::new("a-second")]
    );
    assert_eq!(
        recover(&store, &FixedClock)
            .unwrap()
            .committed
            .repaired_tool_results,
        [] as [rustx::runtime::ToolCallId; 0]
    );
}

#[test]
#[allow(clippy::too_many_lines)]
fn historical_attempt_tool_evidence_never_aliases_the_unsettled_attempt() {
    let durable = Durable::new();
    let conversation = conversation_id();
    let first = AttemptId::for_conversation(&conversation, 0);
    let current = AttemptId::for_conversation(&conversation, 1);
    {
        let store = durable.open();
        store
            .initialize(&[user_block("msg-u0", "turn one")])
            .expect("bootstrap");
        store
            .append_fixture_event(envelope(
                "attempt-1-started",
                Some(first.clone()),
                None,
                RuntimeEvent::AttemptStarted {
                    attempt_id: first.clone(),
                },
            ))
            .expect("attempt 1 started");
        store
            .append_canonical_with_event(
                &assistant_with_calls("assistant-1", &["call-1"]),
                envelope(
                    "assistant-1-committed",
                    Some(first.clone()),
                    Some(TurnId::new("0")),
                    RuntimeEvent::AssistantMessageCommitted {
                        aborted: false,
                        message_id: MessageId::new("assistant-1"),
                    },
                ),
            )
            .expect("assistant 1 tool-call turn");
        store
            .append_fixture_event(envelope(
                "tool-started-1",
                Some(first.clone()),
                Some(TurnId::new("0")),
                RuntimeEvent::ToolExecutionStarted {
                    tool_call_id: ToolCallId::new("call-1"),
                    tool_id: ToolId::new("tool-a"),
                },
            ))
            .expect("tool 1 started");
        store
            .append_fixture_event(envelope(
                "attempt-1-failed",
                Some(first.clone()),
                None,
                RuntimeEvent::AttemptFailed {
                    attempt_id: first.clone(),
                    error: AttemptFailure::Runtime {
                        error: RuntimeError::Internal {
                            message: "the live batch commit failed".to_owned(),
                        },
                    },
                },
            ))
            .expect("attempt 1 terminal");
        let accepted = store.accept_inbound(human("turn two")).expect("accept");
        adopt_through(&store, accepted.sequence);
        store
            .append_fixture_event(envelope(
                "attempt-2-started",
                Some(current.clone()),
                None,
                RuntimeEvent::AttemptStarted {
                    attempt_id: current.clone(),
                },
            ))
            .expect("attempt 2 started");
    }

    let store = durable.open();
    let task = foreground(&store, &current);
    assert!(matches!(task.step, Step::Begin { .. }));
    assert!(task.request.is_none());
    assert_eq!(store.task_input(task.adoptions()).unwrap().len(), 1);
    assert_eq!(store.unsettled_canonical_tool_calls(None).unwrap().len(), 1);
    let report = recover(&store, &FixedClock).expect("reconcile");
    assert_eq!(
        report.committed.repaired_tool_results,
        vec![ToolCallId::new("call-1")],
        "the settled attempt's incomplete turn is still repaired"
    );
    let canonical = store.load_canonical().expect("canonical");
    let repaired = canonical
        .iter()
        .find_map(|block| match block {
            MessageBlock::Tool(tool) if tool.tool_call_id == ToolCallId::new("call-1") => {
                Some(tool.result.clone())
            }
            _ => None,
        })
        .expect("the historical tool result");
    assert_eq!(
        repaired.status,
        ToolExecutionStatus::OutcomeUnknown {
            detail: "execution started, then the runtime restarted before a durable outcome was committed".to_owned(),
        },
        "the historical unknown outcome stays outcome-unknown, never invented"
    );
    assert_eq!(
        terminal_count(&all_events(&store), &current),
        1,
        "the current attempt settles exactly once"
    );
}

fn commit_background_ownership(store: &Session, execution: &ToolExecutionId) {
    commit_job(
        store,
        execution,
        rustx_transcript::tools::background::JobIntent::Continue,
    );
}

fn commit_job(
    store: &Session,
    execution: &ToolExecutionId,
    intent: rustx_transcript::tools::background::JobIntent,
) {
    let execution = execution.clone();
    store
        .append_background_ownership(Box::new(move |job_id| {
            envelope(
                &format!("background-committed-event:{execution}"),
                None,
                None,
                RuntimeEvent::BackgroundExecutionCommitted {
                    intent,
                    execution_id: execution,
                    job_id,
                    invocation_id: rustx_transcript::tools::types::ToolInvocationId::Agent {
                        call_id: ToolCallId::new("call-bg"),
                    },
                    tool_id: ToolId::new("tool-bg"),
                    tool_name: "bash".to_owned(),
                },
            )
        }))
        .expect("background ownership");
}

#[test]
fn recovery_respects_the_original_job_intent() {
    use rustx_transcript::tools::background::JobIntent;
    for (intent, kind) in [
        (JobIntent::RecordOnly, InboundKind::Inject),
        (JobIntent::FailureOnly, InboundKind::QueuedMessage),
        (JobIntent::Continue, InboundKind::QueuedMessage),
    ] {
        let durable = Durable::new();
        let execution = ToolExecutionId::new("exec_01900000-0000-7000-8000-000000000001");
        {
            let store = durable.open();
            store.initialize(&[]).unwrap();
            commit_job(&store, &execution, intent);
        }
        let report = recover_reopened(&durable);
        assert_eq!(report.before.background[0].intent, intent);
        let pending = durable.open().load_pending().unwrap();
        assert_eq!(pending.len(), 1);
        assert_eq!(pending[0].message.kind, kind);
    }
}

#[test]
fn nonterminal_background_work_is_terminalized_exactly_once_and_never_relaunched() {
    let durable = Durable::new();
    let execution = ToolExecutionId::new("exec_01900000-0000-7000-8000-000000000001");
    {
        let store = durable.open();
        store.initialize(&[]).expect("bootstrap");
        commit_background_ownership(&store, &execution);
    }

    let report = recover_reopened(&durable);
    assert_eq!(
        report.before.background.len(),
        1,
        "the durably owned execution is classified"
    );
    assert_eq!(report.before.background[0].execution_id, execution);
    assert_eq!(
        report.committed.background_terminals,
        vec![execution.clone()]
    );

    let store = durable.open();
    let published: Vec<BackgroundTerminalState> = all_events(&store)
        .into_iter()
        .filter_map(|event| match event {
            RuntimeEvent::BackgroundTerminalPublished { state, .. } => Some(state),
            _ => None,
        })
        .collect();
    assert_eq!(
        published,
        vec![BackgroundTerminalState::OutcomeUnknown],
        "unknown is published as outcome-unknown, never as a known failure"
    );
    let pending = store.load_pending().expect("pending");
    assert_eq!(pending.len(), 1, "exactly one terminal notification");
    assert_eq!(
        pending[0].message_id,
        MessageId::new(format!("background-{execution}-terminal")),
        "the recovery notification reuses the live identity contract"
    );
    assert_eq!(
        pending[0].correlation.as_deref(),
        Some(format!("background-terminal:{execution}").as_str()),
    );

    for restart in 0..2 {
        let report = recover_reopened(&durable);
        assert!(
            report.before.background.is_empty(),
            "restart #{restart} sees an absorbing background terminal"
        );
        assert!(report.committed.is_empty());
        let store = durable.open();
        assert_eq!(
            store.load_pending().expect("pending").len(),
            1,
            "no duplicate terminal inbound after restart #{restart}"
        );
    }
}

#[test]
fn the_terminal_publication_boundary_recovers_differently_on_each_side() {
    let before = Durable::new();
    let execution = ToolExecutionId::new("exec_01900000-0000-7000-8000-000000000001");
    {
        let store = before.open();
        store.initialize(&[]).expect("bootstrap");
        commit_background_ownership(&store, &execution);
    }
    let report = recover_reopened(&before);
    assert_eq!(
        report.committed.background_terminals,
        vec![execution.clone()],
        "recovery owns the unpublished terminal"
    );
    assert_eq!(before.open().load_pending().expect("pending").len(), 1);

    let after = Durable::new();
    {
        let store = after.open();
        store.initialize(&[]).expect("bootstrap");
        commit_background_ownership(&store, &execution);
        let notification = UserMessageBlock {
            id: MessageId::new(format!("background-{execution}-terminal")),
            content: text("Background execution settled: succeeded"),
            source: UserSource::Runtime,
            kind: InboundKind::Message,
            timestamp: Some(fixed_time()),
        };
        store
            .accept_inbound_with_event(
                InboundDraft {
                    message_id: Some(notification.id.clone()),
                    source: notification.source,
                    kind: notification.kind,
                    content: notification.content.clone(),
                    timestamp: fixed_time(),
                    correlation: Some(format!("background-terminal:{execution}")),
                },
                envelope(
                    &format!("background-terminal-event:{execution}"),
                    None,
                    None,
                    RuntimeEvent::BackgroundTerminalPublished {
                        execution_id: execution.clone(),
                        message_id: notification.id.clone(),
                        state: BackgroundTerminalState::Succeeded,
                    },
                ),
                None,
            )
            .expect("live terminal publication");
    }
    let report = recover_reopened(&after);
    assert!(
        report.before.background.is_empty(),
        "an already-published terminal is absorbing"
    );
    assert!(report.committed.is_empty());
    let store = after.open();
    assert_eq!(
        store.load_pending().expect("pending").len(),
        1,
        "publication remains exactly once"
    );
    let published: Vec<BackgroundTerminalState> = all_events(&store)
        .into_iter()
        .filter_map(|event| match event {
            RuntimeEvent::BackgroundTerminalPublished { state, .. } => Some(state),
            _ => None,
        })
        .collect();
    assert_eq!(
        published,
        vec![BackgroundTerminalState::Succeeded],
        "the durably known outcome is never overwritten by a recovery guess"
    );
}

#[test]
fn repeated_restarts_settle_once_and_then_change_nothing() {
    let durable = Durable::new();
    let attempt = AttemptId::for_conversation(&conversation_id(), 0);
    let execution = ToolExecutionId::new("exec_01900000-0000-7000-8000-000000000001");
    {
        let store = durable.open();
        store.initialize(&[]).expect("bootstrap");
        let accepted = store.accept_inbound(human("ask")).expect("accept");
        adopt_through(&store, accepted.sequence);
        store
            .append_fixture_event(envelope(
                "attempt-started",
                Some(attempt.clone()),
                None,
                RuntimeEvent::AttemptStarted {
                    attempt_id: attempt.clone(),
                },
            ))
            .expect("attempt started");
        store
            .advance_turn(&attempt, 0, rustx_session::TurnStep::Start)
            .unwrap();
        let snapshot = snapshot_at(&store, &attempt, "0", "model-x");
        store
            .commit_model_turn_start(&[], &snapshot, fixed_time())
            .expect("request start");
        commit_background_ownership(&store, &execution);
    }

    let first = recover_reopened(&durable);
    assert_eq!(first.committed.attempt_terminal.as_ref(), Some(&attempt));
    assert_eq!(
        first.committed.background_terminals,
        vec![execution.clone()]
    );
    let settled = {
        let store = durable.open();
        (
            all_events(&store),
            store.load_pending().expect("pending"),
            store.load_canonical().expect("canonical"),
        )
    };

    for restart in 0..3 {
        let report = recover_reopened(&durable);
        assert!(
            report.committed.is_empty(),
            "restart #{restart} committed a new fact"
        );
        assert!(report.before.task.is_none());
        assert_eq!(report.before.background, []);
        let store = durable.open();
        assert_eq!(all_events(&store), settled.0, "events unchanged");
        assert_eq!(store.load_pending().expect("pending"), settled.1);
        assert_eq!(store.load_canonical().expect("canonical"), settled.2);
    }
}

#[test]
fn recovered_identity_allocators_never_collide_with_durable_history() {
    let durable = Durable::new();
    let conversation = conversation_id();
    {
        let store = durable.open();
        store.initialize(&[]).expect("bootstrap");
        for ordinal in 0..3 {
            let attempt = AttemptId::for_conversation(&conversation, ordinal);
            store
                .append_fixture_event(envelope(
                    &format!("attempt-started-{ordinal}"),
                    Some(attempt.clone()),
                    None,
                    RuntimeEvent::AttemptStarted {
                        attempt_id: attempt.clone(),
                    },
                ))
                .expect("attempt started");
            store
                .append_fixture_event(envelope(
                    &format!("attempt-completed-{ordinal}"),
                    Some(attempt.clone()),
                    None,
                    RuntimeEvent::AttemptCompleted {
                        attempt_id: attempt,
                        finish_reason: rustx_transcript::model::finish::ModelFinishReason::Stop,
                    },
                ))
                .expect("attempt completed");
        }
        for ordinal in 1..=4 {
            commit_background_ownership(
                &store,
                &ToolExecutionId::new(format!("exec_01900000-0000-7000-8000-{ordinal:012x}")),
            );
        }
    }

    let report = recover_reopened(&durable);
    let ordinal = durable.open().dispatch_state(None).unwrap().next_attempt;
    assert_eq!(
        ordinal, 3,
        "the next attempt ordinal is past every durable one"
    );
    assert_eq!(report.before.background.len(), 4);
    let next = AttemptId::for_conversation(&conversation, ordinal);
    for ordinal in 0..3 {
        assert_ne!(next, AttemptId::for_conversation(&conversation, ordinal));
    }
    assert_eq!(next.conversation_ordinal(&conversation), Some(3));
    assert_eq!(
        AttemptId::new("some-other-attempt-7").conversation_ordinal(&conversation),
        None,
        "an identity outside this conversation's domain never moves the watermark"
    );

    let store = durable.open();
    let already_durable = AttemptId::for_conversation(&conversation, 1);
    let refused = store.append_fixture_event(envelope(
        "attempt-started-reused",
        Some(already_durable.clone()),
        None,
        RuntimeEvent::AttemptStarted {
            attempt_id: already_durable,
        },
    ));
    assert!(
        matches!(
            refused,
            Err(rustx_session::StoreError::TerminalViolation(_))
        ),
        "an attempt identity starts exactly once in durable authority: {refused:?}"
    );
}

#[test]
fn only_unresolved_work_is_retained_across_attempts() {
    let durable = Durable::new();
    let conversation = conversation_id();
    {
        let store = durable.open();
        store.initialize(&[]).expect("bootstrap");
        for ordinal in 0..40 {
            let attempt = AttemptId::for_conversation(&conversation, ordinal);
            store
                .append_fixture_event(envelope(
                    &format!("started-{ordinal}"),
                    Some(attempt.clone()),
                    None,
                    RuntimeEvent::AttemptStarted {
                        attempt_id: attempt.clone(),
                    },
                ))
                .expect("started");
            store
                .advance_turn(&attempt, 0, rustx_session::TurnStep::Start)
                .unwrap();
            let snapshot = snapshot_at(&store, &attempt, "0", "model-x");
            store
                .commit_model_turn_start(&[], &snapshot, fixed_time())
                .expect("request start");
            store
                .append_fixture_event(envelope(
                    &format!("request-completed-{ordinal}"),
                    Some(attempt.clone()),
                    Some(TurnId::new("0")),
                    RuntimeEvent::ModelRequestCompleted {
                        owner: ModelRequestOwner::Agent {
                            identity: snapshot.identity.clone(),
                        },
                        request_id: snapshot.request_id.clone(),
                        finish_reason: rustx_transcript::model::finish::ModelFinishReason::Stop,
                        usage: None,
                        generation: None,
                    },
                ))
                .expect("request completed");
            store
                .append_fixture_event(envelope(
                    &format!("completed-{ordinal}"),
                    Some(attempt.clone()),
                    None,
                    RuntimeEvent::AttemptCompleted {
                        attempt_id: attempt,
                        finish_reason: rustx_transcript::model::finish::ModelFinishReason::Stop,
                    },
                ))
                .expect("completed");
        }
    }

    let store = durable.open();
    let evidence = inspect(&store, &FixedClock, true).unwrap();
    assert!(evidence.before.task.is_none());
    assert_eq!(evidence.before.background.len(), 0);
    assert_eq!(evidence.committed.repaired_tool_results.len(), 0);
    assert_eq!(evidence.pending_before, 0);
    assert_eq!(store.dispatch_state(None).unwrap().next_attempt, 40);
    let report = recover(&store, &FixedClock).expect("reconcile");
    assert!(report.committed.is_empty());
}

#[test]
#[allow(clippy::too_many_lines)]
fn a_long_settled_attempt_retains_bounded_repair_evidence() {
    const CALLS: usize = 200;
    let durable = Durable::new();
    let attempt = AttemptId::for_conversation(&conversation_id(), 0);
    {
        let store = durable.open();
        store.initialize(&[]).expect("bootstrap");
        store
            .append_fixture_event(envelope(
                "attempt-started",
                Some(attempt.clone()),
                None,
                RuntimeEvent::AttemptStarted {
                    attempt_id: attempt.clone(),
                },
            ))
            .expect("attempt started");
        for call in 0..CALLS {
            let turn = TurnId::new(call.to_string());
            let call_id = ToolCallId::new(format!("call-{call}"));
            let assistant_id = MessageId::new(format!("assistant-{call}"));
            store
                .append_canonical_with_event(
                    &assistant_with_calls(&format!("assistant-{call}"), &[&format!("call-{call}")]),
                    envelope(
                        &format!("assistant-committed-{call}"),
                        Some(attempt.clone()),
                        Some(turn.clone()),
                        RuntimeEvent::AssistantMessageCommitted {
                            aborted: false,
                            message_id: assistant_id,
                        },
                    ),
                )
                .expect("assistant tool-call turn");
            store
                .append_fixture_event(envelope(
                    &format!("tool-started-{call}"),
                    Some(attempt.clone()),
                    Some(turn.clone()),
                    RuntimeEvent::ToolExecutionStarted {
                        tool_call_id: call_id.clone(),
                        tool_id: ToolId::new("tool-a"),
                    },
                ))
                .expect("tool started");
            store
                .append_fixture_event(envelope(
                    &format!("tool-completed-{call}"),
                    Some(attempt.clone()),
                    Some(turn.clone()),
                    RuntimeEvent::ToolExecutionCompleted {
                        tool_call_id: call_id.clone(),
                        tool_id: ToolId::new("tool-a"),
                        result: success_result(&format!("exact-{call}")).into(),
                    },
                ))
                .expect("tool completed");
            let tool_message_id = MessageId::new(format!("assistant-{call}-tool-{call}"));
            store
                .append_canonical_batch_with_events(
                    &[MessageBlock::Tool(ToolMessageBlock {
                        occurrence: rustx_transcript::message::types::ToolCallOccurrenceRef::new(
                            rustx::runtime::identity::MessageId::new(format!("assistant-{call}")),
                            rustx_transcript::message::types::ContentBlockIndex::new(0),
                        ),
                        id: tool_message_id.clone(),
                        tool_call_id: call_id.clone(),
                        tool_id: ToolId::new("tool-a"),
                        result: success_result(&format!("exact-{call}")).into(),
                    })],
                    &[envelope(
                        &format!("tool-committed-{call}"),
                        Some(attempt.clone()),
                        Some(turn.clone()),
                        RuntimeEvent::ToolMessageCommitted {
                            message_id: tool_message_id,
                            tool_call_id: call_id,
                        },
                    )],
                )
                .expect("canonical tool message");
        }
    }

    let store = durable.open();
    let task = foreground(&store, &attempt);
    assert_eq!(task.step, Step::Complete);
    assert!(task.request.is_none());
    assert_eq!(
        inspect(&store, &FixedClock, true)
            .unwrap()
            .committed
            .repaired_tool_results
            .len(),
        0
    );
    assert_eq!(store.unsettled_canonical_tool_calls(None).unwrap().len(), 0);
    let events = all_events(&store);
    assert_eq!(
        events
            .iter()
            .filter(|e| matches!(e, RuntimeEvent::ToolExecutionCompleted { .. }))
            .count(),
        CALLS
    );
    assert_eq!(
        events
            .iter()
            .filter(|e| matches!(e, RuntimeEvent::ToolMessageCommitted { .. }))
            .count(),
        CALLS
    );
    let report = recover(&store, &FixedClock).expect("reconcile");
    assert!(
        report.committed.repaired_tool_results.is_empty(),
        "no tool repair applies to a fully canonicalized turn"
    );
    assert_eq!(
        report.committed.attempt_terminal.as_ref(),
        Some(&attempt),
        "recovery writes only the missing attempt terminal"
    );
    for restart in 0..2 {
        let report = recover_reopened(&durable);
        assert!(
            report.committed.is_empty(),
            "restart #{restart} committed a new fact"
        );
        assert!(report.before.task.is_none());
    }
}

#[test]
#[allow(clippy::too_many_lines)]
fn a_second_crash_preserves_the_unknown_result_beside_a_settled_sibling() {
    let durable = Durable::new();
    let attempt = AttemptId::for_conversation(&conversation_id(), 0);
    {
        let store = durable.open();
        store
            .initialize(&[user_block("msg-u0", "run two")])
            .expect("bootstrap");
        store
            .append_fixture_event(envelope(
                "attempt-started",
                Some(attempt.clone()),
                None,
                RuntimeEvent::AttemptStarted {
                    attempt_id: attempt.clone(),
                },
            ))
            .expect("attempt started");
        store
            .append_canonical_with_event(
                &assistant_with_calls("assistant-1", &["call-a", "call-b"]),
                envelope(
                    "assistant-committed",
                    Some(attempt.clone()),
                    Some(TurnId::new("0")),
                    RuntimeEvent::AssistantMessageCommitted {
                        aborted: false,
                        message_id: MessageId::new("assistant-1"),
                    },
                ),
            )
            .expect("assistant tool-call turn");
        let exact_a = success_result("durably known output of A");
        for (index, event) in [
            RuntimeEvent::ToolExecutionStarted {
                tool_call_id: ToolCallId::new("call-a"),
                tool_id: ToolId::new("tool-a"),
            },
            RuntimeEvent::ToolExecutionCompleted {
                tool_call_id: ToolCallId::new("call-a"),
                tool_id: ToolId::new("tool-a"),
                result: exact_a.clone().into(),
            },
        ]
        .into_iter()
        .enumerate()
        {
            store
                .append_fixture_event(envelope(
                    &format!("call-a-fact-{index}"),
                    Some(attempt.clone()),
                    Some(TurnId::new("0")),
                    event,
                ))
                .expect("call A fact");
        }
        let tool_message_a = MessageId::new("assistant-1-tool-call-a");
        store
            .append_canonical_batch_with_events(
                &[MessageBlock::Tool(ToolMessageBlock {
                    occurrence: rustx_transcript::message::types::ToolCallOccurrenceRef::new(
                        rustx::runtime::identity::MessageId::new("assistant-1"),
                        rustx_transcript::message::types::ContentBlockIndex::new(0),
                    ),
                    id: tool_message_a.clone(),
                    tool_call_id: ToolCallId::new("call-a"),
                    tool_id: ToolId::new("tool-a"),
                    result: exact_a.into(),
                })],
                &[envelope(
                    "call-a-committed",
                    Some(attempt.clone()),
                    Some(TurnId::new("0")),
                    RuntimeEvent::ToolMessageCommitted {
                        message_id: tool_message_a,
                        tool_call_id: ToolCallId::new("call-a"),
                    },
                )],
            )
            .expect("canonical ToolResult of A");
        store
            .append_fixture_event(envelope(
                "call-b-started",
                Some(attempt.clone()),
                Some(TurnId::new("0")),
                RuntimeEvent::ToolExecutionStarted {
                    tool_call_id: ToolCallId::new("call-b"),
                    tool_id: ToolId::new("tool-a"),
                },
            ))
            .expect("call B started");
    }

    let store = durable.open();
    assert_unowned_tools(&store, &attempt, &["call-a", "call-b"], Some((1, "call-b")));

    commit_recovery_tool_repair(
        &store,
        "assistant-1",
        1,
        "call-b",
        ToolExecutionResult {
            todo_effects: Vec::new(),
            deliveries: Vec::new(),
            status: ToolExecutionStatus::OutcomeUnknown {
                detail: "execution started, then the runtime restarted before a durable outcome was committed".to_owned(),
            },
            content: Vec::new(),
            duration_ms: 0,
            exit_code: None,
            artifacts: Vec::new(),
            truncation: None,
            workflow: None,
            managed_output: None,
        },
    );
    drop(store);

    let store = durable.open();
    assert_unowned_tools(&store, &attempt, &["call-a", "call-b"], None);
    let canonical = store.load_canonical().unwrap();
    let [_, _, MessageBlock::Tool(a), MessageBlock::Tool(b)] = canonical.as_slice() else {
        panic!("expected both sibling results")
    };
    assert_eq!(a.tool_call_id, ToolCallId::new("call-a"));
    assert_eq!(
        a.result.as_ref(),
        &success_result("durably known output of A")
    );
    assert_eq!(b.tool_call_id, ToolCallId::new("call-b"));
    assert!(matches!(
        b.result.status,
        ToolExecutionStatus::OutcomeUnknown { .. }
    ));
    let report = recover(&store, &FixedClock).expect("reconcile");
    assert!(
        report.committed.repaired_tool_results.is_empty(),
        "no second repair is created"
    );
    assert_eq!(
        report.committed.attempt_terminal.as_ref(),
        Some(&attempt),
        "recovery writes only the missing attempt terminal"
    );
}

#[test]
fn reads_preserve_foreground_work_until_passive_recovery_retires_it() {
    let durable = Durable::new();
    let attempt = AttemptId::for_conversation(&conversation_id(), 0);
    {
        let store = durable.open();
        store.initialize(&[]).expect("bootstrap");
        let accepted = store.accept_inbound(human("hello")).expect("accept");
        adopt_through(&store, accepted.sequence);
        store
            .append_fixture_event(envelope(
                "attempt-started",
                Some(attempt.clone()),
                None,
                RuntimeEvent::AttemptStarted {
                    attempt_id: attempt.clone(),
                },
            ))
            .expect("attempt started");
    }

    let first = durable.open().open_work().unwrap();
    let second = durable.open().open_work().unwrap();
    assert_eq!(first, second, "opening a session leaves its task unchanged");
    assert_eq!(first.task, Some(foreground(&durable.open(), &attempt)));
    let system: Arc<dyn RuntimeClock> = Arc::new(SystemClock);
    let store = durable.open();
    let report = recover(&store, system.as_ref()).expect("reconcile");
    assert_eq!(report.committed.attempt_terminal.as_ref(), Some(&attempt));
}

#[test]
fn a_second_unsettled_attempt_is_rejected_before_it_can_start() {
    let durable = Durable::new();
    let conversation = conversation_id();
    let first = AttemptId::for_conversation(&conversation, 0);
    let next = AttemptId::for_conversation(&conversation, 1);
    let start = |id: &AttemptId| {
        envelope(
            &format!("started-{id}"),
            Some(id.clone()),
            None,
            RuntimeEvent::AttemptStarted {
                attempt_id: id.clone(),
            },
        )
    };
    {
        let store = durable.open();
        store.initialize(&[]).unwrap();
        store.append_fixture_event(start(&first)).unwrap();
        assert!(matches!(
            store.append_fixture_event(start(&next)),
            Err(rustx_session::StoreError::TerminalViolation(_))
        ));
        assert_eq!(all_events(&store).len(), 1);
    }
    let store = durable.open();
    let report = recover(&store, &FixedClock).unwrap();
    assert_eq!(report.committed.attempt_terminal.as_ref(), Some(&first));
    assert_eq!(terminal_count(&all_events(&store), &first), 1);
    store.append_fixture_event(start(&next)).unwrap();
    assert_eq!(terminal_count(&all_events(&store), &next), 0);
}

fn commit_subagent_ownership(store: &Session, subagent: &SubagentId) {
    let event = envelope(
        &format!("subagent-committed-event:{subagent}"),
        None,
        None,
        RuntimeEvent::SubagentOwnershipCommitted {
            task_name: Some(
                rustx_events::runtime::subagent::AgentTaskName::parse("explore_1").unwrap(),
            ),
            parent_agent_id: rustx::runtime::identity::AgentId::new("agent-parent"),
            admitted_authority: None,
            expires_at: chrono::Utc::now() + chrono::TimeDelta::hours(1),
            subagent_id: subagent.clone(),
            child_agent_id: AgentId::new(format!("agent-{subagent}")),
            child_conversation_id: crate::identity_fixture::child_conversation_id(
                subagent.as_str(),
            ),
            origin: rustx_events::runtime::subagent::AgentActivationOrigin::CreationTool {
                delivery: None,
                invocation_id: rustx_transcript::tools::types::ToolInvocationId::Agent {
                    call_id: ToolCallId::new("call-sub"),
                },
            },
            agent: "explore".to_owned(),
            definition_digest: "sha256:definition".to_owned(),
            profile_digest: "sha256:profile".to_owned(),
            ownership: rustx_events::types::SubagentOwnershipKind::Normal,
            workspace: std::path::PathBuf::from("/shared-workspace"),
        },
    );
    let (event, authority) = crate::agent_authority::admit_agent(event);
    store
        .admit_agent_fixture(event, &authority)
        .expect("subagent ownership");
}

fn commit_workflow_ownership(store: &Session, subagent: &SubagentId) {
    store
        .append_fixture_event(envelope(
            &format!("subagent-committed-event:{subagent}"),
            None,
            None,
            RuntimeEvent::SubagentOwnershipCommitted {
                task_name: None,
                parent_agent_id: rustx::runtime::identity::AgentId::new("agent-parent"),
                admitted_authority: None,
                expires_at: chrono::Utc::now() + chrono::TimeDelta::hours(1),
                subagent_id: subagent.clone(),
                child_agent_id: AgentId::new(format!("agent-{subagent}")),
                child_conversation_id: crate::identity_fixture::child_conversation_id(
                    subagent.as_str(),
                ),
                origin: rustx_events::runtime::subagent::AgentActivationOrigin::Workflow {
                    node_id: Box::new(rustx_transcript::runtime::workflow::WorkflowNodeInstance {
                        block: rustx_transcript::runtime::workflow::WorkflowBlockInstance {
                            run: rustx_transcript::runtime::workflow::WorkflowRunId {
                                conversation_id: store.conversation_id().clone(),
                                origin: (AttemptId::for_conversation(store.conversation_id(), 1))
                                    .into(),
                                invocation: 1,
                            },
                            definition:
                                rustx_transcript::runtime::workflow::WorkflowDefinitionPath {
                                    workflow_id:
                                        rustx_transcript::runtime::workflow::WorkflowId::parse(
                                            "fixture",
                                        )
                                        .unwrap(),
                                    blocks: Vec::new(),
                                },
                            invocations: vec![0],
                        },
                        node: "child".to_owned(),
                        visit: 1,
                    }),
                },
                agent: "reviewer".to_owned(),
                definition_digest: "sha256:workflow-definition".to_owned(),
                profile_digest: "sha256:profile".to_owned(),
                ownership: rustx_events::types::SubagentOwnershipKind::Workflow,
                workspace: std::path::PathBuf::from("/shared-workspace"),
            },
        ))
        .expect("Workflow ownership");
}

#[test]
fn nonterminal_subagent_work_is_terminalized_exactly_once_and_never_relaunched() {
    let durable = Durable::new();
    let subagent = SubagentId::for_conversation(&conversation_id(), 1);
    {
        let store = durable.open();
        store.initialize(&[]).expect("bootstrap");
        commit_subagent_ownership(&store, &subagent);
    }

    let report = recover_reopened(&durable);
    assert_eq!(
        report.before.subagents.len(),
        1,
        "the durably owned child is classified"
    );
    assert_eq!(report.before.subagents[0].subagent_id, subagent);
    assert_eq!(report.before.subagents[0].agent, "explore");
    assert_eq!(
        report.before.subagents[0].definition_digest,
        "sha256:definition"
    );
    // Issue #258: the EFFECTIVE execution profile identity is a durable
    // execution fact too. An authorized invocation override may have
    // specialized this child away from its role's defaults, so recovery
    // restores exactly the committed value and never recomputes anything.
    assert_eq!(report.before.subagents[0].profile_digest, "sha256:profile");
    assert_eq!(report.committed.subagent_terminals, vec![subagent.clone()]);
    assert_eq!(
        report.before.highest_subagent_ordinal, 1,
        "the ordinal watermark is recovered from durable evidence"
    );

    let store = durable.open();
    let published: Vec<SubagentTerminalState> = all_events(&store)
        .into_iter()
        .filter_map(|event| match event {
            RuntimeEvent::SubagentTerminalPublished { state, .. } => Some(state),
            _ => None,
        })
        .collect();
    assert_eq!(
        published,
        vec![SubagentTerminalState::Interrupted],
        "unknown is published as interrupted, never as a known failure"
    );
    let pending = store.load_pending().expect("pending");
    assert_eq!(pending.len(), 1, "exactly one terminal notification");
    assert_eq!(
        pending[0].message_id,
        MessageId::new(format!("subagent-{subagent}-terminal")),
        "the recovery notification reuses the live identity contract"
    );
    assert_eq!(
        pending[0].correlation.as_deref(),
        Some(format!("subagent-terminal:{subagent}").as_str()),
    );

    for restart in 0..2 {
        let report = recover_reopened(&durable);
        assert!(
            report.before.subagents.is_empty(),
            "restart #{restart} sees an absorbing subagent terminal"
        );
        assert!(report.committed.is_empty());
        let store = durable.open();
        assert_eq!(
            store.load_pending().expect("pending").len(),
            1,
            "no duplicate terminal inbound after restart #{restart}"
        );
    }
}

#[test]
fn nonterminal_workflow_child_is_settled_without_parent_notification() {
    let durable = Durable::new();
    let subagent = SubagentId::for_conversation(&conversation_id(), 1);
    {
        let store = durable.open();
        store.initialize(&[]).expect("bootstrap");
        commit_workflow_ownership(&store, &subagent);
    }

    let report = recover_reopened(&durable);
    assert_eq!(report.before.subagents.len(), 1);
    assert_eq!(
        report.before.subagents[0].ownership,
        rustx_events::types::SubagentOwnershipKind::Workflow
    );
    assert_eq!(report.committed.subagent_terminals, vec![subagent.clone()]);

    let store = durable.open();
    let events = all_events(&store);
    assert!(events.iter().any(|event| matches!(
        event,
        RuntimeEvent::SubagentTerminalSettled {
            subagent_id,
            state: SubagentTerminalState::Interrupted,
            ..
        } if *subagent_id == subagent
    )));
    assert!(
        !events
            .iter()
            .any(|event| matches!(event, RuntimeEvent::SubagentTerminalPublished { .. }))
    );
    assert!(
        store.load_pending().expect("pending").is_empty(),
        "Workflow recovery never creates parent notification inbound"
    );

    let report = recover_reopened(&durable);
    assert_eq!(report.before.subagents, []);
    assert!(report.committed.is_empty());
}

#[test]
fn a_durably_settled_subagent_needs_no_recovery() {
    let durable = Durable::new();
    let subagent = SubagentId::for_conversation(&conversation_id(), 1);
    {
        let store = durable.open();
        store.initialize(&[]).expect("bootstrap");
        commit_subagent_ownership(&store, &subagent);
        let (draft, event) = rustx::runtime::subagent::recovery_terminal_publication(
            &conversation_id(),
            &subagent,
            &AgentId::new(format!("agent-{subagent}")),
            "explore",
            "sha256:definition",
            fixed_time(),
        );
        store
            .accept_subagent_terminal(draft, event)
            .expect("terminal publication");
    }

    let report = recover_reopened(&durable);
    assert_eq!(report.before.subagents, []);
    assert!(report.committed.is_empty());
    assert_eq!(
        report.before.highest_subagent_ordinal, 1,
        "the watermark still reseeds from settled evidence"
    );
}

fn adopt_through(
    store: &Session,
    watermark: rustx::runtime::inbound::InboundSequence,
) -> Vec<MessageBlock> {
    store
        .adopt_pending_batch(watermark, None)
        .expect("adopt")
        .items
        .into_iter()
        .map(|item| MessageBlock::User(item.message))
        .collect()
}
