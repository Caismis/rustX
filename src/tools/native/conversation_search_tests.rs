use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use chrono::{DateTime, Duration, Utc};
use rustx_durable::history::ConversationHistoryScope;
use rustx_durable::{CanonicalStore, ProjectionStore, SqliteConversationStore};
use rustx_types::context::checkpoint::{CheckpointCandidate, CheckpointItem, CheckpointMessage};
use rustx_types::message::content::TextBlock;
use rustx_types::message::types::{
    AssistantContentBlock, AssistantMessageBlock, ContentBlockIndex, InboundKind, MessageBlock,
    ToolCallOccurrenceRef, ToolMessageBlock, UserContentBlock, UserMessageBlock, UserSource,
};
use rustx_types::model::projected::{
    CanonicalMessageRef, DerivedModelMessage, ProjectedMessage, ProjectedUserKind,
    SemanticTransformation,
};
use rustx_types::runtime::cancellation::{CancellationSignal, ExecutionCancellation};
use rustx_types::runtime::identity::{CheckpointId, ConversationId, MessageId, ToolCallId, ToolId};
use rustx_types::runtime::types::CancellationReason;
use rustx_types::tools::types::{
    ToolExecutionResult, ToolExecutionStatus, ToolInvocation, ToolInvocationId, ToolInvocationMode,
    ToolInvocationPolicy, ToolResultContent,
};
use serde_json::{Value, json};
use tempfile::TempDir;

use crate::capabilities::selection::SourceExposure;
use crate::context::tokens::bytes_to_tokens;
use crate::local_runtime::configuration::SessionConfigInput;
use crate::local_runtime::search::SessionSearchBackend;
use crate::local_runtime::session::{SessionPersistentState, SessionSnapshot};
use crate::local_runtime::session_controller::SessionController;
use crate::runtime::CancellationSignal as RuntimeSignal;
use crate::runtime::recall::{
    ConversationRecallExecutionContext, ConversationSearchBackend, ConversationSearchBackendError,
    DocumentPartKind, IndexRevision, LineageCoverage, PrecheckTermLookup, PrecheckTermsRequest,
    QueryPolicy, RankingMode, ScopedConversationSearchHit, ScopedConversationSearchPage,
    ScopedConversationSearchRequest, SearchCatchUpBudget, SearchCatchUpReport, SearchCatchUpStatus,
    SearchExcerpt, SearchMessageRole, TurnHistoryExclusion,
};
use crate::tools::artifacts::ArtifactStore;
use crate::tools::environment::ToolEnvironment;
use crate::tools::executor::{ProgressReporter, ToolExecutionContext};
use crate::tools::managed_output::ManagedToolOutput;
use crate::tools::workspace::Workspace;

use super::{SEARCH_OUTPUT_TOKEN_BUDGET, SEARCH_TOOL_ID, SEARCH_TOOL_NAME, registration};

struct NoopProgress;

impl ProgressReporter for NoopProgress {
    fn report(&self, _: crate::tools::types::ToolProgress) {}
}

fn settings(path: &Path) -> SessionPersistentState {
    SessionPersistentState::from_input(&SessionConfigInput::new(path.to_path_buf()))
}

fn user_msg(id: &str, text: &str, at: DateTime<Utc>) -> MessageBlock {
    MessageBlock::User(UserMessageBlock {
        id: MessageId::new(id),
        content: vec![UserContentBlock::Text(TextBlock {
            text: text.to_owned(),
        })],
        source: UserSource::Human,
        kind: InboundKind::Message,
        timestamp: Some(at),
    })
}

fn assistant_msg_with_tool(id: &str, text: &str, tool_call_id: &str) -> MessageBlock {
    MessageBlock::Assistant(AssistantMessageBlock {
        id: MessageId::new(id),
        aborted: false,
        content: vec![
            AssistantContentBlock::ToolCall(rustx_types::tools::types::ToolCall {
                id: ToolCallId::new(tool_call_id),
                tool_id: ToolId::new("tool-bash"),
                name: "bash".to_owned(),
                arguments: json!({"description": "run check"}),
                arguments_error: None,
            }),
            AssistantContentBlock::Text(TextBlock {
                text: text.to_owned(),
            }),
        ],
    })
}

