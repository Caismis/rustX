//! End-to-end scripted checks for summary retrieval cues and provenance validation.

use std::sync::Arc;

use rustx::capabilities::selection::SourceExposure;
use rustx::context::checkpoint::{
    CheckpointCandidate, CheckpointItem, CheckpointItems, CheckpointMessage,
};
use rustx::context::compaction::{CompactionAttribution, execute_compaction};
use rustx::context::{
    CompactionBudgets, CompactionConstraints, ContextConfig, ContextEngine, ContextRuntime,
    ContextSummarizer, DefaultTokenEstimator, ModelBackedSummarizer,
};
use rustx::conversation::ConversationState;
use rustx::durable::{CanonicalStore, JournalStore, ProjectionStore, SqliteConversationStore};
use rustx::message::content::TextBlock;
use rustx::message::types::{
    ContentBlockIndex, InboundKind, MessageBlock, UserContentBlock, UserMessageBlock, UserSource,
};
use rustx::model::event::ModelEvent;
use rustx::model::finish::ModelFinishReason;
use rustx::model::projected::{
    CanonicalMessageRef, DerivedModelMessage, ProjectedMessage, ProjectedUserKind,
    SemanticTransformation,
};
use rustx::runtime::CancellationSignal;
use rustx::runtime::identity::{CheckpointId, CompactionOperationId, ConversationId, MessageId};

use super::super::support;
use support::fake::{FakeStep, fake_model};

fn conversation() -> ConversationId {
    ConversationId::new("conv_019a0000-0000-7000-8000-000000000763")
}

fn foreign_conversation() -> ConversationId {
    ConversationId::new("conv_019a0000-0000-7000-8000-000000000999")
}

fn user_message(id: &str, text: &str) -> MessageBlock {
    MessageBlock::User(UserMessageBlock {
        id: MessageId::new(id),
        content: vec![UserContentBlock::Text(TextBlock {
            text: text.to_owned(),
        })],
        source: UserSource::Human,
        kind: InboundKind::Message,
        timestamp: None,
    })
}

fn summary_turn(payload: &serde_json::Value) -> Vec<FakeStep> {
    vec![
        FakeStep::Emit(ModelEvent::Started),
        FakeStep::Emit(ModelEvent::TextDelta {
            block_index: ContentBlockIndex::new(0),
            text: payload.to_string(),
        }),
        FakeStep::Emit(ModelEvent::Completed {
            finish_reason: ModelFinishReason::Stop,
            usage: None,
        }),
    ]
}

fn summary_json(goal: &str, cues: &serde_json::Value) -> serde_json::Value {
    serde_json::json!({
        "goal": goal,
        "constraints_and_preferences": [],
        "progress": {"done": ["cargo test --lib context::"], "in_progress": [], "blocked": []},
        "key_decisions": ["Rejected unbounded id lookup"],
        "next_steps": ["Continue"],
        "critical_context": ["src/context/summary_content.rs"],
        "retrieval_cues": cues
    })
}

fn runtime_with_summary_model(
    store: &Arc<SqliteConversationStore>,
    scripts: Vec<Vec<FakeStep>>,
    engine: ContextEngine,
    budgets: CompactionBudgets,
    history_guidance: SourceExposure,
) -> (ContextRuntime, Arc<support::fake::FakeModel>) {
    let model = fake_model(scripts);
    let clock = Arc::new(rustx::runtime::SystemMonotonicClock::new());
    let invocation =
        support::attempt_model_with_window(model.clone(), "fake-summary", 10_000_000, 1024)
            .summary_invocation()
            .clone();
    let summarizer = Arc::new(ModelBackedSummarizer::new(
        invocation,
        rustx::model::ModelTimeoutPolicy::default(),
        clock.clone(),
    ));
    let executor = crate::runtime::auxiliary::executor::AuxiliaryExecutor::for_test(
        store.clone(),
        clock.clone(),
    )
    .expect("auxiliary executor");
    summarizer.bind_backend(Arc::new(executor), 0);
    let mut context = ContextRuntime::with_scripted_summarizer(engine, summarizer, None, budgets);
    context.monotonic_clock = clock;
    context.native_system.history_guidance = history_guidance;
    (context, model)
}

