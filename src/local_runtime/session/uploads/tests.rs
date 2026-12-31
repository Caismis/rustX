#![allow(clippy::too_many_lines)]
use super::*;
use crate::durable::CanonicalStore;
use crate::durable::SqliteConversationStore;
use crate::local_runtime::session::{SessionPersistentState, deletion::SessionDeleteResult};
use crate::local_runtime::session_controller::SessionController;
use crate::local_runtime::session_runtime_manager::SessionRuntimeManager;
use crate::message::types::{
    InboundKind, MessageBlock, UserContentBlock, UserMessageBlock, UserSource,
};
use crate::model::uploads::UploadProjectionResolver;
use crate::runtime::conversation_runtime::Gate;
use crate::runtime::identity::MessageId;
use std::cell::RefCell;
use std::os::unix::fs::PermissionsExt;
use std::sync::Arc;
use tokio_util::sync::CancellationToken;

type Checkpoint =
    Arc<std::sync::Mutex<Option<(&'static str, Box<dyn FnOnce() -> io::Result<()> + Send>)>>>;
thread_local! {
    static CHECKPOINT: RefCell<Option<Checkpoint>> = const { RefCell::new(None) };
}
pub(crate) fn capture_checkpoint() -> Option<Checkpoint> {
    CHECKPOINT.with(|slot| slot.borrow().clone())
}
pub(crate) fn with_checkpoint<T>(checkpoint: Option<Checkpoint>, action: impl FnOnce() -> T) -> T {
    struct Clear;
    impl Drop for Clear {
        fn drop(&mut self) {
            CHECKPOINT.with(|slot| {
                slot.take();
            });
        }
    }
    CHECKPOINT.with(|slot| assert!(slot.replace(checkpoint).is_none()));
    let _clear = Clear;
    action()
}
pub(super) fn materialize_checkpoint(stage: &str) -> io::Result<()> {
    let armed = CHECKPOINT.with(|slot| {
        let slot = slot.borrow();
        let mut checkpoint = slot.as_ref()?.lock().unwrap();
        if checkpoint
            .as_ref()
            .is_some_and(|(armed, _)| *armed == stage)
        {
            checkpoint.take()
        } else {
            None
        }
    });
    armed.map_or(Ok(()), |(_, action)| action())
}
fn arm_checkpoint(stage: &'static str, action: impl FnOnce() -> io::Result<()> + Send + 'static) {
    CHECKPOINT.with(|slot| {
        assert!(
            slot.replace(Some(Arc::new(std::sync::Mutex::new(Some((
                stage,
                Box::new(action)
            ))))))
            .is_none()
        );
    });
}
fn checkpoint_consumed() -> bool {
    CHECKPOINT.with(|slot| {
        slot.take()
            .is_none_or(|checkpoint| checkpoint.lock().unwrap().is_none())
    })
}
fn tempdir() -> std::io::Result<tempfile::TempDir> {
    tempfile::tempdir_in(std::env::temp_dir().canonicalize()?)
}
fn open_manager(root: &Path) -> SessionRuntimeManager {
    use crate::local_runtime::{
        composition::LocalRuntimeDependencies,
        configuration::{UserConfigManager, UserConfigSources},
        session_runtime_manager::RuntimeResidencyPolicy,
    };
    let home = root.join("home");
    std::fs::create_dir_all(home.join("rustx")).unwrap();
    SessionRuntimeManager::new(
        SessionController::open(root).unwrap(),
        UserConfigManager::new(UserConfigSources {
            home_directory: home.clone(),
            config_path: home.join("rustx/rustx.toml"),
            runtime_root: root.to_path_buf(),
        })
        .unwrap(),
        crate::credentials::CredentialSnapshot::default(),
        LocalRuntimeDependencies::default(),
        RuntimeResidencyPolicy {
            max_resident_runtimes: Some(8),
            idle_grace: std::time::Duration::from_secs(300),
        },
    )
    .unwrap()
}

async fn create_session(
    manager: &SessionRuntimeManager,
    path: &Path,
) -> super::super::SessionSnapshot {
    manager
        .register_workspace(path.to_path_buf(), None, CancellationToken::new())
        .await
        .unwrap();
    manager
        .session_controller()
        .create_session(settings(path))
        .await
        .unwrap()
        .session
}

async fn pending_destination(controller: &SessionController) -> SessionId {
    let catalog = controller.catalog.lock().await;
    assert_eq!(catalog.document.private_sessions.len(), 1);
    catalog
        .document
        .private_sessions
        .iter()
        .next()
        .unwrap()
        .clone()
}
fn file(name: &str, bytes: &[u8]) -> UploadFile {
    UploadFile {
        name: name.into(),
        data: bytes.to_vec().into(),
    }
}
fn settings(path: &Path) -> SessionPersistentState {
    SessionPersistentState::from_input(
        &crate::local_runtime::configuration::SessionConfigInput::new(path.to_path_buf()),
    )
}
fn user(id: &str, refs: &[UploadedFile]) -> MessageBlock {
    MessageBlock::User(UserMessageBlock {
        id: MessageId::new(id),
        source: UserSource::Human,
        kind: InboundKind::Message,
        timestamp: None,
        content: refs
            .iter()
            .map(|f| UserContentBlock::UploadedFile(f.file.clone()))
            .chain([UserContentBlock::Text(crate::message::content::TextBlock {
                text: "Body\n unchanged  ".into(),
            })])
            .collect(),
    })
}
async fn delete(controller: &SessionController, id: &SessionId) {
    let SessionDeleteResult::Preview { preview } = controller.delete_preview(id).await else {
        panic!("preview");
    };
    assert!(matches!(
        controller
            .delete_session(id, &preview.target_revision)
            .await
            .unwrap(),
        SessionDeleteResult::Deleted { .. }
    ));
}
#[test]
fn upload_labels_become_portable_utf8_leaves() {
    for (label, expected) in [
        ("年度报告.pdf", "年度报告.pdf"),
        (r"C:\Users\me\report.csv", "report.csv"),
        ("../../test.md", "test.md"),
        ("12:30:45.png", "12_30_45.png"),
        ("a\0b\x1f\x7f<>:\"|?*", "ab_______"),
        ("con.txt", "_con.txt"),
        ("AUX .txt", "_AUX .txt"),
        ("prn", "_prn"),
        ("NuL", "_NuL"),
        ("com1", "_com1"),
        ("Lpt9.txt", "_Lpt9.txt"),
        ("COM0", "COM0"),
        ("COM10", "COM10"),
        (" report. ", "report"),
        ("...", "file"),
        ("", "file"),
        ("a/", "file"),
    ] {
        assert_eq!(leaf_name(label), expected);
        assert_eq!(validate_name(label).is_ok(), label == expected);
    }
    for (label, expected) in [
        ("report\u{a0}.".to_owned(), "report".to_owned()),
        (format!("CON{}x", " ".repeat(252)), "_CON".to_owned()),
        (format!("{}\u{a0}x", "a".repeat(253)), "a".repeat(253)),
        (
            format!("con.{}", "😀".repeat(100)),
            format!("_con.{}", "😀".repeat(62)),
        ),
    ] {
        let name = leaf_name(&label);
        assert_eq!(name, expected);
        validate_name(&name).unwrap();
    }
    assert_eq!(
        leaf_name(&format!("{}.pdf", "x".repeat(300))),
        "x".repeat(255)
    );
    assert_eq!(leaf_name(&"文".repeat(100)), "文".repeat(85));
    assert_eq!(
        leaf_name(&format!("{}😀", "x".repeat(252))),
        "x".repeat(252)
    );
    assert_eq!(
        leaf_name(&format!("{}.😀", "x".repeat(254))),
        "x".repeat(254)
    );
}

#[tokio::test]
async fn normalized_collisions_preserve_input_order_bytes_and_receipt_names() {
    let root = tempdir().unwrap();
    let workspace = tempdir().unwrap();
    let manager = open_manager(root.path());
    let session = create_session(&manager, workspace.path()).await;
    let long = format!("{}.md", "😀".repeat(63));
    let labels = [
        "a:b.txt",
        "a?b.txt",
        "a*b.txt",
        "a_b_4.txt",
        "a_b.txt",
        "Report.txt",
        "REPORT_2.TXT",
        "report.txt",
        "Café.txt",
        "cafe\u{301}.txt",
        "Straße",
        "STRASSE",
        &long,
        &long,
    ];
    let files = labels
        .iter()
        .map(|name| file(name, name.as_bytes()))
        .collect();
    let uploaded = manager
        .session_controller()
        .upload(&session.id, None, files)
        .await
        .unwrap();
    let suffix = format!("{}_2.md", "😀".repeat(62));
    let expected = [
        "a_b.txt",
        "a_b_2.txt",
        "a_b_3.txt",
        "a_b_4.txt",
        "a_b_5.txt",
        "Report.txt",
        "REPORT_2.TXT",
        "report_3.txt",
        "Café.txt",
        "cafe\u{301}_2.txt",
        "Straße",
        "STRASSE_2",
        &long,
        &suffix,
    ];
    let batch = &uploaded[0].file.batch_id;
    assert!(valid_upload_batch_id(batch));
    let uploads = workspace.path().join(".agents/uploads");
    assert_eq!(std::fs::read_dir(&uploads).unwrap().count(), 1);
    assert_eq!(uploaded.len(), labels.len());
    let mut forged = uploaded[0].receipt.clone();
    forged.name.clone_from(&uploaded[1].receipt.name);
    assert!(
        manager
            .session_controller()
            .uploaded_content(&session.id, &[forged])
            .await
            .is_err()
    );
    for ((entry, name), label) in uploaded.iter().zip(expected).zip(labels) {
        assert_eq!(entry.file.name, name);
        assert_eq!(entry.receipt.name, name);
        assert_eq!(Path::new(&entry.path), uploads.join(batch).join(name));
        assert_eq!(std::fs::read(&entry.path).unwrap(), label.as_bytes());
    }
}

#[tokio::test]
async fn names_and_symlink_ancestors_fail_closed() {
    for name in [
        "", ".", "..", "/abs", "a/b", "a\\b", "C:\\x", "nul", "CON.txt", "x\0y", "x.", "x ",
    ] {
        assert!(validate_name(name).is_err(), "{name:?}");
    }
    let workspace = tempdir().unwrap();
    let outside = tempdir().unwrap();
    std::fs::write(outside.path().join("keep"), b"untouched").unwrap();
    std::os::unix::fs::symlink(outside.path(), workspace.path().join(".agents")).unwrap();
    let root = tempdir().unwrap();
    let manager = open_manager(root.path());
    let session = create_session(&manager, workspace.path()).await;
    assert!(
        manager
            .session_controller()
            .upload(&session.id, None, vec![file("valid.txt", b"not outside")])
            .await
            .is_err()
    );
    let endpoint = manager.session_file_endpoint(&session.id).await.unwrap();
    assert!(
        manager
            .cleanup_upload_batch(
                &uuid::Uuid::new_v4().to_string(),
                &endpoint.upload_workspace().unwrap()
            )
            .await
            .is_err()
    );
    assert_eq!(std::fs::read_dir(outside.path()).unwrap().count(), 1);
}
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn commit_gate_receipts_restart_concurrency_and_failed_turn_are_independent() {
    let root = tempdir().unwrap();
    let workspace = tempdir().unwrap();
    let manager = open_manager(root.path());
    let controller = manager.session_controller();
    let a = create_session(&manager, workspace.path()).await;
    let b = create_session(&manager, workspace.path()).await;
    let gate = Arc::new(Gate::default());
    let release = gate.arm_scoped();
    *controller.upload_commit_gate.lock().unwrap() = Some(gate.clone());
    let worker = controller.clone();
    let id = a.id.clone();
    let upload = tokio::spawn(async move {
        worker
            .upload(
                &id,
                None,
                vec![file("a.txt", b"first"), file("b.png", b"second")],
            )
            .await
    });
    tokio::task::spawn_blocking(move || gate.wait_entered())
        .await
        .unwrap();
    assert!(!upload.is_finished());
    let registry = controller
        .catalog
        .lock()
        .await
        .upload_registry(&a.id)
        .unwrap();
    let (batch, allocation) = registry.allocations.iter().next().unwrap();
    assert_ne!(allocation.state, UploadState::Ready);
    assert_eq!(
        std::fs::read(file_path(workspace.path(), batch, "a.txt")).unwrap(),
        b"first"
    );
    let early = UploadReceipt {
        session_id: a.id.clone(),
        batch_id: batch.clone(),
        token: allocation.files[0].token.clone(),
        name: allocation.files[0].name.clone(),
    };
    assert!(controller.uploaded_content(&a.id, &[early]).await.is_err());
    assert!(controller.catalog.try_lock().is_ok());
    drop(release);
    let uploaded = upload.await.unwrap().unwrap();
    *controller.upload_commit_gate.lock().unwrap() = None;
    assert_eq!(
        uploaded
            .iter()
            .map(|f| f.file.name.as_str())
            .collect::<Vec<_>>(),
        ["a.txt", "b.png"]
    );
    for f in &uploaded {
        assert_eq!(
            Path::new(&f.path),
            file_path(workspace.path(), &f.file.batch_id, &f.file.name)
        );
    }
    assert!(
        controller
            .uploaded_content(&b.id, &[uploaded[0].receipt.clone()])
            .await
            .is_err()
    );
    let access = controller.acquire_session(&a.id, None).await.unwrap();
    let store = SqliteConversationStore::open_existing(
        a.active_conversation_id.clone(),
        &access.database_path,
    )
    .unwrap();
    assert!(
        store.load_canonical().unwrap().is_empty(),
        "upload/failed receipt admission creates no User message"
    );
    drop(store);
    drop(access);
    let (one, two) = tokio::join!(
        controller.upload(&a.id, None, vec![file("a.txt", b"one")]),
        controller.upload(&a.id, None, vec![file("a.txt", b"two")])
    );
    let one = one.unwrap();
    let two = two.unwrap();
    assert_ne!(one[0].path, two[0].path);
    manager.shutdown_workspace_machine().await.unwrap();
    drop(controller);
    drop(manager);
    let manager = open_manager(root.path());
    let controller = manager.session_controller();
    assert_eq!(
        controller
            .upload_status(&a.id, allocation.operation_id.as_ref().unwrap())
            .await
            .unwrap(),
        UploadOutcome::Ready {
            files: uploaded.clone()
        }
    );
    let next = controller
        .upload(&a.id, None, vec![file("a.txt", b"restart")])
        .await
        .unwrap();
    assert_ne!(next[0].path, one[0].path);
    assert!(
        controller
            .uploaded_content(&a.id, &[uploaded[0].receipt.clone()])
            .await
            .is_ok()
    );
    assert_eq!(std::fs::read(&uploaded[0].path).unwrap(), b"first");
    delete(&controller, &a.id).await;
    assert!(!Path::new(&uploaded[0].path).exists());
    assert!(workspace.path().is_dir());
    assert!(controller.read_session(&b.id).await.is_ok());
}
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn reopened_forks_retain_exactly_the_uploads_before_each_cut() {
    let root = tempdir().unwrap();
    let workspace = tempdir().unwrap();
    let manager = open_manager(root.path());
    let controller = manager.session_controller();
    let source = create_session(&manager, workspace.path()).await;
    let mut uploads = Vec::new();
    for name in ["a.txt", "b.txt", "c.txt"] {
        let batch = controller
            .upload(&source.id, None, vec![file(name, name.as_bytes())])
            .await
            .unwrap();
        uploads.push(batch[0].clone());
    }
    let access = controller.acquire_session(&source.id, None).await.unwrap();
    let store =
        SqliteConversationStore::open(source.active_conversation_id.clone(), &access.database_path)
            .unwrap();
    for (index, upload) in uploads.iter().enumerate() {
        store
            .append_canonical(&user(&format!("cut-{index}"), &[]))
            .unwrap();
        store
            .append_canonical(&user(
                &format!("file-{index}"),
                std::slice::from_ref(upload),
            ))
            .unwrap();
    }
    store.append_canonical(&user("cut-3", &[])).unwrap();
    let revision = store.load_head().unwrap().revision;
    drop(store);
    drop(access);
    let mut forks = Vec::new();
    for cut in 0..=uploads.len() {
        let fork = controller
            .fork_session(
                &source.id,
                None,
                revision,
                &MessageId::new(format!("cut-{cut}")),
            )
            .await
            .unwrap();
        forks.push(fork.session.id);
    }
    manager.shutdown_workspace_machine().await.unwrap();
    drop(controller);
    drop(manager);
    let manager = open_manager(root.path());
    manager
        .register_workspace(
            workspace.path().to_path_buf(),
            None,
            CancellationToken::new(),
        )
        .await
        .unwrap();
    let controller = manager.session_controller();
    delete(&controller, &source.id).await;
    for (cut, id) in forks.iter().enumerate().rev() {
        let registry = controller.catalog.lock().await.upload_registry(id).unwrap();
        assert_eq!(registry.allocations.len(), cut);
        for (index, upload) in uploads.iter().enumerate() {
            assert_eq!(
                registry.allocations.contains_key(&upload.file.batch_id),
                index < cut
            );
            assert_eq!(Path::new(&upload.path).exists(), index < cut);
        }
        delete(&controller, id).await;
    }
    manager.shutdown_workspace_machine().await.unwrap();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn fork_shares_only_the_cut_and_last_owner_reclaims_the_batch() {
    let root = tempdir().unwrap();
    let workspace = tempdir().unwrap();
    let manager = open_manager(root.path());
    let controller = manager.session_controller();
    let source = create_session(&manager, workspace.path()).await;
    let uploaded = controller
        .upload(
            &source.id,
            None,
            vec![
                file("report.txt", &vec![42; 4 * 1024 * 1024]),
                file("sibling", b"extra"),
            ],
        )
        .await
        .unwrap();
    let orphan = controller
        .upload(&source.id, None, vec![file("not-in-cut.txt", b"orphan")])
        .await
        .unwrap();
    let access = controller.acquire_session(&source.id, None).await.unwrap();
    let store =
        SqliteConversationStore::open(source.active_conversation_id.clone(), &access.database_path)
            .unwrap();
    store
        .append_canonical(&user("first", &[uploaded[0].clone(), uploaded[0].clone()]))
        .unwrap();
    store.append_canonical(&user("boundary", &[])).unwrap();
    store.append_canonical(&user("later", &orphan)).unwrap();
    let full_revision = store.load_head().unwrap().revision;
    drop(store);
    drop(access);
    let SessionDeleteResult::Preview { preview } = controller.delete_preview(&source.id).await
    else {
        panic!("preview")
    };
    let mut offline = controller.clone();
    offline.execution = None;
    let destination = offline
        .fork_session(&source.id, None, full_revision, &MessageId::new("boundary"))
        .await
        .unwrap()
        .session;
    let registry = controller
        .catalog
        .lock()
        .await
        .upload_registry(&destination.id)
        .unwrap();
    assert_eq!(registry.allocations.len(), 1);
    let allocation = &registry.allocations[&uploaded[0].file.batch_id];
    assert_eq!(allocation.files.len(), 1);
    assert_eq!(allocation.files[0].admitted_bytes, 4 * 1024 * 1024);
    assert!(allocation.operation_id.is_none());
    assert_ne!(allocation.files[0].token, uploaded[0].receipt.token);
    let uploads = workspace.path().join(".agents/uploads");
    assert_eq!(std::fs::read_dir(&uploads).unwrap().count(), 2);
    let destination_path = Path::new(&uploaded[0].path);
    let access = controller
        .acquire_session(&destination.id, None)
        .await
        .unwrap();
    let store = SqliteConversationStore::open(
        destination.active_conversation_id.clone(),
        &access.database_path,
    )
    .unwrap();
    let messages = crate::model::input::canonical_input(&store.load_canonical().unwrap());
    let projection =
        SessionUploadResolver::new(root.path(), destination.active_conversation_id.clone())
            .resolve(&messages)
            .unwrap();
    assert_eq!(Path::new(&projection.files[0].path), destination_path);
    store.append_canonical(&user("next", &[])).unwrap();
    let revision = store.load_head().unwrap().revision;
    drop(store);
    drop(access);
    let third = offline
        .fork_session(&destination.id, None, revision, &MessageId::new("next"))
        .await
        .unwrap()
        .session;
    std::fs::write(&projection.files[0].path, b"edited by B").unwrap();
    assert_eq!(std::fs::read(destination_path).unwrap(), b"edited by B");
    let projected = SessionUploadResolver::new(root.path(), third.active_conversation_id.clone())
        .resolve(&messages)
        .unwrap();
    assert_eq!(
        std::fs::read(&projected.files[0].path).unwrap(),
        b"edited by B"
    );
    manager
        .archive_thread(third.active_conversation_id.clone(), true)
        .await
        .unwrap();
    assert!(matches!(
        controller
            .delete_session(&source.id, &preview.target_revision)
            .await
            .unwrap(),
        SessionDeleteResult::Deleted { .. }
    ));
    assert!(!Path::new(&orphan[0].path).exists());
    delete(&controller, &destination.id).await;
    assert_eq!(std::fs::read(&uploaded[1].path).unwrap(), b"extra");
    assert_eq!(std::fs::read(destination_path).unwrap(), b"edited by B");
    delete(&controller, &third.id).await;
    assert_eq!(std::fs::read_dir(uploads).unwrap().count(), 0);
}
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn racing_last_owners_freeze_one_batch_and_retry_after_lost_cleanup_ack() {
    let root = tempdir().unwrap();
    let workspace = tempdir().unwrap();
    let manager = open_manager(root.path());
    let mut controller = manager.session_controller();
    let source = create_session(&manager, workspace.path()).await;
    let files = controller
        .upload(&source.id, None, vec![file("shared", b"shared")])
        .await
        .unwrap();
    let access = controller.acquire_session(&source.id, None).await.unwrap();
    let store =
        SqliteConversationStore::open(source.active_conversation_id.clone(), &access.database_path)
            .unwrap();
    store.append_canonical(&user("boundary", &files)).unwrap();
    let revision = store.load_head().unwrap().revision;
    drop(store);
    drop(access);
    let other = controller
        .fork_session(&source.id, None, revision, &MessageId::new("boundary"))
        .await
        .unwrap()
        .session;
    let SessionDeleteResult::Preview { preview: a } = controller.delete_preview(&source.id).await
    else {
        panic!("preview")
    };
    let SessionDeleteResult::Preview { preview: b } = controller.delete_preview(&other.id).await
    else {
        panic!("preview")
    };
    let keep = workspace.path().join(".agents/uploads/keep");
    std::fs::write(&keep, b"unrelated").unwrap();
    controller.execution = None;
    let (first, second) = tokio::join!(
        controller.delete_session(&source.id, &a.target_revision),
        controller.delete_session(&other.id, &b.target_revision)
    );
    let pending = match (first.unwrap(), second.unwrap()) {
        (
            SessionDeleteResult::Deleted { .. },
            SessionDeleteResult::CommittedCleanupPending { record, .. },
        )
        | (
            SessionDeleteResult::CommittedCleanupPending { record, .. },
            SessionDeleteResult::Deleted { .. },
        ) => record,
        outcomes => panic!("one final owner: {outcomes:?}"),
    };
    assert_eq!(pending.upload_batches.len(), 1);
    let batch = &pending.upload_batches[0];
    assert_eq!(batch.batch_id, files[0].file.batch_id);
    assert_eq!(std::fs::read(&files[0].path).unwrap(), b"shared");
    manager.shutdown_workspace_machine().await.unwrap();
    drop(controller);
    drop(manager);
    let offline = SessionController::open(root.path()).unwrap();
    assert!(
        matches!(offline.recover_deletion(&pending.session_id).await, SessionDeleteResult::CommittedCleanupPending {record,..} if record == pending)
    );
    drop(offline);
    let manager = open_manager(root.path());
    manager
        .cleanup_upload_batch(&batch.batch_id, &batch.workspace)
        .await
        .unwrap();
    assert!(!Path::new(&files[0].path).exists());
    manager.shutdown_workspace_machine().await.unwrap();
    drop(manager);
    let manager = open_manager(root.path());
    let controller = manager.session_controller();
    assert!(matches!(
        controller.recover_deletion(&pending.session_id).await,
        SessionDeleteResult::Deleted { .. }
    ));
    assert!(
        controller
            .catalog
            .lock()
            .await
            .document
            .deletions
            .is_empty()
    );
    assert_eq!(std::fs::read(keep).unwrap(), b"unrelated");
}

#[tokio::test]
async fn deletion_freezes_all_historical_workspaces_and_retries_same_record() {
    let root = tempdir().unwrap();
    let first = tempdir().unwrap();
    let second = tempdir().unwrap();
    let manager = open_manager(root.path());
    let controller = manager.session_controller();
    let session = create_session(&manager, first.path()).await;
    let other = create_session(&manager, first.path()).await;
    let old = controller
        .upload(&session.id, None, vec![file("old", b"old")])
        .await
        .unwrap();
    let keep = controller
        .upload(&other.id, None, vec![file("keep", b"keep")])
        .await
        .unwrap();
    controller
        .catalog
        .lock()
        .await
        .replace_settings(&session.id, 0, settings(second.path()))
        .unwrap();
    manager.shutdown_workspace_machine().await.unwrap();
    drop(controller);
    drop(manager);
    let manager = open_manager(root.path());
    let controller = manager.session_controller();
    manager
        .register_workspace(second.path().to_path_buf(), None, CancellationToken::new())
        .await
        .unwrap();
    let new = controller
        .upload(&session.id, None, vec![file("new", b"new")])
        .await
        .unwrap();
    let SessionDeleteResult::Preview { preview } = controller.delete_preview(&session.id).await
    else {
        panic!("preview");
    };
    let owned = Path::new(&old[0].path).parent().unwrap().to_path_buf();
    let moved = first.path().join("held");
    std::fs::rename(&owned, &moved).unwrap();
    std::os::unix::fs::symlink(&moved, &owned).unwrap();
    let result = controller
        .delete_session(&session.id, &preview.target_revision)
        .await
        .unwrap();
    let SessionDeleteResult::CommittedCleanupPending { record, .. } = result else {
        panic!("must fail closed");
    };
    assert_eq!(record.upload_batches.len(), 2);
    assert_eq!(std::fs::read(&keep[0].path).unwrap(), b"keep");
    std::fs::remove_file(&owned).unwrap();
    std::fs::rename(&moved, &owned).unwrap();
    manager.shutdown_workspace_machine().await.unwrap();
    drop(controller);
    drop(manager);
    let manager = open_manager(root.path());
    let controller = manager.session_controller();
    assert!(matches!(
        controller.recover_deletion(&session.id).await,
        SessionDeleteResult::Deleted { .. }
    ));
    assert!(!Path::new(&old[0].path).exists());
    assert!(!Path::new(&new[0].path).exists());
    assert_eq!(std::fs::read(&keep[0].path).unwrap(), b"keep");
}

#[tokio::test]
async fn deletion_settles_when_the_recorded_workspace_is_missing() {
    let root = tempdir().unwrap();
    let parent = tempdir().unwrap();
    let manager = open_manager(root.path());
    let controller = manager.session_controller();
    for (case, missing_ancestor, replace_with_file) in [
        ("missing root", false, false),
        ("missing ancestor", true, false),
        ("non-directory ancestor", true, true),
    ] {
        let ancestor = parent.path().join(case);
        let workspace = ancestor.join("workspace");
        std::fs::create_dir_all(&workspace).unwrap();
        let session = create_session(&manager, &workspace).await;
        controller
            .upload(&session.id, None, vec![file("owned", b"bytes")])
            .await
            .unwrap();
        if missing_ancestor {
            std::fs::remove_dir_all(&ancestor).unwrap();
        } else {
            std::fs::remove_dir_all(&workspace).unwrap();
        }
        if replace_with_file {
            std::fs::write(&ancestor, b"keep").unwrap();
        }
        delete(&controller, &session.id).await;
        if replace_with_file {
            assert_eq!(std::fs::read(&ancestor).unwrap(), b"keep");
        }
        assert!(matches!(
            controller.recover_deletion(&session.id).await,
            SessionDeleteResult::NotFound { .. }
        ));
    }
    manager.shutdown_workspace_machine().await.unwrap();
}

#[tokio::test]
async fn deletion_settles_without_touching_a_replacement_workspace() {
    let (_, module) = module_path!().split_once("::").unwrap();
    let output = tokio::process::Command::new(std::env::current_exe().unwrap())
        .args(["--exact", "--ignored", "--nocapture"])
        .arg(format!("{module}::replacement_workspace_deletion_child"))
        .kill_on_drop(true)
        .output()
        .await
        .unwrap();
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(output.status.success(), "{stderr}");
    assert!(
        stderr.contains("rustx app-server: upload cleanup skipped: workspace replaced"),
        "{stderr}"
    );
}

#[tokio::test]
#[ignore = "fixture subprocess, invoked by its parent test"]
async fn replacement_workspace_deletion_child() {
    let root = tempdir().unwrap();
    let parent = tempdir().unwrap();
    let workspace = parent.path().join("workspace");
    std::fs::create_dir(&workspace).unwrap();
    let manager = open_manager(root.path());
    let controller = manager.session_controller();
    let session = create_session(&manager, &workspace).await;
    let uploaded = controller
        .upload(&session.id, None, vec![file("owned", b"original")])
        .await
        .unwrap();
    let path = Path::new(&uploaded[0].path);
    let moved_workspace = parent.path().join("moved");
    std::fs::rename(&workspace, &moved_workspace).unwrap();
    let moved_file = moved_workspace.join(path.strip_prefix(&workspace).unwrap());
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(path, b"replacement").unwrap();

    delete(&controller, &session.id).await;

    assert_eq!(std::fs::read(path).unwrap(), b"replacement");
    assert_eq!(std::fs::read(moved_file).unwrap(), b"original");
    assert!(matches!(
        controller.recover_deletion(&session.id).await,
        SessionDeleteResult::NotFound { .. }
    ));
    manager.shutdown_workspace_machine().await.unwrap();
}

#[tokio::test]
async fn deletion_cleans_uploads_after_workspace_removal_and_while_it_is_pending() {
    use crate::local_runtime::environment::workspaces::Workspaces;

    for pending in [false, true] {
        let root = tempdir().unwrap();
        let workspace = tempdir().unwrap();
        let manager = open_manager(root.path());
        let session = create_session(&manager, workspace.path()).await;
        let sibling = create_session(&manager, workspace.path()).await;
        let controller = manager.session_controller();
        let uploaded = controller
            .upload(&session.id, None, vec![file("owned.txt", b"owned")])
            .await
            .unwrap();
        let keep = controller
            .upload(&sibling.id, None, vec![file("keep.txt", b"keep")])
            .await
            .unwrap();
        let row = manager
            .require_registered_workspace(workspace.path())
            .unwrap();
        if !pending {
            manager.remove_workspace(row.id).await.unwrap();
        }
        manager.shutdown_workspace_machine().await.unwrap();
        drop(controller);
        drop(manager);
        if pending {
            let mut records = Workspaces::open(root.path()).unwrap();
            assert!(
                records
                    .begin_remove(&row.environment_id, row.id)
                    .unwrap()
                    .removing
            );
        }
        let manager = open_manager(root.path());
        assert!(
            manager
                .require_registered_workspace(workspace.path())
                .is_err()
        );
        let controller = manager.session_controller();
        let SessionDeleteResult::Preview { preview } = controller.delete_preview(&session.id).await
        else {
            panic!("expected deletion preview");
        };
        assert!(matches!(
            manager
                .delete_session(&session.id, &preview.target_revision)
                .await
                .unwrap(),
            SessionDeleteResult::Deleted { .. }
        ));
        assert!(!Path::new(&uploaded[0].path).exists());
        assert_eq!(std::fs::read(&keep[0].path).unwrap(), b"keep");
        manager.shutdown_workspace_machine().await.unwrap();
    }
}

#[tokio::test]
async fn exclusive_batch_creation_never_overwrites_and_cleanup_never_follows_child_links() {
    let workspace = tempdir().unwrap();
    let outside = tempdir().unwrap();
    let root = tempdir().unwrap();
    let manager = open_manager(root.path());
    let controller = manager.session_controller();
    let session = create_session(&manager, workspace.path()).await.id;
    let uploads = workspace.path().join(".agents/uploads");
    let catalog = controller.catalog.clone();
    let id = session.clone();
    let directory = uploads.clone();
    arm_checkpoint("allocation claim", move || {
        let registry = catalog.blocking_lock().upload_registry(&id).unwrap();
        let batch = registry.allocations.keys().next().unwrap();
        std::fs::create_dir_all(directory.join(batch))?;
        std::fs::write(directory.join(batch).join("safe"), b"original")
    });
    assert!(
        controller
            .upload(&session, None, vec![file("safe", b"replacement")])
            .await
            .is_err()
    );
    assert!(checkpoint_consumed());
    let registry = controller
        .catalog
        .lock()
        .await
        .upload_registry(&session)
        .unwrap();
    let (collision, allocation) = registry.allocations.iter().next().unwrap();
    assert_eq!(
        allocation.state,
        UploadState::Failed {
            owns_directory: false
        }
    );
    let uploaded = controller
        .upload(&session, None, vec![file("safe", b"new")])
        .await
        .unwrap();
    let batch = &uploaded[0].file.batch_id;
    std::fs::write(outside.path().join("keep"), b"outside").unwrap();
    std::os::unix::fs::symlink(outside.path(), uploads.join(batch).join("link")).unwrap();
    delete(&controller, &session).await;
    assert!(!uploads.join(batch).exists());
    assert_eq!(
        std::fs::read(uploads.join(collision).join("safe")).unwrap(),
        b"original"
    );
    assert_eq!(
        std::fs::read(outside.path().join("keep")).unwrap(),
        b"outside"
    );
}

#[tokio::test]
async fn same_session_branch_shares_uploads_and_private_session_claim_recovers_after_restart() {
    let root = tempdir().unwrap();
    let workspace = tempdir().unwrap();
    let manager = open_manager(root.path());
    let controller = manager.session_controller();
    let session = create_session(&manager, workspace.path()).await;
    let uploaded = controller
        .upload(&session.id, None, vec![file("source", b"bytes")])
        .await
        .unwrap();
    let access = controller.acquire_session(&session.id, None).await.unwrap();
    let store = SqliteConversationStore::open(
        session.active_conversation_id.clone(),
        &access.database_path,
    )
    .unwrap();
    store.append_canonical(&user("first", &uploaded)).unwrap();
    store.append_canonical(&user("boundary", &[])).unwrap();
    let revision = store.load_head().unwrap().revision;
    drop(store);
    drop(access);
    let before = controller
        .catalog
        .lock()
        .await
        .upload_registry(&session.id)
        .unwrap();
    let branch = controller
        .branch_session_node(
            &session.id,
            &session.active_node,
            revision,
            &MessageId::new("boundary"),
        )
        .await
        .unwrap();
    assert_eq!(branch.session.id, session.id);
    assert_eq!(
        controller
            .catalog
            .lock()
            .await
            .upload_registry(&session.id)
            .unwrap(),
        before
    );
    assert_eq!(
        std::fs::read_dir(workspace.path().join(".agents/uploads"))
            .unwrap()
            .count(),
        1
    );
    let gate = Arc::new(Gate::default());
    let release = gate.arm_scoped();
    *controller.copy_publication_gate.lock().unwrap() = Some(gate.clone());
    let worker = controller.clone();
    let fork = tokio::spawn(async move {
        worker
            .fork_session(
                &session.id,
                Some(&session.active_node),
                revision,
                &MessageId::new("boundary"),
            )
            .await
    });
    tokio::task::spawn_blocking(move || gate.wait_entered())
        .await
        .unwrap();
    let staged = pending_destination(&controller).await;
    let staged_root = root.path().join("sessions").join(staged.as_str());
    assert!(staged_root.is_dir());
    fork.abort();
    drop(release);
    assert!(fork.await.unwrap_err().is_cancelled());
    manager.shutdown_workspace_machine().await.unwrap();
    drop(controller);
    drop(manager);
    let manager = open_manager(root.path());
    assert!(!staged_root.exists());
    assert!(
        manager
            .session_controller()
            .catalog
            .lock()
            .await
            .document
            .private_sessions
            .is_empty()
    );
    assert_eq!(std::fs::read(&uploaded[0].path).unwrap(), b"bytes");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn ancestor_swap_before_readiness_fails_closed_and_remains_owned() {
    let root = tempdir().unwrap();
    let workspace = tempdir().unwrap();
    let outside = tempdir().unwrap();
    let manager = open_manager(root.path());
    let controller = manager.session_controller();
    let session = create_session(&manager, workspace.path()).await;
    let gate = Arc::new(Gate::default());
    let release = gate.arm_scoped();
    *controller.upload_verify_gate.lock().unwrap() = Some(gate.clone());
    let worker = controller.clone();
    let id = session.id.clone();
    let upload = tokio::spawn(async move {
        worker
            .upload(&id, None, vec![file("race.txt", b"owned")])
            .await
    });
    tokio::task::spawn_blocking(move || gate.wait_entered())
        .await
        .unwrap();
    let path = std::fs::read_dir(workspace.path().join(".agents/uploads"))
        .unwrap()
        .next()
        .unwrap()
        .unwrap()
        .path();
    let parked = workspace.path().join("parked");
    std::fs::rename(&path, &parked).unwrap();
    std::os::unix::fs::symlink(outside.path(), &path).unwrap();
    drop(release);
    assert!(upload.await.unwrap().is_err());
    assert_eq!(std::fs::read_dir(outside.path()).unwrap().count(), 0);
    let registry = controller
        .catalog
        .lock()
        .await
        .upload_registry(&session.id)
        .unwrap();
    assert_eq!(registry.allocations.len(), 1);
    assert!(
        registry
            .allocations
            .values()
            .all(|a| a.state != UploadState::Ready)
    );
    std::fs::remove_file(&path).unwrap();
    std::fs::rename(&parked, &path).unwrap();
    delete(&controller, &session.id).await;
    assert!(!path.exists());
}

#[tokio::test]
async fn context_estimates_the_same_rendering_as_provider_input() {
    use crate::context::{ContextConfig, ContextEngine, DefaultTokenEstimator, TokenEstimator};
    let root = tempdir().unwrap();
    let workspace = tempdir().unwrap();
    let manager = open_manager(root.path());
    let controller = manager.session_controller();
    let session = create_session(&manager, workspace.path()).await;
    let files = controller
        .upload(
            &session.id,
            None,
            vec![file("tokens.txt", b"no eager bytes")],
        )
        .await
        .unwrap();
    let canonical = crate::model::input::canonical_input(&[user("input", &files)]);
    let estimator = Arc::new(DefaultTokenEstimator);
    let mut engine = ContextEngine::new(
        ContextConfig {
            context_window_tokens: 100_000,
            reserve_tokens: 0,
            keep_recent_tokens: 1,
        },
        estimator.clone(),
    )
    .unwrap();
    let owner = Arc::new(SessionUploadResolver::new(
        root.path(),
        session.active_conversation_id,
    ));
    engine.set_upload_resolver(owner.clone());
    let mut rendered = canonical.clone();
    owner
        .resolve(&canonical)
        .unwrap()
        .apply(&mut rendered)
        .unwrap();
    let selected = canonical.clone().into();
    engine
        .prepare_media(
            &selected,
            &selected,
            &crate::runtime::CancellationSignal::new(),
        )
        .await
        .unwrap();
    assert_eq!(
        engine.estimate_model_input(&selected, "system", &[]),
        estimator.estimate_input(&rendered, "system", &[])
    );
    assert!(
        engine.estimate_model_input(&selected, "system", &[])
            > estimator.estimate_input(&canonical, "system", &[])
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn missing_file_does_not_block_fork_and_deletion_cannot_pass_publication() {
    let root = tempdir().unwrap();
    let workspace = tempdir().unwrap();
    let manager = open_manager(root.path());
    let controller = manager.session_controller();
    let source = create_session(&manager, workspace.path()).await;
    let files = controller
        .upload(&source.id, None, vec![file("missing", b"source")])
        .await
        .unwrap();
    let access = controller.acquire_session(&source.id, None).await.unwrap();
    let store =
        SqliteConversationStore::open(source.active_conversation_id.clone(), &access.database_path)
            .unwrap();
    store.append_canonical(&user("input", &files)).unwrap();
    store.append_canonical(&user("next", &[])).unwrap();
    let revision = store.load_head().unwrap().revision;
    drop(store);
    drop(access);
    std::fs::remove_file(&files[0].path).unwrap();
    let SessionDeleteResult::Preview { preview } = controller.delete_preview(&source.id).await
    else {
        panic!("preview")
    };
    let gate = Arc::new(Gate::default());
    let release = gate.arm_scoped();
    *controller.copy_publication_gate.lock().unwrap() = Some(gate.clone());
    let mut worker = controller.clone();
    worker.execution = None;
    let id = source.id.clone();
    let fork = tokio::spawn(async move {
        worker
            .fork_session(&id, None, revision, &MessageId::new("next"))
            .await
    });
    tokio::task::spawn_blocking(move || gate.wait_entered())
        .await
        .unwrap();
    assert!(matches!(
        controller
            .delete_session(&source.id, &preview.target_revision)
            .await
            .unwrap(),
        SessionDeleteResult::Blocked { .. }
    ));
    drop(release);
    let destination = fork.await.unwrap().unwrap().session;
    assert_eq!(
        std::fs::read(&files[0].path).unwrap_err().kind(),
        io::ErrorKind::NotFound
    );
    delete(&controller, &destination.id).await;
    assert!(Path::new(&files[0].path).parent().unwrap().exists());
    let gate = Arc::new(Gate::default());
    let release = gate.arm_scoped();
    controller.install_delete_cleanup_gate(gate.clone());
    let worker = controller.clone();
    let id = source.id.clone();
    let deletion =
        tokio::spawn(async move { worker.delete_session(&id, &preview.target_revision).await });
    tokio::task::spawn_blocking(move || gate.wait_entered())
        .await
        .unwrap();
    assert!(
        controller
            .fork_session(&source.id, None, revision, &MessageId::new("next"))
            .await
            .is_err()
    );
    assert!(Path::new(&files[0].path).parent().unwrap().exists());
    deletion.abort();
    drop(release);
    assert!(deletion.await.unwrap_err().is_cancelled());
    manager.shutdown_workspace_machine().await.unwrap();
    drop(controller);
    drop(manager);
    let manager = open_manager(root.path());
    assert!(matches!(
        manager
            .session_controller()
            .recover_deletion(&source.id)
            .await,
        SessionDeleteResult::Deleted { .. }
    ));
    assert!(!Path::new(&files[0].path).parent().unwrap().exists());
}

#[tokio::test]
async fn uploads_cannot_nest_inside_another_sessions_cleanup_root() {
    let root = tempdir().unwrap();
    let workspace = tempdir().unwrap();
    let manager = open_manager(root.path());
    let controller = manager.session_controller();
    let a = create_session(&manager, workspace.path()).await;
    let owned = controller
        .upload(&a.id, None, vec![file("outer", b"owned")])
        .await
        .unwrap();
    let nested_workspace = Path::new(&owned[0].path).parent().unwrap();
    let b = create_session(&manager, nested_workspace).await;
    assert!(
        controller
            .upload(&b.id, None, vec![file("nested", b"forbidden")])
            .await
            .is_err()
    );
    assert!(
        controller
            .catalog
            .lock()
            .await
            .upload_registry(&b.id)
            .unwrap()
            .allocations
            .is_empty()
    );
    delete(&controller, &a.id).await;
    assert!(controller.read_session(&b.id).await.is_ok());
    delete(&controller, &b.id).await;
    assert!(workspace.path().is_dir());
}

#[tokio::test]
async fn branch_publication_faults_preserve_commit_semantics_and_only_discard_private_nodes() {
    for after_rename in [false, true] {
        let root = tempdir().unwrap();
        let workspace = tempdir().unwrap();
        let manager = open_manager(root.path());
        let controller = manager.session_controller();
        let source = create_session(&manager, workspace.path()).await;
        let other = create_session(&manager, workspace.path()).await;
        let source_files = controller
            .upload(&source.id, None, vec![file("source", b"source")])
            .await
            .unwrap();
        let other_files = controller
            .upload(&other.id, None, vec![file("other", b"other")])
            .await
            .unwrap();
        let access = controller.acquire_session(&source.id, None).await.unwrap();
        let store = SqliteConversationStore::open(
            source.active_conversation_id.clone(),
            &access.database_path,
        )
        .unwrap();
        store
            .append_canonical(&user("first", &source_files))
            .unwrap();
        store.append_canonical(&user("boundary", &[])).unwrap();
        let revision = store.load_head().unwrap().revision;
        let conversations = access.allocation_path.parent().unwrap().to_path_buf();
        drop(store);
        drop(access);
        let before = controller.read_session(&source.id).await.unwrap();
        let existing = std::fs::read_dir(&conversations)
            .unwrap()
            .map(|e| e.unwrap().path())
            .collect::<Vec<_>>();
        let gate = Arc::new(Gate::default());
        let release = gate.arm_scoped();
        *controller.copy_publication_gate.lock().unwrap() = Some(gate.clone());
        let worker = controller.clone();
        let id = source.id.clone();
        let node = source.active_node.clone();
        let branch = tokio::spawn(async move {
            worker
                .branch_session_node(&id, &node, revision, &MessageId::new("boundary"))
                .await
        });
        tokio::task::spawn_blocking(move || gate.wait_entered())
            .await
            .unwrap();
        let staged = std::fs::read_dir(&conversations)
            .unwrap()
            .map(|e| e.unwrap().path())
            .find(|p| !existing.contains(p))
            .unwrap();
        assert!(controller.catalog.try_lock().is_ok());
        if after_rename {
            controller
                .catalog
                .lock()
                .await
                .arm_write_fault_after_rename();
        } else {
            controller
                .catalog
                .lock()
                .await
                .arm_write_fault_before_rename();
        }
        drop(release);
        let result = branch.await.unwrap();
        if after_rename {
            let result = result.unwrap();
            assert!(result.durability_diagnostic.is_some());
            assert_eq!(result.session.node_count, 2);
            assert!(staged.exists());
        } else {
            assert!(matches!(
                result,
                Err(SessionError::CatalogCommit {
                    error: super::super::CatalogCommitError::NotCommitted { .. }
                })
            ));
            assert_eq!(controller.read_session(&source.id).await.unwrap(), before);
            assert!(!staged.exists());
            assert_eq!(
                std::fs::read_dir(&conversations).unwrap().count(),
                existing.len()
            );
        }
        assert_eq!(std::fs::read(&source_files[0].path).unwrap(), b"source");
        assert_eq!(std::fs::read(&other_files[0].path).unwrap(), b"other");
        assert!(controller.read_session(&other.id).await.is_ok());
        assert!(
            controller
                .catalog
                .lock()
                .await
                .document
                .private_sessions
                .is_empty()
        );
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn restored_editor_uploads_are_ordered_owned_and_prepared_before_publication() {
    for tree in [false, true] {
        let root = tempdir().unwrap();
        let workspace = tempdir().unwrap();
        let manager = open_manager(root.path());
        let controller = manager.session_controller();
        let source = create_session(&manager, workspace.path()).await;
        let files = controller
            .upload(&source.id, None, vec![file("A", b"A"), file("B", b"B")])
            .await
            .unwrap();
        let body = "\n Please analyze it.  \r\n";
        let content = vec![
            UserContentBlock::UploadedFile(files[0].file.clone()),
            UserContentBlock::Text(crate::message::content::TextBlock { text: body.into() }),
            UserContentBlock::UploadedFile(files[1].file.clone()),
        ];
        let access = controller.acquire_session(&source.id, None).await.unwrap();
        let store = SqliteConversationStore::open(
            source.active_conversation_id.clone(),
            &access.database_path,
        )
        .unwrap();
        let MessageBlock::User(mut input) = user("boundary", &[]) else {
            unreachable!()
        };
        input.content = content.clone();
        store.append_canonical(&MessageBlock::User(input)).unwrap();
        let revision = store.load_head().unwrap().revision;
        drop(store);
        drop(access);
        let gate = Arc::new(Gate::default());
        let release = gate.arm_scoped();
        *controller.copy_publication_gate.lock().unwrap() = Some(gate.clone());
        let worker = controller.clone();
        let id = source.id.clone();
        let node = source.active_node.clone();
        let fork = tokio::spawn(async move {
            worker
                .copy_lineage(
                    &id,
                    Some(&node),
                    revision,
                    &MessageId::new("boundary"),
                    tree,
                    crate::local_runtime::session::LineageSide::Before,
                )
                .await
        });
        tokio::task::spawn_blocking(move || gate.wait_entered())
            .await
            .unwrap();
        let destination = if tree {
            source.id.clone()
        } else {
            pending_destination(&controller).await
        };
        for f in &files {
            assert!(file_path(workspace.path(), &f.file.batch_id, &f.file.name).exists());
        }
        assert_eq!(
            controller
                .list_sessions(None, 0, 20)
                .await
                .unwrap()
                .sessions
                .len(),
            1
        );
        drop(release);
        let result = fork.await.unwrap().unwrap();
        let editor = result.editor_content.unwrap();
        let [
            UserInputBlock::Upload(a),
            UserInputBlock::Text(text),
            UserInputBlock::Upload(b),
        ] = &editor[..]
        else {
            panic!("exact restored order");
        };
        assert_eq!(text.text, body);
        assert_eq!(a.session_id, destination);
        assert_eq!(b.session_id, destination);
        if !tree {
            assert!(
                controller
                    .uploaded_content(&destination, &[files[0].receipt.clone()])
                    .await
                    .is_err()
            );
            delete(&controller, &source.id).await;
        }
        assert_eq!(
            controller
                .uploaded_content(&destination, &[a.clone(), b.clone()])
                .await
                .unwrap(),
            vec![content[0].clone(), content[2].clone()]
        );
        for f in &files {
            assert_eq!(
                std::fs::read(file_path(workspace.path(), &f.file.batch_id, &f.file.name)).unwrap(),
                f.file.name.as_bytes()
            );
        }
        assert_eq!(
            std::fs::read_dir(workspace.path().join(".agents/uploads"))
                .unwrap()
                .count(),
            1
        );
    }
}

#[tokio::test]
async fn a_truncated_upload_carrier_keeps_a_failed_claim_without_receipts() {
    use std::io::{Seek as _, Write as _};
    let root = tempdir().unwrap();
    let workspace = tempdir().unwrap();
    let manager = open_manager(root.path());
    let controller = manager.session_controller();
    let session = create_session(&manager, workspace.path()).await;
    let mut carrier = tempfile::tempfile().unwrap();
    carrier.write_all(b"short").unwrap();
    carrier.rewind().unwrap();
    let operation = "a".repeat(32);
    assert!(
        controller
            .upload_correlated(
                &session.id,
                None,
                operation.clone(),
                vec![UploadFile {
                    name: "short.txt".into(),
                    data: UploadData::File {
                        file: carrier,
                        size: 6
                    },
                }]
            )
            .await
            .is_err()
    );
    assert_eq!(
        controller
            .upload_status(&session.id, &operation)
            .await
            .unwrap(),
        UploadOutcome::Failed
    );
    let registry = controller
        .catalog
        .lock()
        .await
        .upload_registry(&session.id)
        .unwrap();
    let batch = registry.allocations.keys().next().unwrap();
    let path = file_path(workspace.path(), batch, "short.txt");
    assert_eq!(std::fs::read(&path).unwrap(), b"short");
    assert!(registry.receipts(&session.id, batch).is_err());
    delete(&controller, &session.id).await;
    assert!(!path.exists());
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn interrupted_owned_upload_is_reclaimed_after_restart() {
    let root = tempdir().unwrap();
    let workspace = tempdir().unwrap();
    let manager = open_manager(root.path());
    let controller = manager.session_controller();
    let id = create_session(&manager, workspace.path()).await.id;
    let gate = Arc::new(Gate::default());
    let release = gate.arm_scoped();
    *controller.upload_commit_gate.lock().unwrap() = Some(gate.clone());
    let worker = controller.clone();
    let addressed = id.clone();
    let upload = tokio::spawn(async move {
        worker
            .upload(&addressed, None, vec![file("interrupted", b"bytes")])
            .await
    });
    tokio::task::spawn_blocking(move || gate.wait_entered())
        .await
        .unwrap();
    upload.abort();
    assert!(upload.await.unwrap_err().is_cancelled());
    drop(release);
    manager.shutdown_workspace_machine().await.unwrap();
    drop(controller);
    drop(manager);
    let manager = open_manager(root.path());
    let controller = manager.session_controller();
    let registry = controller
        .catalog
        .lock()
        .await
        .upload_registry(&id)
        .unwrap();
    let (batch, allocation) = registry.allocations.iter().next().unwrap();
    assert_eq!(allocation.state, UploadState::Writing);
    let path = file_path(workspace.path(), batch, "interrupted");
    assert_eq!(std::fs::read(&path).unwrap(), b"bytes");
    assert!(
        registry
            .inherit(&[UploadedFileRef {
                batch_id: batch.clone(),
                name: "interrupted".into()
            }])
            .is_err()
    );
    delete(&controller, &id).await;
    assert!(!path.exists());
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn ready_registry_commit_failure_never_issues_a_receipt() {
    let root = tempdir().unwrap();
    let workspace = tempdir().unwrap();
    let manager = open_manager(root.path());
    let controller = manager.session_controller();
    let id = create_session(&manager, workspace.path()).await.id;
    let gate = Arc::new(Gate::default());
    let release = gate.arm_scoped();
    *controller.upload_commit_gate.lock().unwrap() = Some(gate.clone());
    let worker = controller.clone();
    let upload_id = id.clone();
    let upload = tokio::spawn(async move {
        worker
            .upload(&upload_id, None, vec![file("synced.txt", b"complete")])
            .await
    });
    tokio::task::spawn_blocking(move || gate.wait_entered())
        .await
        .unwrap();
    controller
        .catalog
        .lock()
        .await
        .arm_write_fault_before_rename();
    drop(release);
    assert!(matches!(
        upload.await.unwrap(),
        Err(SessionError::CatalogCommit {
            error: super::super::CatalogCommitError::NotCommitted { .. }
        })
    ));
    *controller.upload_commit_gate.lock().unwrap() = None;
    let registry = controller
        .catalog
        .lock()
        .await
        .upload_registry(&id)
        .unwrap();
    let [(batch, allocation)] = registry.allocations.iter().collect::<Vec<_>>()[..] else {
        panic!("exactly one durable claim");
    };
    assert_eq!(
        allocation.state,
        UploadState::Failed {
            owns_directory: true
        }
    );
    assert_eq!(
        controller
            .upload_status(&id, allocation.operation_id.as_ref().unwrap())
            .await
            .unwrap(),
        UploadOutcome::Failed
    );
    assert_eq!(
        std::fs::read(file_path(workspace.path(), batch, "synced.txt")).unwrap(),
        b"complete"
    );
    assert!(registry.receipts(&id, batch).is_err());
    let receipt = UploadReceipt {
        session_id: id.clone(),
        batch_id: batch.clone(),
        token: allocation.files[0].token.clone(),
        name: allocation.files[0].name.clone(),
    };
    assert!(controller.uploaded_content(&id, &[receipt]).await.is_err());
}

#[tokio::test]
async fn declared_path_substitution_during_materialization_never_commits_ready() {
    for component in ["workspace", ".agents", "uploads", "batch"] {
        let root = tempdir().unwrap();
        let holder = tempdir().unwrap();
        let workspace = holder.path().join("workspace");
        std::fs::create_dir(&workspace).unwrap();
        let manager = open_manager(root.path());
        let controller = manager.session_controller();
        let id = create_session(&manager, &workspace).await.id;
        let owned = workspace.join(".agents/uploads");
        let parked = holder.path().join("parked");
        let (declared, target, base) = (owned.clone(), parked.clone(), workspace.clone());
        arm_checkpoint("after Client writes", move || {
            let batch = std::fs::read_dir(&declared)?.next().unwrap()?.file_name();
            let moved = match component {
                "workspace" => base,
                ".agents" => base.join(".agents"),
                "uploads" => base.join(".agents/uploads"),
                _ => declared.join(&batch),
            };
            std::fs::rename(moved, target)?;
            std::fs::create_dir_all(declared.join(batch))
        });
        let error = controller
            .upload(&id, None, vec![file("payload.txt", b"retained")])
            .await
            .unwrap_err();
        assert!(checkpoint_consumed(), "{component}");
        assert!(
            matches!(&error, SessionError::Catalog { .. }),
            "{component}: {error}"
        );
        let registry = controller
            .catalog
            .lock()
            .await
            .upload_registry(&id)
            .unwrap();
        let [(batch, allocation)] = registry.allocations.iter().collect::<Vec<_>>()[..] else {
            panic!("{component}: exactly one durable claim");
        };
        assert_ne!(allocation.state, UploadState::Ready, "{component}");
        assert_eq!(
            controller
                .upload_status(&id, allocation.operation_id.as_ref().unwrap())
                .await
                .unwrap(),
            UploadOutcome::Failed
        );
        assert!(registry.receipts(&id, batch).is_err(), "{component}");
        let suffix = match component {
            "workspace" => Path::new(".agents/uploads").join(batch),
            ".agents" => Path::new("uploads").join(batch),
            "uploads" => PathBuf::from(batch),
            _ => PathBuf::new(),
        };
        assert_eq!(
            std::fs::read(parked.join(suffix).join("payload.txt")).unwrap(),
            b"retained"
        );
        assert_eq!(
            std::fs::read_dir(owned.join(batch)).unwrap().count(),
            0,
            "{component}: the substituted tree is never adopted"
        );
    }
}

#[test]
fn workspace_policy_rejects_relative_and_traversal_paths() {
    let root = tempdir().unwrap();
    assert!(validate_workspace(Path::new("relative")).is_err());
    assert!(validate_workspace(&root.path().join("../bad")).is_err());
}

#[tokio::test]
async fn the_client_materializes_private_file_and_directory_modes() {
    let root = tempdir().unwrap();
    let workspace = tempdir().unwrap();
    let manager = open_manager(root.path());
    let session = create_session(&manager, workspace.path()).await;
    let result = manager
        .session_controller()
        .upload(&session.id, None, vec![file("payload.txt", &[42; 4096])])
        .await
        .unwrap();
    let leaf = Path::new(&result[0].path);
    let mode = |path: &Path| std::fs::metadata(path).unwrap().permissions().mode() & 0o777;
    assert_eq!(mode(leaf), 0o600);
    assert_eq!(mode(leaf.parent().unwrap()), 0o700);
}

#[test]
fn generic_files_have_no_product_count_or_byte_cap() {
    let metadata = |sizes: &[usize]| {
        sizes
            .iter()
            .enumerate()
            .map(|(i, size)| UploadMetadata {
                name: format!("document-{i}.md"),
                size: *size,
            })
            .collect::<Vec<_>>()
    };
    assert!(validate_metadata(&metadata(&vec![100 * 1024 * 1024; 32])).is_ok());
    assert!(validate_metadata(&metadata(&[usize::MAX])).is_ok());
    assert!(validate_metadata(&metadata(&[usize::MAX, 1])).is_err());
    assert!(validate_metadata(&[]).is_err());
}

#[tokio::test]
async fn deletion_loses_to_native_upload_exclusion_at_each_materialization_boundary() {
    for stage in [
        "allocation claim",
        "batch directory",
        "file write",
        "after Client writes",
    ] {
        let root = tempdir().unwrap();
        let workspace = tempdir().unwrap();
        let manager = open_manager(root.path());
        let controller = manager.session_controller();
        let id = create_session(&manager, workspace.path()).await.id;
        let (entered, observed) = tokio::sync::oneshot::channel();
        let (release, released) = std::sync::mpsc::sync_channel(0);
        arm_checkpoint(stage, move || {
            entered.send(()).unwrap();
            released.recv().unwrap();
            Ok(())
        });
        let operation = "a".repeat(32);
        let upload = controller.upload_correlated(
            &id,
            None,
            operation.clone(),
            vec![file("document.md", b"# durable document")],
        );
        let deletion = async {
            observed.await.unwrap();
            let registry = controller
                .catalog
                .lock()
                .await
                .upload_registry(&id)
                .unwrap();
            let (batch, _) = registry.allocations.iter().next().unwrap();
            assert!(registry.receipts(&id, batch).is_err(), "{stage}");
            assert_eq!(
                controller.upload_status(&id, &operation).await.unwrap(),
                UploadOutcome::Unresolved
            );
            let SessionDeleteResult::Preview { preview } = controller.delete_preview(&id).await
            else {
                panic!("read-only preview")
            };
            assert!(
                matches!(
                    controller
                        .delete_session(&id, &preview.target_revision)
                        .await
                        .unwrap(),
                    SessionDeleteResult::Blocked {
                        reason: super::super::deletion::DeletionBlocker::ResourceConflict,
                        ..
                    }
                ),
                "{stage}"
            );
            release.send(()).unwrap();
        };
        let (result, ()) = tokio::join!(upload, deletion);
        assert!(checkpoint_consumed(), "{stage} was not consumed");
        let files = result.unwrap();
        assert_eq!(
            controller.upload_status(&id, &operation).await.unwrap(),
            UploadOutcome::Ready { files }
        );
        delete(&controller, &id).await;
        assert!(
            controller
                .upload_correlated(&id, None, "b".repeat(32), vec![file("late.md", b"late")])
                .await
                .is_err()
        );
        assert!(
            std::fs::read_dir(workspace.path().join(".agents/uploads"))
                .unwrap()
                .next()
                .is_none()
        );
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn post_materialization_verification_failure_is_durable_failed_and_retryable() {
    let root = tempdir().unwrap();
    let workspace = tempdir().unwrap();
    let manager = open_manager(root.path());
    let controller = manager.session_controller();
    let id = create_session(&manager, workspace.path()).await.id;
    let gate = Arc::new(Gate::default());
    let release = gate.arm_scoped();
    *controller.upload_verify_gate.lock().unwrap() = Some(gate.clone());
    let worker = controller.clone();
    let addressed = id.clone();
    let operation = "b".repeat(32);
    let correlation = operation.clone();
    let upload = tokio::spawn(async move {
        worker
            .upload_correlated(
                &addressed,
                None,
                correlation,
                vec![file("verified.txt", b"synced")],
            )
            .await
    });
    tokio::task::spawn_blocking(move || gate.wait_entered())
        .await
        .unwrap();
    let registry = controller
        .catalog
        .lock()
        .await
        .upload_registry(&id)
        .unwrap();
    let batch = registry.allocations.keys().next().unwrap();
    let path = file_path(workspace.path(), batch, "verified.txt");
    std::fs::remove_file(&path).unwrap();
    std::fs::create_dir(&path).unwrap();
    drop(release);
    assert!(upload.await.unwrap().is_err());
    *controller.upload_verify_gate.lock().unwrap() = None;
    assert_eq!(
        controller.upload_status(&id, &operation).await.unwrap(),
        UploadOutcome::Failed
    );
    let registry = controller
        .catalog
        .lock()
        .await
        .upload_registry(&id)
        .unwrap();
    assert!(registry.receipts(&id, batch).is_err());
    assert_eq!(
        registry.allocations[batch].state,
        UploadState::Failed {
            owns_directory: true
        }
    );
    controller
        .upload_correlated(
            &id,
            None,
            "c".repeat(32),
            vec![file("retry.txt", b"explicit retry")],
        )
        .await
        .unwrap();
    assert_eq!(
        controller
            .catalog
            .lock()
            .await
            .upload_registry(&id)
            .unwrap()
            .allocations
            .len(),
        2
    );
    manager.shutdown_workspace_machine().await.unwrap();
    drop(controller);
    drop(manager);
    let reopened = SessionController::open(root.path()).unwrap();
    assert_eq!(
        reopened.upload_status(&id, &operation).await.unwrap(),
        UploadOutcome::Failed
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn ready_publication_durability_uncertainty_is_never_reclassified_failed() {
    let root = tempdir().unwrap();
    let workspace = tempdir().unwrap();
    let manager = open_manager(root.path());
    let controller = manager.session_controller();
    let id = create_session(&manager, workspace.path()).await.id;
    let gate = Arc::new(Gate::default());
    let release = gate.arm_scoped();
    *controller.upload_commit_gate.lock().unwrap() = Some(gate.clone());
    let worker = controller.clone();
    let addressed = id.clone();
    let upload = tokio::spawn(async move {
        worker
            .upload_correlated(
                &addressed,
                None,
                "d".repeat(32),
                vec![file("ready.txt", b"synced")],
            )
            .await
    });
    tokio::task::spawn_blocking(move || gate.wait_entered())
        .await
        .unwrap();
    controller
        .catalog
        .lock()
        .await
        .arm_write_fault_after_rename();
    drop(release);
    assert!(
        matches!(
            upload.await.unwrap(),
            Err(SessionError::CatalogCommit {
                error: super::super::CatalogCommitError::CommittedButDurabilityUncertain { .. }
            })
        ),
        "fault consumed at ready publication"
    );
    let registry = controller
        .catalog
        .lock()
        .await
        .upload_registry(&id)
        .unwrap();
    let (batch, allocation) = registry.allocations.iter().next().unwrap();
    assert_eq!(allocation.state, UploadState::Ready);
    assert_eq!(
        controller
            .upload_status(&id, &"d".repeat(32))
            .await
            .unwrap(),
        UploadOutcome::Ready {
            files: registry.receipts(&id, batch).unwrap()
        }
    );
}

#[tokio::test]
async fn catalog_reopen_rejects_path_only_upload_claims() {
    let root = tempdir().unwrap();
    let workspace = tempdir().unwrap();
    let controller = SessionController::open(root.path()).unwrap();
    let id = controller
        .create_session(settings(workspace.path()))
        .await
        .unwrap()
        .session
        .id;
    drop(controller);

    let path = root.path().join("sessions/catalog.json");
    let mut document: serde_json::Value =
        serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
    let allocations = &mut document["sessions"][id.as_str()]["uploads"]["allocations"];
    allocations["invalid"] =
        serde_json::json!({"workspace":workspace.path(),"files":[],"ready":true,"failed":false});
    std::fs::write(path, serde_json::to_vec(&document).unwrap()).unwrap();
    assert!(SessionController::open(root.path()).is_err());
}

#[tokio::test]
async fn catalog_reopen_validates_durable_upload_admission_bounds() {
    let root = tempdir().unwrap();
    let workspace = tempdir().unwrap();
    let manager = open_manager(root.path());
    let controller = manager.session_controller();
    let id = create_session(&manager, workspace.path()).await.id;
    let uploaded = controller
        .upload(&id, None, vec![file("original", b"mutable")])
        .await
        .unwrap();
    manager.shutdown_workspace_machine().await.unwrap();
    drop(controller);
    drop(manager);
    let path = root.path().join("sessions/catalog.json");
    let original: serde_json::Value =
        serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
    let batch = &uploaded[0].receipt.batch_id;
    for name in ["../escape", "CON.txt", "trim.", "a:b"] {
        let mut document = original.clone();
        document["sessions"][id.as_str()]["uploads"]["allocations"][batch]["files"][0]["name"] =
            name.into();
        std::fs::write(&path, serde_json::to_vec(&document).unwrap()).unwrap();
        assert!(SessionController::open(root.path()).is_err(), "{name}");
    }
    for (sizes, valid) in [
        (vec![], false),
        (vec![usize::MAX, 1], false),
        (vec![100 * 1024 * 1024; 32], true),
        (vec![0; 32], true),
    ] {
        let mut document = original.clone();
        let files =
            &mut document["sessions"][id.as_str()]["uploads"]["allocations"][batch]["files"];
        let template = files[0].clone();
        *files = serde_json::Value::Array(
            sizes
                .iter()
                .enumerate()
                .map(|(index, size)| {
                    let mut entry = template.clone();
                    entry["name"] = format!("entry-{index}").into();
                    entry["token"] = identity().unwrap().into();
                    entry["admitted_bytes"] = (*size).into();
                    entry
                })
                .collect(),
        );
        std::fs::write(&path, serde_json::to_vec(&document).unwrap()).unwrap();
        let reopened = SessionController::open(root.path());
        assert_eq!(reopened.is_ok(), valid, "admitted sizes {sizes:?}");
        if let Err(error) = reopened {
            assert!(matches!(error, super::super::SessionError::Catalog { .. }));
        }
    }
    std::fs::write(&path, serde_json::to_vec(&original).unwrap()).unwrap();
    std::fs::write(&uploaded[0].path, b"changed after admission").unwrap();
    let reopened = SessionController::open(root.path()).unwrap();
    let registry = reopened.catalog.lock().await.upload_registry(&id).unwrap();
    assert_eq!(registry.allocations[batch].files[0].admitted_bytes, 7);
}
