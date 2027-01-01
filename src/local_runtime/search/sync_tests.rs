use std::collections::BTreeMap;
use std::fs;
use std::io::Read as _;
use std::path::Path;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::thread;
use std::time::{Duration, Instant};

use chrono::Utc;
use rusqlite::{Connection, OpenFlags};
use rustx_events::types::{RuntimeEvent, RuntimeEventEnvelope};
use rustx_identity::{
    AttemptId, ConversationId, EventId, MessageId, SessionId, ToolCallId, ToolId,
};
use rustx_session::{Session, conversation_store_opens_on_this_thread};
use rustx_transcript::message::content::TextBlock;
use rustx_transcript::message::types::{
    AssistantContentBlock, AssistantMessageBlock, ContentBlockIndex, InboundKind, MessageBlock,
    ToolCallOccurrenceRef, ToolMessageBlock, UserContentBlock, UserMessageBlock, UserSource,
};
use rustx_transcript::tools::invocation::NativeInvocationFact;
use rustx_transcript::tools::types::{
    CODE_MODE_TOOL_ID, ToolCall, ToolExecutionResult, ToolExecutionStatus, ToolInvocationId,
};
use tempfile::TempDir;
use tokio_util::sync::CancellationToken;

use crate::local_runtime::configuration::SessionConfigInput;
use crate::local_runtime::session::deletion::SessionDeleteResult;
use crate::local_runtime::session::{LineageSide, SessionPersistentState, SessionSnapshot};
use crate::local_runtime::session_controller::SessionController;
use crate::runtime::driver::Gate;
use crate::session_archive::SessionArchiveProducer;
use rustx_observation::content::CanonicalContentLocator;

use super::{
    BackfillBatchConfig, BatchApplyOutcome, CatchUpBudget, CatchUpStatus, ConversationSearchScope,
    CrossSessionSearchScope, DocumentPartKind, ExtractedSearchDocument, IndexBatch,
    LineageVisibility, QueryPolicy, RankingMode, RetirementFilter, SearchError, SearchIndexStore,
    SearchMessageRole, SearchQueryRequest, SearchScope,
};

pub(crate) fn settings(path: &Path) -> SessionPersistentState {
    SessionPersistentState::from_input(&SessionConfigInput::new(path.to_path_buf()))
}

