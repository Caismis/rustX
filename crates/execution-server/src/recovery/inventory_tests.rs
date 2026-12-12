use super::{tests::fixture, *};
use rustx_execution_protocol::{Admission, SessionId};
use std::os::unix::fs::OpenOptionsExt as _;

#[test]
fn only_eof_clears_a_workspace_after_4096_entries() {
    let (root, directory, admission) = fixture();
    let pending = root.path().join(DIRECTORY);
    let name = marker_name(&admission.session);
    let bytes = serde_json::to_vec(&admission).unwrap();
    publish_marker(&directory, &name, &bytes, || Ok(())).unwrap();
    for i in 0..4097 {
        File::create(pending.join(format!("{i}.proof"))).unwrap();
    }
    let other = root.path().join("other-workspace");
    assert!(!RecoveryFence::workspace_pending(root.path(), &other).unwrap());
    assert!(RecoveryFence::session_pending(root.path(), &admission.session).unwrap());
    assert!(
        !RecoveryFence::workspace_pending_except(
            root.path(),
            &admission.workspace,
            &[admission.session.as_str()],
            || Ok(())
        )
        .unwrap()
    );

    // readdir order is unspecified. Put the only match, then a read error,
    // in position 4097 of the same consumer's input.
    let prefix = || {
        (0..4096).map(|i| {
            let non_marker = [
                STAGED_OWNER,
                PUBLICATION_LOCK,
                "linux.authority",
                "linux.proof",
            ][i % 4];
            marker_matches(&directory, non_marker.as_ref(), &admission.workspace, &[])
        })
    };
    let last =
        std::iter::once_with(|| marker_matches(&directory, &name, &admission.workspace, &[]));
    assert!(scan_inventory(prefix().chain(last), || Ok(())).unwrap());
    let error = std::iter::once(Err(io::ErrorKind::PermissionDenied.into()));
    assert_eq!(
        scan_inventory(prefix().chain(error), || Ok(()))
            .unwrap_err()
            .kind(),
        io::ErrorKind::PermissionDenied
    );
}

#[test]
fn cancellation_while_waiting_for_a_writer_does_not_clear() {
    let (root, directory, admission) = fixture();
    let _writer = inventory_writer(&directory).unwrap();
    let mut started = false;
    let error =
        RecoveryFence::workspace_pending_except(root.path(), &admission.workspace, &[], || {
            if started {
                return Err(io::ErrorKind::Interrupted.into());
            }
            started = true;
            Ok(())
        })
        .unwrap_err();
    assert_eq!(error.kind(), io::ErrorKind::Interrupted);
}

#[test]
fn cancellation_preserves_marker_and_proof_until_exact_settlement() {
    let (root, directory, admission) = fixture();
    let pending = root.path().join(DIRECTORY);
    let name = marker_name(&admission.session);
    let bytes = serde_json::to_vec(&admission).unwrap();
    publish_marker(&directory, &name, &bytes, || Ok(())).unwrap();
    let domain = domain::DomainKey::new(pending.clone(), &bytes);
    let grant = domain.arm(&directory).unwrap();
    File::options()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(grant.receipt())
        .unwrap()
        .write_all(grant.token())
        .unwrap();
    for i in 0..INVENTORY_BATCH_ENTRIES {
        File::create(pending.join(format!("{i}.other"))).unwrap();
    }
    let mut checkpoints = 0;
    let error = RecoveryFence::workspace_pending_except(
        root.path(),
        &root.path().join("other"),
        &[],
        || {
            checkpoints += 1;
            if checkpoints == 3 {
                return Err(io::ErrorKind::Interrupted.into());
            }
            Ok(())
        },
    )
    .unwrap_err();
    assert_eq!(error.kind(), io::ErrorKind::Interrupted);
    assert_eq!(std::fs::read(pending.join(&name)).unwrap(), bytes);
    assert!(domain.proved(&directory).unwrap());
    assert!(RecoveryFence::workspace_pending(root.path(), &admission.workspace).unwrap());
    RecoveryFence::require_session_settled(root.path(), &admission.session).unwrap();
    assert!(!grant.receipt().exists());
    assert!(!RecoveryFence::session_pending(root.path(), &admission.session).unwrap());
}

