use super::*;
use base64::Engine as _;
use rustx_execution_protocol::machine::{
    BrowseEntry, DirectoryError, DirectoryIdentity, MAX_BROWSE_ENTRIES,
};
use rustx_execution_protocol::process::{
    OperationId, OperationState, ProcessOperationKey, ProcessProgram, ProcessReply, ProcessRequest,
    ProcessSpec, ProcessStdin, ProcessStream, SettledDisposition, SettledSnapshot,
};
use rustx_execution_protocol::{
    CancelDisposition, DecimalU64, ProcessCancelDisposition, ReadError, WriteExpectation,
};
use rustx_execution_server::{LocalConnection, PhysicalError, UploadBatchCleanup};
use std::os::unix::fs::MetadataExt as _;

#[test]
fn resuming_a_context_requires_retained_identity_and_never_opens_a_missing_context() {
    let rig = rig();
    let workspace = rig.workspace_path.join("workspace");
    fs::create_dir(&workspace).unwrap();
    let (mut old, _wire, mut child) = pair(&rig);
    let id = context_id();
    let proof = old.resolve_directory(&workspace).unwrap();
    let denied = old
        .resume_context(id.clone(), workspace.clone())
        .unwrap_err();
    assert_eq!(denied.kind(), io::ErrorKind::NotConnected);
    old.open_context(id.clone(), workspace.clone(), Some(proof.identity))
        .unwrap();

    rig.binding.disconnect(old.connection_id());
    let data = accept(&rig, &mut child);
    assert!(matches!(
        rig.binding.accept_local(data).unwrap(),
        rustx_execution_server::ChannelAccept::Pending
    ));
    let control = accept(&rig, &mut child);
    let mut recovered = admit_machine_control(&rig, control);
    assert_ne!(old.connection_id(), recovered.connection_id());
    drop(old);
    assert!(recovered.select_context(&id).is_err());
    recovered
        .resume_context(id.clone(), workspace.clone())
        .unwrap();

    fs::rename(&workspace, workspace.with_extension("moved")).unwrap();
    fs::create_dir(&workspace).unwrap();
    assert!(
        recovered
            .resume_context(id.clone(), workspace.clone())
            .is_err()
    );
    recovered.close_context(&id).unwrap();
    assert!(recovered.resume_context(id, workspace).is_err());
    drop(recovered);
    expect_success(&mut child);
}

fn pair(rig: &Rig) -> (LocalConnection, UnixStream, Child) {
    let mut child = spawn_client(rig);
    let data = accept(rig, &mut child);
    let wire = data.try_clone().unwrap();
    assert!(matches!(
        rig.binding.accept_local(data).unwrap(),
        rustx_execution_server::ChannelAccept::Pending
    ));
    let control = accept(rig, &mut child);
    (admit_machine_control(rig, control), wire, child)
}

const BATCH: &str = "550e8400-e29b-41d4-a716-446655440000";

#[test]
fn upload_cleanup_requires_a_canonical_batch_in_the_captured_workspace() {
    let rig = rig();
    let workspace = rig.workspace_path.join("workspace");
    let uploads = workspace.join(".agents/uploads");
    let other = rig.workspace_path.join("other/.agents/uploads").join(BATCH);
    fs::create_dir_all(&other).unwrap();
    fs::create_dir_all(uploads.join(BATCH)).unwrap();
    fs::write(other.join("keep"), b"other").unwrap();
    let (mut connection, _wire, mut child) = pair(&rig);
    let proof = connection.resolve_directory(&workspace).unwrap();
    for invalid in [
        "session",
        "550E8400-E29B-41D4-A716-446655440001",
        "550e8400e29b41d4a716446655440000",
        "550e8400-e29b-71d4-a716-446655440000",
        "550e8400-e29b-41d4-0716-446655440000",
    ] {
        fs::create_dir(uploads.join(invalid)).unwrap();
        assert!(
            connection
                .remove_upload_batch(proof.clone(), invalid.to_owned())
                .is_err()
        );
        assert!(uploads.join(invalid).is_dir());
    }
    assert!(
        connection
            .remove_upload_batch(proof.clone(), format!("../{BATCH}"))
            .is_err()
    );
    connection
        .remove_upload_batch(proof, BATCH.to_owned())
        .unwrap();
    assert!(!uploads.join(BATCH).exists());
    assert!(uploads.join("session").is_dir());
    assert_eq!(fs::read(other.join("keep")).unwrap(), b"other");
    drop(connection);
    expect_success(&mut child);
}

#[test]
fn upload_cleanup_crosses_4097_nodes_and_retries_from_a_missing_batch() {
    let rig = rig();
    let workspace = rig.workspace_path.join("workspace");
    let owned = workspace.join(".agents/uploads").join(BATCH);
    fs::create_dir_all(&owned).unwrap();
    for index in 0..4096 {
        fs::write(owned.join(index.to_string()), b"").unwrap();
    }
    let (mut connection, _wire, mut child) = pair(&rig);
    let proof = connection.resolve_directory(&workspace).unwrap();
    for _ in 0..2 {
        assert_eq!(
            connection
                .remove_upload_batch(proof.clone(), BATCH.to_owned())
                .unwrap(),
            UploadBatchCleanup::Complete
        );
        assert!(!owned.exists());
    }
    drop(connection);
    expect_success(&mut child);
}

