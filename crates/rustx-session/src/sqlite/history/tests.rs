use std::collections::{BTreeMap, BTreeSet};

use crate::working_set::SurfaceRevision;
use chrono::{TimeZone, Utc};
use rustx_events::types::RuntimeEvent;
use rustx_identity::{AttemptId, CheckpointId, ConversationId, MessageId, ToolCallId, ToolId};
use rustx_model::context::checkpoint::{CheckpointCandidate, CheckpointItem, CheckpointMessage};
use rustx_model::projected::{
    CanonicalMessageRef, DerivedModelMessage, ProjectedMessage, ProjectedUserKind,
    SemanticTransformation,
};
use rustx_transcript::message::content::TextBlock;
use rustx_transcript::message::types::{
    AgentStatusGenerationMetadata, AgentStatusModuleId, AssistantContentBlock,
    AssistantMessageBlock, ContentBlockIndex, ContextKind, InboundKind, MessageBlock,
    ToolCallOccurrenceRef, ToolMessageBlock, UserContentBlock, UserMessageBlock, UserSource,
};
use rustx_transcript::tools::invocation::NativeInvocationFact;
use rustx_transcript::tools::types::{
    CODE_MODE_TOOL_ID, ToolCall, ToolExecutionResult, ToolInvocationId, ToolResultContent,
};

use crate::Session;
use crate::history::{
    CompactionRetirement, ConversationHistoryScope, LineageSegment, RetiredPartition,
    RetiredTailStatus,
};
use crate::sqlite::test_support::{
    assistant_message, checkpoint_commit_fixture, checkpoint_fixture,
    commit_non_contiguous_checkpoint, envelope, original_success_tool_result, response_start,
    store, user_message,
};

fn commit_all_original_checkpoint(store: &Session, id: &str) -> CheckpointCandidate {
    let history = store.projected_history().unwrap();
    let items: Vec<CheckpointItem> = history.checkpoint_items(None).unwrap();
    let candidate = CheckpointCandidate {
        checkpoint_id: CheckpointId::new(id),
        expected_head: history.cut.checkpoint_id,
        read_cut: store.compaction_resource_cut().unwrap(),
        base_frontier: history.cut.ledger,
        items: items.try_into().unwrap(),
        prefix_coverage: None,
        summary_metadata: None,
        summary_generation: None,
    };
    store
        .commit_projection(checkpoint_commit_fixture(store, candidate.clone(), None))
        .unwrap();
    candidate
}

#[test]
fn compaction_receipt_recovers_the_original_native_cut_after_pending_changes() {
    use crate::observation::EnvelopeNativeObservation;
    let store = store();
    store
        .initialize(&[user_message("first", "initial")])
        .unwrap();
    let candidate = checkpoint_fixture(&store, "recover", 1, "summary");
    let input = checkpoint_commit_fixture(&store, candidate, None);
    let first = store.commit_projection(input).unwrap();
    let cut = store.observation_read_cut().unwrap();
    store
        .accept_inbound(crate::sqlite::test_support::draft("pending"))
        .unwrap();
    assert_ne!(
        store.observation_read_cut().unwrap().read.pending_total,
        cut.read.pending_total
    );
    let recovered = store
        .projection_receipt(&first.operation_id, &first.candidate_fingerprint)
        .unwrap()
        .unwrap();
    let batch = recovered.completed.observation.native_batch().unwrap();
    assert_eq!(batch.read_cut, cut);
}

fn append_programmatic_children(
    store: &Session,
    attempt: &AttemptId,
    assistant_id: &MessageId,
    tag: &str,
    child_tools: &[&str],
) {
    for (idx, tool_name) in child_tools.iter().enumerate() {
        let child_sequence = u32::try_from(idx + 1).unwrap();
        store
            .append_fixture_event(envelope(
                store.conversation_id(),
                &format!("child-{tag}-{child_sequence}-prepared"),
                Some(attempt.clone()),
                RuntimeEvent::NativeToolInvocation {
                    invocation_id: ToolInvocationId::Programmatic {
                        attempt_id: attempt.clone(),
                        parent: ToolCallOccurrenceRef::new(
                            assistant_id.clone(),
                            ContentBlockIndex::new(0),
                        ),
                        child_sequence,
                    },
                    tool_id: ToolId::new(*tool_name),
                    fact: NativeInvocationFact::Prepared {
                        tool_name: (*tool_name).to_owned(),
                        arguments_digest: "digest".into(),
                        arguments: Some("{}".into()),
                        display: None,
                    },
                },
            ))
            .unwrap();
    }
}

fn append_code_mode_turn_with_children(
    store: &Session,
    tag: &str,
    result_text: &str,
    child_tools: &[&str],
) -> (AttemptId, MessageId, MessageId, ToolCallId) {
    let attempt = response_start(store, tag);
    let call = ToolCall {
        id: ToolCallId::new(format!("call-{tag}")),
        tool_id: ToolId::new(CODE_MODE_TOOL_ID),
        name: "code_mode".into(),
        arguments: serde_json::json!({"script": "return 1;"}),
        arguments_error: None,
    };
    let assistant_id = MessageId::new(format!("assistant-{tag}"));
    let assistant = MessageBlock::Assistant(AssistantMessageBlock {
        aborted: false,
        id: assistant_id.clone(),
        content: vec![AssistantContentBlock::ToolCall(call.clone())],
    });
    store
        .append_canonical_with_event(
            &assistant,
            envelope(
                store.conversation_id(),
                &format!("assistant-evt-{tag}"),
                Some(attempt.clone()),
                RuntimeEvent::AssistantMessageCommitted {
                    aborted: false,
                    message_id: assistant_id.clone(),
                },
            ),
        )
        .unwrap();
    store
        .append_fixture_event(envelope(
            store.conversation_id(),
            &format!("tool-start-{tag}"),
            Some(attempt.clone()),
            RuntimeEvent::ToolExecutionStarted {
                tool_call_id: call.id.clone(),
                tool_id: call.tool_id.clone(),
            },
        ))
        .unwrap();
    append_programmatic_children(store, &attempt, &assistant_id, tag, child_tools);
    let result = ToolExecutionResult {
        content: vec![ToolResultContent::Text(TextBlock {
            text: result_text.to_owned(),
        })],
        ..original_success_tool_result()
    };
    store
        .append_fixture_event(envelope(
            store.conversation_id(),
            &format!("tool-done-{tag}"),
            Some(attempt.clone()),
            RuntimeEvent::ToolExecutionCompleted {
                tool_call_id: call.id.clone(),
                tool_id: call.tool_id.clone(),
                result: result.clone().into(),
            },
        ))
        .unwrap();
    let result_id = MessageId::new(format!("result-{tag}"));
    let tool_message = MessageBlock::Tool(ToolMessageBlock {
        id: result_id.clone(),
        occurrence: ToolCallOccurrenceRef::new(assistant_id.clone(), ContentBlockIndex::new(0)),
        tool_call_id: call.id.clone(),
        tool_id: call.tool_id,
        result: result.into(),
    });
    store
        .append_canonical_with_event(
            &tool_message,
            envelope(
                store.conversation_id(),
                &format!("tool-msg-evt-{tag}"),
                Some(attempt.clone()),
                RuntimeEvent::ToolMessageCommitted {
                    message_id: result_id.clone(),
                    tool_call_id: call.id.clone(),
                },
            ),
        )
        .unwrap();
    (attempt, assistant_id, result_id, call.id)
}

#[test]
fn every_retirement_partition_and_clip_matches_the_row_oracle() {
    for end in 0..=12 {
        for mask in 0..(1_u64 << end) {
            let active: BTreeSet<_> = (1..=end).filter(|&n| mask & (1 << (n - 1)) != 0).collect();
            let retired: Vec<_> = (1..=end).filter(|n| !active.contains(n)).collect();
            let expected = if retired.is_empty() {
                RetiredPartition::Empty
            } else if retired.iter().copied().eq(1..=retired.len() as u64) {
                RetiredPartition::ContinuousPrefix {
                    retired_before_ordinal: retired.len() as u64 + 1,
                }
            } else {
                RetiredPartition::NonContiguous {
                    base_frontier: end,
                    active_through_base: active.clone(),
                }
            };
            let partition = RetiredPartition::from_originals(
                end,
                active,
                retired.last().copied().unwrap_or_default(),
            );
            assert_eq!(partition, expected);
            for through in 0..=end + 1 {
                assert!(
                    partition.newest_first(through).eq(retired
                        .iter()
                        .rev()
                        .copied()
                        .filter(|&n| n <= through))
                );
            }
        }
    }
}

#[test]
fn retirement_scope_helpers() {
    let scope = ConversationHistoryScope {
        conversation_id: ConversationId::generate(),
        checkpoint_id: Some(CheckpointId::new("cp")),
        readable_end_entry: 10,
        readable_end_ordinal: 5,
        segments: vec![LineageSegment {
            conversation_id: ConversationId::generate(),
            entry_through: 10,
            is_local: true,
        }],
        retirement: CompactionRetirement::Compacted {
            checkpoint_id: CheckpointId::new("cp"),
            base_frontier: 4,
            retired_entry_ends: BTreeMap::new(),
            retired_partition: RetiredPartition::NonContiguous {
                base_frontier: 4,
                active_through_base: BTreeSet::from([1, 4]),
            },
        },
    };
    assert!(scope.is_compacted());
    assert!(scope.has_retired_messages());
    assert_eq!(scope.retired_before_ordinal(), None);
    assert_eq!(
        scope.active_through_base_ordinals(),
        Some(&BTreeSet::from([1, 4]))
    );
    assert!(scope.is_ordinal_active(1));
    assert!(scope.is_ordinal_retired(2));
    assert!(scope.is_ordinal_retired(3));
    assert!(scope.is_ordinal_active(4));
    assert!(scope.is_ordinal_active(5));
    assert!(!scope.is_ordinal_in_scope(0));
    assert!(!scope.is_ordinal_in_scope(6));
    assert!(!scope.is_ordinal_active(6));
    assert!(!scope.is_ordinal_retired(6));
}

