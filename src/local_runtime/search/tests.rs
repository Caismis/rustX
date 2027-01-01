use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::sync::Arc;
use std::time::Duration;

use rustx_identity::{
    ArtifactId, CheckpointId, ConversationId, MessageId, SessionId, SessionNodeId, ToolCallId,
    ToolId,
};
use rustx_session::history::{
    CompactionRetirement, ConversationHistoryScope, LineageSegment, PhysicalMessageRecord,
    RetiredPartition,
};
use rustx_transcript::message::content::{
    FileReference, ImageReference, TextBlock, UploadedFileRef,
};
use rustx_transcript::message::types::{
    AssistantContentBlock, AssistantMessageBlock, ContentBlockIndex, ContextKind, InboundKind,
    MessageBlock, ReasoningBlock, RefusalBlock, ToolCallOccurrenceRef, ToolMessageBlock,
    UserContentBlock, UserMessageBlock, UserSource,
};
use rustx_transcript::tools::session_files::{SessionFileReference, SessionFileScope};
use rustx_transcript::tools::types::{
    CODE_MODE_TOOL_ID, ToolCall, ToolExecutionResult, ToolExecutionStatus, ToolResultContent,
};
use serde_json::json;
use tempfile::TempDir;

use super::{
    APPLICATION_ID, BatchApplyOutcome, ConversationSearchScope, CrossSessionSearchScope,
    DocumentPartKind, ExtractedSearchDocument, GAP_TOKEN, LineageEdge, LineageVisibility,
    MAX_QUERY_BYTES, MAX_QUERY_TERMS, PrecheckTermMatch, QueryPolicy, RankingMode,
    RetirementFilter, RewindOutcome, SearchError, SearchExcerpt, SearchIndexStore,
    SearchMessageRole, SearchQueryRequest, SearchScope, TOKEN_BREAK, ToolOccurrenceAnchor,
    USER_VERSION, build_plain_excerpt, compile_query, excluded_recall_tool_occurrence,
    extract_documents, is_cjk_char, redact_secrets, split_cjk,
};

fn uuid_v7_from_tag(tag: &str) -> String {
    let mut bytes = [0u8; 16];
    for (idx, b) in tag.bytes().enumerate() {
        bytes[idx % 16] ^= b.rotate_left(u32::try_from(idx % 8).expect("mod 8"));
        bytes[(idx + 7) % 16] = bytes[(idx + 7) % 16].wrapping_add(b.wrapping_mul(31));
    }
    bytes[6] = (bytes[6] & 0x0f) | 0x70;
    bytes[8] = (bytes[8] & 0x3f) | 0x80;
    uuid::Uuid::from_bytes(bytes).to_string()
}

fn session(id: &str) -> SessionId {
    SessionId::new(format!("ses_{}", uuid_v7_from_tag(id)))
}

fn conv(id: &str) -> ConversationId {
    ConversationId::new(format!("conv_{}", uuid_v7_from_tag(id)))
}

fn node(id: &str) -> SessionNodeId {
    SessionNodeId::new(format!("node_{}", uuid_v7_from_tag(id)))
}

fn msg(id: &str) -> MessageId {
    MessageId::new(id)
}

fn make_doc(
    session_id: &str,
    conversation_id: &str,
    entry_id: u64,
    committed_at_ms: i64,
    plain_text: &str,
) -> ExtractedSearchDocument {
    let message_id = msg(&format!("m-{session_id}-{conversation_id}-{entry_id}"));
    ExtractedSearchDocument {
        session_id: session(session_id),
        source_conversation_id: conv(conversation_id),
        entry_id,
        message_ordinal: entry_id,
        message_id: message_id.clone(),
        anchor_message_id: message_id,
        committed_at_ms,
        role: SearchMessageRole::User,
        part_kind: DocumentPartKind::Text,
        part_index: 0,
        tool_name: None,
        tool_id: None,
        tool_call_id: None,
        tool_occurrence: None,
        plain_text: plain_text.to_owned(),
    }
}

fn apply_docs(
    store: &SearchIndexStore,
    session_id: &str,
    conversation_id: &str,
    after_entry_id: u64,
    examined_through: u64,
    documents: Vec<ExtractedSearchDocument>,
) -> BatchApplyOutcome {
    let rev = store.current_revision().expect("revision");
    store
        .apply_batch(
            &super::IndexBatch {
                session_id: session(session_id),
                conversation_id: conv(conversation_id),
                index_epoch: rev.index_epoch,
                expected_generation: 0,
                after_entry_id,
                examined_through,
                documents,
                excluded_tool_occurrences: Vec::new(),
            },
            |_| true,
        )
        .expect("apply_batch")
}

pub(super) fn uncompacted_scope(
    session_id: &str,
    conversation_id: &str,
    readable_end_entry: u64,
    readable_end_ordinal: u64,
) -> ConversationSearchScope {
    ConversationSearchScope {
        session_id: session(session_id),
        history: ConversationHistoryScope {
            conversation_id: conv(conversation_id),
            checkpoint_id: None,
            readable_end_entry,
            readable_end_ordinal,
            segments: vec![LineageSegment {
                conversation_id: conv(conversation_id),
                entry_through: readable_end_entry,
                is_local: true,
            }],
            retirement: CompactionRetirement::NoCompaction,
        },
        before_ordinal: None,
        retirement_filter: RetirementFilter::AllVisible,
        roles: None,
        include_tools: true,
        since_ms: None,
        until_ms: None,
        exclude_message_ids: Vec::new(),
    }
}

fn search_req(query: &str, policy: QueryPolicy, scope: SearchScope) -> SearchQueryRequest {
    SearchQueryRequest {
        query: query.to_owned(),
        policy,
        ranking: RankingMode::StrictBm25,
        scope,
        offset: 0,
        limit: 20,
        include_month_buckets: false,
        expected_revision: None,
    }
}

fn assert_valid_highlights(excerpt: &SearchExcerpt) {
    assert!(!excerpt.text.contains(TOKEN_BREAK));
    assert!(!excerpt.text.contains(GAP_TOKEN));
    assert!(!excerpt.text.contains('\u{E001}'));
    assert!(!excerpt.text.contains('\u{E002}'));
    let mut prev_end = 0;
    for (idx, span) in excerpt.highlights.iter().enumerate() {
        assert!(span.start < span.end, "empty span {span:?}");
        assert!(
            span.end <= excerpt.text.len(),
            "span {span:?} out of bounds"
        );
        assert!(excerpt.text.is_char_boundary(span.start));
        assert!(excerpt.text.is_char_boundary(span.end));
        if idx > 0 {
            assert!(span.start >= prev_end, "overlapping spans");
        }
        prev_end = span.end;
    }
}

fn make_record(
    conversation_id: &str,
    entry_id: u64,
    ordinal: u64,
    committed_at_ms: i64,
    message: MessageBlock,
    programmatic_child_tool_ids: BTreeMap<ContentBlockIndex, Vec<ToolId>>,
) -> PhysicalMessageRecord {
    PhysicalMessageRecord {
        source_conversation_id: conv(conversation_id),
        entry_id,
        message_ordinal: ordinal,
        message_id: message.id().clone(),
        committed_at_ms,
        message,
        programmatic_child_tool_ids,
    }
}

pub(super) fn empty_tool_result(status: ToolExecutionStatus) -> ToolExecutionResult {
    ToolExecutionResult {
        todo_effects: Vec::new(),
        workflow: None,
        status,
        content: Vec::new(),
        duration_ms: 10,
        exit_code: None,
        artifacts: Vec::new(),
        deliveries: Vec::new(),
        truncation: None,
        managed_output: None,
    }
}

fn seed_unicode_store(dir: &TempDir) -> (SearchIndexStore, SearchScope) {
    let store = SearchIndexStore::open_or_create(&dir.path().join("index.sqlite")).expect("open");
    let ts = 1_766_928_000_000_i64;
    let docs = vec![
        make_doc("s1", "c1", 1, ts, "Rust异步编程2026指南"),
        make_doc("s1", "c1", 2, ts + 1, "数据压缩算法很好"),
        make_doc("s1", "c1", 3, ts + 2, "解压，缩小体积"),
        make_doc("s1", "c1", 4, ts + 3, "おいしいラーメンを食べた"),
        make_doc("s1", "c1", 5, ts + 4, "ｵｲｼｲﾗｰﾒﾝを食べた"),
        make_doc("s1", "c1", 6, ts + 5, "か\u{3099}っこうに行く"),
        make_doc("s1", "c1", 7, ts + 6, "cafe\u{0301} latté menu"),
        make_doc(
            "s1",
            "c1",
            8,
            ts + 7,
            "literal <mark>tag</mark> \u{001F} \u{E000}gap\u{E000} \u{E001}fake\u{E002} \u{FDD0} end",
        ),
        make_doc("s1", "c1", 9, ts + 8, "foo_bar baz hello"),
    ];
    apply_docs(&store, "s1", "c1", 0, 9, docs);
    (
        store,
        SearchScope::Conversation(Box::new(uncompacted_scope("s1", "c1", 9, 9))),
    )
}

#[test]
fn cjk_unicode_gaps_and_combining_marks() {
    let dir = TempDir::new().expect("tempdir");
    let (store, scope) = seed_unicode_store(&dir);

    let mixed = store
        .search(&search_req(
            "Rust异步编程2026",
            QueryPolicy::Strict,
            scope.clone(),
        ))
        .expect("mixed search");
    assert_eq!(mixed.total_unique_messages, 1);
    assert_eq!(mixed.hits[0].entry_id, 1);
    assert_valid_highlights(&mixed.hits[0].excerpt);
    assert_ne!(mixed.hits[0].excerpt.highlights, []);

    for policy in [QueryPolicy::Strict, QueryPolicy::Relaxed] {
        let query = if matches!(policy, QueryPolicy::Strict) {
            "压缩"
        } else {
            "压缩 missingword"
        };
        let page = store
            .search(&search_req(query, policy, scope.clone()))
            .expect("cjk gap search");
        assert_eq!(
            page.hits.iter().map(|h| h.entry_id).collect::<Vec<_>>(),
            vec![2]
        );
        assert_eq!(page.relaxed_applied, matches!(policy, QueryPolicy::Relaxed));
        let highlighted: String = page.hits[0]
            .excerpt
            .highlights
            .iter()
            .map(|sp| &page.hits[0].excerpt.text[sp.start..sp.end])
            .collect();
        assert_eq!(highlighted, "压缩");
        assert_valid_highlights(&page.hits[0].excerpt);
    }

    for (query, expected_entry) in [
        ("ラーメン", 4),
        ("ﾗｰﾒﾝ", 5),
        ("がっこう", 6),
        ("café", 7),
        ("cafe\u{0301}", 7),
        ("foo_bar", 9),
    ] {
        let page = store
            .search(&search_req(query, QueryPolicy::Strict, scope.clone()))
            .expect("unicode search");
        assert_eq!(
            page.hits.iter().map(|h| h.entry_id).collect::<Vec<_>>(),
            vec![expected_entry],
            "query={query}"
        );
        assert_valid_highlights(&page.hits[0].excerpt);
    }

    assert!(split_cjk("解压，缩小").contains(GAP_TOKEN));
    assert!(split_cjk("\u{0301}a").contains('\u{0301}'));
}

