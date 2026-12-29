use std::collections::BTreeMap;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

use rustx_durable::history::ConversationHistoryScope;
use rustx_durable::{CanonicalStore, ProjectionStore, SqliteConversationStore};
use rustx_types::capabilities::selection::SourceExposure;
use rustx_types::context::checkpoint::{CheckpointCandidate, CheckpointItem, CheckpointMessage};
use rustx_types::message::content::TextBlock;
use rustx_types::message::types::{
    ContentBlockIndex, InboundKind, MessageBlock, UserContentBlock, UserMessageBlock, UserSource,
};
use rustx_types::model::deadline::ModelTimeoutPhase;
use rustx_types::model::error::ModelError;
use rustx_types::model::event::ModelEvent;
use rustx_types::model::finish::ModelFinishReason;
use rustx_types::model::input::{ModelInputMessage, RequestOnlyModelContext};
use rustx_types::model::projected::{
    CanonicalMessageRef, DerivedModelMessage, ProjectedMessage, ProjectedUserKind,
    SemanticTransformation,
};
use rustx_types::runtime::identity::{
    AttemptId, CheckpointId, ConversationId, MessageId, ToolCallId, ToolId,
};

use super::test_fixtures::{ScriptedAdapter, request, runtime};
use super::{AgentExecution, AgentExecutionRequest};
use crate::agent::cancellation::AgentCancellation;
use crate::agent::lifecycle::AttemptLifecycle;
use crate::capabilities::AgentActivation;
use crate::conversation::ConversationState;
use crate::events::types::AttemptOutcome;
use crate::runtime::CancellationSignal;
use crate::runtime::inbound::{FreshInboundTurn, InitialTurnTrigger};
use crate::runtime::recall::{
    ConversationRecallExecutionContext, ConversationSearchBackend, ConversationSearchBackendError,
    IndexRevision, LineageCoverage, PrecheckCandidateRow, PrecheckTermLookup, PrecheckTermMatch,
    PrecheckTermsRequest, ScopedConversationSearchPage, ScopedConversationSearchRequest,
    SearchCatchUpBudget, SearchCatchUpReport, SearchMessageRole,
};
use crate::runtime::types::CancellationReason;
use crate::scripted_suites::common::{capability_lease_with, tool_runtime_with_store};
use crate::tools::deadline::ToolProgressCapability;
use crate::tools::executor::{
    ToolExecutionContext, ToolExecutionHandle, ToolExecutor, ToolRegistration, ToolRegistry,
};
use crate::tools::types::{
    ToolCall, ToolCallStart, ToolDefinition, ToolExecutionPolicy, ToolExecutionResult,
    ToolExecutionStatus, ToolInvocation, ToolOrigin, ToolReplayPolicy,
};

fn human_message(id: &str, text: &str) -> MessageBlock {
    MessageBlock::User(UserMessageBlock {
        id: MessageId::new(id),
        content: vec![UserContentBlock::Text(TextBlock {
            text: text.to_owned(),
        })],
        source: UserSource::Human,
        kind: InboundKind::Message,
        timestamp: Some(chrono::Utc::now()),
    })
}

struct CountingSearchBackend {
    conv_id: ConversationId,
    precheck_calls: AtomicUsize,
    last_terms: Mutex<Vec<Vec<String>>>,
}

impl CountingSearchBackend {
    fn new(conv_id: ConversationId) -> Self {
        Self {
            conv_id,
            precheck_calls: AtomicUsize::new(0),
            last_terms: Mutex::new(Vec::new()),
        }
    }

    fn calls(&self) -> usize {
        self.precheck_calls.load(Ordering::SeqCst)
    }
}

impl ConversationSearchBackend for CountingSearchBackend {
    fn is_lineage_covered(
        &self,
        _scope: &ConversationHistoryScope,
    ) -> Result<LineageCoverage, ConversationSearchBackendError> {
        Ok(LineageCoverage {
            covered: true,
            any_indexed: true,
        })
    }