fn failed_tool_msg(id: &str, assistant_id: &str, error: &str) -> MessageBlock {
    MessageBlock::Tool(ToolMessageBlock {
        id: MessageId::new(id),
        occurrence: ToolCallOccurrenceRef::new(
            MessageId::new(assistant_id),
            ContentBlockIndex::new(0),
        ),
        tool_call_id: ToolCallId::new(format!("tc_{id}")),
        tool_id: ToolId::new("tool-bash"),
        result: Arc::new(ToolExecutionResult {
            todo_effects: Vec::new(),
            deliveries: Vec::new(),
            status: ToolExecutionStatus::Failed {
                error: error.to_owned(),
            },
            content: Vec::new(),
            duration_ms: 1,
            exit_code: Some(1),
            artifacts: Vec::new(),
            truncation: None,
            workflow: None,
            managed_output: None,
        }),
    })
}

struct RealHarness {
    _dir: TempDir,
    _controller: SessionController,
    db_path: PathBuf,
    session: SessionSnapshot,
    store: Arc<SqliteConversationStore>,
    backend: Arc<dyn ConversationSearchBackend>,
    workspace: Workspace,
    artifacts: ArtifactStore,
    tool_output: ManagedToolOutput,
    environment: ToolEnvironment,
}

impl RealHarness {
    async fn new() -> Self {
        let dir = TempDir::new().expect("tempdir");
        let controller = SessionController::open(dir.path()).expect("open controller");
        let session = controller
            .create_session(settings(dir.path()))
            .await
            .expect("create session")
            .session;
        let db_path = controller.catalog.lock().await.database_path(&session.id);
        let store = Arc::new(
            SqliteConversationStore::open(session.active_conversation_id.clone(), &db_path)
                .expect("open store"),
        );
        let backend: Arc<dyn ConversationSearchBackend> = Arc::new(SessionSearchBackend::new(
            controller.search_index(),
            session.id.clone(),
        ));
        let workspace = Workspace::new(dir.path()).expect("workspace");
        let artifacts = ArtifactStore::new(
            session.active_conversation_id.clone(),
            dir.path().join("artifacts"),
        )
        .expect("artifacts");
        let tool_output = ManagedToolOutput::new(
            session.active_conversation_id.clone(),
            dir.path().join("tool-output"),
        )
        .expect("tool output");
        Self {
            _dir: dir,
            _controller: controller,
            db_path,
            session,
            store,
            backend,
            workspace,
            artifacts,
            tool_output,
            environment: ToolEnvironment::new(),
        }
    }

    fn append(&self, message: &MessageBlock) {
        self.store.append_canonical(message).expect("append");
    }

    fn set_committed_at(&self, message_id: &str, timestamp_ms: i64) {
        let conn = rusqlite::Connection::open(&self.db_path).expect("open raw sqlite");
        conn.execute(
            "UPDATE entries SET at = ?1 WHERE message_id = ?2",
            rusqlite::params![timestamp_ms, message_id],
        )
        .expect("update entry timestamp");
    }

