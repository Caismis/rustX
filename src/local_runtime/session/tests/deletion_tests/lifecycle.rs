use super::*;
use crate::durable::{CanonicalStore, JournalStore};
use crate::local_runtime::session::LineageSeed;
use crate::local_runtime::session::deletion::*;
use crate::runtime::local_storage::{ConversationAccess, ProductController, ProductRoot};
use std::io::{BufRead, BufReader};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::Arc;

fn fixture() -> (TempDir, SessionCatalog, SessionDeletePreview) {
    let (dir, mut catalog, _) = open_catalog();
    let target = catalog.snapshot(&first_session(&catalog)).unwrap();
    let store = store_for(&catalog, &target.id, &target.active_conversation_id);
    let child_id = child(dir.path(), &store, 1, false);
    let socket =
        crate::runtime::subagent::child_conversation_inspection_socket_path(dir.path(), &child_id);
    drop(std::os::unix::net::UnixListener::bind(socket).unwrap());
    drop(store);
    let next = catalog.prepare_session(&state(), &[]).unwrap();
    catalog
        .publish_session(&next, SessionNodeOrigin::New)
        .unwrap();
    let SessionDeleteResult::Preview { preview } = catalog.delete_preview(&target.id) else {
        panic!("preview");
    };
    (dir, catalog, preview)
}

fn residue(root: &Path, preview: &SessionDeletePreview) -> Vec<PathBuf> {
    preview
        .scopes
        .iter()
        .map(|s| match s {
            DeletionScope::Node {
                conversation_id, ..
            }
            | DeletionScope::Child {
                conversation_id, ..
            } => root
                .join("sessions")
                .join(preview.session_id.as_str())
                .join("conversations")
                .join(conversation_id.as_str()),
        })
        .collect()
}

#[test]
fn deletion_preview_releases_guards_execute_reacquires_and_rejects_stale() {
    let (dir, mut catalog, preview) = fixture();
    let root = ProductRoot::existing(dir.path()).unwrap();
    let paths = residue(root.root(), &preview);
    let access = ConversationAccess::existing(&root, &paths[0]).unwrap();
    assert!(matches!(
        catalog
            .commit_delete(&preview.session_id, &preview.target_revision)
            .unwrap(),
        Err(SessionDeleteResult::Blocked {
            reason: DeletionBlocker::ResourceConflict,
            ..
        })
    ));
    drop(access);
    let original = catalog.document.sessions[&preview.session_id].clone();
    let node = original.nodes.values().next().unwrap();
    let store = store_for(&catalog, &preview.session_id, &node.conversation_id);
    child(dir.path(), &store, 2, false);
    drop(store);
    assert!(matches!(
        catalog
            .commit_delete(&preview.session_id, &preview.target_revision)
            .unwrap(),
        Err(SessionDeleteResult::Stale { .. })
    ));
    assert!(paths.iter().all(|p| p.exists()));
    let current = catalog.snapshot(&first_session(&catalog)).unwrap().id;
    assert!(matches!(
        catalog.delete_preview(&current),
        SessionDeleteResult::Preview { .. }
    ));
}

#[test]
fn deletion_before_visibility_preserves_every_source_and_live_authority() {
    let (dir, mut catalog, preview) = fixture();
    let before = fs::read(&catalog.path).unwrap();
    catalog.arm_write_fault_before_rename();
    assert!(matches!(
        catalog.commit_delete(&preview.session_id, &preview.target_revision),
        Err(SessionError::CatalogCommit {
            error: CatalogCommitError::NotCommitted { .. }
        })
    ));
    assert_eq!(before, fs::read(&catalog.path).unwrap());
    assert!(
        residue(dir.path(), &preview)
            .iter()
            .all(|p| p.join("conversation.sqlite").exists())
    );
    assert!(catalog.snapshot(&preview.session_id).is_ok());
    assert!(catalog.document.deletions.is_empty());
}

#[test]
fn deletion_uncertain_visibility_never_cleans_and_recovery_confirms_same_record() {
    let (dir, mut catalog, preview) = fixture();
    catalog.arm_write_fault_after_rename();
    let Err(SessionDeleteResult::CommittedDurabilityUncertain { .. }) = catalog
        .commit_delete(&preview.session_id, &preview.target_revision)
        .unwrap()
    else {
        panic!("uncertain outcome");
    };
    assert!(residue(dir.path(), &preview).iter().all(|p| p.exists()));
    assert!(catalog.snapshot(&preview.session_id).is_err());
    let record = catalog.document.deletions[&preview.session_id].clone();
    drop(catalog);
    let mut catalog = reopen_catalog(dir.path());
    assert_eq!(catalog.document.deletions[&preview.session_id], record);
    // A failed recovery publication cannot confer cleanup authority either.
    catalog.arm_write_fault_before_rename();
    assert!(matches!(
        catalog.recover_delete(&preview.session_id),
        Err(SessionDeleteResult::CommittedDurabilityUncertain { .. })
    ));
    assert!(residue(dir.path(), &preview).iter().all(|p| p.exists()));
    assert!(matches!(
        catalog.recover_deletions().as_slice(),
        [SessionDeleteResult::Deleted { .. }]
    ));
    assert_eq!(
        catalog.recover_deletions(),
        [] as [crate::local_runtime::session::deletion::SessionDeleteResult; 0]
    );
    assert_completed_absent(dir.path(), &preview.session_id);
}