fn request_prompt_text(request: &rustx::model::ModelRequest) -> String {
    let mut out = String::new();
    for message in &request.messages {
        if let rustx::model::projected::ModelMessageView::User(content) = message.view() {
            for block in content {
                if let UserContentBlock::Text(text) = block {
                    out.push_str(&text.text);
                }
            }
        }
    }
    out
}

fn head_summary_text(store: &SqliteConversationStore) -> String {
    let projected = store.projected_history().expect("projected history");
    let rustx::model::ModelInputMessage::Derived(summary) = &projected.messages[0] else {
        panic!("expected derived summary at head");
    };
    let ProjectedMessage::User { content, .. } = &summary.message else {
        panic!("expected user projected summary");
    };
    let UserContentBlock::Text(text) = &content[0] else {
        panic!("expected summary text block");
    };
    text.text.clone()
}

fn state_from_store(store: &SqliteConversationStore) -> ConversationState {
    let current = store.projected_history().expect("projected history");
    ConversationState::from_projected_head(
        current.messages,
        rustx::conversation::SurfaceRevision::new(current.cut.ledger.0),
        current.cut.activation.0,
    )
    .expect("hot state from store")
}

#[tokio::test]
async fn multi_chunk_compaction_carries_validated_refs_and_seals_coverage() {
    let store = Arc::new(SqliteConversationStore::in_memory(conversation()).unwrap());
    let history = vec![
        user_message("canon-alpha", &"alpha detail ".repeat(80)),
        user_message("canon-beta", &"beta detail ".repeat(80)),
        user_message("recent", "keep me"),
    ];
    store.initialize(&history).unwrap();
    let mut state = state_from_store(&store);

    let chunk_1 = summary_json(
        "chunk one",
        &serde_json::json!([
            {
                "topic": "Alpha detail",
                "keywords": ["alpha", "detail"],
                "message_refs": ["#1", "#999", "#0", "canon", "foreign-msg-77"]
            }
        ]),
    );
    let chunk_2 = summary_json(
        "chunk two",
        &serde_json::json!([
            {
                "topic": "Carried alpha",
                "keywords": ["alpha"],
                "message_refs": ["canon-alpha", "foreign-msg-77"]
            },
            {
                "topic": "Beta detail",
                "keywords": ["beta"],
                "message_refs": ["#2", "#999"]
            },
            {
                "topic": "Unusable dropped cue",
                "keywords": [],
                "message_refs": ["#999", "not-a-ref"]
            }
        ]),
    );
    // Force exactly two chunks: one canonical message fits per summary call, never both.
    let engine = ContextEngine::new(
        ContextConfig {
            context_window_tokens: 10_000,
            reserve_tokens: 0,
            keep_recent_tokens: 1,
        },
        Arc::new(rustx::context::ClosureTokenEstimator::new(
            |messages, _, _| {
                let text: String = messages
                    .iter()
                    .filter_map(|message| match message.view() {
                        rustx::model::projected::ModelMessageView::User(content) => Some(content),
                        _ => None,
                    })
                    .flatten()
                    .filter_map(|block| match block {
                        UserContentBlock::Text(text) => Some(text.text.as_str()),
                        _ => None,
                    })
                    .collect::<Vec<_>>()
                    .join("\n");
                let body = text
                    .split_once("<retired-conversation>")
                    .map_or(text.as_str(), |(_, rest)| rest);
                if body.contains("alpha detail") && body.contains("beta detail") {
                    10_000
                } else {
                    (text.len() as u64).div_ceil(16).min(1_000)
                }
            },
        )),
    )
    .unwrap();
    let budgets = CompactionBudgets::new(100, 1024, 1400);
    let (context, model) = runtime_with_summary_model(
        &store,
        vec![summary_turn(&chunk_1), summary_turn(&chunk_2)],
        engine,
        budgets,
        SourceExposure::Direct,
    );
    execute_compaction(
        &mut state,
        &context,
        &conversation(),
        store.as_ref(),
        &[],
        None,
        "",
        &CompactionConstraints::default(),
        &CancellationSignal::new(),
        CompactionAttribution::default(),
    )
    .await
    .expect("multi-chunk compaction succeeds");

    let requests = model.requests();
    assert_eq!(requests.len(), 2, "expected exactly two chunk calls");
    let first_prompt = request_prompt_text(&requests[0]);
    assert!(first_prompt.contains("[#1 User]: alpha detail"));
    let second_prompt = request_prompt_text(&requests[1]);
    assert!(second_prompt.contains("canon-alpha"));
    assert!(!second_prompt.contains("foreign-msg-77"));
    assert!(second_prompt.contains("[#2 User]: beta detail"));
    assert!(!second_prompt.contains("[#1 User]: alpha detail"));

    let summary_text = head_summary_text(&store);
    assert!(
        summary_text
            .contains("Use conversation_search and conversation_read to recover retired details.")
    );
    assert!(!summary_text.contains("tools.conversation_read"));
    assert!(summary_text.contains("canon-alpha"));
    assert!(summary_text.contains("canon-beta"));
    assert!(!summary_text.contains("foreign-msg-77"));
    assert!(!summary_text.contains("Unusable dropped cue"));
    assert!(
        store
            .projection_head()
            .unwrap()
            .unwrap()
            .candidate
            .prefix_coverage
            .is_some()
    );
}