    fn commit_prefix_compaction(&self, id: &str, retire_count: usize) {
        let history = self.store.projected_history().expect("history");
        let parent = self.store.projection_head().expect("head");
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
                        text: "summary".to_owned(),
                    })],
                    source: UserSource::Runtime,
                    kind: ProjectedUserKind::Message,
                    timestamp: None,
                },
                sources: retired
                    .iter()
                    .map(|m| CanonicalMessageRef::of(&self.session.active_conversation_id, m))
                    .collect(),
                checkpoint_sources: [].into(),
                transformations: vec![SemanticTransformation::Summary],
            })),
            call_sources: Vec::new(),
            result_call: None,
        }];
        items.extend(all_items[retire_count..].iter().cloned());
        let candidate = CheckpointCandidate {
            checkpoint_id: CheckpointId::new(id),
            expected_head: history.cut.checkpoint_id,
            read_cut: self.store.compaction_resource_cut().expect("read cut"),
            base_frontier: history.cut.ledger,
            items: items.try_into().expect("non-empty"),
            prefix_coverage: None,
            summary_metadata: None,
            summary_generation: None,
        };
        self.store
            .commit_projection(
                crate::scripted_suites::support::context::checkpoint_commit_fixture(
                    self.store.as_ref(),
                    candidate,
                    None,
                ),
            )
            .expect("commit projection");
    }

    fn recall_ctx(
        &self,
        backend: Option<Arc<dyn ConversationSearchBackend>>,
        turn_exclusion: TurnHistoryExclusion,
        read_guidance_route: SourceExposure,
    ) -> Arc<ConversationRecallExecutionContext> {
        Arc::new(ConversationRecallExecutionContext {
            conversation_id: self.session.active_conversation_id.clone(),
            store: self.store.clone(),
            search_backend: backend,
            turn_exclusion,
            read_guidance_route,
            search_guidance_route: SourceExposure::Direct,
        })
    }

    async fn call(
        &self,
        args: Value,
        recall: Option<Arc<ConversationRecallExecutionContext>>,
    ) -> ToolExecutionResult {
        call_search_tool(
            &self.session.active_conversation_id,
            &self.workspace,
            &self.artifacts,
            &self.tool_output,
            &self.environment,
            args,
            recall,
        )
        .await
    }
}

async fn call_search_tool(
    conv_id: &ConversationId,
    workspace: &Workspace,
    artifacts: &ArtifactStore,
    tool_output: &ManagedToolOutput,
    environment: &ToolEnvironment,
    args: Value,
    recall: Option<Arc<ConversationRecallExecutionContext>>,
) -> ToolExecutionResult {
    let reg = registration(ToolInvocationPolicy::default());
    let cancellation = ExecutionCancellation::detached(
        CancellationSignal::new(),
        CancellationReason::UserRequested,
    );
    let mut ctx = ToolExecutionContext::new(
        conv_id,
        None,
        cancellation,
        workspace,
        &NoopProgress,
        artifacts,
        tool_output,
        environment,
    );
    ctx.conversation_recall = recall;
    let invocation = ToolInvocation {
        id: ToolInvocationId::Agent {
            call_id: ToolCallId::new("call_search"),
        },
        tool_id: ToolId::new(SEARCH_TOOL_ID),
        tool_name: SEARCH_TOOL_NAME.to_owned(),
        mode: ToolInvocationMode::Foreground,
        arguments: args,
    };
    reg.executor.start(invocation, ctx).completion.await
}

fn json_payload(result: &ToolExecutionResult) -> Value {
    assert_eq!(result.status, ToolExecutionStatus::Success, "{result:?}");
    match result.content.as_slice() {
        [ToolResultContent::Json { value }] => value.clone(),
        other => panic!("expected json result, got {other:?}"),
    }
}

fn assert_within_budget(value: &Value) {
    let bytes = serde_json::to_vec(value).expect("serialize");
    assert!(
        bytes_to_tokens(bytes.len() as u64) <= SEARCH_OUTPUT_TOKEN_BUDGET as u64,
        "response used {} bytes ({} tokens)",
        bytes.len(),
        bytes_to_tokens(bytes.len() as u64)
    );
}

struct FakeBackendState {
    requests: Vec<ScopedConversationSearchRequest>,
    catch_up_status: SearchCatchUpStatus,
    covered: bool,
    stale_on_search: bool,
    pages: Vec<ScopedConversationSearchHit>,
    relaxed_applied: bool,
    revision: Option<IndexRevision>,
}

struct FakeBackend {
    state: Mutex<FakeBackendState>,
}

impl FakeBackend {
    fn new(state: FakeBackendState) -> Arc<Self> {
        Arc::new(Self {
            state: Mutex::new(state),
        })
    }
}

impl ConversationSearchBackend for FakeBackend {
    fn is_lineage_covered(
        &self,
        _: &ConversationHistoryScope,
    ) -> Result<LineageCoverage, ConversationSearchBackendError> {
        let state = self.state.lock().unwrap();
        Ok(LineageCoverage {
            covered: state.covered,
            any_indexed: state.covered,
        })
    }