#[test]
fn session_deletion_reclaims_committed_image_without_a_published_reference() {
    use crate::tools::artifacts::ArtifactStore;

    let (dir, mut catalog, preview) = fixture();
    let root = ProductRoot::existing(dir.path()).unwrap();
    let path = residue(root.root(), &preview)[0].clone();
    let conversation_id = match &preview.scopes[0] {
        DeletionScope::Node {
            conversation_id, ..
        }
        | DeletionScope::Child {
            conversation_id, ..
        } => conversation_id.clone(),
    };
    let access = Arc::new(ConversationAccess::existing(&root, &path).unwrap());
    let store = ArtifactStore::new(conversation_id.clone(), &path)
        .unwrap()
        .with_lifecycle(Some(access));
    let mut bytes = Vec::new();
    {
        let encoder = png::Encoder::new(&mut bytes, 1, 1);
        encoder
            .write_header()
            .unwrap()
            .write_image_data(&[128])
            .unwrap();
    }
    // Exactly the residue left when read_image observes cancellation after
    // put_bounded commits but before publishing its ImageReference.
    let id = store.put_bounded(&bytes).unwrap();
    assert_eq!(store.read_bounded(&id).unwrap(), bytes);
    assert!(
        matches!(
            catalog
                .commit_delete(&preview.session_id, &preview.target_revision)
                .unwrap(),
            Err(SessionDeleteResult::Blocked {
                reason: DeletionBlocker::ResourceConflict,
                ..
            })
        ),
        "the live artifact owner prevents deletion"
    );
    drop(store);
    let reopened = ArtifactStore::new(conversation_id, &path).unwrap();
    assert_eq!(reopened.read_bounded(&id).unwrap(), bytes);
    assert_eq!(reopened.create_artifact().unwrap().as_str(), "artifact_2");
    drop(reopened);
    let work = catalog
        .commit_delete(&preview.session_id, &preview.target_revision)
        .unwrap()
        .unwrap();
    let cleaned = work.run();
    assert!(matches!(
        catalog.finish_delete(&work.record, cleaned),
        SessionDeleteResult::Deleted { .. }
    ));
    assert!(
        !path.exists(),
        "the session owner reclaims both bytes and reservations"
    );
    assert_eq!(
        catalog.recover_deletions(),
        [] as [crate::local_runtime::session::deletion::SessionDeleteResult; 0]
    );
}

#[test]
fn deletion_cleanup_owns_frozen_plan_without_root_guard_and_identity_is_absorbing() {
    let (dir, mut catalog, preview) = fixture();
    let root = ProductRoot::existing(dir.path()).unwrap();
    let paths = residue(dir.path(), &preview);
    let work = catalog
        .commit_delete(&preview.session_id, &preview.target_revision)
        .unwrap()
        .unwrap();
    assert_eq!(
        catalog.document.deletions.get(&preview.session_id),
        Some(&work.record)
    );
    assert!(matches!(
        catalog
            .commit_delete(&preview.session_id, "ignored")
            .unwrap(),
        Err(SessionDeleteResult::CommittedCleanupPending { .. })
    ));
    assert!(catalog.snapshot(&preview.session_id).is_err());
    for path in &paths {
        assert!(ConversationAccess::existing(&root, path).is_err());
    }
    // A conflicting root snapshot can be acquired AND held for the entire
    // recursive cleanup. This proves no cleanup operation needs a global guard.
    let freeze = root.freeze_ownership().unwrap();
    let cleaned = work.run();
    assert!(cleaned.is_ok());
    drop(freeze);
    assert!(matches!(
        catalog.finish_delete(&work.record, cleaned),
        SessionDeleteResult::Deleted { .. }
    ));
    assert!(paths.iter().all(|p| !p.exists()));
    for scope in &preview.scopes {
        if let DeletionScope::Child {
            conversation_id, ..
        } = scope
        {
            assert!(
                !crate::runtime::subagent::child_conversation_inspection_socket_path(
                    dir.path(),
                    conversation_id
                )
                .exists()
            );
        }
    }
    assert!(work.run().is_ok());
    assert_eq!(
        catalog.recover_deletions(),
        [] as [crate::local_runtime::session::deletion::SessionDeleteResult; 0]
    );
    let DeletionScope::Node {
        node_id,
        conversation_id,
    } = preview
        .scopes
        .iter()
        .find(|s| matches!(s, DeletionScope::Node { .. }))
        .unwrap()
    else {
        unreachable!()
    };
    assert!(
        catalog
            .prepare_session_with_ids(
                &state(),
                preview.session_id.clone(),
                node_id.clone(),
                conversation_id.clone(),
                &LineageSeed::history(vec![]),
                None,
            )
            .is_err()
    );
    assert!(paths.iter().all(|p| !p.exists()));
    assert!(
        catalog
            .snapshot(
                &catalog
                    .document
                    .sessions
                    .values()
                    .max_by_key(|session| session.ordinal)
                    .unwrap()
                    .id
                    .clone()
            )
            .is_ok()
    );
}

#[test]
fn deletion_cleanup_failure_and_final_publication_faults_remain_retryable() {
    let (dir, mut catalog, preview) = fixture();
    let work = catalog
        .commit_delete(&preview.session_id, &preview.target_revision)
        .unwrap()
        .unwrap();
    let failed = catalog.finish_delete(
        &work.record,
        Err(std::io::Error::other("injected cleanup failure")),
    );
    assert!(matches!(
        failed,
        SessionDeleteResult::CommittedCleanupPending { .. }
    ));
    assert!(residue(dir.path(), &preview).iter().all(|p| p.exists()));
    assert_eq!(
        reopen_catalog(dir.path()).document.deletions[&preview.session_id],
        work.record
    );
    let result = work.run();
    catalog.arm_write_fault_before_rename();
    assert!(matches!(
        catalog.finish_delete(&work.record, result),
        SessionDeleteResult::CommittedCleanupPending { .. }
    ));
    assert_eq!(
        reopen_catalog(dir.path()).document.deletions[&preview.session_id],
        work.record
    );
    let work = catalog.recover_delete(&preview.session_id).unwrap();
    let result = work.run();
    catalog.arm_write_fault_after_rename();
    assert!(matches!(
        catalog.finish_delete(&work.record, result),
        SessionDeleteResult::CommittedDurabilityUncertain { .. }
    ));
    assert_completed_absent(dir.path(), &preview.session_id);
    let mut reopened = reopen_catalog(dir.path());
    assert!(matches!(
        reopened.recover_delete(&preview.session_id),
        Err(SessionDeleteResult::NotFound { .. })
    ));
}

