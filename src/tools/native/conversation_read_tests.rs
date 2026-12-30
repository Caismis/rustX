use std::collections::BTreeSet;
use std::sync::Arc;

use chrono::Utc;
use rustx_durable::{CanonicalStore, ProjectionStore, SqliteConversationStore};
use rustx_types::context::checkpoint::{CheckpointCandidate, CheckpointItem, CheckpointMessage};
use rustx_types::message::content::{FileReference, TextBlock, UploadedFileRef};
use rustx_types::message::types::{
    AgentStatusGenerationMetadata, AgentStatusModuleId, AssistantContentBlock,
    AssistantMessageBlock, ContentBlockIndex, ContextKind, InboundKind, MessageBlock,
    ReasoningBlock, RefusalBlock, ToolCallOccurrenceRef, ToolMessageBlock, UserContentBlock,
    UserMessageBlock, UserSource,
};
use rustx_types::model::projected::{
    CanonicalMessageRef, DerivedModelMessage, ProjectedMessage, ProjectedUserKind,
    SemanticTransformation,
};
use rustx_types::runtime::cancellation::{CancellationSignal, ExecutionCancellation};
use rustx_types::runtime::identity::{
    ArtifactId, CheckpointId, ConversationId, MessageId, ToolCallId, ToolId,
};
use rustx_types::runtime::types::CancellationReason;
use rustx_types::tools::types::{
    ToolCall, ToolExecutionResult, ToolExecutionStatus, ToolInvocation, ToolInvocationId,
    ToolInvocationMode, ToolInvocationPolicy, ToolResultContent,
};
use serde_json::{Value, json};
use tempfile::TempDir;

use crate::capabilities::selection::SourceExposure;
use crate::context::tokens::bytes_to_tokens;
use crate::runtime::recall::{ConversationRecallExecutionContext, TurnHistoryExclusion};
use crate::tools::artifacts::ArtifactStore;
use crate::tools::environment::ToolEnvironment;
use crate::tools::executor::{ProgressReporter, ToolExecutionContext};
use crate::tools::managed_output::ManagedToolOutput;
use crate::tools::workspace::Workspace;

use super::{READ_OUTPUT_TOKEN_BUDGET, READ_TOOL_ID, READ_TOOL_NAME, registration};

struct NoopProgress;

impl ProgressReporter for NoopProgress {
    fn report(&self, _: crate::tools::types::ToolProgress) {}
}

struct TestHarness {
    _dir: TempDir,
    conv_id: ConversationId,
    store: Arc<SqliteConversationStore>,
    workspace: Workspace,
    artifacts: ArtifactStore,
    tool_output: ManagedToolOutput,
    environment: ToolEnvironment,
}

impl TestHarness {
    fn new() -> Self {
        let dir = TempDir::new().expect("tempdir");
        let conv_id = ConversationId::new("conv_2c49c242-81c9-7e3b-99d7-9b81e0623f11");
        let db_path = dir.path().join("conversation.sqlite");
        let store =
            Arc::new(SqliteConversationStore::open(conv_id.clone(), &db_path).expect("open"));
        let workspace = Workspace::new(dir.path()).expect("workspace");
        let artifacts =
            ArtifactStore::new(conv_id.clone(), dir.path().join("artifacts")).expect("artifacts");
        let tool_output = ManagedToolOutput::new(conv_id.clone(), dir.path().join("tool-output"))
            .expect("tool output");
        Self {
            _dir: dir,
            conv_id,
            store,
            workspace,
            artifacts,
            tool_output,
            environment: ToolEnvironment::new(),
        }
    }

    fn append(&self, message: &MessageBlock) {
        self.store.append_canonical(message).expect("append");
    }