#[test]
fn retrying_upload_cleanup_accepts_missing_upload_ancestors() {
    let rig = rig();
    let workspace = rig.workspace_path.join("workspace");
    let agents = workspace.join(".agents");
    let uploads = agents.join("uploads");
    fs::create_dir_all(uploads.join(BATCH)).unwrap();
    let (mut connection, _wire, mut child) = pair(&rig);
    let proof = connection.resolve_directory(&workspace).unwrap();
    assert_eq!(
        connection
            .remove_upload_batch(proof.clone(), BATCH.to_owned())
            .unwrap(),
        UploadBatchCleanup::Complete
    );
    assert!(!uploads.join(BATCH).exists());
    for missing in [uploads, agents] {
        fs::remove_dir(&missing).unwrap();
        assert_eq!(
            connection
                .remove_upload_batch(proof.clone(), BATCH.to_owned())
                .unwrap(),
            UploadBatchCleanup::Complete
        );
        assert!(!missing.exists());
    }
    drop(connection);
    expect_success(&mut child);
}

#[test]
fn upload_cleanup_reports_a_replaced_workspace() {
    let rig = rig();
    let workspace = rig.workspace_path.join("workspace");
    fs::create_dir(&workspace).unwrap();
    let (mut connection, _wire, mut child) = pair(&rig);
    let proof = connection.resolve_directory(&workspace).unwrap();
    fs::rename(&workspace, workspace.with_extension("moved")).unwrap();
    let owned = workspace.join(".agents/uploads").join(BATCH);
    fs::create_dir_all(&owned).unwrap();
    assert_eq!(
        connection
            .remove_upload_batch(proof, BATCH.to_owned())
            .unwrap(),
        UploadBatchCleanup::WorkspaceReplaced
    );
    assert!(owned.is_dir());
    drop(connection);
    expect_success(&mut child);
}

#[test]
fn upload_cleanup_reports_a_file_replacing_the_workspace() {
    assert_upload_cleanup_reports_non_directory_replacement(false);
}

#[test]
fn upload_cleanup_reports_a_symlink_replacing_the_workspace() {
    assert_upload_cleanup_reports_non_directory_replacement(true);
}

fn assert_upload_cleanup_reports_non_directory_replacement(symlink: bool) {
    let rig = rig();
    let workspace = rig.workspace_path.join("workspace");
    let moved = workspace.with_extension("moved");
    let uploads = PathBuf::from(".agents/uploads").join(BATCH);
    fs::create_dir_all(workspace.join(&uploads)).unwrap();
    fs::write(workspace.join(&uploads).join("keep"), b"original").unwrap();
    let (mut connection, _wire, mut child) = pair(&rig);
    let proof = connection.resolve_directory(&workspace).unwrap();
    fs::rename(&workspace, &moved).unwrap();
    if symlink {
        std::os::unix::fs::symlink(&moved, &workspace).unwrap();
    } else {
        fs::write(&workspace, b"replacement").unwrap();
    }

    let outcome = connection
        .remove_upload_batch(proof, BATCH.to_owned())
        .unwrap();

    if symlink {
        assert_eq!(fs::read_link(&workspace).unwrap(), moved);
    } else {
        assert_eq!(fs::read(&workspace).unwrap(), b"replacement");
    }
    assert_eq!(
        fs::read(moved.join(uploads).join("keep")).unwrap(),
        b"original"
    );
    drop(connection);
    expect_success(&mut child);
    assert_eq!(outcome, UploadBatchCleanup::WorkspaceReplaced);
}

#[test]
fn upload_chunks_refuse_a_directory_leaf() {
    let rig = rig();
    let relative = PathBuf::from(".agents/uploads")
        .join(BATCH)
        .join("directory");
    let directory = rig.workspace_path.join(&relative);
    fs::create_dir_all(&directory).unwrap();
    fs::write(directory.join("keep"), b"original").unwrap();
    let (mut connection, _wire, mut child) = pair(&rig);
    let identity = connection
        .resolve_directory(&rig.workspace_path)
        .unwrap()
        .identity;
    connection
        .open_context(context_id(), rig.workspace_path.clone(), Some(identity))
        .unwrap();
    for offset in [0, 1] {
        let error = connection
            .mutate_tree(
                rustx_execution_protocol::TreeMutation::WriteUploadChunk {
                    path: relative.clone(),
                    offset: DecimalU64::new(offset),
                    data_base64: base64::engine::general_purpose::STANDARD.encode(b"chunk"),
                },
                || Ok(()),
            )
            .unwrap_err();
        assert!(error.get_ref().unwrap().is::<PhysicalError>());
        assert_eq!(fs::read(directory.join("keep")).unwrap(), b"original");
    }
    drop(connection);
    expect_success(&mut child);
}