#[test]
#[ignore = "fixture subprocess, invoked by its parent test"]
fn deletion_process_child() {
    let root =
        std::env::var_os("RUSTX_255_ROOT").expect("fixture parent must provide its environment");
    let controller = Arc::new(ProductController::acquire(Path::new(&root)).unwrap());
    let mut catalog = reopen_catalog(controller.root());
    catalog.retain_lifecycle(controller);
    let id = first_session(&catalog);
    let SessionDeleteResult::Preview { preview } = catalog.delete_preview(&id) else {
        panic!("preview");
    };
    let work = catalog
        .commit_delete(&id, &preview.target_revision)
        .unwrap()
        .unwrap();
    let result = work.run();
    catalog.finish_delete(&work.record, result);
}

#[test]
fn deletion_process_death_after_commit_and_mid_cleanup_converges_without_discovery() {
    for boundary in ["logical_commit", "cleanup_item"] {
        let (dir, catalog, preview) = fixture();
        drop(catalog);
        let mut process = Command::new(std::env::current_exe().unwrap())
            .args([
                "--exact",
                "local_runtime::session::tests::deletion_tests::lifecycle::deletion_process_child",
                "--ignored",
                "--nocapture",
                "--format=terse",
            ])
            .env("RUSTX_255_ROOT", dir.path())
            .env("RUSTX_255_GATE", boundary)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()
            .unwrap();
        let mut output = BufReader::new(process.stdout.take().unwrap());
        loop {
            let mut line = String::new();
            assert_ne!(
                output.read_line(&mut line).unwrap(),
                0,
                "child exited before boundary"
            );
            if line.trim() == format!("DELETE_GATE:{boundary}") {
                break;
            }
        }
        process.kill().unwrap();
        process.wait().unwrap();
        let mut catalog = reopen_catalog(dir.path());
        assert!(catalog.snapshot(&preview.session_id).is_err());
        assert_eq!(
            catalog.document.deletions[&preview.session_id].scopes,
            preview.scopes
        );
        let paths = residue(dir.path(), &preview);
        assert_eq!(
            paths.iter().filter(|p| p.exists()).count(),
            if boundary == "logical_commit" { 2 } else { 1 }
        );
        // Corrupt unrelated live storage: ownership discovery now fails. The
        // frozen cleanup must still complete without opening any live store.
        let active = catalog
            .snapshot(
                &catalog
                    .document
                    .sessions
                    .values()
                    .max_by_key(|session| session.ordinal)
                    .unwrap()
                    .id
                    .clone(),
            )
            .unwrap();
        fs::write(
            catalog.database_path(&active.id, &active.active_conversation_id),
            b"not sqlite",
        )
        .unwrap();
        assert!(matches!(
            catalog.recover_deletions().as_slice(),
            [SessionDeleteResult::Deleted { .. }]
        ));
        assert!(paths.iter().all(|p| !p.exists()));
        assert_eq!(
            catalog.recover_deletions(),
            [] as [crate::local_runtime::session::deletion::SessionDeleteResult; 0]
        );
        assert_eq!(
            reopen_catalog(dir.path()).recover_deletions(),
            [] as [crate::local_runtime::session::deletion::SessionDeleteResult; 0]
        );
        assert_completed_absent(dir.path(), &preview.session_id);
    }
}

#[tokio::test]
async fn deletion_recursive_worker_releases_controller_catalog_and_never_finishes_early() {
    let (_dir, mut catalog, preview) = fixture();
    let mut work = catalog
        .commit_delete(&preview.session_id, &preview.target_revision)
        .unwrap()
        .unwrap();
    let gate = std::sync::Arc::new(crate::runtime::conversation_runtime::Gate::default());
    let release = gate.arm_scoped();
    work.cleanup_gate = Some(gate.clone());
    let controller = crate::local_runtime::session_controller::SessionController::new(catalog);
    let worker = controller.clone();
    let task = tokio::spawn(async move { worker.clean_deletion(work).await });
    tokio::task::spawn_blocking(move || gate.wait_entered())
        .await
        .unwrap();
    assert!(!task.is_finished());
    assert!(controller.catalog.try_lock().is_ok());
    drop(release);
    assert!(matches!(
        task.await.unwrap(),
        crate::local_runtime::session::deletion::SessionDeleteResult::Deleted { .. }
    ));
}