    fn commit_checkpoint(&self, id: &str, keep_first: usize, retire_range: std::ops::Range<usize>) {
        let history = self.store.projected_history().expect("projected history");
        let parent = self.store.projection_head().expect("projection head");
        let all_items = history.checkpoint_items(parent.as_ref()).expect("items");
        let mut items = Vec::new();
        items.extend(all_items[..keep_first].iter().cloned());
        if !retire_range.is_empty() {
            let retired: Vec<MessageBlock> = history
                .messages
                .iter()
                .skip(retire_range.start)
                .take(retire_range.len())
                .filter_map(|m| m.as_canonical().cloned())
                .collect();
            items.push(CheckpointItem {
                message: CheckpointMessage::Derived(Box::new(DerivedModelMessage {
                    message: ProjectedMessage::User {
                        content: vec![UserContentBlock::Text(TextBlock {
                            text: "compacted summary".to_owned(),
                        })],
                        source: UserSource::Runtime,
                        kind: ProjectedUserKind::Message,
                        timestamp: None,
                    },
                    sources: retired
                        .iter()
                        .map(|m| CanonicalMessageRef::of(&self.conv_id, m))
                        .collect(),
                    checkpoint_sources: [].into(),
                    transformations: vec![SemanticTransformation::Summary],
                })),
                call_sources: Vec::new(),
                result_call: None,
            });
        }
        items.extend(all_items[retire_range.end..].iter().cloned());
        let candidate = CheckpointCandidate {
            checkpoint_id: CheckpointId::new(id),
            expected_head: history.cut.checkpoint_id,
            read_cut: self.store.compaction_resource_cut().expect("read cut"),
            base_frontier: history.cut.ledger,
            items: items.try_into().expect("non-empty items"),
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
            .expect("commit compaction checkpoint");
    }

    async fn call(
        &self,
        args: Value,
        recall: Option<Arc<ConversationRecallExecutionContext>>,
    ) -> ToolExecutionResult {
        let reg = registration(ToolInvocationPolicy::default());
        let cancellation = ExecutionCancellation::detached(
            CancellationSignal::new(),
            CancellationReason::UserRequested,
        );
        let mut ctx = ToolExecutionContext::new(
            &self.conv_id,
            None,
            cancellation,
            &self.workspace,
            &NoopProgress,
            &self.artifacts,
            &self.tool_output,
            &self.environment,
        );
        ctx.conversation_recall = recall;
        let invocation = ToolInvocation {
            id: ToolInvocationId::Agent {
                call_id: ToolCallId::new("call_read"),
            },
            tool_id: ToolId::new(READ_TOOL_ID),
            tool_name: READ_TOOL_NAME.to_owned(),
            mode: ToolInvocationMode::Foreground,
            arguments: args,
        };
        reg.executor.start(invocation, ctx).completion.await
    }

    fn recall_ctx(
        &self,
        turn_exclusion: TurnHistoryExclusion,
    ) -> Arc<ConversationRecallExecutionContext> {
        Arc::new(ConversationRecallExecutionContext {
            conversation_id: self.conv_id.clone(),
            store: self.store.clone(),
            search_backend: None,
            turn_exclusion,
            read_guidance_route: SourceExposure::Direct,
            search_guidance_route: SourceExposure::Direct,
        })
    }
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
        bytes_to_tokens(bytes.len() as u64) <= READ_OUTPUT_TOKEN_BUDGET as u64,
        "serialized response used {} bytes ({} tokens)",
        bytes.len(),
        bytes_to_tokens(bytes.len() as u64)
    );
}

fn user_msg(id: &str, text: &str) -> MessageBlock {
    MessageBlock::User(UserMessageBlock {
        id: MessageId::new(id),
        content: vec![UserContentBlock::Text(TextBlock {
            text: text.to_owned(),
        })],
        source: UserSource::Human,
        kind: InboundKind::Message,
        timestamp: Some(Utc::now()),
    })
}

fn assistant_msg(id: &str, content: Vec<AssistantContentBlock>) -> MessageBlock {
    MessageBlock::Assistant(AssistantMessageBlock {
        id: MessageId::new(id),
        aborted: false,
        content,
    })
}

fn tool_msg(
    id: &str,
    assistant_id: &str,
    block_index: u32,
    tool_call_id: &str,
    tool_id: &str,
    text: &str,
    refs: Vec<FileReference>,
) -> MessageBlock {
    MessageBlock::Tool(ToolMessageBlock {
        id: MessageId::new(id),
        occurrence: ToolCallOccurrenceRef::new(
            MessageId::new(assistant_id),
            ContentBlockIndex::new(block_index),
        ),
        tool_call_id: ToolCallId::new(tool_call_id),
        tool_id: ToolId::new(tool_id),
        result: Arc::new(ToolExecutionResult {
            todo_effects: Vec::new(),
            deliveries: Vec::new(),
            status: ToolExecutionStatus::Success,
            content: vec![ToolResultContent::Text(TextBlock {
                text: text.to_owned(),
            })],
            duration_ms: 5,
            exit_code: Some(0),
            artifacts: refs,
            truncation: None,
            workflow: None,
            managed_output: None,
        }),
    })
}

