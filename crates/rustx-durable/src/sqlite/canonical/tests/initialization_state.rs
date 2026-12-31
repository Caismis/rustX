use crate::CanonicalStore;
use crate::sqlite::test_support::*;
use crate::sqlite::*;
use crate::{ConversationStoreError, LineageSeed};
use rustx_types::runtime::identity::ConversationId;

pub fn deny_entry_reads(
    context: rusqlite::hooks::AuthContext<'_>,
) -> rusqlite::hooks::Authorization {
    use rusqlite::hooks::{AuthAction, Authorization};
    match context.action {
        AuthAction::Read {
            table_name,
            column_name,
            ..
        } => match (table_name, column_name) {
            ("conversations", "id" | "record") => Authorization::Allow,
            _ => Authorization::Deny,
        },
        _ => Authorization::Allow,
    }
}
#[test]
fn native_initialization_state_distinguishes_fresh_empty_and_inherited_without_entry_reads() {
    let store = store();
    store
        .lock()
        .unwrap()
        .authorizer(Some(deny_entry_reads))
        .unwrap();
    for sql in [
        "SELECT event_json FROM entries WHERE wire_sequence=1",
        "SELECT message_json FROM entries WHERE message_ordinal=1",
    ] {
        let error = store.lock().unwrap().prepare(sql).err().unwrap();
        assert_eq!(
            error.sqlite_error_code(),
            Some(rusqlite::ErrorCode::AuthorizationForStatementDenied),
            "{sql}"
        );
    }
    assert!(!store.is_initialized().unwrap());
    store
        .lock()
        .unwrap()
        .authorizer(None::<fn(rusqlite::hooks::AuthContext<'_>) -> rusqlite::hooks::Authorization>)
        .unwrap();
    store.initialize(&[]).unwrap();
    store
        .lock()
        .unwrap()
        .authorizer(Some(deny_entry_reads))
        .unwrap();
    assert!(
        store.is_initialized().unwrap(),
        "initialized empty is not fresh"
    );
    store
        .lock()
        .unwrap()
        .authorizer(None::<fn(rusqlite::hooks::AuthContext<'_>) -> rusqlite::hooks::Authorization>)
        .unwrap();
    let inherited = crate::sqlite::test_support::store();
    inherited
        .initialize_lineage(&LineageSeed::history(vec![user_message(
            "inherited-init",
            &"水".repeat(100_000),
        )]))
        .unwrap();
    inherited
        .lock()
        .unwrap()
        .authorizer(Some(deny_entry_reads))
        .unwrap();
    assert!(inherited.is_initialized().unwrap());
}
#[test]
fn native_initialization_state_reopens_the_same_committed_bootstrap_identity() {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("bootstrap.sqlite");
    let conversation = ConversationId::new("conv_012a15b6-1fab-7b45-a849-f22b681fd8ab");
    let messages = vec![user_message(
        "native-bootstrap-original",
        "inherited original",
    )];
    {
        let store = SqliteConversationStore::open(conversation.clone(), &path).unwrap();
        assert!(!store.is_initialized().unwrap());
        store
            .initialize_lineage(&LineageSeed::history(messages.clone()))
            .unwrap();
        assert!(store.is_initialized().unwrap());
    }
    let reopened = SqliteConversationStore::open(conversation, &path).unwrap();
    reopened
        .lock()
        .unwrap()
        .authorizer(Some(deny_entry_reads))
        .unwrap();
    assert!(reopened.is_initialized().unwrap());
    reopened
        .lock()
        .unwrap()
        .authorizer(None::<fn(rusqlite::hooks::AuthContext<'_>) -> rusqlite::hooks::Authorization>)
        .unwrap();
    assert_eq!(reopened.load_bootstrap_history().unwrap(), messages);
}
#[test]
fn native_initialization_state_refuses_mismatched_or_malformed_marker_identity_pairs() {
    for (initialized, mutation) in [
        (
            true,
            "UPDATE conversations SET record=json_remove(record,'$.seed') WHERE rowid=1",
        ),
        (
            true,
            "UPDATE conversations SET record=json_set(record,'$.initialized',0) WHERE rowid=1",
        ),
        (
            false,
            "UPDATE conversations SET record=json_set(record,'$.initialized',1) WHERE rowid=1",
        ),
        (
            true,
            "UPDATE conversations SET record=json_set(record,'$.initialized',2) WHERE rowid=1",
        ),
        (
            true,
            "UPDATE conversations SET record=json_set(record,'$.initialized','invalid') WHERE rowid=1",
        ),
    ] {
        let store = store();
        if initialized {
            store.initialize(&[]).unwrap();
        }
        store
            .lock()
            .unwrap()
            .execute_batch("PRAGMA ignore_check_constraints=ON")
            .unwrap();
        store.lock().unwrap().execute_batch(mutation).unwrap();
        store
            .lock()
            .unwrap()
            .execute_batch("PRAGMA ignore_check_constraints=OFF")
            .unwrap();
        assert!(
            matches!(
                store.is_initialized(),
                Err(ConversationStoreError::Storage(_))
            ),
            "{mutation}"
        );
    }
}

#[test]
fn session_bootstrap_validates_the_committed_prefix_and_excludes_parent_growth() {
    use crate::ProjectionStore;
    use rustx_conversation::SurfaceRevision;

    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("bootstrap.sqlite");
    let root = SqliteConversationStore::open(ConversationId::generate(), &path).unwrap();
    let messages = [
        user_message("one", "original"),
        user_message("two", "second"),
    ];
    root.initialize(&messages).unwrap();
    root.initialize_session().unwrap();
    let cut = root.read_lineage_cut(SurfaceRevision::new(2)).unwrap();
    let child = ConversationId::generate();
    SqliteConversationStore::create_fork(&path, &child, &cut, 2).unwrap();
    root.append_canonical(&user_message("third", "parent only"))
        .unwrap();
    let fork = SqliteConversationStore::open(child, &path).unwrap();
    fork.initialize_session().unwrap();
    fork.initialize(&messages).unwrap();
    assert_eq!(fork.load_bootstrap_history().unwrap(), messages);
    assert!(matches!(
        fork.initialize(&[messages[1].clone(), messages[0].clone()]),
        Err(ConversationStoreError::InitialHistoryMismatch)
    ));
    root.lock().unwrap().execute_batch(
        "UPDATE entries SET record=json_set(record,'$.message.role','invalid') WHERE message_ordinal=3"
    ).unwrap();
    root.initialize_session().unwrap();
    fork.initialize_session().unwrap();
    root.lock().unwrap().execute_batch(
        "UPDATE entries SET record=json_set(record,'$.message.role','invalid') WHERE message_ordinal=1"
    ).unwrap();
    assert!(fork.initialize_session().is_err());
    assert!(root.initialize_session().is_err());
}

#[test]
fn session_bootstrap_distinguishes_fresh_from_changed_seed() {
    let fresh = store();
    fresh.initialize_session().unwrap();
    assert!(fresh.is_initialized().unwrap());
    fresh.initialize_session().unwrap();

    let inherited = store();
    inherited
        .initialize(&[user_message("one", "original")])
        .unwrap();
    inherited.lock().unwrap().execute_batch(
        "UPDATE entries SET record=replace(record,'original','modified') WHERE message_ordinal=1"
    ).unwrap();
    assert!(matches!(
        inherited.initialize_session(),
        Err(ConversationStoreError::InitialHistoryMismatch)
    ));
}

#[test]
fn a_copied_child_report_survives_native_bootstrap() {
    use rustx_types::message::types::UserSource;
    use rustx_types::runtime::identity::{AgentId, ArtifactId, AttemptId, MessageId};
    use rustx_types::runtime::subagent::{ChildReport, ChildReportSource, ReportArchive};
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("session.sqlite");
    let id = ConversationId::generate();
    let mut child = user_message("child", "report");
    let MessageBlock::User(user) = &mut child else {
        unreachable!()
    };
    user.source = UserSource::Agent {
        agent_id: AgentId::new("agent_1"),
    };
    let report = ChildReport {
        source: ChildReportSource::new(
            AttemptId::new("attempt"),
            MessageId::new("assistant"),
            "report",
        ),
        archive: Some(ReportArchive {
            artifact_id: ArtifactId::new("artifact_1"),
            client_path: None,
            reader: rustx_types::capabilities::selection::SourceExposure::Disabled,
        }),
    };
    let seed = LineageSeed::history(vec![child, user_message("human", "continue")])
        .with_child_reports(&[(1, report)].into())
        .unwrap();
    SqliteConversationStore::open(id.clone(), &path)
        .unwrap()
        .initialize_lineage(&seed)
        .unwrap();
    let store = SqliteConversationStore::open(id, &path).unwrap();
    store.initialize(seed.canonical()).unwrap();
    store.initialize_session().unwrap();
    store.initialize_lineage(&seed).unwrap();
    store.lock().unwrap().execute_batch(
        "UPDATE entries SET record=json_set(record,'$.child_report',(SELECT record->'$.child_report' FROM entries WHERE message_ordinal=1)) WHERE message_ordinal=2",
    ).unwrap();
    assert!(store.initialize(seed.canonical()).is_err());
}
#[test]
fn fork_bootstrap_rejects_duplicate_positions_across_ancestors() {
    use crate::ProjectionStore;
    use rustx_conversation::SurfaceRevision;
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("ancestor.sqlite");
    let root = SqliteConversationStore::open(ConversationId::generate(), &path).unwrap();
    root.initialize(&[user_message("root", "first")]).unwrap();
    let fork_at = |store: &SqliteConversationStore, n| {
        let cut = store.read_lineage_cut(SurfaceRevision::new(n)).unwrap();
        let child = ConversationId::generate();
        SqliteConversationStore::create_fork(&path, &child, &cut, n).unwrap();
        SqliteConversationStore::open(child, &path).unwrap()
    };
    let fork = fork_at(&root, 1);
    fork.append_canonical(&user_message("local", "second"))
        .unwrap();
    let leaf = fork_at(&fork, 2);
    leaf.initialize_session().unwrap();
    fork.lock().unwrap().execute_batch(
        "UPDATE entries SET record=json_set(record,'$.message_ordinal',1,'$.surface_revision',1) WHERE message_id='local'"
    ).unwrap();
    assert!(leaf.initialize_session().is_err());
}

#[test]
fn copied_history_keeps_pending_message_ownership() {
    use crate::InboxStore;
    let store = store();
    let pending = store.accept_inbound(draft("queued")).unwrap();
    let conflict = user_message(pending.message_id.as_str(), "same identity");
    assert!(matches!(
        store.initialize(&[user_message("first", "first"), conflict]),
        Err(ConversationStoreError::DuplicateMessageId(id)) if id == pending.message_id
    ));
    assert!(!store.is_initialized().unwrap());
    store.initialize(&[user_message("other", "kept")]).unwrap();
    assert_eq!(
        store.load_pending().unwrap()[0].message_id,
        pending.message_id
    );
}

#[test]
fn user_boundaries_reject_a_missing_final_ordinal_even_outside_the_page() {
    use rustx_conversation::SurfaceRevision;

    let root = store();
    root.initialize(&[user_message("first", "one"), user_message("last", "two")])
        .unwrap();
    let through = SurfaceRevision::new(2);
    assert_eq!(root.load_user_message_boundaries(through).unwrap().len(), 2);
    root.lock().unwrap().execute_batch(
        "UPDATE entries SET record=json_remove(record,'$.message_ordinal') WHERE message_ordinal=2"
    ).unwrap();
    assert!(matches!(
        root.load_user_message_boundaries_page(through, 0, 1),
        Err(ConversationStoreError::InvalidReference(_))
    ));
    assert!(matches!(
        root.load_user_message_boundaries(through),
        Err(ConversationStoreError::InvalidReference(_))
    ));
}

#[test]
fn fork_bootstrap_rejects_a_changed_complete_seed() {
    use crate::ProjectionStore;
    use rustx_conversation::SurfaceRevision;

    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("ancestor.sqlite");
    let root = SqliteConversationStore::open(ConversationId::generate(), &path).unwrap();
    root.initialize(&[user_message("first", "original")])
        .unwrap();
    let child = ConversationId::generate();
    let cut = root.read_lineage_cut(SurfaceRevision::new(1)).unwrap();
    SqliteConversationStore::create_fork(&path, &child, &cut, 1).unwrap();
    root.lock().unwrap().execute_batch(
        "UPDATE entries SET record=replace(record,'original','replaced') WHERE message_ordinal=1"
    ).unwrap();
    let leaf = SqliteConversationStore::open(child, &path).unwrap();
    for store in [root, leaf] {
        assert!(matches!(
            store.initialize_session(),
            Err(ConversationStoreError::InitialHistoryMismatch)
        ));
    }
}

#[test]
fn a_fork_cut_inside_the_seed_excludes_replaced_rows_after_its_boundary() {
    use crate::ProjectionStore;
    use rustx_conversation::SurfaceRevision;

    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("prefix.sqlite");
    let root = SqliteConversationStore::open(ConversationId::generate(), &path).unwrap();
    let first = user_message("first", "retained");
    root.initialize(&[first.clone(), user_message("second", "omitted")])
        .unwrap();
    let child = ConversationId::generate();
    let cut = root.read_lineage_cut(SurfaceRevision::new(1)).unwrap();
    SqliteConversationStore::create_fork(&path, &child, &cut, 1).unwrap();
    let middle = SqliteConversationStore::open(child, &path).unwrap();
    let next = user_message("replacement", "child only");
    middle.append_canonical(&next).unwrap();
    let leaf_id = ConversationId::generate();
    let cut = middle.read_lineage_cut(SurfaceRevision::new(2)).unwrap();
    SqliteConversationStore::create_fork(&path, &leaf_id, &cut, 2).unwrap();
    root.lock()
        .unwrap()
        .execute_batch(
            "UPDATE entries SET record=replace(record,'omitted','changed') WHERE message_ordinal=2",
        )
        .unwrap();
    let leaf = SqliteConversationStore::open(leaf_id, &path).unwrap();
    leaf.initialize_session().unwrap();
    leaf.initialize(&[first, next]).unwrap();
    assert!(matches!(
        root.initialize_session(),
        Err(ConversationStoreError::InitialHistoryMismatch)
    ));
}