#[test]
#[allow(clippy::too_many_lines)] // One source/cascade/survivor end-to-end contract.
fn deletion_tree_and_children_cascade_but_fork_clone_and_external_resources_survive() {
    let (dir, mut catalog, _) = open_catalog();
    let (conversation, session, node) = append_history(&catalog, &source_history());
    let store = store_for(&catalog, &session, &conversation);
    let revision = store.load_head().unwrap().revision;
    let source = lineage_at(&store, &conversation, revision);
    child(dir.path(), &store, 1, false);
    let (tree, _) = catalog
        .prepare_tree_node(
            &session,
            &state(),
            &source,
            &MessageId::new("source-user-a"),
            crate::local_runtime::session::LineageSide::Before,
        )
        .unwrap();
    catalog
        .publish_node(&session, &tree, node.clone(), SessionNodeOrigin::New)
        .unwrap();
    let clone = catalog.prepare_clone_session(&state(), &source).unwrap();
    catalog
        .publish_session(
            &clone,
            SessionNodeOrigin::Clone {
                source_session: session.clone(),
                source_node: node.clone(),
                source_surface_revision: revision,
            },
        )
        .unwrap();
    let (fork, _) = catalog
        .prepare_fork_session(
            &state(),
            &source,
            &MessageId::new("source-user-a"),
            crate::local_runtime::session::LineageSide::Before,
        )
        .unwrap();
    catalog
        .publish_session(
            &fork,
            SessionNodeOrigin::Fork {
                source_journal_through: 0,
                source_session: session.clone(),
                source_node: node,
                source_surface_revision: revision,
                source_message: MessageId::new("source-user-a"),
                source_locator: fixture_source_locator(&store, "source-user-a"),
                side: crate::local_runtime::session::LineageSide::Before,
                source_retained: crate::local_runtime::session::tests::fixture_source_position(
                    &store,
                    "source-user-a",
                ) - 1,
            },
        )
        .unwrap();
    drop(store);
    let mut survivors = Vec::new();
    for prepared in [&clone, &fork] {
        let store = store_for(&catalog, &prepared.session_id, &prepared.conversation_id);
        survivors.push(store.load_head().unwrap());
    }
    for class in [
        "environments",
        "cache",
        "config",
        "credentials",
        "external-project",
    ] {
        fs::create_dir_all(dir.path().join(class)).unwrap();
        fs::write(dir.path().join(class).join("keep"), b"preserve").unwrap();
    }
    let SessionDeleteResult::Preview { preview } = catalog.delete_preview(&session) else {
        panic!("preview");
    };
    assert_eq!(preview.scopes.len(), 3);
    let work = catalog
        .commit_delete(&session, &preview.target_revision)
        .unwrap()
        .unwrap();
    let result = work.run();
    assert!(matches!(
        catalog.finish_delete(&work.record, result),
        SessionDeleteResult::Deleted { .. }
    ));
    for (prepared, before) in [&clone, &fork].into_iter().zip(survivors) {
        catalog
            .set_current_node(&prepared.session_id, None)
            .unwrap();
        let store = store_for(&catalog, &prepared.session_id, &prepared.conversation_id);
        assert_eq!(store.load_head().unwrap(), before);
        let message = UserMessageBlock {
            id: MessageId::new(format!("later-user-{}", prepared.session_id)),
            content: vec![text("work after source deletion")],
            source: UserSource::Human,
            kind: InboundKind::Message,
            timestamp: None,
        };
        store
            .append_canonical(&MessageBlock::User(message.clone()))
            .unwrap();
        assert!(
            store
                .load_canonical()
                .unwrap()
                .contains(&MessageBlock::User(message))
        );
        let head = store.load_head().unwrap();
        let lineage = lineage_at(&store, &prepared.conversation_id, head.revision);
        let later = catalog.prepare_clone_session(&state(), &lineage).unwrap();
        catalog
            .publish_session(&later, SessionNodeOrigin::New)
            .unwrap();
    }
    for class in [
        "environments",
        "cache",
        "config",
        "credentials",
        "external-project",
    ] {
        assert_eq!(
            fs::read(dir.path().join(class).join("keep")).unwrap(),
            b"preserve"
        );
    }
}

#[test]
fn deletion_stale_catalog_cannot_resurrect_committed_identity() {
    let (dir, mut catalog, preview) = fixture();
    let mut stale = catalog.clone();
    let work = catalog
        .commit_delete(&preview.session_id, &preview.target_revision)
        .unwrap()
        .unwrap();
    assert!(stale.rename(&preview.session_id, "resurrect").is_err());
    assert!(
        reopen_catalog(dir.path())
            .snapshot(&preview.session_id)
            .is_err()
    );
    let result = work.run();
    assert!(matches!(
        catalog.finish_delete(&work.record, result),
        SessionDeleteResult::Deleted { .. }
    ));
    assert!(
        stale
            .rename(&preview.session_id, "resurrect after removal")
            .is_err()
    );
    assert_completed_absent(dir.path(), &preview.session_id);
}

#[test]
fn deletion_cleanup_path_failure_preserves_external_data_and_retries_same_work() {
    let (dir, mut catalog, preview) = fixture();
    let work = catalog
        .commit_delete(&preview.session_id, &preview.target_revision)
        .unwrap()
        .unwrap();
    let path = residue(dir.path(), &preview).remove(0);
    let saved = path.with_extension("saved");
    fs::rename(&path, &saved).unwrap();
    let external = tempfile::tempdir().unwrap();
    fs::write(external.path().join("keep"), b"safe").unwrap();
    std::os::unix::fs::symlink(external.path(), &path).unwrap();
    let result = work.run();
    assert!(result.is_err());
    assert!(matches!(
        catalog.finish_delete(&work.record, result),
        SessionDeleteResult::CommittedCleanupPending { .. }
    ));
    // The bad deletion residue must not prevent access to the active Session.
    let active = catalog
        .snapshot(
            &catalog
                .document
                .sessions
                .values()
                .max_by_key(|session| session.ordinal)
                .unwrap()
                .id
                .clone(),
        )
        .unwrap();
    let active_path = catalog.database_path(&active.id, &active.active_conversation_id);
    let root = ProductRoot::existing(dir.path()).unwrap();
    assert!(ConversationAccess::existing(&root, active_path.parent().unwrap()).is_ok());
    assert_eq!(fs::read(external.path().join("keep")).unwrap(), b"safe");
    fs::remove_file(&path).unwrap();
    fs::rename(saved, path).unwrap();
    assert!(matches!(
        catalog.recover_deletions().as_slice(),
        [SessionDeleteResult::Deleted { .. }]
    ));
}