#[tokio::test]
async fn fails_closed_when_recall_authority_missing_or_mismatched() {
    let harness = TestHarness::new();
    harness.append(&user_msg("u1", "hello"));

    let missing = harness.call(json!({"mode": "range"}), None).await;
    assert!(matches!(missing.status, ToolExecutionStatus::Failed { .. }));

    let wrong = Arc::new(ConversationRecallExecutionContext {
        conversation_id: ConversationId::new("conv_00000000-0000-7000-8000-000000000001"),
        store: harness.store.clone(),
        search_backend: None,
        turn_exclusion: TurnHistoryExclusion::default(),
        read_guidance_route: SourceExposure::Direct,
        search_guidance_route: SourceExposure::Direct,
    });
    let mismatched = harness.call(json!({"mode": "range"}), Some(wrong)).await;
    assert!(matches!(
        mismatched.status,
        ToolExecutionStatus::Failed { .. }
    ));
}

#[tokio::test]
async fn rejects_cross_mode_fields_and_invalid_bounds() {
    let harness = TestHarness::new();
    let recall = harness.recall_ctx(TurnHistoryExclusion::default());
    for args in [
        json!({"mode": "items"}),
        json!({"mode": "items", "message_ids": []}),
        json!({"mode": "items", "message_ids": (0..21).map(|i| format!("m{i}")).collect::<Vec<_>>()}),
        json!({"mode": "items", "message_ids": ["u1"], "around": 6}),
        json!({"mode": "items", "message_ids": ["u1", "u2"], "offset": 0}),
        json!({"mode": "items", "message_ids": ["u1"], "limit": 5}),
        json!({"mode": "range", "from_ordinal": 0}),
        json!({"mode": "range", "to_ordinal": 0}),
        json!({"mode": "range", "from_ordinal": 5, "to_ordinal": 2}),
        json!({"mode": "range", "limit": 51}),
        json!({"mode": "range", "message_ids": ["u1"]}),
        json!({"mode": "tail", "count": 0}),
        json!({"mode": "tail", "count": 21}),
        json!({"mode": "tail", "cursor": "abc"}),
    ] {
        let res = harness.call(args.clone(), Some(recall.clone())).await;
        assert!(
            matches!(res.status, ToolExecutionStatus::Failed { .. }),
            "expected failure for {args}"
        );
    }
}

fn seed_mixed_history(harness: &TestHarness) {
    harness.append(&user_msg("u1", "first\u{0007}note"));
    harness.append(&MessageBlock::User(UserMessageBlock {
        id: MessageId::new("ctx1"),
        content: vec![UserContentBlock::Text(TextBlock {
            text: "SECRET_RUNTIME_CONTEXT".to_owned(),
        })],
        source: UserSource::Runtime,
        kind: InboundKind::Context(ContextKind::AgentStatus(
            AgentStatusGenerationMetadata::new(Utc::now(), [AgentStatusModuleId::Time])
                .expect("status metadata"),
        )),
        timestamp: Some(Utc::now()),
    }));
    harness.append(&MessageBlock::User(UserMessageBlock {
        id: MessageId::new("u2"),
        content: vec![
            UserContentBlock::Text(TextBlock {
                text: "see upload".to_owned(),
            }),
            UserContentBlock::UploadedFile(UploadedFileRef {
                batch_id: "b1".to_owned(),
                name: "report.csv".to_owned(),
            }),
            UserContentBlock::RuntimeArchive(TextBlock {
                text: "SECRET_ARCHIVE_INSTRUCTION".to_owned(),
            }),
        ],
        source: UserSource::Human,
        kind: InboundKind::Message,
        timestamp: Some(Utc::now()),
    }));
    harness.append(&assistant_msg(
        "a1",
        vec![
            AssistantContentBlock::Reasoning(ReasoningBlock {
                origin: None,
                text: Some("SECRET_CHAIN_OF_THOUGHT".to_owned()),
                provider_state: None,
            }),
            AssistantContentBlock::Text(TextBlock {
                text: "public reply".to_owned(),
            }),
            AssistantContentBlock::Refusal(RefusalBlock {
                text: "declined".to_owned(),
            }),
            AssistantContentBlock::ToolCall(ToolCall {
                id: ToolCallId::new("tc_1"),
                tool_id: ToolId::new("tool-read"),
                name: "read".to_owned(),
                arguments: json!({"path": "README.md"}),
                arguments_error: None,
            }),
        ],
    ));
    let existing_ref = FileReference {
        artifact_id: ArtifactId::new("art_existing"),
        name: Some("out.txt".to_owned()),
        mime_type: Some("text/plain".to_owned()),
        description: None,
    };
    harness.append(&tool_msg(
        "t1",
        "a1",
        3,
        "tc_1",
        "tool-read",
        "tool body",
        vec![existing_ref],
    ));
    harness.append(&user_msg("turn_cur", "current turn prompt"));
}