#[test]
fn query_injection_limits_and_marker_safety() {
    let dir = TempDir::new().expect("tempdir");
    let (store, scope) = seed_unicode_store(&dir);

    let marker = store
        .search(&search_req("fake", QueryPolicy::Strict, scope.clone()))
        .expect("marker collision");
    assert_eq!(
        marker.hits.iter().map(|h| h.entry_id).collect::<Vec<_>>(),
        vec![8]
    );
    assert!(marker.hits[0].excerpt.text.contains("<mark>tag</mark>"));
    assert!(marker.hits[0].excerpt.text.contains('\u{FDD0}'));
    assert_valid_highlights(&marker.hits[0].excerpt);

    for raw in [
        "foo\0bar",
        "\"unclosed phrase",
        "NEAR",
        "foo NEAR bar",
        "hello NOT baz",
        "indexed_text:hello",
        "(hello)",
        "OR hello OR",
        "baz^",
    ] {
        let _ = store
            .search(&search_req(raw, QueryPolicy::Strict, scope.clone()))
            .unwrap_or_else(|err| panic!("query `{raw}` failed: {err}"));
    }
    assert_eq!(
        store
            .search(&search_req(
                "indexed_text:hello",
                QueryPolicy::Strict,
                scope.clone()
            ))
            .expect("column injection")
            .total_unique_messages,
        0
    );
    assert_eq!(
        store
            .search(&search_req(
                "hello NOT absent",
                QueryPolicy::Strict,
                scope.clone()
            ))
            .expect("NOT literal")
            .total_unique_messages,
        0
    );
    let prefix = store
        .search(&search_req("压*", QueryPolicy::Strict, scope))
        .expect("cjk prefix");
    assert!(prefix.hits.iter().any(|h| h.entry_id == 2));

    assert!(matches!(
        compile_query(&"a".repeat(MAX_QUERY_BYTES + 1)),
        Err(SearchError::QueryTooLarge { .. })
    ));
    assert!(matches!(
        compile_query(&vec!["term"; MAX_QUERY_TERMS + 1].join(" ")),
        Err(SearchError::QueryTooLarge { .. })
    ));

    let long_marked = format!(
        "{}\u{E001}s\u{E002}压{TOKEN_BREAK}缩\u{E002}s\u{E001}{}",
        "前".repeat(80),
        "后".repeat(80)
    );
    let clipped = build_plain_excerpt(&long_marked, "\u{E001}s\u{E002}", "\u{E002}s\u{E001}", 40);
    assert!(clipped.text.starts_with('…') && clipped.text.ends_with('…'));
    let hit_text: String = clipped
        .highlights
        .iter()
        .map(|sp| &clipped.text[sp.start..sp.end])
        .collect();
    assert_eq!(hit_text, "压缩");
    assert_valid_highlights(&clipped);
}

#[test]
fn extraction_user_and_context_allowlist() {
    let user_msg = MessageBlock::User(UserMessageBlock {
        id: msg("u1"),
        content: vec![
            UserContentBlock::Text(TextBlock {
                text: "please check report".to_owned(),
            }),
            UserContentBlock::UploadedFile(UploadedFileRef {
                batch_id: "b1".to_owned(),
                name: "quarterly.pdf".to_owned(),
            }),
            UserContentBlock::File(FileReference {
                artifact_id: ArtifactId::new("a1"),
                name: Some("summary.csv".to_owned()),
                mime_type: Some("text/csv".to_owned()),
                description: None,
            }),
            UserContentBlock::RuntimeArchive(TextBlock {
                text: "SECRET_ARCHIVE_TEXT".to_owned(),
            }),
            UserContentBlock::Image(ImageReference {
                artifact_id: ArtifactId::new("img1"),
                alt: Some("IMG_ALT_IGNORED".to_owned()),
            }),
        ],
        source: UserSource::Human,
        kind: InboundKind::Message,
        timestamp: None,
    });
    let user_docs = extract_documents(
        &session("s1"),
        &make_record("c1", 1, 1, 100, user_msg, BTreeMap::new()),
    );
    assert_eq!(
        user_docs
            .iter()
            .map(|d| (d.part_kind, d.plain_text.as_str()))
            .collect::<Vec<_>>(),
        vec![
            (DocumentPartKind::Text, "please check report"),
            (DocumentPartKind::UploadName, "quarterly.pdf"),
            (DocumentPartKind::UploadName, "summary.csv"),
        ]
    );

    let context_msg = MessageBlock::User(UserMessageBlock {
        id: msg("ctx1"),
        content: vec![UserContentBlock::Text(TextBlock {
            text: "runtime context ignored".to_owned(),
        })],
        source: UserSource::Runtime,
        kind: InboundKind::Context(ContextKind::NativeEnvironment),
        timestamp: None,
    });
    assert_eq!(
        extract_documents(
            &session("s1"),
            &make_record("c1", 2, 2, 101, context_msg, BTreeMap::new())
        ),
        []
    );
}

#[allow(clippy::too_many_lines)]
#[test]
fn extraction_assistant_redaction_recall_and_dedup() {
    let assistant_msg = MessageBlock::Assistant(AssistantMessageBlock {
        id: msg("a1"),
        aborted: false,
        content: vec![
            AssistantContentBlock::Text(TextBlock {
                text: "running checks".to_owned(),
            }),
            AssistantContentBlock::Reasoning(ReasoningBlock {
                origin: None,
                text: Some("PRIVATE_REASONING".to_owned()),
                provider_state: None,
            }),
            AssistantContentBlock::ToolCall(ToolCall {
                id: ToolCallId::new("tc-bash"),
                tool_id: ToolId::new("tool-bash"),
                name: "bash".to_owned(),
                arguments: json!({
                    "command": "curl -H 'Authorization: Bearer supersecret' https://example.com",
                    "description": "check API with Bearer tok123 and sk-live999999 and API_KEY=mysecret"
                }),
                arguments_error: None,
            }),
            AssistantContentBlock::ToolCall(ToolCall {
                id: ToolCallId::new("tc-write"),
                tool_id: ToolId::new("tool-write"),
                name: "write".to_owned(),
                arguments: json!({"path": "src/main.rs", "content": "PRIVATE_FILE_CONTENT"}),
                arguments_error: None,
            }),
            AssistantContentBlock::ToolCall(ToolCall {
                id: ToolCallId::new("tc-mcp"),
                tool_id: ToolId::new("mcp.custom"),
                name: "custom_lookup".to_owned(),
                arguments: json!({"secret_arg": "DO_NOT_INDEX_MCP_ARG"}),
                arguments_error: None,
            }),
            AssistantContentBlock::ToolCall(ToolCall {
                id: ToolCallId::new("tc-recall-direct"),
                tool_id: ToolId::new("native.conversation_search"),
                name: "conversation_search".to_owned(),
                arguments: json!({"query": "RECALL_DIRECT"}),
                arguments_error: None,
            }),
            AssistantContentBlock::ToolCall(ToolCall {
                id: ToolCallId::new("tc-cm-child"),
                tool_id: ToolId::new(CODE_MODE_TOOL_ID),
                name: "run_code".to_owned(),
                arguments: json!({"description": "benign label", "code": "return 1;"}),
                arguments_error: None,
            }),
            AssistantContentBlock::ToolCall(ToolCall {
                id: ToolCallId::new("tc-cm-script"),
                tool_id: ToolId::new(CODE_MODE_TOOL_ID),
                name: "run_code".to_owned(),
                arguments: json!({"description": "script recall", "code": "await tools.conversation_read({id: 'x'})"}),
                arguments_error: None,
            }),
            AssistantContentBlock::Refusal(RefusalBlock {
                text: "cannot comply".to_owned(),
            }),
        ],
    });
    let mut children = BTreeMap::new();
    children.insert(
        ContentBlockIndex::new(6),
        vec![ToolId::new("native.conversation_search")],
    );
    let docs = extract_documents(
        &session("s1"),
        &make_record("c1", 3, 3, 102, assistant_msg, children),
    );
    let texts: Vec<&str> = docs.iter().map(|d| d.plain_text.as_str()).collect();
    for forbidden in [
        "PRIVATE_REASONING",
        "curl",
        "supersecret",
        "tok123",
        "sk-live999999",
        "mysecret",
        "PRIVATE_FILE_CONTENT",
        "DO_NOT_INDEX_MCP_ARG",
        "RECALL_DIRECT",
        "benign label",
        "script recall",
    ] {
        assert!(
            !texts.iter().any(|t| t.contains(forbidden)),
            "leaked {forbidden}"
        );
    }
    let bash_doc = docs
        .iter()
        .find(|d| d.tool_call_id.as_ref().map(ToolCallId::as_str) == Some("tc-bash"))
        .expect("bash");
    assert_eq!(
        bash_doc.tool_occurrence.as_ref().unwrap().block_index,
        ContentBlockIndex::new(2)
    );
    assert!(bash_doc.plain_text.contains("[REDACTED]"));
    let write_doc = docs
        .iter()
        .find(|d| d.tool_call_id.as_ref().map(ToolCallId::as_str) == Some("tc-write"))
        .expect("write");
    assert_eq!(write_doc.plain_text, "write src/main.rs");
    assert_eq!(
        write_doc.tool_occurrence.as_ref().unwrap().block_index,
        ContentBlockIndex::new(3)
    );
    let mcp_doc = docs
        .iter()
        .find(|d| d.tool_call_id.as_ref().map(ToolCallId::as_str) == Some("tc-mcp"))
        .expect("mcp");
    assert_eq!(mcp_doc.plain_text, "custom_lookup");

    let dir = TempDir::new().expect("tempdir");
    let store = SearchIndexStore::open_or_create(&dir.path().join("index.sqlite")).expect("open");
    apply_docs(&store, "s1", "c1", 0, 3, docs);
    let page = store
        .search(&search_req(
            "check OR write",
            QueryPolicy::Strict,
            SearchScope::Conversation(Box::new(uncompacted_scope("s1", "c1", 3, 3))),
        ))
        .expect("dedup");
    assert_eq!(page.total_unique_messages, 1);
    assert_eq!(page.hits[0].message_id, msg("a1"));
    assert_eq!(page.hits[0].anchor_message_id, msg("a1"));
}

#[test]
fn extraction_tool_result_identity_and_secret_redaction() {
    let mut result = empty_tool_result(ToolExecutionStatus::Failed {
        error: "boom sk-secret9999".to_owned(),
    });
    result.content = vec![ToolResultContent::Text(TextBlock {
        text: "RAW_STDOUT_NEVER_INDEXED".to_owned(),
    })];
    result.artifacts.push(FileReference {
        artifact_id: ArtifactId::new("art1"),
        name: Some("trace.log".to_owned()),
        mime_type: None,
        description: None,
    });
    result.deliveries.push(SessionFileReference {
        scope: SessionFileScope {
            conversation_id: conv("c1"),
            device: "1".to_owned(),
            inode: "2".to_owned(),
        },
        snapshot: None,
        path: "out/report.md".to_owned(),
        name: "report.md".to_owned(),
        description: None,
        mime_type: "text/markdown".to_owned(),
    });
    let tool_msg = MessageBlock::Tool(ToolMessageBlock {
        id: msg("t1"),
        occurrence: ToolCallOccurrenceRef::new(msg("a1"), ContentBlockIndex::new(2)),
        tool_call_id: ToolCallId::new("tc-bash"),
        tool_id: ToolId::new("tool-bash"),
        result: Arc::new(result),
    });
    let tool_docs = extract_documents(
        &session("s1"),
        &make_record("c1", 4, 4, 103, tool_msg, BTreeMap::new()),
    );
    assert_eq!(tool_docs.len(), 1);
    assert_eq!(tool_docs[0].message_id, msg("t1"));
    assert_eq!(tool_docs[0].anchor_message_id, msg("a1"));
    assert_eq!(tool_docs[0].part_kind, DocumentPartKind::ToolResult);
    assert_eq!(
        tool_docs[0].tool_occurrence.as_ref().unwrap().block_index,
        ContentBlockIndex::new(2)
    );
    assert!(!tool_docs[0].plain_text.contains("RAW_STDOUT_NEVER_INDEXED"));
    assert!(!tool_docs[0].plain_text.contains("sk-secret9999"));
    assert!(
        tool_docs[0].plain_text.contains("trace.log")
            && tool_docs[0].plain_text.contains("report.md")
    );

    let mut recall_result = empty_tool_result(ToolExecutionStatus::Failed {
        error: "failed".to_owned(),
    });
    recall_result.content = vec![ToolResultContent::Json {
        value: json!({"tool": "conversation_search", "hits": []}),
    }];
    let recall_msg = MessageBlock::Tool(ToolMessageBlock {
        id: msg("t2"),
        occurrence: ToolCallOccurrenceRef::new(msg("a1"), ContentBlockIndex::new(6)),
        tool_call_id: ToolCallId::new("tc-cm-child"),
        tool_id: ToolId::new(CODE_MODE_TOOL_ID),
        result: Arc::new(recall_result),
    });
    assert_eq!(
        extract_documents(
            &session("s1"),
            &make_record("c1", 5, 5, 104, recall_msg, BTreeMap::new())
        ),
        []
    );

    assert!(!redact_secrets("Bearer abcdef").contains("abcdef"));
    assert!(!redact_secrets("https://alice:pw@example.com").contains("pw"));
    assert!(!redact_secrets("DB_PASSWORD=hunter2").contains("hunter2"));
    assert!(!redact_secrets("ghp_1234567890").contains("1234567890"));
    assert!(!redact_secrets("AKIA12345678").contains("12345678"));
}

