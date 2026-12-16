//! Real two-process bootstrap tests: the test binary plays the Server via
//! `rustx-execution-server`, and spawns the real `rustx-execution-client`
//! binary over a real Unix socket.

use std::collections::BTreeSet;
use std::fs;
use std::io::{self, Read, Seek, SeekFrom, Write};
use std::num::NonZeroU64;
use std::os::unix::fs::PermissionsExt;
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

use rustx_execution_protocol::machine::{ContextId, MachineRequest};
use rustx_execution_protocol::transport::{read_record, write_record};
use rustx_execution_protocol::{
    BindingCredential, Bootstrap, Capability, ClientInstanceId, ClientReply, ClientRequest,
    DataHelloReply, EditRefusal, EntryKind, EnvironmentId, Generation, LineEnd, PeerHello, Reject,
    SessionId, TextReplacement, TreeMutation,
};
use rustx_execution_server::{Binding, BindingPhase, RefusedEdit, Reservation};

#[path = "support/machine_contract.rs"]
mod machine_contract;

const ACCEPT_DEADLINE: Duration = Duration::from_secs(30);

fn reservation() -> Reservation {
    Reservation {
        environment: EnvironmentId::new("env-1"),
        instance: ClientInstanceId::new("instance-1"),
        generation: Generation::new(NonZeroU64::MIN),
        required_capabilities: BTreeSet::from([Capability::Connection]),
    }
}

/// A private directory on a canonical path: on macOS tempdirs live under
/// `/var`, an alias of `/private/var`, and a symlinked component can never
/// be a confined workspace root.
fn private_dir() -> (tempfile::TempDir, PathBuf) {
    let dir = tempfile::tempdir().unwrap();
    fs::set_permissions(dir.path(), fs::Permissions::from_mode(0o700)).unwrap();
    let path = dir.path().canonicalize().unwrap();
    (dir, path)
}

struct Rig {
    private: tempfile::TempDir,
    // Held only to keep the workspace directory alive.
    _workspace: tempfile::TempDir,
    workspace_path: PathBuf,
    binding: Binding,
    listener: UnixListener,
    bundle: PathBuf,
}

fn rig() -> Rig {
    rig_with(BTreeSet::from([Capability::Connection]))
}

fn rig_with(required_capabilities: BTreeSet<Capability>) -> Rig {
    let (private, private_path) = private_dir();
    let (workspace, workspace_path) = private_dir();
    let socket = private_path.join("client.sock");
    let bundle = private_path.join("bootstrap");
    let mut reserved = reservation();
    reserved.required_capabilities = required_capabilities;
    let (binding, listener, _published) =
        Binding::reserve_local(reserved, &socket, &bundle).unwrap();
    Rig {
        private,
        _workspace: workspace,
        workspace_path,
        binding,
        listener,
        bundle,
    }
}

fn client(bundle: &Path) -> Command {
    let binary = std::env::var_os("RUSTX_INSTALLED_CLIENT_BINARY")
        .unwrap_or_else(|| env!("CARGO_BIN_EXE_rustx-execution-client").into());
    let mut command = Command::new(binary);
    command
        .arg("--binding-file")
        .arg(bundle)
        .env_clear()
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    command
}

fn spawn_client(rig: &Rig) -> Child {
    client(&rig.bundle).stderr(Stdio::piped()).spawn().unwrap()
}

/// Accepts the client's connection with a deadline, reporting an early
/// client exit instead of hanging on a client that never connects.
fn accept(rig: &Rig, child: &mut Child) -> UnixStream {
    rig.listener.set_nonblocking(true).unwrap();
    let deadline = Instant::now() + ACCEPT_DEADLINE;
    let stream = loop {
        match rig.listener.accept() {
            Ok((stream, _)) => break stream,
            Err(error) if error.kind() == io::ErrorKind::WouldBlock => {
                if let Some(status) = child.try_wait().unwrap() {
                    panic!(
                        "client exited {status} before connecting: {}",
                        stderr_of(child)
                    );
                }
                assert!(Instant::now() < deadline, "client never connected");
                std::thread::sleep(Duration::from_millis(10));
            }
            Err(error) => panic!("accept failed: {error}"),
        }
    };
    rig.listener.set_nonblocking(false).unwrap();
    // BSD accepted streams inherit the listener's nonblocking flag.
    stream.set_nonblocking(false).unwrap();
    stream
}

/// The client must not have connected at all: nothing was admitted, spawned,
/// or written.
/// Runs the mandatory paired admission for one spawned client: the
/// first accept is the data half (`Pending`), the second is the
/// control lane carrying the pairing challenge (`Live`).
fn admit_pair(rig: &Rig, child: &mut Child) -> rustx_execution_server::LocalConnection {
    let stream = accept(rig, child);
    admit_pair_stream(rig, child, stream)
}

fn context_id() -> ContextId {
    ContextId {
        session: SessionId::new("session-1"),
        generation: Generation::new(NonZeroU64::MIN),
    }
}

/// The paired admission when the data stream is already in hand — for
/// tests that inspect or clone the data lane itself.
fn admit_pair_stream(
    rig: &Rig,
    child: &mut Child,
    stream: UnixStream,
) -> rustx_execution_server::LocalConnection {
    match rig.binding.accept_local(stream).unwrap() {
        rustx_execution_server::ChannelAccept::Pending => {}
        _ => panic!("expected a pending data half"),
    }
    let control = accept(rig, child);
    let mut connection = admit_machine_control(rig, control);
    if !rig.binding.awaiting_revocation_recovery() {
        connection
            .open_context(
                ContextId {
                    generation: rig.binding.admission().generation,
                    ..context_id()
                },
                rig.workspace_path.clone(),
                None,
            )
            .unwrap();
    }
    connection
}

fn admit_machine_control(
    rig: &Rig,
    control: UnixStream,
) -> rustx_execution_server::LocalConnection {
    match rig.binding.accept_local(control).unwrap() {
        rustx_execution_server::ChannelAccept::Live(connection) => connection,
        _ => panic!("expected a committed pair"),
    }
}

fn expect_terminal_refusal(rig: &Rig, child: &mut Child) {
    assert!(matches!(
        rig.binding.accept_local(accept(rig, child)).unwrap(),
        rustx_execution_server::ChannelAccept::Rejected(Reject::Revoked)
    ));
    expect_success(child);
}

#[test]
fn client_admits_a_workspace_when_its_home_is_still_absent() {
    let rig = rig();
    let (_owner, existing) = private_dir();
    let (_links, links) = private_dir();
    let alias = links.join("alias");
    std::os::unix::fs::symlink(&existing, &alias).unwrap();
    let missing_home = alias.join("not-created/home");
    let mut child = client(&rig.bundle)
        .env("HOME", &missing_home)
        .spawn()
        .unwrap();
    let mut connection = admit_pair(&rig, &mut child);
    assert_eq!(
        connection.user_root(),
        existing.join("not-created/home/rustx")
    );
    connection.ping().unwrap();
    assert!(!missing_home.exists());
    connection.control().unwrap().request_revoke().unwrap();
    expect_success(&mut child);
}

fn assert_never_connected(rig: &Rig) {
    rig.listener.set_nonblocking(true).unwrap();
    assert_eq!(
        rig.listener.accept().unwrap_err().kind(),
        io::ErrorKind::WouldBlock
    );
    assert_eq!(rig.binding.status().phase, BindingPhase::Reserved);
}

#[test]
fn handshake_ping_pong_and_clean_shutdown() {
    let rig = rig();
    let mut child = spawn_client(&rig);

    let mut connection = admit_pair(&rig, &mut child);
    assert_eq!(
        connection.admission().unwrap().session.as_str(),
        "session-1",
    );
    assert_eq!(rig.binding.status().phase, BindingPhase::Live);

    connection.ping().unwrap();

    // RAII: dropping the admitted connection disconnects the binding and
    // closes the socket; the client observes EOF and exits by itself.
    drop(connection);
    assert_eq!(rig.binding.status().phase, BindingPhase::Detached);
    expect_success(&mut child);
}

#[test]
#[allow(clippy::too_many_lines)] // The same peer proves START, input deduplication and journal continuity.
fn same_instance_recovery_preserves_the_process_and_output_cursor() {
    use rustx_execution_protocol::process::{
        OperationId, ProcessOperationKey, ProcessProgram, ProcessReply, ProcessRequest,
        ProcessSpec, ProcessStdin, ProcessStream,
    };
    let rig = rig();
    let mut child = spawn_client(&rig);
    let mut old = admit_pair(&rig, &mut child);
    let admission = old.admission().unwrap().clone();
    let key = ProcessOperationKey {
        incarnation: admission.server_incarnation,
        session: admission.session.clone(),
        instance: admission.instance.clone(),
        generation: admission.generation,
        operation: OperationId::new(),
    };
    let spec = ProcessSpec {
        cwd: PathBuf::new(),
        program: ProcessProgram::Argv(
            [
                "/bin/sh",
                "-c",
                "printf start >> started; printf pre; /bin/cat",
            ]
            .into_iter()
            .map(str::to_owned)
            .collect(),
        ),
        env: std::collections::BTreeMap::new(),
        timeout_seconds: rustx_execution_protocol::Seconds::from_secs(15),
        pty: None,
        stdin: ProcessStdin::Streamed,
        capture: true,
        output_cap: 1024,
    };
    let deadline = Instant::now() + Duration::from_secs(10);
    assert_eq!(
        old.process_until(
            &ProcessRequest::Register {
                key: key.clone(),
                fingerprint: spec.fingerprint(),
                spec,
            },
            deadline,
        )
        .unwrap(),
        ProcessReply::Registered { key: key.clone() }
    );
    let start = ProcessRequest::Start { key: key.clone() };
    assert!(matches!(
        old.process_until(&start, deadline),
        Ok(ProcessReply::State { .. })
    ));
    let page = |cursor| ProcessRequest::OutputPage {
        key: key.clone(),
        cursor,
        max_bytes: 1024,
    };
    let read_page = |connection: &mut rustx_execution_server::LocalConnection, cursor| {
        loop {
            match connection.process_until(&page(cursor), deadline).unwrap() {
                ProcessReply::Output {
                    sequence,
                    stream: ProcessStream::Stdout,
                    delta_base64,
                    offset,
                    ..
                } => break (sequence, offset.get(), delta_base64),
                ProcessReply::OutputPending { .. } => std::thread::yield_now(),
                other => panic!("unexpected output: {other:?}"),
            }
        }
    };
    let (cursor, offset, contents) = read_page(&mut old, 0.into());
    assert!(cursor.get() > 0);
    assert_eq!((offset, contents), (0, String::from("cHJl")));
    let input = ProcessRequest::WriteStdin {
        key: key.clone(),
        sequence: 1.into(),
        delta_base64: "cG9zdA==".to_owned(),
        close: false,
    };
    let accepted = ProcessReply::InputAccepted {
        key: key.clone(),
        sequence: 1.into(),
    };
    assert_eq!(old.process_until(&input, deadline).unwrap(), accepted);
    rig.binding.disconnect(old.connection_id());
    assert_eq!(rig.binding.status().phase, BindingPhase::Detached);
    let mut new = admit_pair(&rig, &mut child);
    assert_ne!(old.connection_id(), new.connection_id());
    assert_eq!(new.admission(), Some(&admission));
    assert!(old.ping().is_err());
    drop(old);
    assert!(matches!(
        new.process_until(&start, deadline),
        Ok(ProcessReply::State { .. })
    ));
    // The original write may already have taken effect. Matching the retained
    // sequence attaches to that write without putting more bytes on stdin.
    assert_eq!(new.process_until(&input, deadline).unwrap(), accepted);
    assert_eq!(
        new.process_until(
            &ProcessRequest::CloseStdin {
                key: key.clone(),
                sequence: 2.into()
            },
            deadline
        )
        .unwrap(),
        ProcessReply::InputAccepted {
            key: key.clone(),
            sequence: 2.into()
        }
    );
    let (next, offset, contents) = read_page(&mut new, cursor);
    assert!(next > cursor);
    assert_eq!((offset, contents), (3, String::from("cG9zdA==")));
    loop {
        match new.process_until(&page(next), deadline).unwrap() {
            ProcessReply::OutputPending { .. } => std::thread::yield_now(),
            ProcessReply::OutputEnd { final_sequence, .. } => {
                assert_eq!(final_sequence, next);
                break;
            }
            other => panic!("unexpected duplicate or gap after recovery: {other:?}"),
        }
    }
    assert_eq!(
        std::fs::read(rig.workspace_path.join("started")).unwrap(),
        b"start"
    );
    new.control().unwrap().request_revoke().unwrap();
    drop(new);
    expect_success(&mut child);
}

#[test]
fn real_client_recovers_after_losing_its_revoke_receipt() {
    use rustx_execution_protocol::transport::{read_record, write_record};
    use rustx_execution_protocol::{
        ControlHelloReply, ControlPoll, ControlReply, ControlRequest, ControlTurn, PeerHello,
    };
    use rustx_execution_server::ChannelAccept;
    use std::os::unix::net::UnixStream;

    let rig = rig();
    let mut child = spawn_client(&rig);
    assert!(matches!(
        rig.binding.accept_local(accept(&rig, &mut child)).unwrap(),
        ChannelAccept::Pending
    ));

    let mut client_control = accept(&rig, &mut child);
    let (mut proxy, server_control) = UnixStream::pair().unwrap();
    for lane in [&client_control, &proxy] {
        lane.set_read_timeout(Some(Duration::from_secs(5))).unwrap();
    }
    let hello: PeerHello = read_record(&mut client_control).unwrap();
    write_record(&mut proxy, &hello).unwrap();
    let ChannelAccept::Live(mut old) = rig.binding.accept_local(server_control).unwrap() else {
        panic!("the real Client control Hello must pair");
    };
    write_record(
        &mut client_control,
        &read_record::<ControlHelloReply>(&mut proxy).unwrap(),
    )
    .unwrap();
    let original = old.machine_admission().cloned();
    std::thread::scope(|scope| {
        let settle = scope.spawn(|| {
            rig.binding
                .settle_revocation_by(Instant::now() + Duration::from_secs(5))
        });
        loop {
            let poll = read_record::<ControlPoll>(&mut client_control).unwrap();
            assert!(poll.receipt.is_none());
            write_record(&mut proxy, &poll).unwrap();
            let turn = read_record::<ControlTurn>(&mut proxy).unwrap();
            write_record(&mut client_control, &turn).unwrap();
            if turn.request == Some(ControlRequest::Revoke) {
                break;
            }
        }
        let poll = read_record::<ControlPoll>(&mut client_control).unwrap();
        assert_eq!(poll.receipt, Some(ControlReply::Revoked));
        assert!(!rig.binding.revocation_confirmed());
        // The Client's physical proof exists, but the Server never saw it.
        drop((proxy, client_control));
        assert!(settle.join().unwrap().is_err());
    });
    assert!(rig.binding.may_recover());
    assert!(old.ping().is_err());
    let mut recovered = admit_pair(&rig, &mut child);
    assert_eq!(recovered.machine_admission(), original.as_ref());
    assert_ne!(recovered.connection_id(), old.connection_id());
    assert_eq!(
        recovered.ping().unwrap_err().kind(),
        io::ErrorKind::PermissionDenied
    );
    rig.binding
        .settle_revocation_by(Instant::now() + Duration::from_secs(5))
        .unwrap();
    assert!(rig.binding.revocation_confirmed());
    assert!(!rig.binding.may_recover());
    expect_success(&mut child);
}

#[test]
fn either_one_way_control_failure_recovers_the_same_authenticated_instance() {
    use rustx_execution_server::ChannelAccept;
    use std::net::Shutdown;

    for direction in [Shutdown::Read, Shutdown::Write] {
        let rig = rig();
        let mut child = spawn_client(&rig);
        let data = accept(&rig, &mut child);
        assert!(matches!(
            rig.binding.accept_local(data).unwrap(),
            ChannelAccept::Pending
        ));
        let control = accept(&rig, &mut child);
        let cut = control.try_clone().unwrap();
        let ChannelAccept::Live(first) = rig.binding.accept_local(control).unwrap() else {
            panic!("expected paired Client");
        };
        first.control().unwrap().health().unwrap();
        cut.shutdown(direction).unwrap();
        let deadline = Instant::now() + ACCEPT_DEADLINE;
        while rig.binding.status().phase != BindingPhase::Detached {
            assert!(
                Instant::now() < deadline,
                "half-closed control lane was not retired"
            );
            std::thread::yield_now();
        }
        let mut second = admit_pair(&rig, &mut child);
        assert_eq!(first.machine_admission(), second.machine_admission());
        assert_ne!(first.connection_id(), second.connection_id());
        assert!(!first.is_current());
        second.ping().unwrap();
        second.control().unwrap().health().unwrap();
        second.control().unwrap().request_revoke().unwrap();
        drop(second);
        expect_success(&mut child);
    }
}

#[test]
fn reattachment_retires_old_watchers_before_admitting_a_rescan() {
    use rustx_execution_protocol::watch::WatchId;
    use std::num::NonZeroU64;

    let rig = rig();
    let mut child = spawn_client(&rig);
    let mut first = admit_pair(&rig, &mut child);
    let source = Path::new("watched");
    std::fs::create_dir(rig.workspace_path.join(source)).unwrap();
    let retired_id = WatchId::new(NonZeroU64::MIN);
    first.register_watch(retired_id, source, || Ok(())).unwrap();
    let changed = source.join("during-detach");
    rig.binding.disconnect(first.connection_id());
    std::fs::write(rig.workspace_path.join(&changed), b"current").unwrap();

    let mut current = admit_pair(&rig, &mut child);
    assert_eq!(first.admission(), current.admission());
    assert!(!first.is_current());
    assert_eq!(
        current.poll_watch(retired_id, source).unwrap_err().kind(),
        io::ErrorKind::NotFound,
    );
    assert_eq!(
        current.read_range(&changed, 0, 64, None).unwrap().bytes,
        b"current"
    );

    let id = WatchId::new(NonZeroU64::new(2).unwrap());
    current.register_watch(id, source, || Ok(())).unwrap();
    let hint = source.join("after-reattach");
    std::fs::write(rig.workspace_path.join(&hint), b"new").unwrap();
    let deadline = Instant::now() + ACCEPT_DEADLINE;
    loop {
        let notice = current.poll_watch(id, source).unwrap();
        assert_eq!(notice.id, id);
        assert!(!notice.retired);
        assert!(!notice.changed_paths.contains(&changed));
        if notice.changed_paths.contains(&hint) {
            break;
        }
        assert!(
            Instant::now() < deadline,
            "replacement watch did not report the new file"
        );
        std::thread::yield_now();
    }
    current.control().unwrap().request_revoke().unwrap();
    drop(current);
    expect_success(&mut child);
}