#[test]
fn empty_and_uncompacted_scopes_report_no_compaction() {
    let store = store();
    store.initialize(&[]).unwrap();

    let empty = store.capture_history_scope().unwrap();
    assert_eq!(empty.readable_end_entry, 0);
    assert_eq!(empty.readable_end_ordinal, 0);
    assert!(!empty.is_compacted());
    assert!(!empty.has_retired_messages());
    assert_eq!(empty.retired_before_ordinal(), None);
    assert_eq!(empty.checkpoint_id, None);
    assert_eq!(empty.retirement, CompactionRetirement::NoCompaction);
    assert_eq!(empty.segments.len(), 1);
    assert!(empty.segments[0].is_local);
    assert_eq!(empty.segments[0].entry_through, 0);
    assert_eq!(
        store.read_history_tail(&empty, 5).unwrap().status,
        RetiredTailStatus::NoCompaction
    );
    assert_eq!(
        store
            .read_history_range(&empty, None, None, None, 10)
            .unwrap()
            .records,
        []
    );

    store.append_canonical(&user_message("m1", "one")).unwrap();
    store.append_canonical(&user_message("m2", "two")).unwrap();
    let scope = store.capture_history_scope().unwrap();
    assert_eq!(scope.readable_end_ordinal, 2);
    assert_eq!(scope.segments[0].entry_through, scope.readable_end_entry);
    assert!(!scope.is_compacted());
    assert!(!scope.has_retired_messages());
    let tail = store.read_history_tail(&scope, 5).unwrap();
    assert_eq!(tail.status, RetiredTailStatus::NoCompaction);
    assert_eq!(tail.records, []);

    let range = store
        .read_history_range(&scope, None, Some(u64::MAX), None, 10)
        .unwrap();
    assert!(!range.has_more);
    assert_eq!(range.next_after_ordinal, None);
    assert_eq!(range.records.len(), 2);
    assert!(range.records.iter().all(|record| record.active));
    assert_eq!(
        store
            .read_history_range(&scope, None, None, Some(u64::MAX), 10)
            .unwrap()
            .records,
        []
    );
}

#[test]
fn checkpoint_with_empty_retired_set_is_distinct_from_no_compaction() {
    let store = store();
    store
        .initialize(&[
            user_message("m1", "one"),
            assistant_message("m2", "two"),
            user_message("m3", "three"),
        ])
        .unwrap();
    commit_all_original_checkpoint(&store, "cp-empty-retired");

    let scope = store.capture_history_scope().unwrap();
    assert!(scope.is_compacted());
    assert!(!scope.has_retired_messages());
    assert_eq!(
        scope.checkpoint_id,
        Some(CheckpointId::new("cp-empty-retired"))
    );
    assert_eq!(scope.retired_before_ordinal(), None);
    assert!(matches!(
        &scope.retirement,
        CompactionRetirement::Compacted {
            retired_partition: RetiredPartition::Empty,
            base_frontier: 3,
            ..
        }
    ));
    assert!((1..=3).all(|ordinal| scope.is_ordinal_active(ordinal)));
    let tail = store.read_history_tail(&scope, 5).unwrap();
    assert_eq!(tail.status, RetiredTailStatus::EmptyRetiredSet);
    assert_eq!(tail.records, []);
    assert!(scope.is_ordinal_active(1));
    assert!(scope.is_ordinal_active(2));
    assert!(scope.is_ordinal_active(3));
    assert!(!scope.is_ordinal_retired(1));
}

#[test]
fn repeated_compaction_continuous_prefix_and_tail_ordering() {
    let store = store();
    store
        .initialize(&[
            user_message("m1", "one"),
            assistant_message("m2", "two"),
            user_message("m3", "three"),
            assistant_message("m4", "four"),
        ])
        .unwrap();
    let cp1 = checkpoint_fixture(&store, "cp-1", 2, "summary 1");
    store
        .commit_projection(checkpoint_commit_fixture(&store, cp1, None))
        .unwrap();

    store.append_canonical(&user_message("m5", "five")).unwrap();
    store
        .append_canonical(&assistant_message("m6", "six"))
        .unwrap();

    let scope1 = store.capture_history_scope().unwrap();
    assert_eq!(scope1.checkpoint_id, Some(CheckpointId::new("cp-1")));
    assert_eq!(scope1.retired_before_ordinal(), Some(3));
    assert!(scope1.has_retired_messages());
    assert!(scope1.is_ordinal_retired(1));
    assert!(scope1.is_ordinal_retired(2));
    assert!(scope1.is_ordinal_active(3));
    assert!(scope1.is_ordinal_active(6));

    let cp2 = checkpoint_fixture(&store, "cp-2", 2, "summary 2");
    store
        .commit_projection(checkpoint_commit_fixture(&store, cp2, None))
        .unwrap();

    let scope2 = store.capture_history_scope().unwrap();
    assert_eq!(scope2.checkpoint_id, Some(CheckpointId::new("cp-2")));
    assert_eq!(scope2.retired_before_ordinal(), Some(4));
    assert!(scope2.is_ordinal_retired(1));
    assert!(scope2.is_ordinal_retired(2));
    assert!(scope2.is_ordinal_retired(3));
    assert!(scope2.is_ordinal_active(4));
    assert!(scope2.is_ordinal_active(6));

    let tail = store.read_history_tail(&scope2, 2).unwrap();
    assert_eq!(tail.status, RetiredTailStatus::Available);
    let ids: Vec<&str> = tail
        .records
        .iter()
        .map(|record| record.message_id.as_str())
        .collect();
    assert_eq!(ids, vec!["m2", "m3"]);
    assert!(tail.records.iter().all(|record| !record.active));

    let full_tail = store.read_history_tail(&scope2, 10).unwrap();
    let full_ids: Vec<&str> = full_tail
        .records
        .iter()
        .map(|record| record.message_id.as_str())
        .collect();
    assert_eq!(full_ids, vec!["m1", "m2", "m3"]);
}

#[test]
fn non_contiguous_retention_tracks_exact_active_set() {
    let store = store();
    store
        .initialize(&[
            user_message("m1", "kept-early"),
            assistant_message("m2", "retired-mid-1"),
            user_message("m3", "retired-mid-2"),
            assistant_message("m4", "kept-late"),
        ])
        .unwrap();
    commit_non_contiguous_checkpoint(&store, "cp-noncontig", 1, 1..3, "summary of m2 and m3");
    store
        .append_canonical(&user_message("m5", "tail-active"))
        .unwrap();

    let scope = store.capture_history_scope().unwrap();
    assert!(scope.is_compacted());
    assert!(scope.has_retired_messages());
    assert_eq!(scope.retired_before_ordinal(), None);
    assert_eq!(
        scope.active_through_base_ordinals(),
        Some(&BTreeSet::from([1, 4]))
    );
    assert!(scope.is_ordinal_active(1));
    assert!(scope.is_ordinal_retired(2));
    assert!(scope.is_ordinal_retired(3));
    assert!(scope.is_ordinal_active(4));
    assert!(scope.is_ordinal_active(5));

    let range = store
        .read_history_range(&scope, Some(1), Some(5), None, 10)
        .unwrap();
    let activity: Vec<(&str, bool)> = range
        .records
        .iter()
        .map(|record| (record.message_id.as_str(), record.active))
        .collect();
    assert_eq!(
        activity,
        vec![
            ("m1", true),
            ("m2", false),
            ("m3", false),
            ("m4", true),
            ("m5", true),
        ]
    );

    let tail_all = store.read_history_tail(&scope, 5).unwrap();
    assert_eq!(tail_all.status, RetiredTailStatus::Available);
    assert_eq!(
        tail_all
            .records
            .iter()
            .map(|record| record.message_id.as_str())
            .collect::<Vec<_>>(),
        vec!["m2", "m3"]
    );
    let tail_one = store.read_history_tail(&scope, 1).unwrap();
    assert_eq!(tail_one.status, RetiredTailStatus::Available);
    assert_eq!(
        tail_one
            .records
            .iter()
            .map(|record| record.message_id.as_str())
            .collect::<Vec<_>>(),
        vec!["m3"]
    );
}

#[test]
fn a_corrupt_fork_cannot_wait_for_its_own_history() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("session.sqlite");
    let parent = Session::open(ConversationId::generate(), &path).unwrap();
    parent
        .initialize(&[user_message("a", "first question")])
        .unwrap();
    let cut = parent.read_lineage_cut(SurfaceRevision::new(1)).unwrap();
    let id = ConversationId::generate();
    Session::create_fork(&path, &id, &cut, 1).unwrap();
    let child = Session::open(id, &path).unwrap();
    let connection = child.lock().unwrap();
    connection
        .execute_batch("PRAGMA ignore_check_constraints=ON")
        .unwrap();
    connection
        .execute(
            "UPDATE conversations SET parent_id=id WHERE id=rustx_conversation_row()",
            [],
        )
        .unwrap();
    assert!(crate::sqlite::forks::history(&connection).is_err());
    drop(connection);
    assert!(child.initialize_session().is_err());
}

#[test]
fn cold_fork_readers_validate_even_an_intermediate_branch_without_local_entries() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("store.sqlite");
    let parent = Session::open(ConversationId::generate(), &path).unwrap();
    parent
        .initialize(&[
            user_message("one", "question"),
            assistant_message("two", "answer"),
        ])
        .unwrap();
    let revision = SurfaceRevision::new(2);
    let source = parent.read_lineage_cut(revision).unwrap();
    let mid = ConversationId::generate();
    Session::create_fork(&path, &mid, &source, 2).unwrap();
    let branch = Session::open(mid.clone(), &path).unwrap();
    let cut = branch.read_lineage_cut(revision).unwrap();
    let child = ConversationId::generate();
    Session::create_fork(&path, &child, &cut, 2).unwrap();
    drop((branch, parent));
    for field in [
        "surface_revision",
        "mutation",
        "transcript_count",
        "pending_count",
        "inbound_seq",
    ] {
        let cold = dir.path().join(field);
        std::fs::copy(&path, &cold).unwrap();
        let db = rusqlite::Connection::open(&cold).unwrap();
        assert_eq!(
            db.execute(
                "UPDATE conversations SET record=json_remove(record,?2) WHERE key=?1",
                rusqlite::params![mid.as_str(), format!("$.{field}")]
            )
            .unwrap(),
            1
        );
        drop(db);
        let leaf = Session::open_existing(child.clone(), &cold).unwrap();
        assert!(leaf.read_lineage_cut(revision).is_err(), "{field}");
    }
}