/// B12: Session deletion removes only the Session-private allocations it owns.
/// A settled durable Agent adds no workspace blocker, a child admitted after
/// the preview is a stale revision, and the shared Session workspace and the
/// Agent's file effects in it survive the completed deletion.
#[test]
fn deletion_never_removes_the_shared_session_workspace() {
    let (dir, mut catalog, preview) = fixture();
    let workspace = dir.path().join("external-project");
    fs::create_dir_all(&workspace).unwrap();
    fs::write(workspace.join("user-work.txt"), b"preserve").unwrap();
    let node = catalog.document.sessions[&preview.session_id]
        .nodes
        .values()
        .next()
        .unwrap();
    let store = store_for(&catalog, &preview.session_id, &node.conversation_id);
    child(dir.path(), &store, 2, true);
    drop(store);
    assert!(matches!(
        catalog
            .commit_delete(&preview.session_id, &preview.target_revision)
            .unwrap(),
        Err(SessionDeleteResult::Stale { .. })
    ));
    assert!(catalog.document.deletions.is_empty());
    let SessionDeleteResult::Preview { preview: current } =
        catalog.delete_preview(&preview.session_id)
    else {
        panic!("a settled shared-workspace Agent adds no deletion blocker");
    };
    let work = catalog
        .commit_delete(&current.session_id, &current.target_revision)
        .unwrap()
        .unwrap();
    let result = work.run();
    assert!(matches!(
        catalog.finish_delete(&work.record, result),
        SessionDeleteResult::Deleted { .. }
    ));
    assert_eq!(
        fs::read(workspace.join("user-work.txt")).unwrap(),
        b"preserve"
    );
}

#[test]
fn deletion_preview_blockers_are_typed() {
    let (_dir, catalog, preview) = fixture();
    let node = catalog.document.sessions[&preview.session_id]
        .nodes
        .values()
        .next()
        .unwrap();
    fs::write(
        catalog.database_path(&preview.session_id, &node.conversation_id),
        b"corrupt",
    )
    .unwrap();
    assert!(matches!(
        catalog.delete_preview(&preview.session_id),
        SessionDeleteResult::Blocked {
            reason: DeletionBlocker::InvalidOwnership { .. },
            ..
        }
    ));
    assert!(matches!(
        catalog.delete_preview(&SessionId::new("ses_b23a6a84-39c0-7de5-8158-93e7c90c1e32")),
        SessionDeleteResult::NotFound { .. }
    ));
}

#[test]
fn deletion_retired_native_domains_reject_stale_allocation_access() {
    let (dir, mut catalog, preview) = fixture();
    let work = catalog
        .commit_delete(&preview.session_id, &preview.target_revision)
        .unwrap()
        .unwrap();
    let result = work.run();
    assert!(matches!(
        catalog.finish_delete(&work.record, result),
        SessionDeleteResult::Deleted { .. }
    ));
    let root = ProductRoot::existing(dir.path()).unwrap();
    let survivor = first_session(&catalog);
    for scope in &preview.scopes {
        let conversation = match scope {
            DeletionScope::Node {
                conversation_id, ..
            }
            | DeletionScope::Child {
                conversation_id, ..
            } => conversation_id,
        };
        let alternate = catalog
            .database_path(&survivor, conversation)
            .parent()
            .unwrap()
            .to_path_buf();
        fs::create_dir_all(&alternate).unwrap();
        assert!(
            ConversationAccess::existing(&root, &alternate).is_err(),
            "retired native domain {conversation}"
        );
    }
}

#[test]
fn deletion_duplicate_recovery_cannot_regress_terminal_or_mint_a_second_snapshot() {
    let (_dir, mut catalog, preview) = fixture();
    let first = catalog
        .commit_delete(&preview.session_id, &preview.target_revision)
        .unwrap()
        .unwrap();
    let duplicate = catalog.recover_delete(&preview.session_id).unwrap();
    assert_eq!(first.record, duplicate.record);
    let cleaned = first.run();
    assert!(matches!(
        catalog.finish_delete(&first.record, cleaned),
        SessionDeleteResult::Deleted { .. }
    ));
    assert!(matches!(
        catalog.finish_delete(
            &duplicate.record,
            Err(std::io::Error::other("delayed worker failure"))
        ),
        SessionDeleteResult::NotFound { .. }
    ));
    assert!(catalog.document.deletions.is_empty());
    assert!(matches!(
        catalog
            .commit_delete(&preview.session_id, "old token")
            .unwrap(),
        Err(SessionDeleteResult::NotFound { .. })
    ));
}

#[test]
fn deletion_live_ownership_cannot_claim_a_pending_frozen_child() {
    let (dir, mut catalog, preview) = fixture();
    let source = catalog.snapshot(&preview.session_id).unwrap();
    let store = store_for(&catalog, &source.id, &source.active_conversation_id);
    let mut event = store
        .read_events(None, 256)
        .unwrap()
        .events
        .into_iter()
        .find(|event| {
            matches!(
                event.event,
                crate::events::types::RuntimeEvent::SubagentOwnershipCommitted { .. }
            )
        })
        .unwrap();
    let crate::events::types::RuntimeEvent::SubagentOwnershipCommitted { child_agent_id, .. } =
        &event.event
    else {
        unreachable!("selected ownership event")
    };
    let authority = store.load_agent_authority(child_agent_id).unwrap();
    drop(store);
    let _work = catalog
        .commit_delete(&preview.session_id, &preview.target_revision)
        .unwrap()
        .unwrap();
    let active = catalog
        .snapshot(
            &catalog
                .document
                .sessions
                .values()
                .max_by_key(|session| session.ordinal)
                .unwrap()
                .id
                .clone(),
        )
        .unwrap();
    event.conversation_id = active.active_conversation_id.clone();
    event.sequence = 0;
    let store = store_for(&catalog, &active.id, &active.active_conversation_id);
    store.append_agent_admission(event, &authority).unwrap();
    drop(store);
    let error = DeletionTargetSnapshot::inspect(dir.path(), &active.id).unwrap_err();
    assert!(error.to_string().contains("deleted Conversation identity"));
    assert_eq!(
        catalog.document.deletions[&preview.session_id].scopes,
        preview.scopes
    );
}

fn assert_completed_absent(root: &Path, id: &SessionId) {
    let disk: serde_json::Value =
        serde_json::from_slice(&fs::read(root.join("sessions/catalog.json")).unwrap()).unwrap();
    assert!(disk["deletions"].as_object().unwrap().is_empty());
    assert!(disk["sessions"].get(id.as_str()).is_none());
    let mut reopened = reopen_catalog(root);
    assert_eq!(
        reopened.recover_deletions(),
        [] as [crate::local_runtime::session::deletion::SessionDeleteResult; 0]
    );
    assert!(matches!(
        reopened.delete_preview(id),
        SessionDeleteResult::NotFound { .. }
    ));
}