#[tokio::test]
async fn items_deduplicates_overlaps_excludes_reasoning_context_and_current_turn() {
    let harness = TestHarness::new();
    seed_mixed_history(&harness);

    let recall = harness.recall_ctx(TurnHistoryExclusion {
        excluded_message_ids: BTreeSet::from([MessageId::new("u1")]),
        current_turn_anchor_ids: vec![MessageId::new("turn_cur")],
    });
    let payload = json_payload(
        &harness
            .call(
                json!({
                    "mode": "items",
                    "message_ids": ["u2", "u2", "a1", "missing_id", "u1", "turn_cur", "ctx1"],
                    "around": 2
                }),
                Some(recall),
            )
            .await,
    );
    assert_within_budget(&payload);
    let dumped = serde_json::to_string(&payload).expect("serialize");
    for secret in [
        "SECRET_RUNTIME_CONTEXT",
        "SECRET_ARCHIVE_INSTRUCTION",
        "SECRET_CHAIN_OF_THOUGHT",
        "current turn prompt",
    ] {
        assert!(!dumped.contains(secret), "leaked {secret}");
    }
    assert!(!dumped.contains('\u{0007}'));

    let ids: Vec<&str> = payload["messages"]
        .as_array()
        .unwrap()
        .iter()
        .map(|m| m["message_id"].as_str().unwrap())
        .collect();
    assert_eq!(ids, vec!["u2", "a1", "t1"]);
    assert!(
        payload["messages"][0]["content"]
            .as_str()
            .unwrap()
            .contains("report.csv")
    );
    assert!(
        payload["messages"][1]["content"]
            .as_str()
            .unwrap()
            .contains("public reply")
    );
    assert!(
        payload["messages"][1]["content"]
            .as_str()
            .unwrap()
            .contains("[refusal] declined")
    );
    assert!(
        payload["messages"][1]["content"]
            .as_str()
            .unwrap()
            .contains("[tool_call read (tc_1)]")
    );
    assert_eq!(
        payload["messages"][2]["artifact_refs"][0]["artifact_id"],
        "art_existing"
    );

    let missing: Vec<&str> = payload["missing_ids"]
        .as_array()
        .unwrap()
        .iter()
        .map(|v| v.as_str().unwrap())
        .collect();
    assert_eq!(missing, vec!["missing_id", "u1", "turn_cur", "ctx1"]);
}