#[test]
fn a_silent_control_peer_can_recover_after_the_probe_expires() {
    use nix::sys::{
        signal::{Signal, kill},
        wait::{WaitPidFlag, WaitStatus, waitpid},
    };
    use nix::unistd::Pid;
    struct ResumeOnDrop(Pid);
    impl Drop for ResumeOnDrop {
        fn drop(&mut self) {
            let _ = kill(self.0, Signal::SIGCONT);
        }
    }
    let rig = rig();
    let mut child = spawn_client(&rig);
    let first = admit_pair(&rig, &mut child);
    let control = first.control().unwrap();
    control.health().unwrap();
    let pid = Pid::from_raw(i32::try_from(child.id()).unwrap());
    kill(pid, Signal::SIGSTOP).unwrap();
    let resume = ResumeOnDrop(pid);
    assert_eq!(
        waitpid(pid, Some(WaitPidFlag::WUNTRACED)).unwrap(),
        WaitStatus::Stopped(pid, Signal::SIGSTOP)
    );
    let started = Instant::now();
    assert!(control.health().is_err());
    while rig.binding.status().phase != BindingPhase::Detached {
        assert!(Instant::now() < started + ACCEPT_DEADLINE);
        std::thread::yield_now();
    }
    assert!(started.elapsed() < rustx_execution_protocol::SAME_INSTANCE_RECOVERY_WINDOW);
    drop(resume);
    let second = admit_pair(&rig, &mut child);
    assert_eq!(first.machine_admission(), second.machine_admission());
    assert_ne!(first.connection_id(), second.connection_id());
    second.control().unwrap().health().unwrap();
    second.control().unwrap().request_revoke().unwrap();
    drop(second);
    expect_success(&mut child);
}

#[test]
fn credential_replay_after_eof_never_reconnects() {
    let rig = rig();

    let mut child = spawn_client(&rig);
    let connection = admit_pair(&rig, &mut child);
    drop(connection);
    expect_success(&mut child);
    assert_eq!(rig.binding.status().phase, BindingPhase::Detached);

    // The same owner-only file is still valid input, but the binding is
    // detached: re-admission needs recovery proof, not credential replay.
    let mut replay = spawn_client(&rig);
    let stream = accept(&rig, &mut replay);
    let outcome = rig.binding.accept_local(stream).unwrap();
    assert!(matches!(
        outcome,
        rustx_execution_server::ChannelAccept::Rejected(Reject::RecoveryRequired)
    ));
    assert!(!replay.wait().unwrap().success());
    assert_eq!(rig.binding.status().phase, BindingPhase::Detached);
}

#[test]
fn world_accessible_credential_or_directory_is_denied() {
    let rig = rig();

    // Loosen the credential file: the client refuses before connecting.
    fs::set_permissions(&rig.bundle, fs::Permissions::from_mode(0o644)).unwrap();
    assert!(!client(&rig.bundle).status().unwrap().success());

    // Restore the file but loosen the private directory instead.
    fs::set_permissions(&rig.bundle, fs::Permissions::from_mode(0o600)).unwrap();
    fs::set_permissions(rig.private.path(), fs::Permissions::from_mode(0o755)).unwrap();
    assert!(!client(&rig.bundle).status().unwrap().success());

    assert_never_connected(&rig);
    fs::set_permissions(rig.private.path(), fs::Permissions::from_mode(0o700)).unwrap();
}

#[test]
fn hardlinked_binding_file_is_denied() {
    let rig = rig();
    fs::hard_link(&rig.bundle, rig.private.path().join("alias")).unwrap();
    assert!(!client(&rig.bundle).status().unwrap().success());
    assert_never_connected(&rig);
}

#[test]
fn rejected_hello_consumes_nothing_and_the_client_does_not_retry() {
    let rig = rig();
    let original = fs::read(&rig.bundle).unwrap();

    // Replace the credential inside the published record with a wrong one.
    let mut file = fs::File::open(&rig.bundle).unwrap();
    let mut bootstrap: Bootstrap = read_record(&mut file).unwrap();
    drop(file);
    bootstrap.credential = BindingCredential::from_bytes([0xef; 32]);
    let mut wire = Vec::new();
    write_record(&mut wire, &bootstrap).unwrap();
    fs::write(&rig.bundle, &wire).unwrap();

    let mut child = spawn_client(&rig);
    let stream = accept(&rig, &mut child);
    let outcome = rig.binding.accept_local(stream).unwrap();
    assert!(matches!(
        outcome,
        rustx_execution_server::ChannelAccept::Rejected(Reject::InvalidCredential)
    ));
    assert!(!child.wait().unwrap().success());

    // The reject consumed nothing: reservation stands, the client did not
    // retry, and no artifacts appeared in the private directory.
    assert_eq!(rig.binding.status().phase, BindingPhase::Reserved);
    rig.listener.set_nonblocking(true).unwrap();
    assert_eq!(
        rig.listener.accept().unwrap_err().kind(),
        io::ErrorKind::WouldBlock
    );
    let entries: Vec<_> = fs::read_dir(rig.private.path()).unwrap().collect();
    assert_eq!(entries.len(), 2);

    // The honest bootstrap still wins the live connection.
    rig.listener.set_nonblocking(false).unwrap();
    fs::write(&rig.bundle, &original).unwrap();
    let mut child = spawn_client(&rig);
    let connection = admit_pair(&rig, &mut child);
    drop(connection);
    expect_success(&mut child);
}

#[test]
fn caller_controls_client_shutdown_without_orphan() {
    let rig = rig();
    let mut child = spawn_client(&rig);
    let connection = admit_pair(&rig, &mut child);
    assert_eq!(rig.binding.status().phase, BindingPhase::Live);

    // The caller can always terminate and reap the client; no detached
    // process outlives the test.
    child.kill().unwrap();
    assert!(!child.wait().unwrap().success());
    drop(connection);
    assert_eq!(rig.binding.status().phase, BindingPhase::Detached);
}

#[test]
fn read_range_serves_verified_bytes_at_a_sparse_file_boundary() {
    let rig = rig();
    // A sparse file with a marker near EOF: the read is bounded and offset-exact.
    let path = rig.workspace_path.join("blob");
    let marker = b"MARKER!";
    let marker_at = 1024 * 1024 + 13;
    let mut file = fs::File::create(&path).unwrap();
    file.seek(SeekFrom::Start(marker_at)).unwrap();
    file.write_all(marker).unwrap();
    drop(file);

    let expected =
        rustx_confined_fs::FileMetadata::of(&std::fs::File::open(&path).unwrap()).unwrap();

    let mut child = spawn_client(&rig);
    let mut connection = admit_pair(&rig, &mut child);

    let range = connection
        .read_range(Path::new("blob"), marker_at, 64, None)
        .unwrap();
    assert_eq!(range.bytes, marker);
    assert_eq!(range.offset, marker_at);
    assert_eq!(range.next_offset, None);
    assert_eq!(range.metadata.size.get(), expected.size);
    assert_eq!(range.metadata.revision, expected.revision);
    assert_eq!(range.metadata.identity, expected.identity);
    assert_eq!(range.metadata.modified_at_ms, expected.modified_at_ms);

    // A bounded mid-file read returns the exact slice and a live cursor.
    let range = connection
        .read_range(Path::new("blob"), 7, 64, None)
        .unwrap();
    assert_eq!(range.bytes, vec![0; 64]);
    assert_eq!(range.next_offset, Some(7 + 64));
    assert_eq!(range.metadata.revision, expected.revision);

    // Reading exactly at EOF yields empty bytes, the same stamp, and no
    // continuation.
    let range = connection
        .read_range(Path::new("blob"), expected.size, 64, None)
        .unwrap();
    assert_eq!(range.bytes, Vec::<u8>::new());
    assert_eq!(range.offset, expected.size);
    assert_eq!(range.next_offset, None);
    assert_eq!(range.metadata.revision, expected.revision);

    drop(connection);
    expect_success(&mut child);
}

#[test]
fn a_fully_consumed_empty_file_is_a_valid_read() {
    let rig = rig();
    let path = rig.workspace_path.join("empty");
    fs::write(&path, b"").unwrap();
    let expected =
        rustx_confined_fs::FileMetadata::of(&std::fs::File::open(&path).unwrap()).unwrap();

    let mut child = spawn_client(&rig);
    let mut connection = admit_pair(&rig, &mut child);

    let range = connection
        .read_range(Path::new("empty"), 0, 64, None)
        .unwrap();
    assert_eq!(range.bytes, Vec::<u8>::new());
    assert_eq!(range.offset, 0);
    assert_eq!(range.next_offset, None);
    assert_eq!(range.metadata.size.get(), expected.size);
    assert_eq!(range.metadata.revision, expected.revision);
    assert_eq!(range.metadata.identity, expected.identity);

    connection.ping().unwrap();
    drop(connection);
    expect_success(&mut child);
}

#[test]
fn stale_expected_revision_is_a_conflict_not_a_read() {
    let rig = rig();
    let path = rig.workspace_path.join("asset");
    fs::write(&path, b"first").unwrap();

    let mut child = spawn_client(&rig);
    let mut connection = admit_pair(&rig, &mut child);

    let range = connection
        .read_range(Path::new("asset"), 0, 64, None)
        .unwrap();
    fs::write(&path, b"second").unwrap();
    let error = connection
        .read_range(Path::new("asset"), 0, 64, Some(&range.metadata.revision))
        .unwrap_err();
    assert_eq!(error.kind(), io::ErrorKind::AlreadyExists);

    // The connection survives an ordinary typed error reply.
    connection.ping().unwrap();
    drop(connection);
    expect_success(&mut child);
}

#[test]
fn read_lines_pages_a_large_file_in_single_bounded_exchanges() {
    let rig = rig();
    // ~1 MiB of short lines: an early small page and a late page each
    // complete as one typed exchange — the client never ships the file.
    let path = rig.workspace_path.join("large.log");
    let mut file = fs::File::create(&path).unwrap();
    for index in 0..60_000u64 {
        writeln!(file, "line{index}").unwrap();
    }
    drop(file);
    let expected =
        rustx_confined_fs::FileMetadata::of(&std::fs::File::open(&path).unwrap()).unwrap();

    let mut child = spawn_client(&rig);
    let mut connection = admit_pair(&rig, &mut child);

    // The early page returns only the requested window and a counted
    // total over the whole — still-validated — source.
    let page = connection
        .read_lines(Path::new("large.log"), 1, Some(3), None)
        .unwrap();
    assert_eq!(page.text, "line0\nline1\nline2");
    assert_eq!(page.shown_lines, 3);
    assert_eq!(page.total_lines, 60_001);
    assert_eq!(page.end, LineEnd::RequestedLimit);
    assert_eq!(page.metadata.revision, expected.revision);
    assert_eq!(page.metadata.size.get(), expected.size);
    assert_eq!(page.metadata.identity, expected.identity);

    // A late page near EOF is one bounded exchange: the six addressed
    // lines plus the source's trailing empty element.
    let page = connection
        .read_lines(
            Path::new("large.log"),
            59_995,
            None,
            Some(&expected.revision),
        )
        .unwrap();
    assert_eq!(
        page.text,
        "line59994\nline59995\nline59996\nline59997\nline59998\nline59999\n"
    );
    assert_eq!(page.shown_lines, 7);
    assert_eq!(page.total_lines, 60_001);
    assert_eq!(page.end, LineEnd::Complete);
    assert_eq!(page.metadata.revision, expected.revision);

    drop(connection);
    expect_success(&mut child);
}

#[test]
fn read_lines_reports_end_reasons_and_keeps_stable_semantics() {
    let rig = rig();
    let path = rig.workspace_path.join("big-line");
    // A first line over the 50KB budget: a diagnostic page, not an error.
    let mut bytes = vec![b'x'; 60 * 1024];
    bytes.extend_from_slice(b"\nrest");
    fs::write(&path, &bytes).unwrap();

    let mut child = spawn_client(&rig);
    let mut connection = admit_pair(&rig, &mut child);

    let page = connection
        .read_lines(Path::new("big-line"), 1, None, None)
        .unwrap();
    assert_eq!(page.shown_lines, 0);
    assert_eq!(page.text, "");
    assert_eq!(page.total_lines, 2);
    assert_eq!(
        page.end,
        LineEnd::FirstLineTooLarge {
            bytes: rustx_execution_protocol::DecimalU64::new((60 * 1024) as u64)
        }
    );

    // An offset beyond the source is a typed page state, not an error.
    let page = connection
        .read_lines(Path::new("big-line"), 9, None, None)
        .unwrap();
    assert_eq!(page.end, LineEnd::OffsetPastEnd);
    assert_eq!(page.shown_lines, 0);

    // Skipping the oversized line pages the remainder normally.
    let page = connection
        .read_lines(Path::new("big-line"), 2, None, None)
        .unwrap();
    assert_eq!(page.text, "rest");
    assert_eq!(page.end, LineEnd::Complete);

    drop(connection);
    expect_success(&mut child);
}

#[test]
fn read_lines_stale_revision_is_a_conflict_not_a_read() {
    let rig = rig();
    let path = rig.workspace_path.join("asset");
    fs::write(&path, b"first\n").unwrap();

    let mut child = spawn_client(&rig);
    let mut connection = admit_pair(&rig, &mut child);

    let page = connection
        .read_lines(Path::new("asset"), 1, None, None)
        .unwrap();
    fs::write(&path, b"second\n").unwrap();
    let error = connection
        .read_lines(Path::new("asset"), 1, None, Some(&page.metadata.revision))
        .unwrap_err();
    assert_eq!(error.kind(), io::ErrorKind::AlreadyExists);

    // The connection survives an ordinary typed error reply.
    connection.ping().unwrap();
    drop(connection);
    expect_success(&mut child);
}

#[test]
fn read_lines_refuses_non_utf8_and_keeps_the_connection_live() {
    let rig = rig();
    let path = rig.workspace_path.join("binary");
    fs::write(&path, b"text\xFFtail").unwrap();

    let mut child = spawn_client(&rig);
    let mut connection = admit_pair(&rig, &mut child);

    // A non-UTF-8 source is a semantic refusal — InvalidData, never a
    // fabrication — and it never retires the connection.
    let error = connection
        .read_lines(Path::new("binary"), 1, None, None)
        .unwrap_err();
    assert_eq!(error.kind(), io::ErrorKind::InvalidData);
    connection.ping().unwrap();

    // Invalid bytes after the requested page are still the refusal: the
    // scanner validates the whole source, not only the shown window.
    fs::write(&path, b"ok\n\xFF").unwrap();
    let error = connection
        .read_lines(Path::new("binary"), 1, Some(1), None)
        .unwrap_err();
    assert_eq!(error.kind(), io::ErrorKind::InvalidData);

    // The same connection still serves a clean page afterward.
    fs::write(&path, b"clean\n").unwrap();
    let page = connection
        .read_lines(Path::new("binary"), 1, None, None)
        .unwrap();
    assert_eq!(page.text, "clean\n");
    assert_eq!(page.end, LineEnd::Complete);

    drop(connection);
    expect_success(&mut child);
}

/// One committed document-fixture corpus file copied into the test
/// workspace under the same leaf name.
fn copy_document_fixture(rig: &Rig, fixture: &str) -> PathBuf {
    let root = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../tests/fixtures/read/documents")
        .join(fixture);
    let target = rig
        .workspace_path
        .join(Path::new(fixture).file_name().unwrap());
    fs::copy(&root, &target).unwrap();
    target
}

#[test]
fn read_document_decodes_every_whitelisted_format() {
    let rig = rig();
    // Every whitelisted format decodes through the real client into the
    // same deterministic Markdown the native Read tool projects.
    let fixtures: &[(&str, &[&str])] = &[
        (
            "pdf/small-text.pdf",
            &[
                "The rustX document projection.",
                "Hello from a text-layer PDF.",
            ],
        ),
        (
            "docx/small.docx",
            &["## Quarterly Report", "Revenue grew", "| North | 120 |"],
        ),
        (
            "xlsx/small.xlsx",
            &["## Summary", "| Total revenue | 215 |"],
        ),
        (
            "pptx/small.pptx",
            &["## Project Kickoff", "## Budget Review"],
        ),
    ];
    let mut child = spawn_client(&rig);
    let mut connection = admit_pair(&rig, &mut child);

    for (fixture, fragments) in fixtures {
        let target = copy_document_fixture(&rig, fixture);
        let name = target.file_name().unwrap().to_owned();
        let expected =
            rustx_confined_fs::FileMetadata::of(&std::fs::File::open(&target).unwrap()).unwrap();
        let page = connection
            .read_document(Path::new(&name), 1, None, Some(&expected.revision))
            .unwrap();
        assert!(!page.text.is_empty(), "{fixture} produced no page");
        assert!(page.shown_lines >= 1);
        assert!(page.total_lines >= 1);
        assert_eq!(page.end, LineEnd::Complete, "{fixture}");
        // The logical source is the decoded Markdown, independent of the
        // compressed bytes the stamp describes.
        assert!(page.logical_bytes > 0);
        assert_eq!(page.source.revision, expected.revision);
        assert_eq!(page.source.identity, expected.identity);
        assert_eq!(page.source.size.get(), expected.size);
        for fragment in *fragments {
            assert!(
                page.text.contains(fragment),
                "{fixture} page missing {fragment:?}: {}",
                page.text
            );
        }
    }

    drop(connection);
    expect_success(&mut child);
}