#[test]
fn deletion_completed_worksets_do_not_accumulate_and_native_allocators_advance() {
    let (dir, mut catalog, _) = open_catalog();
    let mut seen = BTreeSet::new();
    for _ in 0..6 {
        let target = catalog.snapshot(&first_session(&catalog)).unwrap();
        assert!(seen.insert(target.id.clone()));
        let next = catalog.prepare_session(&state(), &[]).unwrap();
        assert!(!seen.contains(&next.session_id));
        assert_ne!(next.conversation_id, target.active_conversation_id);
        assert_ne!(next.node_id, target.active_node);
        catalog
            .publish_session(&next, SessionNodeOrigin::New)
            .unwrap();
        let SessionDeleteResult::Preview { preview } = catalog.delete_preview(&target.id) else {
            panic!("preview")
        };
        let work = catalog
            .commit_delete(&target.id, &preview.target_revision)
            .unwrap()
            .unwrap();
        let disk = reopen_catalog(dir.path());
        assert_eq!(disk.document.deletions.len(), 1);
        assert_eq!(disk.document.deletions[&target.id], work.record);
        let cleaned = work.run();
        assert!(matches!(
            catalog.finish_delete(&work.record, cleaned),
            SessionDeleteResult::Deleted { .. }
        ));
        assert_completed_absent(dir.path(), &target.id);
        catalog = reopen_catalog(dir.path());
    }
}

#[test]
fn catalog_generation_rejects_stale_metadata_and_planned_publication() {
    let (dir, mut catalog, _) = open_catalog();
    let target = catalog.snapshot(&first_session(&catalog)).unwrap();
    let mut stale = catalog.clone();
    let old_plan = catalog.document.clone();
    catalog
        .rename(&target.id, "new authoritative name")
        .unwrap();
    let bytes = fs::read(&catalog.path).unwrap();
    assert!(
        stale
            .rename(&target.id, "lost update")
            .unwrap_err()
            .to_string()
            .contains("stale catalog generation")
    );
    assert!(
        catalog
            .commit(old_plan)
            .unwrap_err()
            .to_string()
            .contains("stale catalog generation")
    );
    assert_eq!(fs::read(&catalog.path).unwrap(), bytes);
    assert_eq!(
        reopen_catalog(dir.path())
            .snapshot(&first_session(&catalog))
            .unwrap()
            .name
            .as_deref(),
        Some("new authoritative name")
    );
}

/// Capacity suite: this test's value comes from its scale, so FAST skips
/// `::scale::` and FULL runs it (tests/README.md, "Capacity tests").
mod scale {
    use super::*;

    #[test]
    fn deletion_protocol_counts_real_durable_ownership_without_exporting_it() {
        let (dir, mut catalog, _) = open_catalog();
        let target = catalog.snapshot(&first_session(&catalog)).unwrap();
        let store = store_for(&catalog, &target.id, &target.active_conversation_id);
        for ordinal in 1..=128 {
            child(dir.path(), &store, ordinal, false);
        }
        drop(store);
        let next = catalog.prepare_session(&state(), &[]).unwrap();
        catalog
            .publish_session(&next, SessionNodeOrigin::New)
            .unwrap();
        let result =
            crate::app_server::session_deletion::project(catalog.delete_preview(&target.id));
        let value = serde_json::to_value(&result).unwrap();
        assert_eq!(value["preview"]["owned_node_count"], 1);
        assert_eq!(value["preview"]["owned_child_count"], 128);
        assert_eq!(value["preview"]["owned_conversation_count"], 129);
        assert!(serde_json::to_string(&result).unwrap().len() < 300);
        assert!(value["preview"].get("scopes").is_none());
    }
}

#[test]
fn deletion_allocator_watermarks_advance_past_skipped_orphan_ids() {
    let (dir, mut catalog, _) = open_catalog();
    let orphan = catalog.prepare_session(&state(), &[]).unwrap();
    let target = catalog.prepare_session(&state(), &[]).unwrap();
    assert_ne!(target.session_id, orphan.session_id);
    catalog
        .publish_session(&target, SessionNodeOrigin::New)
        .unwrap();
    // An orphan has no published identity and may be discarded, but its gap
    // must never let the allocator rewind past the later published identity.
    fs::remove_dir_all(orphan.database_path.parent().unwrap()).unwrap();
    let survivor = catalog.prepare_session(&state(), &[]).unwrap();
    assert_ne!(survivor.session_id, target.session_id);
    assert_ne!(survivor.session_id, orphan.session_id);
    catalog
        .publish_session(&survivor, SessionNodeOrigin::New)
        .unwrap();
    let SessionDeleteResult::Preview { preview } = catalog.delete_preview(&target.session_id)
    else {
        panic!("preview")
    };
    let work = catalog
        .commit_delete(&target.session_id, &preview.target_revision)
        .unwrap()
        .unwrap();
    let cleaned = work.run();
    assert!(matches!(
        catalog.finish_delete(&work.record, cleaned),
        SessionDeleteResult::Deleted { .. }
    ));
    assert_completed_absent(dir.path(), &target.session_id);
    let reopened = reopen_catalog(dir.path());
    let next = reopened.prepare_session(&state(), &[]).unwrap();
    assert_ne!(next.session_id, target.session_id);
    assert_ne!(next.session_id, survivor.session_id);
    assert_ne!(next.node_id, target.node_id);
    assert_ne!(next.node_id, survivor.node_id);
}