    fn catch_up_lineage(
        &self,
        _: &ConversationHistoryScope,
        _: SearchCatchUpBudget,
        _: &RuntimeSignal,
    ) -> Result<SearchCatchUpReport, ConversationSearchBackendError> {
        let state = self.state.lock().unwrap();
        Ok(SearchCatchUpReport {
            status: state.catch_up_status,
            rewound: false,
            entries_scanned: 1,
            documents_inserted: 1,
            revision: state.revision.clone(),
        })
    }

    fn search(
        &self,
        request: ScopedConversationSearchRequest,
        _: &RuntimeSignal,
    ) -> Result<ScopedConversationSearchPage, ConversationSearchBackendError> {
        let mut state = self.state.lock().unwrap();
        state.requests.push(request.clone());
        let rev = state.revision.clone().unwrap_or_else(|| IndexRevision {
            index_epoch: "ep1".to_owned(),
            revision: 1,
        });
        if state.stale_on_search
            && let Some(expected) = request.expected_revision
        {
            return Err(ConversationSearchBackendError::StaleRevision {
                expected,
                actual: IndexRevision {
                    index_epoch: "ep1".to_owned(),
                    revision: rev.revision + 1,
                },
            });
        }
        let total = state.pages.len() as u64;
        let start = request.offset.min(state.pages.len());
        let end = start.saturating_add(request.limit).min(state.pages.len());
        let hits = state.pages[start..end].to_vec();
        let has_more = end < state.pages.len();
        Ok(ScopedConversationSearchPage {
            revision: rev,
            total_unique_messages: total,
            by_month: BTreeMap::from([("2026-12".to_owned(), total)]),
            relaxed_applied: state.relaxed_applied,
            hits,
            has_more,
        })
    }

    fn precheck_terms(
        &self,
        _: PrecheckTermsRequest,
        _: &RuntimeSignal,
    ) -> Result<PrecheckTermLookup, ConversationSearchBackendError> {
        unreachable!("not used by conversation_search")
    }
}

#[tokio::test]
async fn offline_backend_returns_route_aware_read_guidance() {
    let harness = RealHarness::new().await;
    let direct_err = harness
        .call(
            json!({"query": "hello"}),
            Some(harness.recall_ctx(
                None,
                TurnHistoryExclusion::default(),
                SourceExposure::Direct,
            )),
        )
        .await;
    let ToolExecutionStatus::Failed { error } = direct_err.status else {
        panic!("expected failure when offline");
    };
    assert!(error.contains("conversation_read") && !error.contains("tools.conversation_read"));

    let code_err = harness
        .call(
            json!({"query": "hello"}),
            Some(harness.recall_ctx(
                None,
                TurnHistoryExclusion::default(),
                SourceExposure::CodeMode,
            )),
        )
        .await;
    let ToolExecutionStatus::Failed { error } = code_err.status else {
        panic!("expected failure when offline");
    };
    assert!(error.contains("tools.conversation_read") && error.contains("codemode"));
}

#[tokio::test]
async fn validates_query_bounds_and_date_ranges() {
    let harness = RealHarness::new().await;
    let recall = harness.recall_ctx(
        Some(harness.backend.clone()),
        TurnHistoryExclusion::default(),
        SourceExposure::Direct,
    );
    for args in [
        json!({"query": "   "}),
        json!({"query": "ok", "before_ordinal": 0}),
        json!({"query": "ok", "limit": 0}),
        json!({"query": "ok", "limit": 21}),
        json!({"query": "ok", "since": "2026-12-31", "until": "2026-01-01"}),
        json!({"query": "ok", "since": "not-a-date"}),
    ] {
        let res = harness.call(args.clone(), Some(recall.clone())).await;
        assert!(
            matches!(res.status, ToolExecutionStatus::Failed { .. }),
            "expected failure for {args}"
        );
    }
}