#[allow(clippy::too_many_lines)]
#[test]
fn scope_before_limit_months_recency_and_frequencies() {
    let dir = TempDir::new().expect("tempdir");
    let store = SearchIndexStore::open_or_create(&dir.path().join("index.sqlite")).expect("open");
    let jan_ts = 1_735_689_600_000_i64;
    let mar_ts = 1_740_787_200_000_i64;
    let now_ts = mar_ts + 86_400_000;

    apply_docs(
        &store,
        "other-session",
        "c-other",
        0,
        1,
        vec![make_doc(
            "other-session",
            "c-other",
            1,
            mar_ts,
            "needle needle needle needle",
        )],
    );
    apply_docs(
        &store,
        "s1",
        "c-sibling",
        0,
        1,
        vec![make_doc(
            "s1",
            "c-sibling",
            1,
            mar_ts,
            "needle needle needle needle",
        )],
    );
    apply_docs(
        &store,
        "s1",
        "c1",
        0,
        5,
        vec![
            make_doc("s1", "c1", 1, jan_ts, "needle rareterm alpha"),
            make_doc("s1", "c1", 2, jan_ts + 1000, "needle common alpha"),
            make_doc("s1", "c1", 3, mar_ts, "needle common beta"),
            make_doc("s1", "c1", 4, mar_ts + 1000, "needle common beta extra"),
            make_doc(
                "s1",
                "c1",
                5,
                mar_ts + 2000,
                "rareterm filler filler filler filler filler filler filler filler filler",
            ),
        ],
    );

    let active_through_base = BTreeSet::from([2]);
    let mut scope = uncompacted_scope("s1", "c1", 4, 4);
    scope.history.checkpoint_id = Some(CheckpointId::new("cp1"));
    scope.history.retirement = CompactionRetirement::Compacted {
        checkpoint_id: CheckpointId::new("cp1"),
        base_frontier: 3,
        retired_entry_ends: BTreeMap::from([(conv("c1"), 3)]),
        retired_partition: RetiredPartition::NonContiguous {
            base_frontier: 3,
            active_through_base,
        },
    };
    scope.retirement_filter = RetirementFilter::RetiredOnly;

    let mut req = search_req(
        "needle",
        QueryPolicy::Strict,
        SearchScope::Conversation(Box::new(scope.clone())),
    );
    req.limit = 1;
    req.include_month_buckets = true;
    req.ranking = RankingMode::RecencyWeightedBm25 {
        now_ms: now_ts,
        half_life_days: 7.0,
    };
    let page = store.search(&req).expect("retired search");
    assert_eq!(page.total_unique_messages, 2);
    assert!(page.has_more);
    assert_eq!(page.hits[0].entry_id, 3);
    assert_eq!(
        page.by_month,
        BTreeMap::from([("2025-01".to_owned(), 1), ("2025-03".to_owned(), 1)])
    );

    let mut active_scope = scope.clone();
    active_scope.retirement_filter = RetirementFilter::ActiveOnly;
    let active_page = store
        .search(&search_req(
            "needle",
            QueryPolicy::Strict,
            SearchScope::Conversation(Box::new(active_scope)),
        ))
        .expect("active");
    assert_eq!(
        active_page
            .hits
            .iter()
            .map(|h| h.entry_id)
            .collect::<BTreeSet<_>>(),
        BTreeSet::from([2, 4])
    );

    let freqs = store
        .count_term_message_frequencies(
            &scope,
            &[
                "needle".to_owned(),
                "rareterm".to_owned(),
                "missing".to_owned(),
            ],
        )
        .expect("freqs");
    assert_eq!(
        freqs.counts,
        BTreeMap::from([
            ("missing".to_owned(), 0),
            ("needle".to_owned(), 2),
            ("rareterm".to_owned(), 1)
        ])
    );

    let cross = store
        .search(&SearchQueryRequest {
            query: "needle".to_owned(),
            policy: QueryPolicy::Strict,
            ranking: RankingMode::StrictBm25,
            scope: SearchScope::Sessions(CrossSessionSearchScope {
                navigable_sources: None,
                authorized_sessions: vec![session("s1")],
                include_tools: true,
                roles: None,
                since_ms: None,
                until_ms: None,
            }),
            offset: 0,
            limit: 2,
            include_month_buckets: false,
            expected_revision: None,
        })
        .expect("cross");
    assert_eq!(cross.total_unique_messages, 5);
    assert!(cross.hits.iter().all(|h| h.session_id == session("s1")));

    let mut visible = search_req(
        "needle",
        QueryPolicy::Strict,
        SearchScope::Sessions(CrossSessionSearchScope {
            authorized_sessions: vec![session("s1")],
            navigable_sources: Some(vec![(session("s1"), conv("c1"))]),
            include_tools: false,
            roles: None,
            since_ms: None,
            until_ms: None,
        }),
    );
    visible.limit = 1;
    let page = store.search(&visible).unwrap();
    assert_eq!(page.total_unique_messages, 4);
    assert_eq!(page.hits[0].source_conversation_id, conv("c1"));
    assert!(page.has_more);

    let mut relaxed_req = search_req(
        "rareterm missingword",
        QueryPolicy::Relaxed,
        SearchScope::Conversation(Box::new(uncompacted_scope("s1", "c1", 5, 5))),
    );
    relaxed_req.ranking = RankingMode::RecencyWeightedBm25 {
        now_ms: now_ts,
        half_life_days: 1.0,
    };
    let relaxed = store.search(&relaxed_req).expect("relaxed");
    assert!(relaxed.relaxed_applied);
    assert_eq!(relaxed.hits[0].entry_id, 1);

    let mut prefix_scope = uncompacted_scope("s1", "c1", 5, 5);
    prefix_scope.history.retirement = CompactionRetirement::Compacted {
        checkpoint_id: CheckpointId::new("cp2"),
        base_frontier: 2,
        retired_entry_ends: BTreeMap::from([(conv("c1"), 2)]),
        retired_partition: RetiredPartition::ContinuousPrefix {
            retired_before_ordinal: 3,
        },
    };
    prefix_scope.retirement_filter = RetirementFilter::RetiredOnly;
    prefix_scope.before_ordinal = Some(2);
    let prefix_page = store
        .search(&search_req(
            "needle",
            QueryPolicy::Strict,
            SearchScope::Conversation(Box::new(prefix_scope)),
        ))
        .expect("prefix");
    assert_eq!(
        prefix_page
            .hits
            .iter()
            .map(|h| h.entry_id)
            .collect::<Vec<_>>(),
        vec![1]
    );

    let mut stale = search_req(
        "needle",
        QueryPolicy::Strict,
        SearchScope::Conversation(Box::new(scope)),
    );
    stale.expected_revision = Some(super::IndexRevision {
        index_epoch: "wrong".to_owned(),
        revision: 0,
    });
    assert!(matches!(
        store.search(&stale),
        Err(SearchError::StaleRevision { .. })
    ));
}

#[allow(clippy::too_many_lines)]
#[test]
fn lifecycle_reopen_readonly_rebuild_and_transient_preserves_db() {
    let dir = TempDir::new().expect("tempdir");
    let db_path = dir.path().join("search/index.sqlite");
    let store = SearchIndexStore::open_or_create(&db_path).expect("create");
    let first_epoch = store.current_revision().expect("rev").index_epoch;
    apply_docs(
        &store,
        "s1",
        "c1",
        0,
        1,
        vec![make_doc("s1", "c1", 1, 1000, "persistent token")],
    );
    drop(store);

    let reopened = SearchIndexStore::open_or_create(&db_path).expect("reopen");
    assert_eq!(
        reopened.current_revision().expect("rev").index_epoch,
        first_epoch
    );
    let ro = SearchIndexStore::open_readonly(&db_path).expect("open_readonly");
    assert_eq!(
        ro.search(&search_req(
            "persistent",
            QueryPolicy::Strict,
            SearchScope::Conversation(Box::new(uncompacted_scope("s1", "c1", 1, 1)))
        ))
        .expect("ro")
        .total_unique_messages,
        1
    );
    assert!(matches!(
        ro.purge_session(&session("s1")),
        Err(SearchError::Unavailable(_))
    ));
    drop(ro);
    drop(reopened);

    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;
        assert_eq!(
            fs::metadata(db_path.parent().expect("parent"))
                .expect("dir")
                .permissions()
                .mode()
                & 0o777,
            0o700
        );
        assert_eq!(
            fs::metadata(&db_path).expect("file").permissions().mode() & 0o777,
            0o600
        );
    }

    {
        let locker = rusqlite::Connection::open(&db_path).expect("locker");
        locker.execute_batch("PRAGMA locking_mode = EXCLUSIVE; BEGIN EXCLUSIVE; UPDATE index_meta SET value = value WHERE key = 'revision';").expect("lock");
        let err = SearchIndexStore::open_or_rebuild(&db_path);
        assert!(matches!(err, Err(SearchError::TransientStorage(_))));
        locker
            .execute_batch("ROLLBACK; PRAGMA locking_mode = NORMAL;")
            .expect("unlock");
    }
    let intact = SearchIndexStore::open_or_create(&db_path).expect("intact");
    assert_eq!(
        intact.current_revision().expect("rev").index_epoch,
        first_epoch
    );
    drop(intact);

    let raw = rusqlite::Connection::open(&db_path).expect("raw");
    raw.execute_batch(&format!("PRAGMA user_version = {};", USER_VERSION + 1))
        .expect("bump");
    drop(raw);
    assert!(matches!(
        SearchIndexStore::open_or_create(&db_path),
        Err(SearchError::IncompatibleFormat(_))
    ));
    let epoch2 = SearchIndexStore::open_or_rebuild(&db_path)
        .expect("rebuild ver")
        .current_revision()
        .expect("rev")
        .index_epoch;
    assert_ne!(epoch2, first_epoch);

    let raw = rusqlite::Connection::open(&db_path).expect("raw");
    raw.execute_batch(&format!("PRAGMA application_id = {};", APPLICATION_ID + 1))
        .expect("bad app");
    drop(raw);
    assert!(matches!(
        SearchIndexStore::open_or_create(&db_path),
        Err(SearchError::IncompatibleFormat(_))
    ));
    let epoch3 = SearchIndexStore::open_or_rebuild(&db_path)
        .expect("rebuild app")
        .current_revision()
        .expect("rev")
        .index_epoch;
    assert_ne!(epoch3, epoch2);

    fs::write(&db_path, b"not a sqlite database").expect("corrupt");
    assert!(matches!(
        SearchIndexStore::open_or_create(&db_path),
        Err(SearchError::IndexCorrupt(_))
    ));
    let epoch4 = SearchIndexStore::open_or_rebuild(&db_path)
        .expect("rebuild corrupt")
        .current_revision()
        .expect("rev")
        .index_epoch;
    assert_ne!(epoch4, epoch3);
}