    fn catch_up_lineage(
        &self,
        _scope: &ConversationHistoryScope,
        _budget: SearchCatchUpBudget,
        _cancel: &CancellationSignal,
    ) -> Result<SearchCatchUpReport, ConversationSearchBackendError> {
        panic!("AgentExecution Strategy B must never call catch_up_lineage");
    }

    fn search(
        &self,
        _request: ScopedConversationSearchRequest,
        _cancel: &CancellationSignal,
    ) -> Result<ScopedConversationSearchPage, ConversationSearchBackendError> {
        panic!("unexpected search call in precheck test");
    }

    fn precheck_terms(
        &self,
        request: PrecheckTermsRequest,
        _cancel: &CancellationSignal,
    ) -> Result<PrecheckTermLookup, ConversationSearchBackendError> {
        self.precheck_calls.fetch_add(1, Ordering::SeqCst);
        self.last_terms
            .lock()
            .expect("last_terms lock")
            .push(request.terms.clone());
        let mut terms = BTreeMap::new();
        for term in request.terms {
            if term == "recover_existing" || term == "cache_key" {
                terms.insert(
                    term.clone(),
                    PrecheckTermMatch::Matches {
                        message_count: 1,
                        candidates: vec![PrecheckCandidateRow {
                            committed_at_ms: 1_700_000_000_000,
                            message_id: MessageId::new("retired-msg-1"),
                            source_conversation_id: self.conv_id.clone(),
                            message_ordinal: 1,
                            role: SearchMessageRole::User,
                            tool_name: None,
                            excerpt_text: format!("Earlier retired note mentioning {term}"),
                        }],
                    },
                );
            }
        }
        Ok(PrecheckTermLookup {
            revision: IndexRevision {
                index_epoch: "epoch-1".to_owned(),
                revision: 1,
            },
            any_indexed: true,
            terms,
        })
    }
}

struct RecallProbeTool {
    captured: Arc<Mutex<Vec<Option<Arc<ConversationRecallExecutionContext>>>>>,
    steer_on_call: Option<(
        crate::runtime::inbound::ConversationInboundMailbox,
        MessageBlock,
    )>,
}

impl RecallProbeTool {
    fn registration(
        id: &str,
        name: &str,
        captured: Arc<Mutex<Vec<Option<Arc<ConversationRecallExecutionContext>>>>>,
        steer_on_call: Option<(
            crate::runtime::inbound::ConversationInboundMailbox,
            MessageBlock,
        )>,
    ) -> ToolRegistration {
        ToolRegistration::from_parts(
            ToolDefinition {
                output_schema: None,
                id: ToolId::new(id),
                name: name.to_owned(),
                description: format!("probe {name}"),
                input_schema: serde_json::json!({"type": "object"}).into(),
                execution_policy: ToolExecutionPolicy::ForegroundOnly,
                replay_policy: ToolReplayPolicy::Never,
                origin: ToolOrigin::Builtin,
            },
            Arc::new(Self {
                captured,
                steer_on_call,
            }),
            |args| Ok(args.clone()),
            crate::tools::deadline::ForegroundPolicy::Leaf,
            None,
            BTreeMap::new(),
        )
    }
}