#[test]
fn cold_readers_keep_the_exact_fork_cut_through_unchanged_nodes() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("store.sqlite");
    let cold = dir.path().join("cold.sqlite");
    let parent = Session::open(ConversationId::generate(), &path).unwrap();
    let messages = [
        user_message("one", "first question"),
        assistant_message("two", "first answer"),
        user_message("three", "edit here"),
        assistant_message("four", "last answer"),
    ];
    parent.initialize(&messages).unwrap();
    let checkpoint = checkpoint_fixture(&parent, "installed", 2, "earlier summary");
    parent
        .commit_projection(checkpoint_commit_fixture(&parent, checkpoint, None))
        .unwrap();
    let revision = SurfaceRevision::new(4);
    let mut cut = parent.read_lineage_cut(revision).unwrap();
    for _ in 0..5 {
        let id = ConversationId::generate();
        Session::create_fork(&path, &id, &cut, 4).unwrap();
        let branch = Session::open(id, &path).unwrap();
        cut = branch.read_lineage_cut(revision).unwrap();
    }
    let shorter = ConversationId::generate();
    Session::create_fork(&path, &shorter, &cut, 2).unwrap();
    parent
        .append_canonical(&user_message("five", "later parent input"))
        .unwrap();
    drop(parent);
    std::fs::copy(&path, &cold).unwrap();
    let barrier = std::sync::Barrier::new(4);
    std::thread::scope(|scope| {
        for _ in 0..4 {
            scope.spawn(|| {
                barrier.wait();
                let leaf = Session::open_existing(cut.conversation_id.clone(), &cold).unwrap();
                let reopened = leaf.read_lineage_cut(revision).unwrap();
                assert_eq!(reopened.canonical, messages);
                assert_eq!(reopened.projections, cut.projections);
                assert_eq!(reopened.turns, cut.turns);
                assert_eq!(reopened.addresses, cut.addresses);
                assert_eq!(
                    leaf.capture_history_scope().unwrap().checkpoint_id,
                    Some(CheckpointId::new("installed"))
                );
            });
        }
    });
    let shorter = Session::open_existing(shorter, &cold).unwrap();
    assert_eq!(shorter.load_canonical().unwrap(), messages[..2]);
    assert_eq!(shorter.capture_history_scope().unwrap().checkpoint_id, None);
}

#[test]
fn multi_level_tree_fork_enforces_recursive_min_and_excludes_siblings() {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("store.sqlite");
    let conv_a = ConversationId::generate();
    let conv_b = ConversationId::generate();
    let conv_c = ConversationId::generate();
    let conv_d = ConversationId::generate();

    let store_a = Session::open(conv_a.clone(), &path).unwrap();
    store_a.initialize(&[]).unwrap();
    for index in 1..=90 {
        store_a
            .append_canonical(&user_message(&format!("a-{index}"), &format!("A {index}")))
            .unwrap();
    }
    let cut_a80 = store_a.read_lineage_cut(SurfaceRevision::new(80)).unwrap();
    Session::create_fork(&path, &conv_b, &cut_a80, 80).unwrap();

    let store_b = Session::open(conv_b.clone(), &path).unwrap();
    for index in 81..=85 {
        store_b
            .append_canonical(&user_message(&format!("b-{index}"), &format!("B {index}")))
            .unwrap();
    }
    let branch_source_cut = store_b.read_lineage_cut(SurfaceRevision::new(85)).unwrap();
    Session::create_fork(&path, &conv_c, &branch_source_cut, 30).unwrap();
    Session::create_fork(&path, &conv_d, &branch_source_cut, 85).unwrap();

    let store_d = Session::open(conv_d.clone(), &path).unwrap();
    store_d
        .append_canonical(&user_message("d-only", "sibling D"))
        .unwrap();

    let store_c = Session::open(conv_c.clone(), &path).unwrap();
    let scope_c = store_c.capture_history_scope().unwrap();
    assert_eq!(scope_c.segments.len(), 3);
    assert_eq!(scope_c.segments[0].conversation_id, conv_a);
    assert_eq!(scope_c.segments[1].conversation_id, conv_b);
    assert_eq!(scope_c.segments[2].conversation_id, conv_c);
    assert!(!scope_c.segments[0].is_local);
    assert!(!scope_c.segments[1].is_local);
    assert!(scope_c.segments[2].is_local);
    assert_eq!(scope_c.segments[0].entry_through, 30);
    assert_eq!(scope_c.segments[1].entry_through, 30);
    assert_eq!(scope_c.readable_end_entry, 30);
    assert_eq!(scope_c.readable_end_ordinal, 30);
    assert_eq!(scope_c.segments[2].entry_through, 0);

    let all_c = store_c
        .read_history_range(&scope_c, None, None, None, 100)
        .unwrap();
    assert_eq!(all_c.records.len(), 30);
    assert_eq!(
        all_c.records.last().unwrap().message_id,
        MessageId::new("a-30")
    );
    assert!(
        all_c
            .records
            .iter()
            .all(|record| record.source_conversation_id == conv_a)
    );

    let items = store_c
        .read_history_items(
            &scope_c,
            &[
                MessageId::new("a-30"),
                MessageId::new("a-31"),
                MessageId::new("b-81"),
                MessageId::new("d-only"),
            ],
            5,
        )
        .unwrap();
    let item_ids: Vec<&str> = items
        .iter()
        .map(|record| record.message_id.as_str())
        .collect();
    assert_eq!(
        item_ids,
        vec!["a-25", "a-26", "a-27", "a-28", "a-29", "a-30"]
    );

    let clamped = store_c
        .read_history_items(&scope_c, &[MessageId::new("a-1")], usize::MAX)
        .unwrap();
    assert_eq!(clamped.len(), 30);

    assert!(
        store_b
            .read_history_range(&scope_c, None, None, None, 10)
            .is_err()
    );
}

#[test]
fn tree_fork_with_zero_retained_and_inherited_context_reset() {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("store.sqlite");
    let parent_id = ConversationId::generate();
    let zero_fork_id = ConversationId::generate();
    let context_fork_id = ConversationId::generate();

    let parent = Session::open(parent_id.clone(), &path).unwrap();
    let status = MessageBlock::User(UserMessageBlock {
        id: MessageId::new("status-codemode"),
        content: vec![UserContentBlock::Text(TextBlock {
            text: "code mode directory".into(),
        })],
        source: UserSource::Runtime,
        kind: InboundKind::Context(ContextKind::AgentStatus(
            AgentStatusGenerationMetadata::new(
                Utc.with_ymd_and_hms(2026, 8, 27, 6, 0, 0).unwrap(),
                vec![AgentStatusModuleId::CodeMode],
            )
            .unwrap(),
        )),
        timestamp: None,
    });
    parent.initialize(&[status]).unwrap();
    let cut = parent.read_lineage_cut(SurfaceRevision::new(1)).unwrap();

    Session::create_fork(&path, &zero_fork_id, &cut, 0).unwrap();
    let zero_fork = Session::open(zero_fork_id.clone(), &path).unwrap();
    let scope = zero_fork.capture_history_scope().unwrap();
    assert_eq!(scope.segments[0].entry_through, 0);
    assert_eq!(scope.segments[1].entry_through, 0);
    assert_eq!(scope.readable_end_entry, 0);
    assert_eq!(scope.readable_end_ordinal, 0);
    assert_eq!(
        zero_fork
            .read_history_range(&scope, None, None, None, 10)
            .unwrap()
            .records,
        []
    );
    assert_eq!(
        zero_fork
            .read_history_items(&scope, &[MessageId::new("status-codemode")], 2)
            .unwrap(),
        []
    );

    zero_fork
        .append_canonical(&user_message("local-1", "only local"))
        .unwrap();
    let after_append = zero_fork.capture_history_scope().unwrap();
    assert_eq!(after_append.readable_end_ordinal, 1);
    let rows = zero_fork
        .read_history_range(&after_append, None, None, None, 10)
        .unwrap();
    assert_eq!(rows.records.len(), 1);
    assert_eq!(rows.records[0].source_conversation_id, zero_fork_id);
    assert_eq!(rows.records[0].message_id, MessageId::new("local-1"));

    Session::create_fork(&path, &context_fork_id, &cut, 1).unwrap();
    let context_fork = Session::open(context_fork_id, &path).unwrap();
    let parent_scope = parent.capture_history_scope().unwrap();
    let parent_row = parent
        .read_history_range(&parent_scope, None, None, None, 10)
        .unwrap()
        .records
        .remove(0);
    let fork_scope = context_fork.capture_history_scope().unwrap();
    let fork_row = context_fork
        .read_history_range(&fork_scope, None, None, None, 10)
        .unwrap()
        .records
        .remove(0);
    let MessageBlock::User(parent_user) = parent_row.message else {
        panic!("expected user message");
    };
    let MessageBlock::User(fork_user) = fork_row.message else {
        panic!("expected user message");
    };
    assert!(matches!(
        parent_user.kind,
        InboundKind::Context(ContextKind::AgentStatus(_))
    ));
    assert!(matches!(
        fork_user.kind,
        InboundKind::Context(ContextKind::NativeEnvironment)
    ));
}