#[test]
fn read_document_serves_deterministic_pages_and_stale_revisions_conflict() {
    let rig = rig();
    let target = copy_document_fixture(&rig, "docx/larger.docx");
    let name = target.file_name().unwrap().to_owned();

    let mut child = spawn_client(&rig);
    let mut connection = admit_pair(&rig, &mut child);

    // One bounded exchange pages the decoded text: a limited window is a
    // typed page, never the whole projection or the binary source.
    let page = connection
        .read_document(Path::new(&name), 1, Some(2), None)
        .unwrap();
    assert_eq!(page.shown_lines, 2);
    assert_eq!(page.end, LineEnd::RequestedLimit);
    assert!(page.total_lines > 2);
    let logical = page.logical_bytes;
    assert!(logical > page.text.len() as u64);

    // The projection is deterministic: the identical request returns
    // byte-for-byte the same page and the same stamp.
    let again = connection
        .read_document(Path::new(&name), 1, Some(2), None)
        .unwrap();
    assert_eq!(page, again);

    // A stale expected revision is a conflict, never a served page —
    // and the connection stays live.
    fs::write(&target, b"changed").unwrap();
    let error = connection
        .read_document(Path::new(&name), 1, None, Some(&page.source.revision))
        .unwrap_err();
    assert_eq!(error.kind(), io::ErrorKind::AlreadyExists);
    connection.ping().unwrap();

    drop(connection);
    expect_success(&mut child);
}

#[test]
fn read_document_refuses_unsupported_corrupt_oversized_and_textless() {
    let rig = rig();
    // A non-whitelisted source, a corrupt document, a sparse over-cap
    // source, and a valid document with no text layer — each is a
    // distinct typed refusal, never a page and never a disconnect.
    fs::write(rig.workspace_path.join("notes.md"), b"# notes\n").unwrap();
    fs::write(rig.workspace_path.join("legacy.doc"), b"old\n").unwrap();
    fs::write(rig.workspace_path.join("broken.docx"), vec![b'x'; 4096]).unwrap();
    let huge = rig.workspace_path.join("huge.xlsx");
    let file = fs::File::create(&huge).unwrap();
    file.set_len(rustx_execution_protocol::MAX_DOCUMENT_SOURCE_BYTES as u64 + 1)
        .unwrap();
    drop(file);
    copy_document_fixture(&rig, "pdf/scanned-no-text.pdf");

    let mut child = spawn_client(&rig);
    let mut connection = admit_pair(&rig, &mut child);

    for path in [Path::new("notes.md"), Path::new("legacy.doc")] {
        let error = connection.read_document(path, 1, None, None).unwrap_err();
        assert_eq!(
            error.kind(),
            io::ErrorKind::Unsupported,
            "{}",
            path.display()
        );
    }
    let error = connection
        .read_document(Path::new("broken.docx"), 1, None, None)
        .unwrap_err();
    assert_eq!(error.kind(), io::ErrorKind::InvalidData);
    // The over-cap source is refused by the stamped-size bound: the
    // parser never ran, proven by the deterministic FileTooLarge kind.
    let error = connection
        .read_document(Path::new("huge.xlsx"), 1, None, None)
        .unwrap_err();
    assert_eq!(error.kind(), io::ErrorKind::FileTooLarge);
    let error = connection
        .read_document(Path::new("scanned-no-text.pdf"), 1, None, None)
        .unwrap_err();
    assert_eq!(error.kind(), io::ErrorKind::InvalidData);
    assert!(error.to_string().contains("text layer"), "{error}");

    // Every refusal left the connection live and still serving.
    let page = connection
        .read_document(Path::new("notes.md"), 1, None, None)
        .unwrap_err();
    assert_eq!(page.kind(), io::ErrorKind::Unsupported);
    connection.ping().unwrap();

    drop(connection);
    expect_success(&mut child);
}

#[test]
fn byte_ranges_accept_absolute_paths_but_reject_symlinks_and_traversal() {
    let rig = rig();
    fs::write(rig.workspace_path.join("inside"), b"ok").unwrap();
    let outside = private_dir();
    fs::write(outside.1.join("secret"), b"no").unwrap();
    std::os::unix::fs::symlink("inside", rig.workspace_path.join("link")).unwrap();
    std::os::unix::fs::symlink(&outside.1, rig.workspace_path.join("escape")).unwrap();

    let mut child = spawn_client(&rig);
    let mut connection = admit_pair(&rig, &mut child);

    for path in [
        PathBuf::from("link"),
        PathBuf::from("escape/secret"),
        PathBuf::from("../escape/secret"),
        PathBuf::from("./inside"),
        rig.workspace_path.join("escape/secret"),
        rig.workspace_path.join("../inside"),
    ] {
        assert!(
            connection.read_range(&path, 0, 64, None).is_err(),
            "{}",
            path.display()
        );
    }

    assert_eq!(
        connection
            .read_range(&outside.1.join("secret"), 0, 64, None)
            .unwrap()
            .bytes,
        b"no"
    );
    drop(connection);
    expect_success(&mut child);
}

#[test]
fn oversized_and_zero_requests_are_invalid_not_reads() {
    let rig = rig();
    fs::write(rig.workspace_path.join("asset"), b"bytes").unwrap();

    let mut child = spawn_client(&rig);
    let mut connection = admit_pair(&rig, &mut child);

    for max_bytes in [0, 64 * 1024 + 1] {
        let error = connection
            .read_range(Path::new("asset"), 0, max_bytes, None)
            .unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::InvalidInput, "{max_bytes}");
    }

    drop(connection);
    expect_success(&mut child);
}

#[test]
fn metadata_and_directory_cover_root_and_leaf_symlinks() {
    let rig = rig();
    fs::write(rig.workspace_path.join("file"), b"bytes").unwrap();
    fs::create_dir(rig.workspace_path.join("sub")).unwrap();
    std::os::unix::fs::symlink("file", rig.workspace_path.join("link")).unwrap();
    // A symlinked intermediate component must still be refused.
    let outside = private_dir();
    fs::write(outside.1.join("secret"), b"no").unwrap();
    std::os::unix::fs::symlink(&outside.1, rig.workspace_path.join("escape")).unwrap();

    let mut child = spawn_client(&rig);
    let mut connection = admit_pair(&rig, &mut child);

    // The root itself answers with a directory stamp and pages its names
    // sorted, leaf symlinks reported — never followed.
    let root = connection.entry_metadata(Path::new("")).unwrap();
    assert_eq!(root.kind, EntryKind::Directory);
    let page = connection
        .directory_page(Path::new(""), 0, 16, None)
        .unwrap();
    let names: Vec<&str> = page.entries.iter().map(|e| e.name.as_str()).collect();
    assert_eq!(names, ["escape", "file", "link", "sub"]);
    assert_eq!(page.next_offset, None);
    let kind_of = |name: &str| {
        page.entries
            .iter()
            .find(|e| e.name == name)
            .unwrap()
            .metadata
            .kind
    };
    assert_eq!(kind_of("escape"), EntryKind::Symlink);
    assert_eq!(kind_of("file"), EntryKind::RegularFile);
    assert_eq!(kind_of("link"), EntryKind::Symlink);
    assert_eq!(kind_of("sub"), EntryKind::Directory);

    // A leaf symlink's own metadata is allowed.
    assert_eq!(
        connection.entry_metadata(Path::new("link")).unwrap().kind,
        EntryKind::Symlink
    );
    assert_eq!(
        connection.entry_metadata(Path::new("sub")).unwrap().kind,
        EntryKind::Directory
    );

    // Traversal, symlinked intermediates, absolute and embedded-`.`
    // paths are refused — the link itself is never followed. A raw `.`
    // is refused on the wire too: only the endpoint's lexical helper may
    // spell the root as `.`, normalizing to the empty path first.
    for path in [
        "../outside",
        "escape/secret",
        "/etc",
        ".",
        "sub/../file",
        "sub/./file",
    ] {
        assert!(
            connection.entry_metadata(Path::new(path)).is_err(),
            "{path}"
        );
        assert!(
            connection
                .directory_page(Path::new(path), 0, 16, None)
                .is_err(),
            "{path}"
        );
    }
    // A regular file is not pageable as a directory: the physical
    // ENOTDIR surfaces as the stable `not-found` wire answer.
    assert_eq!(
        connection
            .directory_page(Path::new("file"), 0, 16, None)
            .unwrap_err()
            .kind(),
        io::ErrorKind::NotFound
    );
    for limit in [0, 129] {
        assert_eq!(
            connection
                .directory_page(Path::new(""), 0, limit, None)
                .unwrap_err()
                .kind(),
            io::ErrorKind::InvalidInput,
            "{limit}"
        );
    }

    drop(connection);
    expect_success(&mut child);
}

#[test]
fn directory_and_skill_pages_cross_4096_under_one_revision() {
    let rig = rig();
    for index in (0..4096).rev() {
        fs::write(rig.workspace_path.join(format!(".{index:04}")), []).unwrap();
    }
    fs::create_dir(rig.workspace_path.join("node_modules")).unwrap();
    for name in ["visible", "z"] {
        fs::write(rig.workspace_path.join(name), []).unwrap();
    }
    let mut child = spawn_client(&rig);
    let mut connection = admit_pair(&rig, &mut child);
    let path = Path::new("");
    let revision = connection.entry_metadata(path).unwrap().stamp.revision;
    for offset in (0..4096_u32).step_by(128) {
        let page = connection
            .directory_page(path, offset, 128, Some(&revision))
            .unwrap();
        assert_eq!(page.revision, revision);
        assert_eq!(page.skipped, 0);
        assert_eq!(page.entries.len(), 128);
        for (entry, index) in page.entries.iter().zip(offset..) {
            assert_eq!(entry.name, format!(".{index:04}"));
        }
        assert_eq!(page.next_offset, Some(offset + 128));
    }
    let tail = connection
        .directory_page(path, 4096, 3, Some(&revision))
        .unwrap();
    assert_eq!(
        tail.entries
            .iter()
            .map(|entry| entry.name.as_str())
            .collect::<Vec<_>>(),
        ["node_modules", "visible", "z"]
    );
    assert_eq!(tail.next_offset, None);

    let deadline = Instant::now() + ACCEPT_DEADLINE;
    let hidden = connection
        .skill_directory_page_until(path, 3968, 128, Some(&revision), deadline)
        .unwrap();
    assert_eq!(hidden.entries.len(), 0);
    assert_eq!(hidden.skipped, 128);
    assert_eq!(hidden.next_offset, Some(4096));
    let mixed = connection
        .skill_directory_page_until(path, 4096, 2, Some(&revision), deadline)
        .unwrap();
    assert_eq!(mixed.skipped, 1);
    assert_eq!(mixed.entries.len(), 1);
    assert_eq!(mixed.entries[0].name, "visible");
    assert_eq!(mixed.next_offset, Some(4098));
    let last = connection
        .skill_directory_page_until(path, 4098, 2, Some(&revision), deadline)
        .unwrap();
    assert_eq!(last.skipped, 0);
    assert_eq!(last.entries[0].name, "z");
    assert_eq!(last.next_offset, None);

    fs::rename(rig.workspace_path.join("z"), rig.workspace_path.join("a")).unwrap();
    let stale = connection
        .skill_directory_page_until(path, 4098, 2, Some(&revision), deadline)
        .unwrap_err();
    assert_eq!(stale.kind(), io::ErrorKind::AlreadyExists);
    let stale = connection
        .directory_page(path, 4098, 2, Some(&revision))
        .unwrap_err();
    assert_eq!(stale.kind(), io::ErrorKind::AlreadyExists);
    connection.ping().unwrap();
    drop(connection);
    expect_success(&mut child);
}

#[test]
fn directory_pages_bound_the_listing_and_reject_stale_revisions() {
    let rig = rig();
    for name in ["a", "b", "c"] {
        fs::write(rig.workspace_path.join(name), name.as_bytes()).unwrap();
    }

    let mut child = spawn_client(&rig);
    let mut connection = admit_pair(&rig, &mut child);

    // A bound smaller than the directory pages with a continuation
    // cursor; resuming returns the remainder and no cursor.
    let first = connection
        .directory_page(Path::new(""), 0, 2, None)
        .unwrap();
    assert_eq!(
        first
            .entries
            .iter()
            .map(|e| e.name.as_str())
            .collect::<Vec<_>>(),
        ["a", "b"]
    );
    assert_eq!(first.next_offset, Some(2));
    let rest = connection
        .directory_page(Path::new(""), 2, 16, None)
        .unwrap();
    assert_eq!(
        rest.entries
            .iter()
            .map(|e| e.name.as_str())
            .collect::<Vec<_>>(),
        ["c"]
    );
    assert_eq!(rest.next_offset, None);

    // A membership change between pages makes the earlier revision
    // stale: the expected revision conflicts like a file's does.
    fs::write(rig.workspace_path.join("d"), b"d").unwrap();
    let error = connection
        .directory_page(Path::new(""), 0, 16, Some(&first.revision))
        .unwrap_err();
    assert_eq!(error.kind(), io::ErrorKind::AlreadyExists);
    connection.ping().unwrap();

    drop(connection);
    expect_success(&mut child);
}

#[test]
fn revocation_linearizes_before_any_new_request() {
    let rig = rig();
    fs::write(rig.workspace_path.join("asset"), b"bytes").unwrap();

    let mut child = spawn_client(&rig);
    let mut connection = admit_pair(&rig, &mut child);
    connection
        .read_range(Path::new("asset"), 0, 64, None)
        .unwrap();

    rig.binding.revoke();
    let error = connection
        .read_range(Path::new("asset"), 0, 64, None)
        .unwrap_err();
    assert_eq!(error.kind(), io::ErrorKind::PermissionDenied);
    assert!(connection.ping().is_err());

    drop(connection);
    expect_terminal_refusal(&rig, &mut child);
}

#[test]
fn a_tampered_bundle_cannot_advertise_capabilities_the_client_lacks() {
    // A reservation demanding a capability the client does not implement:
    // the client claims only what it physically owns and is rejected.
    let rig = rig_with(BTreeSet::from([Capability::Files]));
    let mut child = spawn_client(&rig);
    let stream = accept(&rig, &mut child);
    let outcome = rig.binding.accept_local(stream).unwrap();
    assert!(matches!(
        outcome,
        rustx_execution_server::ChannelAccept::Rejected(Reject::MissingCapabilities)
    ));
    assert!(!child.wait().unwrap().success());
    assert_eq!(rig.binding.status().phase, BindingPhase::Reserved);

    // And a bundle carrying a foreign `capabilities` field is not a valid
    // record at all: unknown fields are refused before any connect.
    let fresh = rig_with(BTreeSet::from([Capability::Connection]));
    let mut file = fs::File::open(&fresh.bundle).unwrap();
    let mut record: serde_json::Value = read_record(&mut file).unwrap();
    drop(file);
    record["capabilities"] = serde_json::json!(["files"]);
    let mut file = fs::File::create(&fresh.bundle).unwrap();
    write_record(&mut file, &record).unwrap();
    drop(file);
    assert!(!client(&fresh.bundle).status().unwrap().success());
    assert_never_connected(&fresh);
}

#[test]
fn a_foreign_protocol_version_never_connects() {
    let rig = rig();
    let mut file = fs::File::open(&rig.bundle).unwrap();
    let mut bootstrap: Bootstrap = read_record(&mut file).unwrap();
    drop(file);
    bootstrap.version = rustx_execution_protocol::PROTOCOL_VERSION + 1;
    let mut file = fs::File::create(&rig.bundle).unwrap();
    write_record(&mut file, &bootstrap).unwrap();
    drop(file);

    assert!(!client(&rig.bundle).status().unwrap().success());
    assert_never_connected(&rig);
}

#[cfg(target_os = "linux")]
fn spawn_mount_client(rig: &Rig, physical: &Path, scratch: &Path) -> Child {
    let bwrap = std::env::var_os("PATH")
        .into_iter()
        .flat_map(|paths| std::env::split_paths(&paths).collect::<Vec<_>>())
        .map(|dir| dir.join("bwrap"))
        .find(|path| {
            path.is_file()
                && fs::metadata(path).is_ok_and(|meta| meta.permissions().mode() & 0o111 != 0)
        })
        .expect("the mount-view proof requires an executable `bwrap` on PATH");

    // `bwrap --ro-bind / / --bind <physical> <workspace> -- <client>`:
    // inside the namespace the same absolute workspace path resolves to a
    // different physical directory than the server sees.
    let mut command = Command::new(bwrap);
    command
        .arg("--ro-bind")
        .arg("/")
        .arg("/")
        .arg("--dev")
        .arg("/dev")
        .arg("--setenv")
        .arg("PATH")
        .arg(std::env::var_os("PATH").expect("Git fixture PATH"))
        .arg("--bind")
        .arg(physical)
        .arg(&rig.workspace_path)
        .arg("--tmpfs")
        .arg(scratch)
        .arg("--setenv")
        .arg("TMPDIR")
        .arg(scratch)
        .arg("--setenv")
        .arg("HOME")
        .arg(scratch)
        .arg("--")
        .arg(env!("CARGO_BIN_EXE_rustx-execution-client"))
        .arg("--binding-file")
        .arg(&rig.bundle)
        .env_clear()
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::piped());
    command.spawn().unwrap()
}