#[tokio::test]
async fn single_id_utf8_offset_reassembles_exactly_and_spills_oversized_tool_body() {
    let harness = TestHarness::new();
    let unit = "😀日本語-payload-line\n";
    let huge_body = unit.repeat(3_500);
    harness.append(&user_msg("before", "neighbor before"));
    harness.append(&assistant_msg(
        "a1",
        vec![AssistantContentBlock::ToolCall(ToolCall {
            id: ToolCallId::new("tc_t1"),
            tool_id: ToolId::new("tool-bash"),
            name: "bash".to_owned(),
            arguments: json!({"command": "echo big"}),
            arguments_error: None,
        })],
    ));
    harness.append(&tool_msg(
        "t1",
        "a1",
        0,
        "tc_t1",
        "tool-bash",
        &huge_body,
        Vec::new(),
    ));
    harness.append(&user_msg("after", "neighbor after"));

    let recall = harness.recall_ctx(TurnHistoryExclusion::default());
    let first_result = harness
        .call(
            json!({"mode": "items", "message_ids": ["t1"], "around": 1}),
            Some(recall.clone()),
        )
        .await;
    assert!(
        !first_result.artifacts.is_empty(),
        "oversized tool body must spill artifact"
    );
    let spilled_id = first_result.artifacts[0].artifact_id.clone();

    let artifact_bytes = harness
        .artifacts
        .read_bounded(&spilled_id)
        .expect("read spilled artifact");
    let artifact_json: Value = serde_json::from_slice(&artifact_bytes).expect("json");
    assert!(
        artifact_json["content"]
            .as_str()
            .unwrap()
            .contains(&huge_body)
    );

    let first = json_payload(&first_result);
    assert_within_budget(&first);
    assert_eq!(first["messages"].as_array().unwrap().len(), 1);
    assert_eq!(
        first["messages"][0]["artifact_refs"][0]["artifact_id"],
        spilled_id.as_str()
    );
    assert!(
        first["notes"]
            .as_array()
            .unwrap()
            .iter()
            .any(|n| n.as_str().unwrap().contains("Neighbor messages omitted"))
    );

    let mut reassembled = first["messages"][0]["content"].as_str().unwrap().to_owned();
    let mut next_offset = first["messages"][0]["next_offset"].as_u64();
    let mut chunks = 1usize;
    while let Some(offset) = next_offset {
        let page = json_payload(
            &harness
                .call(
                    json!({"mode": "items", "message_ids": ["t1"], "around": 1, "offset": offset}),
                    Some(recall.clone()),
                )
                .await,
        );
        assert_within_budget(&page);
        assert_eq!(page["messages"].as_array().unwrap().len(), 1);
        reassembled.push_str(page["messages"][0]["content"].as_str().unwrap());
        next_offset = page["messages"][0]["next_offset"].as_u64();
        chunks += 1;
        assert!(chunks < 20, "pagination failed to terminate");
    }
    let expected = format!("status: success (exit_code=0)\n{huge_body}");
    assert_eq!(reassembled, expected);

    let mid_emoji_offset = "status: success (exit_code=0)\n".len() + 1;
    let non_boundary = harness
        .call(
            json!({"mode": "items", "message_ids": ["t1"], "offset": mid_emoji_offset}),
            Some(recall.clone()),
        )
        .await;
    assert!(matches!(
        non_boundary.status,
        ToolExecutionStatus::Failed { .. }
    ));

    let oob = harness
        .call(
            json!({"mode": "items", "message_ids": ["t1"], "offset": expected.len()}),
            Some(recall),
        )
        .await;
    assert!(matches!(oob.status, ToolExecutionStatus::Failed { .. }));
}

#[tokio::test]
async fn escaped_range_continues_by_message_and_items_continue_by_utf8_byte() {
    let harness = TestHarness::new();
    let text = "😀雪\t\"\\\n".repeat(18_000);
    harness.append(&user_msg("large", &text));
    harness.append(&user_msg("next", "later"));
    let recall = harness.recall_ctx(TurnHistoryExclusion::default());
    let first = json_payload(
        &harness
            .call(json!({"mode":"range","limit":2}), Some(recall.clone()))
            .await,
    );
    assert_within_budget(&first);
    assert_eq!(first["messages"][0]["message_id"], "large");
    let mut assembled = first["messages"][0]["content"].as_str().unwrap().to_owned();
    let mut offset = first["messages"][0]["next_offset"].as_u64();
    assert!(offset.is_some());
    while let Some(start) = offset {
        assert_eq!(start, assembled.len() as u64);
        let page = json_payload(
            &harness
                .call(
                    json!({"mode":"items","message_ids":["large"],"offset":start}),
                    Some(recall.clone()),
                )
                .await,
        );
        assert_within_budget(&page);
        let content = page["messages"][0]["content"].as_str().unwrap();
        assert_ne!(content, "");
        assembled.push_str(content);
        offset = page["messages"][0]["next_offset"].as_u64();
    }
    assert_eq!(assembled, text);
    let next = json_payload(
        &harness
            .call(
                json!({"mode":"range","limit":2,"cursor":first["next_cursor"]}),
                Some(recall),
            )
            .await,
    );
    assert_eq!(next["messages"][0]["message_id"], "next");
    assert!(next["next_cursor"].is_null());
}