#[test]
fn invalid_owners_never_clear_even_an_unrelated_workspace() {
    let (root, directory, admission) = fixture();
    let other = root.path().join("other-workspace");
    let name = marker_name(&admission.session);
    let path = root.path().join(DIRECTORY).join(&name);
    let mut bytes = serde_json::to_vec(&admission).unwrap();
    bytes.resize(8192, b' ');
    publish_marker(&directory, &name, &bytes, || Ok(())).unwrap();
    assert!(RecoveryFence::workspace_pending(root.path(), &admission.workspace).unwrap());
    bytes.push(b' ');
    assert_eq!(
        publish_marker(&directory, &name, &bytes, || Ok(()))
            .unwrap_err()
            .kind(),
        io::ErrorKind::InvalidData
    );
    let wrong = Admission {
        session: SessionId::new("wrong"),
        ..admission
    };
    for invalid in [bytes, b"{".to_vec(), serde_json::to_vec(&wrong).unwrap()] {
        std::fs::write(&path, &invalid).unwrap();
        assert_eq!(
            RecoveryFence::workspace_pending(root.path(), &other)
                .unwrap_err()
                .kind(),
            io::ErrorKind::InvalidData
        );
        assert_eq!(std::fs::read(&path).unwrap(), invalid);
    }
    std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o000)).unwrap();
    assert!(RecoveryFence::workspace_pending(root.path(), &other).is_err());
    assert!(path.exists());
    std::fs::remove_file(&path).unwrap();
    std::os::unix::fs::symlink("missing", &path).unwrap();
    assert!(RecoveryFence::workspace_pending(root.path(), &other).is_err());
    assert!(path.is_symlink());
}

#[test]
fn publication_is_serialized_after_the_last_batch() {
    let (root, directory, admission) = fixture();
    let pending = root.path().join(DIRECTORY);
    for i in 0..INVENTORY_BATCH_ENTRIES {
        File::create(pending.join(format!("{i}.proof"))).unwrap();
    }
    let name = marker_name(&admission.session);
    let bytes = serde_json::to_vec(&admission).unwrap();
    std::thread::scope(|scope| {
        let mut checkpoints = 0;
        let found =
            RecoveryFence::workspace_pending_except(root.path(), &admission.workspace, &[], || {
                checkpoints += 1;
                if checkpoints == 3 {
                    let (staged, ready) = std::sync::mpsc::sync_channel(0);
                    let (directory, name, bytes) = (&directory, &name, &bytes);
                    scope.spawn(move || {
                        publish_marker(directory, name, bytes, || {
                            assert!(matches!(
                                directory.try_lock(),
                                Err(std::fs::TryLockError::WouldBlock)
                            ));
                            staged.send(()).unwrap();
                            Ok(())
                        })
                        .unwrap();
                    });
                    ready.recv().unwrap();
                }
                if checkpoints >= 3 {
                    assert!(!RecoveryFence::session_pending(
                        root.path(),
                        &admission.session
                    )?);
                }
                Ok(())
            })
            .unwrap();
        assert!(!found);
        assert!(checkpoints >= 4);
    });
    assert!(RecoveryFence::workspace_pending(root.path(), &admission.workspace).unwrap());
}

#[test]
fn stale_cleanup_cannot_unlink_a_replacement() {
    let (root, directory, mut admission) = fixture();
    let old = RecoveryFence::create(root.path(), &admission, std::sync::Weak::new()).unwrap();
    let pending = root.path().join(DIRECTORY);
    for i in 0..INVENTORY_BATCH_ENTRIES {
        File::create(pending.join(format!("{i}.proof"))).unwrap();
    }
    admission.workspace = root.path().join("new");
    let replacement = std::thread::scope(|scope| {
        let mut writer = None;
        let mut checkpoints = 0;
        let found =
            RecoveryFence::workspace_pending_except(root.path(), &admission.workspace, &[], || {
                checkpoints += 1;
                if checkpoints == 3 {
                    let (started, ready) = std::sync::mpsc::sync_channel(0);
                    let (old, directory, root, admission) =
                        (&old, &directory, root.path(), &admission);
                    writer = Some(scope.spawn(move || {
                        assert!(matches!(
                            directory.try_lock(),
                            Err(std::fs::TryLockError::WouldBlock)
                        ));
                        started.send(()).unwrap();
                        old.remove().unwrap();
                        RecoveryFence::create(root, admission, std::sync::Weak::new()).unwrap()
                    }));
                    ready.recv().unwrap();
                }
                if checkpoints >= 3 {
                    old.verify_marker()?;
                }
                Ok(())
            })
            .unwrap();
        assert!(!found);
        writer.unwrap().join().unwrap()
    });
    assert_eq!(old.remove().unwrap_err().kind(), io::ErrorKind::InvalidData);
    assert!(RecoveryFence::workspace_pending(root.path(), &admission.workspace).unwrap());
    replacement.remove().unwrap();
    assert!(!RecoveryFence::workspace_pending(root.path(), &admission.workspace).unwrap());
}