fn register(
    connection: &mut LocalConnection,
    operation: OperationId,
    script: &str,
    value: &str,
    deadline: Instant,
) -> ProcessOperationKey {
    let admission = connection.admission().unwrap();
    let key = ProcessOperationKey {
        incarnation: admission.server_incarnation,
        session: admission.session.clone(),
        instance: admission.instance.clone(),
        generation: admission.generation,
        operation,
    };
    let spec = ProcessSpec {
        cwd: PathBuf::new(),
        program: ProcessProgram::Argv(vec!["/bin/sh".into(), "-c".into(), script.into()]),
        env: [("RUSTX_CONTEXT_TEST".into(), Some(value.into()))].into(),
        timeout_seconds: rustx_execution_protocol::Seconds::from_secs(15),
        pty: None,
        stdin: ProcessStdin::Streamed,
        capture: true,
        output_cap: 1024,
    };
    assert_eq!(
        connection
            .process_until(
                &ProcessRequest::Register {
                    key: key.clone(),
                    fingerprint: spec.fingerprint(),
                    spec
                },
                deadline
            )
            .unwrap(),
        ProcessReply::Registered { key: key.clone() }
    );
    key
}

fn start(
    connection: &mut LocalConnection,
    key: &ProcessOperationKey,
    deadline: Instant,
) -> OperationState {
    let reply = connection
        .process_until(&ProcessRequest::Start { key: key.clone() }, deadline)
        .unwrap();
    let ProcessReply::State { state, .. } = reply else {
        panic!("start returned {reply:?}")
    };
    state
}

fn output_line(
    connection: &mut LocalConnection,
    key: &ProcessOperationKey,
    cursor: &mut DecimalU64,
    deadline: Instant,
) -> String {
    let mut output = Vec::new();
    loop {
        assert!(
            Instant::now() < deadline,
            "shell did not reach its output barrier"
        );
        match connection
            .process_until(
                &ProcessRequest::OutputPage {
                    key: key.clone(),
                    cursor: *cursor,
                    max_bytes: 1024,
                },
                deadline,
            )
            .unwrap()
        {
            ProcessReply::Output {
                sequence,
                stream: ProcessStream::Stdout,
                delta_base64,
                ..
            } => {
                *cursor = sequence;
                output.extend(
                    base64::engine::general_purpose::STANDARD
                        .decode(delta_base64)
                        .unwrap(),
                );
                if output.ends_with(b"\n") {
                    return String::from_utf8(output).unwrap();
                }
            }
            ProcessReply::OutputPending { .. } => std::thread::yield_now(),
            reply => panic!("expected shell output, got {reply:?}"),
        }
    }
}

fn settled(
    connection: &mut LocalConnection,
    key: &ProcessOperationKey,
    deadline: Instant,
) -> SettledSnapshot {
    loop {
        assert!(Instant::now() < deadline, "process did not settle");
        if let ProcessReply::State {
            state: OperationState::Settled(snapshot),
            ..
        } = connection
            .process_until(&ProcessRequest::Query { key: key.clone() }, deadline)
            .unwrap()
        {
            return snapshot;
        }
        std::thread::yield_now();
    }
}

