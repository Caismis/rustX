use super::*;
use uuid::Uuid;

async fn create(
    manager: &SessionRuntimeManager,
    operation: Uuid,
) -> io::Result<crate::local_runtime::environment::workspaces::WorkspaceRegistration> {
    manager
        .create_managed_workspace("owner".into(), operation, None, "Independent".into(), None)
        .await
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn managed_workspace_recovers_process_exit() {
    let operation = Uuid::from_u128(123);
    let open = |root: &Path| {
        let home = root.join("home");
        let runtime = root.join("runtime");
        std::fs::create_dir_all(home.join("rustx")).unwrap();
        std::fs::create_dir_all(&runtime).unwrap();
        workspace_manager(SessionController::open(&runtime).unwrap(), home, runtime)
    };
    if let Some(root) = std::env::var_os("RUSTX_TEST_WORKSPACE_ROOT") {
        let manager = open(Path::new(&root));
        create(&manager, operation).await.unwrap();
        panic!("creation checkpoint was not reached");
    }

    for phase in ["reserved", "staged", "published", "registered"] {
        let root = tempfile::tempdir().unwrap();
        let exit = std::process::Command::new(std::env::current_exe().unwrap())
            .arg("managed_workspace_recovers_process_exit")
            .env("RUSTX_TEST_WORKSPACE_ROOT", root.path())
            .env("RUSTX_TEST_EXIT_WORKSPACE_PHASE", phase)
            .status()
            .unwrap();
        assert_eq!(exit.code(), Some(79), "{phase}");
        let manager = open(root.path());
        let (left, right) = tokio::join!(create(&manager, operation), create(&manager, operation));
        let row = left.unwrap();
        assert_eq!(row.id, right.unwrap().id);
        assert_eq!(
            manager
                .lookup_workspace_creation("owner", operation)
                .unwrap()
                .unwrap()
                .id,
            row.id
        );
        assert!(
            manager
                .lookup_workspace_creation("other", operation)
                .unwrap()
                .is_none()
        );
        assert!(
            manager
                .create_managed_workspace("owner".into(), operation, None, "Changed".into(), None)
                .await
                .is_err()
        );
        assert_eq!(
            std::fs::read_dir(row.path.parent().unwrap())
                .unwrap()
                .count(),
            1
        );
        assert_eq!(manager.list_workspaces().unwrap().len(), 1);
        manager.delete_managed_workspace(row.id).await.unwrap();
        assert!(!row.path.exists());
        assert!(create(&manager, operation).await.is_err());
        assert_eq!(
            manager
                .lookup_workspace_creation("owner", operation)
                .unwrap_err()
                .kind(),
            io::ErrorKind::NotFound
        );
        manager.shutdown_workspace_machine().await.unwrap();
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn managed_workspace_template_and_session_admission() {
    let (root, manager, _) = fixture(0).await;
    let path = root.path().join("workspace");
    std::fs::write(path.join("AGENTS.md"), "independent").unwrap();
    std::fs::write(path.join("project"), "do not copy").unwrap();
    manager
        .seed_workspaces(std::slice::from_ref(&path))
        .await
        .unwrap();
    let source = manager.list_workspaces().unwrap().pop().unwrap();
    assert!(source.template_eligible);
    assert!(manager.delete_managed_workspace(source.id).await.is_err());
    let (_, revision) = manager.inspect_workspace_template(source.id).await.unwrap();
    let derive = || {
        manager.create_managed_workspace(
            "owner".into(),
            Uuid::now_v7(),
            Some(source.id),
            "derived".into(),
            Some(revision.clone()),
        )
    };
    let first = derive().await.unwrap();
    let second = derive().await.unwrap();
    assert_ne!(first.id, second.id);
    assert!(!first.template_eligible);
    assert!(
        manager
            .set_workspace_eligibility(first.id, true, None)
            .await
            .is_err()
    );
    assert!(
        manager
            .set_workspace_eligibility(first.id, true, Some(revision.clone()))
            .await
            .unwrap()
            .template_eligible
    );
    manager.remove_workspace(source.id).await.unwrap();
    std::fs::remove_dir_all(path).unwrap();
    for row in [&first, &second] {
        assert_eq!(
            std::fs::read_to_string(row.path.join("AGENTS.md")).unwrap(),
            "independent"
        );
        assert!(!row.path.join("project").exists());
    }
    let session = SessionId::generate();
    let Claim::Create(slot) = manager
        .execution
        .claim(&session, first.path.clone())
        .unwrap()
    else {
        panic!("new slot")
    };
    assert_eq!(
        manager
            .delete_managed_workspace(first.id)
            .await
            .unwrap_err()
            .kind(),
        io::ErrorKind::WouldBlock
    );
    slot.close_admission(None);
    manager.execution.retire_claim(&session, Some(&slot));
    manager.delete_managed_workspace(first.id).await.unwrap();
    let nested = second.path.join("nested");
    std::fs::create_dir(&nested).unwrap();
    manager
        .sessions
        .create_session(SessionPersistentState::from_input(
            &SessionConfigInput::new(nested),
        ))
        .await
        .unwrap();
    assert_eq!(
        manager
            .delete_managed_workspace(second.id)
            .await
            .unwrap_err()
            .kind(),
        io::ErrorKind::WouldBlock
    );
    manager.remove_workspace(second.id).await.unwrap();
    assert!(second.path.exists());
    manager
        .seed_workspaces(std::slice::from_ref(&second.path))
        .await
        .unwrap();
    let registered = manager.list_workspaces().unwrap().pop().unwrap();
    assert_ne!(registered.id, second.id);
    assert!(registered.operation_id.is_none());
    assert!(
        manager
            .delete_managed_workspace(registered.id)
            .await
            .is_err()
    );
    assert!(second.path.is_dir());
    manager.shutdown_workspace_machine().await.unwrap();
}
