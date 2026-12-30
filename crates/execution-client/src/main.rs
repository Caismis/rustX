//! Physical Execution Client. One authenticated pair receives machine operations
//! and hosts independent execution contexts for the Server's Sessions.
//!
//! The credential is read from an owner-only bootstrap file. Unix endpoints
//! verify the peer owner and WSS endpoints validate their TLS identity before
//! credentials are sent. Record payloads never appear in diagnostics.

use base64::Engine as _;
use rustx_execution_protocol::machine::{ContextId, MachineAdmission, MachinePaths};
use std::collections::BTreeSet;
use std::ffi::OsStr;
use std::io::{self, Read};
use std::os::unix::ffi::OsStrExt;
use std::os::unix::fs::MetadataExt;
use std::os::unix::net::UnixStream;
use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::sync::atomic::{AtomicU8, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant};
use std::{env, fs};

use rustx_confined_fs::PackageDirectory;
use rustx_execution_protocol::transport::{
    LOCAL_HANDSHAKE_TIMEOUT, encode_record, read_record, recoverable_lane_loss,
};
use rustx_execution_protocol::{
    Bootstrap, BootstrapEndpoint, Capability, ClientReply, ClientRequest, ControlHello,
    ControlHelloReply, ControlPoll, ControlReply, ControlRequest, ControlTurn, DataHelloReply,
    DecimalU64, EntryKind, EntryStamp, FileStamp, Hello, LineEnd, MAX_DIRECTORY_PAGE_ENTRIES,
    MAX_DOCUMENT_LOGICAL_BYTES, MAX_DOCUMENT_SOURCE_BYTES, MAX_RAW_CHUNK_BYTES, MAX_TEXT_BYTES,
    MAX_TEXT_LINES, PROTOCOL_VERSION, PageEntry, PairingNonce, PeerHello, ReadError, Reject,
    is_normalized_absolute_path,
    transport::{CONTROL_FRAME_TIMEOUT, CONTROL_POLL_INTERVAL},
};
use rustx_execution_transport::{ExecutionUrl, RecordChannel};

mod bash_capture;
mod browse;
mod changes;
mod machine;
mod managed_python;
mod mcp;
mod mcp_environment;
mod mutation;
mod office_preview;
mod plugin_packages;
mod plugin_sources;
mod process;
mod read;
use read::read_lines;
mod saves;
mod search;
mod skill_transfer;
mod skill_worker;
mod skills;
mod terminal;
mod tree;
mod watch;
mod workspace;

const CLIENT_TEARDOWN_BUDGET: Duration = Duration::from_secs(4);

const _: () = {
    assert!(
        rustx_document_reader::MAX_DOCUMENT_SOURCE_BYTES == MAX_DOCUMENT_SOURCE_BYTES,
        "document source bound must equal the wire policy"
    );
    assert!(
        rustx_document_reader::MAX_PROJECTED_DOCUMENT_BYTES as u64 == MAX_DOCUMENT_LOGICAL_BYTES,
        "document projection bound must equal the wire policy"
    );
};

static STARTUP_PATHS: OnceLock<MachinePaths> = OnceLock::new();

pub(crate) fn client_home_directory() -> Option<PathBuf> {
    if let Some(paths) = STARTUP_PATHS.get() {
        return Some(paths.home.clone());
    }
    env::var_os("HOME")
        .map(PathBuf::from)
        .filter(|home| is_normalized_absolute_path(home))
        .or_else(|| {
            nix::unistd::User::from_uid(nix::unistd::geteuid())
                .ok()
                .flatten()
                .map(|user| user.dir)
        })
        .filter(|home| is_normalized_absolute_path(home))
}

fn resolve_user_root(home: &Path) -> io::Result<PathBuf> {
    let configured = home.join("rustx");
    for prefix in configured.ancestors() {
        match fs::symlink_metadata(prefix) {
            Ok(_) => {
                let mut physical = prefix.canonicalize()?;
                if !physical.is_dir() {
                    return Err(io::ErrorKind::NotADirectory.into());
                }
                physical.extend(
                    configured
                        .strip_prefix(prefix)
                        .map_err(io::Error::other)?
                        .iter(),
                );
                return Ok(physical);
            }
            Err(error) if error.kind() == io::ErrorKind::NotFound => (),
            Err(error) => return Err(error),
        }
    }
    Err(io::ErrorKind::NotFound.into())
}

pub(crate) fn client_user_root() -> Option<PathBuf> {
    if let Some(paths) = STARTUP_PATHS.get() {
        return Some(paths.user_root.clone());
    }
    client_home_directory()
        .and_then(|home| resolve_user_root(&home).ok())
        .filter(|root| is_normalized_absolute_path(root))
}

fn main() -> ExitCode {
    const USAGE: &str = "usage: rustx-client --binding-file PATH [--tls-ca-file PATH] [--mcp-env SERVICE ORIGIN NAME]...";
    let mut args = env::args_os();
    let _program = args.next();
    let usage = || {
        eprintln!("{USAGE}");
        ExitCode::from(2)
    };
    let Some(binding_flag) = args.next() else {
        return usage();
    };
    if binding_flag == "--help" && args.len() == 0 {
        println!("{USAGE}\nConnect to the Server using its private binding file.");
        return ExitCode::SUCCESS;
    }
    if binding_flag == "--version" && args.len() == 0 {
        println!(
            "rustX Client {} (Execution Protocol v{PROTOCOL_VERSION})",
            env!("CARGO_PKG_VERSION")
        );
        return ExitCode::SUCCESS;
    }
    let Some(binding_path) = args.next() else {
        return usage();
    };
    if binding_flag != OsStr::new("--binding-file") {
        return usage();
    }
    let mut ca_file = None;
    let mut grants = mcp_environment::Grants::default();
    while let Some(flag) = args.next() {
        if flag == OsStr::new("--tls-ca-file") && ca_file.is_none() {
            let Some(path) = args.next() else {
                return usage();
            };
            ca_file = Some(PathBuf::from(path));
        } else if flag == OsStr::new("--mcp-env") {
            let (Some(service), Some(origin), Some(name)) = (args.next(), args.next(), args.next())
            else {
                return usage();
            };
            let (Ok(service), Ok(origin), Ok(name)) = (
                service.into_string(),
                origin.into_string(),
                name.into_string(),
            ) else {
                return usage();
            };
            if !grants.insert(service, origin, name) {
                return usage();
            }
        } else {
            return usage();
        }
    }
    match run(&PathBuf::from(binding_path), ca_file.as_deref(), grants) {
        Ok(()) => ExitCode::SUCCESS,
        Err(message) => {
            eprintln!("rustx-execution-client: {message}");
            ExitCode::from(1)
        }
    }
}