#[test]
#[allow(clippy::too_many_lines)] // Keep both Session lifetimes and their barriers on one real pair.
fn two_contexts_share_one_client_and_keep_processes_and_tickets_isolated() {
    let rig = rig();
    let (_other, other) = private_dir();
    let (mut connection, mut wire, mut child) = pair(&rig);
    let a = context_id();
    let b = ContextId {
        session: SessionId::new("session-2"),
        generation: Generation::new(NonZeroU64::new(2).unwrap()),
    };
    let deadline = Instant::now() + Duration::from_secs(12);
    let operation = OperationId::new();
    let script = "printf '%s:%s\\n' \"$PWD\" \"$RUSTX_CONTEXT_TEST\"; IFS= read -r value; printf 'stdin:%s\\n' \"$value\"";
    let read = |context| MachineRequest::Session {
        context,
        request: ClientRequest::GetMetadata {
            relative_path: PathBuf::new(),
        },
    };
    write_record(&mut wire, &read(a.clone())).unwrap();
    let unknown = ClientReply::Error {
        kind: ReadError::UnknownContext,
    };
    assert_eq!(read_record::<ClientReply>(&mut wire).unwrap(), unknown);

    connection
        .open_context(a.clone(), rig.workspace_path.clone(), None)
        .unwrap();
    let control_a = connection.control().unwrap();
    let process_a = register(&mut connection, operation, script, "A", deadline);
    let prepared_a = connection
        .prepare_write(
            Path::new("ticket"),
            &WriteExpectation::Absent,
            b"A",
            Some(deadline),
            &|| Ok(()),
            &|| (),
        )
        .unwrap();
    start(&mut connection, &process_a, deadline);
    let mut cursor_a = 0.into();
    assert_eq!(
        output_line(&mut connection, &process_a, &mut cursor_a, deadline),
        format!("{}:A\n", rig.workspace_path.display())
    );

    connection
        .open_context(b.clone(), other.clone(), None)
        .unwrap();
    let control_b = connection.control().unwrap();
    assert!(control_a.same_pair(&control_b));
    let process_b = register(&mut connection, operation, script, "B", deadline);
    let prepared_b = connection
        .prepare_write(
            Path::new("ticket"),
            &WriteExpectation::Absent,
            b"B",
            Some(deadline),
            &|| Ok(()),
            &|| (),
        )
        .unwrap();
    assert_eq!(prepared_a.ticket, prepared_b.ticket);
    assert_eq!(
        connection
            .commit_prepared(&prepared_a, Some(deadline), &|| Ok(()), &|| ())
            .unwrap_err()
            .kind(),
        io::ErrorKind::InvalidInput
    );
    assert_eq!(
        control_a.cancel_mutation(prepared_a.ticket).unwrap(),
        CancelDisposition::CancelledBeforeCommit
    );
    connection
        .commit_prepared(&prepared_b, Some(deadline), &|| Ok(()), &|| ())
        .unwrap();
    assert_eq!(fs::read(other.join("ticket")).unwrap(), b"B");
    start(&mut connection, &process_b, deadline);
    let mut cursor_b = 0.into();
    assert_eq!(
        output_line(&mut connection, &process_b, &mut cursor_b, deadline),
        format!("{}:B\n", other.display())
    );
    let input = |key| ProcessRequest::WriteStdin {
        key,
        sequence: 1.into(),
        delta_base64: "b25seS1CCg==".into(),
        close: true,
    };
    assert_eq!(
        connection
            .process_until(&input(process_a.clone()), deadline)
            .unwrap(),
        ProcessReply::Unknown {
            key: process_a.clone()
        }
    );
    assert_eq!(
        control_a.cancel_process(&process_a).unwrap(),
        ProcessCancelDisposition::CancellationRequested
    );
    assert_eq!(
        connection
            .process_until(&input(process_b.clone()), deadline)
            .unwrap(),
        ProcessReply::InputAccepted {
            key: process_b.clone(),
            sequence: 1.into()
        }
    );
    assert_eq!(
        output_line(&mut connection, &process_b, &mut cursor_b, deadline),
        "stdin:only-B\n"
    );
    let snapshot = settled(&mut connection, &process_b, deadline);
    assert_eq!(
        (snapshot.disposition, snapshot.exit_code),
        (SettledDisposition::Known, Some(0))
    );

    connection.select_context(&a).unwrap();
    assert_eq!(
        settled(&mut connection, &process_a, deadline).disposition,
        SettledDisposition::Cancelled
    );
    // The first control turn fences this cold key. The Server must follow
    // Pending to a committed receipt before exposing the disposition.
    let mut cold = process_a.clone();
    cold.operation = OperationId::new();
    assert_eq!(
        control_a.cancel_process_by(&cold, deadline).unwrap(),
        ProcessCancelDisposition::CancelledBeforeStart
    );
    assert!(
        matches!(start(&mut connection, &cold, deadline), OperationState::Settled(snapshot) if snapshot.disposition == SettledDisposition::Cancelled)
    );
    let never_started = register(
        &mut connection,
        OperationId::new(),
        "touch unexpectedly-started",
        "A",
        deadline,
    );
    assert_eq!(
        control_a.cancel_process(&never_started).unwrap(),
        ProcessCancelDisposition::CancelledBeforeStart
    );
    assert!(
        matches!(start(&mut connection, &never_started, deadline), OperationState::Settled(snapshot) if snapshot.disposition == SettledDisposition::Cancelled)
    );
    assert!(!rig.workspace_path.join("unexpectedly-started").exists());
    assert!(!rig.workspace_path.join("ticket").exists());

    connection.close_context(&a).unwrap();
    assert_eq!(
        control_a.cancel_process(&process_a).unwrap_err().kind(),
        io::ErrorKind::NotConnected
    );
    write_record(&mut wire, &read(a.clone())).unwrap();
    assert_eq!(read_record::<ClientReply>(&mut wire).unwrap(), unknown);
    assert_eq!(
        connection
            .open_context(a.clone(), rig.workspace_path.clone(), None)
            .unwrap_err()
            .kind(),
        io::ErrorKind::NotConnected
    );
    connection.select_context(&b).unwrap();
    assert_eq!(settled(&mut connection, &process_b, deadline), snapshot);
    let replacement = ContextId {
        generation: Generation::new(NonZeroU64::new(3).unwrap()),
        ..a
    };
    connection
        .open_context(replacement.clone(), rig.workspace_path.clone(), None)
        .unwrap();
    connection.close_context(&replacement).unwrap();
    connection.close_context(&b).unwrap();
    connection.ping().unwrap();
    drop(connection);
    expect_success(&mut child);
}