#[allow(clippy::too_many_lines)]
#[test]
fn batch_state_machine_rewind_and_purge() {
    let dir = TempDir::new().expect("tempdir");
    let store = SearchIndexStore::open_or_create(&dir.path().join("index.sqlite")).expect("open");
    let epoch = store.current_revision().expect("rev").index_epoch;

    assert!(matches!(
        apply_docs(
            &store,
            "s1",
            "c1",
            0,
            5,
            vec![
                make_doc("s1", "c1", 2, 100, "entry two"),
                make_doc("s1", "c1", 5, 200, "entry five")
            ]
        ),
        BatchApplyOutcome::Applied {
            examined_through: 5,
            inserted_documents: 2,
            ..
        }
    ));
    assert_eq!(
        apply_docs(&store, "s1", "c1", 0, 5, Vec::new()),
        BatchApplyOutcome::AlreadyCovered { current_through: 5 }
    );
    assert_eq!(
        apply_docs(&store, "s1", "c1", 7, 10, Vec::new()),
        BatchApplyOutcome::GapRejected { current_through: 5 }
    );
    assert!(matches!(
        apply_docs(
            &store,
            "s1",
            "c1",
            2,
            8,
            vec![
                make_doc("s1", "c1", 5, 200, "entry five"),
                make_doc("s1", "c1", 7, 300, "entry seven")
            ]
        ),
        BatchApplyOutcome::Applied {
            examined_through: 8,
            inserted_documents: 1,
            ..
        }
    ));
    assert!(matches!(
        apply_docs(&store, "s1", "c1", 8, 12, Vec::new()),
        BatchApplyOutcome::Applied {
            examined_through: 12,
            inserted_documents: 0,
            ..
        }
    ));

    assert_eq!(
        store
            .apply_batch(
                &super::IndexBatch {
                    session_id: session("s1"),
                    conversation_id: conv("c1"),
                    index_epoch: "old".to_owned(),
                    expected_generation: 0,
                    after_entry_id: 12,
                    examined_through: 13,
                    documents: Vec::new(),
                    excluded_tool_occurrences: Vec::new(),
                },
                |_| true
            )
            .expect("stale epoch"),
        BatchApplyOutcome::StaleEpoch
    );
    assert_eq!(
        store
            .apply_batch(
                &super::IndexBatch {
                    session_id: session("s1"),
                    conversation_id: conv("c1"),
                    index_epoch: epoch.clone(),
                    expected_generation: 99,
                    after_entry_id: 12,
                    examined_through: 13,
                    documents: Vec::new(),
                    excluded_tool_occurrences: Vec::new(),
                },
                |_| true
            )
            .expect("stale gen"),
        BatchApplyOutcome::StaleGeneration {
            current_generation: 0
        }
    );
    assert_eq!(
        store
            .apply_batch(
                &super::IndexBatch {
                    session_id: session("s2"),
                    conversation_id: conv("c2"),
                    index_epoch: epoch.clone(),
                    expected_generation: 0,
                    after_entry_id: 0,
                    examined_through: 1,
                    documents: Vec::new(),
                    excluded_tool_occurrences: Vec::new(),
                },
                |_| false
            )
            .expect("live false"),
        BatchApplyOutcome::SessionDeleted
    );

    assert!(matches!(
        store
            .rewind_conversation(&session("s1"), &conv("c1"), &epoch, 0, 5)
            .expect("rewind"),
        RewindOutcome::Rewound {
            examined_through: 5,
            generation: 1,
            removed_documents: 1,
            ..
        }
    ));
    assert_eq!(
        store
            .rewind_conversation(&session("s1"), &conv("c1"), "old", 1, 2)
            .expect("stale epoch"),
        RewindOutcome::StaleEpoch
    );
    assert_eq!(
        store
            .rewind_conversation(&session("s1"), &conv("c1"), &epoch, 0, 2)
            .expect("stale gen"),
        RewindOutcome::StaleGeneration {
            current_generation: 1
        }
    );
    assert_eq!(
        store
            .rewind_conversation(&session("s1"), &conv("c1"), &epoch, 1, 5)
            .expect("not ahead"),
        RewindOutcome::NotAhead { current_through: 5 }
    );
    assert_eq!(
        store
            .cursor_state(&session("s1"), &conv("c1"))
            .expect("cursor")
            .unwrap()
            .generation,
        1
    );
    assert_eq!(
        store
            .search(&search_req(
                "seven",
                QueryPolicy::Strict,
                SearchScope::Conversation(Box::new(uncompacted_scope("s1", "c1", 12, 5)))
            ))
            .expect("rewound")
            .total_unique_messages,
        0
    );

    let _ = store.purge_session(&session("s1")).expect("purge");
    assert_eq!(
        store
            .rewind_conversation(&session("s1"), &conv("c1"), &epoch, 1, 2)
            .expect("deleted rewind"),
        RewindOutcome::SessionDeleted
    );
    assert_eq!(
        store
            .apply_batch(
                &super::IndexBatch {
                    session_id: session("s1"),
                    conversation_id: conv("c1"),
                    index_epoch: epoch,
                    expected_generation: 1,
                    after_entry_id: 5,
                    examined_through: 6,
                    documents: Vec::new(),
                    excluded_tool_occurrences: Vec::new(),
                },
                |_| true
            )
            .expect("deleted batch"),
        BatchApplyOutcome::SessionDeleted
    );
    assert_eq!(
        store
            .search(&search_req(
                "entry",
                QueryPolicy::Strict,
                SearchScope::Conversation(Box::new(uncompacted_scope("s1", "c1", 10, 5)))
            ))
            .expect("purged")
            .total_unique_messages,
        0
    );
}

#[allow(clippy::too_many_lines)]
#[test]
fn recursive_lineage_visibility_cutoff() {
    let dir = TempDir::new().expect("tempdir");
    let store = SearchIndexStore::open_or_create(&dir.path().join("index.sqlite")).expect("open");
    store
        .upsert_conversation_lineages(
            &session("s1"),
            &[
                LineageEdge {
                    conversation_id: conv("root"),
                    parent_conversation_id: None,
                    parent_through_entry: None,
                    retired: false,
                },
                LineageEdge {
                    conversation_id: conv("mid"),
                    parent_conversation_id: Some(conv("root")),
                    parent_through_entry: Some(80),
                    retired: false,
                },
                LineageEdge {
                    conversation_id: conv("leaf"),
                    parent_conversation_id: Some(conv("mid")),
                    parent_through_entry: Some(30),
                    retired: false,
                },
                LineageEdge {
                    conversation_id: conv("sibling"),
                    parent_conversation_id: Some(conv("root")),
                    parent_through_entry: Some(50),
                    retired: false,
                },
            ],
        )
        .expect("lineage");

    let (root_conv, mid_conv, leaf_conv, sibling_conv) =
        (conv("root"), conv("mid"), conv("leaf"), conv("sibling"));
    let mapper = |cid: &ConversationId| {
        if *cid == root_conv {
            Some(node("n-root"))
        } else if *cid == mid_conv {
            Some(node("n-mid"))
        } else if *cid == leaf_conv {
            Some(node("n-leaf"))
        } else if *cid == sibling_conv {
            Some(node("n-sibling"))
        } else {
            None
        }
    };

    assert_eq!(
        store
            .resolve_source_lineage(
                &session("s1"),
                &node("n-leaf"),
                &conv("leaf"),
                &conv("leaf"),
                10,
                mapper
            )
            .expect("local"),
        LineageVisibility::ActiveLocal {
            node_id: node("n-leaf"),
            conversation_id: conv("leaf")
        }
    );
    assert_eq!(
        store
            .resolve_source_lineage(
                &session("s1"),
                &node("n-leaf"),
                &conv("leaf"),
                &conv("root"),
                30,
                mapper
            )
            .expect("inherited"),
        LineageVisibility::ActiveInherited {
            active_node_id: node("n-leaf"),
            active_conversation_id: conv("leaf"),
            source_conversation_id: conv("root"),
            cutoff_entry: 30
        }
    );
    assert_eq!(
        store
            .resolve_source_lineage(
                &session("s1"),
                &node("n-leaf"),
                &conv("leaf"),
                &conv("root"),
                31,
                mapper
            )
            .expect("past cutoff"),
        LineageVisibility::InactiveBranch {
            source_node_id: Some(node("n-root")),
            source_conversation_id: conv("root")
        }
    );
    assert_eq!(
        store
            .resolve_source_lineage(
                &session("s1"),
                &node("n-leaf"),
                &conv("leaf"),
                &conv("sibling"),
                10,
                mapper
            )
            .expect("sibling"),
        LineageVisibility::InactiveBranch {
            source_node_id: Some(node("n-sibling")),
            source_conversation_id: conv("sibling")
        }
    );
}

fn make_code_mode_call_doc(
    session_id: &str,
    conversation_id: &str,
    entry_id: u64,
    committed_at_ms: i64,
    message_id: &str,
    block_index: u32,
    text: &str,
) -> ExtractedSearchDocument {
    let mut doc = make_doc(session_id, conversation_id, entry_id, committed_at_ms, text);
    doc.role = SearchMessageRole::Assistant;
    doc.part_kind = DocumentPartKind::ToolCall;
    doc.message_id = msg(message_id);
    doc.anchor_message_id = msg(message_id);
    doc.tool_id = Some(ToolId::new(CODE_MODE_TOOL_ID));
    doc.tool_occurrence = Some(ToolOccurrenceAnchor {
        assistant_message_id: msg(message_id),
        block_index: ContentBlockIndex::new(block_index),
    });
    doc
}

#[test]
fn retroactive_exclusion_deletes_prior_and_same_batch_code_mode_tool_calls() {
    let dir = TempDir::new().expect("tempdir");
    let store = SearchIndexStore::open_or_create(&dir.path().join("index.sqlite")).expect("open");
    let rev = store.current_revision().expect("rev");

    let call_doc = make_code_mode_call_doc(
        "s1",
        "c_parent",
        1,
        100,
        "a1",
        0,
        "run_code benign_codemode_alpha",
    );
    assert!(matches!(
        apply_docs(&store, "s1", "c_parent", 0, 1, vec![call_doc]),
        BatchApplyOutcome::Applied {
            inserted_documents: 1,
            ..
        }
    ));
    let scope = SearchScope::Sessions(CrossSessionSearchScope {
        navigable_sources: None,
        authorized_sessions: vec![session("s1")],
        include_tools: true,
        roles: None,
        since_ms: None,
        until_ms: None,
    });
    let alpha = search_req("benign_codemode_alpha", QueryPolicy::Strict, scope.clone());
    assert_eq!(
        store
            .search(&alpha)
            .expect("before exclusion")
            .total_unique_messages,
        1
    );

    let occ = ToolOccurrenceAnchor {
        assistant_message_id: msg("a1"),
        block_index: ContentBlockIndex::new(0),
    };
    assert!(matches!(
        store
            .apply_batch(
                &super::IndexBatch {
                    session_id: session("s1"),
                    conversation_id: conv("c_fork"),
                    index_epoch: rev.index_epoch.clone(),
                    expected_generation: 0,
                    after_entry_id: 0,
                    examined_through: 1,
                    documents: Vec::new(),
                    excluded_tool_occurrences: vec![occ],
                },
                |_| true
            )
            .expect("apply exclusion"),
        BatchApplyOutcome::Applied {
            examined_through: 1,
            ..
        }
    ));
    assert_eq!(
        store
            .search(&alpha)
            .expect("after cross-conv exclusion")
            .total_unique_messages,
        0
    );

    let same_batch_doc =
        make_code_mode_call_doc("s1", "c_same", 1, 200, "a2", 1, "run_code samebatch_beta");
    let _ = store
        .apply_batch(
            &super::IndexBatch {
                session_id: session("s1"),
                conversation_id: conv("c_same"),
                index_epoch: rev.index_epoch,
                expected_generation: 0,
                after_entry_id: 0,
                examined_through: 2,
                documents: vec![same_batch_doc],
                excluded_tool_occurrences: vec![ToolOccurrenceAnchor {
                    assistant_message_id: msg("a2"),
                    block_index: ContentBlockIndex::new(1),
                }],
            },
            |_| true,
        )
        .expect("same batch exclusion");
    assert_eq!(
        store
            .search(&search_req("samebatch_beta", QueryPolicy::Strict, scope))
            .expect("after same-batch exclusion")
            .total_unique_messages,
        0
    );
}

#[test]
fn rebuild_atomically_preserves_live_db_and_wal_on_partial_failure() {
    let dir = TempDir::new().expect("tempdir");

    let db_a = dir.path().join("a/index.sqlite");
    fs::create_dir_all(db_a.parent().expect("parent")).expect("mkdir");
    fs::write(&db_a, b"live-db-bytes").expect("write db");
    let wal_a = dir.path().join("a/index.sqlite-wal");
    fs::write(&wal_a, b"live-wal-bytes").expect("write wal");
    let journal_blocker = dir.path().join("a/index.sqlite-journal");
    fs::create_dir_all(journal_blocker.join("child")).expect("blocker dir");
    assert!(matches!(
        super::store::rebuild_atomically(&db_a),
        Err(SearchError::TransientStorage(_))
    ));
    assert_eq!(fs::read(&db_a).expect("read db"), b"live-db-bytes");
    assert_eq!(fs::read(&wal_a).expect("read wal"), b"live-wal-bytes");
    let leftover_a: Vec<_> = fs::read_dir(db_a.parent().expect("parent"))
        .expect("readdir")
        .filter_map(Result::ok)
        .filter(|e| e.file_name().to_string_lossy().contains(".rebuild."))
        .collect();
    assert!(leftover_a.is_empty(), "temp rebuild file leaked");

    let db_b = dir.path().join("b/index.sqlite");
    fs::create_dir_all(db_b.join("nonempty")).expect("dir target");
    let wal_b = dir.path().join("b/index.sqlite-wal");
    fs::write(&wal_b, b"original-wal-bytes").expect("write wal_b");
    assert!(matches!(
        super::store::rebuild_atomically(&db_b),
        Err(SearchError::TransientStorage(_))
    ));
    assert_eq!(
        fs::read(&wal_b).expect("restored wal"),
        b"original-wal-bytes"
    );
    let leftover_b: Vec<_> = fs::read_dir(dir.path().join("b"))
        .expect("readdir b")
        .filter_map(Result::ok)
        .filter(|e| {
            let name = e.file_name().to_string_lossy().into_owned();
            name.contains(".rebuild.") || name.contains(".wal.stale.")
        })
        .collect();
    assert!(leftover_b.is_empty(), "temp or stale backup file leaked");
}