/// T02 proof fragment: data is read and tree mutations cross through a
/// physically distinct mount view. Opt-in manual evidence only — run
/// `test-support/prove_execution_mount_view.sh`, which requires Linux and
/// bubblewrap and exports `RUSTX_MOUNT_VIEW_PROOF`. Running it any other way
/// fails loudly instead of claiming a proof that never happened.
#[cfg(target_os = "linux")]
#[test]
#[ignore = "opt-in bwrap proof; run test-support/prove_execution_mount_view.sh"]
#[allow(clippy::too_many_lines)] // One real namespace owns every asserted side effect.
fn filesystem_operations_use_the_private_mount_view() {
    use rustx_execution_protocol::changes::{ChangeReply, ChangeRequest};
    use rustx_execution_protocol::process::{OperationId, ProcessOperationKey};
    use rustx_execution_protocol::watch::WatchId;

    assert!(
        std::env::var_os("RUSTX_MOUNT_VIEW_PROOF").is_some(),
        "opt-in proof only: run test-support/prove_execution_mount_view.sh"
    );
    // bwrap is a hard requirement of the proof: its absence fails here
    // rather than silently proving nothing.
    let rig = rig_with(BTreeSet::from([
        Capability::Connection,
        Capability::ReadRange,
        Capability::TreeMutations,
        Capability::FileWatches,
        Capability::WorkspaceChanges,
    ]));
    // The marker lives only in the physical directory that the client's
    // private mount view substitutes for the workspace path.
    let physical = private_dir();
    let marker = b"mount-view-proof-marker";
    fs::write(physical.1.join("marker"), marker).unwrap();

    let scratch = private_dir();
    for args in [&["init", "-q"][..], &["add", "marker"]] {
        assert!(
            Command::new("git")
                .args(args)
                .current_dir(&physical.1)
                .status()
                .unwrap()
                .success()
        );
    }
    fs::write(physical.1.join(".git/info/exclude"), "ignored\n").unwrap();
    fs::write(physical.1.join("ignored"), b"pre-capture\n").unwrap();

    let mut child = spawn_mount_client(&rig, &physical.1, &scratch.1);

    let mut connection = admit_pair(&rig, &mut child);

    // Server side: the bound workspace path holds no marker before the RPC.
    let server_marker = rig.workspace_path.join("marker");
    assert_eq!(
        fs::metadata(&server_marker).unwrap_err().kind(),
        io::ErrorKind::NotFound
    );

    // The client's distinct view still serves the exact bytes through the
    // same absolute workspace path the bootstrap binds.
    let range = connection
        .read_range(Path::new("marker"), 0, 64, None)
        .unwrap();
    assert_eq!(range.bytes, marker);
    assert_eq!(range.offset, 0);
    assert_eq!(range.next_offset, None);

    let admission = connection.admission().unwrap();
    let key = ProcessOperationKey {
        incarnation: admission.server_incarnation,
        session: admission.session.clone(),
        instance: admission.instance.clone(),
        generation: admission.generation,
        operation: OperationId::new(),
    };
    let deadline = Instant::now() + Duration::from_secs(30);
    let mut request = |request| {
        connection
            .workspace_changes(request, deadline, || Ok(()))
            .unwrap()
    };
    assert_eq!(
        request(ChangeRequest::Begin { key: key.clone() }),
        ChangeReply::Accepted
    );
    loop {
        match request(ChangeRequest::Baseline { key: key.clone() }) {
            ChangeReply::BaselineReady => break,
            ChangeReply::Pending => std::thread::yield_now(),
            other => panic!("unexpected baseline state: {other:?}"),
        }
    }
    assert_eq!(
        request(ChangeRequest::Capture {
            key: key.clone(),
            path: "ignored".into(),
        }),
        ChangeReply::Accepted
    );
    fs::write(physical.1.join("ignored"), b"post-capture\n").unwrap();
    fs::write(physical.1.join("marker"), b"changed-git-file\n").unwrap();
    let extra = physical.1.join("tail");
    fs::create_dir(&extra).unwrap();
    for index in 2..=500 {
        fs::write(
            extra.join(format!("{index:03}")),
            format!("snapshot {index}\n"),
        )
        .unwrap();
    }
    assert_eq!(
        request(ChangeRequest::Finish { key: key.clone() }),
        ChangeReply::Accepted
    );
    let summary = loop {
        match request(ChangeRequest::Summary {
            key: key.clone(),
            offset: 0,
        }) {
            ChangeReply::Summary(Some(summary)) => break summary,
            ChangeReply::Pending => std::thread::yield_now(),
            other => panic!("unexpected summary state: {other:?}"),
        }
    };
    assert_eq!(summary.total, 501);
    assert_eq!(summary.added, 501);
    assert_eq!(summary.deleted, 2);
    assert_eq!(
        summary
            .files
            .iter()
            .take(2)
            .map(|file| file.display.as_str())
            .collect::<Vec<_>>(),
        ["ignored", "marker"]
    );
    let mut page = summary;
    while let Some(offset) = page.next_offset {
        assert_eq!(offset, page.offset + page.files.len());
        let ChangeReply::Summary(Some(next)) = request(ChangeRequest::Summary {
            key: key.clone(),
            offset,
        }) else {
            panic!("missing workspace page")
        };
        assert_eq!(next.previous_offset, Some(page.offset));
        page = next;
    }
    assert_eq!(page.offset + page.files.len(), 501);
    assert_eq!(page.files.last().unwrap().display, "tail/500");
    fs::remove_dir_all(extra).unwrap();
    for (index, before, after) in [
        (500, "", "snapshot 500"),
        (0, "pre-capture", "post-capture"),
        (1, "mount-view-proof-marker", "changed-git-file"),
    ] {
        assert_eq!(
            request(ChangeRequest::Compare {
                key: key.clone(),
                index
            }),
            ChangeReply::Accepted
        );
        let comparison = loop {
            match request(ChangeRequest::Comparison {
                key: key.clone(),
                index,
            }) {
                ChangeReply::Comparison {
                    index: found,
                    comparison: Some(comparison),
                } => {
                    assert_eq!(found, index);
                    break comparison;
                }
                ChangeReply::Pending => std::thread::yield_now(),
                other => panic!("unexpected comparison state: {other:?}"),
            }
        };
        assert_eq!(comparison.hunks.len(), 1);
        assert_eq!(comparison.hunks[0].old_text.trim_end(), before);
        assert_eq!(comparison.hunks[0].new_text.trim_end(), after);
    }
    assert_eq!(
        request(ChangeRequest::Release { key: key.clone() }),
        ChangeReply::Accepted
    );
    assert_eq!(
        request(ChangeRequest::Summary { key, offset: 0 }),
        ChangeReply::Unavailable
    );
    assert!(!rig.workspace_path.join("ignored").exists());
    fs::write(physical.1.join("marker"), marker).unwrap();

    let create = TreeMutation::CreateDirectory {
        path: "new/nested".into(),
        recursive: true,
    };
    let denied = connection
        .mutate_tree(create.clone(), || {
            Err(io::Error::from(io::ErrorKind::Interrupted))
        })
        .unwrap_err();
    assert_eq!(denied.kind(), io::ErrorKind::Interrupted);
    assert!(!physical.1.join("new").exists());
    connection.mutate_tree(create, || Ok(())).unwrap();
    connection
        .mutate_tree(
            TreeMutation::Copy {
                source: "marker".into(),
                destination: "new/nested/copied".into(),
                recursive: false,
            },
            || Ok(()),
        )
        .unwrap();
    assert_eq!(
        fs::read(physical.1.join("new/nested/copied")).unwrap(),
        marker
    );
    assert!(!rig.workspace_path.join("new").exists());

    let id = WatchId::new(std::num::NonZeroU64::MIN);
    let source = Path::new("new/nested");
    connection.register_watch(id, source, || Ok(())).unwrap();
    fs::write(physical.1.join("new/nested/client-only"), b"hint").unwrap();
    let deadline = std::time::Instant::now() + Duration::from_secs(5);
    loop {
        let change = connection.poll_watch(id, source).unwrap();
        assert_eq!(change.id, id);
        assert!(!change.retired);
        if change.changed_paths.contains(&source.join("client-only")) {
            break;
        }
        assert!(
            std::time::Instant::now() < deadline,
            "the Client's private mount observer did not see the change"
        );
        std::thread::yield_now();
    }
    assert!(!rig.workspace_path.join("new/nested/client-only").exists());
    connection.control().unwrap().stop_watch(id).unwrap();
    assert_eq!(
        connection.poll_watch(id, source).unwrap_err().kind(),
        io::ErrorKind::NotFound,
    );
    // Remove a symlink without following its target. An absent leaf succeeds
    // under the explicit force contract.
    std::os::unix::fs::symlink("../../marker", physical.1.join("new/nested/link")).unwrap();
    let unlink = TreeMutation::Remove {
        path: "new/nested/link".into(),
        recursive: true,
        force: true,
    };
    connection.mutate_tree(unlink.clone(), || Ok(())).unwrap();
    assert!(!physical.1.join("new/nested/link").is_symlink());
    connection.mutate_tree(unlink, || Ok(())).unwrap();
    connection
        .mutate_tree(
            TreeMutation::Remove {
                path: "new".into(),
                recursive: true,
                force: false,
            },
            || Ok(()),
        )
        .unwrap();
    assert!(!physical.1.join("new").exists());
    assert_eq!(fs::read(physical.1.join("marker")).unwrap(), marker);

    assert_eq!(
        fs::metadata(&server_marker).unwrap_err().kind(),
        io::ErrorKind::NotFound
    );

    drop(connection);
    expect_success(&mut child);
}

#[cfg(target_os = "linux")]
#[test]
#[ignore = "opt-in bwrap proof; run test-support/prove_execution_mount_view.sh"]
#[allow(clippy::too_many_lines)] // One authenticated mount session owns all observed effects.
fn workspace_python_prepares_and_runs_in_the_private_mount_view() {
    use rustx_execution_protocol::WorkspacePythonStatus;
    use rustx_execution_protocol::process::{
        OperationId, OperationState, ProcessOperationKey, ProcessProgram, ProcessReply,
        ProcessRequest, ProcessSpec, ProcessStdin,
    };

    assert!(std::env::var_os("RUSTX_MOUNT_VIEW_PROOF").is_some());
    let rig = rig_with(BTreeSet::from([
        Capability::Connection,
        Capability::AgentBash,
        Capability::WorkspacePython,
    ]));
    let physical = private_dir();
    let scratch = private_dir();
    assert!(
        Command::new("uv")
            .args([
                "venv",
                "--no-config",
                "--no-project",
                "--offline",
                "--quiet"
            ])
            .arg("--python")
            .arg("python3")
            .arg(physical.1.join(".venv"))
            .status()
            .unwrap()
            .success(),
        "stage an existing environment for the Client to verify"
    );
    fs::create_dir(physical.1.join("probe")).unwrap();
    let mut child = spawn_mount_client(&rig, &physical.1, &scratch.1);
    let mut connection = admit_pair(&rig, &mut child);
    assert_eq!(
        connection.workspace_python_status().unwrap(),
        WorkspacePythonStatus::Unscheduled
    );
    connection.ping().unwrap();
    let deadline = Instant::now() + Duration::from_secs(30);
    connection
        .prepare_workspace_python(deadline, || Ok(()))
        .unwrap();
    loop {
        match connection.workspace_python_status().unwrap() {
            WorkspacePythonStatus::Ready => break,
            WorkspacePythonStatus::Preparing => std::thread::yield_now(),
            other => panic!("unexpected Python readiness: {other:?}"),
        }
        assert!(
            Instant::now() < deadline,
            "the Client Python preparation did not settle"
        );
    }

    let admission = connection.admission().unwrap();
    let key = ProcessOperationKey {
        incarnation: admission.server_incarnation,
        session: admission.session.clone(),
        instance: admission.instance.clone(),
        generation: admission.generation,
        operation: OperationId::new(),
    };
    let spec = ProcessSpec {
        cwd: "probe".into(),
        program: ProcessProgram::Shell {
            command: r#"python3 -I -B -c 'from pathlib import Path; import sys; Path("selected").write_text(sys.prefix)'"#.to_owned(),
            conversation: "mount-python".to_owned(),
            live_output: false,
        },
        env: std::collections::BTreeMap::default(),
        timeout_seconds: rustx_execution_protocol::Seconds::from_secs(10),
        pty: None,
        stdin: ProcessStdin::Closed,
        capture: false,
        output_cap: 0,
    };
    let register = connection
        .process_until(
            &ProcessRequest::RegisterAgentBash {
                key: key.clone(),
                fingerprint: spec.fingerprint(),
                spec,
            },
            deadline,
        )
        .unwrap();
    assert_eq!(register, ProcessReply::Registered { key: key.clone() });
    assert!(
        matches!(connection.process_until(&ProcessRequest::Start { key: key.clone() }, deadline).unwrap(),
        ProcessReply::State { key: found, .. } if found == key)
    );
    let snapshot = loop {
        match connection
            .process_until(&ProcessRequest::Query { key: key.clone() }, deadline)
            .unwrap()
        {
            ProcessReply::State {
                key: found,
                state: OperationState::Settled(snapshot),
            } if found == key => break snapshot,
            ProcessReply::State { key: found, .. } if found == key => std::thread::yield_now(),
            other => panic!("unexpected Python process state: {other:?}"),
        }
    };
    assert_eq!(snapshot.exit_code, Some(0));
    assert_eq!(
        fs::read_to_string(physical.1.join("probe/selected")).unwrap(),
        rig.workspace_path.join(".venv").display().to_string()
    );
    assert!(!rig.workspace_path.join("probe/selected").exists());
    assert_eq!(
        connection
            .process_until(
                &ProcessRequest::ReleaseOutput {
                    key: key.clone(),
                    final_sequence: snapshot.final_sequence,
                },
                deadline
            )
            .unwrap(),
        ProcessReply::OutputReleased { key }
    );
    drop(connection);
    expect_success(&mut child);
}

#[test]
fn tree_slice_reauthorization_stops_staging_and_keeps_a_clean_pair() {
    let rig = rig();
    fs::File::create(rig.workspace_path.join("source"))
        .unwrap()
        .set_len(10 * 1024 * 1024)
        .unwrap();
    let mut child = spawn_client(&rig);
    let mut connection = admit_pair(&rig, &mut child);
    let cancel = std::cell::Cell::new(false);
    let error = connection
        .mutate_tree_observed(
            TreeMutation::Copy {
                source: "source".into(),
                destination: "copy".into(),
                recursive: false,
            },
            || {
                if cancel.get() {
                    Err(io::ErrorKind::ConnectionAborted.into())
                } else {
                    Ok(())
                }
            },
            |progress, _| {
                assert_eq!(progress.changes.get(), 0);
                cancel.set(progress.staged_bytes.get() > 0);
            },
        )
        .unwrap_err();
    assert!(cancel.get());
    assert_eq!(error.kind(), io::ErrorKind::ConnectionAborted);
    assert!(!rig.workspace_path.join("copy").exists());
    connection.ping().unwrap();
    drop(connection);
    expect_success(&mut child);
}

#[test]
fn tree_slice_cancellation_after_a_child_preserves_partial_receipt() {
    let rig = rig();
    let source = rig.workspace_path.join("source");
    fs::create_dir(&source).unwrap();
    fs::write(source.join("a"), b"settled").unwrap();
    fs::File::create(source.join("b"))
        .unwrap()
        .set_len(10 * 1024 * 1024)
        .unwrap();
    let mut child = spawn_client(&rig);
    let mut connection = admit_pair(&rig, &mut child);
    let cancel = std::cell::Cell::new(false);
    let mut terminal = None;
    let error = connection
        .mutate_tree_observed(
            TreeMutation::Copy {
                source: "source".into(),
                destination: "copy".into(),
                recursive: true,
            },
            || {
                if cancel.get() {
                    Err(io::ErrorKind::Interrupted.into())
                } else {
                    Ok(())
                }
            },
            |progress, reason| {
                if let Some(kind) = reason {
                    terminal = Some((progress, kind));
                }
                if progress.staged_bytes.get() > 7 {
                    cancel.set(true);
                }
            },
        )
        .unwrap_err();
    assert!(
        error
            .get_ref()
            .unwrap()
            .is::<rustx_execution_server::WriteOutcomeUnknown>()
    );
    let (progress, kind) = terminal.unwrap();
    assert_eq!(kind, rustx_execution_protocol::ReadError::Denied);
    assert_eq!(progress.changes.get(), 2);
    assert_eq!(
        fs::read(rig.workspace_path.join("copy/a")).unwrap(),
        b"settled"
    );
    assert!(!rig.workspace_path.join("copy/b").exists());
    assert_eq!(rig.binding.status().phase, BindingPhase::Detached);
    rig.binding.revoke();
    drop(connection);
    expect_terminal_refusal(&rig, &mut child);
}

#[test]
fn a_partial_tree_copy_is_reported_unknown_and_retires_the_pair() {
    let rig = rig_with(BTreeSet::from([
        Capability::Connection,
        Capability::TreeMutations,
    ]));
    fs::create_dir(rig.workspace_path.join("source")).unwrap();
    fs::write(rig.workspace_path.join("source/a"), b"committed child").unwrap();
    std::os::unix::fs::symlink("a", rig.workspace_path.join("source/b")).unwrap();
    let mut child = spawn_client(&rig);
    let mut connection = admit_pair(&rig, &mut child);
    let error = connection
        .mutate_tree(
            TreeMutation::Copy {
                source: "source".into(),
                destination: "destination".into(),
                recursive: true,
            },
            || Ok(()),
        )
        .unwrap_err();
    assert!(
        error
            .get_ref()
            .unwrap()
            .is::<rustx_execution_server::WriteOutcomeUnknown>()
    );
    assert_eq!(rig.binding.status().phase, BindingPhase::Detached);
    assert_eq!(
        fs::read(rig.workspace_path.join("destination/a")).unwrap(),
        b"committed child"
    );
    assert!(!rig.workspace_path.join("destination/b").is_symlink());
    assert_eq!(
        connection.ping().unwrap_err().kind(),
        io::ErrorKind::BrokenPipe
    );
    assert!(!rig.binding.may_recover());
    rig.binding.revoke();
    drop(connection);
    expect_terminal_refusal(&rig, &mut child);
}

#[test]
fn orderly_shutdown_exits_and_a_truncated_record_requires_a_fresh_pair() {
    let rig = rig();

    // Clean EOF: the server closes an idle admitted connection.
    let mut child = spawn_client(&rig);
    let connection = admit_pair(&rig, &mut child);
    drop(connection);
    expect_success(&mut child);

    // A truncated record cannot be recovered on the old byte stream.
    let fresh = rig_with(BTreeSet::from([Capability::Connection]));
    let mut child = spawn_client(&fresh);
    let stream = accept(&fresh, &mut child);
    let mut raw = stream.try_clone().unwrap();
    let connection = admit_pair_stream(&fresh, &mut child, stream);
    // Promise a record body that never arrives.
    raw.write_all(&10_u32.to_be_bytes()).unwrap();
    raw.write_all(b"{\"pi").unwrap();
    raw.shutdown(std::net::Shutdown::Write).unwrap();
    fresh.binding.disconnect(connection.connection_id());
    let mut recovered = admit_pair(&fresh, &mut child);
    assert_ne!(recovered.connection_id(), connection.connection_id());
    recovered.ping().unwrap();
    drop(connection);
    drop(recovered);
    expect_success(&mut child);
}

/// A bounded `wait`: the handshake deadline plus slack, then a kill so a
/// misbehaving client can never hang the suite.
fn wait_bounded(child: &mut Child) -> std::process::ExitStatus {
    let deadline = Instant::now() + Duration::from_secs(15);
    loop {
        if let Some(status) = child.try_wait().unwrap() {
            return status;
        }
        if Instant::now() >= deadline {
            child.kill().unwrap();
            let status = child.wait().unwrap();
            panic!("client did not exit within 15 seconds; killed and reaped: {status}");
        }
        std::thread::sleep(Duration::from_millis(10));
    }
}