#[tokio::test]
async fn two_compactions_verify_prior_refs_against_canonical_lineage() {
    let foreign_store = SqliteConversationStore::in_memory(foreign_conversation()).unwrap();
    foreign_store
        .initialize(&[user_message("foreign-msg-77", "secret foreign data")])
        .unwrap();

    let store = Arc::new(SqliteConversationStore::in_memory(conversation()).unwrap());
    let initial = vec![
        user_message("orig-1", &"first fact ".repeat(40)),
        user_message("orig-2", &"second fact ".repeat(40)),
        user_message("recent-1", "recent one"),
    ];
    store.initialize(&initial).unwrap();
    let mut state = state_from_store(&store);

    let first_engine = ContextEngine::new(
        ContextConfig {
            context_window_tokens: 10_000,
            reserve_tokens: 0,
            keep_recent_tokens: 10,
        },
        Arc::new(DefaultTokenEstimator),
    )
    .unwrap();
    let (context_1, model_1) = runtime_with_summary_model(
        &store,
        vec![summary_turn(&summary_json(
            "compaction one",
            &serde_json::json!([{
                "topic": "First fact",
                "keywords": ["first", "fact"],
                "message_refs": ["#1", "foreign-msg-77"]
            }]),
        ))],
        first_engine,
        CompactionBudgets::new(100, 1024, 50_000),
        SourceExposure::CodeMode,
    );
    execute_compaction(
        &mut state,
        &context_1,
        &conversation(),
        store.as_ref(),
        &[],
        None,
        "",
        &CompactionConstraints::default(),
        &CancellationSignal::new(),
        CompactionAttribution::default(),
    )
    .await
    .expect("first compaction succeeds");
    assert_eq!(model_1.requests().len(), 1);
    let summary_1 = head_summary_text(&store);
    assert!(summary_1.contains(
        "Use tools.conversation_search and tools.conversation_read via codemode to recover retired details."
    ));
    assert!(
        summary_1
            .lines()
            .any(|line| line.ends_with("| refs: orig-1"))
    );
    assert!(!summary_1.contains("foreign-msg-77"));

    // Append more messages before compaction 2 so compaction 2 retires summary_1 + orig-2 + orig-3.
    store
        .append_canonical(&user_message("orig-3", &"third fact ".repeat(40)))
        .unwrap();
    store
        .append_canonical(&user_message("recent-2", "recent two"))
        .unwrap();
    let mut state = state_from_store(&store);

    let second_engine = ContextEngine::new(
        ContextConfig {
            context_window_tokens: 10_000,
            reserve_tokens: 0,
            keep_recent_tokens: 10,
        },
        Arc::new(DefaultTokenEstimator),
    )
    .unwrap();
    let (context_2, model_2) = runtime_with_summary_model(
        &store,
        vec![summary_turn(&summary_json(
            "compaction two",
            &serde_json::json!([{
                "topic": "Preserved history",
                "keywords": ["first", "third"],
                "message_refs": ["orig-1", "#1", "foreign-msg-77", "fabricated-id"]
            }]),
        ))],
        second_engine,
        CompactionBudgets::new(100, 1024, 50_000),
        SourceExposure::Disabled,
    );
    execute_compaction(
        &mut state,
        &context_2,
        &conversation(),
        store.as_ref(),
        &[],
        None,
        "",
        &CompactionConstraints::default(),
        &CancellationSignal::new(),
        CompactionAttribution::default(),
    )
    .await
    .expect("second compaction succeeds");
    let second_prompt = request_prompt_text(&model_2.requests()[0]);
    assert!(second_prompt.contains("[Earlier summary]:"));
    assert!(!second_prompt.contains("[#1 Earlier summary]"));
    assert!(second_prompt.contains("[#1 User]:"));

    let summary_2 = head_summary_text(&store);
    assert!(summary_2.contains("orig-1"));
    assert!(summary_2.contains("recent-1") || summary_2.contains("orig-3"));
    assert!(!summary_2.contains("foreign-msg-77"));
    assert!(!summary_2.contains("fabricated-id"));
    assert!(!summary_2.contains("conversation_read"));
    assert!(!summary_2.contains("conversation_search"));
    assert!(
        store
            .projection_head()
            .unwrap()
            .unwrap()
            .candidate
            .prefix_coverage
            .is_some()
    );
}