#[allow(
    clippy::too_many_lines,
    reason = "validates bootstrap and binds one Execution Client"
)]
fn run(
    binding_file: &Path,
    ca_file: Option<&Path>,
    grants: mcp_environment::Grants,
) -> Result<(), String> {
    #[derive(serde::Deserialize)]
    struct Version {
        version: u16,
    }

    let binding_parent = require_private_parent(binding_file)?;
    let mut file = open_private_file(&binding_parent, file_name(binding_file)?)?;
    let wire: Box<serde_json::value::RawValue> = read_record(&mut file).map_err(|_| invalid())?;
    let version: Version = serde_json::from_str(wire.get()).map_err(|_| invalid())?;
    if version.version != PROTOCOL_VERSION {
        return Err(String::from("unsupported protocol version"));
    }
    let bootstrap: Bootstrap = serde_json::from_str(wire.get()).map_err(|_| invalid())?;
    match file.read(&mut [0u8; 1]) {
        Ok(0) => {}
        _ => return Err(invalid()),
    }
    // The endpoint is validated before any connect or credential
    // transmission: the Unix socket gets the same owner-only path checks
    // as before, and the WebSocket URL must satisfy the strict numeric-IP
    // TLS policy. A directly provisioned identity is the only trust
    // anchor for the pinned listener.
    let endpoint = match &bootstrap.endpoint {
        BootstrapEndpoint::Unix { socket_path } => {
            if ca_file.is_some() {
                return Err(String::from("untrusted endpoint"));
            }
            let socket_parent = require_private_parent(socket_path)?;
            require_socket(&socket_parent, file_name(socket_path)?)?;
            let reactor = tokio::runtime::Builder::new_current_thread()
                .enable_io()
                .enable_time()
                .build()
                .map_err(|error| handshake_error(&error))?;
            Endpoint::Unix {
                path: socket_path.clone(),
                reactor,
            }
        }
        BootstrapEndpoint::WebSocket {
            url,
            certificate_der,
        } => {
            let validated =
                ExecutionUrl::validate(url).map_err(|_| String::from("untrusted endpoint"))?;
            if !validated.is_secure() {
                return Err(String::from("untrusted endpoint"));
            }
            let certificate = certificate_der
                .as_ref()
                .map(|encoded| {
                    if encoded.len() > 4096 || ca_file.is_some() {
                        return Err(String::from("untrusted endpoint"));
                    }
                    base64::engine::general_purpose::STANDARD
                        .decode(encoded)
                        .map_err(|_| String::from("untrusted endpoint"))
                })
                .transpose()?;
            Endpoint::WebSocket(validated, certificate)
        }
    };

    let home = client_home_directory().ok_or("Client HOME unavailable")?;
    let paths = MachinePaths {
        cwd: env::current_dir().map_err(|error| handshake_error(&error))?,
        user_root: resolve_user_root(&home).map_err(|_| "Client User directory unavailable")?,
        home,
        roots: vec![PathBuf::from("/")],
    };
    let _ = STARTUP_PATHS.set(paths.clone());
    let mut hello = Hello {
        version: PROTOCOL_VERSION,
        environment: bootstrap.environment,
        instance: bootstrap.instance,
        generation: bootstrap.generation,
        paths,
        capabilities: BTreeSet::from([
            Capability::Connection,
            Capability::BrowseDirectories,
            Capability::ReadRange,
            Capability::ReadOfficePreviewRange,
            Capability::DirectoryMetadata,
            Capability::TreeMutations,
            Capability::FileWatches,
            Capability::WorkspaceChanges,
            Capability::WorkspacePython,
            Capability::ConditionalWrite,
            Capability::ConditionalEdit,
            Capability::ReadLines,
            Capability::DocumentPages,
            Capability::BoundedSearch,
            Capability::Process,
            Capability::AgentBash,
            Capability::ManagedOutput,
            Capability::StdioMcp,
            Capability::ManagedPython,
            Capability::UserSkills,
            Capability::PluginPackages,
        ]),
        credential: bootstrap.credential,
    };
    let pair = pair_endpoint(
        &endpoint,
        &hello,
        Instant::now() + LOCAL_HANDSHAKE_TIMEOUT,
        ca_file,
    )
    .map_err(PairFailure::diagnostic)?;
    hello.credential = hello.credential.recovery_credential(&pair.challenge);
    let reconnect = |deadline| pair_endpoint(&endpoint, &hello, deadline, ca_file);
    if pair.admission.server_incarnation != bootstrap.server_incarnation {
        return Err(String::from("untrusted Server incarnation"));
    }
    serve_machine(pair, hello.paths.clone(), reconnect, grants)
}

struct Pair {
    data: RecordChannel,
    control: RecordChannel,
    challenge: PairingNonce,
    admission: MachineAdmission,
}

#[derive(Debug)]
enum PairFailure {
    Transport(io::Error),
    Refused(Reject),
    Authentication(String),
}

impl PairFailure {
    fn diagnostic(self) -> String {
        match self {
            Self::Transport(error) => handshake_error(&error),
            Self::Refused(reject) => format!("rejected: {reject}"),
            Self::Authentication(reason) => reason,
        }
    }

    fn retryable(&self) -> bool {
        match self {
            Self::Transport(error) => {
                recoverable_lane_loss(error)
                    || matches!(
                        error.kind(),
                        io::ErrorKind::ConnectionRefused | io::ErrorKind::NotFound
                    )
            }
            Self::Refused(Reject::AlreadyConnected) => true,
            _ => false,
        }
    }
}

impl From<io::Error> for PairFailure {
    fn from(error: io::Error) -> Self {
        Self::Transport(error)
    }
}

fn pair_endpoint(
    endpoint: &Endpoint,
    hello: &Hello,
    deadline: Instant,
    ca_file: Option<&Path>,
) -> Result<Pair, PairFailure> {
    let mut data = connect_endpoint(endpoint, deadline, ca_file)?;
    let encoded = encode_record(&PeerHello::Data(hello.clone()))?;
    data.send(&encoded, Some(deadline))?;
    let reply: DataHelloReply = data.receive(Some(deadline))?;
    let success = reply.map_err(PairFailure::Refused)?;
    verify_admission(hello, &success.admission).map_err(PairFailure::Authentication)?;
    let control = pair_control(endpoint, deadline, hello, &success, ca_file)?;
    Ok(Pair {
        data,
        control,
        challenge: success.challenge,
        admission: success.admission,
    })
}

fn recover_pair(
    reconnect: &impl Fn(Instant) -> Result<Pair, PairFailure>,
    admission: &MachineAdmission,
    cutoff: Instant,
) -> Result<Option<Pair>, String> {
    let mut pause = Duration::from_millis(100);
    loop {
        let now = Instant::now();
        if now >= cutoff {
            return Err(String::from("same-instance recovery expired"));
        }
        match reconnect(cutoff.min(now + LOCAL_HANDSHAKE_TIMEOUT)) {
            Ok(pair) if pair.admission == *admission => return Ok(Some(pair)),
            Ok(_) => {
                return Err(String::from(
                    "same-instance recovery changed binding identity",
                ));
            }
            Err(error) if error.retryable() => {
                std::thread::sleep(pause.min(cutoff.saturating_duration_since(Instant::now())));
                pause = (pause * 2).min(Duration::from_secs(1));
            }
            Err(PairFailure::Refused(Reject::Revoked)) => return Ok(None),
            Err(error) => return Err(error.diagnostic()),
        }
    }
}

fn serve_machine(
    pair: Pair,
    paths: MachinePaths,
    reconnect: impl Fn(Instant) -> Result<Pair, PairFailure>,
    grants: mcp_environment::Grants,
) -> Result<(), String> {
    let skills = skills::UserSkills::from_environment();
    let plugin_access = skills.plugin_access();
    let machine = machine::Machine::new(
        pair.admission.clone(),
        paths,
        grants,
        Arc::new(Mutex::new(skills)),
        plugin_access,
    );
    serve_machine_with_cleanup(
        pair,
        machine,
        reconnect,
        &Arc::new(ClientRevocation::default()),
        rustx_execution_protocol::DETACHED_CLIENT_RETENTION,
        rustx_execution_client::workspace_python::cleanup_process_scratch,
    )
}

#[allow(clippy::too_many_lines)]
fn serve_machine_with_cleanup(
    mut pair: Pair,
    mut machine: machine::Machine,
    reconnect: impl Fn(Instant) -> Result<Pair, PairFailure>,
    revocation: &Arc<ClientRevocation>,
    recovery_retention: Duration,
    cleanup_scratch: impl FnOnce() -> io::Result<()>,
) -> Result<(), String> {
    let admission = pair.admission.clone();
    let skills = machine.skills.clone();
    let mut recovery_cutoff = None;
    let mut exit_cutoff = None;
    let mut failed_reset = None;
    let result = std::thread::scope(|scope| {
        let (stop, retired) = std::sync::mpsc::channel();
        let contexts = machine.controls.clone();
        std::thread::Builder::new()
            .name("execution-save-cleanup".to_owned())
            .spawn_scoped(scope, move || contexts.maintain(&retired))
            .map_err(|error| handshake_error(&error))?;
        let result = loop {
            let arbitration = Arc::new(mutation::Arbitration::new());
            machine.config_watches.attach_wake(&arbitration);
            let skill_lane: Arc<skill_worker::Lane> = Arc::default();
            let shutdown = pair
                .data
                .shutdown_handle()
                .map_err(|error| handshake_error(&error))?;
            let control = client_control_worker(
                pair.control,
                arbitration.clone(),
                shutdown,
                machine.controls.clone(),
                machine.config_watches.clone(),
                skill_lane.clone(),
                skills.clone(),
                revocation.clone(),
            );
            let outcome = machine.serve(&mut pair.data, &arbitration, &skill_lane, revocation);
            let cutoff = skill_lane.disconnect(&arbitration) + recovery_retention;
            let control_end = control.stop();
            machine.config_watches.detach_wake();
            pair.data.shutdown();
            let cutoff = if revocation.started() {
                *recovery_cutoff.get_or_insert(cutoff)
            } else {
                recovery_cutoff = None;
                cutoff
            };
            exit_cutoff = Some(cutoff);
            if control_end == ControlEnd::Revoked {
                break Ok(());
            }
            if control_end == ControlEnd::Invalid
                || !outcome.as_ref().is_err_and(recoverable_lane_loss)
            {
                break Err(String::from("execution pair violated the protocol"));
            }
            if !revocation.started() {
                if !machine.reset_lane(cutoff) {
                    break Err(String::from("unresolved execution context lane cleanup"));
                }
                let reset = Arc::new(skills::SkillCleanup::default());
                if !reset.reset_by(skills.clone(), &revocation.skill_worker, cutoff) {
                    failed_reset = Some(reset);
                    break Err(String::from("unresolved User Skill transfer cleanup"));
                }
            }
            match recover_pair(&reconnect, &admission, cutoff) {
                Ok(Some(recovered)) => pair = recovered,
                Ok(None) => break Ok(()),
                Err(error) => break Err(error),
            }
        };
        drop(stop);
        result
    });
    let contexts_settled = machine.shutdown();
    let skills_settled = if let Some(reset) = failed_reset {
        reset.abandon_unowned(skills);
        false
    } else if revocation.settled() {
        true
    } else {
        let cutoff = if revocation.started() {
            recovery_cutoff
                .or(exit_cutoff)
                .unwrap_or_else(|| Instant::now() + CLIENT_TEARDOWN_BUDGET)
        } else {
            Instant::now() + CLIENT_TEARDOWN_BUDGET
        };
        let settled = revocation
            .skills
            .close_by(skills.clone(), &revocation.skill_worker, cutoff);
        if !settled {
            revocation.skills.abandon_unowned(skills);
        }
        settled
    };
    let drained = contexts_settled.and_then(|()| cleanup_scratch());
    if !skills_settled {
        return Err(String::from("unresolved User Skill transfer cleanup"));
    }
    match (result, drained) {
        (Ok(()), Ok(())) => Ok(()),
        (Err(error), _) => Err(error),
        (Ok(()), Err(error)) => Err(format!("unresolved teardown: {error}")),
    }
}