fn seed_search_corpus(harness: &RealHarness) {
    let now = Utc::now();
    let old = now - Duration::days(120);
    let jan_start = DateTime::parse_from_rfc3339("2026-01-10T00:00:00.000Z")
        .unwrap()
        .with_timezone(&Utc);
    let jan_end = DateTime::parse_from_rfc3339("2026-01-10T23:59:59.999Z")
        .unwrap()
        .with_timezone(&Utc);

    harness.append(&user_msg("old_hit", "cobalt widget calibration", old));
    harness.set_committed_at("old_hit", old.timestamp_millis());
    harness.append(&user_msg("new_hit", "cobalt widget calibration", now));
    harness.set_committed_at("new_hit", now.timestamp_millis());
    harness.append(&user_msg("jan_a", "alpha phrase target", jan_start));
    harness.set_committed_at("jan_a", jan_start.timestamp_millis());
    harness.append(&assistant_msg_with_tool(
        "jan_b",
        "beta assistant answer",
        "tc_jan_t",
    ));
    harness.set_committed_at("jan_b", jan_end.timestamp_millis());
    harness.append(&failed_tool_msg("jan_t", "jan_b", "socket timeout detail"));
    harness.set_committed_at("jan_t", jan_end.timestamp_millis());
    harness.append(&user_msg("cur_turn", "cobalt widget calibration", now));
    harness.set_committed_at("cur_turn", now.timestamp_millis());
}

async fn search_ids(
    harness: &RealHarness,
    recall: &Arc<ConversationRecallExecutionContext>,
    args: Value,
) -> (Value, Vec<String>) {
    let payload = json_payload(&harness.call(args, Some(recall.clone())).await);
    let ids = payload["hits"]
        .as_array()
        .unwrap()
        .iter()
        .map(|h| h["message_id"].as_str().unwrap().to_owned())
        .collect();
    (payload, ids)
}

#[tokio::test]
async fn strict_recency_relaxed_bm25_phrases_or_and_filters_end_to_end() {
    let harness = RealHarness::new().await;
    seed_search_corpus(&harness);
    let recall = harness.recall_ctx(
        Some(harness.backend.clone()),
        TurnHistoryExclusion {
            excluded_message_ids: BTreeSet::new(),
            current_turn_anchor_ids: vec![MessageId::new("cur_turn")],
        },
        SourceExposure::Direct,
    );

    let (strict, strict_ids) =
        search_ids(&harness, &recall, json!({"query": "cobalt widget"})).await;
    assert_within_budget(&strict);
    assert_eq!(strict["scope"], "earlier");
    assert_eq!(strict["relaxed"], false);
    assert_eq!(strict["incomplete"], false);
    assert_eq!(strict_ids, vec!["new_hit", "old_hit"]);

    let (relaxed, _) = search_ids(
        &harness,
        &recall,
        json!({"query": "cobalt nonexistentword"}),
    )
    .await;
    assert_eq!(relaxed["relaxed"], true);
    assert!(relaxed["total"].as_u64().unwrap() >= 2);

    let (phrase, phrase_ids) =
        search_ids(&harness, &recall, json!({"query": "\"alpha phrase\""})).await;
    assert_eq!(phrase["total"], 1);
    assert_eq!(phrase_ids, vec!["jan_a"]);

    let (or_hits, _) = search_ids(&harness, &recall, json!({"query": "alpha OR beta"})).await;
    assert_eq!(or_hits["total"], 2);

    let (date_hits, _) = search_ids(
        &harness,
        &recall,
        json!({"query": "alpha OR beta", "since": "2026-01-10", "until": "2026-01-10"}),
    )
    .await;
    assert_eq!(date_hits["total"], 2);

    let (assistant_only, assistant_ids) = search_ids(
        &harness,
        &recall,
        json!({"query": "alpha OR beta", "role": "assistant"}),
    )
    .await;
    assert_eq!(assistant_only["total"], 1);
    assert_eq!(assistant_ids, vec!["jan_b"]);

    let (tool_only, tool_ids) = search_ids(
        &harness,
        &recall,
        json!({"query": "socket timeout", "role": "tool"}),
    )
    .await;
    assert_eq!(tool_only["total"], 1);
    assert_eq!(tool_ids, vec!["jan_t"]);

    let (before, before_ids) = search_ids(
        &harness,
        &recall,
        json!({"query": "cobalt", "before_ordinal": 2}),
    )
    .await;
    assert_eq!(before["total"], 1);
    assert_eq!(before_ids, vec!["old_hit"]);

    harness.commit_prefix_compaction("cp_1", 1);
    let (retired_only, retired_ids) =
        search_ids(&harness, &recall, json!({"query": "cobalt"})).await;
    assert_eq!(retired_only["scope"], "retired");
    assert_eq!(retired_only["total"], 1);
    assert_eq!(retired_ids, vec!["old_hit"]);

    let (all_visible, _) = search_ids(
        &harness,
        &recall,
        json!({"query": "cobalt", "include_active": true}),
    )
    .await;
    assert_eq!(all_visible["scope"], "all_visible");
    assert_eq!(all_visible["total"], 2);
}