fn build_fork_local_checkpoint(fork: &Session, id: &str) -> CheckpointCandidate {
    let fork_head = fork.compaction_resource_cut().unwrap();
    let canonical = fork.load_canonical().unwrap();
    let summary = CheckpointItem {
        message: CheckpointMessage::Derived(Box::new(DerivedModelMessage {
            message: ProjectedMessage::User {
                content: vec![UserContentBlock::Text(TextBlock {
                    text: "fork local summary".into(),
                })],
                source: UserSource::Runtime,
                kind: ProjectedUserKind::Message,
                timestamp: None,
            },
            sources: canonical
                .iter()
                .take(3)
                .map(|message| CanonicalMessageRef::of(fork.conversation_id(), message))
                .collect(),
            checkpoint_sources: [].into(),
            transformations: vec![SemanticTransformation::Summary],
        })),
        call_sources: Vec::new(),
        result_call: None,
    };
    let tail = canonical.into_iter().skip(3).map(|message| CheckpointItem {
        message: CheckpointMessage::Original(CanonicalMessageRef::of(
            fork.conversation_id(),
            &message,
        )),
        call_sources: Vec::new(),
        result_call: None,
    });
    CheckpointCandidate {
        checkpoint_id: CheckpointId::new(id),
        expected_head: None,
        read_cut: fork_head.clone(),
        base_frontier: fork_head.ledger,
        items: std::iter::once(summary)
            .chain(tail)
            .collect::<Vec<_>>()
            .try_into()
            .unwrap(),
        prefix_coverage: None,
        summary_metadata: None,
        summary_generation: None,
    }
}

#[test]
fn tree_fork_inherits_parent_checkpoint_and_supports_local_checkpoint() {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("store.sqlite");
    let parent_id = ConversationId::generate();
    let fork_id = ConversationId::generate();

    let parent = Session::open(parent_id, &path).unwrap();
    parent
        .initialize(&[
            user_message("m1", "one"),
            assistant_message("m2", "two"),
            user_message("m3", "three"),
            assistant_message("m4", "four"),
        ])
        .unwrap();
    assert!(!parent.may_have_retired_messages(&parent.projected_history().unwrap().cut));
    let cp1 = checkpoint_fixture(&parent, "cp-parent-1", 2, "parent summary 1");
    parent
        .commit_projection(checkpoint_commit_fixture(&parent, cp1, None))
        .unwrap();
    let cut = parent.read_lineage_cut(SurfaceRevision::new(4)).unwrap();
    Session::create_fork(&path, &fork_id, &cut, 4).unwrap();

    parent
        .append_canonical(&user_message("m5", "five"))
        .unwrap();
    let cp2 = checkpoint_fixture(&parent, "cp-parent-2", 2, "parent summary 2");
    parent
        .commit_projection(checkpoint_commit_fixture(&parent, cp2, None))
        .unwrap();

    let fork = Session::open(fork_id, &path).unwrap();
    let inherited_scope = fork.capture_history_scope().unwrap();
    assert_eq!(
        inherited_scope.checkpoint_id,
        Some(CheckpointId::new("cp-parent-1"))
    );
    assert_eq!(fork.projected_history().unwrap().cut.checkpoint_id, None);
    assert!(fork.may_have_retired_messages(&fork.projected_history().unwrap().cut));
    assert!(parent.may_have_retired_messages(&parent.projected_history().unwrap().cut));
    assert_eq!(inherited_scope.retired_before_ordinal(), Some(3));
    assert_eq!(inherited_scope.readable_end_ordinal, 4);
    let inherited_tail = fork.read_history_tail(&inherited_scope, 10).unwrap();
    assert_eq!(inherited_tail.status, RetiredTailStatus::Available);
    assert_eq!(
        inherited_tail
            .records
            .iter()
            .map(|record| record.message_id.as_str())
            .collect::<Vec<_>>(),
        vec!["m1", "m2"]
    );

    fork.append_canonical(&user_message("f5", "fork five"))
        .unwrap();
    let fork_local_cp = build_fork_local_checkpoint(&fork, "cp-fork-local");
    fork.commit_projection(checkpoint_commit_fixture(&fork, fork_local_cp, None))
        .unwrap();
    let local_scope = fork.capture_history_scope().unwrap();
    assert_eq!(
        local_scope.checkpoint_id,
        Some(CheckpointId::new("cp-fork-local"))
    );
    assert_eq!(local_scope.retired_before_ordinal(), Some(4));
    let local_tail = fork.read_history_tail(&local_scope, 10).unwrap();
    assert_eq!(
        local_tail
            .records
            .iter()
            .map(|record| record.message_id.as_str())
            .collect::<Vec<_>>(),
        vec!["m1", "m2", "m3"]
    );
}

#[test]
fn concurrent_appends_do_not_alter_captured_scope_reads() {
    let store = store();
    store
        .initialize(&[
            user_message("m1", "one"),
            assistant_message("m2", "two"),
            user_message("m3", "three"),
        ])
        .unwrap();
    let cp = checkpoint_fixture(&store, "cp-cut", 1, "summary");
    store
        .commit_projection(checkpoint_commit_fixture(&store, cp, None))
        .unwrap();

    let scope = store.capture_history_scope().unwrap();
    assert_eq!(scope.readable_end_ordinal, 3);

    store.append_canonical(&user_message("m4", "four")).unwrap();
    store
        .append_canonical(&assistant_message("m5", "five"))
        .unwrap();
    let cp2 = checkpoint_fixture(&store, "cp-later", 2, "later summary");
    store
        .commit_projection(checkpoint_commit_fixture(&store, cp2, None))
        .unwrap();

    let items = store
        .read_history_items(&scope, &[MessageId::new("m3"), MessageId::new("m4")], 2)
        .unwrap();
    assert_eq!(
        items
            .iter()
            .map(|record| record.message_id.as_str())
            .collect::<Vec<_>>(),
        vec!["m1", "m2", "m3"]
    );

    let page1 = store
        .read_history_range(&scope, None, None, None, 2)
        .unwrap();
    assert!(page1.has_more);
    assert_eq!(page1.next_after_ordinal, Some(2));
    let page2 = store
        .read_history_range(&scope, None, None, page1.next_after_ordinal, 2)
        .unwrap();
    assert!(!page2.has_more);
    assert_eq!(page2.next_after_ordinal, None);
    assert_eq!(
        page2
            .records
            .iter()
            .map(|record| record.message_id.as_str())
            .collect::<Vec<_>>(),
        vec!["m3"]
    );

    let tail = store.read_history_tail(&scope, 10).unwrap();
    assert_eq!(tail.status, RetiredTailStatus::Available);
    assert_eq!(
        tail.records
            .iter()
            .map(|record| record.message_id.as_str())
            .collect::<Vec<_>>(),
        vec!["m1"]
    );
}

fn append_cancelled_gap(store: &Session, event_id: &str, attempt: &str) {
    store
        .append_fixture_event(envelope(
            store.conversation_id(),
            event_id,
            None,
            RuntimeEvent::AttemptCancelled {
                attempt_id: AttemptId::new(attempt),
                reason: rustx_transcript::runtime::types::CancellationReason::UserRequested,
            },
        ))
        .unwrap();
}

#[test]
fn scan_physical_messages_handles_indirect_results_gaps_rewind_budgets_and_code_mode() {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("store.sqlite");
    let parent_id = ConversationId::generate();
    let parent = Session::open(parent_id, &path).unwrap();
    parent.initialize(&[]).unwrap();
    let (_, assistant_id, result_id, _) = append_code_mode_turn_with_children(
        &parent,
        "cm1",
        "indirect code mode payload",
        &["mcp-zeta", "mcp-alpha", "mcp-zeta"],
    );
    let tool_pos: Option<i64> = parent
        .lock()
        .unwrap()
        .query_row(
            "SELECT tool_result_position FROM entries WHERE message_id = ?1",
            [result_id.as_str()],
            |row| row.get(0),
        )
        .unwrap();
    assert!(tool_pos.is_some());
    append_cancelled_gap(&parent, "gap-1", "gap-attempt-1");
    append_cancelled_gap(&parent, "gap-2", "gap-attempt-2");

    let full = parent.scan_physical_messages(0, 100, 1024 * 1024).unwrap();
    assert!(!full.rewound);
    assert!(!full.has_more);
    assert_eq!(full.examined_through, full.physical_frontier);
    assert_eq!(full.records.len(), 2);
    assert_eq!(full.records[0].message_id, assistant_id);
    assert_eq!(full.records[1].message_id, result_id);
    let expected_children = BTreeMap::from([(
        ContentBlockIndex::new(0),
        vec![ToolId::new("mcp-alpha"), ToolId::new("mcp-zeta")],
    )]);
    assert_eq!(
        full.records[0].programmatic_child_tool_ids,
        expected_children
    );
    assert_eq!(
        full.records[1].programmatic_child_tool_ids,
        expected_children
    );
    let MessageBlock::Tool(tool_block) = &full.records[1].message else {
        panic!("expected tool message");
    };
    assert!(matches!(
        tool_block.result.content.first(),
        Some(ToolResultContent::Text(text)) if text.text == "indirect code mode payload"
    ));

    let rewound = parent
        .scan_physical_messages(full.physical_frontier + 1, 10, 1024)
        .unwrap();
    assert!(rewound.rewound);
    assert!(!rewound.has_more);
    assert_eq!(rewound.examined_through, full.physical_frontier);
    assert_eq!(rewound.records, []);
    let rewound_max = parent.scan_physical_messages(u64::MAX, 10, 1024).unwrap();
    assert!(rewound_max.rewound);
    assert_eq!(rewound_max.examined_through, full.physical_frontier);

    let gap_scan = parent
        .scan_physical_messages(full.records[1].entry_id, 10, 1024)
        .unwrap();
    assert!(!gap_scan.rewound);
    assert!(!gap_scan.has_more);
    assert_eq!(gap_scan.records, []);
    assert_eq!(gap_scan.examined_through, full.physical_frontier);

    let tiny_budget = parent.scan_physical_messages(0, 100, 1).unwrap();
    assert_eq!(tiny_budget.records.len(), 1);
    assert_eq!(tiny_budget.records[0].message_id, assistant_id);
    assert!(tiny_budget.has_more);
    let next_after_tiny = parent
        .scan_physical_messages(tiny_budget.examined_through, 100, 1)
        .unwrap();
    assert_eq!(next_after_tiny.records.len(), 1);
    assert_eq!(next_after_tiny.records[0].message_id, result_id);

    let one_entry = parent.scan_physical_messages(0, 1, 1024 * 1024).unwrap();
    assert!(one_entry.has_more);
    assert_eq!(one_entry.examined_through, 1);
}

