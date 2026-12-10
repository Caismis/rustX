//! Explicit workspace selection after machine Client admission.

use std::os::unix::fs::DirBuilderExt;
use std::path::Path;
use std::sync::Arc;

use rustx_execution_protocol::is_normalized_absolute_path;
use rustx_execution_protocol::transport::LOCAL_HANDSHAKE_TIMEOUT;

use tokio_util::sync::CancellationToken;

use crate::local_runtime::session::SessionId;
use crate::local_runtime::session_runtime_manager::{
    EndpointAdmission, ExecutionListener, LocalExecutionEndpoint, SessionRuntimeManager,
};

pub(super) struct InitialWorkspace {
    path: std::path::PathBuf,
    session: Option<SessionId>,
}

impl InitialWorkspace {
    pub(super) async fn resolve(
        manager: &SessionRuntimeManager,
        id: Option<&str>,
        workspace: Option<&Path>,
    ) -> Result<Option<Self>, String> {
        let session = id
            .map(SessionId::parse)
            .transpose()
            .map_err(|error| format!("execution: {error}"))?;
        let path = if let Some(session) = &session {
            let recorded = manager
                .execution_session_workspace(session)
                .await
                .map_err(|error| format!("execution: {error}"))?;
            if workspace.is_some_and(|workspace| workspace != recorded) {
                return Err("execution: Workspace does not match the Session's Workspace".into());
            }
            recorded
        } else if let Some(path) = workspace {
            path.to_path_buf()
        } else {
            return Ok(None);
        };
        if !is_normalized_absolute_path(&path) {
            return Err("execution: workspace must be a normalized absolute path".into());
        }
        Ok(Some(Self { path, session }))
    }

    pub(super) async fn open(self, manager: &SessionRuntimeManager) -> Result<(), String> {
        let row = manager
            .register_workspace(self.path, None, CancellationToken::new())
            .await
            .map_err(|error| format!("execution: {error}"))?;
        if let Some(session) = self.session {
            manager
                .open_initial_workspace_session(session, row)
                .await
                .map_err(|error| format!("execution: {error}"))?;
        } else {
            let session = manager
                .create_thread(
                    crate::local_runtime::session::SessionPersistentState::from_input(
                        &crate::local_runtime::SessionConfigInput::new(row.path),
                    ),
                    Vec::new(),
                )
                .await
                .map_err(|error| format!("execution: {error}"))?
                .session
                .id;
            eprintln!("rustx app-server enrolled execution Session {session}");
        }
        Ok(())
    }
}

/// Publish the private remote machine bundle and accept data/control lanes.
#[allow(clippy::too_many_arguments)] // one remote reservation's fixed flag set
pub(super) async fn launch_remote(
    manager: &SessionRuntimeManager,
    initial: Option<InitialWorkspace>,
    listen: std::net::SocketAddr,
    advertise: std::net::IpAddr,
    bootstrap: std::path::PathBuf,
    public_url: Option<String>,
    settlement_grant: Option<std::path::PathBuf>,
    stop: CancellationToken,
) -> Result<tokio::task::JoinHandle<()>, String> {
    // The operator-facing bundle directory is created owner-only when it
    // does not exist; an existing one must already be private — the
    // server's own require_private_child enforces the exact check again
    // at publication.
    if let Some(parent) = bootstrap.parent() {
        match std::fs::metadata(parent) {
            Ok(metadata) if metadata.is_dir() => {}
            Ok(_) => {
                return Err("execution: bootstrap parent is not a directory".into());
            }
            Err(_) => {
                std::fs::DirBuilder::new()
                    .recursive(true)
                    .mode(0o700)
                    .create(parent)
                    .map_err(|error| format!("execution: bootstrap directory: {error}"))?;
            }
        }
    }
    let endpoint = manager
        .reserve_remote_workspace_machine(listen, advertise, bootstrap, public_url)
        .await
        .map_err(|error| format!("execution: {error}"))?;
    if let Some(path) = settlement_grant {
        let owner = endpoint.clone();
        let published =
            tokio::task::spawn_blocking(move || owner.publish_external_settlement_grant(&path))
                .await
                .map_err(std::io::Error::other)
                .and_then(std::convert::identity);
        if let Err(error) = published {
            let settled = endpoint.settle().await;
            return match settled {
                Ok(()) => Err(format!(
                    "execution: settlement grant publication failed: {error}"
                )),
                Err(settlement) => Err(format!(
                    "execution: settlement grant publication failed: {error}; {settlement}"
                )),
            };
        }
    }
    manager.use_remote_workspace_machine(endpoint.clone())?;
    let ExecutionListener::WebSocket(std_listener) = endpoint.listener() else {
        return Err("execution: the machine endpoint is not a WebSocket listener".into());
    };
    let std_listener = std_listener
        .try_clone()
        .map_err(|error| format!("execution: {error}"))?;
    std_listener
        .set_nonblocking(true)
        .map_err(|error| format!("execution: {error}"))?;
    let listener = tokio::net::TcpListener::from_std(std_listener)
        .map_err(|error| format!("execution: {error}"))?;
    let connected = Arc::new(tokio::sync::Notify::new());
    let accept = accept_remote(endpoint, listener, stop.clone(), connected.clone());
    let manager = manager.clone();
    Ok(tokio::spawn(async move {
        let initial = async {
            if let Some(initial) = initial {
                tokio::select! {
                    () = stop.cancelled() => {},
                    () = connected.notified() => {
                        if let Err(error) = initial.open(&manager).await {
                            eprintln!("rustx app-server: initial Workspace unavailable ({error})");
                        }
                    }
                }
            }
        };
        tokio::join!(accept, initial);
    }))
}

