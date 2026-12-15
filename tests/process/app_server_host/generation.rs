//! Hosted output custody across real Client death at the storage and canonical cuts.

use super::*;
use base64::{Engine as _, engine::general_purpose::STANDARD};
use nix::{
    sys::signal::{Signal, kill},
    unistd::Pid,
};
use rustx::app_server::host_upload::{MAX_CHUNK_BYTES, canonical_digest};
use rustx::runtime::identity::SessionId;
use rustx::tools::{ManagedOutputContinuation, limits::FOREGROUND_TOOL_RESULT_PREVIEW_BYTES};
use rustx_execution_protocol::{
    Bootstrap, BootstrapEndpoint, ClientReply, ClientRequest, ControlHelloReply, DataHelloReply,
    PeerHello,
    machine::{ContextId, MachineAdmission, MachineRequest},
    save::{SaveReply, SaveRequest},
    transport::{LOCAL_HANDSHAKE_TIMEOUT, MAX_RECORD_BYTES, read_record, write_record},
};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::{
    io,
    os::unix::fs::{OpenOptionsExt as _, PermissionsExt as _},
    path::PathBuf,
    time::{Duration, Instant},
};
use tokio::{
    io::{AsyncBufReadExt as _, AsyncReadExt as _, AsyncWriteExt as _, BufReader},
    net::{UnixListener, UnixStream},
    sync::{oneshot, watch},
};

struct Launch {
    admission: MachineAdmission,
    pid: Pid,
    scratch: PathBuf,
    proxy: UnixListener,
    server_socket: PathBuf,
}

mod installed_detach;
mod installed_file_tools;
mod process_cuts;

const START: &str = "start-of-host-output";
const END: &str = "end-of-host-output";
const FILL: usize = 240_000;
const LENGTH: u64 = (START.len() + FILL + END.len()) as u64;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum CrashCut {
    Allocated,
    LastWrite,
    Sealed,
    PublishReceipt,
    Canonical,
}

impl CrashCut {
    fn physical_length(self, request: &ClientRequest, reply: &SaveReply) -> Option<u64> {
        match (self, request, reply) {
            (
                Self::Allocated,
                ClientRequest::Save(SaveRequest::Begin { .. }),
                SaveReply::Begun { .. },
            ) => Some(0),
            (
                Self::LastWrite,
                ClientRequest::Save(SaveRequest::Chunk { .. }),
                SaveReply::Chunked { next_offset, .. },
            ) if next_offset.get() == LENGTH => Some(LENGTH),
            (
                Self::Sealed,
                ClientRequest::Save(SaveRequest::Seal { .. }),
                SaveReply::Sealed { length, .. },
            )
            | (
                Self::PublishReceipt | Self::Canonical,
                ClientRequest::Save(SaveRequest::Publish { .. }),
                SaveReply::Published { length, .. },
            ) => Some(length.get()),
            _ => None,
        }
    }
}

#[derive(Clone, Copy, Default)]
struct SaveTraffic {
    requests: usize,
    request_bytes: usize,
    reply_bytes: usize,
    max_record_bytes: usize,
}

struct ObservedSave {
    context: ContextId,
    receipt: SaveReply,
    length: u64,
    traffic: SaveTraffic,
    late_delivery: Option<LateDelivery>,
}

struct LateDelivery {
    resume: oneshot::Sender<()>,
    observed: oneshot::Receiver<io::Result<()>>,
}

async fn read<T: serde::de::DeserializeOwned>(lane: &mut UnixStream) -> io::Result<T> {
    read_frame(lane).await.map(|(value, _)| value)
}

async fn read_frame<T: serde::de::DeserializeOwned>(
    lane: &mut UnixStream,
) -> io::Result<(T, usize)> {
    let length = lane.read_u32().await? as usize;
    assert!((1..=MAX_RECORD_BYTES).contains(&length));
    let mut bytes = vec![0; length];
    lane.read_exact(&mut bytes).await?;
    let value = serde_json::from_slice(&bytes).map_err(io::Error::other)?;
    Ok((value, length + size_of::<u32>()))
}

async fn write(lane: &mut UnixStream, record: &impl serde::Serialize) -> io::Result<()> {
    let mut bytes = Vec::new();
    write_record(&mut bytes, record)?;
    lane.write_all(&bytes).await
}

async fn pair(
    proxy: &UnixListener,
    path: &Path,
) -> (
    (UnixStream, UnixStream),
    (UnixStream, UnixStream),
    MachineAdmission,
) {
    let (mut data, _) = proxy.accept().await.unwrap();
    let mut server_data = UnixStream::connect(path).await.unwrap();
    let hello = read::<PeerHello>(&mut data).await.unwrap();
    assert!(matches!(hello, PeerHello::Data(_)));
    write(&mut server_data, &hello).await.unwrap();
    let reply = read::<DataHelloReply>(&mut server_data).await.unwrap();
    assert!(reply.is_ok());
    write(&mut data, &reply).await.unwrap();

    let (mut control, _) = proxy.accept().await.unwrap();
    let mut server_control = UnixStream::connect(path).await.unwrap();
    let hello = read::<PeerHello>(&mut control).await.unwrap();
    assert!(matches!(hello, PeerHello::Control(_)));
    write(&mut server_control, &hello).await.unwrap();
    let reply = read::<ControlHelloReply>(&mut server_control)
        .await
        .unwrap();
    write(&mut control, &reply).await.unwrap();
    (
        (data, server_data),
        (control, server_control),
        reply.unwrap(),
    )
}