#[derive(Clone)]
struct Messages(std::sync::mpsc::Sender<(Vec<crate::history::PhysicalMessageRecord>, bool)>);
impl crate::history::MessageObserver for Messages {
    fn committed(&self, records: Vec<crate::history::PhysicalMessageRecord>, root: bool) {
        self.0.send((records, root)).unwrap();
    }
    fn gap(&self, _: u64, _: u64) {
        panic!("unexpected gap")
    }
}

#[test]
fn physical_commits_match_disk_and_rejected_batches_are_silent() {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("store.sqlite");
    let store = Session::open(ConversationId::generate(), &path).unwrap();
    let (tx, rx) = std::sync::mpsc::channel();
    store.observe_messages(Messages(tx)).unwrap();
    let first = user_message("one", "first");
    store.append_canonical(&first).unwrap();
    let (records, root) = rx.recv_timeout(std::time::Duration::from_secs(3)).unwrap();
    assert!(root);
    assert_eq!(
        store
            .scan_physical_messages(0, 100, 1024 * 1024)
            .unwrap()
            .records,
        records
    );
    assert!(store.append_canonical(&first).is_err());
    store
        .append_canonical(&user_message("two", "second"))
        .unwrap();
    let (more, root) = rx.recv_timeout(std::time::Duration::from_secs(3)).unwrap();
    assert!(root);
    assert_eq!(
        store
            .scan_physical_messages(records[0].entry_id, 100, 1024 * 1024)
            .unwrap()
            .records,
        more
    );
    assert!(rx.try_recv().is_err());
}

#[test]
fn scan_physical_messages_excludes_inherited_rows_on_tree_fork() {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("store.sqlite");
    let parent_id = ConversationId::generate();
    let fork_id = ConversationId::generate();
    let parent = Session::open(parent_id, &path).unwrap();
    parent
        .initialize(&[
            user_message("p1", "parent 1"),
            user_message("p2", "parent 2"),
        ])
        .unwrap();
    let cut = parent.read_lineage_cut(SurfaceRevision::new(2)).unwrap();
    Session::create_fork(&path, &fork_id, &cut, 2).unwrap();

    let fork = Session::open(fork_id.clone(), &path).unwrap();
    let fork_empty = fork.scan_physical_messages(0, 100, 1024 * 1024).unwrap();
    assert_eq!(fork_empty.records, []);
    assert_eq!(fork_empty.physical_frontier, 0);
    assert!(!fork_empty.has_more);

    let (tx, rx) = std::sync::mpsc::channel();
    fork.observe_messages(Messages(tx)).unwrap();
    fork.append_canonical(&user_message("fork-msg", "owned by fork"))
        .unwrap();
    let fork_scan = fork.scan_physical_messages(0, 100, 1024 * 1024).unwrap();
    let (committed, root) = rx.recv_timeout(std::time::Duration::from_secs(3)).unwrap();
    assert!(!root);
    assert_eq!(committed, fork_scan.records);
    assert_eq!(fork_scan.records.len(), 1);
    assert_eq!(fork_scan.records[0].source_conversation_id, fork_id);
    assert_eq!(fork_scan.records[0].message_id, MessageId::new("fork-msg"));
    assert_eq!(fork_scan.records[0].message_ordinal, 3);
}

#[test]
fn physical_conversation_lineages_and_reader_include_retired_ancestors() {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("store.sqlite");
    let root_id = ConversationId::generate();
    let fork_id = ConversationId::generate();
    let zero_fork_id = ConversationId::generate();

    let root = Session::open(root_id.clone(), &path).unwrap();
    root.initialize(&[user_message("r1", "root 1"), user_message("r2", "root 2")])
        .unwrap();
    let cut = root.read_lineage_cut(SurfaceRevision::new(2)).unwrap();
    Session::create_fork(&path, &fork_id, &cut, 1).unwrap();
    Session::create_fork(&path, &zero_fork_id, &cut, 0).unwrap();

    let fork = Session::open(fork_id.clone(), &path).unwrap();
    fork.append_canonical(&user_message("f1", "fork 1"))
        .unwrap();
    drop(fork);
    drop(root);

    Session::retire_unowned_conversation(&path, &root_id).unwrap();

    let lineages = Session::physical_conversation_lineages(&path, None).unwrap();
    assert_eq!(lineages.len(), 3);

    assert_eq!(lineages[0].conversation_id, root_id);
    assert_eq!(lineages[0].parent_conversation_id, None);
    assert_eq!(lineages[0].parent_through_entry, None);
    assert!(lineages[0].retired);
    assert_eq!(lineages[0].physical_entry_frontier, 2);

    assert_eq!(lineages[1].conversation_id, fork_id);
    assert_eq!(lineages[1].parent_conversation_id, Some(root_id.clone()));
    assert_eq!(lineages[1].parent_through_entry, Some(1));
    assert!(!lineages[1].retired);
    assert_eq!(lineages[1].physical_entry_frontier, 3);

    assert_eq!(lineages[2].conversation_id, zero_fork_id);
    assert_eq!(lineages[2].parent_conversation_id, Some(root_id.clone()));
    assert_eq!(lineages[2].parent_through_entry, Some(0));
    assert!(!lineages[2].retired);
    assert_eq!(lineages[2].physical_entry_frontier, 0);

    let reader = Session::open_physical_reader(root_id.clone(), &path, None).unwrap();
    let scanned = reader.scan_physical_messages(0, 10, 1024 * 1024).unwrap();
    assert_eq!(scanned.records.len(), 2);
    assert_eq!(scanned.records[0].message_id, MessageId::new("r1"));
    assert_eq!(scanned.records[1].message_id, MessageId::new("r2"));
}

#[test]
fn tampered_indirect_tool_result_fails_verification() {
    let store = store();
    store.initialize(&[]).unwrap();
    let (_, _, result_id, _) =
        append_code_mode_turn_with_children(&store, "tamper", "original", &["mcp-a"]);
    store
        .lock()
        .unwrap()
        .execute(
            "UPDATE entries SET record = json_set(record, '$.tool_result.digest', ?) WHERE message_id = ?2",
            rusqlite::params!["0".repeat(64), result_id.as_str()],
        )
        .unwrap();
    let scope = store.capture_history_scope().unwrap();
    assert!(
        store
            .read_history_range(&scope, None, None, None, 10)
            .is_err()
    );
    assert!(store.scan_physical_messages(0, 10, 1024 * 1024).is_err());
}

#[test]
fn scan_physical_messages_through_clamps_frontier_and_reports_bytes_and_truncation() {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("store.sqlite");
    let conv_id = ConversationId::generate();
    let store = Session::open(conv_id, &path).unwrap();
    store
        .initialize(&[
            user_message("m1", "first payload"),
            user_message("m2", "second payload"),
        ])
        .unwrap();
    append_cancelled_gap(&store, "gap-mid", "gap-mid-attempt");
    store
        .append_canonical(&user_message("m3", "third payload"))
        .unwrap();
    store
        .append_canonical(&user_message("m4", "fourth payload"))
        .unwrap();

    let clamped = store
        .scan_physical_messages_through(0, Some(2), 10, 1024 * 1024)
        .unwrap();
    assert!(!clamped.rewound);
    assert!(!clamped.has_more);
    assert!(!clamped.truncated_by_bytes);
    assert_eq!(clamped.examined_through, 2);
    assert_eq!(clamped.entries_examined, 2);
    assert!(clamped.physical_frontier >= 5);
    assert!(clamped.bytes_scanned > 0);
    assert_eq!(
        clamped
            .records
            .iter()
            .map(|r| r.message_id.as_str())
            .collect::<Vec<_>>(),
        vec!["m1", "m2"]
    );

    let already_at_cutoff = store
        .scan_physical_messages_through(2, Some(2), 10, 1024 * 1024)
        .unwrap();
    assert!(!already_at_cutoff.rewound);
    assert!(!already_at_cutoff.has_more);
    assert_eq!(already_at_cutoff.records, []);
    assert_eq!(already_at_cutoff.bytes_scanned, 0);

    let rewound = store
        .scan_physical_messages_through(clamped.physical_frontier + 1, Some(2), 10, 1024 * 1024)
        .unwrap();
    assert!(rewound.rewound);
    assert!(!rewound.has_more);
    assert_eq!(rewound.bytes_scanned, 0);

    let byte_capped = store
        .scan_physical_messages_through(0, None, 10, 1)
        .unwrap();
    assert_eq!(byte_capped.records.len(), 1);
    assert!(byte_capped.truncated_by_bytes);
    assert!(byte_capped.bytes_scanned > 1);
    assert!(byte_capped.has_more);
}

