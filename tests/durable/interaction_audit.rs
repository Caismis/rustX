//! Issue #109 (FND-04) — the durable interaction audit's store contract and
//! its crash/restart behaviour.
//!
//! Each regression builds an **exact committed prefix** of the two interaction
//! linearization points in a file-backed `SQLite` conversation, drops the store
//! (the "process died here" boundary), reopens the same database, and asserts
//! what the durable authority permits and what recovery does — and, just as
//! importantly, what it refuses to do:
//!
//! ```text
//! InteractionRequested          opens  interaction:{id}
//! InteractionSettled            closes interaction:{id}   (exactly once)
//! ```
//!
//! The hard invariant this suite exists for is:
//!
//! > A historical `Approved` interaction is audit evidence only. It never
//! > grants execution authority after recovery/restart.
//!
//! The crash boundary is a `drop` and the reopen is a
//! `Session::open`. There is no sleep and no timing assumption
//! anywhere.
//!
//! The Agent-Loop-facing half of the same contract — durable-before-prompt,
//! `InteractionSettled(Approved)` before `ToolExecutionStarted`, denial
//! semantics, and client detach/reattach — lives in the in-crate scripted
//! suite `tests/scripted/interaction/audit.rs`, because it needs the
//! scripted model adapter.

#![allow(clippy::too_many_lines)]

use chrono::{DateTime, TimeZone, Utc};
use rustx_transcript::context::assembly::ContextGeneration;

use rustx::runtime::identity::{
    AttemptId, CapabilityRevision, ConversationId, EventId, InteractionId, MessageId,
    PublicationStreamId, RequestId, ToolCallId, ToolId, TurnId,
};
use rustx_events::interaction::{
    AnswerSpecification, CustomAnswer, InteractionRequester, InteractionSettlement,
    InteractionSubject, MAX_APPROVAL_REQUEST_REASON_CHARS, MAX_OPTION_LABEL_CHARS,
    MAX_QUESTION_TEXT_CHARS, MAX_QUESTIONNAIRE_QUESTIONS, MultiChoiceSpecification, OptionAnswer,
    OptionSpecification, OptionsAnswer, QuestionSpecification, QuestionnaireAnswer,
    QuestionnaireAnswerEntry, QuestionnaireSpecification, QuestionnaireSubmission,
    SingleChoiceSpecification, interaction_arguments_digest,
};
use rustx_events::runtime::interaction::ApprovalDecision;
use rustx_events::types::{RuntimeEvent, RuntimeEventEnvelope};
use rustx_model::capabilities::{ModelCapabilities, ModelCompat};
use rustx_session::recovery::inspection::{Attachment, recover};
use rustx_session::stream::{PublicationFrame, PublicationPayload, PublicationStreamStart};
use rustx_session::{Session, StoreError};
use rustx_transcript::message::types::{
    AssistantContentBlock, AssistantMessageBlock, ContentBlockIndex, MessageBlock,
};
use rustx_transcript::runtime::types::{CancellationReason, RuntimeClock};
use rustx_transcript::tools::types::{ToolCall, ToolCallStart, ToolExecutionStatus};
use std::sync::Arc;
use tempfile::TempDir;
use {
    rustx::model::RequestSnapshot,
    rustx_declarations::model::protocol::ModelProtocol,
    rustx_declarations::model::request_params::RequestParams,
    rustx_model::invocation_config::ModelInvocationConfig,
    rustx_model::snapshot::{ModelRequestOwner, RequestIdentity},
    rustx_transcript::model::finish::ModelFinishReason,
};

const CONVERSATION: &str = "conv_106bde62-e529-79cc-93cd-dd779b4ee2d1";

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

fn attempt() -> AttemptId {
    AttemptId::new("attempt-1")
}

fn call_id() -> ToolCallId {
    ToolCallId::new("call-approved")
}

