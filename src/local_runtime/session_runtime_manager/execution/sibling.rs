//! Launches an owned Client over its reserved Unix endpoint.

use super::super::{RuntimeManagerError, error};
use super::{ExecutionListener, LocalExecutionEndpoint};
use rustx_execution_protocol::transport::LOCAL_HANDSHAKE_TIMEOUT;
use std::io;
use std::path::Path;
use std::process::{ExitStatus, Stdio};
use std::sync::Arc;
use tokio::process::{Child, Command};

pub(crate) async fn launch_sibling(
    endpoint: Arc<LocalExecutionEndpoint>,
    home: Option<&Path>,
) -> Result<SiblingClient, RuntimeManagerError> {
    #[cfg(test)]
    endpoint
        .reach_startup_hook("before_local_client_startup")
        .await;
    let startup = endpoint.begin_client_startup()?;
    let mut unconfirmed = None;
    let result = start_sibling(endpoint.clone(), home, &mut unconfirmed).await;
    startup.finish(unconfirmed);
    match result {
        Ok(child) => Ok(child),
        Err(failure) => match endpoint.settle().await {
            Ok(()) => Err(failure),
            Err(settlement) => Err(error(format!(
                "{failure}; local execution settlement is unconfirmed: {settlement}"
            ))),
        },
    }
}

pub(crate) struct SiblingClient {
    child: Child,
    #[cfg(target_os = "linux")]
    lease: Option<tokio::process::ChildStdin>,
    #[cfg(target_os = "linux")]
    reports: tokio::io::BufReader<tokio::process::ChildStdout>,
    #[cfg(target_os = "linux")]
    final_report: Vec<u8>,
    #[cfg(target_os = "linux")]
    exit: Option<ExitStatus>,
}

impl SiblingClient {
    pub(crate) async fn wait(&mut self) -> io::Result<ExitStatus> {
        #[cfg(target_os = "linux")]
        if let Some(status) = self.exit {
            return Ok(status);
        }
        let status = self.child.wait().await?;
        #[cfg(target_os = "linux")]
        if status.success() {
            use std::os::unix::process::ExitStatusExt as _;
            let mut report = supervisor_report(&mut self.reports, &mut self.final_report).await?;
            if matches!(report, SupervisorReport::Ready) {
                // Startup may have stopped waiting before consuming readiness.
                self.final_report.clear();
                report = supervisor_report(&mut self.reports, &mut self.final_report).await?;
            }
            let code = match report {
                SupervisorReport::Settled(code) => code,
                SupervisorReport::NotLaunched(_) => 1,
                SupervisorReport::Ready => return Err(invalid_supervisor_report()),
            };
            let status = ExitStatus::from_raw(i32::from(code) << 8);
            self.exit = Some(status);
            return Ok(status);
        }
        Ok(status)
    }

    pub(crate) async fn terminate(&mut self) -> io::Result<ExitStatus> {
        #[cfg(target_os = "linux")]
        drop(self.lease.take());
        #[cfg(not(target_os = "linux"))]
        if self.child.try_wait()?.is_none() {
            self.child.start_kill()?;
        }
        self.wait().await
    }
}

#[cfg(target_os = "linux")]
enum SupervisorReport<'a> {
    Ready,
    Settled(u8),
    NotLaunched(&'a str),
}

#[cfg(target_os = "linux")]
fn invalid_supervisor_report() -> io::Error {
    io::Error::new(
        io::ErrorKind::InvalidData,
        "invalid Client supervisor report",
    )
}