/// Reads the exited child's bounded stderr diagnostic.
fn stderr_of(child: &mut Child) -> String {
    let mut stderr = String::new();
    child
        .stderr
        .take()
        .unwrap()
        .read_to_string(&mut stderr)
        .unwrap();
    stderr
}

/// Waits for the honest child bounded and reports its redacted stderr
/// diagnostic when it failed where success was the contract.
fn expect_success(child: &mut Child) {
    let status = wait_bounded(child);
    assert!(
        status.success(),
        "client exited {status}: {}",
        stderr_of(child)
    );
}

#[test]
fn a_missing_handshake_reply_times_out_the_client() {
    let rig = rig();
    let mut child = client(&rig.bundle).stderr(Stdio::piped()).spawn().unwrap();
    // The listener reads the client's complete Hello — the barrier that
    // proves the handshake started — then just holds the socket. The
    // client's absolute handshake budget expires; it does not hang.
    let mut stream = accept(&rig, &mut child);
    let PeerHello::Data(hello) = read_record(&mut stream).unwrap() else {
        panic!("the first lane declares the data half");
    };
    assert_eq!(hello.instance.as_str(), "instance-1");
    assert!(!wait_bounded(&mut child).success());
    assert_eq!(
        stderr_of(&mut child),
        "rustx-execution-client: handshake timed out\n"
    );
    drop(stream);
    // No arbitration ever ran: the binding is untouched.
    assert_eq!(rig.binding.status().phase, BindingPhase::Reserved);
}

#[test]
fn a_socket_closed_before_the_reply_fails_the_client() {
    let rig = rig();
    let mut child = client(&rig.bundle).stderr(Stdio::piped()).spawn().unwrap();
    let mut stream = accept(&rig, &mut child);
    let _: PeerHello = read_record(&mut stream).unwrap();
    drop(stream);
    assert_eq!(wait_bounded(&mut child).code(), Some(1));
    assert_eq!(stderr_of(&mut child), "rustx-execution-client: handshake\n");
    assert_eq!(rig.binding.status().phase, BindingPhase::Reserved);
}

#[test]
fn a_partial_admission_delivery_times_out_the_client() {
    let rig = rig();
    let mut child = client(&rig.bundle).stderr(Stdio::piped()).spawn().unwrap();
    let mut stream = accept(&rig, &mut child);
    // The client's Hello arrived in full; the reply is only ever a bare
    // length prefix. The held socket keeps the client waiting on the
    // body until the absolute deadline ends the handshake.
    let PeerHello::Data(hello) = read_record(&mut stream).unwrap() else {
        panic!("the first lane declares the data half");
    };
    assert_eq!(hello.instance.as_str(), "instance-1");
    let mut wire = Vec::new();
    write_record(&mut wire, &DataHelloReply::Err(Reject::Revoked)).unwrap();
    stream.write_all(&wire[..4]).unwrap();
    assert!(!wait_bounded(&mut child).success());
    assert_eq!(
        stderr_of(&mut child),
        "rustx-execution-client: handshake timed out\n"
    );
    drop(stream);
    assert_eq!(rig.binding.status().phase, BindingPhase::Reserved);
}

#[test]
fn a_conditional_write_commits_reads_back_and_conflicts_on_stale_revision() {
    let rig = rig_with(BTreeSet::from([
        Capability::Connection,
        Capability::ConditionalWrite,
    ]));
    fs::write(rig.workspace_path.join("file"), b"before").unwrap();

    let mut child = spawn_client(&rig);
    let mut connection = admit_pair(&rig, &mut child);

    // The authorized gate runs on the prepared original: a real stamp,
    // never a re-stat by the Server.
    let first = connection
        .write_file(Path::new("file"), b"after", None, |original| {
            assert!(original.is_none());
            Ok(())
        })
        .unwrap_err();
    assert_eq!(first.kind(), io::ErrorKind::AlreadyExists);

    let source_stamp = rustx_confined_fs::FileMetadata::of(
        &std::fs::File::open(rig.workspace_path.join("file")).unwrap(),
    )
    .unwrap();
    let written = connection
        .write_file(
            Path::new("file"),
            b"after",
            Some(&source_stamp.revision),
            |original| {
                // The gate sees the retained prepared original — the
                // exact revision the request carried.
                assert_eq!(original.unwrap().revision, source_stamp.revision);
                Ok(())
            },
        )
        .unwrap();
    assert_eq!(fs::read(rig.workspace_path.join("file")).unwrap(), b"after");

    // Read-after-write on the same connection serves the new bytes.
    let range = connection
        .read_range(Path::new("file"), 0, 64, Some(&written.revision))
        .unwrap();
    assert_eq!(range.bytes, b"after");

    // A stale expected revision is a conflict, not a write.
    let stale = connection
        .write_file(
            Path::new("file"),
            b"third",
            Some(&source_stamp.revision),
            |_| panic!("a conflicting write never reaches the gate"),
        )
        .unwrap_err();
    assert_eq!(stale.kind(), io::ErrorKind::AlreadyExists);
    assert_eq!(fs::read(rig.workspace_path.join("file")).unwrap(), b"after");

    drop(connection);
    expect_success(&mut child);
}

#[test]
fn a_denied_gate_aborts_the_stage_and_leaves_the_target_untouched() {
    let rig = rig_with(BTreeSet::from([
        Capability::Connection,
        Capability::ConditionalWrite,
    ]));
    fs::write(rig.workspace_path.join("file"), b"before").unwrap();

    let mut child = spawn_client(&rig);
    let mut connection = admit_pair(&rig, &mut child);

    // The prepare must succeed first: expected the real revision so the
    // staged preparation exists when the gate denies it.
    let original = rustx_confined_fs::FileMetadata::of(
        &std::fs::File::open(rig.workspace_path.join("file")).unwrap(),
    )
    .unwrap();
    let error = connection
        .write_file(
            Path::new("file"),
            b"staged",
            Some(&original.revision),
            |_| Err(io::Error::new(io::ErrorKind::PermissionDenied, "gate")),
        )
        .unwrap_err();
    assert_eq!(error.kind(), io::ErrorKind::PermissionDenied);
    // The abort removed the private stage: no `.rustx-write-*` sibling
    // survives and the target bytes are untouched.
    let staged: Vec<_> = fs::read_dir(&rig.workspace_path)
        .unwrap()
        .map(|entry| entry.unwrap().file_name())
        .filter(|name| name.to_str().unwrap().starts_with(".rustx-write-"))
        .collect();
    assert_eq!(staged, Vec::<std::ffi::OsString>::new());
    assert_eq!(
        fs::read(rig.workspace_path.join("file")).unwrap(),
        b"before"
    );

    // The aborted connection stays live: a fresh create-only write
    // commits on the same ticket scope.
    let metadata = connection
        .write_file(Path::new("created"), b"new", None, |_| Ok(()))
        .unwrap();
    assert_eq!(
        fs::read(rig.workspace_path.join("created")).unwrap(),
        b"new"
    );
    assert_eq!(
        fs::metadata(rig.workspace_path.join("created"))
            .map(|m| m.len())
            .unwrap(),
        metadata.size.get()
    );

    drop(connection);
    expect_success(&mut child);
}

#[test]
fn a_revoked_binding_after_prepare_leaves_no_stage_and_no_commit() {
    let rig = rig_with(BTreeSet::from([
        Capability::Connection,
        Capability::ConditionalWrite,
    ]));
    fs::write(rig.workspace_path.join("file"), b"before").unwrap();

    let mut child = spawn_client(&rig);
    let mut connection = admit_pair(&rig, &mut child);

    // The caller gate revokes the binding after the prepare but before
    // the commit is dispatched: zero commit frames cross, the physical
    // stream is shut down so the idle client exits, and its unpublished
    // private stage is cleaned up by the dropped owner. The prepare must
    // succeed first — the real revision is expected so the staged
    // preparation exists when the revoke lands.
    let original = rustx_confined_fs::FileMetadata::of(
        &std::fs::File::open(rig.workspace_path.join("file")).unwrap(),
    )
    .unwrap();
    let error = connection
        .write_file(
            Path::new("file"),
            b"staged",
            Some(&original.revision),
            |_| {
                rig.binding.revoke();
                Ok(())
            },
        )
        .unwrap_err();
    assert_eq!(error.kind(), io::ErrorKind::PermissionDenied);
    drop(connection);
    expect_terminal_refusal(&rig, &mut child);
    let staged: Vec<_> = fs::read_dir(&rig.workspace_path)
        .unwrap()
        .map(|entry| entry.unwrap().file_name())
        .filter(|name| name.to_str().unwrap().starts_with(".rustx-write-"))
        .collect();
    assert_eq!(staged, Vec::<std::ffi::OsString>::new());
    assert_eq!(
        fs::read(rig.workspace_path.join("file")).unwrap(),
        b"before"
    );
}

#[test]
fn client_applied_control_wins_before_file_publication() {
    use rustx_execution_protocol::{CancelDisposition, WriteExpectation};

    for revoke in [false, true] {
        let rig = rig_with(BTreeSet::from([
            Capability::Connection,
            Capability::ConditionalWrite,
        ]));
        let mut child = spawn_client(&rig);
        let mut connection = admit_pair(&rig, &mut child);
        let target = Path::new("missing-parent/target");
        let prepare_count = std::cell::Cell::new(0);
        let commit_count = std::cell::Cell::new(0);
        let prepared = connection
            .prepare_write(
                target,
                &WriteExpectation::Absent,
                b"side effect",
                None,
                &|| Ok(()),
                &|| prepare_count.set(prepare_count.get() + 1),
            )
            .unwrap();
        assert_eq!(prepare_count.get(), 1);
        assert!(prepared.original.is_none());
        assert!(!rig.workspace_path.join("missing-parent").exists());

        let control = connection.control().unwrap();
        if revoke {
            control.request_revoke().unwrap();
        } else {
            assert_eq!(
                control.cancel_mutation(prepared.ticket).unwrap(),
                CancelDisposition::CancelledBeforeCommit,
            );
        }
        let error = connection
            .commit_prepared(&prepared, None, &|| Ok(()), &|| {
                commit_count.set(commit_count.get() + 1);
            })
            .unwrap_err();
        if revoke {
            assert_eq!(commit_count.get(), 0, "closed admission sends no commit");
            assert!(matches!(
                error.kind(),
                io::ErrorKind::PermissionDenied | io::ErrorKind::NotConnected
            ));
        } else {
            assert_eq!(commit_count.get(), 1);
            assert_eq!(error.kind(), io::ErrorKind::Interrupted);
            let receipt = error.get_ref().expect("typed cancellation receipt");
            assert!(receipt.is::<rustx_execution_server::CommitCancelled>());
        }
        assert!(fs::read_dir(&rig.workspace_path).unwrap().next().is_none());

        connection.close();
        expect_success(&mut child);
    }
}

/// The real Client edits through the same ticketed publish kernel as a
/// write: `PrepareEdit` retains and reads the original by descriptor,
/// applies the bounded text-edit algorithm, stages privately, and the
/// Server's gate authorizes the exact prepared stamp before `CommitWrite`
/// crosses.
#[test]
fn a_conditional_edit_commits_bom_crlf_and_multiple_edits() {
    let rig = rig_with(BTreeSet::from([
        Capability::Connection,
        Capability::ConditionalEdit,
    ]));
    let original = "\u{FEFF}alpha\r\n'keep'\r\n\u{2018}gamma\u{2019}\r\n";
    fs::write(rig.workspace_path.join("file"), original).unwrap();
    let stamp = rustx_confined_fs::FileMetadata::of(
        &std::fs::File::open(rig.workspace_path.join("file")).unwrap(),
    )
    .unwrap();

    let mut child = spawn_client(&rig);
    let mut connection = admit_pair(&rig, &mut child);

    let published = connection
        .edit_file(
            Path::new("file"),
            &stamp.revision,
            &[
                TextReplacement {
                    old_text: "alpha".to_owned(),
                    new_text: "A".to_owned(),
                },
                // A fuzzy anchor: the curly quotes never appear literally.
                TextReplacement {
                    old_text: "'gamma'".to_owned(),
                    new_text: "G".to_owned(),
                },
            ],
            |prepared| {
                assert_eq!(prepared.revision, stamp.revision);
                Ok(())
            },
        )
        .unwrap();
    let updated = fs::read_to_string(rig.workspace_path.join("file")).unwrap();
    assert_eq!(updated, "\u{FEFF}A\r\n'keep'\r\nG\r\n");
    assert_eq!(published.size.get(), updated.len() as u64);

    drop(connection);
    expect_success(&mut child);
}

/// Two ticketed preparations on one connection decide independently:
/// committing the write never publishes the aborted edit, and aborting
/// the edit never disturbs the committed write.
#[test]
fn parallel_prepared_mutations_commit_and_abort_independently() {
    let rig = rig_with(BTreeSet::from([
        Capability::Connection,
        Capability::ConditionalWrite,
        Capability::ConditionalEdit,
    ]));
    fs::write(
        rig.workspace_path.join("edit-me"),
        "before
",
    )
    .unwrap();
    let stamp = rustx_confined_fs::FileMetadata::of(
        &std::fs::File::open(rig.workspace_path.join("edit-me")).unwrap(),
    )
    .unwrap();

    let mut child = spawn_client(&rig);
    let mut connection = admit_pair(&rig, &mut child);
    let deadline = Instant::now() + Duration::from_secs(10);

    let write = connection
        .prepare_write(
            Path::new("new-file"),
            &rustx_execution_protocol::WriteExpectation::Absent,
            b"created",
            Some(deadline),
            &|| Ok(()),
            &|| (),
        )
        .unwrap();
    let edit = connection
        .prepare_edit(
            Path::new("edit-me"),
            &rustx_execution_protocol::WriteExpectation::Revision(stamp.revision.clone()),
            &[TextReplacement {
                old_text: "before".to_owned(),
                new_text: "after".to_owned(),
            }],
            Some(deadline),
            &|| Ok(()),
            &|| (),
        )
        .unwrap();
    assert_ne!(write.ticket, edit.ticket);

    // Commit one, abort the other — neither decision leaks across tickets.
    let published = connection
        .commit_prepared(&write, Some(deadline), &|| Ok(()), &|| ())
        .unwrap();
    connection
        .abort_prepared(&edit, Some(deadline), &|| Ok(()), &|| ())
        .unwrap();

    drop(connection);
    expect_success(&mut child);
    assert_eq!(
        fs::read(rig.workspace_path.join("new-file")).unwrap(),
        b"created"
    );
    assert_eq!(published.size.get(), 7);
    // The aborted edit never published — the original is untouched.
    assert_eq!(
        fs::read_to_string(rig.workspace_path.join("edit-me")).unwrap(),
        "before
"
    );
    // No staging residue survives the abort.
    let staged: Vec<_> = fs::read_dir(&rig.workspace_path)
        .unwrap()
        .map(|entry| entry.unwrap().file_name())
        .filter(|name| name.to_str().unwrap().starts_with(".rustx-write-"))
        .collect();
    assert_eq!(staged, Vec::<std::ffi::OsString>::new());
}

/// A chunked write over the wire chunk limit transfers deterministically
/// and the `Written` receipt proves the exact submitted size.
#[test]
fn a_write_over_the_chunk_limit_prepares_and_commits() {
    let rig = rig_with(BTreeSet::from([
        Capability::Connection,
        Capability::ConditionalWrite,
    ]));
    // The resident buffer budget is not a whole-request limit.
    let payload = "x".repeat(rustx_execution_protocol::MAX_WRITE_BYTES + 1);
    let mut child = spawn_client(&rig);
    let mut connection = admit_pair(&rig, &mut child);

    let published = connection
        .write_file(Path::new("big"), payload.as_bytes(), None, |_| Ok(()))
        .unwrap();

    drop(connection);
    expect_success(&mut child);
    let on_disk = fs::read(rig.workspace_path.join("big")).unwrap();
    assert_eq!(on_disk, payload.as_bytes());
    assert_eq!(published.size.get(), payload.len() as u64);
}

#[test]
fn a_streamed_batch_validates_every_anchor_before_one_publication() {
    let rig = rig_with(BTreeSet::from([
        Capability::Connection,
        Capability::ConditionalEdit,
    ]));
    let path = rig.workspace_path.join("file");
    let source = "\u{feff}one\r\nkeep\n‘two’\r\n";
    fs::write(&path, source).unwrap();
    let stamp = rustx_confined_fs::FileMetadata::of(&fs::File::open(&path).unwrap()).unwrap();
    let mut child = spawn_client(&rig);
    let mut connection = admit_pair(&rig, &mut child);
    let big = "界\"".repeat(rustx_execution_protocol::MAX_ENCODED_FRAME_BYTES / 4);
    let mut edits = [
        TextReplacement {
            old_text: "one".into(),
            new_text: big.clone(),
        },
        TextReplacement {
            old_text: "missing".into(),
            new_text: "changed".into(),
        },
    ];
    let denied = connection
        .edit_file(Path::new("file"), &stamp.revision, &edits, |_| {
            panic!("failed batches cannot reach approval")
        })
        .unwrap_err();
    assert_eq!(
        denied
            .get_ref()
            .and_then(|err| err.downcast_ref::<RefusedEdit>())
            .map(|reason| reason.0),
        Some(EditRefusal::Missing { index: 1 })
    );
    assert_eq!(fs::read_to_string(&path).unwrap(), source);
    edits[1].old_text = "'two'".into();
    let receipt = connection
        .edit_file(Path::new("file"), &stamp.revision, &edits, |_| {
            assert_eq!(fs::read_to_string(&path)?, source);
            Ok(())
        })
        .unwrap();
    let expected = format!("\u{feff}{big}\r\nkeep\nchanged\r\n");
    assert_eq!(receipt.size.get(), expected.len() as u64);
    assert_eq!(fs::read_to_string(&path).unwrap(), expected);
    drop(connection);
    expect_success(&mut child);
}