fn synthetic_hit(conv_id: &ConversationId, ordinal: u64) -> ScopedConversationSearchHit {
    ScopedConversationSearchHit {
        source_conversation_id: conv_id.clone(),
        entry_id: ordinal,
        message_ordinal: ordinal,
        message_id: MessageId::new(format!("h{ordinal}")),
        anchor_message_id: MessageId::new(format!("h{ordinal}")),
        committed_at_ms: 1_700_000_000_000 + i64::try_from(ordinal).unwrap() * 1_000,
        role: SearchMessageRole::User,
        part_kind: DocumentPartKind::Text,
        part_index: 0,
        tool_name: Some("t".repeat(700)),
        tool_id: None,
        tool_call_id: None,
        tool_occurrence: None,
        score: 1.0,
        excerpt: SearchExcerpt {
            text: "😀".repeat(250),
            highlights: Vec::new(),
        },
    }
}

#[tokio::test]
async fn never_relaxes_on_later_page_and_trims_to_budget_without_dropping_hits() {
    let harness = RealHarness::new().await;
    harness.append(&user_msg("seed", "seed message", Utc::now()));
    let hits: Vec<ScopedConversationSearchHit> = (1..=18)
        .map(|i| synthetic_hit(&harness.session.active_conversation_id, i))
        .collect();
    let fake = FakeBackend::new(FakeBackendState {
        catch_up_status: SearchCatchUpStatus::Complete,
        covered: true,
        stale_on_search: false,
        pages: hits,
        relaxed_applied: false,
        revision: Some(IndexRevision {
            index_epoch: "ep1".to_owned(),
            revision: 7,
        }),
        requests: Vec::new(),
    });
    let recall = harness.recall_ctx(
        Some(fake.clone()),
        TurnHistoryExclusion::default(),
        SourceExposure::CodeMode,
    );

    let mut collected = Vec::new();
    let mut cursor: Option<String> = None;
    loop {
        let mut args = json!({"query": "emoji test", "limit": 18});
        if let Some(ref c) = cursor {
            args["cursor"] = Value::String(c.clone());
        }
        let (page, batch) = search_ids(&harness, &recall, args).await;
        assert_within_budget(&page);
        collected.extend(batch);
        cursor = page["next_cursor"].as_str().map(str::to_owned);
        if cursor.is_none() {
            break;
        }
    }
    let expected: Vec<String> = (1..=18).map(|i| format!("h{i}")).collect();
    assert_eq!(collected, expected);

    let requests = fake.state.lock().unwrap().requests.clone();
    assert!(
        requests.len() >= 2,
        "expected pagination across budget trims"
    );
    for req in &requests {
        assert_eq!(req.policy, QueryPolicy::Strict);
        assert!(matches!(
            req.ranking,
            RankingMode::RecencyWeightedBm25 { half_life_days, .. }
            if (half_life_days - 30.0).abs() < f64::EPSILON
        ));
    }

    let (p1, _) = search_ids(
        &harness,
        &recall,
        json!({"query": "emoji test", "limit": 5}),
    )
    .await;
    let c1 = p1["next_cursor"].as_str().unwrap().to_owned();
    let mismatch = harness
        .call(
            json!({"query": "different query", "limit": 5, "cursor": c1}),
            Some(recall.clone()),
        )
        .await;
    assert!(matches!(
        mismatch.status,
        ToolExecutionStatus::Failed { .. }
    ));

    fake.state.lock().unwrap().stale_on_search = true;
    let stale = harness
        .call(
            json!({"query": "emoji test", "limit": 5, "cursor": c1}),
            Some(recall),
        )
        .await;
    let ToolExecutionStatus::Failed { error } = stale.status else {
        panic!("expected stale cursor failure");
    };
    assert!(error.contains("stale"));
}