#[cfg(target_os = "linux")]
async fn supervisor_report<'a>(
    reader: &mut (impl tokio::io::AsyncBufRead + Unpin),
    bytes: &'a mut Vec<u8>,
) -> io::Result<SupervisorReport<'a>> {
    use tokio::io::{AsyncBufReadExt as _, AsyncReadExt as _};
    // Keep the line until its consumer advances past readiness. A final
    // report may arrive before readiness, and still needs the process wait.
    if !bytes.ends_with(b"\n") {
        let remaining = 512u64.saturating_sub(bytes.len() as u64);
        reader.take(remaining).read_until(b'\n', bytes).await?;
    }
    let line = std::str::from_utf8(bytes)
        .ok()
        .and_then(|line| line.strip_suffix('\n'))
        .ok_or_else(invalid_supervisor_report)?;
    if let Some(sender) = line.strip_prefix("ready ") {
        return sender
            .parse::<u32>()
            .ok()
            .filter(|sender| *sender > 0)
            .map(|_| SupervisorReport::Ready)
            .ok_or_else(invalid_supervisor_report);
    }
    if let Some(code) = line.strip_prefix("settled ") {
        return code
            .parse()
            .map(SupervisorReport::Settled)
            .map_err(|_| invalid_supervisor_report());
    }
    line.strip_prefix("not-launched ")
        .filter(|failure| !failure.is_empty())
        .map(SupervisorReport::NotLaunched)
        .ok_or_else(invalid_supervisor_report)
}

fn client_arguments(command: &mut Command, endpoint: &LocalExecutionEndpoint, home: Option<&Path>) {
    command
        .arg("--binding-file")
        .arg(endpoint.bootstrap_path())
        .current_dir("/")
        .env_clear();
    // Local deployment contributes its trusted runtime discovery paths.
    // The Session and model cannot add process environment entries here.
    for key in ["HOME", "PATH", "XDG_DATA_HOME"] {
        if let Some(value) = std::env::var_os(key) {
            command.env(key, value);
        }
    }
    if let Some(home) = home {
        command.env("HOME", home);
    }
}

#[cfg(all(target_os = "linux", feature = "test-support"))]
fn delay_local_domain_authority_sync_for_test() {
    let Some(delay_ms) = std::env::var("RUSTX_TEST_LOCAL_DOMAIN_AUTHORITY_SYNC_DELAY_MS")
        .ok()
        .and_then(|value| value.parse::<u64>().ok())
    else {
        return;
    };
    std::thread::sleep(std::time::Duration::from_millis(delay_ms));
}

#[cfg(target_os = "linux")]
fn spawn(
    sibling: &Path,
    endpoint: &LocalExecutionEndpoint,
    home: Option<&Path>,
) -> io::Result<(SiblingClient, rustx_execution_server::LocalDomainGrant)> {
    let guardian = rustx_process_supervisor::invocation::companion_binary("interactive-supervisor");
    #[cfg(feature = "test-support")]
    delay_local_domain_authority_sync_for_test();
    let grant = endpoint.arm_local_domain()?;
    let mut command = Command::new(guardian);
    command
        .arg("client-domain")
        .arg(grant.receipt())
        .arg(sibling);
    client_arguments(&mut command, endpoint, home);
    let mut child = command
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::inherit())
        .spawn()?;
    let lease = child.stdin.take().expect("piped domain lease");
    let stdout = child.stdout.take().expect("piped domain reports");
    // The lease stays outside Child so polling wait during authentication
    // cannot close it. It is the only long-lived Server-owned writer.
    Ok((
        SiblingClient {
            child,
            lease: Some(lease),
            reports: tokio::io::BufReader::new(stdout),
            final_report: Vec::new(),
            exit: None,
        },
        grant,
    ))
}

#[cfg(target_os = "linux")]
async fn start_supervisor(
    endpoint: &LocalExecutionEndpoint,
    child: &mut SiblingClient,
    grant: &rustx_execution_server::LocalDomainGrant,
) -> Result<(), RuntimeManagerError> {
    use tokio::io::AsyncWriteExt as _;
    child
        .lease
        .as_mut()
        .expect("local startup lease")
        .write_all(grant.token())
        .await
        .map_err(error)?;
    match supervisor_report(&mut child.reports, &mut child.final_report)
        .await
        .map_err(error)?
    {
        SupervisorReport::Ready => child.final_report.clear(),
        SupervisorReport::Settled(code) => {
            return Err(error(format!(
                "Client supervisor settled before launch (exit {code})"
            )));
        }
        SupervisorReport::NotLaunched(failure) => {
            return Err(error(format!("Client namespace setup failed: {failure}")));
        }
    }
    #[cfg(test)]
    endpoint
        .reach_startup_hook("after_local_supervisor_ready")
        .await;
    // The startup owner prevents settlement from removing the domain proof
    // before the supervisor has reaped, even if retirement wins here.
    if !endpoint.dispatch_open() {
        return Err(RuntimeManagerError::LoadingCancelled);
    }
    child
        .lease
        .as_mut()
        .expect("local startup lease")
        .write_all(b"G")
        .await
        .map_err(error)
}