#[tokio::test]
async fn deletion_stale_control_response_requires_a_new_preview_token() {
    // Deliberate durable-owner test: no live product runtime or mutation API.
    use crate::app_server::session_deletion::SessionDeletionResult as Wire;
    use crate::app_server::session_deletion::project as project_session_deletion;
    use crate::local_runtime::session_controller::SessionController;
    let (dir, catalog, initial) = fixture();
    let view = catalog.clone();
    let controller = SessionController::new(catalog);
    let Wire::Preview { preview: first } =
        project_session_deletion(controller.delete_preview(&initial.session_id).await)
    else {
        panic!("preview A")
    };
    let source = view.snapshot(&initial.session_id).unwrap();
    let store = store_for(&view, &source.id, &source.active_conversation_id);
    child(dir.path(), &store, 2, false);
    drop(store);
    for _ in 0..2 {
        let result = project_session_deletion(
            controller
                .delete_session(&source.id, &first.target_revision)
                .await
                .unwrap(),
        );
        assert_eq!(
            serde_json::to_value(result).unwrap(),
            serde_json::json!({"status":"stale", "session_id":source.id.as_str()})
        );
        assert!(reopen_catalog(dir.path()).document.deletions.is_empty());
    }
    let Wire::Preview { preview: fresh } =
        project_session_deletion(controller.delete_preview(&source.id).await)
    else {
        panic!("preview B")
    };
    assert_ne!(fresh.target_revision, first.target_revision);
    assert_eq!(fresh.owned_child_count, first.owned_child_count + 1);
    assert!(matches!(
        project_session_deletion(
            controller
                .delete_session(&source.id, &fresh.target_revision)
                .await
                .unwrap()
        ),
        Wire::Deleted { .. }
    ));
    assert_completed_absent(dir.path(), &source.id);
}

#[test]
fn issue422_deletion_membership_changes_once_before_cleanup_even_when_uncertain() {
    for uncertain in [false, true] {
        let (_dir, mut catalog, preview) = fixture();
        let log = catalog.summary_invalidations();
        let frontier = log.frontier();
        if uncertain {
            catalog.arm_write_fault_after_rename();
        }
        let committed = catalog
            .commit_delete(&preview.session_id, &preview.target_revision)
            .unwrap();
        let (sequence, id, membership) = log.next_after(frontier).unwrap();
        assert_eq!(id, preview.session_id);
        assert!(membership);
        assert!(!catalog.document.sessions.contains_key(&id));
        let work = if uncertain {
            assert!(matches!(
                committed,
                Err(SessionDeleteResult::CommittedDurabilityUncertain { .. })
            ));
            catalog.recover_delete(&id).unwrap()
        } else {
            committed.unwrap()
        };
        assert_eq!(log.next_after(sequence), None);
        // A failed cleanup still leaves membership removed and does not announce it twice.
        assert!(matches!(
            catalog.finish_delete(&work.record, Err(std::io::Error::other("gated cleanup"))),
            SessionDeleteResult::CommittedCleanupPending { .. }
        ));
        assert_eq!(log.next_after(sequence), None);
        let work = catalog.recover_delete(&id).unwrap();
        let cleaned = work.run();
        assert!(matches!(
            catalog.finish_delete(&work.record, cleaned),
            SessionDeleteResult::Deleted { .. }
        ));
        assert_eq!(log.next_after(sequence), None);
    }
}

#[test]
fn temporary_outputs_keep_writer_exclusion_and_cleanup_only_the_owned_session() {
    use crate::tools::managed_output::ManagedToolOutput;
    let (dir, mut catalog, preview) = fixture();
    let temporary = dir.path().join("temporary root with spaces");
    std::fs::create_dir(&temporary).unwrap();
    let conversation = preview.scopes[0].conversation().clone();
    let private = catalog
        .database_path(&preview.session_id, &conversation)
        .parent()
        .unwrap()
        .to_owned();
    let access = Arc::new(ConversationAccess::existing(&catalog.product, &private).unwrap());
    let output = ManagedToolOutput::new_in_temp_root(conversation.clone(), &private, &temporary)
        .unwrap()
        .with_lifecycle(Some(access.clone()));
    let mut writer = output.open_spill().unwrap();
    writer.write_all("owned").unwrap();
    let namespace = output.root().unwrap();
    let other_session = catalog
        .persisted_session_ids()
        .into_iter()
        .find(|id| id != &preview.session_id)
        .unwrap();
    let other = catalog.snapshot(&other_session).unwrap();
    let other_private = catalog
        .database_path(&other_session, &other.active_conversation_id)
        .parent()
        .unwrap()
        .to_owned();
    let other_output = ManagedToolOutput::new_in_temp_root(
        other.active_conversation_id.clone(),
        &other_private,
        &temporary,
    )
    .unwrap();
    let mut retained = other_output.open_spill().unwrap();
    retained.write_all("other Session").unwrap();
    let other_path = retained.path().to_owned();
    drop(retained);
    drop(other_output);
    let additional =
        ManagedToolOutput::new_in_temp_root(conversation.clone(), &private, &temporary).unwrap();
    let retained_namespace = additional
        .open_spill()
        .unwrap()
        .path()
        .parent()
        .unwrap()
        .to_owned();
    drop(additional);
    // External unlink never releases a writer's ConversationAccess pin.
    std::fs::remove_dir_all(&namespace).unwrap();
    // Deterministic handoff: only a detached writer holds ConversationAccess.
    drop(output);
    drop(access);
    let SessionDeleteResult::Preview { preview } = catalog.delete_preview(&preview.session_id)
    else {
        panic!("preview");
    };
    assert!(matches!(
        catalog
            .commit_delete(&preview.session_id, &preview.target_revision)
            .unwrap(),
        Err(SessionDeleteResult::Blocked {
            reason: DeletionBlocker::ResourceConflict,
            ..
        })
    ));
    let (release, released) = std::sync::mpsc::channel();
    let (done, completed) = std::sync::mpsc::channel();
    let thread = std::thread::spawn(move || {
        released.recv().unwrap();
        drop(writer);
        done.send(()).unwrap();
    });
    release.send(()).unwrap();
    completed.recv().unwrap();
    thread.join().unwrap();
    let work = catalog
        .commit_delete(&preview.session_id, &preview.target_revision)
        .unwrap()
        .unwrap();
    let result = work.run();
    assert!(result.is_ok(), "{result:?}");
    assert!(matches!(
        catalog.finish_delete(&work.record, result),
        SessionDeleteResult::Deleted { .. }
    ));
    assert!(!namespace.exists());
    assert!(!retained_namespace.exists());
    assert_eq!(
        std::fs::read_to_string(other_path).unwrap(),
        "other Session"
    );
}