#[test]
#[allow(clippy::too_many_lines)] // Run the two contexts and their settlement on the same pair.
fn unread_process_output_stays_bounded_while_the_other_context_browses_and_cancels() {
    let rig = rig();
    let (_other, other) = private_dir();
    fs::create_dir(other.join("visible")).unwrap();
    let (mut connection, _wire, mut child) = pair(&rig);
    let a = context_id();
    let b = ContextId {
        session: SessionId::new("session-2"),
        generation: Generation::new(NonZeroU64::new(2).unwrap()),
    };
    let deadline = Instant::now() + Duration::from_secs(12);
    connection
        .open_context(a.clone(), rig.workspace_path.clone(), None)
        .unwrap();
    let process_a = register(
        &mut connection,
        OperationId::new(),
        "head -c 8388608 /dev/zero && touch produced && read value",
        "A",
        deadline,
    );
    start(&mut connection, &process_a, deadline);
    let produced = rig.workspace_path.join("produced");
    while !produced.exists() {
        assert!(
            Instant::now() < deadline,
            "Client stalled while A's output was unread"
        );
        std::thread::yield_now();
    }

    connection
        .open_context(b.clone(), other.clone(), None)
        .unwrap();
    let control_b = connection.control().unwrap();
    let process_b = register(
        &mut connection,
        OperationId::new(),
        "printf 'waiting\\n'; read value",
        "B",
        deadline,
    );
    start(&mut connection, &process_b, deadline);
    assert_eq!(
        output_line(&mut connection, &process_b, &mut 0.into(), deadline),
        "waiting\n"
    );
    assert_eq!(
        connection
            .list_directory(&other, None, None)
            .unwrap()
            .entries[0]
            .name,
        "visible"
    );
    assert_eq!(
        control_b.cancel_process(&process_b).unwrap(),
        ProcessCancelDisposition::CancellationRequested
    );
    assert_eq!(
        settled(&mut connection, &process_b, deadline).disposition,
        SettledDisposition::Cancelled
    );

    connection.select_context(&a).unwrap();
    assert_eq!(
        connection
            .process_until(
                &ProcessRequest::WriteStdin {
                    key: process_a.clone(),
                    sequence: 1.into(),
                    delta_base64: "Cg==".into(),
                    close: true,
                },
                deadline
            )
            .unwrap(),
        ProcessReply::InputAccepted {
            key: process_a.clone(),
            sequence: 1.into()
        }
    );
    let snapshot = settled(&mut connection, &process_a, deadline);
    assert_eq!(
        (snapshot.disposition, snapshot.exit_code),
        (SettledDisposition::Known, Some(0))
    );
    assert_eq!(snapshot.stdout_total, 8_388_608.into());
    assert!(snapshot.stdout_truncated && snapshot.physical_settlement_proven);
    let mut cursor = 0.into();
    let mut retained = 0;
    while cursor != snapshot.final_sequence {
        let reply = connection
            .process_until(
                &ProcessRequest::OutputPage {
                    key: process_a.clone(),
                    cursor,
                    max_bytes: 1024,
                },
                deadline,
            )
            .unwrap();
        let ProcessReply::Output {
            sequence,
            delta_base64,
            ..
        } = reply
        else {
            panic!("expected retained output, got {reply:?}");
        };
        assert!(sequence.get() > cursor.get());
        cursor = sequence;
        retained += base64::engine::general_purpose::STANDARD
            .decode(delta_base64)
            .unwrap()
            .len();
    }
    assert_eq!(retained, 1024);
    connection.close_context(&a).unwrap();
    connection.close_context(&b).unwrap();
    drop(connection);
    expect_success(&mut child);
}

#[test]
fn context_open_rechecks_the_registered_directory_identity() {
    let rig = rig();
    let (mut connection, _wire, mut child) = pair(&rig);
    let metadata = fs::metadata(&rig.workspace_path).unwrap();
    let correct = DirectoryIdentity {
        device: metadata.dev().into(),
        inode: metadata.ino().into(),
    };
    let stale = DirectoryIdentity {
        inode: (metadata.ino() ^ 1).into(),
        ..correct
    };
    let context = context_id();
    assert!(
        connection
            .open_context(context.clone(), rig.workspace_path.clone(), Some(stale))
            .is_err()
    );
    connection
        .open_context(context.clone(), rig.workspace_path.clone(), Some(correct))
        .unwrap();
    assert!(
        connection
            .open_context(context.clone(), rig.workspace_path.clone(), Some(stale))
            .is_err()
    );
    connection.close_context(&context).unwrap();
    drop(connection);
    expect_success(&mut child);
}