/// Both real process exchanges operate on bounded buffers. The first CR
/// of the first newline is the last byte in the first scanner chunk.
#[test]
fn large_exact_edits_stream_across_chunks_before_atomic_publication() {
    let rig = rig_with(BTreeSet::from([
        Capability::Connection,
        Capability::ConditionalEdit,
    ]));
    let mut child = spawn_client(&rig);
    let mut connection = admit_pair(&rig, &mut child);
    let path = rig.workspace_path.join("large");
    let old = "old\r\n🦀";
    let new = "updated\r\nline\r\n🦀";
    let bom = "\u{feff}".as_bytes();
    let prefix = 64 * 1024 - 4 - bom.len();
    for size in [3_usize << 20, 32 << 20] {
        let tail = size - bom.len() - prefix - old.len();
        let mut file = fs::File::create(&path).unwrap();
        file.write_all(bom).unwrap();
        io::copy(&mut io::repeat(b'x').take(prefix as u64), &mut file).unwrap();
        file.write_all(old.as_bytes()).unwrap();
        io::copy(&mut io::repeat(b'y').take(tail as u64), &mut file).unwrap();
        let original = rustx_confined_fs::FileMetadata::of(&file).unwrap();
        drop(file);
        let receipt = connection
            .edit_file(
                Path::new("large"),
                &original.revision,
                &[TextReplacement {
                    old_text: "old\n🦀".into(),
                    new_text: "updated\nline\n🦀".into(),
                }],
                |stamp| {
                    assert_eq!(stamp.size.get(), size as u64);
                    assert_eq!(fs::metadata(&path)?.len(), size as u64);
                    assert!(fs::read_dir(&rig.workspace_path)?.all(|entry| {
                        !entry
                            .unwrap()
                            .file_name()
                            .to_string_lossy()
                            .starts_with(".rustx-write-")
                    }));
                    Ok(())
                },
            )
            .unwrap();
        assert_eq!(receipt.size.get(), (size - old.len() + new.len()) as u64);
        let mut file = fs::File::open(&path).unwrap();
        let mut head = vec![0; bom.len() + prefix + new.len()];
        file.read_exact(&mut head).unwrap();
        assert!(head.starts_with(bom));
        assert!(
            head[bom.len()..bom.len() + prefix]
                .iter()
                .all(|&byte| byte == b'x')
        );
        assert!(head.ends_with(new.as_bytes()));
        let mut buffer = vec![0; 64 * 1024];
        let mut seen = 0;
        loop {
            let count = file.read(&mut buffer).unwrap();
            if count == 0 {
                break;
            }
            assert!(buffer[..count].iter().all(|&byte| byte == b'y'));
            seen += count;
        }
        assert_eq!(seen, tail);
    }
    drop(connection);
    expect_success(&mut child);
}

/// Every semantic `EditRefused` is a typed reason only — the connection
/// stays live, nothing is staged, and no path or anchor text crosses.
#[test]
fn edit_refusals_are_typed_and_the_connection_stays_live() {
    let rig = rig_with(BTreeSet::from([
        Capability::Connection,
        Capability::ConditionalEdit,
    ]));
    fs::write(rig.workspace_path.join("file"), "dup dup\n").unwrap();
    fs::write(
        rig.workspace_path.join("huge"),
        "x".repeat(rustx_text_edit::MAX_FUZZY_PROJECTION_ENTRIES + 1),
    )
    .unwrap();
    fs::write(rig.workspace_path.join("binary"), [0xffu8, 0xfe, 0x00]).unwrap();

    let mut child = spawn_client(&rig);
    let mut connection = admit_pair(&rig, &mut child);
    let edit = |old: &str, new: &str| TextReplacement {
        old_text: old.to_owned(),
        new_text: new.to_owned(),
    };
    let stamp_of = |name: &str| {
        rustx_confined_fs::FileMetadata::of(
            &std::fs::File::open(rig.workspace_path.join(name)).unwrap(),
        )
        .unwrap()
    };
    let refused = |error: io::Error| {
        error
            .get_ref()
            .unwrap()
            .downcast_ref::<RefusedEdit>()
            .map(|refused| refused.0)
    };

    let ambiguous = connection
        .edit_file(
            Path::new("file"),
            &stamp_of("file").revision,
            &[edit("dup", "x")],
            |_| panic!("a refusal never reaches the gate"),
        )
        .unwrap_err();
    assert_eq!(
        refused(ambiguous),
        Some(EditRefusal::Ambiguous {
            index: 0,
            occurrences: rustx_execution_protocol::DecimalU64::new(2)
        })
    );

    let no_change = connection
        .edit_file(
            Path::new("file"),
            &stamp_of("file").revision,
            &[edit("dup dup", "dup dup")],
            |_| panic!("a refusal never reaches the gate"),
        )
        .unwrap_err();
    assert_eq!(refused(no_change), Some(EditRefusal::NoChange));

    let capacity = connection
        .edit_file(
            Path::new("huge"),
            &stamp_of("huge").revision,
            &[edit("absent", "y")],
            |_| panic!("a refusal never reaches the gate"),
        )
        .unwrap_err();
    assert_eq!(refused(capacity), Some(EditRefusal::FuzzyCapacity));

    // Non-UTF-8 is a typed error, not an edit refusal.
    let binary = connection
        .edit_file(
            Path::new("binary"),
            &stamp_of("binary").revision,
            &[edit("x", "y")],
            |_| panic!("a refusal never reaches the gate"),
        )
        .unwrap_err();
    assert_eq!(binary.kind(), io::ErrorKind::InvalidData);

    // Nothing was ever staged and the connection is still live.
    let staged: Vec<_> = fs::read_dir(&rig.workspace_path)
        .unwrap()
        .map(|entry| entry.unwrap().file_name())
        .filter(|name| name.to_str().unwrap().starts_with(".rustx-write-"))
        .collect();
    assert_eq!(staged, Vec::<std::ffi::OsString>::new());
    connection.ping().unwrap();

    drop(connection);
    expect_success(&mut child);
}

/// A denied authorization aborts the edit's private stage: the target is
/// untouched and no `.rustx-write-*` sibling survives. A target replaced
/// between prepare and commit is an honest conflict, never a publish.
#[test]
fn a_denied_edit_gate_aborts_and_a_replaced_target_conflicts() {
    let rig = rig_with(BTreeSet::from([
        Capability::Connection,
        Capability::ConditionalEdit,
    ]));
    fs::create_dir(rig.workspace_path.join("sub")).unwrap();
    fs::write(rig.workspace_path.join("sub").join("file"), "before").unwrap();
    let stamp = rustx_confined_fs::FileMetadata::of(
        &std::fs::File::open(rig.workspace_path.join("sub").join("file")).unwrap(),
    )
    .unwrap();

    let mut child = spawn_client(&rig);
    let mut connection = admit_pair(&rig, &mut child);
    let edit = || TextReplacement {
        old_text: "before".to_owned(),
        new_text: "after".to_owned(),
    };

    // Denied gate: abort removes the stage, file untouched, live on.
    let denied = connection
        .edit_file(Path::new("sub/file"), &stamp.revision, &[edit()], |_| {
            Err(io::Error::new(io::ErrorKind::PermissionDenied, "gate"))
        })
        .unwrap_err();
    assert_eq!(denied.kind(), io::ErrorKind::PermissionDenied);
    assert_eq!(
        fs::read(rig.workspace_path.join("sub").join("file")).unwrap(),
        b"before"
    );
    connection.ping().unwrap();

    // The leaf replaced between prepare and commit: the publish's
    // recheck is a conflict and the outside bytes win.
    let workspace = rig.workspace_path.clone();
    let conflict = connection
        .edit_file(Path::new("sub/file"), &stamp.revision, &[edit()], |_| {
            fs::write(workspace.join("sub").join("file"), "outside").unwrap();
            Ok(())
        })
        .unwrap_err();
    assert_eq!(conflict.kind(), io::ErrorKind::AlreadyExists);
    assert_eq!(
        fs::read(rig.workspace_path.join("sub").join("file")).unwrap(),
        b"outside"
    );
    connection.ping().unwrap();

    // The ancestor swapped between prepare and commit: the retained
    // parent no longer names the live path, so the publish refuses.
    let restamped = rustx_confined_fs::FileMetadata::of(
        &std::fs::File::open(rig.workspace_path.join("sub").join("file")).unwrap(),
    )
    .unwrap();
    let workspace = rig.workspace_path.clone();
    let swapped = connection
        .edit_file(
            Path::new("sub/file"),
            &restamped.revision,
            &[TextReplacement {
                // The anchor must match the current "outside" bytes — a
                // missing anchor is an honest refusal before the gate.
                old_text: "outside".to_owned(),
                new_text: "after".to_owned(),
            }],
            |_| {
                fs::rename(workspace.join("sub"), workspace.join("old-sub")).unwrap();
                fs::create_dir(workspace.join("sub")).unwrap();
                Ok(())
            },
        )
        .unwrap_err();
    // The swapped ancestor is the kernel's explicit "authorized
    // directory replaced" denial — a pre-commit refusal, never a
    // publish.
    assert_eq!(swapped.kind(), io::ErrorKind::PermissionDenied);
    let sub_entries: Vec<_> = fs::read_dir(rig.workspace_path.join("sub"))
        .unwrap()
        .map(|entry| entry.unwrap().file_name())
        .collect();
    assert_eq!(sub_entries, Vec::<std::ffi::OsString>::new());
    // The live bytes moved with the renamed directory, untouched.
    assert_eq!(
        fs::read(rig.workspace_path.join("old-sub").join("file")).unwrap(),
        b"outside"
    );

    let staged: Vec<_> = fs::read_dir(&rig.workspace_path)
        .unwrap()
        .flat_map(|entry| {
            let path = entry.unwrap().path();
            if path.is_dir() {
                fs::read_dir(path)
                    .unwrap()
                    .map(|inner| inner.unwrap().file_name())
                    .collect()
            } else {
                Vec::<std::ffi::OsString>::new()
            }
        })
        .filter(|name| name.to_str().unwrap_or("").starts_with(".rustx-write-"))
        .collect();
    assert_eq!(staged, Vec::<std::ffi::OsString>::new());

    drop(connection);
    expect_success(&mut child);
}

/// A malformed `PrepareEdit` on the wire — an empty replacement set the
/// typed request could still carry — is a stable `Error`, never a stage,
/// and the connection stays live.
#[test]
fn a_malformed_edit_request_is_an_error_not_a_stage() {
    let rig = rig_with(BTreeSet::from([
        Capability::Connection,
        Capability::ConditionalEdit,
    ]));
    fs::write(rig.workspace_path.join("file"), "before").unwrap();

    let mut child = spawn_client(&rig);
    let stream = accept(&rig, &mut child);
    // A raw sibling handle on the admitted socket: the typed request
    // reaches the real Client's dispatch without a LocalConnection
    // framing it.
    let mut peer = stream.try_clone().unwrap();
    let connection = admit_pair_stream(&rig, &mut child, stream);

    write_record(
        &mut peer,
        &MachineRequest::Session {
            context: context_id(),
            request: ClientRequest::PrepareEdit {
                relative_path: Path::new("file").to_path_buf(),
                expectation: rustx_execution_protocol::WriteExpectation::Revision("a".repeat(64)),
                replacements: Vec::new(),
            },
        },
    )
    .unwrap();
    let reply: ClientReply = read_record(&mut peer).unwrap();
    assert!(matches!(reply, ClientReply::Error { .. }), "{reply:?}");
    write_record(&mut peer, &MachineRequest::Ping).unwrap();
    assert_eq!(
        read_record::<ClientReply>(&mut peer).unwrap(),
        ClientReply::Pong
    );

    drop(peer);
    drop(connection);
    expect_success(&mut child);
}

#[test]
#[allow(
    clippy::too_many_lines,
    reason = "one real paired-Client protocol transcript"
)]
fn admitted_client_saves_and_reads_normalized_output_outside_the_workspace() {
    use base64::Engine as _;
    use rustx_execution_protocol::process::OperationId;
    use rustx_execution_protocol::save::{
        Cleanup, ContentFormat, ConversationId, Readability, SaveCode, SaveExtent, SaveOwner,
        SaveReply, SaveRequest, Sha256Hex,
    };
    use rustx_execution_server::ContinuationPage;

    let rig = rig_with(BTreeSet::from([
        Capability::Connection,
        Capability::ManagedOutput,
        Capability::ReadLines,
    ]));
    fs::write(rig.workspace_path.join("kept"), "before").unwrap();
    let before = workspace_listing(&rig.workspace_path);
    let mut child = spawn_client(&rig);
    let mut connection = admit_pair(&rig, &mut child);
    assert!(connection.supports(Capability::ManagedOutput));
    let admission = connection.admission().unwrap();
    let owner = SaveOwner {
        incarnation: admission.server_incarnation,
        session: admission.session.clone(),
        instance: admission.instance.clone(),
        generation: admission.generation,
        conversation: ConversationId::parse("conv-1").unwrap(),
        operation: OperationId::new(),
    };
    let deadline = std::time::Instant::now() + Duration::from_secs(5);
    let begin = |owner| SaveRequest::Begin {
        owner,
        content_format: ContentFormat::NormalizedUtf8V1,
    };
    let wrong = SaveOwner {
        conversation: owner.conversation.clone(),
        session: rustx_execution_protocol::SessionId::new("another-session"),
        ..owner.clone()
    };
    assert_eq!(
        connection
            .save_by(&begin(wrong), deadline, || Ok(()))
            .unwrap(),
        SaveReply::Refused {
            code: SaveCode::StaleOwner
        },
    );
    let request = begin(owner.clone());
    let SaveReply::Begun { key } = connection.save_by(&request, deadline, || Ok(())).unwrap()
    else {
        panic!("candidate admitted");
    };
    assert_eq!(key.owner, owner);
    assert_eq!(
        connection.save_by(&request, deadline, || Ok(())).unwrap(),
        SaveReply::Begun { key: key.clone() }
    );
    let data = b"prefix\nmiddle needle\ntail needle";
    let sha256 = Sha256Hex::of(data);
    let chunk = SaveRequest::Chunk {
        key: key.clone(),
        sequence: 1.into(),
        offset: 0.into(),
        sha256,
        data_base64: base64::engine::general_purpose::STANDARD.encode(data),
    };
    let length = (data.len() as u64).into();
    for duplicate in [false, true] {
        assert_eq!(
            connection.save_by(&chunk, deadline, || Ok(())).unwrap(),
            SaveReply::Chunked {
                key: key.clone(),
                sequence: 1.into(),
                next_offset: length,
                duplicate
            },
        );
    }
    let extent = SaveExtent::Complete;
    assert!(matches!(
        connection
            .save_by(
                &SaveRequest::Seal {
                    key: key.clone(),
                    length,
                    sha256,
                    extent,
                },
                deadline,
                || Ok(())
            )
            .unwrap(),
        SaveReply::Sealed { .. }
    ));
    let SaveReply::Published { locator, .. } = connection
        .save_by(
            &SaveRequest::Publish {
                key: key.clone(),
                length,
                sha256,
                extent,
            },
            deadline,
            || Ok(()),
        )
        .unwrap()
    else {
        panic!("physical publication");
    };
    let path = Path::new(locator.as_str());
    assert!(path.is_absolute());
    assert!(!path.starts_with(&rig.workspace_path));
    assert_eq!(
        connection
            .read_lines(path, 1, None, None)
            .unwrap()
            .text
            .as_bytes(),
        data
    );
    let shell = Command::new("bash")
        .args(["-c", "cat -- \"$1\"", "bash"])
        .arg(path)
        .output()
        .unwrap();
    assert!(shell.status.success());
    assert_eq!(shell.stdout, data);
    assert!(matches!(
        connection
            .save_by(&SaveRequest::Probe { key }, deadline, || Ok(()))
            .unwrap(),
        SaveReply::Readability {
            outcome: Readability::Readable,
            ..
        },
    ));
    let read = |conversation| ClientRequest::ReadSavedOutput {
        conversation,
        locator: locator.clone(),
        offset: 1.into(),
        limit: None,
    };
    assert!(matches!(
        connection.inspect_output(&read(owner.conversation.clone()), deadline, || Ok(())).unwrap(),
        ContinuationPage::Lines(page) if page.text.as_bytes() == data,
    ));
    assert_eq!(
        connection
            .inspect_output(
                &read(ConversationId::parse("conv-2").unwrap()),
                deadline,
                || Ok(())
            )
            .err()
            .unwrap()
            .kind(),
        std::io::ErrorKind::NotFound,
    );
    let range = |conversation| ClientRequest::ReadSavedOutputRange {
        conversation,
        locator: locator.clone(),
        offset: 7.into(),
    };
    assert!(matches!(
        connection.inspect_output(&range(owner.conversation.clone()), deadline, || Ok(())).unwrap(),
        ContinuationPage::Range(page) if page.bytes == data[7..] && page.next_offset.is_none(),
    ));
    assert_eq!(
        connection
            .inspect_output(
                &range(ConversationId::parse("conv-2").unwrap()),
                deadline,
                || Ok(())
            )
            .err()
            .unwrap()
            .kind(),
        std::io::ErrorKind::NotFound,
    );
    let name = locator.file_name().to_owned();
    let grep = |conversation: ConversationId, limit: u64| ClientRequest::SearchSavedOutput {
        conversation: conversation.clone(),
        locator: locator.clone(),
        spec: rustx_execution_protocol::SearchSpec::Grep {
            conversation,
            literal: true,
            ignore_case: false,
            context: 0,
            limit: limit.into(),
            pattern: "needle".into(),
            glob: Some(name.clone()),
        },
    };
    let ContinuationPage::Search(first) = connection
        .inspect_output(&grep(owner.conversation.clone(), 1), deadline, || Ok(()))
        .unwrap()
    else {
        panic!("expected a search result")
    };
    assert_eq!(first.body, format!("{name}:2: middle needle"));
    assert!(first.hit_limit && first.matches == 1);
    assert_eq!(
        connection
            .inspect_output(
                &grep(ConversationId::parse("conv-2").unwrap(), 2),
                deadline,
                || Ok(())
            )
            .err()
            .unwrap()
            .kind(),
        std::io::ErrorKind::NotFound
    );
    assert!(matches!(
        connection.inspect_output(&grep(owner.conversation.clone(), 2), deadline, || Ok(())).unwrap(),
        ContinuationPage::Search(page)
            if page.matches == 2 && page.body == format!("{name}:2: middle needle\n{name}:3: tail needle") && !page.hit_limit && page.incomplete.is_none(),
    ));

    let SaveReply::Begun { key } = connection
        .save_by(
            &begin(SaveOwner {
                operation: OperationId::new(),
                ..owner
            }),
            deadline,
            || Ok(()),
        )
        .unwrap()
    else {
        panic!("another candidate");
    };
    for cleanup in [Cleanup::Removed, Cleanup::AlreadyRemoved] {
        assert_eq!(
            connection
                .save_by(
                    &SaveRequest::Abort { key: key.clone() },
                    deadline,
                    || Ok(())
                )
                .unwrap(),
            SaveReply::Aborted {
                key: key.clone(),
                cleanup
            },
        );
    }
    assert_eq!(workspace_listing(&rig.workspace_path), before);
    connection.ping().unwrap();
    drop(connection);
    expect_success(&mut child);
    assert!(!path.exists(), "the owning Client retired the file");
}