#[test]
fn temporary_cleanup_failure_stays_pending_and_missing_namespace_is_idempotent() {
    use crate::tools::managed_output::ManagedToolOutput;
    let (dir, mut catalog, preview) = fixture();
    let temporary = dir.path().join("temporary");
    std::fs::create_dir(&temporary).unwrap();
    let conversation = preview.scopes[0].conversation().clone();
    let private = catalog
        .database_path(&preview.session_id, &conversation)
        .parent()
        .unwrap()
        .to_owned();
    let output =
        ManagedToolOutput::new_in_temp_root(conversation.clone(), &private, &temporary).unwrap();
    let namespace = output.root().unwrap();
    std::fs::create_dir(namespace.join("unexpected")).unwrap();
    drop(output);
    let SessionDeleteResult::Preview { preview } = catalog.delete_preview(&preview.session_id)
    else {
        panic!("preview");
    };
    let work = catalog
        .commit_delete(&preview.session_id, &preview.target_revision)
        .unwrap()
        .unwrap();
    let result = work.run();
    assert!(result.is_err());
    assert!(matches!(
        catalog.finish_delete(&work.record, result),
        SessionDeleteResult::CommittedCleanupPending { .. }
    ));
    assert!(private.join("output-namespaces.json").exists());
    assert!(catalog.snapshot(&preview.session_id).is_err());
    assert!(!namespace.exists());
    let binding: serde_json::Value =
        serde_json::from_slice(&std::fs::read(private.join("output-namespaces.json")).unwrap())
            .unwrap();
    assert_eq!(binding["namespaces"][0]["retirement"]["confirmed"], true);
    let arena = PathBuf::from(
        binding["namespaces"][0]["retirement"]["arena"]["root"]
            .as_str()
            .unwrap(),
    );
    std::fs::remove_dir_all(arena.join(format!("{conversation}-n0"))).unwrap();
    let work = catalog.recover_delete(&preview.session_id).unwrap();
    let result = work.run();
    assert!(result.is_ok());
    assert!(matches!(
        catalog.finish_delete(&work.record, result),
        SessionDeleteResult::Deleted { .. }
    ));
    assert!(arena.join(".owner").is_file());
    assert!(!private.exists());
}

#[test]
fn cloned_history_keeps_source_locator_without_transferring_namespace_ownership() {
    use crate::tools::managed_output::ManagedToolOutput;
    use crate::tools::types::ManagedOutputContinuation;
    let (dir, mut catalog, _) = open_catalog();
    let source_session = first_session(&catalog);
    let source_node = catalog.snapshot(&source_session).unwrap();
    let conversation = source_node.active_conversation_id.clone();
    let private = catalog
        .database_path(&source_session, &conversation)
        .parent()
        .unwrap()
        .to_owned();
    let temporary = dir.path().join("temporary");
    std::fs::create_dir(&temporary).unwrap();
    let output =
        ManagedToolOutput::new_in_temp_root(conversation.clone(), &private, &temporary).unwrap();
    let mut spill = output.open_spill().unwrap();
    spill.write_all("source full output").unwrap();
    let locator = spill.path().to_owned();
    let mut history = source_history();
    let MessageBlock::Tool(tool) = &mut history[2] else {
        panic!("tool");
    };
    std::sync::Arc::make_mut(&mut tool.result).managed_output =
        Some(Box::new(ManagedOutputContinuation::Complete {
            locator: locator.clone(),
        }));
    let (_, _, node) = append_history(&catalog, &history);
    let source = store_for(&catalog, &source_session, &conversation);
    let revision = source.load_head().unwrap().revision;
    let lineage = lineage_at(&source, &conversation, revision);
    let clone = catalog.prepare_clone_session(&state(), &lineage).unwrap();
    catalog
        .publish_session(
            &clone,
            SessionNodeOrigin::Clone {
                source_session: source_session.clone(),
                source_node: node,
                source_surface_revision: revision,
            },
        )
        .unwrap();
    let clone_id = clone.session_id.clone();
    let cloned = catalog.snapshot(&clone_id).unwrap();
    let cloned_private = catalog
        .database_path(&clone_id, &cloned.active_conversation_id)
        .parent()
        .unwrap()
        .to_owned();
    assert!(!cloned_private.join("output-namespaces.json").exists());
    drop((source, output, spill, catalog));
    let mut catalog = reopen_catalog(dir.path());
    assert_eq!(
        std::fs::read_to_string(&locator).unwrap(),
        "source full output"
    );
    let SessionDeleteResult::Preview { preview } = catalog.delete_preview(&clone_id) else {
        panic!("clone preview");
    };
    let work = catalog
        .commit_delete(&clone_id, &preview.target_revision)
        .unwrap()
        .unwrap();
    let result = work.run();
    assert!(matches!(
        catalog.finish_delete(&work.record, result),
        SessionDeleteResult::Deleted { .. }
    ));
    assert_eq!(
        std::fs::read_to_string(&locator).unwrap(),
        "source full output"
    );
    std::fs::remove_dir_all(locator.parent().unwrap()).unwrap();
    drop(catalog);
    let catalog = reopen_catalog(dir.path());
    let recovered = store_for(&catalog, &source_session, &conversation)
        .load_canonical()
        .unwrap();
    assert_eq!(recovered, history);
    let resumed = ManagedToolOutput::new_in_temp_root(conversation, &private, &temporary).unwrap();
    assert!(resumed.open_spill().is_ok());
    assert!(!locator.exists());
}