/// The accept loop: keeps accepting after a failed or invalid handshake
/// until drain. An authenticated same-instance recovery still
/// enters through this listener. In-flight upgrades are
/// bounded by the permit budget and each runs off the reactor on the
/// blocking pool, never under a global lock; a job accepted but not yet
/// running sees `stop` before it can admit after drain.
async fn accept_remote(
    endpoint: Arc<LocalExecutionEndpoint>,
    listener: tokio::net::TcpListener,
    stop: CancellationToken,
    connected: Arc<tokio::sync::Notify>,
) {
    // A handful of concurrent upgrades is plenty for a real Client and
    // bounds a flood of half-open handshakes.
    const MAX_IN_FLIGHT: u32 = 4;
    let in_flight = Arc::new(tokio::sync::Semaphore::new(MAX_IN_FLIGHT as usize));
    loop {
        tokio::select! {
            () = stop.cancelled() => break,
            accepted = listener.accept() => {
                // A persistent accept failure must not spin the
                // reactor: bounded backoff, then accept again.
                let Ok((stream, _)) = accepted else {
                    tokio::time::sleep(std::time::Duration::from_millis(50)).await;
                    continue;
                };
                // The handshake deadline is armed at accept time — a peer
                // queued behind a full worker pool still gets only the
                // budget measured from when its upgrade arrived.
                let deadline = std::time::Instant::now() + LOCAL_HANDSHAKE_TIMEOUT;
                let Ok(permit) = in_flight.clone().try_acquire_owned() else {
                    continue;
                };
                let endpoint = endpoint.clone();
                let stopping = stop.clone();
                let connected = connected.clone();
                tokio::task::spawn_blocking(move || {
                    let _permit = permit;
                    // Accepted before drain but still queued: a drain that
                    // won the race must not be followed by an admission.
                    if stopping.is_cancelled() {
                        return;
                    }
                    let Ok(stream) = stream.into_std() else { return };
                    if matches!(endpoint.admit_websocket_stream_deadline(stream, deadline), Ok(EndpointAdmission::Live)) {
                        connected.notify_one();
                    }
                });
            }
        }
    }
    // Bounded settlement: wait for every in-flight worker to finish its
    // handshake — each already carries its own accept-time deadline —
    // but never longer than that budget plus the loop margin.
    let _ = tokio::time::timeout(
        LOCAL_HANDSHAKE_TIMEOUT + std::time::Duration::from_secs(1),
        in_flight.acquire_many(MAX_IN_FLIGHT),
    )
    .await;
}