#[test]
fn a_replacement_client_refuses_the_retired_generation_save_identity() {
    use base64::Engine as _;
    use rustx_execution_protocol::process::OperationId;
    use rustx_execution_protocol::save::{
        ContentFormat, ConversationId, SaveCode, SaveExtent, SaveOwner, SaveReply, SaveRequest,
        Sha256Hex,
    };

    let mut rig = rig();
    let mut child = spawn_client(&rig);
    let mut original = admit_pair(&rig, &mut child);
    let owner = |admission: &rustx_execution_protocol::Admission, operation| SaveOwner {
        incarnation: admission.server_incarnation,
        session: admission.session.clone(),
        instance: admission.instance.clone(),
        generation: admission.generation,
        conversation: ConversationId::parse("unchanged-conversation").unwrap(),
        operation,
    };
    let operation = OperationId::new();
    let begin = |owner| SaveRequest::Begin {
        owner,
        content_format: ContentFormat::NormalizedUtf8V1,
    };
    let chunk = |key| SaveRequest::Chunk {
        key,
        sequence: 1.into(),
        offset: 0.into(),
        sha256: Sha256Hex::of(b"retired bytes"),
        data_base64: base64::engine::general_purpose::STANDARD.encode(b"retired bytes"),
    };
    let original_begin = begin(owner(original.admission().unwrap(), operation));
    let deadline = Instant::now() + Duration::from_secs(5);
    let SaveReply::Begun { key: old_key } = original
        .save_by(&original_begin, deadline, || Ok(()))
        .unwrap()
    else {
        panic!("one old physical candidate");
    };
    assert!(matches!(
        original.save_by(&chunk(old_key.clone()), deadline, || Ok(())).unwrap(),
        SaveReply::Chunked { key, next_offset, duplicate: false, .. }
            if key == old_key && next_offset == 13.into()
    ));
    drop(original);
    expect_success(&mut child);

    let mut next = reservation();
    next.generation = Generation::new(NonZeroU64::new(2).unwrap());
    next.instance = ClientInstanceId::new("instance-2");
    let private = rig.private.path().canonicalize().unwrap();
    rig.bundle = private.join("bootstrap-2");
    (rig.binding, rig.listener, _) =
        Binding::reserve_local(next, &private.join("client-2.sock"), &rig.bundle).unwrap();
    let mut child = spawn_client(&rig);
    let mut replacement = admit_pair(&rig, &mut child);
    let deadline = Instant::now() + Duration::from_secs(5);
    let new_begin = begin(owner(replacement.admission().unwrap(), operation));
    let SaveReply::Begun { key: new_key } = replacement
        .save_by(&new_begin, deadline, || Ok(()))
        .unwrap()
    else {
        panic!("one fresh candidate even with the deliberately reused operation bytes");
    };
    assert_ne!(old_key, new_key);
    for stale in [
        original_begin,
        chunk(old_key.clone()),
        SaveRequest::Publish {
            key: old_key.clone(),
            length: 13.into(),
            sha256: Sha256Hex::of(b"retired bytes"),
            extent: SaveExtent::Complete,
        },
        SaveRequest::Abort { key: old_key },
    ] {
        assert_eq!(
            replacement.save_by(&stale, deadline, || Ok(())).unwrap(),
            SaveReply::Refused {
                code: SaveCode::StaleOwner
            },
        );
    }
    // The new candidate still accepts its first byte at offset zero.
    assert!(matches!(
        replacement.save_by(&chunk(new_key.clone()), deadline, || Ok(())).unwrap(),
        SaveReply::Chunked { key, next_offset, duplicate: false, .. }
            if key == new_key && next_offset == 13.into()
    ));
    replacement.ping().unwrap();
    drop(replacement);
    expect_success(&mut child);
}

fn workspace_listing(workspace: &Path) -> Vec<String> {
    let mut names: Vec<String> = fs::read_dir(workspace)
        .unwrap()
        .map(|entry| entry.unwrap().file_name().to_string_lossy().into_owned())
        .collect();
    names.sort();
    names
}

#[test]
#[allow(clippy::too_many_lines)] // One Client session proves all file operations and the protected tree.
fn file_tools_use_absolute_client_paths_and_protect_official_skills() {
    use rustx_execution_protocol::{DecimalU64, SearchSpec, WriteExpectation};

    let rig = rig();
    let (_outside, outside) = private_dir();
    let (_home, home) = private_dir();
    let skill = home.join("rustx/.agents/skills/example/SKILL.md");
    fs::create_dir_all(skill.parent().unwrap()).unwrap();
    fs::write(&skill, "skill content").unwrap();
    let source = outside.join("source.txt");
    fs::write(&source, "needle before").unwrap();

    let mut child = client(&rig.bundle)
        .env("HOME", &home)
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    let mut connection = admit_pair(&rig, &mut child);
    assert_eq!(
        connection.read_lines(&source, 1, None, None).unwrap().text,
        "needle before"
    );
    assert_eq!(
        connection.read_lines(&skill, 1, None, None).unwrap().text,
        "skill content"
    );

    let find = SearchSpec::Find {
        conversation: rustx_execution_protocol::save::ConversationId::parse("conv-1").unwrap(),
        pattern: "*.txt".into(),
        limit: DecimalU64::new(10),
    };
    let grep = SearchSpec::Grep {
        conversation: rustx_execution_protocol::save::ConversationId::parse("conv-1").unwrap(),
        pattern: "needle".into(),
        glob: None,
        literal: false,
        ignore_case: false,
        context: 0,
        limit: DecimalU64::new(10),
    };
    assert_eq!(
        connection.search(&outside, &find).unwrap().body,
        "source.txt"
    );
    assert_eq!(
        connection.search(&outside, &grep).unwrap().body,
        "source.txt:1: needle before"
    );

    let new_file = outside.join("new/created.txt");
    let written = connection
        .write_file(&new_file, b"old value", None, |_| Ok(()))
        .unwrap();
    connection
        .edit_file(
            &new_file,
            &written.revision,
            &[TextReplacement {
                old_text: "old".into(),
                new_text: "new".into(),
            }],
            |_| Ok(()),
        )
        .unwrap();
    assert_eq!(fs::read_to_string(&new_file).unwrap(), "new value");

    let deadline = Some(Instant::now() + Duration::from_secs(5));
    let denied_write = connection
        .prepare_write(
            &skill,
            &WriteExpectation::Current,
            b"changed",
            deadline,
            &|| Ok(()),
            &|| (),
        )
        .unwrap_err();
    assert_eq!(denied_write.kind(), io::ErrorKind::PermissionDenied);
    let denied_edit = connection
        .prepare_edit(
            &skill,
            &WriteExpectation::Current,
            &[TextReplacement {
                old_text: "skill".into(),
                new_text: "changed".into(),
            }],
            deadline,
            &|| Ok(()),
            &|| (),
        )
        .unwrap_err();
    assert_eq!(denied_edit.kind(), io::ErrorKind::PermissionDenied);
    let missing = home.join("rustx/.agents/skills/new/deep/SKILL.md");
    assert_eq!(
        connection
            .prepare_write(
                &missing,
                &WriteExpectation::Current,
                b"changed",
                deadline,
                &|| Ok(()),
                &|| (),
            )
            .unwrap_err()
            .kind(),
        io::ErrorKind::PermissionDenied
    );
    assert_eq!(fs::read_to_string(&skill).unwrap(), "skill content");

    std::os::unix::fs::symlink(&outside, rig.workspace_path.join("link")).unwrap();
    assert!(
        connection
            .read_lines(&rig.workspace_path.join("link/source.txt"), 1, None, None)
            .is_err()
    );
    connection.ping().unwrap();
    drop(connection);
    expect_success(&mut child);
}