enum Endpoint {
    /// Owner-only Unix socket for the local sibling composition.
    Unix {
        path: PathBuf,
        reactor: tokio::runtime::Runtime,
    },
    /// Strictly validated WebSocket URL for the remote composition.
    WebSocket(ExecutionUrl, Option<Vec<u8>>),
}

fn connect_endpoint(
    endpoint: &Endpoint,
    deadline: std::time::Instant,
    ca_file: Option<&Path>,
) -> Result<RecordChannel, PairFailure> {
    match endpoint {
        Endpoint::Unix { path, reactor } => {
            let stream = reactor.block_on(async {
                tokio::time::timeout_at(
                    tokio::time::Instant::from_std(deadline),
                    tokio::net::UnixStream::connect(path),
                )
                .await
                .map_err(|_| io::Error::from(io::ErrorKind::TimedOut))?
            });
            let stream = match stream {
                Ok(stream) => stream.into_std()?,
                Err(error)
                    if matches!(
                        error.kind(),
                        io::ErrorKind::NotFound | io::ErrorKind::ConnectionRefused
                    ) =>
                {
                    return Err(PairFailure::Authentication(String::from(
                        "local execution listener is gone",
                    )));
                }
                Err(error) => return Err(error.into()),
            };
            stream.set_nonblocking(false)?;
            require_peer_owner(&stream).map_err(PairFailure::Authentication)?;
            Ok(RecordChannel::unix(stream))
        }
        Endpoint::WebSocket(endpoint, certificate) => {
            let channel = if let Some(certificate) = certificate {
                rustx_execution_transport::connect_provisioned(endpoint, deadline, certificate)
            } else {
                rustx_execution_transport::connect(endpoint, deadline, ca_file)
            };
            Ok(channel?)
        }
    }
}

fn pair_control(
    endpoint: &Endpoint,
    deadline: std::time::Instant,
    data_hello: &Hello,
    data: &rustx_execution_protocol::DataAdmission,
    ca_file: Option<&Path>,
) -> Result<RecordChannel, PairFailure> {
    let mut channel = connect_endpoint(endpoint, deadline, ca_file)?;
    let hello = ControlHello {
        version: PROTOCOL_VERSION,
        environment: data_hello.environment.clone(),
        instance: data_hello.instance.clone(),
        generation: data_hello.generation,
        credential: data_hello.credential.clone(),
        connection_nonce: data.challenge.clone(),
    };
    let encoded = encode_record(&PeerHello::Control(hello))?;
    channel.send(&encoded, Some(deadline))?;
    let reply: ControlHelloReply = channel.receive(Some(deadline))?;
    let admission = reply.map_err(PairFailure::Refused)?;
    if admission != data.admission {
        return Err(PairFailure::Authentication(String::from(
            "control admission did not match data",
        )));
    }
    Ok(channel)
}

struct ClientControlWorker {
    arbitration: std::sync::Arc<mutation::Arbitration>,
    join: std::thread::JoinHandle<ControlEnd>,
}

#[derive(Default)]
struct ClientRevocation {
    state: AtomicU8,
    skills: Arc<skills::SkillCleanup>,
    skill_worker: skill_worker::Worker,
}

impl ClientRevocation {
    const CLOSING: u8 = 1;
    const SETTLED: u8 = 2;

    fn started(&self) -> bool {
        self.state.load(Ordering::Acquire) >= Self::CLOSING
    }