#[test]
#[allow(clippy::too_many_lines)] // Exercise both directory operations on one machine pair.
fn list_and_mkdir_are_machine_operations_with_bounded_sorted_results() {
    use std::os::unix::fs::symlink;

    let rig = rig();
    let (_tree, tree) = private_dir();
    let (_alias, alias) = private_dir();
    let home = alias.join("HOME");
    symlink(&tree, &home).unwrap();
    fs::create_dir(tree.join(".hidden")).unwrap();
    fs::create_dir(tree.join("target")).unwrap();
    fs::write(tree.join("file"), b"file").unwrap();
    symlink("target", tree.join("linked")).unwrap();
    symlink("file", tree.join("file-link")).unwrap();
    symlink("missing", tree.join("broken")).unwrap();
    let mut child = client(&rig.bundle)
        .current_dir(&alias)
        .env("HOME", &home)
        .spawn()
        .unwrap();
    assert!(matches!(
        rig.binding.accept_local(accept(&rig, &mut child)).unwrap(),
        rustx_execution_server::ChannelAccept::Pending
    ));
    let mut connection = admit_machine_control(&rig, accept(&rig, &mut child));
    assert!(connection.admission().is_none());
    let paths = connection.machine_paths().unwrap();
    assert_eq!(paths.cwd, alias);
    assert_eq!(paths.home, home);
    assert_eq!(paths.user_root, tree.join("rustx"));
    assert!(paths.roots.contains(&PathBuf::from("/")));
    assert!(connection.supports(Capability::BrowseDirectories));
    let listing = connection.list_directory(&home, None, None).unwrap();
    assert_eq!(listing.home, home);
    assert_eq!(listing.breadcrumbs.first().unwrap(), Path::new("/"));
    assert_eq!(listing.breadcrumbs.last().unwrap(), &home);
    assert_eq!(
        listing
            .entries
            .iter()
            .map(|entry| (entry.name.as_str(), entry.hidden, entry.symlink))
            .collect::<Vec<_>>(),
        [
            ("linked", false, true),
            ("target", false, false),
            (".hidden", true, false)
        ]
    );
    assert!(listing.next_cursor.is_none());
    assert_eq!(
        connection
            .list_directory(&tree.join("target"), None, None)
            .unwrap()
            .entries,
        [] as [BrowseEntry; 0]
    );
    for (path, expected) in [
        (PathBuf::from("relative"), DirectoryError::Invalid),
        (tree.join("absent"), DirectoryError::NotFound),
        (tree.join("file"), DirectoryError::NotADirectory),
    ] {
        let error = connection.list_directory(&path, None, None).unwrap_err();
        assert_eq!(
            error.get_ref().unwrap().downcast_ref::<DirectoryError>(),
            Some(&expected)
        );
    }
    for name in ["", ".", "..", "one/two", "nul\0byte"] {
        assert_eq!(
            connection.create_directory(&tree, name).unwrap_err().kind(),
            io::ErrorKind::InvalidInput
        );
    }
    for name in ["target", "file", "linked", "broken"] {
        assert_eq!(
            connection.create_directory(&tree, name).unwrap_err().kind(),
            io::ErrorKind::AlreadyExists
        );
    }
    assert_eq!(
        connection
            .create_directory(&tree.join("absent"), "child")
            .unwrap_err()
            .kind(),
        io::ErrorKind::NotFound
    );
    assert!(!tree.join("absent").exists());
    assert_eq!(
        connection.create_directory(&home, "created").unwrap(),
        home.join("created")
    );
    assert!(tree.join("created").is_dir());
    assert_eq!(
        connection.create_directory(&tree, "one\\two").unwrap(),
        tree.join("one\\two")
    );

    let many = tree.join("many");
    fs::create_dir(&many).unwrap();
    for index in (0..MAX_BROWSE_ENTRIES).rev() {
        fs::create_dir(many.join(format!("n{index:04}"))).unwrap();
    }
    let full = connection.list_directory(&many, None, None).unwrap();
    assert_eq!(full.entries.len(), MAX_BROWSE_ENTRIES);
    assert!(full.next_cursor.is_none());
    fs::create_dir(many.join("zLaTe")).unwrap();
    let truncated = connection.list_directory(&many, None, None).unwrap();
    assert_eq!(truncated.entries, full.entries);
    assert!(truncated.next_cursor.is_some());
    for index in MAX_BROWSE_ENTRIES..2 * MAX_BROWSE_ENTRIES {
        fs::create_dir(many.join(format!("n{index:04}"))).unwrap();
    }
    assert_eq!(
        connection
            .list_directory(&many, None, None)
            .unwrap()
            .entries,
        full.entries
    );
    let filtered = connection
        .list_directory(&many, Some("lAtE"), None)
        .unwrap();
    assert!(filtered.next_cursor.is_none());
    assert_eq!(filtered.entries[0].name, "zLaTe");
    assert_eq!(filtered.entries.len(), 1);
    assert!(connection.admission().is_none());
    drop(connection);
    expect_success(&mut child);
}