#[cfg(target_os = "linux")]
#[test]
#[allow(
    clippy::too_many_lines,
    reason = "exercises package publication, leased launch and process settlement over the wire"
)]
fn plug641_p3_client_runs_a_bundled_executable_from_the_transferred_package() {
    use base64::Engine as _;
    use rustx_execution_protocol::mcp::{Launch, McpLaunchRoot, Reply, Request};
    use rustx_execution_protocol::process::{OperationId, ProcessOperationKey};
    use rustx_execution_protocol::skills::{
        BatchEntry, ClientPluginRef, LeaseId, PackageCollection, Reply as PackageReply,
        Request as PackageRequest,
    };

    let rig = rig_with(
        [
            Capability::Connection,
            Capability::StdioMcp,
            Capability::PluginPackages,
        ]
        .into(),
    );
    let (_home, home_path) = private_dir();
    let mut child = client(&rig.bundle)
        .env("HOME", &home_path)
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    let mut connection = admit_pair(&rig, &mut child);
    let deadline = Instant::now() + Duration::from_secs(15);
    let reference = ClientPluginRef {
        authority: "a".repeat(64),
        cache_key: "b".repeat(64),
        lease: LeaseId::new_v4(),
    };
    let script = br#"#!/bin/sh
set -eu
[ "$PWD" = "$PLUGIN_DATA" ]
[ "$1" = '--input=opaque/missing' ]
[ "$2" = "$PLUGIN_ROOT" ]
cat "${0%/*}/sibling" > "$PLUGIN_DATA/receipt"
IFS= read -r request
printf '%s\n' '{"jsonrpc":"2.0","id":0,"result":{"resultType":"complete","supportedVersions":["2025-06-18"],"capabilities":{"tools":{}},"ttlMs":0,"cacheScope":"private"}}'
while IFS= read -r request; do :; done
"#;
    let batch = |path: &str, executable, content: &[u8]| BatchEntry::File {
        path: path.into(),
        executable,
        data_base64: base64::engine::general_purpose::STANDARD.encode(content),
    };
    let mut transfer = |request| {
        connection
            .package_transfer_until(PackageCollection::Plugin, &request, deadline)
            .unwrap()
    };
    assert_eq!(
        transfer(PackageRequest::BeginSync {
            authority: reference.authority.clone()
        }),
        PackageReply::SyncStarted
    );
    assert_eq!(
        transfer(PackageRequest::BeginPackage {
            version: reference.cache_key.clone()
        }),
        PackageReply::Accepted
    );
    assert_eq!(
        transfer(PackageRequest::Entries {
            entries: vec![
                batch("plugin.json", false, br#"{"name":"fixture","version":"1"}"#),
                batch("peer", true, script),
                batch("sibling", false, b"bundled sibling"),
            ]
        }),
        PackageReply::Accepted
    );
    assert!(matches!(
        transfer(PackageRequest::PublishPlugin {
            name: "fixture".into(),
            version: Some("1".into()),
            denied_paths: Vec::new(),
        }),
        PackageReply::Published { .. }
    ));
    assert_eq!(
        transfer(PackageRequest::EndSync {
            lease: Some(reference.lease)
        }),
        PackageReply::SyncEnded
    );
    let admission = connection.admission().unwrap().clone();
    let key = ProcessOperationKey {
        incarnation: admission.server_incarnation,
        session: admission.session,
        instance: admission.instance,
        generation: admission.generation,
        operation: OperationId::new(),
    };
    let launch = Launch {
        program: "./peer".into(),
        args: vec!["--input=opaque/missing".into(), "${PLUGIN_ROOT}".into()],
        cwd: "${PLUGIN_DATA}".into(),
        environment: [("PATH".into(), "/usr/bin:/bin".into())].into(),
        root: McpLaunchRoot::Plugin(Box::new(reference.clone())),
    };
    let mut mcp = |request| connection.mcp_by(request, deadline, || Ok(())).unwrap();
    assert_eq!(
        mcp(Request::Open {
            key: key.clone(),
            source_id: "plugin:fixture:tools".into(),
            launch
        }),
        Reply::Opening
    );
    loop {
        match mcp(Request::State { key: key.clone() }) {
            Reply::Ready => break,
            Reply::Opening if Instant::now() < deadline => {
                std::thread::sleep(Duration::from_millis(5));
            }
            reply => panic!("plugin failed to admit: {reply:?}"),
        }
    }
    let discover = base64::engine::general_purpose::STANDARD
        .encode(br#"{"jsonrpc":"2.0","id":0,"method":"server/discover","params":{}}"#);
    assert_eq!(
        mcp(Request::Send {
            key: key.clone(),
            data_base64: discover,
        }),
        Reply::Queued
    );
    loop {
        match mcp(Request::Receive {
            key: key.clone(),
            sequence: rustx_execution_protocol::DecimalU64::new(1),
            offset: rustx_execution_protocol::DecimalU64::new(0),
        }) {
            Reply::Page { last: true, .. } => break,
            Reply::Pending if Instant::now() < deadline => {
                std::thread::sleep(Duration::from_millis(5));
            }
            reply => panic!("plugin did not reply to discover: {reply:?}"),
        }
    }
    let receipt = home_path
        .join("rustx")
        .join(rustx_execution_protocol::skills::PLUGIN_DATA)
        .join(&reference.authority)
        .join("receipt");
    assert_eq!(fs::read(receipt).unwrap(), b"bundled sibling");
    assert!(!rig.workspace_path.join("peer").exists());

    let lease = LeaseId::new_v4();
    let mut transfer = |request| {
        connection
            .package_transfer_until(PackageCollection::Plugin, &request, deadline)
            .unwrap()
    };
    assert_eq!(
        transfer(PackageRequest::BeginSync {
            authority: reference.authority.clone()
        }),
        PackageReply::SyncStarted
    );
    assert!(matches!(
        transfer(PackageRequest::Retain {
            version: reference.cache_key
        }),
        PackageReply::Retained { .. }
    ));
    assert_eq!(
        transfer(PackageRequest::EndSync { lease: Some(lease) }),
        PackageReply::SyncEnded
    );
    drop(connection);
    expect_success(&mut child);
}

#[cfg(target_os = "linux")]
#[test]
#[allow(clippy::too_many_lines)] // Keep startup, disconnect, physical settlement and recovery in one proof.
fn detaching_client_connection_stops_the_stdio_process_group() {
    use rustx_execution_protocol::mcp::{Launch, Reply, Request};
    use rustx_execution_protocol::process::{OperationId, ProcessOperationKey};

    let rig = rig_with(BTreeSet::from([
        Capability::Connection,
        Capability::StdioMcp,
    ]));
    let mut child = spawn_client(&rig);
    let mut connection = admit_pair(&rig, &mut child);
    let admission = connection.admission().unwrap().clone();
    let key = ProcessOperationKey {
        incarnation: admission.server_incarnation,
        session: admission.session.clone(),
        instance: admission.instance.clone(),
        generation: admission.generation,
        operation: OperationId::new(),
    };
    let launch = Launch {
        program: std::fs::canonicalize("/bin/sh").unwrap(),
        args: vec![
            "-c".into(),
            "/bin/sleep 30 & echo $! > descendant.pid; echo $$ > leader.pid; wait".into(),
        ],
        cwd: PathBuf::new(),
        environment: std::collections::BTreeMap::new(),
        root: rustx_execution_protocol::mcp::McpLaunchRoot::Workspace,
    };
    let deadline = Instant::now() + Duration::from_secs(10);
    assert!(matches!(
        connection
            .mcp_by(
                Request::Open {
                    key: key.clone(),
                    source_id: "fixture".into(),
                    launch,
                },
                deadline,
                || Ok(())
            )
            .unwrap(),
        Reply::Opening
    ));
    let leader_file = rig.workspace_path.join("leader.pid");
    let descendant_file = rig.workspace_path.join("descendant.pid");
    let read_pid = |path: &Path| loop {
        if let Ok(value) = fs::read_to_string(path)
            && let Ok(pid) = value.trim().parse::<u32>()
        {
            break pid;
        }
        assert!(Instant::now() < deadline, "stdio process did not start");
        std::thread::sleep(Duration::from_millis(10));
    };
    let leader = read_pid(&leader_file);
    let descendant = read_pid(&descendant_file);
    let group = |pid| {
        let stat = fs::read_to_string(format!("/proc/{pid}/stat")).unwrap();
        stat[stat.rfind(')').unwrap() + 2..]
            .split_whitespace()
            .nth(2)
            .unwrap()
            .parse::<u32>()
            .unwrap()
    };
    assert_eq!(group(leader), group(descendant));
    assert_ne!(group(leader), group(child.id()));

    rig.binding.disconnect(connection.connection_id());
    let terminal = Instant::now() + Duration::from_secs(10);
    while Path::new(&format!("/proc/{leader}")).exists()
        || Path::new(&format!("/proc/{descendant}")).exists()
    {
        assert!(
            Instant::now() < terminal,
            "stdio group survived disconnection"
        );
        std::thread::sleep(Duration::from_millis(10));
    }
    assert!(
        child.try_wait().unwrap().is_none(),
        "Client remains available for recovery"
    );
    let mut recovered = admit_pair(&rig, &mut child);
    let deadline = Instant::now() + Duration::from_secs(5);
    loop {
        match recovered
            .mcp_by(Request::State { key: key.clone() }, deadline, || Ok(()))
            .unwrap()
        {
            Reply::Closed { .. } | Reply::Failed(_) | Reply::StartupFailed { .. } => break,
            Reply::Opening | Reply::Closing => {
                assert!(
                    Instant::now() < deadline,
                    "stdio settlement was not published"
                );
                std::thread::sleep(Duration::from_millis(10));
            }
            other => panic!("unexpected stdio state after disconnect: {other:?}"),
        }
    }
    drop(connection);
    drop(recovered);
    expect_success(&mut child);
}

#[cfg(target_os = "linux")]
#[test]
fn stdio_combined_shell_flags_allow_a_new_output_but_reject_missing_inputs() {
    use rustx_execution_protocol::mcp::{Failure, Launch, Reply, Request};
    use rustx_execution_protocol::process::{OperationId, ProcessOperationKey};

    for flag in ["-lc", "-ic"] {
        let rig = rig_with(BTreeSet::from([
            Capability::Connection,
            Capability::StdioMcp,
        ]));
        let mut child = spawn_client(&rig);
        let mut connection = admit_pair(&rig, &mut child);
        let admission = connection.admission().unwrap().clone();
        let key = ProcessOperationKey {
            incarnation: admission.server_incarnation,
            session: admission.session.clone(),
            instance: admission.instance.clone(),
            generation: admission.generation,
            operation: OperationId::new(),
        };
        let output = rig.workspace_path.join("new-output.log");
        let launch = Launch {
            program: std::fs::canonicalize("/bin/sh").unwrap(),
            args: vec![
                flag.into(),
                "printf ready > \"${1#--log-file=}\"; exec /bin/sleep 30".into(),
                "fixture".into(),
                format!("--log-file={}", output.display()),
            ],
            cwd: PathBuf::new(),
            environment: std::collections::BTreeMap::new(),
            root: rustx_execution_protocol::mcp::McpLaunchRoot::Workspace,
        };
        let deadline = Instant::now() + Duration::from_secs(10);
        assert!(matches!(
            connection
                .mcp_by(
                    Request::Open {
                        key: key.clone(),
                        source_id: "output".into(),
                        launch,
                    },
                    deadline,
                    || Ok(())
                )
                .unwrap(),
            Reply::Opening
        ));
        while fs::read(&output).ok().as_deref() != Some(b"ready".as_slice()) {
            assert!(
                Instant::now() < deadline,
                "shell did not write its output (observed: {:?})",
                fs::read(&output)
            );
            std::thread::sleep(Duration::from_millis(10));
        }
        let missing = Launch {
            program: std::fs::canonicalize("/bin/sh").unwrap(),
            args: vec![
                rig.workspace_path
                    .join("missing-input.sh")
                    .display()
                    .to_string(),
            ],
            cwd: PathBuf::new(),
            environment: std::collections::BTreeMap::new(),
            root: rustx_execution_protocol::mcp::McpLaunchRoot::Workspace,
        };
        let missing_key = ProcessOperationKey {
            operation: OperationId::new(),
            ..key
        };
        assert!(matches!(
            connection
                .mcp_by(
                    Request::Open {
                        key: missing_key,
                        source_id: "missing".into(),
                        launch: missing,
                    },
                    deadline,
                    || Ok(())
                )
                .unwrap(),
            Reply::Failed(Failure::Invalid)
        ));
        connection.control().unwrap().request_revoke().unwrap();
        drop(connection);
        expect_success(&mut child);
    }
}

#[test]
#[allow(clippy::too_many_lines)] // One real startup/cleanup proof for both documented Node spellings.
fn node_path_option_spellings_start_and_require_the_script() {
    use rustx_execution_protocol::mcp::{Failure, Launch, Reply, Request};
    use rustx_execution_protocol::process::{OperationId, ProcessOperationKey};

    let node = std::env::split_paths(&std::env::var_os("PATH").unwrap_or_default())
        .map(|directory| directory.join("node"))
        .find(|path| path.is_file())
        .expect("Node.js is required for the real Node MCP startup regression")
        .canonicalize()
        .unwrap();
    for (split, option, path, with_base) in [
        (false, "--env-file-if-exists", "optional.env", false),
        (true, "--env-file-if-exists", "optional.env", false),
        (
            false,
            "--env-file-if-exists",
            "missing-dir/optional.env",
            true,
        ),
        (
            true,
            "--env-file-if-exists",
            "missing-dir/optional.env",
            true,
        ),
        (false, "--env-file-if-exists", "linked.env", true),
        (true, "--env-file-if-exists", "linked.env", true),
        (false, "--redirect-warnings", "warnings.log", false),
        (true, "--redirect-warnings", "warnings.log", false),
    ] {
        let rig = rig_with([Capability::Connection, Capability::StdioMcp].into());
        fs::write(rig.workspace_path.join("base.env"), "BASE=present\n").unwrap();
        std::os::unix::fs::symlink(
            "missing-dir/target.env",
            rig.workspace_path.join("linked.env"),
        )
        .unwrap();
        fs::write(rig.workspace_path.join("server.js"), r"
            process.emitWarning('node-startup-warning-fixture');
            require('node:readline').createInterface({input: process.stdin}).on('line', line => {
              const request = JSON.parse(line);
              if (request.method === 'server/discover') process.stdout.write(JSON.stringify({jsonrpc:'2.0', id:request.id,
                result:{resultType:'complete', supportedVersions:['2025-06-18'], capabilities:{tools:{}}, ttlMs:0, cacheScope:'private'}}) + '\n');
              if (request.method === 'initialize') process.stdout.write(JSON.stringify({jsonrpc:'2.0', id:request.id,
                result:{protocolVersion:request.params.protocolVersion, capabilities:{tools:{}}, serverInfo:{name:'fixture',version:'1'}}}) + '\n');
            });
        ").unwrap();
        let mut child = spawn_client(&rig);
        let mut connection = admit_pair(&rig, &mut child);
        let admission = connection.admission().unwrap().clone();
        let key = ProcessOperationKey {
            incarnation: admission.server_incarnation,
            session: admission.session,
            instance: admission.instance,
            generation: admission.generation,
            operation: OperationId::new(),
        };
        let mut args = if split {
            vec![
                option.into(),
                rig.workspace_path.join(path).display().to_string(),
                rig.workspace_path.join("server.js").display().to_string(),
            ]
        } else {
            vec![
                format!("{option}={}", rig.workspace_path.join(path).display()),
                rig.workspace_path.join("server.js").display().to_string(),
            ]
        };
        let optional_index = if with_base {
            let base = rig.workspace_path.join("base.env");
            if split {
                args.insert(0, format!("--env-file={}", base.display()));
            } else {
                args.splice(0..0, ["--env-file".into(), base.display().to_string()]);
            }
            2
        } else {
            usize::from(split)
        };
        let launch = Launch {
            program: node.clone(),
            args,
            cwd: PathBuf::new(),
            environment: std::collections::BTreeMap::new(),
            root: rustx_execution_protocol::mcp::McpLaunchRoot::Workspace,
        };
        let deadline = Instant::now() + Duration::from_secs(10);
        assert!(matches!(
            connection
                .mcp_by(
                    Request::Open {
                        key: key.clone(),
                        source_id: "node-fixture".into(),
                        launch: launch.clone()
                    },
                    deadline,
                    || Ok(())
                )
                .unwrap(),
            Reply::Opening
        ));
        loop {
            match connection
                .mcp_by(Request::State { key: key.clone() }, deadline, || Ok(()))
                .unwrap()
            {
                Reply::Ready => break,
                Reply::Opening => {
                    assert!(Instant::now() < deadline);
                    std::thread::sleep(Duration::from_millis(10));
                }
                reply => panic!(
                    "Node MCP did not become ready for {option}, split={split}, path={path}: {reply:?}"
                ),
            }
        }
        let discover = base64::Engine::encode(
            &base64::engine::general_purpose::STANDARD,
            br#"{"jsonrpc":"2.0","id":0,"method":"server/discover","params":{}}"#,
        );
        assert_eq!(
            connection
                .mcp_by(
                    Request::Send {
                        key: key.clone(),
                        data_base64: discover,
                    },
                    deadline,
                    || Ok(()),
                )
                .unwrap(),
            Reply::Queued
        );
        loop {
            match connection
                .mcp_by(
                    Request::Receive {
                        key: key.clone(),
                        sequence: rustx_execution_protocol::DecimalU64::new(1),
                        offset: rustx_execution_protocol::DecimalU64::new(0),
                    },
                    deadline,
                    || Ok(()),
                )
                .unwrap()
            {
                Reply::Page { last: true, .. } => break,
                Reply::Pending => {
                    assert!(Instant::now() < deadline);
                    std::thread::sleep(Duration::from_millis(10));
                }
                reply => panic!(
                    "Node MCP did not answer discover for {option}, split={split}, path={path}: {reply:?}"
                ),
            }
        }
        if option == "--env-file-if-exists" {
            let (_outside_owner, outside) = private_dir();
            std::os::unix::fs::symlink(&outside, rig.workspace_path.join("escape")).unwrap();
            let mut escaped = launch.clone();
            let escaped_path = rig.workspace_path.join("escape/absent.env");
            escaped.args[optional_index] = if split {
                escaped_path.display().to_string()
            } else {
                format!("--env-file-if-exists={}", escaped_path.display())
            };
            assert!(matches!(
                connection
                    .mcp_by(
                        Request::Open {
                            key: ProcessOperationKey {
                                operation: OperationId::new(),
                                ..key.clone()
                            },
                            source_id: "escaping-optional-input".into(),
                            launch: escaped,
                        },
                        deadline,
                        || Ok(())
                    )
                    .unwrap(),
                Reply::Failed(Failure::Invalid)
            ));
            std::os::unix::fs::symlink("cycle.env", rig.workspace_path.join("cycle.env")).unwrap();
            let mut cyclic = launch.clone();
            let cycle = rig.workspace_path.join("cycle.env");
            cyclic.args[optional_index] = if split {
                cycle.display().to_string()
            } else {
                format!("--env-file-if-exists={}", cycle.display())
            };
            assert!(matches!(
                connection
                    .mcp_by(
                        Request::Open {
                            key: ProcessOperationKey {
                                operation: OperationId::new(),
                                ..key.clone()
                            },
                            source_id: "cyclic-optional-input".into(),
                            launch: cyclic,
                        },
                        deadline,
                        || Ok(())
                    )
                    .unwrap(),
                Reply::Failed(Failure::Invalid)
            ));
            if with_base {
                let mut missing_base = launch.clone();
                let missing = rig.workspace_path.join("missing-base.env");
                if split {
                    missing_base.args[0] = format!("--env-file={}", missing.display());
                } else {
                    missing_base.args[1] = missing.display().to_string();
                }
                assert!(matches!(
                    connection
                        .mcp_by(
                            Request::Open {
                                key: ProcessOperationKey {
                                    operation: OperationId::new(),
                                    ..key.clone()
                                },
                                source_id: "missing-required-env".into(),
                                launch: missing_base,
                            },
                            deadline,
                            || Ok(())
                        )
                        .unwrap(),
                    Reply::Failed(Failure::Invalid)
                ));
            }
        } else {
            let output = rig.workspace_path.join(path);
            while !fs::read_to_string(&output)
                .is_ok_and(|text| text.contains("node-startup-warning-fixture"))
            {
                assert!(Instant::now() < deadline);
                std::thread::sleep(Duration::from_millis(10));
            }
            let dangling = rig.workspace_path.join("dangling.log");
            std::os::unix::fs::symlink("missing.log", &dangling).unwrap();
            let mut rejected = launch.clone();
            rejected.args[usize::from(split)] = if split {
                dangling.display().to_string()
            } else {
                format!("--redirect-warnings={}", dangling.display())
            };
            assert!(matches!(
                connection
                    .mcp_by(
                        Request::Open {
                            key: ProcessOperationKey {
                                operation: OperationId::new(),
                                ..key.clone()
                            },
                            source_id: "dangling-output".into(),
                            launch: rejected,
                        },
                        deadline,
                        || Ok(())
                    )
                    .unwrap(),
                Reply::Failed(Failure::Invalid)
            ));
        }
        let mut missing = launch;
        *missing.args.last_mut().unwrap() = rig
            .workspace_path
            .join("missing-server.js")
            .display()
            .to_string();
        assert!(matches!(
            connection
                .mcp_by(
                    Request::Open {
                        key: ProcessOperationKey {
                            operation: OperationId::new(),
                            ..key
                        },
                        source_id: "missing-node-script".into(),
                        launch: missing
                    },
                    deadline,
                    || Ok(())
                )
                .unwrap(),
            Reply::Failed(Failure::Invalid)
        ));
        connection.control().unwrap().request_revoke().unwrap();
        drop(connection);
        expect_success(&mut child);
    }
}

/// The real Client searches one shared file universe for both `Find` and
/// `Grep`: the traversal never follows a link outside the binding, keeps
/// hidden files visible, refuses a symlinked root, skips a file whose
/// UTF-8 breaks after an apparent match, and answers a single-file root.
#[test]
fn search_serves_the_shared_universe_and_never_follows_links_outside() {
    let rig = rig();
    // Find lists links themselves. Neither target may be traversed.
    let outside = private_dir().1;
    fs::create_dir_all(outside.join("escape-dir")).unwrap();
    fs::write(outside.join("escape.txt"), "needle\n").unwrap();
    std::os::unix::fs::symlink(
        outside.join("escape-dir"),
        rig.workspace_path.join("linked-dir"),
    )
    .unwrap();
    std::os::unix::fs::symlink(
        outside.join("escape.txt"),
        rig.workspace_path.join("linked.txt"),
    )
    .unwrap();
    fs::create_dir_all(rig.workspace_path.join("z")).unwrap();
    fs::write(rig.workspace_path.join("z/deep.txt"), "needle\n").unwrap();
    fs::write(rig.workspace_path.join("a.txt"), "needle\n").unwrap();
    fs::write(rig.workspace_path.join("b.txt"), "quiet\n").unwrap();
    fs::write(rig.workspace_path.join(".hidden.txt"), "needle\n").unwrap();
    // An invalid byte after an apparent match excludes the whole file.
    fs::write(
        rig.workspace_path.join("tail.txt"),
        b"needle\nvalid\n\xff\xfe",
    )
    .unwrap();

    let mut child = spawn_client(&rig);
    let mut connection = admit_pair(&rig, &mut child);

    // Find includes matching link names, even for dangling links.
    let page = connection
        .search(
            Path::new(""),
            &rustx_execution_protocol::SearchSpec::Find {
                conversation: rustx_execution_protocol::save::ConversationId::parse("conv-1")
                    .unwrap(),
                pattern: "**/*.txt".to_owned(),
                limit: rustx_execution_protocol::DecimalU64::new(100),
            },
        )
        .unwrap();
    assert_eq!(
        page.body,
        ".hidden.txt\na.txt\nb.txt\nlinked.txt\ntail.txt\nz/deep.txt"
    );
    assert_eq!(page.matches, 6);
    assert!(!page.hit_limit && !page.byte_limit && !page.short_lines);

    // Grep: the invalid-UTF8 tail file contributes nothing even though a
    // match precedes the bad bytes; only matching rows cross the wire.
    let page = connection
        .search(
            Path::new(""),
            &rustx_execution_protocol::SearchSpec::Grep {
                conversation: rustx_execution_protocol::save::ConversationId::parse("conv-1")
                    .unwrap(),
                pattern: "needle".to_owned(),
                glob: None,
                literal: false,
                ignore_case: false,
                context: 0,
                limit: rustx_execution_protocol::DecimalU64::new(100),
            },
        )
        .unwrap();
    assert_eq!(
        page.body,
        ".hidden.txt:1: needle\na.txt:1: needle\nz/deep.txt:1: needle"
    );
    assert_eq!(page.matches, 3);

    // A single-file root is the whole universe; the match row names the
    // file itself.
    let page = connection
        .search(
            Path::new("a.txt"),
            &rustx_execution_protocol::SearchSpec::Grep {
                conversation: rustx_execution_protocol::save::ConversationId::parse("conv-1")
                    .unwrap(),
                pattern: "needle".to_owned(),
                glob: None,
                literal: false,
                ignore_case: false,
                context: 0,
                limit: rustx_execution_protocol::DecimalU64::new(10),
            },
        )
        .unwrap();
    assert_eq!(page.body, "a.txt:1: needle");

    let conversation = rustx_execution_protocol::save::ConversationId::parse("conv-1").unwrap();
    let listing = connection
        .search(
            Path::new(""),
            &rustx_execution_protocol::SearchSpec::Ls {
                conversation: conversation.clone(),
                limit: 500.into(),
            },
        )
        .unwrap();
    assert!(listing.body.lines().any(|line| line == "z/"));
    assert!(!listing.body.contains("deep.txt"));

    // The returned path lives on this Client and can be opened by ordinary
    // read requests. Both the clipped line and omitted context survive.
    let text = "🦀".repeat(510);
    let data = format!(
        "before\nhit {text}\n{}outside\nhit excluded\n",
        format!("{text}\n").repeat(30)
    );
    fs::write(rig.workspace_path.join("long.txt"), data).unwrap();
    let clipped = connection
        .search(
            Path::new("long.txt"),
            &rustx_execution_protocol::SearchSpec::Grep {
                conversation,
                pattern: "hit".into(),
                glob: None,
                literal: true,
                ignore_case: false,
                context: 30,
                limit: 1.into(),
            },
        )
        .unwrap();
    assert!(clipped.byte_limit && clipped.short_lines && clipped.hit_limit);
    assert_eq!(clipped.matches, 1);
    let Some(rustx_execution_protocol::SearchOutput::Published { path, bytes }) =
        clipped.full_output
    else {
        panic!("expected a published Client path")
    };
    assert!(path.is_absolute());
    let first = connection.read_lines(&path, 1, Some(2), None).unwrap();
    assert_eq!(
        first.text,
        format!("long.txt-1- before\nlong.txt:2: hit {text}")
    );
    let last = connection.read_lines(&path, 32, Some(1), None).unwrap();
    assert_eq!(last.text, format!("long.txt-32- {text}"));
    assert_eq!(last.total_lines, 32);
    assert!(bytes.get() > rustx_execution_protocol::MAX_TEXT_BYTES as u64);

    // A symlinked search root is refused, and the connection stays live.
    let error = connection
        .search(
            Path::new("linked-dir"),
            &rustx_execution_protocol::SearchSpec::Find {
                conversation: rustx_execution_protocol::save::ConversationId::parse("conv-1")
                    .unwrap(),
                pattern: "*".to_owned(),
                limit: rustx_execution_protocol::DecimalU64::new(10),
            },
        )
        .unwrap_err();
    assert_eq!(error.kind(), io::ErrorKind::PermissionDenied);
    connection.ping().unwrap();

    drop(connection);
    expect_success(&mut child);
}