#[tokio::test]
async fn range_clamps_paginates_without_gaps_and_rejects_stale_or_mismatched_cursors() {
    let harness = TestHarness::new();
    for i in 1..=6 {
        harness.append(&user_msg(&format!("m{i}"), &format!("message {i}")));
    }
    let recall = harness.recall_ctx(TurnHistoryExclusion::default());

    let p1 = json_payload(
        &harness
            .call(
                json!({"mode": "range", "from_ordinal": 1, "to_ordinal": 99, "limit": 2}),
                Some(recall.clone()),
            )
            .await,
    );
    assert_within_budget(&p1);
    assert!(
        p1["notes"]
            .as_array()
            .unwrap()
            .iter()
            .any(|n| n.as_str().unwrap().contains("clamped"))
    );
    let cursor1 = p1["next_cursor"].as_str().unwrap().to_owned();

    let mismatch = harness
        .call(
            json!({"mode": "range", "from_ordinal": 2, "to_ordinal": 99, "limit": 2, "cursor": cursor1}),
            Some(recall.clone()),
        )
        .await;
    assert!(matches!(
        mismatch.status,
        ToolExecutionStatus::Failed { .. }
    ));

    let corrupt = harness
        .call(
            json!({"mode": "range", "cursor": "!!!not-base64!!!"}),
            Some(recall.clone()),
        )
        .await;
    assert!(matches!(corrupt.status, ToolExecutionStatus::Failed { .. }));

    let mut seen = Vec::new();
    let mut cursor = Some(cursor1.clone());
    seen.extend(
        p1["messages"]
            .as_array()
            .unwrap()
            .iter()
            .map(|m| m["message_id"].as_str().unwrap().to_owned()),
    );
    while let Some(c) = cursor {
        let page = json_payload(
            &harness
                .call(
                    json!({"mode": "range", "from_ordinal": 1, "to_ordinal": 99, "limit": 2, "cursor": c}),
                    Some(recall.clone()),
                )
                .await,
        );
        assert_within_budget(&page);
        seen.extend(
            page["messages"]
                .as_array()
                .unwrap()
                .iter()
                .map(|m| m["message_id"].as_str().unwrap().to_owned()),
        );
        cursor = page["next_cursor"].as_str().map(str::to_owned);
    }
    assert_eq!(seen, vec!["m1", "m2", "m3", "m4", "m5", "m6"]);

    harness.append(&user_msg("m7", "message 7"));
    let stale = harness
        .call(
            json!({"mode": "range", "from_ordinal": 1, "to_ordinal": 99, "limit": 2, "cursor": cursor1}),
            Some(recall),
        )
        .await;
    assert!(matches!(stale.status, ToolExecutionStatus::Failed { .. }));
}

#[tokio::test]
async fn tail_distinguishes_uncompacted_empty_retired_and_non_contiguous_retirement() {
    let harness = TestHarness::new();
    for i in 1..=5 {
        harness.append(&user_msg(&format!("m{i}"), &format!("msg {i}")));
    }
    let recall = harness.recall_ctx(TurnHistoryExclusion::default());

    let uncompacted = json_payload(
        &harness
            .call(json!({"mode": "tail"}), Some(recall.clone()))
            .await,
    );
    assert_eq!(uncompacted["tail_status"], "no_compaction");
    assert_eq!(uncompacted["messages"].as_array().unwrap().len(), 0);
    assert_ne!(uncompacted["notes"].as_array().unwrap().len(), 0);

    harness.commit_checkpoint("cp_empty", 5, 5..5);
    let empty_retired = json_payload(
        &harness
            .call(json!({"mode": "tail"}), Some(recall.clone()))
            .await,
    );
    assert_eq!(empty_retired["tail_status"], "empty_retired_set");
    assert_eq!(empty_retired["messages"].as_array().unwrap().len(), 0);

    harness.commit_checkpoint("cp_non_contig", 1, 1..3);
    let retired = json_payload(
        &harness
            .call(json!({"mode": "tail", "count": 5}), Some(recall))
            .await,
    );
    assert_within_budget(&retired);
    assert_eq!(retired["tail_status"], "available");
    let ids: Vec<&str> = retired["messages"]
        .as_array()
        .unwrap()
        .iter()
        .map(|m| m["message_id"].as_str().unwrap())
        .collect();
    assert_eq!(ids, vec!["m2", "m3"]);
}