#[test]
fn prepared_write_budget_is_shared_and_released_when_a_context_closes() {
    let rig = rig();
    let (mut connection, mut wire, mut child) = pair(&rig);
    let begin = |wire: &mut UnixStream, context: &ContextId, relative_path: &str| {
        write_record(
            wire,
            &MachineRequest::Session {
                context: context.clone(),
                request: ClientRequest::BeginWrite {
                    relative_path: relative_path.into(),
                    expectation: WriteExpectation::Absent,
                    total: DecimalU64::new(rustx_execution_protocol::MAX_WRITE_BYTES as u64),
                },
            },
        )
        .unwrap();
        read_record::<ClientReply>(wire).unwrap()
    };
    let mut contexts = Vec::new();
    for index in 1..=5 {
        let context = ContextId {
            session: SessionId::new(format!("session-{index}")),
            generation: Generation::new(NonZeroU64::new(index).unwrap()),
        };
        connection
            .open_context(context.clone(), rig.workspace_path.clone(), None)
            .unwrap();
        contexts.push(context);
    }
    let busy = ClientReply::Error {
        kind: ReadError::Busy,
    };
    for (index, context) in contexts[..4].iter().enumerate() {
        assert!(matches!(
            begin(&mut wire, context, &format!("file-{index}")),
            ClientReply::WritePrepared { .. }
        ));
    }
    assert_eq!(begin(&mut wire, &contexts[4], "file-4"), busy);
    connection.close_context(&contexts[0]).unwrap();
    assert!(matches!(
        begin(&mut wire, &contexts[4], "file-4"),
        ClientReply::WritePrepared { .. }
    ));
    for context in &contexts[1..] {
        connection.close_context(context).unwrap();
    }
    drop(connection);
    expect_success(&mut child);
}

#[test]
fn hidden_names_cannot_displace_visible_directories() {
    let rig = rig();
    let (mut connection, _wire, mut child) = pair(&rig);
    for index in 0..=MAX_BROWSE_ENTRIES {
        fs::create_dir(rig.workspace_path.join(format!(".hidden-{index:04}"))).unwrap();
    }
    for index in 0..=MAX_BROWSE_ENTRIES {
        fs::create_dir(rig.workspace_path.join(format!("visible-{index:04}"))).unwrap();
    }
    let listing = connection
        .list_directory(&rig.workspace_path, None, None)
        .unwrap();
    assert!(listing.next_cursor.is_some());
    assert_eq!(listing.entries[0].name, "visible-0000");
    assert_eq!(listing.entries.len(), MAX_BROWSE_ENTRIES);
    assert!(listing.entries.iter().all(|entry| !entry.hidden));
    assert_eq!(listing.hidden_count, MAX_BROWSE_ENTRIES + 1);
    for index in 0..3 {
        fs::remove_dir(rig.workspace_path.join(format!("visible-{index:04}"))).unwrap();
    }
    let mixed = connection
        .list_directory(&rig.workspace_path, None, None)
        .unwrap();
    assert!(mixed.next_cursor.is_some());
    assert_eq!(mixed.hidden_count, MAX_BROWSE_ENTRIES + 1);
    assert_eq!(mixed.entries.len(), MAX_BROWSE_ENTRIES);
    assert_eq!(mixed.entries[MAX_BROWSE_ENTRIES - 2].name, ".hidden-0000");
    assert_eq!(mixed.entries[MAX_BROWSE_ENTRIES - 1].name, ".hidden-0001");
    let hidden = connection
        .list_directory(&rig.workspace_path, Some("hidden"), None)
        .unwrap();
    assert!(hidden.next_cursor.is_some());
    assert!(hidden.entries.iter().all(|entry| entry.hidden));
    assert_eq!(hidden.hidden_count, MAX_BROWSE_ENTRIES + 1);
    assert_eq!(
        connection
            .list_directory(&rig.workspace_path, Some("visible"), None)
            .unwrap()
            .hidden_count,
        0
    );
    drop(connection);
    expect_success(&mut child);
}

#[test]
fn filtered_browse_resumes_after_reconnect_and_rejects_stale_pages() {
    let rig = rig();
    let root = &rig.workspace_path;
    for index in 0..=MAX_BROWSE_ENTRIES {
        fs::create_dir(root.join(format!("project-{index:04}"))).unwrap();
    }
    fs::create_dir(root.join("other")).unwrap();
    fs::create_dir(root.join(".project:last")).unwrap();
    let (mut old, _wire, mut child) = pair(&rig);
    let filter = Some("PROJECT");
    let first = old.list_directory(root, filter, None).unwrap();
    assert_eq!(first.entries.len(), MAX_BROWSE_ENTRIES);
    assert_eq!(first.entries.last().unwrap().name, "project-0999");
    let cursor = Some(first.next_cursor.as_deref().unwrap());
    rig.binding.disconnect(old.connection_id());
    let data = accept(&rig, &mut child);
    assert!(matches!(
        rig.binding.accept_local(data).unwrap(),
        rustx_execution_server::ChannelAccept::Pending
    ));
    let control = accept(&rig, &mut child);
    let mut connection = admit_machine_control(&rig, control);
    drop(old);
    let last = connection.list_directory(root, filter, cursor).unwrap();
    assert_eq!(
        last.entries
            .iter()
            .map(|entry| entry.name.as_str())
            .collect::<Vec<_>>(),
        ["project-1000", ".project:last"]
    );
    assert!(last.next_cursor.is_none());
    for query in [None, filter] {
        if query.is_some() {
            fs::create_dir(root.join("project-0000a")).unwrap();
        }
        let error = connection.list_directory(root, query, cursor).unwrap_err();
        assert_eq!(
            error.get_ref().unwrap().downcast_ref::<DirectoryError>(),
            Some(&DirectoryError::Changed)
        );
    }
    assert_eq!(
        connection
            .list_directory(root, filter, None)
            .unwrap()
            .entries[1]
            .name,
        "project-0000a"
    );
    drop(connection);
    expect_success(&mut child);
}