#[cfg(not(target_os = "linux"))]
fn spawn(
    sibling: &Path,
    endpoint: &LocalExecutionEndpoint,
    home: Option<&Path>,
) -> io::Result<SiblingClient> {
    let mut command = Command::new(sibling);
    client_arguments(&mut command, endpoint, home);
    let child = command
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .kill_on_drop(true)
        .spawn()?;
    Ok(SiblingClient { child })
}

async fn start_sibling(
    endpoint: Arc<LocalExecutionEndpoint>,
    home: Option<&Path>,
    unconfirmed: &mut Option<Arc<io::Error>>,
) -> Result<SiblingClient, RuntimeManagerError> {
    // Trusted resolution only: the executable shipped beside this Server.
    let sibling = rustx_process_supervisor::invocation::companion_binary("rustx-execution-client");
    if !sibling.is_file() {
        return Err(error(
            "local execution: client executable is absent beside the server",
        ));
    }
    let ExecutionListener::Unix(std_listener) = endpoint.listener() else {
        return Err(error(
            "local execution: the Session's endpoint is not a Unix listener",
        ));
    };
    let std_listener = std_listener
        .try_clone()
        .map_err(|failure| error(format!("local execution: {failure}")))?;
    std_listener
        .set_nonblocking(true)
        .map_err(|failure| error(format!("local execution: {failure}")))?;
    let listener = tokio::net::UnixListener::from_std(std_listener)
        .map_err(|failure| error(format!("local execution: {failure}")))?;
    #[cfg(target_os = "linux")]
    let (mut child, grant) = spawn(&sibling, &endpoint, home)
        .map_err(|failure| error(format!("local execution: client spawn failed: {failure}")))?;
    #[cfg(not(target_os = "linux"))]
    let mut child = spawn(&sibling, &endpoint, home)
        .map_err(|failure| error(format!("local execution: client spawn failed: {failure}")))?;
    // Launch publishes and syncs the durable domain authority before spawning
    // the supervisor. Budget namespace setup and both lanes from process spawn.
    let deadline = std::time::Instant::now() + LOCAL_HANDSHAKE_TIMEOUT;
    #[cfg(target_os = "linux")]
    {
        let setup = tokio::time::timeout_at(
            tokio::time::Instant::from_std(deadline),
            start_supervisor(&endpoint, &mut child, &grant),
        )
        .await
        .unwrap_or_else(|_| {
            Err(error(
                "local execution: Client supervisor did not report setup",
            ))
        });
        if let Err(failure) = setup {
            return Err(reap_failed(&mut child, failure, unconfirmed).await);
        }
    }
    if let Err(failure) = authenticate_sibling(&endpoint, &listener, &mut child, deadline).await {
        return Err(reap_failed(&mut child, failure, unconfirmed).await);
    }
    let stop = endpoint.accept_stop.clone();
    let binding = Arc::downgrade(&endpoint);
    tokio::spawn(async move {
        loop {
            let accepted = tokio::select! {
                biased;
                () = stop.cancelled() => break,
                accepted = listener.accept() => accepted,
            };
            let Ok((stream, _)) = accepted else { break };
            let Some(endpoint) = binding.upgrade() else {
                break;
            };
            let deadline = std::time::Instant::now() + LOCAL_HANDSHAKE_TIMEOUT;
            let _ = admit(endpoint, stream, deadline).await;
        }
    });
    Ok(child)
}