#[tokio::test]
async fn poisoned_prior_summary_refs_are_filtered_and_zero_ref_compaction_succeeds() {
    let store = Arc::new(SqliteConversationStore::in_memory(conversation()).unwrap());
    let orig_1 = user_message("orig-1", &"canonical fact ".repeat(40));
    let recent_1 = user_message("recent-1", &"later fact ".repeat(40));
    store.initialize(&[orig_1.clone(), recent_1]).unwrap();
    let cut = store.compaction_resource_cut().unwrap();
    let derived = DerivedModelMessage {
        message: ProjectedMessage::User {
            content: vec![UserContentBlock::Text(TextBlock {
                text: "## Goal\n\n- prior\n\n## Retrieval Cues\n\n- Poisoned | keywords: x | refs: orig-1, foreign-msg-77, derived-summary-id, future-msg\n".to_owned(),
            })],
            source: UserSource::Runtime,
            kind: ProjectedUserKind::CompactionContext,
            timestamp: None,
        },
        sources: [CanonicalMessageRef::of(&conversation(), &orig_1)].into(),
        checkpoint_sources: [].into(),
        transformations: vec![SemanticTransformation::Summary],
    };
    let mut items = CheckpointItems::default();
    items
        .push(CheckpointItem {
            message: CheckpointMessage::Derived(Box::new(derived)),
            call_sources: Vec::new(),
            result_call: None,
        })
        .unwrap();
    let candidate = CheckpointCandidate {
        checkpoint_id: CheckpointId::new("cp-poisoned"),
        expected_head: None,
        read_cut: cut.clone(),
        base_frontier: rustx::context::resources::LedgerFrontier(1),
        prefix_coverage: None,
        items,
        summary_metadata: None,
        summary_generation: None,
    };
    let owner = store.projection_owner(None).unwrap();
    let cancellation = CancellationSignal::new();
    let grant = cancellation
        .authorize_compaction_commit(CompactionOperationId::new("seed-poisoned"))
        .unwrap();
    store
        .commit_projection(rustx::durable::projection::ProjectionCommitInput {
            code_mode: None,
            grant,
            operation_id: CompactionOperationId::new("seed-poisoned"),
            candidate,
            owner,
            prefix_proof: None,
            tokens_before: rustx::runtime::types::TokenMeasurement {
                input_tokens: 100,
                source: rustx::runtime::types::TokenMeasurementSource::Estimated,
            },
            estimated_tokens_after: 50,
            occupancy: None,
            direct: rustx::durable::DirectDeclarations::default(),
            turn_id: None,
            timestamp: chrono::Utc::now(),
        })
        .expect("seed poisoned checkpoint");

    let mut state = state_from_store(&store);
    let engine = ContextEngine::new(
        ContextConfig {
            context_window_tokens: 10_000,
            reserve_tokens: 0,
            keep_recent_tokens: 1,
        },
        Arc::new(DefaultTokenEstimator),
    )
    .unwrap();
    let (context, _) = runtime_with_summary_model(
        &store,
        vec![summary_turn(&summary_json(
            "filtered",
            &serde_json::json!([
                {
                    "topic": "Filtered refs",
                    "keywords": ["canonical"],
                    "message_refs": ["orig-1", "foreign-msg-77", "derived-summary-id", "future-msg"]
                }
            ]),
        ))],
        engine,
        CompactionBudgets::new(100, 1024, 50_000),
        SourceExposure::Disabled,
    );
    let attribution = CompactionAttribution::default();
    store
        .append_event(rustx::events::types::RuntimeEventEnvelope {
            tool_occurrence: None,
            observation: None,
            event_id: rustx::runtime::identity::EventId::new(""),
            sequence: 0,
            conversation_id: conversation(),
            attempt_id: None,
            turn_id: None,
            timestamp: chrono::Utc::now(),
            event: rustx::events::types::RuntimeEvent::CompactionStarted {
                operation_id: attribution.operation_id.clone(),
                mode: rustx::context::operation::CompactionMode::Blocking,
            },
        })
        .expect("record compaction start");
    let budget = context.compaction_budget(attribution.operation_id.clone());
    let cancellation = CancellationSignal::new();
    let operation = context
        .summarizer
        .operation(budget, cancellation.child())
        .expect("summary operation");
    let captured = crate::context::compaction::capture_compaction(
        &context,
        state.revision(),
        &conversation(),
        store.as_ref(),
        &[],
        None,
        "",
        &CompactionConstraints::default(),
        &cancellation,
        attribution,
        operation.as_ref(),
    )
    .await
    .expect("capture compaction before future append");
    // Append a canonical message after capture_compaction; ledger_cut clipping must reject it.
    store
        .append_canonical(&user_message("future-msg", "committed after capture"))
        .unwrap();
    let generated = crate::context::compaction::generate_compaction(
        captured,
        store.as_ref(),
        operation.as_ref(),
        &cancellation,
        &|_| Ok(()),
        &|| Ok(()),
    )
    .await
    .expect("compaction filters poisoned and post-cut refs");
    let owner = store.projection_owner(None).unwrap();
    crate::context::compaction::activate_blocking_generated(
        &mut state,
        store.as_ref(),
        operation.as_ref(),
        &cancellation,
        owner,
        generated,
    )
    .expect("commit filtered compaction");
    operation.close().await;
    let text = head_summary_text(&store);
    assert!(text.lines().any(|line| line.ends_with("| refs: orig-1")));
    assert!(!text.contains("foreign-msg-77"));
    assert!(!text.contains("derived-summary-id"));
    assert!(!text.contains("future-msg"));

    // Zero usable cues omit ## Retrieval Cues and still seal coverage cleanly.
    let zero_store = Arc::new(SqliteConversationStore::in_memory(conversation()).unwrap());
    zero_store
        .initialize(&[
            user_message("z1", &"zero ref detail ".repeat(40)),
            user_message("z2", "tail"),
        ])
        .unwrap();
    let mut zero_state = state_from_store(&zero_store);
    let zero_engine = ContextEngine::new(
        ContextConfig {
            context_window_tokens: 10_000,
            reserve_tokens: 0,
            keep_recent_tokens: 1,
        },
        Arc::new(DefaultTokenEstimator),
    )
    .unwrap();
    let (zero_context, _) = runtime_with_summary_model(
        &zero_store,
        vec![summary_turn(&summary_json(
            "zero refs",
            &serde_json::json!([{
                "topic": "Invalid only",
                "keywords": [],
                "message_refs": ["#999", "#0", "foreign-msg-77"]
            }]),
        ))],
        zero_engine,
        CompactionBudgets::new(100, 1024, 50_000),
        SourceExposure::Direct,
    );
    execute_compaction(
        &mut zero_state,
        &zero_context,
        &conversation(),
        zero_store.as_ref(),
        &[],
        None,
        "",
        &CompactionConstraints::default(),
        &CancellationSignal::new(),
        CompactionAttribution::default(),
    )
    .await
    .expect("zero-ref compaction succeeds");
    let zero_text = head_summary_text(&zero_store);
    assert!(!zero_text.contains("## Retrieval Cues"));
    assert!(!zero_text.contains("conversation_read"));
    assert!(
        zero_store
            .projection_head()
            .unwrap()
            .unwrap()
            .candidate
            .prefix_coverage
            .is_some()
    );
}