pub(crate) fn user_msg(id: &str, text: &str) -> MessageBlock {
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

fn assistant_msg(id: &str, text: &str) -> MessageBlock {
    MessageBlock::Assistant(AssistantMessageBlock {
        id: MessageId::new(id),
        content: vec![AssistantContentBlock::Text(TextBlock {
            text: text.to_owned(),
        })],
        aborted: false,
    })
}

pub(crate) async fn append_to(
    controller: &SessionController,
    session: &SessionSnapshot,
    msg: MessageBlock,
) {
    let path = controller.catalog.lock().await.database_path(&session.id);
    Session::open(session.active_conversation_id.clone(), &path)
        .expect("open store")
        .append_canonical(&msg)
        .expect("append canonical");
}

pub(crate) async fn branch_before_position(
    controller: &SessionController,
    session: &SessionSnapshot,
    position: u64,
) -> SessionSnapshot {
    let boundary = controller
        .message_boundary(
            &session.id,
            session.active_node.clone(),
            CanonicalContentLocator::ByLedgerPosition { position },
        )
        .await
        .expect("boundary result")
        .expect("boundary present");
    controller
        .branch_at(
            &session.id,
            &boundary.node_id,
            boundary.surface_revision,
            &boundary.boundary,
            LineageSide::Before,
        )
        .await
        .expect("branch session node")
        .session
}

fn sessions_query(authorized_sessions: Vec<SessionId>, query: &str) -> SearchQueryRequest {
    SearchQueryRequest {
        query: query.to_owned(),
        policy: QueryPolicy::Strict,
        ranking: RankingMode::StrictBm25,
        scope: SearchScope::Sessions(CrossSessionSearchScope {
            navigable_sources: None,
            authorized_sessions,
            include_tools: true,
            roles: None,
            since_ms: None,
            until_ms: None,
        }),
        offset: 0,
        limit: 20,
        include_month_buckets: false,
        expected_revision: None,
    }
}

fn conv_scope(
    session_id: SessionId,
    history: rustx_session::history::ConversationHistoryScope,
) -> ConversationSearchScope {
    ConversationSearchScope {
        session_id,
        history,
        before_ordinal: None,
        retirement_filter: RetirementFilter::AllVisible,
        roles: None,
        include_tools: true,
        since_ms: None,
        until_ms: None,
        exclude_message_ids: Vec::new(),
    }
}

fn manual_doc(
    session_id: &SessionId,
    conv_id: &ConversationId,
    entry_id: u64,
    text: &str,
) -> ExtractedSearchDocument {
    let msg_id = MessageId::new(format!("manual-{entry_id}"));
    ExtractedSearchDocument {
        session_id: session_id.clone(),
        source_conversation_id: conv_id.clone(),
        entry_id,
        message_ordinal: entry_id,
        message_id: msg_id.clone(),
        anchor_message_id: msg_id,
        committed_at_ms: 1_700_000_000_000,
        role: SearchMessageRole::User,
        part_kind: DocumentPartKind::Text,
        part_index: 0,
        tool_name: None,
        tool_id: None,
        tool_call_id: None,
        tool_occurrence: None,
        plain_text: text.to_owned(),
    }
}

fn store_user_version(path: &Path) -> i32 {
    let conn = Connection::open_with_flags(path, OpenFlags::SQLITE_OPEN_READ_ONLY)
        .expect("open store readonly");
    conn.query_row("PRAGMA user_version", [], |row| row.get(0))
        .expect("read user_version")
}

fn file_size_or_zero(path: &Path) -> u64 {
    fs::metadata(path).map_or(0, |meta| meta.len())
}

#[tokio::test]
#[allow(clippy::too_many_lines)]
async fn format_five_session_backfills_without_activation_and_resolves_lineage_without_store_opens()
{
    let root = TempDir::new().expect("tempdir");
    let controller = SessionController::open(root.path()).expect("open controller");
    let original = controller
        .create_session(settings(root.path()))
        .await
        .expect("create session")
        .session;
    let db_path = controller.catalog.lock().await.database_path(&original.id);
    assert_eq!(store_user_version(&db_path), 5);

    append_to(
        &controller,
        &original,
        user_msg("u1", "shared cedar ancestor prompt"),
    )
    .await;
    append_to(
        &controller,
        &original,
        assistant_msg("a1", "shared cedar ancestor reply"),
    )
    .await;
    append_to(
        &controller,
        &original,
        user_msg("u2", "root branch maple suffix"),
    )
    .await;

    let forked = branch_before_position(&controller, &original, 3).await;
    assert_eq!(forked.id, original.id);
    assert_ne!(
        forked.active_conversation_id,
        original.active_conversation_id
    );
    append_to(
        &controller,
        &forked,
        user_msg("u3", "fork branch birch continuation"),
    )
    .await;

    let index = controller.search_index();
    assert!(
        !index.index_path().exists(),
        "lazy search index must not exist before first write/backfill"
    );

    let report = index
        .run_backfill_pass(&CancellationToken::new(), BackfillBatchConfig::default())
        .expect("backfill pass");
    assert!(report.complete);
    assert!(!report.cancelled);
    assert_eq!(report.sessions_visited, 1);
    assert!(report.documents_inserted >= 4);
    assert!(index.index_path().exists());

    let rev_after_first = report.revision.clone().expect("revision after backfill");
    let second = index
        .run_backfill_pass(&CancellationToken::new(), BackfillBatchConfig::default())
        .expect("second backfill pass");
    assert!(second.complete);
    assert_eq!(second.documents_inserted, 0);
    assert_eq!(second.revision, None);
    let current_rev = SearchIndexStore::open_readonly(index.index_path())
        .expect("readonly open")
        .current_revision()
        .expect("current rev");
    assert_eq!(current_rev, rev_after_first);

    let ancestor_page = index
        .search(sessions_query(vec![original.id.clone()], "cedar"))
        .expect("ancestor search");
    assert_eq!(ancestor_page.total_unique_messages, 2);
    assert!(
        ancestor_page
            .hits
            .iter()
            .any(|hit| hit.excerpt.text.contains("cedar"))
    );

    let fork_page = index
        .search(sessions_query(vec![original.id.clone()], "birch"))
        .expect("fork search");
    assert_eq!(fork_page.total_unique_messages, 1);
    let root_only_page = index
        .search(sessions_query(vec![original.id.clone()], "maple"))
        .expect("root-only search");
    assert_eq!(root_only_page.total_unique_messages, 1);

    let ancestor_hit = &ancestor_page.hits[0];
    let fork_hit = &fork_page.hits[0];
    let root_only_hit = &root_only_page.hits[0];

    let opens_before = conversation_store_opens_on_this_thread();
    let local_vis = index
        .resolve_source_hit(
            &original.id,
            &fork_hit.source_conversation_id,
            fork_hit.entry_id,
        )
        .expect("resolve local")
        .expect("local hit visible");
    assert!(matches!(
        local_vis.visibility,
        LineageVisibility::ActiveLocal { .. }
    ));

    let inherited_vis = index
        .resolve_source_hit(
            &original.id,
            &ancestor_hit.source_conversation_id,
            ancestor_hit.entry_id,
        )
        .expect("resolve inherited")
        .expect("inherited hit visible");
    assert!(matches!(
        inherited_vis.visibility,
        LineageVisibility::ActiveInherited { .. }
    ));

    let inactive_vis = index
        .resolve_source_hit(
            &original.id,
            &root_only_hit.source_conversation_id,
            root_only_hit.entry_id,
        )
        .expect("resolve inactive")
        .expect("inactive hit visible");
    assert!(matches!(
        inactive_vis.visibility,
        LineageVisibility::InactiveBranch { .. }
    ));
    assert_eq!(
        conversation_store_opens_on_this_thread() - opens_before,
        0,
        "resolve_source_hit must open zero session stores"
    );

    let opens_meta = conversation_store_opens_on_this_thread();
    let catalog = controller.catalog.lock().await;
    assert!(!catalog.is_session_deleted_or_retired(&original.id));
    let live = catalog
        .live_index_handle()
        .read()
        .expect("live index")
        .clone();
    assert!(live.is_session_live(&original.id));
    assert_eq!(
        live.session_database_path(&original.id),
        Some(db_path.as_path())
    );
    let (active_node, active_conv, conv_map) = live
        .session_active_lineage_info(&original.id)
        .expect("lineage info");
    assert_eq!(active_node, forked.active_node);
    assert_eq!(active_conv, forked.active_conversation_id);
    assert!(conv_map.contains_key(&original.active_conversation_id));
    assert!(conv_map.contains_key(&forked.active_conversation_id));
    assert_eq!(conversation_store_opens_on_this_thread() - opens_meta, 0);
}

#[tokio::test]
async fn lineage_catch_up_repairs_recovered_history_before_entry_reuse() {
    for keep_first in [true, false] {
        let root = TempDir::new().unwrap();
        let controller = SessionController::open(root.path()).unwrap();
        let session = controller
            .create_session(settings(root.path()))
            .await
            .unwrap()
            .session;
        let path = controller.catalog.lock().await.database_path(&session.id);
        let checkpoint = || {
            let db = Connection::open(&path).unwrap();
            let busy: i64 = db
                .query_row("PRAGMA wal_checkpoint(TRUNCATE)", [], |row| row.get(0))
                .unwrap();
            assert_eq!(busy, 0);
        };
        let scope = || {
            Session::open(session.active_conversation_id.clone(), &path)
                .unwrap()
                .capture_history_scope()
                .unwrap()
        };
        if keep_first {
            append_to(&controller, &session, user_msg("m1", "kept")).await;
        }
        let saved = root.path().join("before.sqlite");
        let prior = scope();
        checkpoint();
        fs::copy(&path, &saved).unwrap();
        append_to(&controller, &session, user_msg("m2", "discarded")).await;
        let index = controller.search_index();
        let catch_up = || {
            index
                .catch_up_lineage(&session.id, &scope(), CatchUpBudget::default())
                .unwrap()
        };
        let hits = |query| {
            index
                .search(sessions_query(vec![session.id.clone()], query))
                .unwrap()
                .hits
        };
        assert!(catch_up().is_complete());
        let reused = hits("discarded")[0].entry_id;
        checkpoint();
        fs::rename(saved, &path).unwrap();
        assert_eq!(scope(), prior);
        let repaired = catch_up();
        assert!(repaired.is_complete() && repaired.rewound, "{repaired:?}");
        assert_eq!(hits("discarded"), []);
        append_to(&controller, &session, user_msg("m3", "replacement")).await;
        assert!(catch_up().is_complete());
        let replacement = hits("replacement");
        assert_eq!(replacement.len(), 1);
        assert_eq!(replacement[0].entry_id, reused);
        assert_eq!(replacement[0].message_id, MessageId::new("m3"));
        assert_eq!(hits("discarded"), []);
    }
}

#[tokio::test]
#[allow(clippy::too_many_lines)]
async fn duplicate_overlapping_gap_empty_batches_rewind_cancel_and_restart() {
    let root = TempDir::new().expect("tempdir");
    let controller = SessionController::open(root.path()).expect("open controller");
    let s1 = controller
        .create_session(settings(root.path()))
        .await
        .expect("create s1")
        .session;
    let s2 = controller
        .create_session(settings(root.path()))
        .await
        .expect("create s2")
        .session;
    let s3 = controller
        .create_session(settings(root.path()))
        .await
        .expect("create s3")
        .session;

    append_to(&controller, &s1, user_msg("m1", "alpha first message")).await;
    append_to(&controller, &s1, user_msg("m2", "alpha second message")).await;
    append_to(&controller, &s1, user_msg("m3", "alpha third message")).await;
    append_to(&controller, &s1, user_msg("m4", "alpha tail lost")).await;
    append_to(&controller, &s2, user_msg("s2m1", "beta session entry")).await;
    append_to(&controller, &s3, user_msg("s3m1", "gamma session entry")).await;

    let index = controller.search_index();
    let pre_cancel = CancellationToken::new();
    pre_cancel.cancel();
    let cancelled = index
        .run_backfill_pass(&pre_cancel, BackfillBatchConfig::default())
        .expect("cancelled pass");
    assert!(cancelled.cancelled);
    assert!(!cancelled.complete);
    assert_eq!(cancelled.sessions_visited, 0);

    let caught = index
        .catch_up_conversation(&s1.id, &s1.active_conversation_id, CatchUpBudget::default())
        .expect("catch up s1");
    assert!(caught.is_complete());
    assert!(!caught.rewound);
    assert_eq!(
        index
            .search(sessions_query(vec![s1.id.clone()], "tail"))
            .expect("search tail")
            .total_unique_messages,
        1
    );

    let synth_conv = ConversationId::generate();
    let rev = SearchIndexStore::open_readonly(index.index_path())
        .expect("readonly")
        .current_revision()
        .expect("rev");
    assert!(matches!(
        index
            .apply_batch_for_test(&IndexBatch {
                session_id: s1.id.clone(),
                conversation_id: synth_conv.clone(),
                index_epoch: rev.index_epoch.clone(),
                expected_generation: 0,
                after_entry_id: 0,
                examined_through: 5,
                documents: vec![manual_doc(&s1.id, &synth_conv, 2, "synthetic two")],
                excluded_tool_occurrences: Vec::new(),
            })
            .expect("apply initial"),
        BatchApplyOutcome::Applied {
            examined_through: 5,
            inserted_documents: 1,
            ..
        }
    ));
    assert_eq!(
        index
            .apply_batch_for_test(&IndexBatch {
                session_id: s1.id.clone(),
                conversation_id: synth_conv.clone(),
                index_epoch: rev.index_epoch.clone(),
                expected_generation: 0,
                after_entry_id: 0,
                examined_through: 5,
                documents: vec![manual_doc(&s1.id, &synth_conv, 2, "synthetic two")],
                excluded_tool_occurrences: Vec::new(),
            })
            .expect("duplicate"),
        BatchApplyOutcome::AlreadyCovered { current_through: 5 }
    );
    assert_eq!(
        index
            .apply_batch_for_test(&IndexBatch {
                session_id: s1.id.clone(),
                conversation_id: synth_conv.clone(),
                index_epoch: rev.index_epoch.clone(),
                expected_generation: 0,
                after_entry_id: 7,
                examined_through: 10,
                documents: Vec::new(),
                excluded_tool_occurrences: Vec::new(),
            })
            .expect("gap"),
        BatchApplyOutcome::GapRejected { current_through: 5 }
    );
    assert!(matches!(
        index
            .apply_batch_for_test(&IndexBatch {
                session_id: s1.id.clone(),
                conversation_id: synth_conv.clone(),
                index_epoch: rev.index_epoch.clone(),
                expected_generation: 0,
                after_entry_id: 3,
                examined_through: 8,
                documents: vec![manual_doc(&s1.id, &synth_conv, 7, "synthetic seven")],
                excluded_tool_occurrences: Vec::new(),
            })
            .expect("overlap"),
        BatchApplyOutcome::Applied {
            examined_through: 8,
            inserted_documents: 1,
            ..
        }
    ));
    assert!(matches!(
        index
            .apply_batch_for_test(&IndexBatch {
                session_id: s1.id.clone(),
                conversation_id: synth_conv.clone(),
                index_epoch: rev.index_epoch.clone(),
                expected_generation: 0,
                after_entry_id: 8,
                examined_through: 12,
                documents: Vec::new(),
                excluded_tool_occurrences: Vec::new(),
            })
            .expect("empty"),
        BatchApplyOutcome::Applied {
            examined_through: 12,
            inserted_documents: 0,
            ..
        }
    ));

    let s1_db = controller.catalog.lock().await.database_path(&s1.id);
    let max_entry_id: i64 = {
        let conn = Connection::open(&s1_db).expect("open s1 sqlite");
        let max_id: i64 = conn
            .query_row("SELECT MAX(id) FROM entries", [], |row| row.get(0))
            .expect("max entry id");
        conn.execute("DELETE FROM entries WHERE id = ?1", [max_id])
            .expect("delete tail entry");
        max_id
    };
    let rewound = index
        .catch_up_conversation(&s1.id, &s1.active_conversation_id, CatchUpBudget::default())
        .expect("catch up after rewind");
    assert!(rewound.is_complete());
    assert!(rewound.rewound);
    assert_eq!(
        index
            .search(sessions_query(vec![s1.id.clone()], "tail"))
            .expect("search tail after rewind")
            .total_unique_messages,
        0
    );

    let cur_cursor = SearchIndexStore::open_readonly(index.index_path())
        .expect("readonly")
        .cursor_state(&s1.id, &s1.active_conversation_id)
        .expect("cursor")
        .expect("cursor exists");
    assert_eq!(cur_cursor.generation, 1);
    assert_eq!(
        index
            .apply_batch_for_test(&IndexBatch {
                session_id: s1.id.clone(),
                conversation_id: s1.active_conversation_id.clone(),
                index_epoch: cur_cursor.index_epoch.clone(),
                expected_generation: 0,
                after_entry_id: cur_cursor.examined_through,
                examined_through: max_entry_id.cast_unsigned(),
                documents: vec![manual_doc(
                    &s1.id,
                    &s1.active_conversation_id,
                    max_entry_id.cast_unsigned(),
                    "stale tail",
                )],
                excluded_tool_occurrences: Vec::new(),
            })
            .expect("stale gen apply"),
        BatchApplyOutcome::StaleGeneration {
            current_generation: 1
        }
    );

    drop(controller);
    let reopened = SessionController::open(root.path()).expect("reopen controller");
    let reopened_index = reopened.search_index();
    let pass = reopened_index
        .run_backfill_pass(&CancellationToken::new(), BackfillBatchConfig::default())
        .expect("post-restart backfill");
    assert!(pass.complete);
    assert_eq!(pass.sessions_visited, 3);
    assert_eq!(
        reopened_index
            .search(sessions_query(
                vec![s1.id.clone(), s2.id.clone(), s3.id.clone()],
                "beta OR gamma"
            ))
            .expect("search s2 and s3")
            .total_unique_messages,
        2
    );
    append_to(&reopened, &s2, user_msg("s2m2", "postrestart delta token")).await;
    let delta = reopened_index
        .catch_up_conversation(&s2.id, &s2.active_conversation_id, CatchUpBudget::default())
        .expect("incremental post-restart catch-up");
    assert!(delta.is_complete());
    assert_eq!(delta.documents_inserted, 1);
    assert_eq!(
        reopened_index
            .search(sessions_query(vec![s2.id.clone()], "postrestart"))
            .expect("search delta")
            .total_unique_messages,
        1
    );
}

#[tokio::test]
#[allow(clippy::too_many_lines)]
async fn deletion_fences_immediately_rejects_delayed_batch_even_after_rebuild_and_retries_failed_purge()
 {
    let absent_root = TempDir::new().expect("tempdir");
    let absent_ctrl = SessionController::open(absent_root.path()).expect("open");
    let ephemeral = absent_ctrl
        .create_session(settings(absent_root.path()))
        .await
        .expect("create")
        .session;
    let SessionDeleteResult::Preview { preview } = absent_ctrl.delete_preview(&ephemeral.id).await
    else {
        panic!("expected preview");
    };
    let deleted = absent_ctrl
        .delete_session(&ephemeral.id, &preview.target_revision)
        .await
        .expect("delete");
    assert!(matches!(deleted, SessionDeleteResult::Deleted { .. }));
    assert!(!absent_root.path().join("search").exists());

    let root = TempDir::new().expect("tempdir");
    let controller = SessionController::open(root.path()).expect("open");
    let target = controller
        .create_session(settings(root.path()))
        .await
        .expect("create target")
        .session;
    let survivor = controller
        .create_session(settings(root.path()))
        .await
        .expect("create survivor")
        .session;
    append_to(
        &controller,
        &target,
        user_msg("t1", "secret deleted phoenix"),
    )
    .await;
    append_to(&controller, &survivor, user_msg("v1", "kept live phoenix")).await;

    let index = controller.search_index();
    let setup = CatchUpBudget {
        max_duration: Duration::from_secs(5),
        ..CatchUpBudget::default()
    };
    let seeded = index
        .catch_up_conversation(&survivor.id, &survivor.active_conversation_id, setup)
        .expect("catch up survivor");
    assert!(seeded.is_complete(), "{seeded:?}");
    let old_epoch = SearchIndexStore::open_readonly(index.index_path())
        .expect("readonly")
        .current_revision()
        .expect("rev")
        .index_epoch;

    let gate = Arc::new(Gate::default());
    gate.arm();
    index.install_before_apply_gate(Some(Arc::clone(&gate)));

    let writer_index = Arc::clone(&index);
    let writer_session = target.id.clone();
    let writer_conversation = target.active_conversation_id.clone();
    let writer_handle = thread::spawn(move || {
        writer_index.catch_up_conversation(&writer_session, &writer_conversation, setup)
    });

    gate.wait_entered_async().await;

    index.fence_deleting_session(&target.id);
    assert_eq!(
        index
            .search(sessions_query(
                vec![target.id.clone(), survivor.id.clone()],
                "phoenix"
            ))
            .expect("search while fenced")
            .total_unique_messages,
        1
    );

    let SessionDeleteResult::Preview { preview } = controller.delete_preview(&target.id).await
    else {
        panic!("expected target preview");
    };
    let delete_outcome = controller
        .delete_session(&target.id, &preview.target_revision)
        .await
        .expect("delete target");
    assert!(matches!(
        delete_outcome,
        SessionDeleteResult::Deleted { .. }
    ));

    let rebuilt_rev = index.rebuild().expect("rebuild");
    assert_ne!(rebuilt_rev.index_epoch, old_epoch);

    gate.release();
    let writer_res = writer_handle
        .join()
        .expect("join writer")
        .expect("writer ok");
    assert!(
        writer_res.status == CatchUpStatus::SessionDeleted || writer_res.documents_inserted == 0
    );
    index.install_before_apply_gate(None);

    assert_eq!(
        index
            .apply_batch_for_test(&IndexBatch {
                session_id: target.id.clone(),
                conversation_id: target.active_conversation_id.clone(),
                index_epoch: rebuilt_rev.index_epoch.clone(),
                expected_generation: 0,
                after_entry_id: 0,
                examined_through: 5,
                documents: vec![manual_doc(
                    &target.id,
                    &target.active_conversation_id,
                    1,
                    "resurrected phoenix",
                )],
                excluded_tool_occurrences: Vec::new(),
            })
            .expect("post-rebuild delayed batch"),
        BatchApplyOutcome::SessionDeleted
    );

    let after_rebuild_backfill = index
        .run_backfill_pass(&CancellationToken::new(), BackfillBatchConfig::default())
        .expect("post-rebuild backfill");
    assert!(after_rebuild_backfill.complete);
    let page = index
        .search(sessions_query(
            vec![target.id.clone(), survivor.id.clone()],
            "phoenix",
        ))
        .expect("post-rebuild search");
    assert_eq!(page.total_unique_messages, 1);
    assert_eq!(page.hits[0].session_id, survivor.id);

    {
        let conn = Connection::open(index.index_path()).expect("open index sqlite");
        conn.execute_batch(
            "CREATE TRIGGER fail_doc_delete BEFORE DELETE ON documents BEGIN
                SELECT RAISE(ABORT, 'injected purge failure');
             END;",
        )
        .expect("install purge fault trigger");
    }
    let SessionDeleteResult::Preview { preview: s_preview } =
        controller.delete_preview(&survivor.id).await
    else {
        panic!("expected survivor preview");
    };
    let pending = controller
        .delete_session(&survivor.id, &s_preview.target_revision)
        .await
        .expect("delete survivor with fault");
    assert!(
        matches!(pending, SessionDeleteResult::CommittedCleanupPending { .. }),
        "expected CommittedCleanupPending, got {pending:?}"
    );
    assert_eq!(
        index
            .search(sessions_query(vec![survivor.id.clone()], "phoenix"))
            .expect("search pending delete")
            .total_unique_messages,
        0
    );

    {
        let conn = Connection::open(index.index_path()).expect("open index sqlite");
        conn.execute_batch("DROP TRIGGER fail_doc_delete;")
            .expect("drop purge fault trigger");
    }
    drop(index);
    drop(controller);

    let restarted = SessionController::open(root.path()).expect("restart controller");
    let recovered = restarted.recover_deletion(&survivor.id).await;
    assert!(
        matches!(recovered, SessionDeleteResult::Deleted { .. }),
        "expected Deleted after retry, got {recovered:?}"
    );
    let leftover_docs: i64 = Connection::open(restarted.search_index().index_path())
        .expect("open index")
        .query_row("SELECT COUNT(*) FROM documents", [], |row| row.get(0))
        .expect("count docs");
    assert_eq!(leftover_docs, 0);
}

#[tokio::test]
async fn bounded_catch_up_readonly_precheck_and_canonical_read_isolation() {
    let root = TempDir::new().expect("tempdir");
    let controller = SessionController::open(root.path()).expect("open");
    let session = controller
        .create_session(settings(root.path()))
        .await
        .expect("create")
        .session;
    for i in 0..12 {
        append_to(
            &controller,
            &session,
            user_msg(&format!("msg-{i}"), &format!("obsidian item {i}")),
        )
        .await;
    }

    let db_path = controller.catalog.lock().await.database_path(&session.id);
    let store =
        Session::open(session.active_conversation_id.clone(), &db_path).expect("open store");
    let scope = store.capture_history_scope().expect("capture scope");
    let search_scope = conv_scope(session.id.clone(), scope.clone());

    let index = controller.search_index();
    let terms = vec!["obsidian".to_owned(), "missing".to_owned()];

    let pre = index
        .count_term_message_frequencies(&search_scope, &terms)
        .expect("precheck");
    assert_eq!(pre.counts.get("obsidian"), Some(&0));
    assert_eq!(pre.counts.get("missing"), Some(&0));
    assert!(!index.index_path().exists());

    let timed_out = index
        .catch_up_conversation(
            &session.id,
            &session.active_conversation_id,
            CatchUpBudget {
                max_entries: 100,
                max_bytes: 1024 * 1024,
                max_duration: Duration::ZERO,
            },
        )
        .expect("timed out catch up");
    assert_eq!(timed_out.status, CatchUpStatus::TimedOut);
    assert_eq!(timed_out.entries_scanned, 0);

    let partial = index
        .catch_up_conversation(
            &session.id,
            &session.active_conversation_id,
            CatchUpBudget {
                max_entries: 3,
                max_bytes: 1024 * 1024,
                max_duration: Duration::from_secs(5),
            },
        )
        .expect("partial catch up");
    assert_eq!(partial.status, CatchUpStatus::BudgetExhausted);
    assert_eq!(partial.entries_scanned, 3);

    let full = index
        .catch_up_lineage(&session.id, &scope, CatchUpBudget::default())
        .expect("full lineage catch up");
    assert!(full.is_complete());
    let freqs = index
        .count_term_message_frequencies(&search_scope, &terms)
        .expect("term frequencies");
    assert_eq!(freqs.counts.get("obsidian"), Some(&12));
    assert_eq!(freqs.counts.get("missing"), Some(&0));

    let index_path = index.index_path().to_path_buf();
    drop(index);
    drop(controller);
    for suffix in ["-wal", "-shm", "-journal"] {
        let mut os = index_path.as_os_str().to_os_string();
        os.push(suffix);
        let _ = fs::remove_file(Path::new(&os));
    }
    fs::write(&index_path, b"corrupt search index bytes").expect("corrupt index");
    let reopened = SessionController::open(root.path()).expect("reopen with corrupt index");
    let reopened_index = reopened.search_index();
    let search_err = reopened_index
        .search(sessions_query(vec![session.id.clone()], "obsidian"))
        .expect_err("corrupt search must fail");
    assert!(
        matches!(search_err, SearchError::IndexCorrupt(_)),
        "expected IndexCorrupt, got {search_err:?}"
    );
    let freq_err = reopened_index
        .count_term_message_frequencies(&search_scope, &terms)
        .expect_err("corrupt precheck must fail");
    assert!(
        matches!(freq_err, SearchError::IndexCorrupt(_)),
        "expected IndexCorrupt, got {freq_err:?}"
    );

    let reopened_scope = store.capture_history_scope().expect("scope still readable");
    let page = store
        .read_history_range(&reopened_scope, Some(1), Some(12), None, 20)
        .expect("canonical range readable");
    assert_eq!(page.records.len(), 12);
    let items = store
        .read_history_items(&reopened_scope, &[MessageId::new("msg-5")], 1)
        .expect("canonical items readable");
    assert_eq!(items.len(), 3);
}

#[tokio::test]
async fn archive_export_excludes_search_index_and_sidecars() {
    let root = TempDir::new().expect("tempdir");
    let controller = SessionController::open(root.path()).expect("open");
    let session = controller
        .create_session(settings(root.path()))
        .await
        .expect("create")
        .session;
    append_to(
        &controller,
        &session,
        user_msg("arch-1", "export isolation sentinel"),
    )
    .await;

    let index = controller.search_index();
    let _ = index
        .run_backfill_pass(&CancellationToken::new(), BackfillBatchConfig::default())
        .expect("backfill");
    assert!(index.index_path().exists());

    let _ro = SearchIndexStore::open_readonly(index.index_path()).expect("open readonly");
    let cut = SessionArchiveProducer::prepare(root.path(), &session.id, &CancellationToken::new())
        .expect("prepare archive");
    let mut stream = cut.stream();
    let mut zip_bytes = Vec::new();
    while let Some(chunk) = stream.recv().await {
        zip_bytes.extend(chunk.expect("zip chunk"));
    }

    let mut archive = zip::ZipArchive::new(std::io::Cursor::new(zip_bytes)).expect("open zip");
    assert!(!archive.is_empty());
    for i in 0..archive.len() {
        let mut entry = archive.by_index(i).expect("zip entry");
        let name = entry.name().to_owned();
        let mut sink = Vec::new();
        entry.read_to_end(&mut sink).expect("read entry");
        assert!(
            !name.contains("index.sqlite")
                && !name.starts_with("search/")
                && !name.contains("/search/")
                && !name.ends_with("-wal")
                && !name.ends_with("-shm"),
            "archive unexpectedly included search index artifact: {name}"
        );
    }
}

#[tokio::test]
async fn committed_messages_skip_store_reads_and_missing_writers_trigger_one_catch_up() {
    let root = TempDir::new().unwrap();
    let controller = SessionController::open(root.path()).unwrap();
    let session = controller
        .create_session(settings(root.path()))
        .await
        .unwrap()
        .session;
    let index = controller.search_index();
    let path = controller.catalog.lock().await.database_path(&session.id);
    let store = Session::open(session.active_conversation_id.clone(), &path).unwrap();
    super::arm_search_indexing(
        Arc::downgrade(&index),
        session.id.clone(),
        session.active_conversation_id.clone(),
        &store,
    )
    .unwrap();
    let process = || {
        index
            .run_pass(
                &CancellationToken::new(),
                BackfillBatchConfig::default(),
                false,
            )
            .unwrap()
    };
    let count = || {
        index
            .search(sessions_query(vec![session.id.clone()], "quartz"))
            .unwrap()
            .total_unique_messages
    };
    store
        .append_canonical(&user_msg("msg-a", "quartz one"))
        .unwrap();
    store
        .append_canonical(&assistant_msg("msg-b", "quartz two"))
        .unwrap();
    let before = conversation_store_opens_on_this_thread();
    let direct = process();
    assert_eq!(direct.documents_inserted, 2);
    assert_eq!(direct.entries_scanned, 0);
    assert_eq!(direct.sessions_visited, 0);
    assert_eq!(before, conversation_store_opens_on_this_thread());
    assert_eq!(count(), 2);
    append_to(&controller, &session, user_msg("msg-c", "quartz missed")).await;
    store
        .append_canonical(&assistant_msg("msg-d", "quartz after gap"))
        .unwrap();
    let repaired = process();
    assert_eq!(repaired.sessions_visited, 1);
    assert!(repaired.entries_scanned >= 2);
    assert_eq!(count(), 4);
    store
        .append_canonical(&user_msg("msg-e", "quartz subscribed"))
        .unwrap();
    assert_eq!(process().entries_scanned, 0);
    assert_eq!(count(), 5);
    index.fence_deleting_session(&session.id);
    store
        .append_canonical(&user_msg("msg-f", "quartz deleted"))
        .unwrap();
    assert_eq!(process().documents_inserted, 0);
}

#[tokio::test]
async fn background_worker_indexes_notified_commits_and_stops_cleanly() {
    let root = TempDir::new().expect("tempdir");
    let controller = SessionController::open(root.path()).expect("open");
    let session = controller
        .create_session(settings(root.path()))
        .await
        .expect("create")
        .session;
    let index = controller.search_index();
    let worker = index.spawn_background_worker(BackfillBatchConfig::default());

    append_to(
        &controller,
        &session,
        user_msg("bg-1", "asynchronous worker quartz token"),
    )
    .await;
    index.notify_committed(session.id.clone(), session.active_conversation_id.clone());

    let deadline = Instant::now() + Duration::from_secs(5);
    loop {
        let page = index
            .search(sessions_query(vec![session.id.clone()], "quartz"))
            .expect("poll search");
        if page.total_unique_messages == 1 {
            break;
        }
        assert!(
            Instant::now() < deadline,
            "background worker did not index notified commit in time"
        );
        tokio::time::sleep(Duration::from_millis(15)).await;
    }

    worker.join();
}

#[tokio::test]
#[allow(clippy::too_many_lines, clippy::cast_precision_loss)]
async fn benchmark_cold_backfill_hot_query_footprint_and_contention() {
    let root = TempDir::new().expect("tempdir");
    let controller = SessionController::open(root.path()).expect("open");

    let mut sessions = Vec::new();
    let mut source_bytes = 0_u64;
    for s_idx in 0..5 {
        let session = controller
            .create_session(settings(root.path()))
            .await
            .expect("create benchmark session")
            .session;
        for m_idx in 0..40 {
            let text = format!(
                "Session {s_idx} turn {m_idx}: compiler diagnostics for incremental indexing pipeline latency benchmark token_{s_idx}_{m_idx} commonterm"
            );
            append_to(
                &controller,
                &session,
                user_msg(&format!("b-{s_idx}-{m_idx}"), &text),
            )
            .await;
        }
        let db_path = controller.catalog.lock().await.database_path(&session.id);
        source_bytes += file_size_or_zero(&db_path);
        sessions.push(session);
    }
    let session_ids: Vec<SessionId> = sessions.iter().map(|s| s.id.clone()).collect();
    let index = controller.search_index();

    let backfill_start = Instant::now();
    let report = index
        .run_backfill_pass(&CancellationToken::new(), BackfillBatchConfig::default())
        .expect("benchmark backfill");
    let backfill_elapsed = backfill_start.elapsed();
    assert!(report.complete);
    assert_eq!(report.documents_inserted, 200);
    let msgs_per_sec = 200.0 / backfill_elapsed.as_secs_f64().max(1e-9);

    let mut query_latencies_us = Vec::with_capacity(100);
    for i in 0..100 {
        let q = if i % 2 == 0 {
            "diagnostics commonterm"
        } else {
            "pipeline latency"
        };
        let t0 = Instant::now();
        let page = index
            .search(sessions_query(session_ids.clone(), q))
            .expect("hot query");
        query_latencies_us.push(t0.elapsed().as_micros());
        assert_eq!(page.total_unique_messages, 200);
    }
    query_latencies_us.sort_unstable();
    let p50_us = query_latencies_us[49];
    let p95_us = query_latencies_us[94];

    let index_path = index.index_path();
    let mut wal_os = index_path.as_os_str().to_os_string();
    wal_os.push("-wal");
    let index_bytes = file_size_or_zero(index_path) + file_size_or_zero(Path::new(&wal_os));
    let footprint_ratio = if source_bytes > 0 {
        index_bytes as f64 / source_bytes as f64
    } else {
        0.0
    };

    let done = Arc::new(AtomicBool::new(false));
    let reader_done = Arc::clone(&done);
    let reader_index = Arc::clone(&index);
    let reader_sessions = session_ids.clone();
    let reader = thread::spawn(move || -> usize {
        let mut count = 0usize;
        while !reader_done.load(Ordering::Acquire) {
            let page = reader_index
                .search(sessions_query(reader_sessions.clone(), "commonterm"))
                .expect("concurrent read succeeds");
            assert!(page.total_unique_messages >= 200);
            count += 1;
        }
        count
    });

    for m_idx in 0..20 {
        append_to(
            &controller,
            &sessions[0],
            user_msg(
                &format!("contend-{m_idx}"),
                &format!("concurrent update {m_idx} commonterm"),
            ),
        )
        .await;
        let _ = index
            .catch_up_conversation(
                &sessions[0].id,
                &sessions[0].active_conversation_id,
                CatchUpBudget::default(),
            )
            .expect("concurrent catch up");
    }
    done.store(true, Ordering::Release);
    let concurrent_reads = reader.join().expect("join reader");
    assert!(concurrent_reads > 0);
    let _final_counts: BTreeMap<_, _> = index
        .search(sessions_query(session_ids, "commonterm"))
        .expect("final search")
        .by_month;

    eprintln!(
        "search_bench: msgs=200 backfill_ms={:.2} throughput_msgs_per_s={:.1} query_p50_us={p50_us} query_p95_us={p95_us} source_bytes={source_bytes} index_bytes={index_bytes} ratio={footprint_ratio:.3} concurrent_reads={concurrent_reads}",
        backfill_elapsed.as_secs_f64() * 1000.0,
        msgs_per_sec,
    );
}

fn test_envelope(
    conversation_id: &ConversationId,
    event_id: &str,
    attempt_id: Option<AttemptId>,
    event: RuntimeEvent,
) -> RuntimeEventEnvelope {
    RuntimeEventEnvelope {
        tool_occurrence: None,
        observation: None,
        event_id: EventId::new(event_id),
        sequence: 0,
        conversation_id: conversation_id.clone(),
        attempt_id,
        turn_id: None,
        timestamp: Utc::now(),
        event,
    }
}

#[allow(clippy::too_many_lines)]
#[tokio::test]
async fn live_two_scan_code_mode_recall_retroactively_removes_tool_call() {
    let root = TempDir::new().expect("tempdir");
    let controller = SessionController::open(root.path()).expect("open");
    let session = controller
        .create_session(settings(root.path()))
        .await
        .expect("create")
        .session;
    let db_path = controller.catalog.lock().await.database_path(&session.id);
    let store =
        Session::open(session.active_conversation_id.clone(), &db_path).expect("open store");

    let conv_id = &session.active_conversation_id;
    let attempt = AttemptId::new("resp-cm-recall");
    store
        .append_fixture_event(test_envelope(
            conv_id,
            "evt-start",
            Some(attempt.clone()),
            RuntimeEvent::AttemptStarted {
                attempt_id: attempt.clone(),
            },
        ))
        .expect("attempt start");
    let assistant_id = MessageId::new("a-cm-recall");
    let call_id = ToolCallId::new("tc-cm-recall");
    let assistant = MessageBlock::Assistant(AssistantMessageBlock {
        id: assistant_id.clone(),
        aborted: false,
        content: vec![AssistantContentBlock::ToolCall(ToolCall {
            id: call_id.clone(),
            tool_id: ToolId::new(CODE_MODE_TOOL_ID),
            name: "run_code".to_owned(),
            arguments: serde_json::json!({
                "description": "unique_codemode_alpha",
                "code": "return 1;"
            }),
            arguments_error: None,
        })],
    });
    store
        .append_canonical_with_event(
            &assistant,
            test_envelope(
                conv_id,
                "evt-assistant",
                Some(attempt.clone()),
                RuntimeEvent::AssistantMessageCommitted {
                    aborted: false,
                    message_id: assistant_id.clone(),
                },
            ),
        )
        .expect("append assistant");

    let index = controller.search_index();
    let scan1 = index
        .catch_up_conversation(
            &session.id,
            &session.active_conversation_id,
            CatchUpBudget::default(),
        )
        .expect("scan 1");
    assert!(scan1.is_complete());
    assert_eq!(
        index
            .search(sessions_query(
                vec![session.id.clone()],
                "unique_codemode_alpha"
            ))
            .expect("search after scan 1")
            .total_unique_messages,
        1
    );

    store
        .append_fixture_event(test_envelope(
            conv_id,
            "evt-tool-start",
            Some(attempt.clone()),
            RuntimeEvent::ToolExecutionStarted {
                tool_call_id: call_id.clone(),
                tool_id: ToolId::new(CODE_MODE_TOOL_ID),
            },
        ))
        .expect("tool start");
    store
        .append_fixture_event(test_envelope(
            conv_id,
            "evt-child-recall",
            Some(attempt.clone()),
            RuntimeEvent::NativeToolInvocation {
                invocation_id: ToolInvocationId::Programmatic {
                    attempt_id: attempt.clone(),
                    parent: ToolCallOccurrenceRef::new(
                        assistant_id.clone(),
                        ContentBlockIndex::new(0),
                    ),
                    child_sequence: 1,
                },
                tool_id: ToolId::new("native.conversation_search"),
                fact: NativeInvocationFact::Prepared {
                    tool_name: "conversation_search".to_owned(),
                    arguments_digest: "digest".to_owned(),
                    arguments: Some("{}".to_owned()),
                    display: None,
                },
            },
        ))
        .expect("child recall");
    let result = ToolExecutionResult {
        todo_effects: Vec::new(),
        workflow: None,
        status: ToolExecutionStatus::Success,
        content: Vec::new(),
        duration_ms: 5,
        exit_code: None,
        artifacts: Vec::new(),
        deliveries: Vec::new(),
        truncation: None,
        managed_output: None,
    };
    store
        .append_fixture_event(test_envelope(
            conv_id,
            "evt-tool-done",
            Some(attempt.clone()),
            RuntimeEvent::ToolExecutionCompleted {
                tool_call_id: call_id.clone(),
                tool_id: ToolId::new(CODE_MODE_TOOL_ID),
                result: Arc::new(result.clone()),
            },
        ))
        .expect("tool done");
    let tool_msg_id = MessageId::new("t-cm-recall");
    store
        .append_canonical_with_event(
            &MessageBlock::Tool(ToolMessageBlock {
                id: tool_msg_id.clone(),
                occurrence: ToolCallOccurrenceRef::new(assistant_id, ContentBlockIndex::new(0)),
                tool_call_id: call_id.clone(),
                tool_id: ToolId::new(CODE_MODE_TOOL_ID),
                result: Arc::new(result),
            }),
            test_envelope(
                conv_id,
                "evt-tool-msg",
                Some(attempt),
                RuntimeEvent::ToolMessageCommitted {
                    message_id: tool_msg_id,
                    tool_call_id: call_id,
                },
            ),
        )
        .expect("tool msg");

    let scan2 = index
        .catch_up_conversation(
            &session.id,
            &session.active_conversation_id,
            CatchUpBudget::default(),
        )
        .expect("scan 2");
    assert!(scan2.is_complete());
    assert_eq!(
        index
            .search(sessions_query(
                vec![session.id.clone()],
                "unique_codemode_alpha"
            ))
            .expect("search after scan 2")
            .total_unique_messages,
        0
    );
}

#[tokio::test]
async fn stale_epoch_retry_resyncs_conversation_lineage() {
    let root = TempDir::new().expect("tempdir");
    let controller = SessionController::open(root.path()).expect("open");
    let original = controller
        .create_session(settings(root.path()))
        .await
        .expect("create")
        .session;
    append_to(
        &controller,
        &original,
        user_msg("p1", "ancestor willow prompt"),
    )
    .await;
    append_to(
        &controller,
        &original,
        user_msg("p2", "root branch elm suffix"),
    )
    .await;
    let forked = branch_before_position(&controller, &original, 2).await;
    append_to(
        &controller,
        &forked,
        user_msg("f1", "fork branch spruce token"),
    )
    .await;

    let index = controller.search_index();
    let parent_done = index
        .catch_up_conversation(
            &original.id,
            &original.active_conversation_id,
            CatchUpBudget::default(),
        )
        .expect("catch up parent");
    assert!(parent_done.is_complete());

    let gate = Arc::new(Gate::default());
    gate.arm();
    index.install_before_apply_gate(Some(Arc::clone(&gate)));

    let writer_index = Arc::clone(&index);
    let sid = forked.id.clone();
    let cid = forked.active_conversation_id.clone();
    let writer = thread::spawn(move || {
        writer_index.catch_up_conversation(&sid, &cid, CatchUpBudget::default())
    });

    gate.wait_entered_async().await;
    let rebuilt_rev = index.rebuild().expect("rebuild wipes lineage");
    gate.release();

    let outcome = writer.join().expect("join").expect("catch up ok");
    index.install_before_apply_gate(None);
    assert!(outcome.is_complete());
    assert_eq!(
        outcome.revision.expect("revision").index_epoch,
        rebuilt_rev.index_epoch
    );

    let resolved = index
        .resolve_source_hit(&forked.id, &original.active_conversation_id, 1)
        .expect("resolve")
        .expect("visible");
    assert!(
        matches!(
            resolved.visibility,
            LineageVisibility::ActiveInherited { .. }
        ),
        "expected ActiveInherited after StaleEpoch retry, got {:?}",
        resolved.visibility
    );
}

#[tokio::test]
async fn catch_up_enforces_cumulative_byte_budget_and_allows_first_oversize_record() {
    let root = TempDir::new().expect("tempdir");
    let controller = SessionController::open(root.path()).expect("open");
    let session = controller
        .create_session(settings(root.path()))
        .await
        .expect("create")
        .session;
    let payload = "x".repeat(200);
    for i in 0..4 {
        append_to(
            &controller,
            &session,
            user_msg(&format!("b-{i}"), &format!("{payload} item{i}")),
        )
        .await;
    }

    let index = controller.search_index();
    let first = index
        .catch_up_conversation(
            &session.id,
            &session.active_conversation_id,
            CatchUpBudget {
                max_entries: 100,
                max_bytes: 16,
                max_duration: Duration::from_secs(5),
            },
        )
        .expect("oversize first");
    assert_eq!(first.status, CatchUpStatus::BudgetExhausted);
    assert_eq!(first.entries_scanned, 1);

    let second = index
        .catch_up_conversation(
            &session.id,
            &session.active_conversation_id,
            CatchUpBudget {
                max_entries: 100,
                max_bytes: 500,
                max_duration: Duration::from_secs(5),
            },
        )
        .expect("cumulative byte cap");
    assert_eq!(second.status, CatchUpStatus::BudgetExhausted);
    assert_eq!(second.entries_scanned, 1);

    let root2 = TempDir::new().expect("tempdir2");
    let ctrl2 = SessionController::open(root2.path()).expect("open ctrl2");
    let orig = ctrl2
        .create_session(settings(root2.path()))
        .await
        .expect("create orig")
        .session;
    append_to(&ctrl2, &orig, user_msg("lp1", &payload)).await;
    append_to(&ctrl2, &orig, user_msg("lp2", "branch cut marker")).await;
    let fork = branch_before_position(&ctrl2, &orig, 2).await;
    append_to(&ctrl2, &fork, user_msg("lf1", &payload)).await;
    let db_path = ctrl2.catalog.lock().await.database_path(&fork.id);
    let scope = Session::open(fork.active_conversation_id.clone(), &db_path)
        .expect("open fork")
        .capture_history_scope()
        .expect("scope");

    let idx2 = ctrl2.search_index();
    let lineage_partial = idx2
        .catch_up_lineage(
            &fork.id,
            &scope,
            CatchUpBudget {
                max_entries: 100,
                max_bytes: 100,
                max_duration: Duration::from_secs(5),
            },
        )
        .expect("lineage byte cap");
    assert_eq!(lineage_partial.status, CatchUpStatus::BudgetExhausted);
    assert_eq!(lineage_partial.entries_scanned, 1);

    let lineage_rest = idx2
        .catch_up_lineage(&fork.id, &scope, CatchUpBudget::default())
        .expect("lineage complete");
    assert!(lineage_rest.is_complete());
}

#[tokio::test]
async fn catch_up_lineage_clamps_ancestor_scan_to_fork_cutoff() {
    let root = TempDir::new().expect("tempdir");
    let controller = SessionController::open(root.path()).expect("open");
    let original = controller
        .create_session(settings(root.path()))
        .await
        .expect("create")
        .session;
    for i in 1..=5 {
        append_to(
            &controller,
            &original,
            user_msg(&format!("p-{i}"), &format!("parent_msg_{i}")),
        )
        .await;
    }
    let forked = branch_before_position(&controller, &original, 3).await;
    append_to(&controller, &forked, user_msg("f-1", "fork_leaf_token")).await;

    let db_path = controller.catalog.lock().await.database_path(&forked.id);
    let scope = Session::open(forked.active_conversation_id.clone(), &db_path)
        .expect("open fork")
        .capture_history_scope()
        .expect("scope");

    let index = controller.search_index();
    let outcome = index
        .catch_up_lineage(
            &forked.id,
            &scope,
            CatchUpBudget {
                max_entries: 3,
                max_bytes: 1024 * 1024,
                max_duration: Duration::from_secs(5),
            },
        )
        .expect("clamped catch up lineage");
    assert!(outcome.is_complete());
    assert_eq!(outcome.entries_scanned, 3);
    assert_eq!(
        index
            .search(sessions_query(vec![forked.id.clone()], "fork_leaf_token"))
            .expect("leaf indexed")
            .total_unique_messages,
        1
    );
    assert_eq!(
        index
            .search(sessions_query(vec![forked.id], "parent_msg_3"))
            .expect("past cutoff not scanned")
            .total_unique_messages,
        0
    );
}

#[tokio::test]
async fn previous_format_is_untouched_by_recovery_archive_and_search() {
    let root = TempDir::new().unwrap();
    let controller = SessionController::open(root.path()).unwrap();
    let session = controller
        .create_session(settings(root.path()))
        .await
        .unwrap()
        .session;
    let path = controller.catalog.lock().await.database_path(&session.id);
    Connection::open(&path)
        .unwrap()
        .pragma_update(None, "user_version", 4)
        .unwrap();
    let parent = path.parent().unwrap();
    let before = fs::read(&path).unwrap();
    let modified = fs::metadata(parent).unwrap().modified().unwrap();
    let access = controller.acquire_session(&session.id, None).await.unwrap();
    let lock = access.allocation_path.join(".writer.lock");
    assert!(!lock.exists());
    assert!(
        Session::open_with_lease(access.node.conversation_id, &path, || access
            .allocation
            .execution_lease())
        .is_err()
    );
    assert!(!lock.exists());
    let rejected = controller
        .recover_session_storage(&session.id)
        .await
        .unwrap_err();
    assert!(
        rejected
            .to_string()
            .contains("Unsupported Session store format 4"),
        "{rejected}"
    );
    let cancel = CancellationToken::new();
    assert!(SessionArchiveProducer::prepare(root.path(), &session.id, &cancel).is_err());
    let index = controller.search_index();
    index.notify_committed(session.id, session.active_conversation_id);
    let report = index
        .run_backfill_pass(&cancel, BackfillBatchConfig::default())
        .unwrap();
    assert!(!report.complete);
    assert_eq!(report.documents_inserted, 0);
    assert_eq!(fs::metadata(parent).unwrap().modified().unwrap(), modified);
    assert!(fs::read(&path).unwrap() == before);
    for name in ["store.sqlite-wal", "store.sqlite-shm"] {
        assert!(!parent.join(name).exists());
    }
}

#[tokio::test]
async fn backfill_isolates_corrupt_session_store_and_indexes_healthy_sessions() {
    let root = TempDir::new().expect("tempdir");
    let controller = SessionController::open(root.path()).expect("open");
    let corrupt = controller
        .create_session(settings(root.path()))
        .await
        .expect("create corrupt")
        .session;
    let healthy = controller
        .create_session(settings(root.path()))
        .await
        .expect("create healthy")
        .session;
    append_to(&controller, &healthy, user_msg("h1", "healthy_beacon")).await;

    let corrupt_db = controller.catalog.lock().await.database_path(&corrupt.id);
    for suffix in ["-wal", "-shm", "-journal"] {
        let mut os = corrupt_db.as_os_str().to_os_string();
        os.push(suffix);
        let _ = fs::remove_file(Path::new(&os));
    }
    fs::write(&corrupt_db, b"not a valid sqlite store").expect("corrupt store");

    let index = controller.search_index();
    index.notify_committed(corrupt.id.clone(), corrupt.active_conversation_id.clone());
    index.notify_committed(healthy.id.clone(), healthy.active_conversation_id.clone());

    let report = index
        .run_backfill_pass(&CancellationToken::new(), BackfillBatchConfig::default())
        .expect("backfill isolates corrupt session");
    assert!(!report.complete);
    assert!(!report.cancelled);
    assert!(report.documents_inserted >= 1);
    assert_eq!(
        index
            .search(sessions_query(vec![healthy.id.clone()], "healthy_beacon"))
            .expect("search healthy")
            .total_unique_messages,
        1
    );
}

#[tokio::test]
async fn unfence_session_clears_cancelled_token_and_guards_new_waiter_epoch() {
    let root = TempDir::new().expect("tempdir");
    let controller = SessionController::open(root.path()).expect("open");
    let session = controller
        .create_session(settings(root.path()))
        .await
        .expect("create")
        .session;
    append_to(&controller, &session, user_msg("u1", "unfence_phoenix")).await;

    let index = controller.search_index();
    let (old_token, old_waiter) = index.acquire_session_cancel_for_test(&session.id);
    assert!(!old_token.is_cancelled());

    index.fence_deleting_session(&session.id);
    assert!(old_token.is_cancelled());

    index.unfence_session(&session.id);
    let (new_token, new_waiter) = index.acquire_session_cancel_for_test(&session.id);
    assert!(
        !new_token.is_cancelled(),
        "new waiter after unfence must receive a fresh uncancelled token"
    );

    drop(old_waiter);
    index.fence_deleting_session(&session.id);
    assert!(
        new_token.is_cancelled(),
        "new waiter entry must still be tracked after old waiter dropped"
    );
    drop(new_waiter);
    index.unfence_session(&session.id);

    let outcome = index
        .catch_up_conversation(
            &session.id,
            &session.active_conversation_id,
            CatchUpBudget::default(),
        )
        .expect("catch up after unfence");
    assert_eq!(outcome.status, CatchUpStatus::Complete);
    assert_eq!(
        index
            .search(sessions_query(vec![session.id], "unfence_phoenix"))
            .expect("search after unfence")
            .total_unique_messages,
        1
    );
}

fn scoped_req(
    query: &str,
    history: rustx_session::history::ConversationHistoryScope,
) -> crate::runtime::recall::ScopedConversationSearchRequest {
    crate::runtime::recall::ScopedConversationSearchRequest {
        query: query.to_owned(),
        policy: QueryPolicy::Strict,
        ranking: RankingMode::StrictBm25,
        history,
        before_ordinal: None,
        retirement_filter: RetirementFilter::AllVisible,
        roles: None,
        include_tools: true,
        since_ms: None,
        until_ms: None,
        exclude_message_ids: Vec::new(),
        offset: 0,
        limit: 10,
        include_month_buckets: false,
        expected_revision: None,
    }
}

fn precheck_req(
    terms: Vec<String>,
    history: rustx_session::history::ConversationHistoryScope,
) -> crate::runtime::recall::PrecheckTermsRequest {
    crate::runtime::recall::PrecheckTermsRequest {
        history,
        before_ordinal: None,
        retirement_filter: RetirementFilter::AllVisible,
        roles: None,
        include_tools: true,
        since_ms: None,
        until_ms: None,
        exclude_message_ids: Vec::new(),
        terms,
        rare_max_messages: 5,
        deadline: None,
    }
}

#[tokio::test]
async fn read_only_coverage_and_precheck_never_create_index() {
    let root = TempDir::new().expect("tempdir");
    let controller = SessionController::open(root.path()).expect("open");
    let s1 = controller
        .create_session(settings(root.path()))
        .await
        .expect("create s1")
        .session;
    append_to(&controller, &s1, user_msg("u1", "s1_only_token")).await;
    let s1_path = controller.catalog.lock().await.database_path(&s1.id);
    let s1_scope = Session::open(s1.active_conversation_id.clone(), &s1_path)
        .expect("open s1")
        .capture_history_scope()
        .expect("capture s1 scope");

    let index = controller.search_index();
    let absent_cov = index
        .is_lineage_covered(&s1.id, &s1_scope)
        .expect("coverage without index");
    assert!(!absent_cov.covered);
    assert!(!absent_cov.any_indexed);
    let absent_precheck = index
        .precheck_terms(
            &ConversationSearchScope {
                session_id: s1.id.clone(),
                history: s1_scope.clone(),
                before_ordinal: None,
                retirement_filter: RetirementFilter::AllVisible,
                roles: None,
                include_tools: true,
                since_ms: None,
                until_ms: None,
                exclude_message_ids: Vec::new(),
            },
            &["s1_only_token".to_owned()],
            5,
            &CancellationToken::new(),
            None,
        )
        .expect("precheck without index");
    assert!(!absent_precheck.any_indexed);
    assert!(!index.index_path().exists());

    let pre_cancelled = CancellationToken::new();
    pre_cancelled.cancel();
    let cancelled_catch_up = index
        .catch_up_lineage_with_cancel(&s1.id, &s1_scope, CatchUpBudget::default(), &pre_cancelled)
        .expect("cancelled catch-up");
    assert_eq!(cancelled_catch_up.status, CatchUpStatus::Cancelled);
}

#[tokio::test]
async fn session_search_backend_binds_session_and_bridges_cancellation() {
    use crate::runtime::recall::{
        ConversationSearchBackend, ConversationSearchBackendError, PrecheckTermMatch,
        SearchCatchUpBudget, SearchCatchUpStatus,
    };
    use rustx_transcript::runtime::cancellation::CancellationSignal;

    let root = TempDir::new().expect("tempdir");
    let controller = SessionController::open(root.path()).expect("open");
    let s1 = controller
        .create_session(settings(root.path()))
        .await
        .expect("create s1")
        .session;
    let s2 = controller
        .create_session(settings(root.path()))
        .await
        .expect("create s2")
        .session;
    append_to(&controller, &s1, user_msg("u1", "s1_only_token")).await;
    append_to(&controller, &s2, user_msg("u2", "s2_only_token")).await;

    let s1_path = controller.catalog.lock().await.database_path(&s1.id);
    let s1_scope = Session::open(s1.active_conversation_id.clone(), &s1_path)
        .expect("open s1")
        .capture_history_scope()
        .expect("capture s1 scope");
    let s2_path = controller.catalog.lock().await.database_path(&s2.id);
    let s2_scope = Session::open(s2.active_conversation_id.clone(), &s2_path)
        .expect("open s2")
        .capture_history_scope()
        .expect("capture s2 scope");

    let index = controller.search_index();
    let s1_backend = super::SessionSearchBackend::new(Arc::clone(&index), s1.id.clone());
    let s2_backend = super::SessionSearchBackend::new(Arc::clone(&index), s2.id.clone());
    let live_signal = CancellationSignal::new();

    assert_eq!(
        s1_backend
            .catch_up_lineage(&s1_scope, SearchCatchUpBudget::default(), &live_signal)
            .expect("catch up s1")
            .status,
        SearchCatchUpStatus::Complete
    );
    assert_eq!(
        s2_backend
            .catch_up_lineage(&s2_scope, SearchCatchUpBudget::default(), &live_signal)
            .expect("catch up s2")
            .status,
        SearchCatchUpStatus::Complete
    );
    assert!(
        index
            .is_lineage_covered(&s1.id, &s1_scope)
            .expect("covered s1")
            .covered
    );

    assert_eq!(
        s1_backend
            .search(scoped_req("s1_only_token", s1_scope.clone()), &live_signal)
            .expect("search s1")
            .total_unique_messages,
        1
    );
    assert_eq!(
        s1_backend
            .search(scoped_req("s2_only_token", s2_scope), &live_signal)
            .expect("search foreign via s1 backend")
            .total_unique_messages,
        0
    );

    let precheck = s1_backend
        .precheck_terms(
            precheck_req(
                vec!["s1_only_token".to_owned(), "s2_only_token".to_owned()],
                s1_scope.clone(),
            ),
            &live_signal,
        )
        .expect("precheck via backend");
    assert!(precheck.any_indexed);
    assert!(matches!(
        precheck.terms.get("s1_only_token"),
        Some(PrecheckTermMatch::Matches {
            message_count: 1,
            ..
        })
    ));
    assert!(matches!(
        precheck.terms.get("s2_only_token"),
        Some(PrecheckTermMatch::Matches {
            message_count: 0,
            ..
        })
    ));

    let cancelled_signal = CancellationSignal::new();
    cancelled_signal.cancel();
    assert_eq!(
        s1_backend.precheck_terms(
            precheck_req(vec!["s1_only_token".to_owned()], s1_scope),
            &cancelled_signal,
        ),
        Err(ConversationSearchBackendError::Cancelled)
    );
}

#[tokio::test]
async fn catch_up_lineage_charges_journal_only_rows_against_max_entries() {
    let root = TempDir::new().expect("tempdir");
    let controller = SessionController::open(root.path()).expect("open");
    let session = controller
        .create_session(settings(root.path()))
        .await
        .expect("create session")
        .session;
    let db_path = controller.catalog.lock().await.database_path(&session.id);
    let store =
        Session::open(session.active_conversation_id.clone(), &db_path).expect("open store");
    store.initialize(&[]).expect("init store");

    for round in 0..10_usize {
        for j in 0..250_usize {
            let attempt = AttemptId::new(format!("att-gap-{round}-{j}"));
            store
                .append_fixture_event(test_envelope(
                    &session.active_conversation_id,
                    &format!("evt-gap-{round}-{j}"),
                    Some(attempt.clone()),
                    RuntimeEvent::AttemptCancelled {
                        attempt_id: attempt,
                        reason: rustx_transcript::runtime::types::CancellationReason::UserRequested,
                    },
                ))
                .expect("append journal gap");
        }
        store
            .append_canonical(&user_msg(
                &format!("msg-round-{round}"),
                &format!("canonical round {round}"),
            ))
            .expect("append canonical");
    }

    let scope = store.capture_history_scope().expect("capture scope");
    assert_eq!(scope.readable_end_entry, 2_510);

    let index = controller.search_index();
    let outcome = index
        .catch_up_lineage(
            &session.id,
            &scope,
            CatchUpBudget {
                max_entries: 256,
                max_bytes: 16 * 1024 * 1024,
                max_duration: Duration::from_secs(5),
            },
        )
        .expect("catch up");
    assert_eq!(outcome.status, CatchUpStatus::BudgetExhausted);
    assert_eq!(outcome.entries_scanned, 256);

    let search_store = SearchIndexStore::open_readonly(index.index_path()).expect("open readonly");
    let cursor = search_store
        .cursor_state(&session.id, &session.active_conversation_id)
        .expect("cursor")
        .expect("cursor present");
    assert_eq!(cursor.examined_through, 256);
    assert!(cursor.examined_through < scope.readable_end_entry);
    assert!(
        !index
            .is_lineage_covered(&session.id, &scope)
            .expect("coverage")
            .covered
    );
}

pub(crate) async fn append_tool_failure(controller: &SessionController, session: &SessionSnapshot) {
    let assistant_id = MessageId::new("owner");
    let tool_call_id = ToolCallId::new("call");
    let tool_id = ToolId::new("tool-bash");
    append_to(
        controller,
        session,
        MessageBlock::Assistant(AssistantMessageBlock {
            id: assistant_id.clone(),
            aborted: false,
            content: vec![
                AssistantContentBlock::Text(TextBlock {
                    text: "running".into(),
                }),
                AssistantContentBlock::ToolCall(ToolCall {
                    id: tool_call_id.clone(),
                    tool_id: tool_id.clone(),
                    name: "bash".into(),
                    arguments: serde_json::json!({"command":"true"}),
                    arguments_error: None,
                }),
            ],
        }),
    )
    .await;
    append_to(
        controller,
        session,
        MessageBlock::Tool(ToolMessageBlock {
            id: MessageId::new("result"),
            occurrence: ToolCallOccurrenceRef::new(assistant_id, ContentBlockIndex::new(1)),
            tool_call_id,
            tool_id,
            result: Arc::new(super::tests::empty_tool_result(
                ToolExecutionStatus::Failed {
                    error: "toolmarker".into(),
                },
            )),
        }),
    )
    .await;
}

#[tokio::test]
async fn background_worker_refreshes_inheritance_when_empty_child_is_published() {
    let root = TempDir::new().unwrap();
    let controller = SessionController::open(root.path()).unwrap();
    let parent = controller
        .create_session(settings(root.path()))
        .await
        .unwrap()
        .session;
    append_to(&controller, &parent, user_msg("u1", "inherited")).await;
    append_to(&controller, &parent, user_msg("u2", "suffix")).await;
    let index = controller.search_index();
    let worker = index.spawn_background_worker(BackfillBatchConfig::default());
    let wait_until_idle = || async {
        tokio::time::timeout(Duration::from_secs(5), async {
            while index.indexing() {
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        })
        .await
        .expect("background indexing did not finish");
    };
    wait_until_idle().await;
    let child = branch_before_position(&controller, &parent, 2).await;
    wait_until_idle().await;
    let visibility = |entry_id| {
        index
            .resolve_source_hit(&parent.id, &parent.active_conversation_id, entry_id)
            .unwrap()
            .unwrap()
            .visibility
    };
    assert!(
        matches!(visibility(1), LineageVisibility::ActiveInherited { active_node_id, .. } if active_node_id == child.active_node)
    );
    assert!(
        matches!(visibility(2), LineageVisibility::InactiveBranch { source_node_id: Some(id), .. } if id == parent.active_node)
    );
    worker.join();
}