fn interaction_id() -> InteractionId {
    super::audit_id(&attempt(), 1)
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

fn envelope(event_id: &str, event: RuntimeEvent) -> RuntimeEventEnvelope {
    RuntimeEventEnvelope {
        tool_occurrence: None,
        observation: None,
        event_id: EventId::new(event_id),
        sequence: 0,
        conversation_id: conversation_id(),
        attempt_id: Some(attempt()),
        turn_id: Some(TurnId::new("1")),
        timestamp: fixed_time(),
        event,
    }
}

fn requested_event_id(interaction_id: &InteractionId) -> String {
    format!("interaction-requested-event:{interaction_id}")
}

fn settled_event_id(interaction_id: &InteractionId) -> String {
    format!("interaction-settled-event:{interaction_id}")
}

fn canonical_arguments() -> serde_json::Value {
    serde_json::json!({"path": "notes.md", "limit": 20})
}

fn approval_subject() -> InteractionSubject {
    InteractionSubject::Approval {
        invocation_id: rustx_transcript::tools::types::ToolInvocationId::Agent {
            call_id: call_id(),
        },
        tool_id: ToolId::new("tool-alpha"),
        tool_name: "alpha".to_owned(),
        arguments_digest: interaction_arguments_digest(&canonical_arguments()),
        reason: "the policy asked".to_owned(),
    }
}

fn option(label: &str, description: &str) -> OptionSpecification {
    OptionSpecification {
        label: label.to_owned(),
        description: description.to_owned(),
        preview: None,
    }
}

fn ask_user_requester() -> InteractionRequester {
    InteractionRequester {
        tool_id: ToolId::new("tool-ask-user"),
        tool_name: "ask_user_question".to_owned(),
        origin: rustx_transcript::tools::types::ToolOrigin::Builtin,
    }
}

fn questionnaire_specification() -> QuestionnaireSpecification {
    QuestionnaireSpecification {
        questions: vec![QuestionSpecification {
            id: None,
            question: "Which target?".to_owned(),
            header: "Target".to_owned(),
            answer: AnswerSpecification::SingleChoice(SingleChoiceSpecification {
                external_url: None,
                options: vec![
                    option("staging", "A safe test environment."),
                    option("production", "The live environment."),
                ],
                allow_custom: true,
            }),
        }],
    }
}

fn questionnaire_options(
    questionnaire: &mut QuestionnaireSpecification,
) -> &mut Vec<OptionSpecification> {
    match &mut questionnaire.questions[0].answer {
        AnswerSpecification::SingleChoice(single) => &mut single.options,
        AnswerSpecification::MultiChoice(multi) => &mut multi.options,
        _ => panic!("the fixture question is a choice question"),
    }
}

fn questionnaire_subject_of(questionnaire: QuestionnaireSpecification) -> InteractionSubject {
    InteractionSubject::Questionnaire {
        invocation_id: rustx_transcript::tools::types::ToolInvocationId::Agent {
            call_id: rustx::runtime::identity::ToolCallId::new("questionnaire-call"),
        },
        requester: ask_user_requester(),
        questionnaire,
    }
}

fn questionnaire_subject() -> InteractionSubject {
    questionnaire_subject_of(questionnaire_specification())
}

fn submitted_option(option_index: usize) -> InteractionSettlement {
    InteractionSettlement::QuestionnaireSubmitted {
        submission: QuestionnaireSubmission {
            answers: vec![QuestionnaireAnswerEntry {
                question_index: 0,
                answer: QuestionnaireAnswer::Option(OptionAnswer { option_index }),
            }],
        },
    }
}

fn requested(interaction_id: &InteractionId, subject: InteractionSubject) -> RuntimeEventEnvelope {
    envelope(
        &requested_event_id(interaction_id),
        RuntimeEvent::InteractionRequested {
            interaction_id: interaction_id.clone(),
            subject,
        },
    )
}

fn settled(
    interaction_id: &InteractionId,
    settlement: InteractionSettlement,
) -> RuntimeEventEnvelope {
    envelope(
        &settled_event_id(interaction_id),
        RuntimeEvent::InteractionSettled {
            interaction_id: interaction_id.clone(),
            settlement,
        },
    )
}

fn start_request(store: &Session, attempt_id: &AttemptId, turn: &TurnId) -> RequestId {
    let head = store.load_head().expect("head");
    let mut snapshot = RequestSnapshot::new(
        rustx_declarations::runtime::permission::mode::ExecutionPermissionMode::FullAccess,
        RequestIdentity {
            attempt_id: attempt_id.clone(),
            turn: turn.clone(),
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
        .append_fixture_event(RuntimeEventEnvelope {
            attempt_id: Some(attempt_id.clone()),
            turn_id: Some(turn.clone()),
            ..envelope(
                &format!("turn-{attempt_id}-{turn}"),
                RuntimeEvent::TurnStarted,
            )
        })
        .unwrap();
    store
        .commit_model_turn_start(&[], &snapshot, fixed_time())
        .expect("request start");
    request_id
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

#[derive(Clone)]
struct Generation {
    attempt: AttemptId,
    turn: TurnId,
    call: ToolCall,
}

impl Generation {
    fn first() -> Self {
        Self {
            attempt: attempt(),
            turn: TurnId::new("1"),
            call: ToolCall {
                id: call_id(),
                tool_id: ToolId::new("tool-alpha"),
                name: "alpha".to_owned(),
                arguments: canonical_arguments(),
                arguments_error: None,
            },
        }
    }

    fn next(attempt: &str, turn: &str, call: &str) -> Self {
        Self {
            attempt: AttemptId::new(attempt),
            turn: TurnId::new(turn),
            call: ToolCall {
                id: ToolCallId::new(call),
                tool_id: ToolId::new("tool-alpha"),
                name: "alpha".to_owned(),
                arguments: canonical_arguments(),
                arguments_error: None,
            },
        }
    }

    fn message_id(&self) -> MessageId {
        MessageId::new(format!("{}-agent-{}", self.attempt, self.turn))
    }

    fn envelope(&self, event_id: &str, event: RuntimeEvent) -> RuntimeEventEnvelope {
        RuntimeEventEnvelope {
            attempt_id: Some(self.attempt.clone()),
            turn_id: Some(self.turn.clone()),
            ..envelope(event_id, event)
        }
    }

    fn requested(
        &self,
        interaction_id: &InteractionId,
        subject: InteractionSubject,
    ) -> RuntimeEventEnvelope {
        self.envelope(
            &requested_event_id(interaction_id),
            RuntimeEvent::InteractionRequested {
                interaction_id: interaction_id.clone(),
                subject,
            },
        )
    }

    fn settled(
        &self,
        interaction_id: &InteractionId,
        settlement: InteractionSettlement,
    ) -> RuntimeEventEnvelope {
        self.envelope(
            &settled_event_id(interaction_id),
            RuntimeEvent::InteractionSettled {
                interaction_id: interaction_id.clone(),
                settlement,
            },
        )
    }

    fn approval_subject(&self) -> InteractionSubject {
        InteractionSubject::Approval {
            invocation_id: rustx_transcript::tools::types::ToolInvocationId::Agent {
                call_id: self.call.id.clone(),
            },
            tool_id: self.call.tool_id.clone(),
            tool_name: self.call.name.clone(),
            arguments_digest: interaction_arguments_digest(&self.call.arguments),
            reason: "the policy asked".to_owned(),
        }
    }
}

// These fixtures audit overlapping proposals. A model request cannot start
// while the previous tool batch still lacks its results.
fn append_proposal(store: &Session, generation: &Generation) {
    let message_id = generation.message_id();
    store
        .append_canonical_with_event(
            &MessageBlock::Assistant(AssistantMessageBlock {
                aborted: false,
                id: message_id.clone(),
                content: vec![AssistantContentBlock::ToolCall(generation.call.clone())],
            }),
            generation.envelope(
                &format!("committed-{message_id}"),
                RuntimeEvent::AssistantMessageCommitted {
                    message_id,
                    aborted: false,
                },
            ),
        )
        .unwrap();
}

fn two_generations(first: &Generation, second: &Generation) -> Session {
    let store = Session::in_memory(conversation_id()).unwrap();
    store.initialize(&[]).unwrap();
    start_attempt(&store, &first.attempt);
    append_proposal(&store, first);
    if second.attempt != first.attempt {
        expire_attempt(&store, &first.attempt);
        start_attempt(&store, &second.attempt);
    }
    append_proposal(&store, second);
    store
}
fn commit_generation(store: &Session, generation: &Generation) {
    let request_id = start_request(store, &generation.attempt, &generation.turn);
    let message_id = generation.message_id();
    let start = PublicationStreamStart {
        stream_id: PublicationStreamId::for_request(&generation.attempt, &message_id),
        attempt_id: generation.attempt.clone(),
        turn_id: generation.turn.clone(),
        request_id: request_id.clone(),
        message_id: message_id.clone(),
    };

    store
        .hold_publication_frames(
            &start,
            vec![frame(
                &start,
                0,
                PublicationPayload::ProposedToolCallStarted {
                    block_index: ContentBlockIndex::new(0),
                    call: ToolCallStart {
                        id: generation.call.id.clone(),
                        tool_id: generation.call.tool_id.clone(),
                        name: generation.call.name.clone(),
                    },
                },
            )],
        )
        .expect("proposal start");
    store
        .hold_publication_frames(
            &start,
            vec![frame(
                &start,
                1,
                PublicationPayload::ProposedToolCallCompleted {
                    block_index: ContentBlockIndex::new(0),
                    call: generation.call.clone(),
                },
            )],
        )
        .expect("proposal complete");
    let provider = generation.envelope(
        &format!(
            "request-completed-{}-{}",
            generation.attempt, generation.turn
        ),
        RuntimeEvent::ModelRequestCompleted {
            owner: ModelRequestOwner::Agent {
                identity: RequestIdentity {
                    attempt_id: generation.attempt.clone(),
                    turn: generation.turn.clone(),
                    retry_number: 0,
                },
            },
            request_id,
            finish_reason: ModelFinishReason::ToolCalls,
            usage: None,
            generation: None,
        },
    );
    store
        .settle_model_turn(rustx_session::ModelTurnSettlement {
            start: &start,
            frames: &[frame(&start, 2, PublicationPayload::TerminalOnly)],
            start_tools: &[],
            batch: rustx_session::work::BatchPolicy::default(),
            stop_hooks: None,
            provider,
            assistant: &MessageBlock::Assistant(AssistantMessageBlock {
                aborted: false,
                id: message_id.clone(),
                content: vec![AssistantContentBlock::ToolCall(generation.call.clone())],
            }),
            canonical: generation.envelope(
                &format!(
                    "assistant-committed-{}-{}",
                    generation.attempt, generation.turn
                ),
                RuntimeEvent::AssistantMessageCommitted {
                    message_id,
                    aborted: false,
                },
            ),
        })
        .expect("canonical Assistant");
}

fn expire_attempt(store: &Session, attempt_id: &AttemptId) {
    store
        .append_fixture_event(RuntimeEventEnvelope {
            turn_id: None,
            attempt_id: Some(attempt_id.clone()),
            ..envelope(
                &format!("expire-{attempt_id}"),
                RuntimeEvent::AttemptTimedOut {
                    attempt_id: attempt_id.clone(),
                },
            )
        })
        .expect("attempt expired before a new owner starts");
}

fn start_attempt(store: &Session, attempt_id: &AttemptId) {
    store
        .append_fixture_event(RuntimeEventEnvelope {
            turn_id: None,
            attempt_id: Some(attempt_id.clone()),
            ..envelope(
                &format!("attempt-start-{attempt_id}"),
                RuntimeEvent::AttemptStarted {
                    attempt_id: attempt_id.clone(),
                },
            )
        })
        .expect("attempt start");
}

fn commit_turn_up_to_the_policy_boundary(store: &Session) {
    let generation = Generation::first();
    store.initialize(&[]).expect("initialize");
    start_attempt(store, &generation.attempt);
    commit_generation(store, &generation);
}

fn policy_boundary_store() -> Session {
    let store = Session::in_memory(conversation_id()).expect("store");
    commit_turn_up_to_the_policy_boundary(&store);
    store
}

fn journal(store: &Session) -> Vec<RuntimeEvent> {
    const PAGE: usize = 32;
    let mut cursor = None;
    let mut events = Vec::new();
    loop {
        let page = store.read_events(cursor, PAGE).expect("Event Journal page");
        if page.events.is_empty() {
            break;
        }
        events.extend(page.events.iter().map(|envelope| envelope.event.clone()));
        cursor = page.next_sequence;
    }
    events
}

fn interaction_facts(store: &Session) -> Vec<RuntimeEvent> {
    journal(store)
        .into_iter()
        .filter(|event| {
            matches!(
                event,
                RuntimeEvent::InteractionRequested { .. } | RuntimeEvent::InteractionSettled { .. }
            )
        })
        .collect()
}

fn has_tool_start(store: &Session) -> bool {
    journal(store)
        .iter()
        .any(|event| matches!(event, RuntimeEvent::ToolExecutionStarted { .. }))
}

fn recover_reopened(durable: &Durable) -> (Session, Attachment) {
    let store = durable.open();
    let report = recover(&store, &FixedClock).expect("recovery succeeds");
    (store, report)
}

#[test]
fn the_durable_authority_owns_the_interaction_state_machine() {
    let store = policy_boundary_store();
    let id = interaction_id();

    assert!(matches!(
        store.append_interaction_audit(settled(&id, InteractionSettlement::Approved)),
        Err(StoreError::InvalidReference(_))
    ));

    store
        .append_interaction_audit(requested(&id, approval_subject()))
        .expect("requested");
    assert!(matches!(
        store.append_interaction_audit(requested(&id, approval_subject())),
        Err(StoreError::TerminalViolation(_))
    ));

    store
        .append_interaction_audit(settled(&id, InteractionSettlement::Approved))
        .expect("settled");
    assert!(matches!(
        store.append_interaction_audit(settled(&id, InteractionSettlement::Approved)),
        Err(StoreError::TerminalViolation(_))
    ));
    assert!(
        matches!(
            store.append_interaction_audit(settled(
                &id,
                InteractionSettlement::Denied {
                    reason: "contradicting the first settlement".to_owned(),
                },
            )),
            Err(StoreError::TerminalViolation(_))
        ),
        "a contradictory second terminal is the same violation, not a correction"
    );
}

#[test]
fn a_settlement_must_match_the_subject_it_settles() {
    let store = policy_boundary_store();

    let approval = super::audit_id(&attempt(), 1);
    store
        .append_interaction_audit(requested(&approval, approval_subject()))
        .expect("approval requested");
    assert!(matches!(
        store.append_interaction_audit(settled(
            &approval,
            InteractionSettlement::QuestionnaireDeclined,
        )),
        Err(StoreError::InvalidReference(_))
    ));

    let question = super::audit_id(&attempt(), 2);
    store
        .append_interaction_audit(requested(&question, questionnaire_subject()))
        .expect("question requested");
    assert!(matches!(
        store.append_interaction_audit(settled(&question, InteractionSettlement::Approved)),
        Err(StoreError::InvalidReference(_))
    ));
    store
        .append_interaction_audit(settled(
            &question,
            InteractionSettlement::Cancelled {
                reason: CancellationReason::RuntimeShutdown,
            },
        ))
        .expect("cancellation settles either subject");
}

#[test]
fn interaction_audit_facts_carry_their_canonical_identity() {
    let store = policy_boundary_store();
    let id = interaction_id();

    let mut forged = requested(&id, approval_subject());
    forged.event_id = EventId::new("interaction-requested-event:some-other-interaction");
    assert!(matches!(
        store.append_interaction_audit(forged),
        Err(StoreError::InvalidReference(_))
    ));

    store
        .append_interaction_audit(requested(&id, approval_subject()))
        .expect("requested");
    let mut forged_settlement = settled(&id, InteractionSettlement::Approved);
    forged_settlement.event_id = EventId::new("interaction-settled-event:some-other-interaction");
    assert!(matches!(
        store.append_interaction_audit(forged_settlement),
        Err(StoreError::InvalidReference(_))
    ));
}

#[test]
fn the_narrow_audit_capability_commits_interaction_facts_only() {
    let store: Arc<rustx_session::Session> = Arc::new(policy_boundary_store());
    let audit: Arc<dyn rustx_session::ConversationInteractionAudit> = store.clone();
    assert_eq!(audit.conversation_id(), &conversation_id());

    let tool_start = envelope(
        "smuggled-tool-start",
        RuntimeEvent::ToolExecutionStarted {
            tool_call_id: call_id(),
            tool_id: ToolId::new("tool-alpha"),
        },
    );
    assert!(matches!(
        audit.commit_interaction_requested(tool_start.clone()),
        Err(StoreError::InvalidReference(_))
    ));
    assert!(matches!(
        audit.commit_interaction_settled(tool_start),
        Err(StoreError::InvalidReference(_))
    ));

    let id = interaction_id();
    assert!(matches!(
        audit.commit_interaction_settled(requested(&id, approval_subject())),
        Err(StoreError::InvalidReference(_))
    ));
    audit
        .commit_interaction_requested(requested(&id, approval_subject()))
        .expect("the requested fact commits through its own operation");
    assert!(matches!(
        audit.commit_interaction_requested(settled(&id, InteractionSettlement::Approved)),
        Err(StoreError::InvalidReference(_))
    ));
    audit
        .commit_interaction_settled(settled(&id, InteractionSettlement::Approved))
        .expect("the settled fact commits through its own operation");
}

#[test]
fn a_durable_approval_and_a_crash_before_tool_start_executes_nothing() {
    let durable = Durable::new();
    {
        let store = durable.open();
        commit_turn_up_to_the_policy_boundary(&store);
        let id = interaction_id();
        store
            .append_interaction_audit(requested(&id, approval_subject()))
            .expect("requested");
        store
            .append_interaction_audit(settled(&id, InteractionSettlement::Approved))
            .expect("approved");
        assert!(
            !has_tool_start(&store),
            "the prefix stops exactly at the approval"
        );
    }

    let (store, report) = recover_reopened(&durable);
    assert!(
        !has_tool_start(&store),
        "recovery never manufactures the start fact the old approval referred to"
    );
    assert_eq!(
        report.before.task.as_ref().unwrap().attempt,
        Some(attempt())
    );
    assert!(store.open_work().unwrap().task.is_none());
    assert_eq!(report.committed.repaired_tool_results, vec![call_id()]);
    let repaired = store
        .load_canonical()
        .expect("canonical")
        .into_iter()
        .find_map(|message| match message {
            MessageBlock::Tool(tool) if tool.tool_call_id == call_id() => {
                Some(std::sync::Arc::unwrap_or_clone(tool.result).status)
            }
            _ => None,
        })
        .expect("the approved call received its canonical result slot");
    assert!(
        matches!(repaired, ToolExecutionStatus::Cancelled { .. }),
        "the tool was never executed on the authority of the old approval, got {repaired:?}"
    );

    let (store, second) = recover_reopened(&durable);
    assert!(
        second.committed.is_empty(),
        "a settled recovery is idempotent"
    );
    assert!(!has_tool_start(&store));
}

#[test]
fn a_historical_approval_cannot_be_replayed_as_current_authority() {
    let durable = Durable::new();
    let id = interaction_id();
    {
        let store = durable.open();
        commit_turn_up_to_the_policy_boundary(&store);
        store
            .append_interaction_audit(requested(&id, approval_subject()))
            .expect("requested");
        store
            .append_interaction_audit(settled(&id, InteractionSettlement::Approved))
            .expect("approved");
    }

    let (store, report) = recover_reopened(&durable);
    assert!(!has_tool_start(&store));
    assert_eq!(
        report.committed.background_terminals,
        [] as [rustx::runtime::ToolExecutionId; 0]
    );
    assert_eq!(
        report.committed.subagent_terminals,
        [] as [rustx::runtime::identity::SubagentId; 0]
    );

    assert!(matches!(
        store.append_interaction_audit(settled(&id, InteractionSettlement::Approved)),
        Err(StoreError::TerminalViolation(_))
    ));
    assert!(matches!(
        store.append_interaction_audit(requested(&id, approval_subject())),
        Err(StoreError::TerminalViolation(_))
    ));

    let fresh_generation = Generation::next("attempt-2", "1", "call-post-restart");
    let fresh = super::audit_id(&fresh_generation.attempt, 1);
    assert_ne!(fresh, id);
    assert!(
        matches!(
            store.append_interaction_audit(fresh_generation.requested(&fresh, approval_subject())),
            Err(StoreError::InvalidReference(_))
        ),
        "the new attempt cannot re-use the historical call as its own subject"
    );

    start_attempt(&store, &fresh_generation.attempt);
    commit_generation(&store, &fresh_generation);
    store
        .append_interaction_audit(
            fresh_generation.requested(&fresh, fresh_generation.approval_subject()),
        )
        .expect("a new attempt asks its own new question about its own new call");

    assert_eq!(
        interaction_facts(&store).len(),
        3,
        "the historical pair is untouched and the new request is additive"
    );
    assert!(
        !has_tool_start(&store),
        "nothing about the new approval executed the historical call"
    );
}

#[test]
fn an_unanswered_interaction_is_evidence_and_is_never_resurrected() {
    let durable = Durable::new();
    let id = interaction_id();
    {
        let store = durable.open();
        commit_turn_up_to_the_policy_boundary(&store);
        store
            .append_interaction_audit(requested(&id, questionnaire_subject()))
            .expect("requested");
    }

    let (store, report) = recover_reopened(&durable);
    let facts = interaction_facts(&store);
    assert!(
        matches!(
            facts.as_slice(),
            [RuntimeEvent::InteractionRequested {
                subject: InteractionSubject::Questionnaire { .. },
                ..
            }]
        ),
        "recovery invented no settlement for the unanswered prompt, got {facts:?}"
    );
    assert_eq!(
        report.before.task.as_ref().unwrap().attempt,
        Some(attempt())
    );
    assert!(store.open_work().unwrap().task.is_none());
    assert!(!has_tool_start(&store));

    store
        .append_interaction_audit(settled(
            &id,
            InteractionSettlement::Cancelled {
                reason: CancellationReason::RuntimeShutdown,
            },
        ))
        .expect("an explicit live settlement is still possible");
    let (_, second) = recover_reopened(&durable);
    assert!(second.committed.is_empty());
}

#[test]
fn the_approval_subject_pins_the_exact_canonical_arguments() {
    let store = policy_boundary_store();
    let id = interaction_id();
    store
        .append_interaction_audit(requested(&id, approval_subject()))
        .expect("requested");

    let RuntimeEvent::InteractionRequested {
        subject:
            InteractionSubject::Approval {
                arguments_digest,
                invocation_id:
                    rustx_transcript::tools::types::ToolInvocationId::Agent {
                        call_id: subject_call,
                    },
                ..
            },
        ..
    } = interaction_facts(&store)
        .into_iter()
        .next()
        .expect("one requested fact")
    else {
        panic!("the approval subject is an approval");
    };
    assert_eq!(subject_call, call_id());

    let arguments = canonical_call_arguments(&store);
    assert_eq!(arguments, canonical_arguments());
    assert_eq!(
        arguments_digest,
        interaction_arguments_digest(&arguments),
        "the committed digest is the digest of the canonical ToolCall arguments"
    );

    let second = super::audit_id(&attempt(), 2);
    let InteractionSubject::Approval {
        invocation_id: rustx_transcript::tools::types::ToolInvocationId::Agent { call_id: c },
        tool_id: t,
        tool_name: n,
        reason: r,
        ..
    } = approval_subject()
    else {
        unreachable!()
    };
    assert!(
        matches!(
            store.append_interaction_audit(requested(
                &second,
                InteractionSubject::Approval {
                    invocation_id: rustx_transcript::tools::types::ToolInvocationId::Agent {
                        call_id: c
                    },
                    tool_id: t,
                    tool_name: n,
                    arguments_digest: interaction_arguments_digest(
                        &serde_json::json!({"path": "other.md", "limit": 20}),
                    ),
                    reason: r,
                },
            )),
            Err(StoreError::InvalidReference(_))
        ),
        "a digest that pins arguments the canonical ToolCall never carried is refused"
    );
}

#[test]
fn programmatic_approval_requires_the_canonical_parent_occurrence() {
    use rustx_transcript::message::types::{ContentBlockIndex, ToolCallOccurrenceRef};
    use rustx_transcript::tools::types::ToolInvocationId;

    let store = policy_boundary_store();
    let generation = Generation::first();
    let parent =
        |index| ToolCallOccurrenceRef::new(generation.message_id(), ContentBlockIndex::new(index));
    let subject = |attempt_id, parent| InteractionSubject::Approval {
        invocation_id: ToolInvocationId::Programmatic {
            attempt_id,
            parent,
            child_sequence: 1,
        },
        tool_id: ToolId::new("mcp-example-lookup"),
        tool_name: "lookup".into(),
        arguments_digest: interaction_arguments_digest(&serde_json::json!({"query":"example"})),
        reason: "exact programmatic child".into(),
    };
    assert!(matches!(
        store.append_interaction_audit(requested(&interaction_id(), subject(attempt(), parent(1)))),
        Err(StoreError::InvalidReference(_))
    ));
    assert!(matches!(
        store.append_interaction_audit(requested(
            &interaction_id(),
            subject(AttemptId::new("other"), parent(0))
        )),
        Err(StoreError::InvalidReference(_))
    ));
    let valid = subject(attempt(), parent(0));
    store
        .append_interaction_audit(requested(&interaction_id(), valid.clone()))
        .unwrap();
    assert!(matches!(
        store.append_interaction_audit(requested(&super::audit_id(&attempt(), 2), valid)),
        Err(StoreError::InvalidReference(_))
    ));
}

#[test]
fn workflow_approval_pins_prepared_native_identity_without_a_canonical_leaf_call() {
    use rustx_transcript::runtime::workflow::{
        WorkflowBlockInstance, WorkflowDefinitionPath, WorkflowId, WorkflowNodeInstance,
        WorkflowRunId,
    };
    use rustx_transcript::tools::types::ToolInvocationId;
    let store = policy_boundary_store();
    let invocation_id = ToolInvocationId::Workflow {
        node: Box::new(WorkflowNodeInstance {
            block: WorkflowBlockInstance {
                run: WorkflowRunId {
                    conversation_id: conversation_id(),
                    origin: (attempt()).into(),
                    invocation: 0,
                },
                definition: WorkflowDefinitionPath {
                    workflow_id: WorkflowId::parse("check").unwrap(),
                    blocks: Vec::new(),
                },
                invocations: Vec::new(),
            },
            node: "leaf".into(),
            visit: 0,
        }),
        retry: 0,
    };
    let subject = InteractionSubject::Approval {
        invocation_id: invocation_id.clone(),
        tool_id: ToolId::new("inactive-check"),
        tool_name: "check".into(),
        arguments_digest: interaction_arguments_digest(&serde_json::json!({"prepared":true})),
        reason: "exact invocation".into(),
    };
    store
        .append_interaction_audit(requested(&interaction_id(), subject.clone()))
        .unwrap();
    for mutation in 0..3 {
        let mut changed = subject.clone();
        if let InteractionSubject::Approval {
            arguments_digest,
            tool_id,
            ..
        } = &mut changed
        {
            if mutation == 1 {
                *arguments_digest =
                    interaction_arguments_digest(&serde_json::json!({"prepared":false}));
            }
            if mutation == 2 {
                *tool_id = ToolId::new("different-tool");
            }
        }
        assert!(
            store
                .append_interaction_audit(requested(
                    &super::audit_id(&attempt(), 10 + mutation),
                    changed,
                ))
                .is_err(),
            "one invocation cannot acquire a replacement approval subject"
        );
    }
    let mut next_visit = subject;
    if let InteractionSubject::Approval {
        invocation_id: ToolInvocationId::Workflow { node, .. },
        ..
    } = &mut next_visit
    {
        node.visit += 1;
    }
    assert!(
        store
            .append_interaction_audit(requested(&interaction_id(), next_visit.clone()))
            .is_err()
    );
    store
        .append_interaction_audit(requested(&super::audit_id(&attempt(), 20), next_visit))
        .unwrap();
}

fn canonical_call_arguments(store: &Session) -> serde_json::Value {
    store
        .load_canonical()
        .expect("canonical")
        .into_iter()
        .find_map(|message| match message {
            MessageBlock::Assistant(assistant) => {
                assistant.content.into_iter().find_map(|block| match block {
                    AssistantContentBlock::ToolCall(call) if call.id == call_id() => {
                        Some(call.arguments)
                    }
                    _ => None,
                })
            }
            _ => None,
        })
        .expect("the canonical Assistant proposed the approved call")
}

#[test]
fn an_approval_subject_must_match_the_canonical_tool_call_it_references() {
    let store = policy_boundary_store();
    let digest = interaction_arguments_digest(&canonical_arguments());

    let missing = InteractionSubject::Approval {
        invocation_id: rustx_transcript::tools::types::ToolInvocationId::Agent {
            call_id: ToolCallId::new("call-that-was-never-proposed"),
        },
        tool_id: ToolId::new("tool-alpha"),
        tool_name: "alpha".to_owned(),
        arguments_digest: digest.clone(),
        reason: "the policy asked".to_owned(),
    };
    assert!(
        matches!(
            store.append_interaction_audit(requested(&super::audit_id(&attempt(), 1), missing)),
            Err(StoreError::InvalidReference(_))
        ),
        "an approval for a call no canonical Assistant proposed is refused"
    );

    let wrong_tool_id = InteractionSubject::Approval {
        invocation_id: rustx_transcript::tools::types::ToolInvocationId::Agent {
            call_id: call_id(),
        },
        tool_id: ToolId::new("tool-beta"),
        tool_name: "alpha".to_owned(),
        arguments_digest: digest.clone(),
        reason: "the policy asked".to_owned(),
    };
    assert!(
        matches!(
            store.append_interaction_audit(requested(
                &super::audit_id(&attempt(), 2),
                wrong_tool_id
            )),
            Err(StoreError::InvalidReference(_))
        ),
        "an approval naming a tool id the canonical ToolCall did not freeze is refused"
    );

    let wrong_tool_name = InteractionSubject::Approval {
        invocation_id: rustx_transcript::tools::types::ToolInvocationId::Agent {
            call_id: call_id(),
        },
        tool_id: ToolId::new("tool-alpha"),
        tool_name: "beta".to_owned(),
        arguments_digest: digest,
        reason: "the policy asked".to_owned(),
    };
    assert!(
        matches!(
            store.append_interaction_audit(requested(
                &super::audit_id(&attempt(), 3),
                wrong_tool_name
            )),
            Err(StoreError::InvalidReference(_))
        ),
        "an approval naming a tool name the canonical ToolCall did not freeze is refused"
    );

    store
        .append_interaction_audit(requested(
            &super::audit_id(&attempt(), 4),
            approval_subject(),
        ))
        .expect("a subject that exactly matches the canonical ToolCall commits");
}

#[derive(Debug, PartialEq)]
struct DurableFingerprint {
    events: Vec<RuntimeEvent>,
    canonical: Vec<MessageBlock>,
    surface_revision: rustx_session::working_set::SurfaceRevision,
}

fn fingerprint(store: &Session) -> DurableFingerprint {
    DurableFingerprint {
        events: journal(store),
        canonical: store.load_canonical().expect("canonical"),
        surface_revision: store.load_head().expect("head").revision,
    }
}

#[test]
fn an_approval_cannot_reference_a_canonical_tool_call_from_another_turn() {
    let first = Generation::first();
    let second = Generation::next("attempt-1", "2", "call-second-turn");
    let store = two_generations(&Generation::first(), &second);

    let before = fingerprint(&store);
    let id = super::audit_id(&second.attempt, 1);
    let error = store
        .append_interaction_audit(second.requested(&id, first.approval_subject()))
        .expect_err("turn 2 cannot approve turn 1's canonical ToolCall");
    assert!(
        matches!(error, StoreError::InvalidReference(_)),
        "a cross-turn approval is a typed reference violation, got {error:?}"
    );
    assert_eq!(
        fingerprint(&store),
        before,
        "the refused append wrote no event, no canonical message, and no Surface revision"
    );

    store
        .append_interaction_audit(second.requested(&id, second.approval_subject()))
        .expect("the same identity commits for its own generation's call");
    store
        .append_interaction_audit(second.settled(&id, InteractionSettlement::Approved))
        .expect("and settles exactly once");
}

#[test]
fn an_approval_cannot_reference_a_canonical_tool_call_from_another_attempt() {
    let first = Generation::first();
    let second = Generation::next("attempt-2", "1", "call-second-attempt");
    let store = two_generations(&Generation::first(), &second);

    assert!(
        store
            .load_canonical()
            .expect("canonical")
            .iter()
            .any(|message| matches!(
                message,
                MessageBlock::Assistant(assistant)
                    if assistant.content.iter().any(|block| matches!(
                        block,
                        AssistantContentBlock::ToolCall(call) if call.id == first.call.id
                    ))
            )),
        "the cross-attempt call really is present in active canonical history"
    );

    let before = fingerprint(&store);
    let id = super::audit_id(&second.attempt, 1);
    let error = store
        .append_interaction_audit(second.requested(&id, first.approval_subject()))
        .expect_err("attempt 2 cannot approve attempt 1's canonical ToolCall");
    assert!(
        matches!(error, StoreError::InvalidReference(_)),
        "a cross-attempt approval is a typed reference violation, got {error:?}"
    );
    assert_eq!(
        fingerprint(&store),
        before,
        "every durable authority is unchanged by the refusal"
    );
}

#[test]
fn an_approval_commits_in_the_exact_generation_that_proposed_its_call() {
    let second = Generation::next("attempt-1", "2", "call-second-turn");
    let store = two_generations(&Generation::first(), &second);

    for generation in [Generation::first(), second] {
        let id = super::audit_id(
            &generation.attempt,
            generation.turn.as_str().parse().expect("numeric turn"),
        );
        store
            .append_interaction_audit(generation.requested(&id, generation.approval_subject()))
            .expect("the owning generation approves its own call");
        store
            .append_interaction_audit(generation.settled(&id, InteractionSettlement::Approved))
            .expect("and settles exactly once");

        let InteractionSubject::Approval {
            invocation_id:
                rustx_transcript::tools::types::ToolInvocationId::Agent {
                    call_id: subject_call,
                },
            tool_id: subject_tool,
            tool_name: subject_name,
            arguments_digest,
            ..
        } = generation.approval_subject()
        else {
            panic!("the approval subject is an approval");
        };
        assert_eq!(subject_call, generation.call.id);
        assert_eq!(subject_tool, generation.call.tool_id);
        assert_eq!(subject_name, generation.call.name);
        assert_eq!(
            arguments_digest,
            interaction_arguments_digest(&generation.call.arguments)
        );
    }

    assert!(
        !has_tool_start(&store),
        "an approval audit is never an execution authorization"
    );
}

#[test]
fn interaction_audit_payload_bounds_are_durable_invariants() {
    let store = policy_boundary_store();
    let mut ordinal = 0;
    let mut refused = |subject: InteractionSubject, what: &str| {
        ordinal += 1;
        let id = super::audit_id(&attempt(), ordinal);
        assert!(
            matches!(
                store.append_interaction_audit(requested(&id, subject)),
                Err(StoreError::InvalidReference(_))
            ),
            "the durable authority must refuse {what}"
        );
    };

    let mut oversized_question = questionnaire_specification();
    oversized_question.questions[0].question = "p".repeat(MAX_QUESTION_TEXT_CHARS + 1);
    refused(
        questionnaire_subject_of(oversized_question),
        "oversized question text",
    );
    let mut oversized_count = questionnaire_specification();
    oversized_count.questions = (0..=MAX_QUESTIONNAIRE_QUESTIONS)
        .map(|index| QuestionSpecification {
            id: None,
            question: format!("Question {index}"),
            header: format!("Q{index}"),
            answer: AnswerSpecification::SingleChoice(SingleChoiceSpecification {
                external_url: None,
                options: vec![option("A", "A"), option("B", "B")],
                allow_custom: true,
            }),
        })
        .collect();
    refused(
        questionnaire_subject_of(oversized_count),
        "oversized question count",
    );
    let mut oversized_label = questionnaire_specification();
    questionnaire_options(&mut oversized_label)[0].label = "c".repeat(MAX_OPTION_LABEL_CHARS + 1);
    refused(
        questionnaire_subject_of(oversized_label),
        "oversized option label",
    );
    let mut duplicate_labels = questionnaire_specification();
    questionnaire_options(&mut duplicate_labels)[1].label = "staging".to_owned();
    refused(
        questionnaire_subject_of(duplicate_labels),
        "duplicate option labels",
    );
    let mut too_few_options = questionnaire_specification();
    questionnaire_options(&mut too_few_options).clear();
    refused(
        questionnaire_subject_of(too_few_options),
        "an empty authored option list",
    );
    let mut reserved_label = questionnaire_specification();
    questionnaire_options(&mut reserved_label)[0].label = "Type something.".to_owned();
    refused(
        questionnaire_subject_of(reserved_label),
        "a client-reserved option label",
    );
    let mut anonymous_requester = questionnaire_subject();
    if let InteractionSubject::Questionnaire { requester, .. } = &mut anonymous_requester {
        requester.tool_name = String::new();
    }
    refused(anonymous_requester, "an unnamed interaction requester");
    refused(
        InteractionSubject::Approval {
            invocation_id: rustx_transcript::tools::types::ToolInvocationId::Agent {
                call_id: call_id(),
            },
            tool_id: ToolId::new("tool-alpha"),
            tool_name: "alpha".to_owned(),
            arguments_digest: "not-a-sha-256-digest".to_owned(),
            reason: "the policy asked".to_owned(),
        },
        "a malformed arguments digest",
    );
    refused(
        InteractionSubject::Approval {
            invocation_id: rustx_transcript::tools::types::ToolInvocationId::Agent {
                call_id: call_id(),
            },
            tool_id: ToolId::new("tool-alpha"),
            tool_name: "alpha".to_owned(),
            arguments_digest: interaction_arguments_digest(&canonical_arguments()).to_uppercase(),
            reason: "the policy asked".to_owned(),
        },
        "an uppercase-hex digest, which is not the canonical representation",
    );
    refused(
        InteractionSubject::Approval {
            invocation_id: rustx_transcript::tools::types::ToolInvocationId::Agent {
                call_id: call_id(),
            },
            tool_id: ToolId::new("tool-alpha"),
            tool_name: "alpha".to_owned(),
            arguments_digest: interaction_arguments_digest(&canonical_arguments()),
            reason: "r".repeat(MAX_APPROVAL_REQUEST_REASON_CHARS + 1),
        },
        "an oversized approval request reason",
    );
}

#[test]
fn a_questionnaire_settlement_must_satisfy_the_exact_requested_facts() {
    let store = policy_boundary_store();

    let choices_only = super::audit_id(&attempt(), 1);
    store
        .append_interaction_audit(requested(&choices_only, questionnaire_subject()))
        .expect("requested");
    assert!(
        matches!(
            store.append_interaction_audit(settled(&choices_only, submitted_option(7),)),
            Err(StoreError::InvalidReference(_))
        ),
        "an option the requested questionnaire never offered is refused"
    );
    assert!(
        store
            .append_interaction_audit(settled(
                &choices_only,
                InteractionSettlement::QuestionnaireSubmitted {
                    submission: QuestionnaireSubmission {
                        answers: vec![QuestionnaireAnswerEntry {
                            question_index: 0,
                            answer: QuestionnaireAnswer::Custom(CustomAnswer {
                                answer: "canary".to_owned(),
                            }),
                        }],
                    },
                },
            ))
            .is_ok(),
        "custom answers are always available at runtime"
    );

    let multi = super::audit_id(&attempt(), 2);
    let mut multi_spec = questionnaire_specification();
    multi_spec.questions[0].answer = AnswerSpecification::MultiChoice(MultiChoiceSpecification {
        options: questionnaire_options(&mut questionnaire_specification()).clone(),
        min_selected: 1,
        max_selected: 2,
        allow_custom: true,
    });
    let multi_subject = questionnaire_subject_of(multi_spec);
    store
        .append_interaction_audit(requested(&multi, multi_subject))
        .expect("requested");
    assert!(
        matches!(
            store.append_interaction_audit(settled(
                &multi,
                InteractionSettlement::QuestionnaireSubmitted {
                    submission: QuestionnaireSubmission {
                        answers: vec![QuestionnaireAnswerEntry {
                            question_index: 0,
                            answer: QuestionnaireAnswer::Options(OptionsAnswer {
                                option_indices: vec![0, 0],
                            }),
                        }],
                    },
                },
            )),
            Err(StoreError::InvalidReference(_))
        ),
        "duplicated multi-selection is refused"
    );

    let declined = super::audit_id(&attempt(), 3);
    store
        .append_interaction_audit(requested(&declined, questionnaire_subject()))
        .expect("requested");
    store
        .append_interaction_audit(settled(
            &declined,
            InteractionSettlement::QuestionnaireDeclined,
        ))
        .expect("decline is a distinct terminal settlement");
}

#[test]
fn a_settlement_is_pinned_to_the_exact_attempt_and_turn_of_its_request() {
    let store = policy_boundary_store();

    let id = super::audit_id(&attempt(), 1);
    store
        .append_interaction_audit(requested(&id, approval_subject()))
        .expect("requested under attempt-1 / turn 1");
    assert!(
        matches!(
            store.append_interaction_audit(RuntimeEventEnvelope {
                turn_id: Some(TurnId::new("2")),
                ..settled(&id, InteractionSettlement::Approved)
            }),
            Err(StoreError::InvalidReference(_))
        ),
        "a settlement under a later turn of the same attempt is not the pinned pair"
    );
    assert!(
        matches!(
            store.append_interaction_audit(RuntimeEventEnvelope {
                attempt_id: Some(AttemptId::new("attempt-2")),
                ..settled(&id, InteractionSettlement::Approved)
            }),
            Err(StoreError::InvalidReference(_))
        ),
        "a settlement under a foreign attempt is not the pinned pair"
    );
    assert!(
        matches!(
            store.append_interaction_audit(RuntimeEventEnvelope {
                turn_id: None,
                ..settled(&id, InteractionSettlement::Approved)
            }),
            Err(StoreError::InvalidReference(_))
        ),
        "an audit fact with no turn cannot be pinned to its pair at all"
    );

    store
        .append_interaction_audit(settled(&id, InteractionSettlement::Approved))
        .expect("the settlement pinned to the requested envelope commits");
}

#[test]
fn settlements_retain_the_exact_decision_by_value() {
    let store = policy_boundary_store();

    let denied = super::audit_id(&attempt(), 1);
    store
        .append_interaction_audit(requested(&denied, approval_subject()))
        .expect("requested");
    store
        .append_interaction_audit(settled(
            &denied,
            InteractionSettlement::Denied {
                reason: "the operator refused".to_owned(),
            },
        ))
        .expect("denied");

    let answered = super::audit_id(&attempt(), 2);
    store
        .append_interaction_audit(requested(&answered, questionnaire_subject()))
        .expect("requested");
    store
        .append_interaction_audit(settled(&answered, submitted_option(0)))
        .expect("questionnaire submitted");

    let facts = interaction_facts(&store);
    assert!(matches!(
        &facts[1],
        RuntimeEvent::InteractionSettled {
            settlement: InteractionSettlement::Denied { reason },
            ..
        } if reason == "the operator refused"
    ));
    assert!(matches!(
        &facts[3],
        RuntimeEvent::InteractionSettled {
            settlement: InteractionSettlement::QuestionnaireSubmitted { submission },
            ..
        } if matches!(
            &submission.answers[0].answer,
            QuestionnaireAnswer::Option(OptionAnswer { option_index })
                if *option_index == 0
        )
    ));

    assert_eq!(
        serde_json::to_value(ApprovalDecision::Allow).expect("serialize"),
        serde_json::json!({"type": "allow"})
    );
}

#[test]
fn review_audit_validates_exact_instance_and_remains_inert_across_reopen() {
    for answered in [false, true] {
        let durable = Durable::new();
        let id = interaction_id();
        let store = durable.open();
        commit_turn_up_to_the_policy_boundary(&store);
        let request: rustx_events::runtime::interaction::InteractionRequest =
            serde_json::from_str(include_str!("../fixtures/session-view/review-v21.json")).unwrap();
        let rustx_events::runtime::interaction::InteractionKind::Review { mut review, .. } =
            request.kind
        else {
            panic!("Review")
        };
        review.instance.block.run.conversation_id = ConversationId::new(CONVERSATION);
        review.instance.block.run.origin = attempt().into();
        let response = review.choose(0);
        store
            .append_interaction_audit(requested(&id, InteractionSubject::Review { review }))
            .unwrap();
        let mut stale = response.clone();
        stale.instance.visit += 1;
        assert!(
            store
                .append_interaction_audit(settled(
                    &id,
                    InteractionSettlement::Reviewed { response: stale }
                ))
                .is_err()
        );
        assert!(
            store
                .append_interaction_audit(settled(&id, InteractionSettlement::Approved))
                .is_err()
        );
        if answered {
            store
                .append_interaction_audit(settled(
                    &id,
                    InteractionSettlement::Reviewed { response },
                ))
                .unwrap();
        }
        let before = interaction_facts(&store);
        drop(store);
        let (store, _) = recover_reopened(&durable);
        assert_eq!(interaction_facts(&store), before);
        assert!(!has_tool_start(&store));
    }
}

#[test]
fn transcript_tool_occurrences_do_not_alias_across_attempts_and_reopen() {
    use rustx_session::TranscriptItem;
    use rustx_transcript::message::types::ToolMessageBlock;
    use rustx_transcript::tools::types::{ToolExecutionResult, ToolExecutionStatus};
    for reverse in [false, true] {
        let durable = Durable::new();
        let store = durable.open();
        store.initialize(&[]).unwrap();
        let mut older = Generation::next("attempt-A", "1", "call-1");
        older.call.tool_id = ToolId::new("tool-bash");
        let mut newer = Generation::next("attempt-B", "1", "call-1");
        newer.call.tool_id = older.call.tool_id.clone();
        for generation in [&older, &newer] {
            append_proposal(&store, generation);
        }
        let facts = store.read_events(None, 4).unwrap().events;
        assert_eq!(facts[0].attempt_id.as_ref(), Some(&older.attempt));
        assert_eq!(facts[1].attempt_id.as_ref(), Some(&newer.attempt));
        let page_b = store.load_transcript_page(None, 1).unwrap();
        let cursor_b = page_b.entries[0].cursor;
        assert_eq!(
            page_b.entries[0].tool_calls[0].message_id,
            newer.message_id()
        );
        let commit_result = |generation: &Generation, text: &str| {
            let id = MessageId::new(format!("{}-result", generation.attempt));
            let result = ToolExecutionResult {
                todo_effects: Vec::new(),
                deliveries: Vec::new(),
                status: ToolExecutionStatus::Success,
                content: vec![rustx_transcript::tools::types::ToolResultContent::Text(
                    rustx_transcript::message::content::TextBlock { text: text.into() },
                )],
                duration_ms: 1,
                exit_code: None,
                artifacts: Vec::new(),
                truncation: None,
                workflow: None,
                managed_output: None,
            };
            store
                .append_canonical_with_event(
                    &MessageBlock::Tool(ToolMessageBlock {
                        occurrence: rustx_transcript::message::types::ToolCallOccurrenceRef::new(
                            generation.message_id(),
                            rustx_transcript::message::types::ContentBlockIndex::new(0),
                        ),
                        id: id.clone(),
                        tool_call_id: generation.call.id.clone(),
                        tool_id: generation.call.tool_id.clone(),
                        result: result.into(),
                    }),
                    generation.envelope(
                        &format!("{id}-committed"),
                        RuntimeEvent::ToolMessageCommitted {
                            message_id: id,
                            tool_call_id: generation.call.id.clone(),
                        },
                    ),
                )
                .unwrap();
        };
        let assert_entry = |entry: &rustx_session::TranscriptEntry,
                            owner: &Generation,
                            expected: Option<&str>| {
            assert!(
                matches!(&entry.item, TranscriptItem::Message { message: MessageBlock::Assistant(assistant) } if assistant.id == owner.message_id())
            );
            assert_eq!(entry.tool_calls.len(), 1);
            let tool = &entry.tool_calls[0];
            assert_eq!(tool.message_id, owner.message_id());
            assert_eq!(tool.block_index, ContentBlockIndex::new(0));
            assert_eq!(tool.call.id.as_str(), "call-1");
            match expected {
                None => assert!(
                    tool.result.is_none(),
                    "another Attempt cannot settle this occurrence"
                ),
                Some(text) => assert!(serde_json::to_string(&tool.result).unwrap().contains(text)),
            }
        };
        if reverse {
            commit_result(&newer, "new-result");
        } else {
            commit_result(&older, "old-result");
        }
        let tail = store.load_transcript_page(None, 1).unwrap();
        let b = store.load_transcript_page(tail.next_cursor, 1).unwrap();
        assert_entry(&b.entries[0], &newer, reverse.then_some("new-result"));
        let a = store.load_transcript_page(Some(cursor_b), 1).unwrap();
        assert_entry(&a.entries[0], &older, (!reverse).then_some("old-result"));
        if reverse {
            commit_result(&older, "old-result");
        } else {
            commit_result(&newer, "new-result");
        }
        drop(store);
        let reopened = durable.open();
        let tail = reopened.load_transcript_page(None, 2).unwrap();
        let b = reopened.load_transcript_page(tail.next_cursor, 1).unwrap();
        let a = reopened.load_transcript_page(Some(cursor_b), 1).unwrap();
        assert_entry(&a.entries[0], &older, Some("old-result"));
        assert_entry(&b.entries[0], &newer, Some("new-result"));
        assert!(
            !serde_json::to_string(&b.entries[0])
                .unwrap()
                .contains("old-result")
        );
        assert!(
            !serde_json::to_string(&a.entries[0])
                .unwrap()
                .contains("new-result")
        );
    }
}