fn stage_wrapper(binary: &Path, witness: &Path) {
    let wrapper = binary.with_file_name("rustx-execution-client");
    let client = binary.with_file_name("client-real");
    std::fs::rename(&wrapper, &client).unwrap();
    std::fs::write(
        &wrapper,
        format!(
            r"#!/usr/bin/python3
import json, os, socket, sys
assert os.getpid() == 1
arg = sys.argv.index('--binding-file') + 1
with socket.socket(socket.AF_UNIX) as peer:
    peer.connect({witness:?})
    peer.sendall((json.dumps([sys.argv[arg], os.environ['TMPDIR']]) + '\n').encode())
    sys.argv[arg] = json.loads(peer.makefile().readline())
os.execv({client:?}, [{client:?}, *sys.argv[1:]])
",
            witness = witness.display().to_string(),
            client = client.display().to_string(),
        ),
    )
    .unwrap();
    std::fs::set_permissions(&wrapper, std::fs::Permissions::from_mode(0o700)).unwrap();
}

async fn proxy_launch(
    witness: &UnixListener,
    scratch: &Path,
    launch_index: u64,
) -> (Launch, (UnixStream, UnixStream), (UnixStream, UnixStream)) {
    let (witness, _) = witness.accept().await.unwrap();
    let pid = Pid::from_raw(witness.peer_cred().unwrap().pid().unwrap());
    let mut witness = BufReader::new(witness);
    let mut line = String::new();
    witness.read_line(&mut line).await.unwrap();
    let (bundle, client_scratch): (PathBuf, PathBuf) = serde_json::from_str(&line).unwrap();
    let mut bootstrap: Bootstrap = read_record(&mut std::fs::File::open(bundle).unwrap()).unwrap();
    let proxy_path = scratch.join(format!("execution-{launch_index}.sock"));
    let proxy = UnixListener::bind(&proxy_path).unwrap();
    let BootstrapEndpoint::Unix { socket_path } = std::mem::replace(
        &mut bootstrap.endpoint,
        BootstrapEndpoint::Unix {
            socket_path: proxy_path,
        },
    ) else {
        panic!("local Linux Client uses Unix lanes");
    };
    let bundle = scratch.join(format!("bootstrap-{launch_index}"));
    let mut output = std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(&bundle)
        .unwrap();
    write_record(&mut output, &bootstrap).unwrap();
    drop(output);
    let mut witness = witness.into_inner();
    witness
        .write_all(serde_json::to_string(&bundle).unwrap().as_bytes())
        .await
        .unwrap();
    witness.write_all(b"\n").await.unwrap();
    let (data, control, admission) = pair(&proxy, &socket_path).await;
    assert_eq!(admission.generation, bootstrap.generation);
    assert_eq!(admission.instance, bootstrap.instance);
    (
        Launch {
            admission,
            pid,
            scratch: client_scratch,
            proxy,
            server_socket: socket_path,
        },
        data,
        control,
    )
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum DisconnectedRemoval {
    Session,
    Workspace,
    WorkspaceBeforeCrash,
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn session_deletion_waits_for_machine_reconnection_and_closes_only_its_context() {
    retry_after_machine_disconnect(DisconnectedRemoval::Session).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn installed_machine_workspace_removal_retries_after_disconnect() {
    retry_after_machine_disconnect(DisconnectedRemoval::Workspace).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn installed_machine_workspace_removal_retries_after_server_crash() {
    retry_after_machine_disconnect(DisconnectedRemoval::WorkspaceBeforeCrash).await;
}

async fn retry_after_machine_disconnect(removal_kind: DisconnectedRemoval) {
    use super::super::app_server::picker_request;
    use rustx::app_server::session_deletion::SessionDeletionResult;
    use serde_json::json;

    const PICKER_SECRET: &str = "remove-workspace-with-disconnected-client-0123456789";
    let remove_workspace = removal_kind != DisconnectedRemoval::Session;

    tokio::time::timeout(Duration::from_secs(30), async {
        let Some(provider) = ProviderEmulator::start("app_server_host_broadcast").await else {
            return;
        };
        let root = tempfile::tempdir().unwrap();
        let workspace = root.path().join("workspace");
        config(root.path(), &workspace, &provider);
        let probe = workspace.join("probe");
        std::fs::write(&probe, b"original Workspace").unwrap();
        let (session, _, _) = create_host_session(root.path(), &workspace).await;
        let (_bins, binary) = super::super::app_server::isolated_server_pair();
        let scratch = tempfile::tempdir_in("/tmp").unwrap();
        std::fs::set_permissions(scratch.path(), std::fs::Permissions::from_mode(0o700)).unwrap();
        let witness_path = scratch.path().join("witness");
        let witness = UnixListener::bind(&witness_path).unwrap();
        stage_wrapper(&binary, &witness_path);
        let mut command = server_command(root.path(), &binary);
        command
            .args([
                "--local-execution-session",
                session.as_str(),
                "--local-execution-workspace",
            ])
            .arg(&workspace);
        if remove_workspace {
            let token = root.path().join("picker-token");
            std::fs::write(&token, PICKER_SECRET).unwrap();
            std::fs::set_permissions(&token, std::fs::Permissions::from_mode(0o600)).unwrap();
            command.arg("--product-host-token-file").arg(&token);
        }
        let server = tokio::spawn(launch(command));
        let (old, (client_data, server_data), (mut control, mut server_control)) =
            proxy_launch(&witness, scratch.path(), 1).await;
        let data = tokio::spawn(forward_without_save_replay(
            client_data,
            server_data,
            remove_workspace,
        ));
        let control = tokio::spawn(async move {
            let _ = tokio::io::copy_bidirectional(&mut control, &mut server_control).await;
        });
        let (server, endpoint, diagnostics) = server.await.unwrap();
        let mut peer = Peer::connect(&endpoint).await;
        let read_probe = || Method::FsReadFile {
            session_id: session.clone(),
            path: probe.display().to_string(),
            offset: 0,
            max_bytes: 32,
            expected_revision: None,
        };
        assert!(matches!(
            peer.response(read_probe()).await,
            Response::Success(_)
        ));
        let picker = |request| picker_request(&endpoint, PICKER_SECRET, request);
        let list = || json!({"operation": "list-workspaces"});
        let mut removal = None;
        let mut delete = None;
        if remove_workspace {
            let rows = picker(list()).await;
            let id = rows["Ok"][0]["id"].as_str().expect("registered Workspace");
            let request = json!({"operation": "remove", "workspace_id": id});
            let (failed, ()) = tokio::join!(picker(request.clone()), async {
                let cut = data.await.unwrap().expect("removal reached CloseContext");
                assert_eq!(cut.session.as_str(), session.as_str());
                control.abort();
                if let Err(error) = control.await {
                    assert!(error.is_cancelled());
                }
            });
            assert!(
                failed.get("Err").is_some(),
                "missing physical settlement: {failed}"
            );
            let pending = picker(list()).await;
            assert_eq!(
                pending["Ok"][0]["id"], id,
                "removal remains retryable: {pending}"
            );
            assert_eq!(pending["Ok"][0]["removing"], true);
            removal = Some((id.to_owned(), request));
        } else {
            control.abort();
            assert!(control.await.unwrap_err().is_cancelled());
            assert!(data.await.unwrap().is_none());
            let MethodResult::Deletion {
                result: SessionDeletionResult::Preview { preview },
            } = peer
                .rpc(Method::SessionDeletePreview {
                    session_id: session.clone(),
                })
                .await
            else {
                panic!("deletion preview")
            };
            let request = Method::SessionDelete {
                session_id: session.clone(),
                expected_target_revision: preview.target_revision,
            };
            let Response::Failure(failure) = peer.response(request.clone()).await else {
                panic!(
                    "a disconnected machine with an unproven settlement cannot delete its Session"
                );
            };
            assert_eq!(failure.error.data, Some(ErrorData::OperationFailed));
            assert!(
                failure
                    .error
                    .message
                    .contains("requires physical settlement")
            );
            delete = Some(request);
        }
        let check_catalog = || Method::SessionList {
            query: None,
            offset: 0,
            limit: 32,
        };
        let MethodResult::Sessions { sessions, .. } = peer.rpc(check_catalog()).await else {
            panic!("Session catalog")
        };
        assert!(sessions.iter().any(|record| record.id == session));
        if removal_kind == DisconnectedRemoval::WorkspaceBeforeCrash {
            let (id, request) = removal.expect("pending Workspace removal");
            drop(peer);
            crash_and_retry_workspace_removal(
                server,
                diagnostics,
                root.path(),
                &workspace,
                PICKER_SECRET,
                &id,
                request,
            )
            .await;
            assert_eq!(std::fs::read(&probe).unwrap(), b"original Workspace");
            assert_eq!(provider.requests().await, [] as [serde_json::Value; 0]);
            provider.abort().await;
            return;
        }
        let ((mut client_data, mut server_data), (mut control, mut server_control), recovered) =
            pair(&old.proxy, &old.server_socket).await;
        assert_eq!(recovered, old.admission);
        let closing = session.clone();
        let (closed, close_observed) = oneshot::channel();
        let data = tokio::spawn(async move {
            let wire = read::<MachineRequest>(&mut server_data).await.unwrap();
            let MachineRequest::CloseContext { context } = &wire else {
                panic!("only cleanup may address the lost Session context: {wire:?}");
            };
            assert_eq!(context.session.as_str(), closing.as_str());
            write(&mut client_data, &wire).await.unwrap();
            let reply = read::<ClientReply>(&mut client_data).await.unwrap();
            assert_eq!(reply, ClientReply::ContextClosed);
            write(&mut server_data, &reply).await.unwrap();
            closed.send(()).unwrap();
            reject_save_replay(client_data, server_data).await;
        });
        let control = tokio::spawn(async move {
            tokio::io::copy_bidirectional(&mut control, &mut server_control).await
        });
        if let Some((id, request)) = removal {
            assert_eq!(picker(request).await, json!({"Ok": null}));
            assert_eq!(picker(list()).await, json!({"Ok": []}));
            let registered = picker(json!({"operation": "register", "path": workspace})).await;
            assert!(registered["Ok"]["id"].is_string(), "{registered}");
            assert_ne!(registered["Ok"]["id"], id);
        } else {
            assert!(
                matches!(peer.rpc(delete.expect("delete request")).await, MethodResult::Deletion {
                result: SessionDeletionResult::Deleted { session_id },
            } if session_id == session)
            );
        }
        close_observed.await.unwrap();
        assert!(!data.is_finished() && !control.is_finished());
        let MethodResult::Sessions { sessions, .. } = peer.rpc(check_catalog()).await else {
            panic!("Session catalog after cleanup")
        };
        assert_eq!(
            sessions.iter().any(|record| record.id == session),
            remove_workspace
        );
        assert!(matches!(
            peer.response(read_probe()).await,
            Response::Failure(_)
        ));
        assert_eq!(std::fs::read(&probe).unwrap(), b"original Workspace");
        assert_eq!(provider.requests().await.len(), 0);
        assert!(matches!(
            std::future::poll_fn(|cx| std::task::Poll::Ready(witness.poll_accept(cx))).await,
            std::task::Poll::Pending
        ));
        drop(peer);
        shutdown(server, diagnostics).await;
        data.await.unwrap();
        let _ = control.await.unwrap();
    })
    .await
    .expect("installed Client deletion after reconnection");
}

async fn crash_and_retry_workspace_removal(
    mut server: Child,
    diagnostics: tokio::task::JoinHandle<()>,
    root: &Path,
    workspace: &Path,
    secret: &str,
    id: &str,
    request: Value,
) {
    use super::super::app_server::picker_request;
    use std::os::unix::process::ExitStatusExt as _;

    let machine =
        rustx_execution_protocol::SessionId::new("ses_00000000-0000-7000-8000-000000000000");
    assert!(
        rustx_execution_server::RecoveryFence::session_pending(&root.join("runtime"), &machine)
            .unwrap()
    );
    server.start_kill().unwrap();
    assert_eq!(server.wait().await.unwrap().signal(), Some(9));
    diagnostics.await.unwrap();

    let mut command = server_command(root, server_program());
    command
        .arg("--product-host-token-file")
        .arg(root.join("picker-token"));
    let (server, endpoint, diagnostics) = launch(command).await;
    let picker = |request| picker_request(&endpoint, secret, request);
    let list = || json!({"operation": "list-workspaces"});
    let pending = picker(list()).await;
    assert_eq!(pending["Ok"][0]["id"], id);
    assert_eq!(pending["Ok"][0]["removing"], true);
    // After the killed Server loses its lease, its supervisor supplies the
    // physical proof that lets the replacement Server finish the removal.
    loop {
        let reply = picker(request.clone()).await;
        if reply == json!({"Ok": null}) {
            break;
        }
        assert_eq!(reply["Err"]["code"], "busy", "{reply}");
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    assert_eq!(picker(list()).await, json!({"Ok": []}));
    let registered = picker(json!({"operation": "register", "path": workspace})).await;
    assert!(registered["Ok"]["id"].is_string(), "{registered}");
    assert_ne!(registered["Ok"]["id"], id);
    shutdown(server, diagnostics).await;
}

async fn observe_save_cut(
    mut client: UnixStream,
    mut server: UnixStream,
    offsets: watch::Sender<u64>,
    cut: CrashCut,
    observed: oneshot::Sender<ObservedSave>,
) {
    let mut observed = Some(observed);
    let mut traffic = SaveTraffic::default();
    while let Ok((wire, request_bytes)) = read_frame::<MachineRequest>(&mut server).await {
        if write(&mut client, &wire).await.is_err() {
            break;
        }
        let Ok((reply, reply_bytes)) = read_frame::<ClientReply>(&mut client).await else {
            break;
        };
        let MachineRequest::Session { context, request } = wire else {
            write(&mut server, &reply).await.unwrap();
            continue;
        };
        let ClientReply::Save(receipt) = &reply else {
            write(&mut server, &reply).await.unwrap();
            continue;
        };
        traffic.requests += 1;
        traffic.request_bytes += request_bytes;
        traffic.reply_bytes += reply_bytes;
        traffic.max_record_bytes = traffic.max_record_bytes.max(request_bytes.max(reply_bytes));
        if let SaveReply::Chunked {
            next_offset,
            duplicate,
            ..
        } = receipt
        {
            assert!(!duplicate);
            offsets.send_replace(next_offset.get());
        }
        if let Some(length) = cut.physical_length(&request, receipt) {
            let observed = observed.take().expect("one physical cut");
            if cut == CrashCut::Canonical {
                write(&mut server, &reply).await.unwrap();
                observed
                    .send(ObservedSave {
                        context,
                        receipt: receipt.clone(),
                        length,
                        traffic,
                        late_delivery: None,
                    })
                    .ok()
                    .unwrap();
                continue;
            }
            let (resume, release) = oneshot::channel();
            let (late, late_receipt) = oneshot::channel();
            observed
                .send(ObservedSave {
                    context,
                    receipt: receipt.clone(),
                    length,
                    traffic,
                    late_delivery: Some(LateDelivery {
                        resume,
                        observed: late_receipt,
                    }),
                })
                .ok()
                .unwrap();
            release.await.unwrap();
            late.send(write(&mut server, &reply).await).ok().unwrap();
            let mut trailing = [0];
            assert!(matches!(server.read(&mut trailing).await, Ok(0) | Err(_)));
            return;
        }
        write(&mut server, &reply).await.unwrap();
    }
    assert!(observed.is_none(), "the original Client reached {cut:?}");
}

async fn reject_save_replay(client: UnixStream, server: UnixStream) {
    assert!(
        forward_without_save_replay(client, server, false)
            .await
            .is_none()
    );
}

async fn forward_without_save_replay(
    mut client: UnixStream,
    mut server: UnixStream,
    stop_before_close: bool,
) -> Option<ContextId> {
    while let Ok(wire) = read::<MachineRequest>(&mut server).await {
        if stop_before_close && let MachineRequest::CloseContext { context } = wire {
            return Some(context);
        }
        assert!(
            !matches!(
                wire,
                MachineRequest::Session {
                    request: ClientRequest::Save(_),
                    ..
                }
            ),
            "replacement must never replay Save"
        );
        write(&mut client, &wire).await.unwrap();
        let reply = read::<ClientReply>(&mut client).await.unwrap();
        write(&mut server, &reply).await.unwrap();
    }
    None
}

async fn admit_replacement_session(peer: &mut Peer, runtime: &Path, workspace: &Path) -> SessionId {
    let machine =
        rustx_execution_protocol::SessionId::new("ses_00000000-0000-7000-8000-000000000000");
    while rustx_execution_server::RecoveryFence::session_pending(runtime, &machine).unwrap() {
        tokio::task::yield_now().await;
    }
    let MethodResult::SessionTransition { session, .. } = peer
        .rpc(Method::SessionCreate {
            settings: SessionPersistentState {
                cwd: workspace.to_path_buf(),
                model: None,
                session_config: None,
                session_resources: None,
            },
            input_references: None,
            submission: false,
            dynamic_tools: rustx::app_server::protocol::DynamicTools::default(),
        })
        .await
    else {
        panic!("new Session admitted on the replacement machine");
    };
    session.id
}

async fn assert_replacement_reads_workspace(peer: &mut Peer, session: &SessionId, probe: &Path) {
    // The wire Hello can arrive before the Server stores the paired data
    // connection. A successful read is the readiness witness for the new
    // generation. Source observation can temporarily hold the same writer.
    tokio::time::timeout(LOCAL_HANDSHAKE_TIMEOUT, async {
        loop {
            let response = peer
                .response(Method::FsReadFile {
                    session_id: session.clone(),
                    path: probe.display().to_string(),
                    offset: 0,
                    max_bytes: 64,
                    expected_revision: None,
                })
                .await;
            match response {
                Response::Success(success) => {
                    let MethodResult::FileChunk { chunk } = success.result else {
                        panic!("the replacement must read the original Workspace");
                    };
                    assert_eq!(
                        STANDARD.decode(chunk.data_base64).unwrap(),
                        b"original Workspace"
                    );
                    break;
                }
                Response::Failure(failure)
                    if matches!(
                        failure.error.data,
                        Some(
                            ErrorData::ExecutionUnavailable
                                | ErrorData::EnvironmentCapacityOrConflict
                        )
                    ) =>
                {
                    tokio::task::yield_now().await;
                }
                other @ Response::Failure(_) => {
                    panic!("replacement Workspace read failed: {other:?}")
                }
            }
        }
    })
    .await
    .expect("paired replacement did not publish a usable data lane");
}

fn config(root: &Path, workspace: &Path, provider: &ProviderEmulator) {
    std::fs::create_dir(workspace).unwrap();
    std::fs::create_dir(root.join("home")).unwrap();
    std::fs::write(root.join("token"), "trusted-host-test").unwrap();
    std::fs::write(root.join("rustx.toml"), toml::to_string_pretty(&json!({
        "approval_mode": "full_access",
        "agent": {"model": {"model": "emulator/chat-model"}, "tools": {"builtin": {}}},
        "providers": {"emulator": {"protocol": "openai_chat_completions", "base_url": provider.openai_base_url(), "api_key": "$HOST_TEST_KEY"}},
        "models": {"emulator/chat-model": {"provider": "emulator", "id": "chat-model", "context_window": 128_000, "max_output_tokens": 1024, "capabilities": {"input_modalities": ["text"], "output_modalities": ["text"]}, "compat": {"chat_reasoning_replay": "omit"}}},
        "app_server": {"environment_roots": [workspace]}
    })).unwrap()).unwrap();
}

async fn shutdown(mut process: Child, diagnostics: tokio::task::JoinHandle<()>) {
    kill(
        Pid::from_raw(i32::try_from(process.id().unwrap()).unwrap()),
        Signal::SIGTERM,
    )
    .unwrap();
    assert!(process.wait().await.unwrap().success());
    diagnostics.await.unwrap();
}

async fn upload(peer: &mut Peer, verb: &str, params: Value) -> usize {
    let value = json!({
        "jsonrpc": "2.0", "method": format!("item/tool/result/{verb}"), "params": params
    });
    let bytes = peer.next_request_bytes(value.clone());
    let response = peer.raw_request(value).await;
    assert!(matches!(response, Response::Success(success)
        if matches!(success.result, MethodResult::HostUploadAccepted { duplicate: false })));
    bytes
}

fn host_output() -> String {
    format!("{START}{}{END}", "x".repeat(FILL))
}

async fn upload_result(
    peer: &mut Peer,
    request: &ServerRequest,
    mut progress: Option<watch::Receiver<u64>>,
) -> (usize, usize, usize) {
    let ServerRequestMethod::ToolCall(call) = &request.call else {
        panic!("Host callback");
    };
    let mut candidate = json!(call.upload_scope.as_ref().unwrap());
    candidate["requestId"] = json!(request.id);
    candidate["threadId"] = json!(call.thread_id);
    candidate["turnId"] = json!(call.turn_id);
    candidate["callId"] = json!(call.call_id);
    candidate["uploadId"] = json!(uuid::Uuid::new_v4().to_string());
    let body = host_output();
    let items = json!([{"typeTag": 1, "length": body.len().to_string()}]);
    let mut host_request_bytes = upload(
        peer,
        "begin",
        json!({"candidate": candidate, "success": true, "count": 1, "total": body.len().to_string()}),
    )
    .await;
    host_request_bytes += upload(
        peer,
        "descriptors",
        json!({"candidate": candidate, "offset": 0, "items": items}),
    )
    .await;
    let mut offset = 0;
    for (index, chunk) in body.as_bytes().chunks(MAX_CHUNK_BYTES).enumerate() {
        host_request_bytes += upload(
            peer,
            "chunk",
            json!({
                "candidate": candidate, "itemIndex": 0, "sequence": (index + 1).to_string(),
                "offset": offset.to_string(), "dataBase64": STANDARD.encode(chunk),
                "sha256": format!("{:x}", Sha256::digest(chunk)),
            }),
        )
        .await;
        offset += chunk.len();
        if offset > FOREGROUND_TOOL_RESULT_PREVIEW_BYTES
            && let Some(offsets) = &mut progress
        {
            offsets
                .wait_for(|written| *written >= offset as u64)
                .await
                .unwrap();
        }
    }
    let digest = sha2::digest::Output::<Sha256>::from(canonical_digest(&[(1, body.as_bytes())]));
    host_request_bytes += upload(
        peer,
        "end",
        json!({
            "candidate": candidate, "success": true, "count": 1,
            "total": offset.to_string(), "digest": format!("{digest:x}"),
        }),
    )
    .await;
    (
        body.len(),
        body.len().div_ceil(MAX_CHUNK_BYTES) + 3,
        host_request_bytes,
    )
}

async fn create_host_session(
    root: &Path,
    workspace: &Path,
) -> (
    rustx::runtime::identity::SessionId,
    rustx::runtime::identity::ConversationId,
    rustx::runtime::identity::SessionNodeId,
) {
    let (server, url, diagnostics) = start(root).await;
    let mut peer = Peer::connect(&url).await;
    let dynamic_tools = ["business", "inventory"].map(|namespace| HostToolDefinition {
        output_schema: None,
        namespace: Some(namespace.into()),
        name: "lookup".into(),
        description: "Read application record".into(),
        permissions: None,
        input_schema: json!({"type": "object", "properties": {"key": {"type": "string"}}, "required": ["key"], "additionalProperties": false}),
    });
    let MethodResult::SessionTransition {
        thread, session, ..
    } = peer
        .rpc(Method::SessionCreate {
            input_references: None,
            dynamic_tools: dynamic_tools.to_vec().into(),
            submission: false,
            settings: SessionPersistentState {
                session_config: None,
                session_resources: None,
                cwd: workspace.to_owned(),
                model: None,
            },
        })
        .await
    else {
        panic!("created Host Session");
    };
    peer.rpc(Method::SessionName {
        session_id: session.id.clone(),
        name: "Hosted publication".into(),
    })
    .await;
    drop(peer);
    shutdown(server, diagnostics).await;
    (session.id, thread.id, thread.node_id)
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_published_host_output_cannot_cross_a_local_client_generation() {
    crash_during_output(CrashCut::PublishReceipt).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn host_result_after_client_death_at_private_save_cuts() {
    for cut in [CrashCut::Allocated, CrashCut::LastWrite, CrashCut::Sealed] {
        crash_during_output(cut).await;
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn client_death_after_canonical_host_result_cannot_rewrite_saved_history() {
    crash_during_output(CrashCut::Canonical).await;
}

async fn crash_during_output(cut: CrashCut) {
    tokio::time::timeout(Duration::from_secs(90), async {
        let Some(provider) = ProviderEmulator::start("app_server_host_broadcast").await else {
            return;
        };
        let root = tempfile::tempdir().unwrap();
        let workspace = root.path().join("workspace");
        config(root.path(), &workspace, &provider);
        let probe = workspace.join("probe");
        std::fs::write(&probe, b"original Workspace").unwrap();
        let (session, thread, node) = create_host_session(root.path(), &workspace).await;
        let delivered = if cut == CrashCut::Canonical {
            let sessions = SessionController::open(&root.path().join("runtime")).unwrap();
            let access = sessions
                .acquire_session(&session, Some(&node))
                .await
                .unwrap();
            Some(super::super::app_server::seed_sealed_archive_image(&access))
        } else {
            None
        };

        let (_bins, binary) = super::super::app_server::isolated_server_pair();
        let scratch = tempfile::tempdir_in("/tmp").unwrap();
        std::fs::set_permissions(scratch.path(), std::fs::Permissions::from_mode(0o700)).unwrap();
        let witness_path = scratch.path().join("witness");
        let witness = UnixListener::bind(&witness_path).unwrap();
        stage_wrapper(&binary, &witness_path);
        let (start_old, old_started) = oneshot::channel();
        let (start_new, new_started) = oneshot::channel();
        let (saw_save, reached_cut) = oneshot::channel();
        let (probe_saved, saved_probe) = oneshot::channel::<ClientRequest>();
        let (offsets, progress) = watch::channel(0);
        let relay = tokio::spawn(async move {
            let (old, (data, server_data), (mut control, mut server_control)) =
                proxy_launch(&witness, scratch.path(), 1).await;
            start_old.send(old).ok().unwrap();
            let old_data =
                tokio::spawn(observe_save_cut(data, server_data, offsets, cut, saw_save));
            let old_control = tokio::spawn(async move {
                let _ = tokio::io::copy_bidirectional(&mut control, &mut server_control).await;
            });
            let (new, (mut data, mut server_data), (mut control, mut server_control)) =
                proxy_launch(&witness, scratch.path(), 2).await;
            let control = tokio::spawn(async move {
                tokio::io::copy_bidirectional(&mut control, &mut server_control).await
            });
            if cut == CrashCut::Canonical {
                let open = read::<MachineRequest>(&mut server_data).await.unwrap();
                let MachineRequest::OpenContext { context, .. } = &open else {
                    panic!("replacement opens a Session context");
                };
                write(&mut data, &open).await.unwrap();
                let opened = read::<ClientReply>(&mut data).await.unwrap();
                assert_eq!(opened, ClientReply::ContextOpened);
                write(&mut server_data, &opened).await.unwrap();
                // Observe the old locator in the replacement's empty output registry.
                let probe = MachineRequest::Session {
                    context: context.clone(),
                    request: saved_probe.await.unwrap(),
                };
                write(&mut data, &probe).await.unwrap();
                let reply = read::<ClientReply>(&mut data).await.unwrap();
                assert_eq!(
                    reply,
                    ClientReply::Error {
                        kind: rustx_execution_protocol::ReadError::NotFound,
                    }
                );
            }
            start_new.send(new).ok().unwrap();
            reject_save_replay(data, server_data).await;
            let _ = control.await.unwrap();
            old_data.await.unwrap();
            old_control.await.unwrap();
        });
        let mut command = server_command(root.path(), &binary);
        command
            .args([
                "--local-execution-session",
                session.as_str(),
                "--local-execution-workspace",
            ])
            .arg(&workspace);
        let (server, url, diagnostics) = launch(command).await;
        let old = old_started.await.unwrap();
        let mut peer = Peer::connect(&url).await;
        let target = peer.follow(thread.clone()).await;
        let MethodResult::TurnInputAccepted { turn_id, .. } = peer
            .rpc(Method::TurnStart {
                target,
                input_id: "host-publication-at-generation-cut".into(),
                content: vec![UserInputBlock::Text(TextBlock {
                    text: "shared host request".into(),
                })],
            })
            .await
        else {
            panic!("Host attempt acceptance");
        };
        tokio::select! {
            _ = provider.await_gate("host-call") => {}
            () = peer.settled(&turn_id) => panic!("the Attempt ended before the Host call"),
        }
        provider.release_gate("host-call").await;
        let ServerMessage::Request(request) = peer.callback().await else {
            panic!("Host callback");
        };
        let progress = (cut != CrashCut::Allocated).then_some(progress);
        let upload_started = Instant::now();
        let (bytes, host_requests, host_request_bytes) = upload_result(&mut peer, &request, progress).await;
        assert_eq!(bytes as u64, LENGTH);
        let held = reached_cut.await.unwrap();
        let key = match &held.receipt {
            SaveReply::Begun { key }
            | SaveReply::Chunked { key, .. }
            | SaveReply::Sealed { key, .. }
            | SaveReply::Published { key, .. } => key,
            reply => panic!("observed the actual save receipt: {reply:?}"),
        };
        assert_eq!(
            held.length,
            if cut == CrashCut::Allocated {
                0
            } else {
                LENGTH
            }
        );
        assert_eq!(key.owner.session, held.context.session);
        assert_eq!(key.owner.session.as_str(), session.as_str());
        assert_eq!(key.owner.generation, held.context.generation);
        assert_eq!(key.owner.instance, old.admission.instance);
        let captures = std::fs::read_dir(&old.scratch)
            .unwrap()
            .filter_map(|path| {
                let path = path.unwrap();
                path.file_name()
                    .to_string_lossy()
                    .starts_with(rustx_execution_protocol::output_name::DIRECTORY_PREFIX)
                    .then(|| path.path())
            })
            .collect::<Vec<_>>();
        let [capture] = captures.as_slice() else {
            panic!("one Client-owned output at {cut:?}: {captures:?}");
        };
        let [file] = std::fs::read_dir(capture)
            .unwrap()
            .collect::<Result<Vec<_>, _>>()
            .unwrap()
            .try_into()
            .unwrap();
        assert_eq!(file.metadata().unwrap().len(), held.length);
        if cut == CrashCut::Canonical {
            peer.settled(&turn_id).await;
            assert!(held.traffic.requests > 3);
            assert!(held.traffic.request_bytes > bytes);
            assert!(held.traffic.max_record_bytes <= MAX_RECORD_BYTES + size_of::<u32>());
            if std::env::var_os("RUSTX_HOST_SAVE_MEASUREMENT").is_some() {
                println!("HOST_SAVE_MEASUREMENT {}", json!({
                    "body_bytes": bytes,
                    "host_requests": host_requests,
                    "host_request_bytes": host_request_bytes,
                    "save_exchanges": held.traffic.requests,
                    "save_request_bytes": held.traffic.request_bytes,
                    "save_reply_bytes": held.traffic.reply_bytes,
                    "max_save_record_bytes": held.traffic.max_record_bytes,
                    "upload_through_settlement_ms": upload_started.elapsed().as_secs_f64() * 1000.0,
                }));
            }
            let SaveReply::Published { locator, key, .. } = &held.receipt else {
                panic!("expected the committed locator");
            };
            probe_saved
                .send(ClientRequest::ReadSavedOutputRange {
                    locator: locator.clone(),
                    conversation: key.owner.conversation.clone(),
                    offset: 0.into(),
                })
                .unwrap();
        }
        kill(old.pid, Signal::SIGKILL).unwrap();

        if cut != CrashCut::Canonical {
            peer.settled(&turn_id).await;
        }
        let runtime = root.path().join("runtime");
        let (replacement_session, new) = tokio::join!(
            admit_replacement_session(&mut peer, &runtime, &workspace),
            async { new_started.await.unwrap() },
        );
        assert_ne!(old.pid, new.pid);
        assert!(new.admission.generation.get() > old.admission.generation.get());
        assert_eq!(
            new.admission.server_incarnation,
            old.admission.server_incarnation
        );
        assert_ne!(new.admission.instance, old.admission.instance);
        assert!(
            !old.scratch.exists(),
            "the independent guardian removed exact old storage"
        );
        if let Some(late) = held.late_delivery {
            late.resume.send(()).unwrap();
            if let Err(error) = late.observed.await.unwrap() {
                assert!(
                    rustx_execution_protocol::transport::recoverable_lane_loss(&error),
                    "{error}"
                );
            }
        }
        assert_replacement_reads_workspace(&mut peer, &replacement_session, &probe).await;
        assert_eq!(
            provider.requests().await.len(),
            2,
            "one callback and one model continuation"
        );

        drop(peer);
        shutdown(server, diagnostics).await;
        relay.await.unwrap();
        let exported = if let Some((artifact, bytes)) = delivered {
            std::fs::rename(&workspace, root.path().join("retired-workspace")).unwrap();
            let (_bin, binary) = super::super::app_server::isolated_server_bin();
            let (cold, endpoint, diagnostics) = launch(server_command(root.path(), binary)).await;
            let mut peer = Peer::connect(&endpoint).await;
            let MethodResult::SessionArchive { download } = peer
                .rpc(Method::SessionExportPrepare {
                    session_id: session.clone(),
                })
                .await
            else {
                panic!("a standalone Server must export delivered bytes");
            };
            assert!(download.loopback_port.is_none());
            let mut url = reqwest::Url::parse(&endpoint).unwrap();
            url.set_scheme("http").unwrap();
            url.set_path(&download.path);
            let archive = reqwest::get(url)
                .await
                .unwrap()
                .error_for_status()
                .unwrap()
                .bytes()
                .await
                .unwrap();
            assert!(!workspace.exists());
            assert!(!old.scratch.exists());
            drop(peer);
            shutdown(cold, diagnostics).await;
            Some((artifact, bytes, archive))
        } else {
            None
        };
        let sessions = SessionController::open(&root.path().join("runtime")).unwrap();
        let access = sessions
            .acquire_session(&session, Some(&node))
            .await
            .unwrap();
        let store = SqliteConversationStore::open_existing(thread.clone(), &access.database_path).unwrap();
        let canonical = store.load_canonical().unwrap();
        let tools = canonical
            .iter()
            .filter_map(|message| match message {
                MessageBlock::Tool(tool) => Some(&tool.result),
                _ => None,
            })
            .collect::<Vec<_>>();
        let [result] = tools.as_slice() else {
            panic!("expected one canonical Host result");
        };
        assert_eq!(result.status, ToolExecutionStatus::Success);
        if cut == CrashCut::Canonical {
            assert!(matches!(
                result.managed_output.as_deref(),
                Some(ManagedOutputContinuation::Complete { .. })
            ));

            let (image, bytes, archive) = exported.expect("cold Session export");
            let [original] = result.artifacts.as_slice() else {
                panic!("expected one canonical Hosted result artifact");
            };
            assert_eq!(original.name.as_deref(), Some("hosted-result.json"));
            assert_eq!(original.mime_type.as_deref(), Some("application/json"));
            assert_ne!(original.artifact_id, image);
            let mut zip = zip::ZipArchive::new(std::io::Cursor::new(archive)).unwrap();
            assert_eq!(
                zip.file_names()
                    .filter(|name| name.starts_with("artifacts/"))
                    .count(),
                2
            );
            let path = format!("artifacts/{thread}/{image}/content");
            let mut stored = Vec::new();
            std::io::Read::read_to_end(&mut zip.by_name(&path).unwrap(), &mut stored).unwrap();
            assert_eq!(stored, bytes);
            let path = format!("artifacts/{thread}/{}/content", original.artifact_id);
            let response: HostToolResponse = serde_json::from_reader(zip.by_name(&path).unwrap()).unwrap();
            assert!(response.success);
            let [HostToolContent::Text { text }] = response.content_items.as_slice() else {
                panic!("expected exactly one uploaded text item");
            };
            assert!(text == &host_output(), "export must preserve the full uploaded text");
        } else {
            assert!(matches!(
                result.managed_output.as_deref(),
                Some(ManagedOutputContinuation::Unavailable { .. })
            ));
        }
        provider.finish().await;
    })
    .await
    .expect("real local Host output and Client replacement");
}