#[test]
fn concurrent_open_or_create_succeeds_across_eight_threads() {
    let dir = TempDir::new().expect("tempdir");
    let db_path = Arc::new(dir.path().join("concurrent/index.sqlite"));
    let barrier = Arc::new(std::sync::Barrier::new(8));

    let handles: Vec<_> = (0..8)
        .map(|_| {
            let path = Arc::clone(&db_path);
            let barrier = Arc::clone(&barrier);
            std::thread::spawn(move || {
                barrier.wait();
                let store = SearchIndexStore::open_or_create(&path).expect("concurrent open");
                store.current_revision().expect("rev").index_epoch
            })
        })
        .collect();

    let deadline = std::time::Instant::now() + Duration::from_secs(5);
    while !db_path.exists() {
        assert!(
            std::time::Instant::now() < deadline,
            "index was never published"
        );
        std::thread::yield_now();
    }
    let first_reader = SearchIndexStore::open_readonly(&db_path)
        .expect("published index must be readable")
        .current_revision()
        .unwrap();
    let epochs: BTreeSet<String> = handles
        .into_iter()
        .map(|h| h.join().expect("join thread"))
        .collect();
    assert_eq!(epochs, BTreeSet::from([first_reader.index_epoch]));
}

#[test]
fn cjk_iteration_marks_respect_gaps() {
    for ch in ['々', '〆', '〇', '〻'] {
        assert!(is_cjk_char(ch), "expected {ch:?} to be CJK");
    }
    let dir = TempDir::new().expect("tempdir");
    let store = SearchIndexStore::open_or_create(&dir.path().join("index.sqlite")).expect("open");
    apply_docs(
        &store,
        "s1",
        "c1",
        0,
        2,
        vec![
            make_doc("s1", "c1", 1, 100, "人々が集まる"),
            make_doc("s1", "c1", 2, 101, "人，々"),
        ],
    );
    let page = store
        .search(&search_req(
            "人々",
            QueryPolicy::Strict,
            SearchScope::Conversation(Box::new(uncompacted_scope("s1", "c1", 2, 2))),
        ))
        .expect("iteration mark search");
    assert_eq!(
        page.hits.iter().map(|h| h.entry_id).collect::<Vec<_>>(),
        vec![1]
    );
}

#[test]
fn sentinels_keep_single_cjk_term_and_underscore_matches_unicode61() {
    let dir = TempDir::new().expect("tempdir");
    let (store, scope) = seed_unicode_store(&dir);

    for raw in [
        "压\0缩",
        "压\u{001F}缩",
        "压\u{E000}缩",
        "压\u{E001}缩",
        "压\u{E002}缩",
    ] {
        let compiled = compile_query(raw).expect("compile").expect("some query");
        assert_eq!(compiled.term_count, 1, "raw={raw:?} compiled={compiled:?}");
        assert!(
            compiled.strict_match.contains(GAP_TOKEN),
            "expected gap token for {raw:?}, got {}",
            compiled.strict_match
        );
        assert!(
            !compiled.strict_match.contains(" AND "),
            "sentinel split term into AND for {raw:?}: {}",
            compiled.strict_match
        );
        let page = store
            .search(&search_req(raw, QueryPolicy::Strict, scope.clone()))
            .expect("sentinel search");
        assert_eq!(
            page.hits.iter().map(|h| h.entry_id).collect::<Vec<_>>(),
            vec![3],
            "sentinel must act as a CJK gap matching entry 3 (`解压，缩小体积`), not entry 2 (`数据压缩算法很好`)"
        );
    }

    assert_eq!(
        compile_query("foo_bar")
            .expect("compile")
            .unwrap()
            .strict_match,
        "\"foo bar\""
    );
    assert_eq!(
        compile_query("foo_*")
            .expect("compile")
            .unwrap()
            .strict_match,
        "\"foo\"*"
    );
    assert_eq!(compile_query("___").expect("compile"), None);
}