async fn authenticate_sibling(
    endpoint: &Arc<LocalExecutionEndpoint>,
    listener: &tokio::net::UnixListener,
    child: &mut SiblingClient,
    deadline: std::time::Instant,
) -> Result<(), RuntimeManagerError> {
    loop {
        if !endpoint.dispatch_open() {
            return Err(RuntimeManagerError::LoadingCancelled);
        }
        let accept =
            tokio::time::timeout_at(tokio::time::Instant::from_std(deadline), listener.accept());
        let stream = tokio::select! {
            status = child.wait() => Err(format!(
                "local execution: client exited before admission ({status:?})"
            )),
            accepted = accept => match accepted {
                Ok(Ok((stream, _))) => Ok(stream),
                Ok(Err(error)) => Err(format!("local execution: client accept failed: {error}")),
                Err(_) => Err("local execution: client did not connect within the handshake deadline".into()),
            }
        }.map_err(|failure| handshake_failure(endpoint, failure))?;
        match admit(endpoint.clone(), stream, deadline).await {
            Ok(crate::local_runtime::session_runtime_manager::EndpointAdmission::Live) => {
                return Ok(());
            }
            // The data half is held while control pairs inside the same budget.
            Ok(crate::local_runtime::session_runtime_manager::EndpointAdmission::Pending) => {}
            Ok(crate::local_runtime::session_runtime_manager::EndpointAdmission::Rejected(
                reject,
            )) => {
                return Err(handshake_failure(
                    endpoint,
                    format!("local execution: admission rejected: {reject}"),
                ));
            }
            Err(failure) => return Err(handshake_failure(endpoint, failure)),
        }
    }
}

/// Runs the blocking authenticated admission off the reactor under the
/// caller-armed absolute deadline. The same deadline bounds the join, so
/// a saturated blocking pool cannot delay admission indefinitely; the
/// in-flight handshake then fails its own armed deadline.
async fn admit(
    endpoint: Arc<LocalExecutionEndpoint>,
    stream: tokio::net::UnixStream,
    deadline: std::time::Instant,
) -> Result<crate::local_runtime::session_runtime_manager::EndpointAdmission, String> {
    let outcome = tokio::time::timeout_at(
        tokio::time::Instant::from_std(deadline),
        tokio::task::spawn_blocking(move || {
            endpoint.admit_local_stream_deadline(stream.into_std()?, deadline)
        }),
    )
    .await;
    match outcome {
        Ok(Ok(Ok(admission))) => Ok(admission),
        Ok(Ok(Err(error))) => Err(format!("local execution: admission failed: {error}")),
        Ok(Err(error)) => Err(format!("local execution: admission task failed: {error}")),
        Err(_) => Err("local execution: admission exceeded the handshake deadline".into()),
    }
}

/// Classify the handshake before its cleanup changes endpoint state.
fn handshake_failure(endpoint: &LocalExecutionEndpoint, failure: String) -> RuntimeManagerError {
    if endpoint.dispatch_open() {
        error(failure)
    } else {
        RuntimeManagerError::LoadingCancelled
    }
}

/// Release the exact owned Client after a failed admission. On Linux the
/// independent helper retains reap ownership even if this deadline expires.
async fn reap_failed(
    child: &mut SiblingClient,
    cause: RuntimeManagerError,
    unconfirmed: &mut Option<Arc<io::Error>>,
) -> RuntimeManagerError {
    let failure = match tokio::time::timeout(LOCAL_HANDSHAKE_TIMEOUT, child.terminate()).await {
        #[cfg(target_os = "linux")]
        Ok(Ok(status)) if child.exit.is_none() => {
            format!("local Client supervisor exited without settlement ({status})")
        }
        Ok(Ok(_)) => return cause,
        Ok(Err(failure)) => format!("local Client reap failed: {failure}"),
        Err(_) => "local Client reap timed out".into(),
    };
    *unconfirmed = Some(Arc::new(io::Error::other(failure.clone())));
    error(format!("{cause}; {failure}"))
}