#[tokio::test]
async fn tampered_read_cursor_is_rejected() {
    use base64::Engine as _;
    use base64::engine::general_purpose::URL_SAFE_NO_PAD;

    let harness = TestHarness::new();
    for i in 1..=5 {
        harness.append(&user_msg(&format!("m{i}"), &format!("message {i}")));
    }
    let recall = harness.recall_ctx(TurnHistoryExclusion::default());
    let p1 = json_payload(
        &harness
            .call(json!({"mode": "range", "limit": 1}), Some(recall.clone()))
            .await,
    );
    let cursor = p1["next_cursor"].as_str().unwrap();
    let (payload_b64, mac_b64) = cursor.split_once('.').expect("signed cursor format");
    let mut payload: Value =
        serde_json::from_slice(&URL_SAFE_NO_PAD.decode(payload_b64).expect("decode"))
            .expect("json");
    payload["after_ordinal"] = Value::from(4);
    let bad_ordinal = format!(
        "{}.{mac_b64}",
        URL_SAFE_NO_PAD.encode(serde_json::to_vec(&payload).unwrap())
    );
    let truncated_sig = format!("{payload_b64}.{}", &mac_b64[..mac_b64.len() - 2]);
    let unsigned = payload_b64.to_owned();

    for tampered in [bad_ordinal, truncated_sig, unsigned] {
        let res = harness
            .call(
                json!({"mode": "range", "limit": 1, "cursor": tampered}),
                Some(recall.clone()),
            )
            .await;
        let ToolExecutionStatus::Failed { error } = res.status else {
            panic!("expected tampered read cursor rejection");
        };
        assert!(
            error.contains("invalid conversation_read cursor"),
            "{error}"
        );
    }
}

#[tokio::test]
async fn oversized_tool_body_spills_consistently_across_all_read_modes() {
    let harness = TestHarness::new();
    let body = "tool-output-".repeat(3_400);
    assert!(body.len() > 32 * 1024 && body.len() < 42 * 1024);

    harness.append(&user_msg("u1", "before tool"));
    harness.append(&assistant_msg(
        "a1",
        vec![AssistantContentBlock::ToolCall(ToolCall {
            id: ToolCallId::new("tc_spill"),
            tool_id: ToolId::new("tool-bash"),
            name: "bash".to_owned(),
            arguments: json!({"command": "cat big"}),
            arguments_error: None,
        })],
    ));
    harness.append(&tool_msg(
        "t_spill",
        "a1",
        0,
        "tc_spill",
        "tool-bash",
        &body,
        Vec::new(),
    ));
    harness.commit_checkpoint("cp_spill", 0, 0..3);
    let recall = harness.recall_ctx(TurnHistoryExclusion::default());

    for (label, args) in [
        (
            "neighbor",
            json!({"mode": "items", "message_ids": ["a1"], "around": 1}),
        ),
        (
            "single_item",
            json!({"mode": "items", "message_ids": ["t_spill"]}),
        ),
        (
            "multi_items",
            json!({"mode": "items", "message_ids": ["u1", "t_spill"]}),
        ),
        (
            "range",
            json!({"mode": "range", "from_ordinal": 1, "to_ordinal": 3}),
        ),
        ("tail", json!({"mode": "tail", "count": 3})),
    ] {
        let result = harness.call(args, Some(recall.clone())).await;
        assert!(
            !result.artifacts.is_empty(),
            "{label} must attach spilled artifact to ToolExecutionResult.artifacts"
        );
        let spilled_id = result.artifacts[0].artifact_id.clone();
        let bytes = harness
            .artifacts
            .read_bounded(&spilled_id)
            .expect("read spilled artifact");
        let artifact_json: Value = serde_json::from_slice(&bytes).expect("artifact json");
        assert!(artifact_json["content"].as_str().unwrap().contains(&body));

        let payload = json_payload(&result);
        assert_within_budget(&payload);
        let tool_entry = payload["messages"]
            .as_array()
            .unwrap()
            .iter()
            .find(|m| m["message_id"] == "t_spill")
            .unwrap_or_else(|| panic!("{label} missing t_spill"));
        assert!(
            tool_entry["artifact_refs"]
                .as_array()
                .unwrap()
                .iter()
                .any(|r| r["artifact_id"] == spilled_id.as_str()),
            "{label} missing spilled artifact_ref on message"
        );
    }
}

#[tokio::test]
async fn long_tail_includes_continuation_in_the_response_budget() {
    let harness = TestHarness::new();
    harness.append(&user_msg("msg_0123456789abcdef", &"x".repeat(50_000)));
    harness.commit_checkpoint("cp_long", 0, 0..1);
    let recall = harness.recall_ctx(TurnHistoryExclusion::default());
    let payload = json_payload(&harness.call(json!({"mode": "tail"}), Some(recall)).await);
    assert_within_budget(&payload);
    let message = &payload["messages"][0];
    assert_eq!(message["truncated"], true);
    assert_eq!(
        message["next_offset"],
        message["content"].as_str().unwrap().len()
    );
}