    fn settled(&self) -> bool {
        self.state.load(Ordering::Acquire) == Self::SETTLED
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum ControlEnd {
    Detached,
    Revoked,
    Invalid,
}

impl ClientControlWorker {
    fn stop(self) -> ControlEnd {
        self.arbitration.stop_worker();
        self.join.join().unwrap_or(ControlEnd::Invalid)
    }
}

/// The RAII fence the control worker drops on every exit path — a
/// protocol violation, EOF, or the orderly stop: local commits are
/// fenced and the data lane's physical stream is interrupted so a dead
/// control lane never leaves dispatch or a staged publish running
/// unarbitrated. Invoking the duplicated handle never touches the data
/// lock, so this resolves even while an exchange is blocked mid-write.
struct LaneFence {
    arbitration: std::sync::Arc<mutation::Arbitration>,
    data_shutdown: rustx_execution_transport::ChannelShutdown,
    contexts: Arc<machine::Contexts>,
    skill_lane: Arc<skill_worker::Lane>,
}

impl Drop for LaneFence {
    fn drop(&mut self) {
        self.skill_lane.disconnect(&self.arbitration);
        self.contexts.fence_lane();
        self.data_shutdown.shutdown();
    }
}

fn settle_revocation(
    arbitration: &mutation::Arbitration,
    contexts: &machine::Contexts,
    config_watches: &watch::ConfigWatcher,
    skills: &Arc<Mutex<skills::UserSkills>>,
    revocation: &ClientRevocation,
) -> bool {
    if revocation.settled() {
        return true;
    }
    revocation
        .state
        .store(ClientRevocation::CLOSING, Ordering::Release);
    let cutoff = Instant::now() + CLIENT_TEARDOWN_BUDGET;
    arbitration.request_revoke();
    config_watches.shutdown();
    let _ = revocation
        .skills
        .start_by(skills.clone(), &revocation.skill_worker, cutoff);
    let contexts_settled = contexts.settle(cutoff);
    let grants_settled = arbitration.revoke_by(cutoff);
    let skills_settled =
        revocation
            .skills
            .close_by(skills.clone(), &revocation.skill_worker, cutoff);
    let settled = contexts_settled && grants_settled && skills_settled;
    #[cfg(target_os = "linux")]
    let settled =
        settled && rustx_process_supervisor::client_domain::release_staging(cutoff).is_ok();
    if settled && Instant::now() < cutoff {
        revocation
            .state
            .store(ClientRevocation::SETTLED, Ordering::Release);
        true
    } else {
        false
    }
}

fn with_context_control(
    contexts: &machine::Contexts,
    context: ContextId,
    dispatch: impl FnOnce(&machine::ContextControl) -> ControlReply,
) -> ControlReply {
    match contexts.get(&context) {
        Some(owner) => dispatch(&owner),
        None => ControlReply::UnknownContext { context },
    }
}

#[allow(clippy::too_many_arguments, clippy::too_many_lines)]
fn client_control_worker(
    mut channel: RecordChannel,
    arbitration: std::sync::Arc<mutation::Arbitration>,
    data_shutdown: rustx_execution_transport::ChannelShutdown,
    contexts: Arc<machine::Contexts>,
    config_watches: Arc<watch::ConfigWatcher>,
    skill_lane: Arc<skill_worker::Lane>,
    skills: Arc<Mutex<skills::UserSkills>>,
    revocation: Arc<ClientRevocation>,
) -> ClientControlWorker {
    let worker_arbitration = arbitration.clone();
    let join = std::thread::Builder::new()
        .name("execution-control".to_owned())
        .spawn(move || {
            // Every exit — a bad turn echo, EOF, a failed send, or the
            // orderly stop — drops this guard: the local commit
            // arbitration is fenced and the data lane is physically
            // interrupted, so no dispatch or staged commit can outlive
            // the control lane that arbitrates it.
            let _fence = LaneFence {
                arbitration: worker_arbitration.clone(),
                data_shutdown,
                contexts: contexts.clone(),
                skill_lane,
            };
            let mut sequence = 1_u64;
            let mut receipt: Option<ControlReply> = None;
            loop {
                if worker_arbitration.worker_stopped() {
                    return ControlEnd::Detached;
                }
                let Some(health) = fresh_nonce() else {
                    return ControlEnd::Invalid;
                };
                let final_receipt = matches!(&receipt, Some(ControlReply::Revoked));
                let ready_watches = if final_receipt {
                    Vec::new()
                } else {
                    config_watches.take_ready_contexts()
                };
                let poll = ControlPoll {
                    sequence: DecimalU64::new(sequence),
                    receipt: receipt.take(),
                    health,
                    ready_watches,
                };
                let Ok(encoded) = encode_record(&poll) else {
                    return ControlEnd::Invalid;
                };
                let deadline = std::time::Instant::now() + CONTROL_FRAME_TIMEOUT;
                if let Err(error) = channel.send(&encoded, Some(deadline)) {
                    return control_io_end(&error);
                }
                let turn: ControlTurn = match channel.receive(Some(deadline)) {
                    Ok(turn) => turn,
                    Err(error) => return control_io_end(&error),
                };
                if turn.sequence != poll.sequence || turn.health != poll.health {
                    contexts.stop();
                    return ControlEnd::Invalid;
                }
                if final_receipt {
                    return if turn.request.is_none() {
                        ControlEnd::Revoked
                    } else {
                        ControlEnd::Invalid
                    };
                }
                sequence = sequence.saturating_add(1);
                let Some(request) = turn.request else {
                    if worker_arbitration.wait_worker(CONTROL_POLL_INTERVAL) {
                        return ControlEnd::Detached;
                    }
                    continue;
                };
                let reply = match request {
                    ControlRequest::Health { nonce } => ControlReply::Healthy { nonce },
                    ControlRequest::CancelMutation { context, ticket } => {
                        with_context_control(&contexts, context, |owner| {
                            ControlReply::MutationCancelled {
                                ticket,
                                disposition: owner.arbitration.cancel(ticket),
                            }
                        })
                    }
                    ControlRequest::Revoke => {
                        if !settle_revocation(
                            &worker_arbitration,
                            &contexts,
                            &config_watches,
                            &skills,
                            &revocation,
                        ) {
                            return ControlEnd::Detached;
                        }
                        ControlReply::Revoked
                    }
                    ControlRequest::StopWatch { context, id } => {
                        with_context_control(&contexts, context, |owner| {
                            ControlReply::WatchStopped {
                                id,
                                settled: owner.watches.stop(id),
                            }
                        })
                    }
                    ControlRequest::CancelProcess { key } => {
                        with_context_control(&contexts, ContextId::from(&key), |owner| {
                            ControlReply::ProcessCancelled {
                                disposition: owner.operations.cancel(&key),
                                key,
                            }
                        })
                    }
                    ControlRequest::CancelConfigWatch { context } => {
                        with_context_control(&contexts, context.clone(), |_| {
                            config_watches.unsubscribe(&context);
                            ControlReply::ConfigWatchCancelled { context }
                        })
                    }
                };
                receipt = Some(reply);
            }
        })
        .expect("the bounded control worker spawns");
    ClientControlWorker { arbitration, join }
}

fn control_io_end(error: &io::Error) -> ControlEnd {
    if recoverable_lane_loss(error) {
        ControlEnd::Detached
    } else {
        ControlEnd::Invalid
    }
}

fn fresh_nonce() -> Option<DecimalU64> {
    let mut bytes = [0u8; 8];
    getrandom::fill(&mut bytes).ok()?;
    Some(DecimalU64::new(u64::from_le_bytes(bytes)))
}

#[cfg(target_os = "linux")]
fn require_peer_owner(stream: &UnixStream) -> Result<(), String> {
    let credentials =
        nix::sys::socket::getsockopt(stream, nix::sys::socket::sockopt::PeerCredentials)
            .map_err(|_| String::from("untrusted peer"))?;
    (credentials.uid() == nix::unistd::geteuid().as_raw())
        .then_some(())
        .ok_or_else(|| String::from("untrusted peer"))
}

#[cfg(target_os = "macos")]
fn require_peer_owner(stream: &UnixStream) -> Result<(), String> {
    let (uid, _) = nix::unistd::getpeereid(stream).map_err(|_| String::from("untrusted peer"))?;
    (uid == nix::unistd::geteuid())
        .then_some(())
        .ok_or_else(|| String::from("untrusted peer"))
}

#[cfg(not(any(target_os = "linux", target_os = "macos")))]
fn require_peer_owner(stream: &UnixStream) -> Result<(), String> {
    let _ = stream;
    Err("peer ownership verification is unavailable".into())
}

fn file_name(path: &Path) -> Result<&OsStr, String> {
    path.file_name().ok_or_else(invalid)
}

/// Opens `name` below the pinned private parent: `O_RDONLY` with
/// `O_NOFOLLOW|O_CLOEXEC|O_NONBLOCK`, then fstat-proves a regular file
/// owned by this euid at `0600` — a FIFO, symlink, or world-readable
/// replacement is never trusted.
fn open_private_file(dir: &fs::File, name: &OsStr) -> Result<fs::File, String> {
    let file = nix::fcntl::openat(
        dir,
        name,
        nix::fcntl::OFlag::O_RDONLY
            | nix::fcntl::OFlag::O_NOFOLLOW
            | nix::fcntl::OFlag::O_CLOEXEC
            | nix::fcntl::OFlag::O_NONBLOCK,
        nix::sys::stat::Mode::empty(),
    )
    .map_err(|_| invalid())?;
    let file = fs::File::from(file);
    let metadata = file.metadata().map_err(|_| invalid())?;
    let euid = nix::unistd::geteuid().as_raw();
    if !metadata.file_type().is_file()
        || metadata.uid() != euid
        || metadata.mode() & 0o777 != 0o600
        || metadata.nlink() != 1
    {
        return Err(invalid());
    }
    Ok(file)
}

fn require_private_parent(path: &Path) -> Result<fs::File, String> {
    let parent = path.parent().ok_or_else(invalid)?;
    let dir = rustx_execution_transport::open_dir_nofollow(parent).map_err(|_| invalid())?;
    let metadata = dir.metadata().map_err(|_| invalid())?;
    let euid = nix::unistd::geteuid().as_raw();
    if !metadata.is_dir() || metadata.uid() != euid || metadata.mode() & 0o777 != 0o700 {
        return Err(invalid());
    }
    Ok(dir)
}

/// Proves `name` below the pinned parent is a socket owned by this
/// euid — via `fstatat(AT_SYMLINK_NOFOLLOW)`, never by following a
/// pathname.
fn require_socket(dir: &fs::File, name: &OsStr) -> Result<(), String> {
    let metadata = nix::sys::stat::fstatat(dir, name, nix::fcntl::AtFlags::AT_SYMLINK_NOFOLLOW)
        .map_err(|_| String::from("untrusted endpoint"))?;
    let kind = metadata.st_mode & nix::sys::stat::SFlag::S_IFMT.bits();
    (kind == nix::sys::stat::SFlag::S_IFSOCK.bits()
        && metadata.st_uid == nix::unistd::geteuid().as_raw())
    .then_some(())
    .ok_or_else(|| String::from("untrusted endpoint"))
}

fn verify_admission(hello: &Hello, admission: &MachineAdmission) -> Result<(), String> {
    (admission.version == hello.version
        && admission.environment == hello.environment
        && admission.instance == hello.instance
        && admission.generation == hello.generation)
        .then_some(())
        .ok_or_else(|| String::from("untrusted admission"))
}

struct DataState {
    mcp: mcp::Sessions,
    python: managed_python::Catalog,
    changes: changes::Changes,
}

#[allow(clippy::too_many_lines, clippy::too_many_arguments)]
fn dispatch_session(
    context_id: &ContextId,
    request: ClientRequest,
    root: &PackageDirectory,
    arbitration: &mutation::Arbitration,
    operations: &Arc<process::Operations>,
    workspace: &Path,
    watches: &watch::Watches,
    saves: &Mutex<saves::Saves>,
    state: &mut DataState,
    writes: &mut mutation::Writes,
    lane: &mut machine::DataLane<'_>,
) -> io::Result<ClientReply> {
    if bash_capture::reserved_log_target(&request, workspace) {
        return Ok(ClientReply::Error {
            kind: ReadError::Denied,
        });
    }
    let reply = match request {
        ClientRequest::Ping => ClientReply::Pong,
        ClientRequest::UserSkills(request) => lane.skill_lane.dispatch(
            &lane.revocation.skill_worker,
            lane.skills.clone(),
            request,
            lane.arbitration.clone(),
        )?,
        ClientRequest::PluginPackages(request) => {
            let registry = lane.skills.clone();
            let workspace = workspace.to_owned();
            lane.skill_lane.dispatch_work(
                &lane.revocation.skill_worker,
                lane.arbitration.clone(),
                move |grant| {
                    registry
                        .lock()
                        .expect("Plugin packages")
                        .plugin_reply(&request, &workspace, grant)
                },
            )?
        }
        ClientRequest::ReadPluginPackage { reference, request } => {
            let registry = lane.skills.clone();
            lane.skill_lane.dispatch_work(
                &lane.revocation.skill_worker,
                lane.arbitration.clone(),
                move |_| {
                    let package = registry
                        .lock()
                        .expect("Plugin packages")
                        .plugin_root(&reference);
                    package.map_or_else(
                        |error| plugin_packages::error_reply(&error),
                        |(root, _, _pin)| plugin_packages::read(&root, request),
                    )
                },
            )?
        }
        ClientRequest::WorkspacePythonStatus => {
            ClientReply::WorkspacePythonStatus(operations.workspace_python_status())
        }
        ClientRequest::PrepareWorkspacePython => {
            if operations.schedule_workspace_python() {
                ClientReply::WorkspacePythonScheduled
            } else {
                ClientReply::Error {
                    kind: ReadError::Unavailable,
                }
            }
        }

        ClientRequest::Process(process_request) => {
            ClientReply::Process(operations.dispatch(process_request))
        }
        ClientRequest::ReadBashOutput {
            key,
            conversation,
            offset,
            limit,
        } => operations
            .with_bash_file(&key, &conversation, |file| {
                file.read(|root, name| read_lines(root, name, offset, limit, None))
            })
            .flatten()
            .unwrap_or(ClientReply::Error {
                kind: ReadError::NotFound,
            }),
        ClientRequest::ReadBashOutputRange {
            key,
            conversation,
            offset,
        } => operations
            .with_sealed_bash_file(&key, &conversation, |file| {
                file.read_verified(|root, name, verified| {
                    capture_range(
                        root,
                        name,
                        verified,
                        offset,
                        rustx_execution_protocol::MAX_SEALED_BASH_PAGE_BYTES,
                        None,
                    )
                })
            })
            .and_then(Result::ok)
            .unwrap_or(ClientReply::Error {
                kind: ReadError::NotFound,
            }),
        ClientRequest::SearchBashOutput {
            key,
            conversation,
            spec,
        } => {
            if matches!(spec, rustx_execution_protocol::SearchSpec::Grep { .. })
                && rustx_execution_protocol::save::ConversationId::parse(&conversation).as_ref()
                    == Some(spec.conversation())
            {
                let selection = operations
                    .with_bash_file(&key, &conversation, |file| {
                        file.read(|root, name| {
                            search::search(root, name, search::Source::Managed(None), &spec)
                        })
                    })
                    .flatten()
                    .unwrap_or(Err(ReadError::NotFound));
                search::reply(selection, &spec, saves, arbitration)
            } else {
                ClientReply::Error {
                    kind: ReadError::Invalid,
                }
            }
        }
        ClientRequest::McpEnvironment(request) => lane.grants.resolve(&request).map_or(
            ClientReply::Error {
                kind: ReadError::Denied,
            },
            ClientReply::McpEnvironment,
        ),
        ClientRequest::Mcp(request) => {
            ClientReply::Mcp(state.mcp.exchange(request, operations, &state.python))
        }
        ClientRequest::PythonSource(request) => {
            ClientReply::PythonSource(if arbitration.is_revoked() {
                rustx_execution_protocol::mcp::PythonSourceReply::Refused(ReadError::Unavailable)
            } else {
                state.python.exchange(request, operations)
            })
        }
        ClientRequest::Save(request) => ClientReply::Save(if arbitration.is_revoked() {
            rustx_execution_protocol::save::SaveReply::Refused {
                code: rustx_execution_protocol::save::SaveCode::StaleOwner,
            }
        } else {
            saves
                .lock()
                .expect("managed output")
                .dispatch(&request, std::time::Instant::now())
        }),
        ClientRequest::ReadSavedOutput {
            locator,
            conversation,
            offset,
            limit,
        } => saves
            .lock()
            .expect("managed output")
            .with_published(&locator, &conversation, |root, path| {
                read_lines(root, path, offset, limit, None)
            })
            .unwrap_or_else(|error| ClientReply::Error {
                kind: read_error(&error),
            }),
        ClientRequest::ReadSavedOutputRange {
            locator,
            conversation,
            offset,
        } => saves
            .lock()
            .expect("managed output")
            .with_published(&locator, &conversation, |root, path| {
                read_range(
                    root,
                    path,
                    offset,
                    u32::try_from(rustx_execution_protocol::MAX_TEXT_BYTES)
                        .expect("bounded saved-output page"),
                    None,
                )
            })
            .unwrap_or_else(|error| ClientReply::Error {
                kind: read_error(&error),
            }),
        ClientRequest::SearchSavedOutput {
            locator,
            conversation,
            spec,
        } => {
            if matches!(spec, rustx_execution_protocol::SearchSpec::Grep { .. })
                && spec.conversation() == &conversation
            {
                let selection = saves
                    .lock()
                    .expect("managed output")
                    .with_published(&locator, &conversation, |root, path| {
                        search::search(
                            root,
                            path,
                            search::Source::Managed(Some(locator.file_name())),
                            &spec,
                        )
                    })
                    .unwrap_or_else(|error| Err(read_error(&error)));
                search::reply(selection, &spec, saves, arbitration)
            } else {
                ClientReply::Error {
                    kind: ReadError::Invalid,
                }
            }
        }
        ClientRequest::ReadRange {
            relative_path,
            offset,
            max_bytes,
            expected_revision,
        } => with_file_target(root, &relative_path, |root, path| {
            read_range(root, path, offset, max_bytes, expected_revision.as_deref())
        }),
        ClientRequest::ReadOfficePreviewRange {
            relative_path,
            offset,
            expected_revision,
        } => with_file_target(root, &relative_path, |root, path| {
            if path.as_os_str().is_empty()
                || relative_entry(path).is_err()
                || (offset.get() != 0 && expected_revision.is_none())
            {
                return ClientReply::Error {
                    kind: ReadError::Invalid,
                };
            }
            match office_preview::read_range(
                root,
                path,
                offset.get(),
                expected_revision.as_deref(),
                arbitration,
            ) {
                Ok(chunk) => range_reply(Ok(chunk), offset),
                Err(error) => ClientReply::Error {
                    kind: match error.kind() {
                        io::ErrorKind::Unsupported => ReadError::UnsupportedDocument,
                        io::ErrorKind::FileTooLarge => ReadError::DocumentTooLarge,
                        io::ErrorKind::InvalidData => ReadError::DocumentDecodeFailed,
                        io::ErrorKind::ResourceBusy => ReadError::Busy,
                        _ => read_error(&error),
                    },
                },
            }
        }),
        ClientRequest::ReadDeliveryRange {
            source,
            offset,
            expected_revision,
        } => {
            use rustx_execution_protocol::DeliverySource;
            let page = |root: &PackageDirectory, path: &Path| {
                read_range(
                    root,
                    path,
                    offset,
                    u32::try_from(MAX_RAW_CHUNK_BYTES).expect("wire chunk size"),
                    expected_revision.as_deref(),
                )
            };
            match source {
                DeliverySource::File(path) => with_file_target(root, &path, page),
                DeliverySource::Bash { key, conversation } => operations
                    .with_bash_file(&key, &conversation, |file| {
                        file.read_verified(|root, name, verified| {
                            capture_range(
                                root,
                                name,
                                verified,
                                offset,
                                MAX_RAW_CHUNK_BYTES,
                                expected_revision.as_deref(),
                            )
                        })
                    })
                    .and_then(Result::ok)
                    .unwrap_or(ClientReply::Error {
                        kind: ReadError::NotFound,
                    }),
            }
        }
        ClientRequest::GetMetadata { relative_path } => get_metadata(root, &relative_path),
        ClientRequest::CheckResourceRevisions { entries } => {
            check_resource_revisions(root, &entries)
        }
        ClientRequest::ResolveResourceEntry {
            relative_path,
            package_root,
        } => match package_root {
            Some(path) => plugin_sources::resolve_entry(root, workspace, &path, &relative_path),
            None => resolve_resource_entry(root, workspace, &relative_path),
        },
        ClientRequest::ResolvePluginImportEntry {
            relative_directory,
            relative_path,
            workspace_authority,
        } => plugin_packages::resolve_import_entry(
            workspace,
            &relative_directory,
            &relative_path,
            &workspace_authority,
        ),
        ClientRequest::ReadPluginDirectory {
            after,
            expected_revision,
        } => plugin_sources::directory_page(root, after.as_deref(), expected_revision.as_deref())
            .unwrap_or_else(|error| ClientReply::Error {
                kind: read_error(&error),
            }),
        ClientRequest::PluginSourceAuthority => plugin_sources::authority(root, workspace)
            .map_or_else(
                |error| ClientReply::Error {
                    kind: read_error(&error),
                },
                |authority| ClientReply::PluginSourceAuthority { authority },
            ),
        ClientRequest::WorkspaceChanges(request) => ClientReply::WorkspaceChanges(
            state
                .changes
                .dispatch(operations, operations.workspace(), request),
        ),
        ClientRequest::MutateTree(request) => match operations.admit_auxiliary() {
            Some(_mutation) => tree::mutate(root, arbitration, &request, lane.tree_progress),
            None => ClientReply::Error {
                kind: ReadError::Unavailable,
            },
        },
        ClientRequest::Watch(request) => {
            ClientReply::Watch(watches.dispatch(root, workspace, request))
        }
        ClientRequest::ConfigWatch(request) => ClientReply::ConfigWatch(
            lane.config_watches
                .dispatch(context_id, root, workspace, request),
        ),
        ClientRequest::ReadResourceDirectory {
            relative_path,
            extension,
            after,
            expected_revision,
        } => resource_page(
            root,
            &relative_path,
            extension.as_deref(),
            after.as_deref(),
            expected_revision.as_deref(),
        )
        .unwrap_or_else(|error| ClientReply::Error {
            kind: read_error(&error),
        }),
        ClientRequest::ReadDirectory {
            relative_path,
            offset,
            limit,
            expected_revision,
            skip_hidden,
        } => read_directory(
            root,
            &relative_path,
            offset,
            limit,
            expected_revision.as_deref(),
            skip_hidden,
        ),
        ClientRequest::PrepareWrite {
            relative_path,
            expectation,
            data_base64,
        } => writes.prepare(root, &relative_path, &expectation, &data_base64),
        ClientRequest::BeginWrite {
            relative_path,
            expectation,
            total,
        } => writes.begin(root, &relative_path, &expectation, total),
        ClientRequest::BeginEdit {
            relative_path,
            expectation,
        } => writes.begin_edit(root, &relative_path, &expectation),
        ClientRequest::FinishEdit { ticket, total } => writes.finish_edit(ticket, total),
        ClientRequest::WriteChunk {
            ticket,
            offset,
            data_base64,
        } => writes.chunk(ticket, offset, &data_base64),
        ClientRequest::PrepareEdit {
            relative_path,
            expectation,
            replacements,
        } => writes.prepare_edit(root, &relative_path, &expectation, &replacements),
        ClientRequest::CommitWrite { ticket } => {
            if let Some(_staging) = operations.admit_auxiliary() {
                writes.commit(ticket)
            } else {
                writes.abort(ticket);
                ClientReply::WriteCancelled { ticket }
            }
        }
        ClientRequest::AbortWrite { ticket } => writes.abort(ticket),
        ClientRequest::ReadLines {
            relative_path,
            offset,
            limit,
            expected_revision,
        } => with_file_target(root, &relative_path, |root, path| {
            read_lines(root, path, offset, limit, expected_revision.as_deref())
        }),
        ClientRequest::ReadDocument {
            relative_path,
            offset,
            limit,
            expected_revision,
        } => with_file_target(root, &relative_path, |root, path| {
            read_document(root, path, offset, limit, expected_revision.as_deref())
        }),
        ClientRequest::Search {
            relative_root,
            spec,
        } => with_file_target(root, &relative_root, |root, path| {
            search::reply(
                search::search(
                    root,
                    path,
                    search::Source::Ordinary {
                        target: &workspace.join(&relative_root),
                        temporary: std::env::temp_dir().canonicalize().ok().as_deref(),
                    },
                    &spec,
                ),
                &spec,
                saves,
                arbitration,
            )
        }),
    };
    Ok(reply)
}

fn with_file_target(
    workspace: &PackageDirectory,
    path: &Path,
    operation: impl FnOnce(&PackageDirectory, &Path) -> ClientReply,
) -> ClientReply {
    if let Err(error) = workspace.verify() {
        return ClientReply::Error {
            kind: read_error(&error),
        };
    }
    if !path.is_absolute() {
        return operation(workspace, path);
    }
    let raw = path.as_os_str().as_bytes();
    if raw.contains(&0)
        || raw
            .split(|byte| *byte == b'/')
            .any(|part| part == b"." || part == b"..")
    {
        return ClientReply::Error {
            kind: ReadError::Invalid,
        };
    }
    let Ok(relative) = path.strip_prefix("/") else {
        return ClientReply::Error {
            kind: ReadError::Invalid,
        };
    };
    if relative_entry(relative).is_err() {
        return ClientReply::Error {
            kind: ReadError::Invalid,
        };
    }
    match PackageDirectory::open(Path::new("/")) {
        Ok(root) => operation(&root, relative),
        Err(error) => ClientReply::Error {
            kind: read_error(&error),
        },
    }
}

fn read_range(
    root: &PackageDirectory,
    relative_path: &Path,
    offset: DecimalU64,
    max_bytes: u32,
    expected_revision: Option<&str>,
) -> ClientReply {
    let bound = usize::try_from(max_bytes).unwrap_or(usize::MAX);
    if !(1..=MAX_RAW_CHUNK_BYTES).contains(&bound)
        || relative_path.as_os_str().is_empty()
        || relative_entry(relative_path).is_err()
    {
        return ClientReply::Error {
            kind: ReadError::Invalid,
        };
    }
    let chunk = rustx_confined_fs::read_range(
        relative_path,
        offset.get(),
        bound,
        MAX_RAW_CHUNK_BYTES,
        expected_revision,
        |relative| root.file(relative),
    );
    range_reply(chunk, offset)
}

fn capture_range(
    root: &PackageDirectory,
    name: &Path,
    verified: fs::File,
    offset: DecimalU64,
    page_bytes: usize,
    expected: Option<&str>,
) -> ClientReply {
    let chunk = rustx_confined_fs::read_open_range(
        verified,
        offset.get(),
        page_bytes,
        page_bytes,
        expected,
        || root.file(name),
    );
    range_reply(chunk, offset)
}

fn range_reply(chunk: io::Result<rustx_confined_fs::FileChunk>, offset: DecimalU64) -> ClientReply {
    match chunk {
        Ok(chunk) => {
            if !chunk.metadata.is_file {
                return ClientReply::Error {
                    kind: ReadError::Denied,
                };
            }
            ClientReply::Range {
                data_base64: chunk.data_base64,
                offset,
                next_offset: chunk.next_offset.map(DecimalU64::new),
                metadata: FileStamp {
                    size: DecimalU64::new(chunk.metadata.size),
                    revision: chunk.metadata.revision,
                    identity: chunk.metadata.identity,
                    modified_at_ms: chunk.metadata.modified_at_ms,
                },
            }
        }
        Err(error) => ClientReply::Error {
            kind: read_error(&error),
        },
    }
}

fn line_end(end: rustx_confined_fs::PageEnd) -> LineEnd {
    match end {
        rustx_confined_fs::PageEnd::Complete => LineEnd::Complete,
        rustx_confined_fs::PageEnd::RequestedLimit => LineEnd::RequestedLimit,
        rustx_confined_fs::PageEnd::LineLimit => LineEnd::LineLimit,
        rustx_confined_fs::PageEnd::ByteLimit => LineEnd::ByteLimit,
        rustx_confined_fs::PageEnd::FirstLineTooLarge { bytes } => LineEnd::FirstLineTooLarge {
            bytes: DecimalU64::new(bytes),
        },
        rustx_confined_fs::PageEnd::OffsetPastEnd => LineEnd::OffsetPastEnd,
    }
}

fn read_document(
    root: &PackageDirectory,
    relative_path: &Path,
    offset: DecimalU64,
    limit: Option<DecimalU64>,
    expected_revision: Option<&str>,
) -> ClientReply {
    let Ok(relative) = relative_entry(relative_path) else {
        return ClientReply::Error {
            kind: ReadError::Invalid,
        };
    };
    if relative.as_os_str().is_empty()
        || offset.get() == 0
        || limit.is_some_and(|limit| limit.get() == 0)
    {
        return ClientReply::Error {
            kind: ReadError::Invalid,
        };
    }
    let rustx_execution_protocol::SourceKind::Document(format) =
        rustx_execution_protocol::classify_source(relative)
    else {
        return ClientReply::Error {
            kind: ReadError::UnsupportedDocument,
        };
    };
    let (file, before, text) = match document_source(root, relative, format, expected_revision) {
        Ok(source) => source,
        Err(kind) => {
            return ClientReply::Error { kind };
        }
    };
    // The decoded Markdown pages under the same complete-line budgets as
    // a text source; the projection itself is a `String`, so the scan
    // cannot fail on UTF-8.
    let limits = rustx_confined_fs::PageLimits {
        max_bytes: MAX_TEXT_BYTES,
        max_lines: MAX_TEXT_LINES,
    };
    let page = match limits.scan_text(text.as_bytes(), offset.get(), limit.map(DecimalU64::get)) {
        Ok(page) => page,
        Err(error) => {
            return ClientReply::Error {
                kind: read_error(&error),
            };
        }
    };
    let unchanged = rustx_confined_fs::FileMetadata::of(&file).is_ok_and(|after| after == before)
        && root
            .file(relative)
            .and_then(|reopened| rustx_confined_fs::FileMetadata::of(&reopened))
            .is_ok_and(|reopened| reopened == before);
    if !unchanged {
        return ClientReply::Error {
            kind: ReadError::Conflict,
        };
    }
    ClientReply::DocumentPage {
        source: stamp(&before).stamp,
        logical_bytes: DecimalU64::new(page.original_bytes),
        text: page.text,
        total_lines: DecimalU64::new(page.total_lines),
        shown_lines: page.shown_lines,
        end: line_end(page.end),
    }
}

fn document_source(
    root: &PackageDirectory,
    relative: &Path,
    format: rustx_execution_protocol::DocumentFormat,
    expected_revision: Option<&str>,
) -> Result<(fs::File, rustx_confined_fs::FileMetadata, String), ReadError> {
    let file = root.file(relative).map_err(|error| read_error(&error))?;
    let before = rustx_confined_fs::FileMetadata::of(&file).map_err(|_| ReadError::Unavailable)?;
    if expected_revision.is_some_and(|expected| expected != before.revision) {
        return Err(ReadError::Conflict);
    }
    if before.size > MAX_DOCUMENT_SOURCE_BYTES as u64 {
        return Err(ReadError::DocumentTooLarge);
    }
    let bytes =
        rustx_document_reader::read_source((&file).take(before.size)).map_err(
            |error| match error {
                rustx_document_reader::SourceError::Io(error) => read_error(&error),
                rustx_document_reader::SourceError::OverLimit => ReadError::DocumentTooLarge,
            },
        )?;
    if bytes.len() as u64 != before.size {
        return Err(ReadError::Conflict);
    }
    let text = rustx_document_reader::decode(bytes, format).map_err(|error| match error {
        rustx_document_reader::DecodeError::SourceTooLarge => ReadError::DocumentTooLarge,
        rustx_document_reader::DecodeError::Runtime(_) => ReadError::Unavailable,
        rustx_document_reader::DecodeError::Failed(_) => ReadError::DocumentDecodeFailed,
        rustx_document_reader::DecodeError::NoTextLayer => ReadError::NoTextLayer,
    })?;
    Ok((file, before, text))
}

fn read_error(error: &std::io::Error) -> ReadError {
    if error.raw_os_error() == Some(nix::libc::ELOOP) {
        return ReadError::Denied;
    }
    match error.kind() {
        std::io::ErrorKind::InvalidInput => ReadError::Invalid,
        std::io::ErrorKind::PermissionDenied => ReadError::Denied,
        std::io::ErrorKind::NotFound | std::io::ErrorKind::NotADirectory => ReadError::NotFound,
        std::io::ErrorKind::AlreadyExists => ReadError::Conflict,
        _ => ReadError::Unavailable,
    }
}

fn relative_entry(relative_path: &Path) -> Result<&Path, ReadError> {
    let raw = relative_path.as_os_str().as_bytes();
    if relative_path.is_absolute()
        || raw.contains(&0)
        || raw
            .split(|byte| *byte == b'/')
            .any(|segment| segment == b"." || segment == b"..")
    {
        return Err(ReadError::Invalid);
    }
    Ok(relative_path)
}

fn stamp(metadata: &rustx_confined_fs::FileMetadata) -> EntryStamp {
    EntryStamp {
        kind: if metadata.is_file {
            EntryKind::RegularFile
        } else if metadata.is_directory {
            EntryKind::Directory
        } else if metadata.is_symlink {
            EntryKind::Symlink
        } else {
            EntryKind::Other
        },
        mode: metadata.mode,
        stamp: FileStamp {
            size: DecimalU64::new(metadata.size),
            revision: metadata.revision.clone(),
            identity: metadata.identity.clone(),
            modified_at_ms: metadata.modified_at_ms,
        },
    }
}

fn get_metadata(root: &PackageDirectory, relative_path: &Path) -> ClientReply {
    let Ok(relative) = relative_entry(relative_path) else {
        return ClientReply::Error {
            kind: ReadError::Invalid,
        };
    };
    match root.entry_metadata(relative) {
        Ok(metadata) => ClientReply::Metadata {
            metadata: stamp(&metadata),
        },
        Err(error) => ClientReply::Error {
            kind: read_error(&error),
        },
    }
}

fn resolve_resource_entry(
    root: &PackageDirectory,
    workspace: &Path,
    relative_path: &Path,
) -> ClientReply {
    let resolution = match root.resolve_resource(workspace, relative_path) {
        Ok(resolution) => resolution,
        Err(error) => {
            return ClientReply::Error {
                kind: read_error(&error),
            };
        }
    };
    if resolution
        .link_paths
        .iter()
        .chain(resolution.unresolved_path.iter())
        .any(|path| path.to_str().is_none())
    {
        return ClientReply::Error {
            kind: ReadError::Invalid,
        };
    }
    match resolution.entry {
        Some(entry) if entry.relative_path.to_str().is_some() => ClientReply::ResourceEntry {
            relative_path: entry.relative_path,
            metadata: stamp(&entry.metadata),
            link_paths: resolution.link_paths,
        },
        Some(_) => ClientReply::Error {
            kind: ReadError::Invalid,
        },
        None => ClientReply::ResourceUnavailable {
            link_paths: resolution.link_paths,
            unresolved_path: resolution.unresolved_path,
        },
    }
}

/// `ReadDirectory`: one revision-checked page under the workspace — an
/// empty `relative_path` lists the root. Bounds are enforced before any
/// physical work; errors cross as stable [`ReadError`] codes only.
fn read_directory(
    root: &PackageDirectory,
    relative_path: &Path,
    offset: u32,
    limit: u32,
    expected_revision: Option<&str>,
    skip_hidden: bool,
) -> ClientReply {
    let Ok(relative) = relative_entry(relative_path) else {
        return ClientReply::Error {
            kind: ReadError::Invalid,
        };
    };
    let Ok(offset) = usize::try_from(offset) else {
        return ClientReply::Error {
            kind: ReadError::Invalid,
        };
    };
    let Ok(limit) = usize::try_from(limit) else {
        return ClientReply::Error {
            kind: ReadError::Invalid,
        };
    };
    let page = if skip_hidden {
        root.skill_directory_page(
            relative,
            offset,
            limit,
            expected_revision,
            MAX_DIRECTORY_PAGE_ENTRIES,
        )
    } else {
        root.directory_page(
            relative,
            offset,
            limit,
            expected_revision,
            MAX_DIRECTORY_PAGE_ENTRIES,
        )
        .map(|page| (page, 0))
    };
    let (page, skipped) = match page {
        Ok(page) => page,
        Err(error) => {
            return ClientReply::Error {
                kind: if error.kind() == std::io::ErrorKind::FileTooLarge {
                    ReadError::DirectoryEntryLimit
                } else {
                    read_error(&error)
                },
            };
        }
    };
    let end = offset
        .checked_add(page.entries.len() + skipped)
        .and_then(|end| u32::try_from(end).ok());
    let Some(end) = end.filter(|&end| page.next_offset.is_none() || end < u32::MAX) else {
        return ClientReply::Error {
            kind: ReadError::DirectoryEntryLimit,
        };
    };
    ClientReply::Directory {
        skipped: u32::try_from(skipped).expect("bounded directory page"),
        revision: page.revision,
        entries: page
            .entries
            .into_iter()
            .map(|entry| PageEntry {
                name: entry.file_name,
                metadata: stamp(&entry.metadata),
            })
            .collect(),
        next_offset: page.next_offset.map(|_| end),
    }
}

fn verify_resource_prefix(
    directory: &PackageDirectory,
    name: &Path,
    proof: &rustx_execution_protocol::ResourceRevision,
) -> io::Result<bool> {
    use sha2::{Digest, Sha256};
    let file = directory.file(name)?;
    if rustx_confined_fs::FileMetadata::of(&file)?.revision != proof.revision {
        return Ok(false);
    }
    let mut digest = Sha256::new();
    let bytes = u64::from(proof.prefix_bytes);
    let read = io::copy(&mut file.take(bytes), &mut digest)?;
    Ok(read == bytes && <[u8; 32]>::from(digest.finalize()) == proof.prefix_sha256)
}

fn check_resource_revisions(
    workspace: &PackageDirectory,
    entries: &[(PathBuf, Option<rustx_execution_protocol::ResourceRevision>)],
) -> ClientReply {
    if !rustx_execution_protocol::valid_resource_checks(entries) {
        return ClientReply::Error {
            kind: ReadError::Invalid,
        };
    }
    let matches = entries
        .iter()
        .map(|(path, expected)| {
            if path.as_os_str().len() > rustx_execution_protocol::MAX_RESOURCE_PATH_BYTES {
                return false;
            }
            let Ok(relative) = relative_entry(path) else {
                return false;
            };
            let (Some(parent), Some(name)) = (relative.parent(), relative.file_name()) else {
                return false;
            };
            let Ok(directory) = workspace.descend(parent) else {
                return false;
            };
            let name = Path::new(name);
            match directory.entry_metadata(name) {
                Ok(metadata) => expected.as_ref().is_some_and(|proof| {
                    metadata.is_file
                        && proof.revision == metadata.revision
                        && verify_resource_prefix(&directory, name, proof).unwrap_or(false)
                        && directory
                            .entry_metadata(name)
                            .is_ok_and(|current| current == metadata)
                }),
                Err(error) => expected.is_none() && error.kind() == std::io::ErrorKind::NotFound,
            }
        })
        .collect();
    ClientReply::ResourceRevisions { matches }
}

fn resource_page(
    workspace: &PackageDirectory,
    relative: &Path,
    extension: Option<&str>,
    after: Option<&str>,
    expected: Option<&str>,
) -> std::io::Result<ClientReply> {
    use std::io::ErrorKind;
    let relative = relative_entry(relative).map_err(|_| ErrorKind::InvalidInput)?;
    let directory = workspace.descend(relative)?;
    let before = directory.entry_metadata(Path::new(""))?;
    if expected.is_some_and(|revision| revision != before.revision) {
        return Err(ErrorKind::AlreadyExists.into());
    }
    let names = directory.names_after_matching(after, MAX_DIRECTORY_PAGE_ENTRIES, |name| {
        Ok(match extension {
            Some(ext) => Path::new(name)
                .extension()
                .is_some_and(|value| value == ext),
            None => !name.as_bytes().starts_with(b".") && name != "node_modules",
        })
    })?;
    let mut entries = Vec::with_capacity(names.len());
    for name in names {
        let metadata = directory.entry_metadata(Path::new(&name))?;
        entries.push(PageEntry {
            name,
            metadata: stamp(&metadata),
        });
    }
    directory.verify()?;
    if before != directory.entry_metadata(Path::new(""))?
        || before != workspace.entry_metadata(relative)?
    {
        return Err(ErrorKind::AlreadyExists.into());
    }
    Ok(ClientReply::Directory {
        entries,
        revision: before.revision,
        next_offset: None,
        skipped: 0,
    })
}

fn handshake_error(error: &std::io::Error) -> String {
    match error.kind() {
        std::io::ErrorKind::TimedOut => String::from("handshake timed out"),
        _ => String::from("handshake"),
    }
}

fn invalid() -> String {
    String::from("invalid binding file")
}

#[cfg(test)]
mod resource_page_tests {
    use super::*;

    #[test]
    fn revision_checks_prove_only_regular_files_and_direct_absence() {
        use sha2::{Digest, Sha256};
        use std::os::unix::fs::symlink;
        let temporary = tempfile::tempdir().unwrap();
        let root = temporary.path().canonicalize().unwrap();
        let workspace = PackageDirectory::open(&root).unwrap();
        fs::create_dir(root.join("pkg")).unwrap();
        let marker = PathBuf::from("pkg/SKILL.md");
        fs::write(root.join(&marker), "a").unwrap();
        symlink("SKILL.md", root.join("pkg/link")).unwrap();
        symlink("pkg", root.join("alias")).unwrap();
        let correct = rustx_execution_protocol::ResourceRevision {
            revision: workspace.entry_metadata(&marker).unwrap().revision,
            prefix_bytes: 1,
            prefix_sha256: Sha256::digest(b"a").into(),
        };
        let stamp = Some(correct.clone());
        let different_content = rustx_execution_protocol::ResourceRevision {
            prefix_sha256: Sha256::digest(b"b").into(),
            ..correct.clone()
        };
        let probes = [
            (marker.clone(), stamp.clone()),
            (marker.clone(), Some(different_content)),
            ("pkg/.ignore".into(), None),
            ("pkg/link".into(), stamp.clone()),
            ("alias/SKILL.md".into(), stamp),
            ("alias/.ignore".into(), None),
            ("absent/nested".into(), None),
            ("../outside".into(), None),
        ];
        assert!(matches!(
            check_resource_revisions(&workspace, &probes),
            ClientReply::ResourceRevisions { matches } if matches == [true, false, true, false, false, false, false, false]
        ));
        fs::write(root.join(&marker), "edited").unwrap();
        fs::write(root.join("pkg/.ignore"), "SKILL.md").unwrap();
        assert!(matches!(
            check_resource_revisions(&workspace, &probes),
            ClientReply::ResourceRevisions { matches } if !matches.contains(&true)
        ));
        let maximum = rustx_execution_protocol::ResourceRevision {
            prefix_bytes: rustx_execution_protocol::MAX_RESOURCE_CHECK_BYTES,
            ..correct
        };
        assert!(matches!(
            check_resource_revisions(&workspace, &[(marker, Some(maximum)), probes[0].clone()]),
            ClientReply::Error {
                kind: ReadError::Invalid
            }
        ));
        let too_many = vec![probes[0].clone(); rustx_execution_protocol::MAX_RESOURCE_CHECKS + 1];
        assert!(matches!(
            check_resource_revisions(&workspace, &too_many),
            ClientReply::Error {
                kind: ReadError::Invalid
            }
        ));
    }

    #[test]
    fn resource_pages_filter_before_paging_and_fence_the_last_page() {
        let temporary = tempfile::tempdir().unwrap();
        let root = temporary.path().canonicalize().unwrap();
        let workspace = PackageDirectory::open(&root).unwrap();
        let relative = Path::new("resources");
        let directory = root.join(relative);
        fs::create_dir(&directory).unwrap();
        for i in (0..MAX_DIRECTORY_PAGE_ENTRIES).rev() {
            fs::write(directory.join(format!("agent-{i:03}.toml")), []).unwrap();
        }
        for name in [".ignore", "node_modules", "README.md"] {
            fs::write(directory.join(name), []).unwrap();
        }
        let ClientReply::Directory {
            entries, revision, ..
        } = resource_page(&workspace, relative, Some("toml"), None, None).unwrap()
        else {
            panic!("expected the first page")
        };
        assert_eq!(entries.len(), MAX_DIRECTORY_PAGE_ENTRIES);
        assert!(entries.windows(2).all(|pair| pair[0].name < pair[1].name));
        assert!(entries.iter().all(|entry| {
            std::path::Path::new(&entry.name)
                .extension()
                .is_some_and(|ext| ext == "toml")
        }));
        let after = entries.last().unwrap().name.as_str();
        let terminal = || {
            resource_page(
                &workspace,
                relative,
                Some("toml"),
                Some(after),
                Some(&revision),
            )
        };
        assert!(
            matches!(terminal(), Ok(ClientReply::Directory { entries, .. }) if entries.is_empty())
        );
        let ClientReply::Directory { entries, .. } =
            resource_page(&workspace, relative, None, Some(after), Some(&revision)).unwrap()
        else {
            panic!("expected a Skill page")
        };
        assert!(entries.is_empty(), "node_modules must not cross the wire");
        fs::write(directory.join("last.toml"), []).unwrap();
        assert!(
            matches!(terminal(), Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists)
        );
    }
}