#[tokio::test]
async fn incomplete_coverage_and_relaxed_later_page_preserve_contracts() {
    let harness = RealHarness::new().await;
    harness.append(&user_msg("seed", "seed message", Utc::now()));
    let fake = FakeBackend::new(FakeBackendState {
        catch_up_status: SearchCatchUpStatus::TimedOut,
        covered: false,
        stale_on_search: false,
        pages: vec![
            ScopedConversationSearchHit {
                source_conversation_id: harness.session.active_conversation_id.clone(),
                entry_id: 1,
                message_ordinal: 1,
                message_id: MessageId::new("r1"),
                anchor_message_id: MessageId::new("r1"),
                committed_at_ms: 1_700_000_000_000,
                role: SearchMessageRole::User,
                part_kind: DocumentPartKind::Text,
                part_index: 0,
                tool_name: None,
                tool_id: None,
                tool_call_id: None,
                tool_occurrence: None,
                score: 1.0,
                excerpt: SearchExcerpt {
                    text: "first relaxed hit".to_owned(),
                    highlights: Vec::new(),
                },
            },
            ScopedConversationSearchHit {
                source_conversation_id: harness.session.active_conversation_id.clone(),
                entry_id: 2,
                message_ordinal: 2,
                message_id: MessageId::new("r2"),
                anchor_message_id: MessageId::new("r2"),
                committed_at_ms: 1_700_000_001_000,
                role: SearchMessageRole::User,
                part_kind: DocumentPartKind::Text,
                part_index: 0,
                tool_name: None,
                tool_id: None,
                tool_call_id: None,
                tool_occurrence: None,
                score: 0.9,
                excerpt: SearchExcerpt {
                    text: "second relaxed hit".to_owned(),
                    highlights: Vec::new(),
                },
            },
        ],
        relaxed_applied: true,
        revision: Some(IndexRevision {
            index_epoch: "ep2".to_owned(),
            revision: 3,
        }),
        requests: Vec::new(),
    });
    let recall = harness.recall_ctx(
        Some(fake.clone()),
        TurnHistoryExclusion::default(),
        SourceExposure::CodeMode,
    );
    let p1 = json_payload(
        &harness
            .call(json!({"query": "a b", "limit": 1}), Some(recall.clone()))
            .await,
    );
    assert_eq!(p1["incomplete"], true);
    assert_eq!(p1["relaxed"], true);
    let notes = p1["notes"]
        .as_array()
        .unwrap()
        .iter()
        .map(|n| n.as_str().unwrap())
        .collect::<Vec<_>>()
        .join(" ");
    assert!(notes.contains("partial") && notes.contains("not exhaustive"));
    assert!(notes.contains("tools.conversation_read") && notes.contains("codemode"));

    let c1 = p1["next_cursor"].as_str().unwrap().to_owned();
    let p2 = json_payload(
        &harness
            .call(
                json!({"query": "a b", "limit": 1, "cursor": c1}),
                Some(recall),
            )
            .await,
    );
    assert_eq!(p2["hits"][0]["message_id"], "r2");
    let requests = fake.state.lock().unwrap().requests.clone();
    assert_eq!(requests.len(), 2);
    assert_eq!(requests[0].policy, QueryPolicy::Strict);
    assert_eq!(requests[1].policy, QueryPolicy::RelaxedOnly);
    assert_eq!(requests[1].ranking, RankingMode::StrictBm25);
}