#[cfg(target_os = "linux")]
#[test]
fn a_listing_over_the_frame_bound_resumes_after_the_last_encoded_entry() {
    let rig = rig();
    let (mut connection, _wire, mut child) = pair(&rig);
    let names = (0..MAX_BROWSE_ENTRIES)
        .map(|index| format!("{index:04}{}", "\u{1}".repeat(240)))
        .collect::<Vec<_>>();
    for name in &names {
        fs::create_dir(rig.workspace_path.join(name)).unwrap();
    }
    let listing = connection
        .list_directory(&rig.workspace_path, None, None)
        .unwrap();
    assert!(listing.next_cursor.is_some());
    assert_ne!(listing.entries, [] as [BrowseEntry; 0]);
    assert!(listing.entries.len() < names.len());
    let mut received = listing.entries;
    let mut cursor = listing.next_cursor;
    while let Some(token) = cursor {
        let page = connection
            .list_directory(&rig.workspace_path, None, Some(&token))
            .unwrap();
        assert_ne!(
            page.entries,
            [] as [rustx_execution_protocol::machine::BrowseEntry; 0]
        );
        received.extend(page.entries);
        assert!(received.len() <= names.len());
        cursor = page.next_cursor;
    }
    assert!(received.iter().map(|entry| &entry.name).eq(&names));
    connection.ping().unwrap();
    drop(connection);
    expect_success(&mut child);
}

#[cfg(target_os = "linux")]
#[test]
fn listing_leaves_room_for_the_workspace_picker_envelope() {
    let rig = rig();
    let (mut connection, _wire, mut child) = pair(&rig);
    let empty = connection
        .list_directory(&rig.workspace_path, None, None)
        .unwrap();
    let overhead = serde_json::to_vec(&ClientReply::DirectoryListed(empty))
        .unwrap()
        .len();
    let entry_overhead = serde_json::to_vec(&rustx_execution_protocol::machine::BrowseEntry {
        name: "0000".into(),
        hidden: false,
        symlink: false,
    })
    .unwrap()
    .len();
    let escaped_bytes = rustx_execution_protocol::transport::MAX_RECORD_BYTES
        - overhead
        - MAX_BROWSE_ENTRIES * (entry_overhead + 1)
        + 1;
    for index in 0..MAX_BROWSE_ENTRIES {
        let bytes = escaped_bytes / MAX_BROWSE_ENTRIES
            + usize::from(index < escaped_bytes % MAX_BROWSE_ENTRIES);
        let name = format!(
            "{index:04}{}{}",
            "\u{1}".repeat(bytes / 6),
            "x".repeat(bytes % 6)
        );
        fs::create_dir(rig.workspace_path.join(name)).unwrap();
    }
    let listing = connection
        .list_directory(&rig.workspace_path, None, None)
        .unwrap();
    let picker = serde_json::json!({"id": u64::MAX, "result": {"Ok": listing}});
    assert!(
        serde_json::to_vec(&picker).unwrap().len()
            <= rustx_execution_protocol::MAX_ENCODED_FRAME_BYTES
    );
    assert!(listing.next_cursor.is_some());
    assert_ne!(listing.entries, [] as [BrowseEntry; 0]);
    drop(connection);
    expect_success(&mut child);
}

#[test]
#[ignore = "benchmark driver for the production paired directory RPC"]
fn measure_machine_directory_rpc() {
    let path = PathBuf::from(std::env::var_os("RUSTX_BROWSE_BENCH_PATH").expect("benchmark path"));
    let filter = std::env::var("RUSTX_BROWSE_BENCH_FILTER").ok();
    let samples: usize = std::env::var("RUSTX_BROWSE_BENCH_SAMPLES")
        .unwrap()
        .parse()
        .unwrap();
    let rig = rig();
    let (mut connection, _wire, mut child) = pair(&rig);
    connection
        .list_directory(&path, filter.as_deref(), None)
        .unwrap();
    let mut durations_ns = Vec::with_capacity(samples);
    let mut result = None;
    for _ in 0..samples {
        let started = Instant::now();
        let listing = connection
            .list_directory(&path, filter.as_deref(), None)
            .unwrap();
        durations_ns.push(started.elapsed().as_nanos());
        result = Some((listing.entries.len(), listing.next_cursor.is_some()));
    }
    let (entries, truncated) = result.unwrap();
    println!(
        "rustx-browse-benchmark {}",
        serde_json::json!({ "path": path, "filter": filter, "entries": entries, "truncated": truncated, "durations_ns": durations_ns })
    );
    drop(connection);
    expect_success(&mut child);
}