impl ToolExecutor for RecallProbeTool {
    fn start<'a>(
        &'a self,
        _invocation: ToolInvocation,
        context: ToolExecutionContext<'a>,
    ) -> ToolExecutionHandle<'a> {
        self.captured
            .lock()
            .expect("captured lock")
            .push(context.conversation_recall.clone());
        let steer = self.steer_on_call.clone();
        ToolExecutionHandle::settled_by_operation(
            Box::pin(async move {
                if let Some((mailbox, msg)) = steer {
                    let MessageBlock::User(user) = msg else {
                        unreachable!("steer message must be User");
                    };
                    let _ = mailbox.enqueue(user);
                }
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

    fn progress_capability(&self) -> ToolProgressCapability {
        ToolProgressCapability::None
    }
}

fn history_tool_registry(
    captured: Arc<Mutex<Vec<Option<Arc<ConversationRecallExecutionContext>>>>>,
    steer_on_call: Option<(
        crate::runtime::inbound::ConversationInboundMailbox,
        MessageBlock,
    )>,
) -> ToolRegistry {
    ToolRegistry::from_registrations([
        RecallProbeTool::registration(
            "native.conversation_read",
            "conversation_read",
            Arc::new(Mutex::new(Vec::new())),
            None,
        ),
        RecallProbeTool::registration(
            "native.conversation_search",
            "conversation_search",
            captured,
            steer_on_call,
        ),
    ])
    .expect("registry")
}

fn activation_with_history_exposure(exposure: SourceExposure) -> AgentActivation {
    use rustx_types::capabilities::selection::CodeMode;
    let mut activation = AgentActivation::default();
    activation.profile.tools.mode = match exposure {
        SourceExposure::Direct => CodeMode::Direct,
        SourceExposure::CodeMode => CodeMode::CodeOnly,
        SourceExposure::Disabled => unreachable!("test uses Direct or CodeMode"),
    };
    activation
}

fn commit_prefix_compaction(
    store: &SqliteConversationStore,
    conv_id: &ConversationId,
    checkpoint_id: &str,
    retire_count: usize,
    declared_tools: Vec<rustx_types::tools::types::ModelToolDefinition>,
) {
    let history = store.projected_history().expect("history");
    let parent = store.projection_head().expect("head");
    let all_items = history.checkpoint_items(parent.as_ref()).expect("items");
    let retired: Vec<MessageBlock> = history
        .messages
        .iter()
        .take(retire_count)
        .filter_map(|m| m.as_canonical().cloned())
        .collect();
    let mut items = vec![CheckpointItem {
        message: CheckpointMessage::Derived(Box::new(DerivedModelMessage {
            message: ProjectedMessage::User {
                content: vec![UserContentBlock::Text(TextBlock {
                    text: "compacted summary".to_owned(),
                })],
                source: UserSource::Runtime,
                kind: ProjectedUserKind::Message,
                timestamp: Some(chrono::Utc::now()),
            },
            sources: retired
                .iter()
                .map(|m| CanonicalMessageRef::of(conv_id, m))
                .collect(),
            checkpoint_sources: [].into(),
            transformations: vec![SemanticTransformation::Summary],
        })),
        call_sources: Vec::new(),
        result_call: None,
    }];
    items.extend(all_items[retire_count..].iter().cloned());
    let candidate = CheckpointCandidate {
        checkpoint_id: CheckpointId::new(checkpoint_id),
        expected_head: history.cut.checkpoint_id,
        read_cut: store.compaction_resource_cut().expect("read cut"),
        base_frontier: history.cut.ledger,
        items: items.try_into().expect("non-empty"),
        prefix_coverage: None,
        summary_metadata: None,
        summary_generation: None,
    };
    let mut commit =
        crate::scripted_suites::support::context::checkpoint_commit_fixture(store, candidate, None);
    commit.direct = rustx_durable::DirectDeclarations {
        mode: rustx_types::capabilities::selection::CodeMode::Direct,
        tools: declared_tools,
    };
    store.commit_projection(commit).expect("commit projection");
}

fn tool_call_script(call_id: &str, tool_id: &str, name: &str, args: &str) -> Vec<ModelEvent> {
    let id = ToolCallId::new(call_id);
    let tid = ToolId::new(tool_id);
    vec![
        ModelEvent::Started,
        ModelEvent::ToolCallStarted {
            block_index: ContentBlockIndex::new(0),
            call: ToolCallStart {
                id: id.clone(),
                tool_id: tid.clone(),
                name: name.to_owned(),
            },
        },
        ModelEvent::ToolCallArgumentsDelta {
            block_index: ContentBlockIndex::new(0),
            call_id: id.clone(),
            arguments_delta: args.to_owned(),
        },
        ModelEvent::ToolCallCompleted {
            block_index: ContentBlockIndex::new(0),
            call: ToolCall {
                id,
                tool_id: tid,
                name: name.to_owned(),
                arguments: serde_json::from_str(args).expect("args json"),
                arguments_error: None,
            },
        },
        ModelEvent::Completed {
            finish_reason: ModelFinishReason::ToolCalls,
            usage: None,
        },
    ]
}

fn text_turn(text: &str) -> Vec<ModelEvent> {
    vec![
        ModelEvent::Started,
        ModelEvent::TextDelta {
            block_index: ContentBlockIndex::new(0),
            text: text.to_owned(),
        },
        ModelEvent::Completed {
            finish_reason: ModelFinishReason::Stop,
            usage: None,
        },
    ]
}

fn request_has_pointers(request: &crate::model::types::ModelRequest) -> bool {
    request.messages.iter().any(|message| {
        matches!(
            message,
            ModelInputMessage::RequestOnly(RequestOnlyModelContext::RuntimeFeedback { text })
                if text.contains("<conversation-recall-pointers>")
        )
    })
}

fn execution_request(
    adapter: &Arc<ScriptedAdapter>,
    conv_id: ConversationId,
    attempt_id: &str,
    conversation: ConversationState,
    fresh_ids: Vec<MessageId>,
) -> AgentExecutionRequest {
    let mut req = request(adapter);
    req.conversation_id = conv_id;
    req.attempt_id = AttemptId::new(attempt_id);
    req.conversation = conversation;
    req.initial_turn_trigger =
        InitialTurnTrigger::FreshInbound(FreshInboundTurn::new(fresh_ids).expect("fresh"));
    req
}

async fn run_uncompacted_phase(
    conv_id_str: &str,
    conv_id: &ConversationId,
    backend: &Arc<CountingSearchBackend>,
) -> String {
    let store = Arc::new(SqliteConversationStore::in_memory(conv_id.clone()).unwrap());
    let tr = tool_runtime_with_store(conv_id_str, Some(store));
    assert!(
        tr.bind_conversation_search(backend.clone()).is_ok(),
        "bind search"
    );
    let (lease, _coord) = capability_lease_with(
        history_tool_registry(Arc::new(Mutex::new(Vec::new())), None),
        &tr,
        activation_with_history_exposure(SourceExposure::Direct),
    )
    .await
    .into_lease_and_coordinator();
    let initial_msg = human_message("msg-uncompacted", "optimize recover_existing");
    let adapter = Arc::new(ScriptedAdapter::new(vec![text_turn("ok")]));
    let mut ctx_rt = runtime(&adapter);
    ctx_rt.native_system.history_guidance = SourceExposure::Direct;
    let cancel = AgentCancellation::new(CancellationReason::UserRequested);
    let result = AgentExecution::new(
        execution_request(
            &adapter,
            conv_id.clone(),
            "attempt-uncompacted",
            ConversationState::from_messages(vec![initial_msg]).unwrap(),
            vec![MessageId::new("msg-uncompacted")],
        ),
        lease,
        &cancel,
        crate::scripted_suites::support::default_execution_policy(),
        ctx_rt,
        &tr,
        AttemptLifecycle::full_access(),
    )
    .unwrap()
    .run()
    .await;
    assert_eq!(
        result.outcome,
        AttemptOutcome::Completed {
            finish_reason: ModelFinishReason::Stop
        }
    );
    assert_eq!(backend.calls(), 0);
    assert!(!request_has_pointers(&adapter.requests()[0]));
    adapter.requests()[0].effective_system_prompt.clone()
}

async fn run_compacted_execution(
    conv_id_str: &str,
    checkpoint_id: &str,
    current_id: &str,
    attempt_id: &str,
    backend: Arc<CountingSearchBackend>,
    steered_text: Option<&str>,
    scripts: Vec<Vec<ModelEvent>>,
) -> (
    Arc<SqliteConversationStore>,
    Vec<crate::model::types::ModelRequest>,
) {
    let conv_id = ConversationId::new(conv_id_str);
    let store = Arc::new(SqliteConversationStore::in_memory(conv_id.clone()).unwrap());
    let retired = human_message("retired-msg-1", "Earlier recover_existing discussion");
    let current = human_message(current_id, "optimize recover_existing");
    store
        .initialize(&[retired.clone(), current.clone()])
        .expect("init store");
    let tr = tool_runtime_with_store(conv_id_str, Some(store.clone()));
    assert!(tr.bind_conversation_search(backend).is_ok(), "bind search");
    let steer = steered_text.map(|text| (tr.mailbox(), human_message("msg-steered", text)));
    let (lease, _coord) = capability_lease_with(
        history_tool_registry(Arc::new(Mutex::new(Vec::new())), steer),
        &tr,
        activation_with_history_exposure(SourceExposure::Direct),
    )
    .await
    .into_lease_and_coordinator();
    commit_prefix_compaction(
        store.as_ref(),
        &conv_id,
        checkpoint_id,
        1,
        lease.snapshot().tool_registry().model_definitions(),
    );
    let adapter = Arc::new(ScriptedAdapter::new(scripts));
    let mut ctx_rt = runtime(&adapter);
    ctx_rt.native_system.tool_mode = rustx_types::capabilities::selection::CodeMode::Direct;
    ctx_rt.native_system.history_guidance = SourceExposure::Direct;
    let cancel = AgentCancellation::new(CancellationReason::UserRequested);
    let result = AgentExecution::new(
        execution_request(
            &adapter,
            conv_id.clone(),
            attempt_id,
            ConversationState::from_messages(vec![retired, current]).unwrap(),
            vec![MessageId::new(current_id)],
        ),
        lease,
        &cancel,
        crate::scripted_suites::support::default_execution_policy(),
        ctx_rt,
        &tr,
        AttemptLifecycle::full_access(),
    )
    .unwrap()
    .run()
    .await;
    assert_eq!(
        result.outcome,
        AttemptOutcome::Completed {
            finish_reason: ModelFinishReason::Stop
        }
    );
    (store, adapter.requests())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn precheck_skips_before_compaction_caches_across_retry_skips_tool_loop_and_runs_on_steer() {
    let conv_id_str = "conv_36524fd8-f674-7fc2-8125-06d01fee0e18";
    let conv_id = ConversationId::new(conv_id_str);
    let backend = Arc::new(CountingSearchBackend::new(conv_id.clone()));
    let uncompacted_prompt = run_uncompacted_phase(conv_id_str, &conv_id, &backend).await;

    let mut transient_err = ModelError::timeout(ModelTimeoutPhase::ResponseStart);
    transient_err.retry_after_ms = Some(0);
    let (store, requests) = run_compacted_execution(
        conv_id_str,
        "cp-1",
        "msg-current",
        "attempt-compacted",
        backend.clone(),
        Some("optimize cache_key"),
        vec![
            vec![
                ModelEvent::Started,
                ModelEvent::Failed {
                    error: transient_err,
                },
            ],
            tool_call_script(
                "call-1",
                "native.conversation_search",
                "conversation_search",
                "{}",
            ),
            text_turn("after steer"),
        ],
    )
    .await;
    assert_eq!(requests.len(), 3);
    assert_eq!(requests[0].effective_system_prompt, uncompacted_prompt);
    assert!(request_has_pointers(&requests[0]));
    assert!(request_has_pointers(&requests[1]));
    assert!(request_has_pointers(&requests[2]));
    assert_eq!(backend.calls(), 2);
    let last_terms = backend.last_terms.lock().expect("last_terms").clone();
    assert_eq!(last_terms[0], vec!["recover_existing".to_owned()]);
    assert_eq!(last_terms[1], vec!["cache_key".to_owned()]);
    let canonical = store.load_canonical().expect("load canonical");
    let serialized = serde_json::to_string(&canonical).expect("serialize canonical");
    assert!(!serialized.contains("<conversation-recall-pointers>"));

    let backend2 = Arc::new(CountingSearchBackend::new(conv_id.clone()));
    let (_store2, reqs2) = run_compacted_execution(
        conv_id_str,
        "cp-2",
        "msg-current-2",
        "attempt-tool-loop",
        backend2.clone(),
        None,
        vec![
            tool_call_script(
                "call-2",
                "native.conversation_search",
                "conversation_search",
                "{}",
            ),
            text_turn("done"),
        ],
    )
    .await;
    assert_eq!(backend2.calls(), 1);
    assert_eq!(reqs2.len(), 2);
    assert!(request_has_pointers(&reqs2[0]));
    assert!(!request_has_pointers(&reqs2[1]));
}

async fn assert_exposure_recall_authority(
    conv_id_str: &str,
    conv_id: &ConversationId,
    backend: Arc<CountingSearchBackend>,
    exposure: SourceExposure,
) {
    let store = Arc::new(SqliteConversationStore::in_memory(conv_id.clone()).unwrap());
    let user_msg = human_message("msg-wave-1", "check history");
    store
        .initialize(std::slice::from_ref(&user_msg))
        .expect("init store");
    let tr = tool_runtime_with_store(conv_id_str, Some(store));
    assert!(tr.bind_conversation_search(backend).is_ok(), "bind search");
    let captured = Arc::new(Mutex::new(Vec::new()));
    let (lease, _coord) = capability_lease_with(
        history_tool_registry(Arc::clone(&captured), None),
        &tr,
        activation_with_history_exposure(exposure),
    )
    .await
    .into_lease_and_coordinator();
    let (call, attempt_id) = match exposure {
        SourceExposure::Direct => (
            tool_call_script(
                "call-direct",
                "native.conversation_search",
                "conversation_search",
                "{}",
            ),
            "attempt-direct",
        ),
        SourceExposure::CodeMode => (
            tool_call_script(
                "call-cm",
                crate::tools::code_mode::TOOL_ID,
                crate::tools::code_mode::NAME,
                r#"{"code":"return await tools.conversation_search({});"}"#,
            ),
            "attempt-codemode",
        ),
        SourceExposure::Disabled => unreachable!(),
    };
    let adapter = Arc::new(ScriptedAdapter::new(vec![call, text_turn("done")]));
    let cancel = AgentCancellation::new(CancellationReason::UserRequested);
    let result = AgentExecution::new(
        execution_request(
            &adapter,
            conv_id.clone(),
            attempt_id,
            ConversationState::from_messages(vec![user_msg]).unwrap(),
            vec![MessageId::new("msg-wave-1")],
        ),
        lease,
        &cancel,
        crate::scripted_suites::support::default_execution_policy(),
        runtime(&adapter),
        &tr,
        AttemptLifecycle::full_access(),
    )
    .unwrap()
    .run()
    .await;
    assert_eq!(
        result.outcome,
        AttemptOutcome::Completed {
            finish_reason: ModelFinishReason::Stop
        },
        "exposure={exposure:?}"
    );
    let observed = captured.lock().expect("captured lock").clone();
    assert_eq!(observed.len(), 1, "expected 1 probe call for {exposure:?}");
    let recall = observed[0]
        .as_ref()
        .expect("conversation_recall must be bound");
    assert_eq!(recall.conversation_id, *conv_id);
    assert!(recall.search_backend.is_some());
    assert_eq!(recall.read_guidance_route, exposure);
    assert_eq!(recall.search_guidance_route, exposure);
    assert_eq!(
        recall.turn_exclusion.current_turn_anchor_ids,
        vec![MessageId::new("msg-wave-1")]
    );
    assert!(
        recall
            .turn_exclusion
            .excluded_message_ids
            .contains(&MessageId::new("msg-wave-1"))
    );
    let assistant_id = result
        .messages()
        .into_iter()
        .find_map(|msg| match msg {
            MessageBlock::Assistant(a) => Some(a.id),
            _ => None,
        })
        .expect("assistant message committed");
    assert!(
        recall
            .turn_exclusion
            .excluded_message_ids
            .contains(&assistant_id)
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn direct_and_code_mode_receive_identical_recall_authority_and_exclusions() {
    let conv_id_str = "conv_36524fd8-f674-7fc2-8125-06d01fee0e18";
    let conv_id = ConversationId::new(conv_id_str);
    let backend = Arc::new(CountingSearchBackend::new(conv_id.clone()));
    for exposure in [SourceExposure::Direct, SourceExposure::CodeMode] {
        assert_exposure_recall_authority(conv_id_str, &conv_id, backend.clone(), exposure).await;
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn report_only_turn_skips_precheck_for_direct_and_code_mode() {
    use crate::runtime::identity::{AgentId, SubagentId};
    use rustx_durable::RequestStore;
    use rustx_durable::sqlite::test_support::{
        child_conversation_id, freeze_test_input, own_normal_subagent, progress_request_snapshot,
    };

    for exposure in [SourceExposure::Direct, SourceExposure::CodeMode] {
        let dir = tempfile::tempdir().expect("tempdir");
        let path = dir.path().join("report-only.sqlite");
        let parent_id = ConversationId::new("conv_36524fd8-f674-7fc2-8125-06d01fee0e18");
        let parent = SqliteConversationStore::open(parent_id.clone(), &path).expect("open parent");
        let activation_id = SubagentId::for_conversation(&parent_id, 1);
        own_normal_subagent(&parent, &activation_id, &AgentId::new("agent-recall"));
        let child_id = child_conversation_id(activation_id.as_str());

        let store =
            Arc::new(SqliteConversationStore::open(child_id.clone(), &path).expect("child"));
        let retired = human_message("retired-msg-1", "Earlier recover_existing discussion");
        let current = human_message("msg-report-only", "optimize recover_existing");
        store
            .initialize(&[retired.clone(), current.clone()])
            .expect("init child");
        for ordinal in 1..=99_usize {
            let mut snapshot = progress_request_snapshot(
                "previous",
                &ordinal.to_string(),
                0,
                store.load_head().unwrap().revision,
                vec![],
            );
            freeze_test_input(&store, &mut snapshot, &[]);
            store
                .commit_model_turn_start(&[], &snapshot, chrono::Utc::now())
                .unwrap();
        }
        assert!(store.activation_budget().unwrap().unwrap().report_only());

        let tr = tool_runtime_with_store(child_id.as_str(), Some(store.clone()));
        let backend = Arc::new(CountingSearchBackend::new(child_id.clone()));
        assert!(tr.bind_conversation_search(backend.clone()).is_ok());
        let (lease, _coord) = capability_lease_with(
            history_tool_registry(Arc::new(Mutex::new(Vec::new())), None),
            &tr,
            activation_with_history_exposure(exposure),
        )
        .await
        .into_lease_and_coordinator();
        commit_prefix_compaction(
            store.as_ref(),
            &child_id,
            "cp-report-only",
            1,
            lease.snapshot().tool_registry().model_definitions(),
        );
        let adapter = Arc::new(ScriptedAdapter::new(vec![text_turn("final report")]));
        let mut ctx_rt = runtime(&adapter);
        ctx_rt.native_system.tool_mode = match exposure {
            SourceExposure::Direct => rustx_types::capabilities::selection::CodeMode::Direct,
            SourceExposure::CodeMode => rustx_types::capabilities::selection::CodeMode::CodeOnly,
            SourceExposure::Disabled => unreachable!(),
        };
        ctx_rt.native_system.history_guidance = exposure;
        let cancel = AgentCancellation::new(CancellationReason::UserRequested);
        let result = AgentExecution::new(
            execution_request(
                &adapter,
                child_id,
                "attempt-report-only",
                ConversationState::from_messages(vec![retired, current]).unwrap(),
                vec![MessageId::new("msg-report-only")],
            ),
            lease,
            &cancel,
            crate::scripted_suites::support::default_execution_policy(),
            ctx_rt,
            &tr,
            AttemptLifecycle::full_access(),
        )
        .unwrap()
        .run()
        .await;
        assert_eq!(
            result.outcome,
            AttemptOutcome::Completed {
                finish_reason: ModelFinishReason::Stop
            },
            "exposure={exposure:?}"
        );
        assert_eq!(
            backend.calls(),
            0,
            "report_only turn must make 0 precheck calls for {exposure:?}"
        );
        assert!(
            !request_has_pointers(&adapter.requests()[0]),
            "report_only turn must not inject pointers for {exposure:?}"
        );
    }
}