#[test]
fn clip_readable_end_ordinal_restricts_uncompacted_and_prefix_scopes() {
    let uncompacted = store();
    uncompacted
        .initialize(&[
            user_message("u1", "one"),
            user_message("u2", "two"),
            user_message("u3", "three"),
        ])
        .unwrap();
    let base = uncompacted.capture_history_scope().unwrap();
    assert_eq!(base.readable_end_ordinal, 3);
    let clipped = base.clip_readable_end_ordinal(2);
    assert_eq!(clipped.readable_end_ordinal, 2);
    assert!(clipped.is_ordinal_in_scope(1));
    assert!(clipped.is_ordinal_in_scope(2));
    assert!(!clipped.is_ordinal_in_scope(3));
    assert!(clipped.is_ordinal_active(2));
    assert!(!clipped.is_ordinal_active(3));
    assert!(!clipped.is_ordinal_retired(2));
    assert!(!clipped.is_ordinal_retired(3));
    assert!(!clipped.has_retired_messages());
    assert_eq!(
        clipped.clip_readable_end_ordinal(10).readable_end_ordinal,
        2
    );

    let zero_uncompacted = base.clip_readable_end_ordinal(0);
    assert_eq!(zero_uncompacted.readable_end_ordinal, 0);
    assert!(!zero_uncompacted.is_ordinal_in_scope(1));
    assert!(!zero_uncompacted.is_ordinal_active(1));
    assert!(!zero_uncompacted.is_ordinal_retired(1));
    assert!(!zero_uncompacted.has_retired_messages());
    assert_eq!(
        uncompacted
            .read_history_tail(&zero_uncompacted, 5)
            .unwrap()
            .status,
        RetiredTailStatus::NoCompaction
    );

    let prefix = store();
    prefix
        .initialize(&[
            user_message("p1", "one"),
            user_message("p2", "two"),
            user_message("p3", "three"),
        ])
        .unwrap();
    commit_non_contiguous_checkpoint(&prefix, "cp-prefix", 0, 0..3, "summary");
    prefix
        .append_canonical(&user_message("p4", "four"))
        .unwrap();
    let prefix_scope = prefix.capture_history_scope().unwrap();
    assert!(matches!(
        prefix_scope.retirement,
        CompactionRetirement::Compacted {
            retired_partition: RetiredPartition::ContinuousPrefix {
                retired_before_ordinal: 4
            },
            ..
        }
    ));

    let prefix_clipped = prefix_scope.clip_readable_end_ordinal(2);
    assert!(prefix_clipped.has_retired_messages());
    assert!(prefix_clipped.is_ordinal_retired(2));
    assert!(!prefix_clipped.is_ordinal_retired(3));
    assert!(!prefix_clipped.is_ordinal_active(3));
    let prefix_tail = prefix.read_history_tail(&prefix_clipped, 10).unwrap();
    assert_eq!(prefix_tail.status, RetiredTailStatus::Available);
    assert_eq!(
        prefix_tail
            .records
            .iter()
            .map(|r| r.message_ordinal)
            .collect::<Vec<_>>(),
        vec![1, 2]
    );

    let prefix_zero = prefix_scope.clip_readable_end_ordinal(0);
    assert!(!prefix_zero.has_retired_messages());
    let prefix_zero_tail = prefix.read_history_tail(&prefix_zero, 10).unwrap();
    assert_eq!(prefix_zero_tail.status, RetiredTailStatus::EmptyRetiredSet);
    assert_eq!(prefix_zero_tail.records.len(), 0);
}

#[test]
fn clip_readable_end_ordinal_restricts_non_contiguous_scope_and_tail() {
    let non_contig = store();
    non_contig
        .initialize(&[
            user_message("n1", "one"),
            user_message("n2", "two"),
            user_message("n3", "three"),
            user_message("n4", "four"),
        ])
        .unwrap();
    commit_non_contiguous_checkpoint(&non_contig, "cp-nc", 1, 1..3, "summary");
    let nc_scope = non_contig.capture_history_scope().unwrap();
    assert!(matches!(
        nc_scope.retirement,
        CompactionRetirement::Compacted {
            retired_partition: RetiredPartition::NonContiguous { .. },
            ..
        }
    ));

    let nc_only_active = nc_scope.clip_readable_end_ordinal(1);
    assert!(nc_only_active.is_ordinal_active(1));
    assert!(!nc_only_active.is_ordinal_retired(2));
    assert!(!nc_only_active.has_retired_messages());
    let nc_active_tail = non_contig.read_history_tail(&nc_only_active, 10).unwrap();
    assert_eq!(nc_active_tail.status, RetiredTailStatus::EmptyRetiredSet);
    assert_eq!(nc_active_tail.records.len(), 0);

    let nc_mid = nc_scope.clip_readable_end_ordinal(2);
    assert!(nc_mid.has_retired_messages());
    assert!(nc_mid.is_ordinal_active(1));
    assert!(nc_mid.is_ordinal_retired(2));
    assert!(!nc_mid.is_ordinal_retired(3));
    let nc_mid_tail = non_contig.read_history_tail(&nc_mid, 10).unwrap();
    assert_eq!(nc_mid_tail.status, RetiredTailStatus::Available);
    assert_eq!(
        nc_mid_tail
            .records
            .iter()
            .map(|r| r.message_ordinal)
            .collect::<Vec<_>>(),
        vec![2]
    );

    let nc_zero = nc_scope.clip_readable_end_ordinal(0);
    assert!(!nc_zero.has_retired_messages());
    let nc_zero_tail = non_contig.read_history_tail(&nc_zero, 10).unwrap();
    assert_eq!(nc_zero_tail.status, RetiredTailStatus::EmptyRetiredSet);
    assert_eq!(nc_zero_tail.records.len(), 0);
}

#[test]
fn resolve_history_ordinals_enforces_lineage_and_readable_bounds() {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("fork-ordinals.sqlite");
    let root_id = ConversationId::generate();
    let fork_id = ConversationId::generate();
    let sibling_id = ConversationId::generate();

    let root = Session::open(root_id.clone(), &path).unwrap();
    root.initialize(&[
        user_message("a1", "ancestor 1"),
        user_message("a2", "ancestor 2"),
    ])
    .unwrap();
    let cut = root.read_lineage_cut(SurfaceRevision::new(2)).unwrap();
    Session::create_fork(&path, &fork_id, &cut, 1).unwrap();
    Session::create_fork(&path, &sibling_id, &cut, 2).unwrap();
    root.append_canonical(&user_message("a3", "future ancestor"))
        .unwrap();

    let sibling = Session::open(sibling_id, &path).unwrap();
    sibling
        .append_canonical(&user_message("s1", "sibling message"))
        .unwrap();

    let fork = Session::open(fork_id, &path).unwrap();
    fork.append_canonical(&user_message("f1", "fork 1"))
        .unwrap();
    let scope = fork.capture_history_scope().unwrap();
    fork.append_canonical(&user_message("f2", "fork future"))
        .unwrap();

    let resolved = fork
        .resolve_history_ordinals(
            &scope,
            &[
                MessageId::new("a1"),
                MessageId::new("a1"),
                MessageId::new("a2"),
                MessageId::new("a3"),
                MessageId::new("s1"),
                MessageId::new("f1"),
                MessageId::new("f2"),
                MessageId::new("missing"),
            ],
        )
        .unwrap();
    assert_eq!(
        resolved,
        BTreeMap::from([(MessageId::new("a1"), 1), (MessageId::new("f1"), 2)])
    );

    let clipped = scope.clip_readable_end_ordinal(1);
    let clipped_resolved = fork
        .resolve_history_ordinals(&clipped, &[MessageId::new("a1"), MessageId::new("f1")])
        .unwrap();
    assert_eq!(
        clipped_resolved,
        BTreeMap::from([(MessageId::new("a1"), 1)])
    );

    let zero_resolved = fork
        .resolve_history_ordinals(&scope.clip_readable_end_ordinal(0), &[MessageId::new("a1")])
        .unwrap();
    assert!(zero_resolved.is_empty());

    assert!(
        fork.resolve_history_ordinals(&scope, &[])
            .unwrap()
            .is_empty()
    );

    let root_scope = root.capture_history_scope().unwrap();
    assert!(
        fork.resolve_history_ordinals(&root_scope, &[MessageId::new("a1")])
            .is_err()
    );
}

#[test]
fn history_scope_reuses_verified_originals_only_while_the_pages_are_unchanged() {
    use crate::sqlite::projection::take_candidate_decodes;

    for external in [false, true] {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("store.sqlite");
        let id = ConversationId::generate();
        let store = Session::open(id.clone(), &path).unwrap();
        store.initialize(&[user_message("one", "one")]).unwrap();
        commit_all_original_checkpoint(&store, "originals");
        take_candidate_decodes();
        let scope = store.capture_history_scope().unwrap();
        assert!(scope.is_ordinal_active(1));
        assert_eq!(take_candidate_decodes(), 1);
        store.append_canonical(&user_message("two", "two")).unwrap();
        take_candidate_decodes();
        let next = store.capture_history_scope().unwrap();
        assert_eq!(next.readable_end_ordinal, 2);
        assert_eq!(next.checkpoint_id, scope.checkpoint_id);
        assert_eq!(store.projection_activation(None).unwrap().0, 1);
        assert_eq!(take_candidate_decodes(), 0);
        let other = external.then(|| Session::open(id, &path).unwrap());
        let writer = other.as_ref().unwrap_or(&store);
        assert_eq!(
            writer
                .lock()
                .unwrap()
                .execute(
                    "UPDATE checkpoint_pages SET data=zeroblob(1) WHERE seq=1",
                    []
                )
                .unwrap(),
            1
        );
        assert!(store.projection_activation(None).is_err());
        assert!(store.capture_history_scope().is_err());
    }
}

#[test]
fn permission_activation_matches_the_checkpoint_on_both_sides_of_publication() {
    use crate::sqlite::projection::take_candidate_decodes;

    let store = store();
    store
        .initialize(&[
            user_message("m1", "one"),
            assistant_message("m2", "two"),
            user_message("m3", "three"),
            assistant_message("m4", "four"),
        ])
        .unwrap();
    assert_eq!(store.projection_activation(None).unwrap().0, 0);
    let publish = |id, summary| {
        let candidate = checkpoint_fixture(&store, id, 2, summary);
        store
            .commit_projection(checkpoint_commit_fixture(&store, candidate, None))
            .unwrap();
    };
    publish("first", "first summary");
    let first = store.projection_head().unwrap().unwrap().activation;
    let sequence = first.origin.completed_journal.0;
    store.validate_head().unwrap();
    take_candidate_decodes();
    assert_eq!(store.projection_activation(Some(0)).unwrap().0, 0);
    assert_eq!(
        store.projection_activation(Some(sequence)).unwrap(),
        first.activation
    );
    assert_eq!(store.projection_activation(None).unwrap(), first.activation);
    assert_eq!(take_candidate_decodes(), 0);

    store.append_canonical(&user_message("m5", "five")).unwrap();
    store
        .append_canonical(&assistant_message("m6", "six"))
        .unwrap();
    publish("second", "second summary");
    assert_eq!(store.projection_activation(None).unwrap().0, 2);
    assert_eq!(
        store.projection_activation(Some(sequence)).unwrap(),
        first.activation
    );
    assert_eq!(store.projection_activation(None).unwrap().0, 2);
}

#[test]
fn permission_activation_rechecks_publication_after_head_validation() {
    for field in ["$.operation_fingerprint", "$.activation_digest"] {
        let store = store();
        store.initialize(&[user_message("one", "one")]).unwrap();
        commit_all_original_checkpoint(&store, "publication");
        store.validate_head().unwrap();
        assert_eq!(
            store
                .lock()
                .unwrap()
                .execute(
                    "UPDATE entries SET record=json_set(record,?1,?2) WHERE context=3",
                    [field, &"0".repeat(64)],
                )
                .unwrap(),
            1
        );
        assert!(store.projection_head().is_err(), "{field}");
        assert!(store.projection_activation(None).is_err(), "{field}");
    }
}