#[test]
fn strengthened_redaction_covers_headers_kv_tokens_jwt_pem_and_url_userinfo() {
    let jwt = "eyJhbGciOiJIUzI1NiJ9.eyJzdWIiOiIxMjM0NTY3ODkwIn0.dozjgNryP4J3jVmNHl0w5N_XgL0n3I9PlFUP0THsR8U";
    let pem = "-----BEGIN RSA PRIVATE KEY-----\nMIIEpAIBAAKCAQEA\n-----END RSA PRIVATE KEY-----";
    let samples = [
        ("Authorization: Token tok_secret_1", "tok_secret_1"),
        ("Authorization: Digest resp_secret_2", "resp_secret_2"),
        ("Authorization: Bearer=eq_secret_3", "eq_secret_3"),
        (
            "Cookie: sid=cookie_secret_4; csrf=csrf_5",
            "cookie_secret_4",
        ),
        ("Cookie: sid=cookie_secret_4; csrf=csrf_5", "csrf_5"),
        ("Set-Cookie: sess=setcookie_6; HttpOnly", "setcookie_6"),
        (r#"{"apiKey":"escaped\"val_7"}"#, "val_7"),
        ("accessToken=at_secret_8", "at_secret_8"),
        ("refreshToken: rt_secret_9", "rt_secret_9"),
        ("clientSecret: cs_secret_10", "cs_secret_10"),
        ("dbPassword=dp_secret_11", "dp_secret_11"),
        (r#"password="pw\"secret_12""#, "secret_12"),
        ("passwd=passwd_secret_13", "passwd_secret_13"),
        ("secret=plain_secret_14", "plain_secret_14"),
        ("token=plain_token_15", "plain_token_15"),
        ("api_key=snake_key_16", "snake_key_16"),
        ("auth_token=snake_tok_17", "snake_tok_17"),
        ("sk_live_abc12345", "abc12345"),
        ("sk_test_def12345", "def12345"),
        ("rk_live_ghi12345", "ghi12345"),
        ("rk_test_jkl12345", "jkl12345"),
        ("glpat-mno12345", "mno12345"),
        ("github_pat_pqr12345", "pqr12345"),
        (jwt, "dozjgNryP4J3jVmNHl0w5N_XgL0n3I9PlFUP0THsR8U"),
        (pem, "MIIEpAIBAAKCAQEA"),
        ("https://single_tok_99@api.example.com/v1", "single_tok_99"),
        ("postgres://alice:pa:ss@db.example.com:5432/app", "pa:ss"),
    ];
    for (input, secret) in samples {
        let redacted = redact_secrets(input);
        assert!(
            !redacted.contains(secret),
            "leaked `{secret}` from `{input}` -> `{redacted}`"
        );
        assert!(
            redacted.contains("[REDACTED]"),
            "missing [REDACTED] for `{input}` -> `{redacted}`"
        );
    }
    assert_eq!(
        redact_secrets("contact alice@example.com hotkey=F1"),
        "contact alice@example.com hotkey=F1"
    );
}

#[test]
fn code_mode_status_exclusion_and_query_bound_errors() {
    for status in [
        ToolExecutionStatus::Failed {
            error: "conversation_search timed out".to_owned(),
        },
        ToolExecutionStatus::Denied {
            reason: "blocked conversation_read call".to_owned(),
        },
        ToolExecutionStatus::OutcomeUnknown {
            detail: "interrupted during conversation-search".to_owned(),
        },
    ] {
        let record = make_record(
            "c1",
            10,
            10,
            500,
            MessageBlock::Tool(ToolMessageBlock {
                id: msg("t-cm-status"),
                occurrence: ToolCallOccurrenceRef::new(msg("a1"), ContentBlockIndex::new(3)),
                tool_call_id: ToolCallId::new("tc-cm"),
                tool_id: ToolId::new(CODE_MODE_TOOL_ID),
                result: Arc::new(empty_tool_result(status.clone())),
            }),
            BTreeMap::new(),
        );
        assert_eq!(
            extract_documents(&session("s1"), &record),
            [],
            "status {status:?} should be excluded"
        );
        assert_eq!(
            excluded_recall_tool_occurrence(&record),
            Some(ToolOccurrenceAnchor {
                assistant_message_id: msg("a1"),
                block_index: ContentBlockIndex::new(3),
            })
        );
    }

    let dir = TempDir::new().expect("tempdir");
    let (store, scope) = seed_unicode_store(&dir);
    let mut over_limit = search_req("Rust", QueryPolicy::Strict, scope.clone());
    over_limit.limit = usize::MAX;
    assert!(matches!(
        store.search(&over_limit),
        Err(SearchError::InvalidQuery(_))
    ));
    let mut over_offset = search_req("Rust", QueryPolicy::Strict, scope);
    over_offset.offset = usize::MAX;
    assert!(matches!(
        store.search(&over_offset),
        Err(SearchError::InvalidQuery(_))
    ));
}

#[test]
fn relaxed_does_not_relax_empty_later_page_and_relaxed_only_paginates_deterministically() {
    let dir = TempDir::new().expect("tempdir");
    let store = SearchIndexStore::open_or_create(&dir.path().join("index.sqlite")).expect("open");
    apply_docs(
        &store,
        "s1",
        "c1",
        0,
        3,
        vec![
            make_doc("s1", "c1", 1, 100, "alpha first"),
            make_doc("s1", "c1", 2, 200, "alpha alpha second"),
            make_doc("s1", "c1", 3, 300, "alpha beta third"),
        ],
    );
    let scope = SearchScope::Conversation(Box::new(uncompacted_scope("s1", "c1", 3, 3)));

    let mut page1_req = search_req("alpha absent", QueryPolicy::Relaxed, scope.clone());
    page1_req.offset = 0;
    page1_req.limit = 2;
    let page1 = store.search(&page1_req).expect("page1");
    assert!(page1.relaxed_applied);
    assert_eq!(page1.total_unique_messages, 3);
    assert_eq!(page1.hits.len(), 2);
    assert!(page1.has_more);

    let mut no_relax_later = search_req("alpha absent", QueryPolicy::Relaxed, scope.clone());
    no_relax_later.offset = 1;
    no_relax_later.limit = 2;
    let later = store.search(&no_relax_later).expect("later");
    assert!(!later.relaxed_applied);
    assert_eq!(later.total_unique_messages, 0);
    assert_eq!(later.hits, []);

    let mut page2_req = search_req("alpha absent", QueryPolicy::RelaxedOnly, scope.clone());
    page2_req.offset = 2;
    page2_req.limit = 2;
    let page2 = store.search(&page2_req).expect("page2");
    assert!(page2.relaxed_applied);
    assert_eq!(page2.total_unique_messages, 3);
    assert_eq!(page2.hits.len(), 1);
    assert!(!page2.has_more);

    let mut seen: Vec<u64> = page1
        .hits
        .iter()
        .chain(page2.hits.iter())
        .map(|h| h.entry_id)
        .collect();
    seen.sort_unstable();
    assert_eq!(seen, vec![1, 2, 3]);

    let mut strict_past_end = search_req("alpha beta", QueryPolicy::Relaxed, scope.clone());
    strict_past_end.offset = 1;
    strict_past_end.limit = 2;
    let past = store.search(&strict_past_end).expect("past");
    assert!(!past.relaxed_applied);
    assert_eq!(past.total_unique_messages, 1);
    assert_eq!(past.hits, []);

    let single = store
        .search(&search_req("alpha", QueryPolicy::RelaxedOnly, scope))
        .expect("single");
    assert!(!single.relaxed_applied);
    assert_eq!(single.total_unique_messages, 3);
}

#[test]
fn lineage_coverage_tracks_segments_and_epoch() {
    let dir = TempDir::new().expect("tempdir");
    let path = dir.path().join("index.sqlite");
    let store = SearchIndexStore::open_or_create(&path).expect("open");

    let empty_scope = ConversationHistoryScope {
        conversation_id: conv("loc"),
        checkpoint_id: None,
        readable_end_entry: 0,
        readable_end_ordinal: 0,
        segments: vec![LineageSegment {
            conversation_id: conv("loc"),
            entry_through: 0,
            is_local: true,
        }],
        retirement: CompactionRetirement::NoCompaction,
    };
    let empty_cov = store
        .is_lineage_covered(&session("s1"), &empty_scope)
        .expect("empty coverage");
    assert!(empty_cov.covered);
    assert!(!empty_cov.any_indexed);

    let forked_scope = ConversationHistoryScope {
        conversation_id: conv("loc"),
        checkpoint_id: None,
        readable_end_entry: 5,
        readable_end_ordinal: 5,
        segments: vec![
            LineageSegment {
                conversation_id: conv("anc"),
                entry_through: 2,
                is_local: false,
            },
            LineageSegment {
                conversation_id: conv("loc"),
                entry_through: 5,
                is_local: true,
            },
        ],
        retirement: CompactionRetirement::NoCompaction,
    };
    let missing_cov = store
        .is_lineage_covered(&session("s1"), &forked_scope)
        .expect("missing coverage");
    assert!(!missing_cov.covered);
    assert!(!missing_cov.any_indexed);

    apply_docs(
        &store,
        "s1",
        "anc",
        0,
        2,
        vec![make_doc("s1", "anc", 1, 10, "a1")],
    );
    let partial_cov = store
        .is_lineage_covered(&session("s1"), &forked_scope)
        .expect("partial coverage");
    assert!(!partial_cov.covered);
    assert!(partial_cov.any_indexed);

    apply_docs(
        &store,
        "s1",
        "loc",
        0,
        4,
        vec![make_doc("s1", "loc", 3, 20, "l1")],
    );
    let behind_cov = store
        .is_lineage_covered(&session("s1"), &forked_scope)
        .expect("behind coverage");
    assert!(!behind_cov.covered);
    assert!(behind_cov.any_indexed);

    apply_docs(
        &store,
        "s1",
        "loc",
        4,
        5,
        vec![make_doc("s1", "loc", 5, 30, "l2")],
    );
    let full_cov = store
        .is_lineage_covered(&session("s1"), &forked_scope)
        .expect("full coverage");
    assert!(full_cov.covered);
    assert!(full_cov.any_indexed);

    let conn = rusqlite::Connection::open(&path).expect("raw sqlite");
    conn.execute("UPDATE cursors SET index_epoch = 'stale-epoch'", [])
        .expect("update epoch");
    drop(conn);
    let stale_cov = store
        .is_lineage_covered(&session("s1"), &forked_scope)
        .expect("stale coverage");
    assert!(!stale_cov.covered);
    assert!(!stale_cov.any_indexed);

    store.purge_session(&session("s1")).expect("purge");
    let deleted_cov = store
        .is_lineage_covered(&session("s1"), &forked_scope)
        .expect("deleted coverage");
    assert!(!deleted_cov.covered);
    assert!(!deleted_cov.any_indexed);
}

fn seed_precheck_scope(dir: &TempDir) -> (SearchIndexStore, ConversationSearchScope) {
    let store = SearchIndexStore::open_or_create(&dir.path().join("index.sqlite")).expect("open");
    apply_docs(
        &store,
        "s1",
        "anc",
        0,
        2,
        vec![
            make_doc("s1", "anc", 1, 100, "压缩算法 rarealpha ancestor"),
            make_doc("s1", "anc", 2, 110, "rarecutoff beyond fork"),
        ],
    );
    let mut tool_doc = make_doc("s1", "loc", 3, 200, "rarealpha tool hit");
    tool_doc.role = SearchMessageRole::Tool;
    tool_doc.part_kind = DocumentPartKind::ToolResult;
    tool_doc.tool_name = Some("grep".to_owned());
    let mut loc_docs = vec![
        tool_doc,
        make_doc("s1", "loc", 4, 210, "rarealpha excluded current input"),
        make_doc("s1", "loc", 5, 220, "rarealpha active original"),
    ];
    for entry_id in 6..=11 {
        loc_docs.push(make_doc(
            "s1",
            "loc",
            entry_id,
            300 + i64::try_from(entry_id).expect("i64"),
            "commonword repeated across messages",
        ));
    }
    apply_docs(&store, "s1", "loc", 0, 11, loc_docs);
    apply_docs(
        &store,
        "s1",
        "sib",
        0,
        1,
        vec![make_doc("s1", "sib", 1, 400, "raresib sibling branch")],
    );
    apply_docs(
        &store,
        "s2",
        "foreign",
        0,
        1,
        vec![make_doc(
            "s2",
            "foreign",
            1,
            500,
            "rareforeign other session",
        )],
    );
    let scope = ConversationSearchScope {
        session_id: session("s1"),
        history: ConversationHistoryScope {
            conversation_id: conv("loc"),
            checkpoint_id: Some(CheckpointId::new("cp1")),
            readable_end_entry: 11,
            readable_end_ordinal: 11,
            segments: vec![
                LineageSegment {
                    conversation_id: conv("anc"),
                    entry_through: 1,
                    is_local: false,
                },
                LineageSegment {
                    conversation_id: conv("loc"),
                    entry_through: 11,
                    is_local: true,
                },
            ],
            retirement: CompactionRetirement::Compacted {
                checkpoint_id: CheckpointId::new("cp1"),
                base_frontier: 11,
                retired_entry_ends: BTreeMap::from([(conv("anc"), 1), (conv("loc"), 11)]),
                retired_partition: RetiredPartition::NonContiguous {
                    base_frontier: 11,
                    active_through_base: BTreeSet::from([5]),
                },
            },
        },
        before_ordinal: Some(12),
        retirement_filter: RetirementFilter::RetiredOnly,
        roles: None,
        include_tools: true,
        since_ms: None,
        until_ms: None,
        exclude_message_ids: vec![msg("m-s1-loc-4")],
    };
    (store, scope)
}

#[test]
fn precheck_requires_all_retired_entries_but_not_the_active_tail() {
    let dir = TempDir::new().unwrap();
    let (store, mut scope) = seed_precheck_scope(&dir);
    let cancel = tokio_util::sync::CancellationToken::new();
    let lookup = |scope: &ConversationSearchScope| {
        store
            .precheck_terms(scope, &["rarealpha".to_owned()], 5, &cancel, None)
            .unwrap()
    };
    scope.history.segments.last_mut().unwrap().entry_through = 12;
    assert!(lookup(&scope).any_indexed);
    let CompactionRetirement::Compacted {
        retired_entry_ends, ..
    } = &mut scope.history.retirement
    else {
        unreachable!()
    };
    retired_entry_ends.insert(conv("loc"), 12);
    let partial = lookup(&scope);
    assert!(!partial.any_indexed);
    assert!(matches!(
        partial.terms["rarealpha"],
        PrecheckTermMatch::Matches {
            message_count: 0,
            ..
        }
    ));
}

#[test]
fn precheck_terms_enforces_df_cap_scope_isolation_and_clean_excerpts() {
    let dir = TempDir::new().expect("tempdir");
    let (store, scope) = seed_precheck_scope(&dir);
    let cancel = tokio_util::sync::CancellationToken::new();
    let lookup = store
        .precheck_terms(
            &scope,
            &[
                "rarealpha".to_owned(),
                "rarealpha".to_owned(),
                "commonword".to_owned(),
                "rarecutoff".to_owned(),
                "raresib".to_owned(),
                "rareforeign".to_owned(),
                "missing".to_owned(),
            ],
            5,
            &cancel,
            None,
        )
        .expect("precheck_terms");

    assert!(lookup.any_indexed);
    assert_eq!(
        lookup.terms.get("commonword"),
        Some(&PrecheckTermMatch::TooFrequent)
    );
    for empty_term in ["rarecutoff", "raresib", "rareforeign", "missing"] {
        assert_eq!(
            lookup.terms.get(empty_term),
            Some(&PrecheckTermMatch::Matches {
                message_count: 0,
                candidates: Vec::new(),
            })
        );
    }
    let Some(PrecheckTermMatch::Matches {
        message_count,
        candidates,
    }) = lookup.terms.get("rarealpha")
    else {
        panic!("expected rarealpha matches");
    };
    assert_eq!(*message_count, 2);
    let mut ordinals: Vec<u64> = candidates.iter().map(|c| c.message_ordinal).collect();
    ordinals.sort_unstable();
    assert_eq!(ordinals, vec![1, 3]);
    let tool_candidate = candidates
        .iter()
        .find(|c| c.message_ordinal == 3)
        .expect("tool candidate");
    assert_eq!(tool_candidate.role, SearchMessageRole::Tool);
    assert_eq!(tool_candidate.tool_name.as_deref(), Some("grep"));
    for candidate in candidates {
        assert!(!candidate.excerpt_text.contains(TOKEN_BREAK));
        assert!(!candidate.excerpt_text.contains(GAP_TOKEN));
        assert!(!candidate.excerpt_text.contains('\u{E001}'));
        assert!(!candidate.excerpt_text.contains('\u{E002}'));
    }
}

fn interruptible_revision_read(store: &SearchIndexStore, entered: std::sync::mpsc::Sender<()>) {
    use rusqlite::functions::FunctionFlags;
    let conn = store.lock_conn().unwrap();
    conn.create_scalar_function(
        "query_started",
        0,
        FunctionFlags::SQLITE_UTF8 | FunctionFlags::SQLITE_INNOCUOUS,
        move |_| {
            let _ = entered.send(());
            Ok(1_i64)
        },
    )
    .unwrap();
    conn.execute_batch(
        "CREATE TEMP VIEW IF NOT EXISTS index_meta AS
         SELECT key,value FROM main.index_meta WHERE (
            WITH RECURSIVE delay(i) AS (
                SELECT query_started() UNION ALL SELECT i+1 FROM delay WHERE i<1000000
            ) SELECT max(i) FROM delay
         ) < 0",
    )
    .unwrap();
}

#[test]
fn sqlite_interrupt_aborts_search_and_precheck_and_leaves_store_healthy() {
    let dir = TempDir::new().expect("tempdir");
    let store = SearchIndexStore::open_or_create(&dir.path().join("index.sqlite")).expect("open");
    let docs: Vec<ExtractedSearchDocument> = (1..=40)
        .map(|id| {
            make_doc(
                "s1",
                "c1",
                id,
                i64::try_from(id).expect("i64"),
                "interruptible needle",
            )
        })
        .collect();
    apply_docs(&store, "s1", "c1", 0, 40, docs);
    let scope = uncompacted_scope("s1", "c1", 40, 40);
    let req = search_req(
        "needle",
        QueryPolicy::Strict,
        SearchScope::Conversation(Box::new(scope.clone())),
    );

    let pre_cancelled = tokio_util::sync::CancellationToken::new();
    pre_cancelled.cancel();
    assert_eq!(
        store.search_with_cancel(&req, &pre_cancelled),
        Err(SearchError::Cancelled)
    );
    assert_eq!(
        store.precheck_terms(&scope, &["needle".to_owned()], 5, &pre_cancelled, None),
        Err(SearchError::Cancelled)
    );
    let live = tokio_util::sync::CancellationToken::new();
    assert_eq!(
        store.precheck_terms(
            &scope,
            &["needle".to_owned()],
            5,
            &live,
            Some(
                std::time::Instant::now()
                    .checked_sub(Duration::from_millis(1))
                    .expect("instant"),
            ),
        ),
        Err(SearchError::Cancelled)
    );

    let (tx, rx) = std::sync::mpsc::channel();
    interruptible_revision_read(&store, tx);
    let cancel_search = tokio_util::sync::CancellationToken::new();
    let trigger = cancel_search.clone();
    let canceller = std::thread::spawn(move || {
        rx.recv_timeout(Duration::from_secs(3))
            .expect("query started");
        trigger.cancel();
    });
    let search_err = store.search_with_cancel(&req, &cancel_search);
    canceller.join().expect("join canceller");
    assert_eq!(search_err, Err(SearchError::Cancelled));

    let (tx, rx) = std::sync::mpsc::channel();
    interruptible_revision_read(&store, tx);
    let cancel_precheck = tokio_util::sync::CancellationToken::new();
    let trigger = cancel_precheck.clone();
    let canceller = std::thread::spawn(move || {
        rx.recv_timeout(Duration::from_secs(3))
            .expect("precheck started");
        trigger.cancel();
    });
    let precheck_err =
        store.precheck_terms(&scope, &["needle".to_owned()], 5, &cancel_precheck, None);
    canceller.join().expect("join canceller");
    assert_eq!(precheck_err, Err(SearchError::Cancelled));

    let (tx, _rx) = std::sync::mpsc::channel();
    interruptible_revision_read(&store, tx);
    let deadline_err = store.precheck_terms(
        &scope,
        &["needle".to_owned()],
        5,
        &tokio_util::sync::CancellationToken::new(),
        Some(std::time::Instant::now() + Duration::from_millis(20)),
    );
    assert_eq!(deadline_err, Err(SearchError::Cancelled));

    store
        .lock_conn()
        .unwrap()
        .execute_batch("DROP VIEW temp.index_meta")
        .unwrap();
    let page = store.search(&req).expect("post-cancel search");
    assert_eq!(page.total_unique_messages, 40);
}

#[test]
fn precheck_terms_two_stage_handles_common_terms_and_rare_entity_under_budget() {
    let dir = TempDir::new().expect("tempdir");
    let store = SearchIndexStore::open_or_create(&dir.path().join("index.sqlite")).expect("open");

    let common_words = [
        "common_alpha",
        "common_beta",
        "common_gamma",
        "common_delta",
        "common_epsilon",
        "common_zeta",
        "common_eta",
        "common_theta",
        "common_iota",
        "common_kappa",
        "common_lambda",
    ];
    let common_sentence = common_words.join(" ");
    let filler_unit = format!("{common_sentence} tool output payload details line. ");
    let mut docs = Vec::with_capacity(1_500);
    for i in 1..=1_500_u64 {
        let mut text = filler_unit.repeat(15);
        assert!(text.len() >= 2_500, "len was {}", text.len());
        if i == 771 {
            text.push_str(" target marker zxq_target_771 found");
        }
        let mut d = make_doc(
            "s_perf",
            "c_perf",
            i,
            1_700_000_000_000 + i64::try_from(i).unwrap(),
            &text,
        );
        d.role = SearchMessageRole::Tool;
        d.part_kind = DocumentPartKind::ToolResult;
        d.message_id = msg(&format!("t_{i}"));
        d.anchor_message_id = msg(&format!("t_{i}"));
        docs.push(d);
    }
    apply_docs(&store, "s_perf", "c_perf", 0, 1_500, docs);

    let mut terms: Vec<String> = common_words.iter().map(|s| (*s).to_owned()).collect();
    terms.push("zxq_target_771".to_owned());
    let mut scope = uncompacted_scope("s_perf", "c_perf", 1_500, 1_500);
    scope.history.checkpoint_id = Some(CheckpointId::new("cp-perf"));
    scope.history.retirement = CompactionRetirement::Compacted {
        checkpoint_id: CheckpointId::new("cp-perf"),
        base_frontier: 1_500,
        retired_entry_ends: BTreeMap::from([(conv("c_perf"), 1_500)]),
        retired_partition: RetiredPartition::ContinuousPrefix {
            retired_before_ordinal: 1_501,
        },
    };
    scope.retirement_filter = RetirementFilter::RetiredOnly;

    let start = std::time::Instant::now();
    let lookup = store
        .precheck_terms(
            &scope,
            &terms,
            5,
            &tokio_util::sync::CancellationToken::new(),
            Some(start + Duration::from_millis(50)),
        )
        .expect("precheck must finish well inside 50ms budget without cancellation");
    let elapsed = start.elapsed();
    eprintln!(
        "PRECHECK_TWO_STAGE_1500_DOCS elapsed_ms={:.3}",
        elapsed.as_secs_f64() * 1_000.0
    );
    assert!(
        elapsed < Duration::from_millis(50),
        "precheck took {elapsed:?}, expected < 50ms"
    );
    assert!(lookup.any_indexed);
    for word in common_words {
        assert_eq!(
            lookup.terms.get(word),
            Some(&PrecheckTermMatch::TooFrequent),
            "expected {word} to be TooFrequent"
        );
    }
    match lookup.terms.get("zxq_target_771") {
        Some(PrecheckTermMatch::Matches {
            message_count: 1,
            candidates,
        }) => {
            assert_eq!(candidates.len(), 1);
            assert_eq!(candidates[0].message_id, msg("t_771"));
            assert!(candidates[0].excerpt_text.contains("zxq_target_771"));
        }
        other => panic!("expected single rare hit for zxq_target_771, got {other:?}"),
    }
}

#[test]
fn inherited_messages_remain_visible_after_many_forks() {
    let dir = TempDir::new().unwrap();
    let store = SearchIndexStore::open_or_create(&dir.path().join("index.sqlite")).unwrap();
    let edges: Vec<_> = (1..=257)
        .map(|i| LineageEdge {
            conversation_id: conv(&i.to_string()),
            parent_conversation_id: Some(conv(&(i - 1).to_string())),
            parent_through_entry: Some(1),
            retired: false,
        })
        .collect();
    store
        .upsert_conversation_lineages(&session("s"), &edges)
        .unwrap();
    let visibility = store
        .resolve_source_lineage(
            &session("s"),
            &node("active"),
            &conv("257"),
            &conv("0"),
            1,
            |_| None,
        )
        .unwrap();
    assert!(matches!(
        visibility,
        LineageVisibility::ActiveInherited {
            cutoff_entry: 1,
            ..
        }
    ));
}

#[test]
fn precheck_excludes_tool_parts_of_matching_assistant_messages() {
    let dir = TempDir::new().unwrap();
    let store = SearchIndexStore::open_or_create(&dir.path().join("index.sqlite")).unwrap();
    let mut text = make_doc("s", "c", 1, 100, "needle in the visible assistant response");
    text.role = SearchMessageRole::Assistant;
    text.part_index = 1;
    let mut tool = text.clone();
    tool.part_kind = DocumentPartKind::ToolCall;
    tool.part_index = 0;
    tool.tool_name = Some("shell".to_owned());
    tool.plain_text = "needle toolmetadata".to_owned();
    apply_docs(&store, "s", "c", 0, 1, vec![tool, text]);
    let mut scope = uncompacted_scope("s", "c", 1, 1);
    scope.include_tools = false;
    let lookup = store
        .precheck_terms(
            &scope,
            &["needle".to_owned()],
            5,
            &tokio_util::sync::CancellationToken::new(),
            None,
        )
        .unwrap();
    let PrecheckTermMatch::Matches { candidates, .. } = &lookup.terms["needle"] else {
        panic!("expected one match")
    };
    assert_eq!(candidates.len(), 1);
    assert!(candidates[0].excerpt_text.contains("visible assistant"));
    assert_eq!(candidates[0].tool_name, None);
}

#[test]
fn rare_ranked_pages_visit_matches_without_scanning_the_ledger() {
    use rustx_session::sqlite::query_work;
    let root = TempDir::new().unwrap();
    let store = SearchIndexStore::open_or_create(&root.path().join("index.sqlite")).unwrap();
    let docs = (1..=2048)
        .map(|id| {
            let text = if matches!(id, 1 | 2047 | 2048) {
                "irisquartz"
            } else {
                "other"
            };
            make_doc("s1", "c1", id, i64::try_from(id).unwrap(), text)
        })
        .collect();
    apply_docs(&store, "s1", "c1", 0, 2048, docs);
    apply_docs(
        &store,
        "s1",
        "sibling",
        0,
        1,
        vec![make_doc("s1", "sibling", 1, 1, "irisquartz")],
    );
    let mut scope = uncompacted_scope("s1", "c1", 2048, 2048);
    scope.exclude_message_ids.push(msg("m-s1-c1-2048"));
    let mut req = search_req(
        "irisquartz",
        QueryPolicy::Strict,
        SearchScope::Conversation(Box::new(scope)),
    );
    req.include_month_buckets = true;
    req.limit = 1;
    query_work::capture(&store.lock_conn().unwrap());
    let first = store.search(&req).unwrap();
    req.expected_revision = Some(first.revision.clone());
    req.offset = 1;
    let second = store.search(&req).unwrap();
    let work = query_work::finish(&store.lock_conn().unwrap());
    assert!(first.has_more && !second.has_more);
    assert_eq!(first.total_unique_messages, 2);
    assert_eq!(first.by_month.values().sum::<u64>(), 2);
    assert_eq!(second.total_unique_messages, first.total_unique_messages);
    let ids = [
        first.hits[0].message_ordinal,
        second.hits[0].message_ordinal,
    ];
    assert_eq!(BTreeSet::from(ids), BTreeSet::from([1, 2047]));
    let steps: i64 = work.values().map(|statement| statement.total_steps).sum();
    assert!(
        (1..50_000).contains(&steps),
        "two rare pages used {steps} SQLite instructions"
    );
}

#[test]
fn narrow_ranked_pages_skip_unrelated_common_term_hits() {
    use rustx_session::sqlite::query_work;
    let root = TempDir::new().unwrap();
    let store = SearchIndexStore::open_or_create(&root.path().join("index.sqlite")).unwrap();
    for (session, count) in [("s1", 5), ("other", 4096)] {
        let docs = (1..=count)
            .map(|id| make_doc(session, "c", id, 1, "common"))
            .collect();
        apply_docs(&store, session, "c", 0, count, docs);
    }
    let scope = uncompacted_scope("s1", "c", 5, 5);
    let mut req = search_req(
        "common",
        QueryPolicy::Strict,
        SearchScope::Conversation(Box::new(scope)),
    );
    req.include_month_buckets = true;
    req.limit = 3;
    query_work::capture(&store.lock_conn().unwrap());
    let page = store.search(&req).unwrap();
    let work = query_work::finish(&store.lock_conn().unwrap());
    assert!(page.has_more);
    assert_eq!(page.hits.len(), 3);
    assert!(page.hits.iter().all(|hit| hit.session_id == session("s1")));
    assert_eq!(page.total_unique_messages, 5);
    assert_eq!(page.by_month.values().sum::<u64>(), 5);
    let steps: i64 = work.values().map(|statement| statement.total_steps).sum();
    assert!(
        (1..20_000).contains(&steps),
        "a five-message scope used {steps} instructions"
    );
}

#[test]
fn narrow_role_search_skips_unrelated_postings_even_when_the_ordinal_window_is_wide() {
    use rustx_session::sqlite::query_work;
    let root = TempDir::new().unwrap();
    let store = SearchIndexStore::open_or_create(&root.path().join("index.sqlite")).unwrap();
    for (session, count) in [("s1", 64), ("other", 2984)] {
        let docs = (1..=count)
            .map(|id| {
                let mut document = make_doc(session, "c", id, 1, "common");
                if id == 1 {
                    document.role = SearchMessageRole::Assistant;
                }
                document
            })
            .collect();
        apply_docs(&store, session, "c", 0, count, docs);
    }
    let mut scope = uncompacted_scope("s1", "c", 64, 64);
    scope.roles = Some(vec![SearchMessageRole::Assistant]);
    let req = search_req(
        "common",
        QueryPolicy::Strict,
        SearchScope::Conversation(Box::new(scope)),
    );
    query_work::capture(&store.lock_conn().unwrap());
    let page = store.search(&req).unwrap();
    let work = query_work::finish(&store.lock_conn().unwrap());
    assert_eq!(page.total_unique_messages, 1);
    assert_eq!(page.hits[0].message_id, msg("m-s1-c-1"));
    let steps: i64 = work.values().map(|statement| statement.total_steps).sum();
    assert!(
        (1..20_000).contains(&steps),
        "single assistant used {steps} instructions"
    );
}

#[test]
fn ranked_role_probe_stops_at_the_smaller_of_time_window_and_postings() {
    use rustx_session::sqlite::query_work;
    let root = TempDir::new().unwrap();
    let store = SearchIndexStore::open_or_create(&root.path().join("index.sqlite")).unwrap();
    let docs = (1..=8192)
        .map(|id| {
            let term = if id <= 100 { "common" } else { "other" };
            make_doc("s1", "c", id, i64::try_from(id).unwrap(), term)
        })
        .collect();
    apply_docs(&store, "s1", "c", 0, 8192, docs);
    for (query, since, until, budget) in [
        ("common", None, Some(2), 10_000),
        ("common", Some(101), None, 10_000),
        ("other", Some(1), Some(2048), 40_000),
    ] {
        let mut scope = uncompacted_scope("s1", "c", 8192, 8192);
        scope.since_ms = since;
        scope.until_ms = until;
        scope.roles = Some(vec![SearchMessageRole::Assistant]);
        let mut req = search_req(
            query,
            QueryPolicy::Strict,
            SearchScope::Conversation(Box::new(scope)),
        );
        req.include_month_buckets = true;
        query_work::capture(&store.lock_conn().unwrap());
        let page = store.search(&req).unwrap();
        let work = query_work::finish(&store.lock_conn().unwrap());
        assert_eq!(page.total_unique_messages, 0);
        assert!(page.by_month.is_empty() && page.hits.is_empty());
        let steps: i64 = work.values().map(|statement| statement.total_steps).sum();
        assert!(
            (1..budget).contains(&steps),
            "window {since:?} to {until:?} used {steps} instructions"
        );
    }
}

#[test]
fn ranked_pages_use_the_requested_retirement_partition() {
    use rustx_session::sqlite::query_work;
    let root = TempDir::new().unwrap();
    let store = SearchIndexStore::open_or_create(&root.path().join("index.sqlite")).unwrap();
    let docs = (1..=8192)
        .map(|id| {
            make_doc(
                "s1",
                "c",
                id,
                1,
                if id <= 64 || id == 8192 {
                    "common"
                } else {
                    "other"
                },
            )
        })
        .collect();
    apply_docs(&store, "s1", "c", 0, 8192, docs);
    for (filter, base, partition, expected) in [
        (
            RetirementFilter::RetiredOnly,
            1,
            RetiredPartition::ContinuousPrefix {
                retired_before_ordinal: 2,
            },
            &[1][..],
        ),
        (
            RetirementFilter::ActiveOnly,
            8191,
            RetiredPartition::ContinuousPrefix {
                retired_before_ordinal: 8192,
            },
            &[8192][..],
        ),
        (
            RetirementFilter::RetiredOnly,
            2,
            RetiredPartition::NonContiguous {
                base_frontier: 2,
                active_through_base: BTreeSet::from([1]),
            },
            &[2][..],
        ),
        (
            RetirementFilter::ActiveOnly,
            8192,
            RetiredPartition::NonContiguous {
                base_frontier: 8192,
                active_through_base: BTreeSet::from([7]),
            },
            &[7][..],
        ),
        (
            RetirementFilter::ActiveOnly,
            8191,
            RetiredPartition::NonContiguous {
                base_frontier: 8191,
                active_through_base: BTreeSet::from([7]),
            },
            &[7, 8192][..],
        ),
    ] {
        let mut scope = uncompacted_scope("s1", "c", 8192, 8192);
        let checkpoint = CheckpointId::new("ranked");
        scope.history.checkpoint_id = Some(checkpoint.clone());
        scope.history.retirement = CompactionRetirement::Compacted {
            checkpoint_id: checkpoint,
            base_frontier: base,
            retired_entry_ends: BTreeMap::from([(conv("c"), base)]),
            retired_partition: partition,
        };
        scope.retirement_filter = filter;
        let mut req = search_req(
            "common",
            QueryPolicy::Strict,
            SearchScope::Conversation(Box::new(scope)),
        );
        req.include_month_buckets = true;
        query_work::capture(&store.lock_conn().unwrap());
        let page = store.search(&req).unwrap();
        let work = query_work::finish(&store.lock_conn().unwrap());
        assert_eq!(page.total_unique_messages, expected.len() as u64);
        assert_eq!(
            page.by_month.values().sum::<u64>(),
            page.total_unique_messages
        );
        let mut ordinals: Vec<_> = page.hits.iter().map(|hit| hit.message_ordinal).collect();
        ordinals.sort_unstable();
        assert_eq!(ordinals, expected);
        let steps: i64 = work.values().map(|statement| statement.total_steps).sum();
        assert!(
            (1..20_000).contains(&steps),
            "{filter:?} for {expected:?} used {steps} instructions"
        );
    }
}

#[test]
fn deep_ranked_filters_bound_work_before_expanding_prefixes() {
    use rustx_session::sqlite::query_work;
    let root = TempDir::new().unwrap();
    let store = SearchIndexStore::open_or_create(&root.path().join("index.sqlite")).unwrap();
    let mut scope = uncompacted_scope("s", "31", 256, 8192);
    scope.history.segments.clear();
    for segment in 0..32 {
        let id = segment.to_string();
        let docs = (1..=256)
            .map(|entry| {
                let ordinal = segment * 256 + entry;
                let text = if ordinal <= 8 {
                    "common rare"
                } else {
                    "common"
                };
                let mut doc = make_doc("s", &id, entry, 1, text);
                doc.message_ordinal = ordinal;
                doc
            })
            .collect();
        apply_docs(&store, "s", &id, 0, 256, docs);
        scope.history.segments.push(LineageSegment {
            conversation_id: conv(&id),
            entry_through: 256,
            is_local: segment == 31,
        });
    }
    scope.roles = Some(vec![SearchMessageRole::Tool]);
    let check = |scope: ConversationSearchScope, text: &str, budget| {
        let req = search_req(
            text,
            QueryPolicy::Strict,
            SearchScope::Conversation(Box::new(scope)),
        );
        query_work::capture(&store.lock_conn().unwrap());
        let page = store.search(&req).unwrap();
        let work = query_work::finish(&store.lock_conn().unwrap());
        assert_eq!(page.total_unique_messages, 0);
        assert_eq!(page.hits, []);
        let steps: i64 = work.values().map(|statement| statement.total_steps).sum();
        assert!(
            (1..budget).contains(&steps),
            "{text} used {steps} instructions"
        );
        if text.ends_with('*') {
            assert!(!work.keys().any(|sql| sql.contains("MATCH")));
        }
    };
    let mut narrow = scope.clone();
    narrow.before_ordinal = Some(17);
    narrow.until_ms = Some(1);
    check(narrow, "rare", 10_000);
    check(scope.clone(), "com*", 120_000);

    let checkpoint = CheckpointId::new("deep");
    scope.history.checkpoint_id = Some(checkpoint.clone());
    scope.history.retirement = CompactionRetirement::Compacted {
        checkpoint_id: checkpoint,
        base_frontier: 8192,
        retired_entry_ends: scope
            .history
            .segments
            .iter()
            .map(|segment| (segment.conversation_id.clone(), 256))
            .collect(),
        retired_partition: RetiredPartition::NonContiguous {
            base_frontier: 8192,
            active_through_base: (1..8192).step_by(2).collect(),
        },
    };
    scope.retirement_filter = RetirementFilter::ActiveOnly;
    check(scope, "common", 240_000);
}

#[test]
fn ranked_time_window_skips_matches_outside_one_instant() {
    use rustx_session::sqlite::query_work;
    let root = TempDir::new().unwrap();
    let store = SearchIndexStore::open_or_create(&root.path().join("index.sqlite")).unwrap();
    let docs = (1..=2048)
        .map(|id| make_doc("s1", "c", id, i64::try_from(id).unwrap(), "common"))
        .collect();
    apply_docs(&store, "s1", "c", 0, 2048, docs);
    for (since, until, expected) in [(Some(2048), None, 2048), (None, Some(1), 1)] {
        let mut scope = uncompacted_scope("s1", "c", 2048, 2048);
        scope.since_ms = since;
        scope.until_ms = until;
        let req = search_req(
            "common",
            QueryPolicy::Strict,
            SearchScope::Conversation(Box::new(scope)),
        );
        query_work::capture(&store.lock_conn().unwrap());
        let page = store.search(&req).unwrap();
        let work = query_work::finish(&store.lock_conn().unwrap());
        assert_eq!(page.total_unique_messages, 1);
        assert_eq!(page.hits[0].message_id, msg(&format!("m-s1-c-{expected}")));
        let steps: i64 = work.values().map(|statement| statement.total_steps).sum();
        assert!(
            (1..20_000).contains(&steps),
            "single instant used {steps} instructions"
        );
    }
}

#[test]
fn partial_rebuild_cannot_relax_a_previously_covered_query() {
    let root = TempDir::new().unwrap();
    let path = root.path().join("index.sqlite");
    let scope = uncompacted_scope("s1", "c", 2, 2);
    let original = SearchIndexStore::open_or_create(&path).unwrap();
    apply_docs(
        &original,
        "s1",
        "c",
        0,
        2,
        vec![
            make_doc("s1", "c", 1, 1, "alpha"),
            make_doc("s1", "c", 2, 2, "alpha beta"),
        ],
    );
    assert!(
        original
            .is_lineage_covered(&scope.session_id, &scope.history)
            .unwrap()
            .covered
    );
    drop(original);
    super::store::rebuild_atomically(&path).unwrap();
    let store = SearchIndexStore::open_or_create(&path).unwrap();
    apply_docs(
        &store,
        "s1",
        "c",
        0,
        1,
        vec![make_doc("s1", "c", 1, 1, "alpha")],
    );
    let req = search_req(
        "alpha beta",
        QueryPolicy::Relaxed,
        SearchScope::Conversation(Box::new(scope)),
    );
    let page = store.search(&req).unwrap();
    assert!(page.incomplete);
    assert!(!page.relaxed_applied);
    assert_eq!(page.hits, []);
}

#[test]
fn explicit_read_waits_for_a_brief_exclusive_lock() {
    let root = TempDir::new().unwrap();
    let path = root.path().join("index.sqlite");
    let revision = SearchIndexStore::open_or_create(&path)
        .unwrap()
        .current_revision()
        .unwrap();
    let exclusive = rusqlite::Connection::open(&path).unwrap();
    exclusive
        .execute_batch("PRAGMA locking_mode=EXCLUSIVE; BEGIN EXCLUSIVE")
        .unwrap();
    std::thread::scope(|threads| {
        threads.spawn(move || {
            std::thread::sleep(Duration::from_millis(20));
            drop(exclusive);
        });
        assert_eq!(
            SearchIndexStore::open_readonly(&path)
                .unwrap()
                .current_revision()
                .unwrap(),
            revision
        );
    });
}

#[test]
fn opening_a_locked_index_bounds_precheck_and_explicit_search_waits() {
    let root = TempDir::new().unwrap();
    let path = root.path().join("index.sqlite");
    drop(SearchIndexStore::open_or_create(&path).unwrap());
    let exclusive = rusqlite::Connection::open(&path).unwrap();
    exclusive
        .execute_batch("PRAGMA locking_mode=EXCLUSIVE; BEGIN EXCLUSIVE")
        .unwrap();
    for budget in [Some(Duration::from_millis(50)), None] {
        let start = std::time::Instant::now();
        let result =
            SearchIndexStore::open_readonly_until(&path, budget.map(|limit| start + limit));
        assert!(matches!(result, Err(SearchError::TransientStorage(_))));
        assert!(
            start.elapsed() < Duration::from_secs(1),
            "{budget:?} {:?}",
            start.elapsed()
        );
    }
    drop(exclusive);
    SearchIndexStore::open_readonly(&path)
        .unwrap()
        .current_revision()
        .unwrap();
}

#[test]
fn a_reused_reader_bounds_lock_waits_after_a_precheck() {
    let root = TempDir::new().unwrap();
    let path = root.path().join("index.sqlite");
    let (store, scope) = seed_precheck_scope(&root);
    let revision = store.current_revision().unwrap();
    drop(store);
    let exclusive = rusqlite::Connection::open(&path).unwrap();
    exclusive
        .execute_batch("PRAGMA journal_mode=DELETE")
        .unwrap();
    let reader = SearchIndexStore::open_readonly(&path).unwrap();
    let lookup = reader
        .precheck_terms(
            &scope,
            &["rarealpha".into()],
            5,
            &tokio_util::sync::CancellationToken::new(),
            Some(std::time::Instant::now() + Duration::from_secs(1)),
        )
        .unwrap();
    assert_eq!(lookup.revision, revision);
    exclusive.execute_batch("BEGIN EXCLUSIVE").unwrap();
    let start = std::time::Instant::now();
    assert!(matches!(
        reader.current_revision(),
        Err(SearchError::TransientStorage(_))
    ));
    assert!(
        start.elapsed() < Duration::from_secs(1),
        "{:?}",
        start.elapsed()
    );
    drop(exclusive);
    assert_eq!(reader.current_revision().unwrap(), revision);
}

#[test]
fn committed_batch_requires_lineage_and_obeys_rewind_and_deletion() {
    use super::store::CommittedBatch;
    let dir = TempDir::new().unwrap();
    let store = SearchIndexStore::open_or_create(&dir.path().join("index.sqlite")).unwrap();
    let first = CommittedBatch {
        session_id: &session("s1"),
        conversation_id: &conv("c1"),
        after_entry_id: 0,
        examined_through: 2,
        documents: &[make_doc("s1", "c1", 2, 100, "entry two")],
        excluded_tool_occurrences: &[],
        fresh_root: true,
    };
    let apply = |batch| store.apply_committed_batch(batch, |_| true).unwrap();
    assert_eq!(
        apply(CommittedBatch {
            fresh_root: false,
            ..first
        }),
        BatchApplyOutcome::GapRejected { current_through: 0 }
    );
    assert_eq!(
        store.apply_committed_batch(first, |_| false).unwrap(),
        BatchApplyOutcome::SessionDeleted
    );
    let BatchApplyOutcome::Applied {
        revision,
        inserted_documents: 1,
        ..
    } = apply(first)
    else {
        panic!("root not indexed")
    };
    let second = CommittedBatch {
        after_entry_id: 2,
        examined_through: 3,
        documents: &[],
        fresh_root: false,
        ..first
    };
    assert!(matches!(
        apply(second),
        BatchApplyOutcome::Applied {
            examined_through: 3,
            ..
        }
    ));
    store
        .rewind_conversation(
            first.session_id,
            first.conversation_id,
            &revision.index_epoch,
            0,
            0,
        )
        .unwrap();
    assert_eq!(
        apply(first),
        BatchApplyOutcome::StaleGeneration {
            current_generation: 1
        }
    );
    store.purge_session(first.session_id).unwrap();
    assert_eq!(apply(first), BatchApplyOutcome::SessionDeleted);
}