#[test]
fn fork_head_visits_the_inherited_suffix_in_linear_work() {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("store.sqlite");
    let parent = Session::open(ConversationId::generate(), &path).unwrap();
    let messages: Vec<_> = (0..2048)
        .map(|i| user_message(&format!("a-{i}"), "text"))
        .collect();
    parent.initialize(&messages).unwrap();
    let cut = parent.read_lineage_cut(SurfaceRevision::new(2048)).unwrap();
    let id = ConversationId::generate();
    Session::create_fork(&path, &id, &cut, 2048).unwrap();
    let fork = Session::open(id, &path).unwrap();
    fork.begin_query_work();
    let head = fork.load_head().unwrap();
    let work = fork.finish_query_work();
    assert_eq!(
        head.active_message_ids,
        messages
            .iter()
            .map(MessageBlock::id)
            .cloned()
            .collect::<Vec<_>>()
    );
    let steps: i64 = work.values().map(|&(_, _, cost)| cost).sum();
    assert!(
        steps < 2048 * 100,
        "fork identity scan used {steps} instructions"
    );
}

#[test]
fn fork_resolution_rejects_reordered_and_overlapping_frontiers() {
    for (retained, rewrites, move_row) in [
        (2, vec![("a", 99)], false),
        (1, vec![("b", 9), ("c", 2), ("b", 3)], false),
        (1, vec![("a", 2)], false),
        (1, vec![], true),
    ] {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("store.sqlite");
        let parent = Session::open(ConversationId::generate(), &path).unwrap();
        let messages = [
            user_message("a", "one"),
            user_message("b", "two"),
            user_message("c", "three"),
        ];
        let (inherited, local) = messages.split_at(retained);
        parent.initialize(inherited).unwrap();
        let retained = u64::try_from(retained).unwrap();
        let cut = parent
            .read_lineage_cut(SurfaceRevision::new(retained))
            .unwrap();
        let id = ConversationId::generate();
        Session::create_fork(&path, &id, &cut, retained).unwrap();
        let fork = Session::open(id, &path).unwrap();
        fork.append_canonical_batch(local).unwrap();
        assert_eq!(fork.load_head().unwrap().active_message_ids.len(), 3);
        {
            let connection = if move_row { fork.lock() } else { parent.lock() }.unwrap();
            connection.execute_batch("PRAGMA foreign_keys=OFF").unwrap();
            if move_row {
                assert_eq!(
                    connection
                        .execute("UPDATE entries SET id=9999 WHERE message_id='b'", [])
                        .unwrap(),
                    1
                );
            }
            for (id, ordinal) in &rewrites {
                assert_eq!(connection.execute(
                    "UPDATE entries SET message_ordinal=?2,record=json_set(record,'$.message_ordinal',?2) WHERE message_id=?1",
                    rusqlite::params![id, ordinal],
                ).unwrap(), 1);
            }
            connection.execute_batch("PRAGMA foreign_keys=ON").unwrap();
        }
        let revision = SurfaceRevision::new(3);
        assert!(
            matches!(
                fork.read_branch_anchor(revision, messages[2].id(), false),
                Err(crate::StoreError::InvalidReference(_))
            ),
            "{rewrites:?}"
        );
        assert!(fork.read_lineage_cut(revision).is_err());
        assert!(fork.load_head().is_err());
        assert!(fork.capture_history_scope().is_err());
    }
}

#[test]
fn inherited_transcript_bounds_follow_the_read_snapshot() {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("store.sqlite");
    let parent = Session::open(ConversationId::generate(), &path).unwrap();
    parent
        .initialize(&[user_message("a", "one"), user_message("b", "two")])
        .unwrap();
    let cut = parent.read_lineage_cut(SurfaceRevision::new(2)).unwrap();
    let id = ConversationId::generate();
    Session::create_fork(&path, &id, &cut, 2).unwrap();
    let fork = Session::open(id, &path).unwrap();
    let before = fork.observation_read_cut().unwrap();
    assert_eq!(before.transcript_total, 2);
    let hide = "UPDATE entries SET transcript_kind=NULL WHERE message_id='b'";
    {
        let mut connection = fork.lock().unwrap();
        let tx = connection.transaction().unwrap();
        tx.execute_batch("SAVEPOINT transient").unwrap();
        tx.execute(hide, []).unwrap();
        let changed = crate::sqlite::observation::cut(&tx, &fork.conversation_id).unwrap();
        assert_eq!(changed.transcript_total, 1);
        assert!(changed.inherited_through < before.inherited_through);
        tx.execute_batch("ROLLBACK TO transient; RELEASE transient")
            .unwrap();
        assert_eq!(
            crate::sqlite::observation::cut(&tx, &fork.conversation_id).unwrap(),
            before
        );
        tx.execute(hide, []).unwrap();
        assert_eq!(
            crate::sqlite::observation::cut(&tx, &fork.conversation_id).unwrap(),
            changed
        );
        tx.rollback().unwrap();
    }
    assert_eq!(fork.observation_read_cut().unwrap(), before);
    parent.lock().unwrap().execute(hide, []).unwrap();
    assert_eq!(fork.observation_read_cut().unwrap().transcript_total, 1);
}

#[test]
fn warm_fork_append_does_not_walk_inherited_messages() {
    let append = |inherited: u64, later: u64, trailing: u64| {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("store.sqlite");
        let parent = Session::open(ConversationId::generate(), &path).unwrap();
        let messages: Vec<_> = (0..inherited + later)
            .map(|i| user_message(&format!("a-{i}"), "text"))
            .collect();
        parent.initialize(&messages).unwrap();
        let cut = parent
            .read_lineage_cut(SurfaceRevision::new(inherited + later))
            .unwrap();
        let id = ConversationId::generate();
        Session::create_fork(&path, &id, &cut, inherited).unwrap();
        let fork = Session::open(id, &path).unwrap();
        fork.append_canonical(&user_message("first", "one"))
            .unwrap();
        if trailing > 0 {
            fork.lock()
                .unwrap()
                .execute(
                    "WITH RECURSIVE n(x) AS (VALUES(1) UNION ALL SELECT x+1 FROM n WHERE x<?1)
                 INSERT INTO entries(context,kind,at,record) SELECT 0,'other',0,'{}' FROM n",
                    [trailing],
                )
                .unwrap();
        }
        fork.begin_query_work();
        fork.append_canonical(&user_message("second", "two"))
            .unwrap();
        let work = fork.finish_query_work();
        assert_eq!(fork.load_head().unwrap().revision.get(), inherited + 2);
        work.values().map(|&(_, _, cost)| cost).sum::<i64>()
    };
    for (later, trailing) in [(0, 0), (1, 0), (0, 2)] {
        let measure = |n| append(n, later * n, trailing * n);
        let short = measure(8);
        let long = measure(2048);
        assert!(short > 0);
        assert_eq!(long, short, "later={later} trailing={trailing}");
    }
}

#[test]
fn retired_tail_uses_the_cut_even_when_entry_ids_are_out_of_order() {
    let store = store();
    let messages: Vec<_> = (1..=4)
        .map(|i| user_message(&format!("m{i}"), "text"))
        .collect();
    store.initialize(&messages).unwrap();
    let swap = |a, b| {
        let connection = store.lock().unwrap();
        let entry = |ordinal| {
            connection
                .query_row(
                    "SELECT id FROM entries WHERE message_ordinal=?1",
                    [ordinal],
                    |row| row.get::<_, i64>(0),
                )
                .unwrap()
        };
        let (left, right) = (entry(a), entry(b));
        connection.execute_batch("PRAGMA foreign_keys=OFF").unwrap();
        for (ordinal, position) in [(a, 9999), (b, left), (a, right)] {
            connection
                .execute(
                    "UPDATE entries SET id=?2 WHERE message_ordinal=?1",
                    [ordinal, position],
                )
                .unwrap();
        }
        connection.execute_batch("PRAGMA foreign_keys=ON").unwrap();
        drop(connection);
    };
    let end = store.capture_history_scope().unwrap().readable_end_entry;
    swap(3, 4);
    assert_eq!(
        store.capture_history_scope().unwrap().readable_end_entry,
        end
    );
    swap(3, 4);
    let checkpoint = checkpoint_fixture(&store, "interior", 3, "summary");
    store
        .commit_projection(checkpoint_commit_fixture(&store, checkpoint, None))
        .unwrap();
    let check = || {
        let scope = store.capture_history_scope().unwrap();
        assert_eq!(scope.readable_end_entry, end);
        let tail = store.read_history_tail(&scope, 3).unwrap();
        assert_eq!(
            tail.records
                .iter()
                .map(|row| row.message_ordinal)
                .collect::<Vec<_>>(),
            [1, 2, 3]
        );
    };
    check();
    swap(2, 3);
    check();
    swap(3, 4);
    assert!(matches!(
        store.capture_history_scope(),
        Err(crate::StoreError::InvalidReference(_))
    ));
}

#[test]
fn fork_ancestor_order_is_revalidated_after_a_savepoint_rollback() {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("store.sqlite");
    let parent = Session::open(ConversationId::generate(), &path).unwrap();
    parent
        .initialize(&[user_message("a", "one"), user_message("b", "two")])
        .unwrap();
    let cut = parent.read_lineage_cut(SurfaceRevision::new(2)).unwrap();
    let id = ConversationId::generate();
    Session::create_fork(&path, &id, &cut, 2).unwrap();
    let fork = Session::open(id, &path).unwrap();
    fork.capture_history_scope().unwrap();
    let mut connection = fork.lock().unwrap();
    connection.execute_batch("PRAGMA foreign_keys=OFF").unwrap();
    let tx = connection.transaction().unwrap();
    let rewrite = |ordinal| {
        tx.execute(
        "UPDATE entries SET message_ordinal=?1,record=json_set(record,'$.message_ordinal',?1) WHERE message_id='a'",
        [ordinal],
    ).unwrap()
    };
    let capture = || fork.conn.ledger_segments(&tx);
    assert!(capture().is_ok());
    assert_eq!(rewrite(9), 1);
    assert!(capture().is_err());
    tx.execute_batch("SAVEPOINT repair").unwrap();
    assert_eq!(rewrite(1), 1);
    assert!(capture().is_ok());
    tx.execute_batch("ROLLBACK TO repair; RELEASE repair")
        .unwrap();
    assert!(capture().is_err());
    tx.rollback().unwrap();
    connection.execute_batch("PRAGMA foreign_keys=ON").unwrap();
    drop(connection);
    fork.capture_history_scope().unwrap();
}

#[test]
fn paged_reads_ignore_later_parent_rows_at_the_same_ordinals() {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("store.sqlite");
    let parent = Session::open(ConversationId::generate(), &path).unwrap();
    parent.initialize(&[user_message("root", "kept")]).unwrap();
    let cut = parent.read_lineage_cut(SurfaceRevision::new(1)).unwrap();
    let id = ConversationId::generate();
    Session::create_fork(&path, &id, &cut, 1).unwrap();
    let fork = Session::open(id, &path).unwrap();
    let messages = |prefix| {
        (0..2048)
            .map(|i| user_message(&format!("{prefix}-{i}"), "text"))
            .collect::<Vec<_>>()
    };
    fork.append_canonical_batch(&messages("child")).unwrap();
    parent
        .append_canonical(&user_message("later", "hidden"))
        .unwrap();
    let scope = fork.capture_history_scope().unwrap();
    let read = || {
        fork.begin_query_work();
        let page = fork
            .read_history_range(&scope, None, None, Some(1), 1)
            .unwrap();
        let work = fork.finish_query_work();
        assert_eq!(page.next_after_ordinal, Some(2));
        assert_eq!(page.records[0].message_id, MessageId::new("child-0"));
        work.values().map(|&(_, _, cost)| cost).sum::<i64>()
    };
    let capture = || {
        fork.begin_query_work();
        let current = fork.capture_history_scope().unwrap();
        let work = fork.finish_query_work();
        assert_eq!(current, scope);
        work.values().map(|&(_, _, cost)| cost).sum::<i64>()
    };
    let baseline = read();
    let initial = capture();
    parent.append_canonical_batch(&messages("parent")).unwrap();
    assert_eq!(read(), baseline);
    let later = capture();
    assert!(
        later <= initial + 300,
        "scope capture grew from {initial} to {later}"
    );
}

#[test]
fn sparse_ordinals_count_messages_for_continuation_and_retired_tail() {
    let store = store();
    let messages: Vec<_> = (1..=8)
        .map(|i| user_message(&format!("m{i}"), "text"))
        .collect();
    store.initialize(&messages).unwrap();
    let checkpoint = checkpoint_fixture(&store, "sparse", 7, "summary");
    store
        .commit_projection(checkpoint_commit_fixture(&store, checkpoint, None))
        .unwrap();
    store
        .lock()
        .unwrap()
        .execute_batch(
            "PRAGMA foreign_keys=OFF;
         DELETE FROM entries WHERE message_ordinal IN (2,3,4,5,7);
         PRAGMA foreign_keys=ON",
        )
        .unwrap();
    let scope = store.capture_history_scope().unwrap();
    assert_eq!(scope.retired_before_ordinal(), Some(7));
    let first = store
        .read_history_range(&scope, None, None, None, 1)
        .unwrap();
    assert!(first.has_more);
    assert_eq!(first.next_after_ordinal, Some(1));
    let next = store
        .read_history_range(&scope, None, None, first.next_after_ordinal, 2)
        .unwrap();
    assert!(!next.has_more);
    assert_eq!(
        next.records
            .iter()
            .map(|record| record.message_ordinal)
            .collect::<Vec<_>>(),
        [6, 8]
    );
    let tail = store.read_history_tail(&scope, 2).unwrap();
    assert_eq!(
        tail.records
            .iter()
            .map(|record| record.message_ordinal)
            .collect::<Vec<_>>(),
        [1, 6]
    );
    assert!(tail.records.iter().all(|record| !record.active));
}

#[test]
fn warm_fork_receipts_do_not_recount_the_parent_transcript() {
    let measure = |size| {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("store.sqlite");
        let parent = Session::open(ConversationId::generate(), &path).unwrap();
        let messages: Vec<_> = (0..size)
            .map(|i| user_message(&format!("a-{i}"), "text"))
            .collect();
        parent.initialize(&messages).unwrap();
        let cut = parent.read_lineage_cut(SurfaceRevision::new(size)).unwrap();
        let id = ConversationId::generate();
        Session::create_fork(&path, &id, &cut, size).unwrap();
        let fork = Session::open(id, &path).unwrap();
        crate::sqlite::append_completed_turns(&fork, 0, 1, true);
        fork.begin_query_work();
        crate::sqlite::append_completed_turns(&fork, 1, 1, true);
        let _ = fork.finish_query_work();
        let mut work = BTreeMap::new();
        for ((phase, sql), execution) in crate::sqlite::query_work::finish_phases() {
            assert!(!sql.contains("temp.fork_transcript"), "{phase}: {sql}");
            if phase != "read:request" {
                *work.entry(phase).or_insert(0_i64) += execution.steps;
            }
        }
        assert!(work.contains_key("event:attempt_started"));
        work
    };
    let small = measure(8);
    let large = measure(2048);
    assert_eq!(large, small);
}

#[test]
fn warm_checkpoint_ids_keep_selection_order_across_append_and_rollback() {
    let store = store();
    store
        .initialize(&[
            user_message("z", "one"),
            user_message("a", "two"),
            user_message("mid", "three"),
        ])
        .unwrap();
    commit_all_original_checkpoint(&store, "ordered");
    assert!(store.capture_history_scope().unwrap().is_ordinal_active(2));
    store
        .append_canonical(&user_message("tail", "four"))
        .unwrap();
    let expected = ["z", "a", "mid", "tail"].map(MessageId::new);
    assert_eq!(store.load_head().unwrap().active_message_ids, expected);
    {
        let mut connection = store.lock().unwrap();
        let transaction = connection.transaction().unwrap();
        assert_eq!(
            transaction
                .execute(
                    "UPDATE checkpoint_pages SET data=zeroblob(1) WHERE seq=1",
                    []
                )
                .unwrap(),
            1
        );
        assert!(
            crate::sqlite::canonical::ledger::head_frontier(&transaction, Some(&store.conn))
                .is_err()
        );
        transaction.rollback().unwrap();
    }
    assert_eq!(store.load_head().unwrap().active_message_ids, expected);
    commit_non_contiguous_checkpoint(&store, "retire", 1, 1..3, "short");
    let head = store.load_head().unwrap();
    assert_eq!(head.compaction_generation, 2);
    assert_eq!(head.active_message_ids, ["z", "tail"].map(MessageId::new));
}

#[test]
fn rolled_back_checkpoint_repair_cannot_certify_a_damaged_page() {
    let store = store();
    store
        .initialize(&[user_message("one", "original")])
        .unwrap();
    commit_all_original_checkpoint(&store, "proof");
    let mut connection = store.lock().unwrap();
    let page: Vec<u8> = connection
        .query_row("SELECT data FROM checkpoint_pages WHERE seq=1", [], |row| {
            row.get(0)
        })
        .unwrap();
    let replace = "UPDATE checkpoint_pages SET data=?1 WHERE seq=1";
    assert_eq!(
        connection
            .execute(replace, [b"damaged".as_slice()])
            .unwrap(),
        1
    );
    let savepoint = connection.savepoint().unwrap();
    assert_eq!(savepoint.execute(replace, [page]).unwrap(), 1);
    let read = |db: &rusqlite::Connection| {
        crate::sqlite::canonical::ledger::head_frontier(db, Some(&store.conn))
    };
    read(&savepoint).unwrap();
    savepoint.finish().unwrap();
    assert!(read(&connection).is_err());
}

#[test]
fn branch_transcript_counts_do_not_revisit_configuration_or_terminal_history() {
    use rustx_transcript::runtime::configuration_commit::{
        ConfigurationChange, ConfigurationChangeReason, ConfigurationDomain, NamedChanges,
    };

    let measure = |n: u64| {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("store.sqlite");
        let parent = Session::open(ConversationId::generate(), &path).unwrap();
        parent
            .initialize(&[user_message("first", "before")])
            .unwrap();
        for i in 0..n {
            let change = ConfigurationChange {
                reason: ConfigurationChangeReason::Source,
                previous_binding_revision: i,
                binding_revision: i + 1,
                domains: vec![ConfigurationDomain::Instructions],
                tools: NamedChanges::default(),
                skills: NamedChanges::default(),
                instructions_bytes: 1,
                catalog_bytes: 2,
            };
            parent
                .append_configuration_change(
                    envelope(
                        parent.conversation_id(),
                        &format!("change-{i}"),
                        None,
                        RuntimeEvent::ConfigurationApplied { change },
                    ),
                    if i % 2 == 0 { "a" } else { "b" },
                    "[]",
                )
                .unwrap();
            append_cancelled_gap(&parent, &format!("cancel-{i}"), &format!("attempt-{i}"));
        }
        parent
            .append_canonical(&user_message("last", "after"))
            .unwrap();
        let cut = parent.read_lineage_cut(SurfaceRevision::new(2)).unwrap();
        let id = ConversationId::generate();
        Session::create_fork(&path, &id, &cut, 2).unwrap();
        let fork = Session::open(id, &path).unwrap();
        let expected = fork.observation_read_cut().unwrap();
        assert_eq!(expected.transcript_total, 2 + n);
        fork.begin_query_work();
        assert_eq!(fork.observation_read_cut().unwrap(), expected);
        fork.finish_query_work()
            .values()
            .map(|&(_, _, steps)| steps)
            .sum::<i64>()
    };
    let small = measure(4);
    let large = measure(256);
    eprintln!("mixed cut n=4 {small} n=256 {large}");
    assert!(large <= small * 2, "mixed cut n=4 {small} n=256 {large}");
}
