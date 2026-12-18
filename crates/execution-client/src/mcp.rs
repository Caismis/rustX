use std::{
    collections::HashMap,
    future::Future,
    io,
    path::{Component, Path},
    sync::{
        Arc, Condvar, Mutex,
        atomic::{AtomicBool, Ordering},
    },
    time::{Duration, Instant},
};

use base64::{Engine as _, engine::general_purpose::STANDARD};
use futures_util::future::BoxFuture;
use rustx_execution_protocol::{
    MAX_RAW_CHUNK_BYTES,
    mcp::{
        Failure, Launch, MAX_PENDING_SENDS, MAX_RECORD_BYTES, MAX_SEND_BYTES, MAX_SESSIONS,
        MAX_STARTUP_STDERR_BYTES, McpLaunchRoot, Reply, Request, Response, StartupStderr,
    },
    process::{OperationId, ProcessOperationKey},
};
use rustx_process_supervisor::{
    interactive_process::{InteractiveProcessSpec, SupervisedInteractiveProcess},
    signal::ProcessSignal,
};
use sha2::{Digest, Sha256};
use tokio::{
    io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader},
    sync::mpsc,
};

use crate::{
    managed_python, plugin_packages,
    process::{Operations, WorkerGuard},
};

const SEND_BUDGET: Duration = Duration::from_secs(5);
const STARTUP_STDERR_BUDGET: Duration = Duration::from_millis(250);

#[derive(Default)]
pub(crate) struct Sessions {
    entries: HashMap<OperationId, Session>,
    lane: Arc<Lane>,
    packages: Option<crate::skills::PluginAccess>,
}

#[derive(Default)]
pub(crate) struct Lane {
    signal: ProcessSignal,
    state: Mutex<LaneState>,
    settled: Condvar,
}

#[derive(Default)]
struct LaneState {
    closed: bool,
    live: usize,
    failed: bool,
}

struct LaneTask {
    lane: Arc<Lane>,
    proven: bool,
}

impl Lane {
    fn new(signal: ProcessSignal) -> Self {
        Self {
            signal,
            ..Self::default()
        }
    }

    fn admit(self: &Arc<Self>) -> Option<(ProcessSignal, LaneTask)> {
        let mut state = self.state.lock().expect("stdio MCP lane");
        if state.closed {
            return None;
        }
        state.live += 1;
        Some((
            self.signal.child(),
            LaneTask {
                lane: self.clone(),
                proven: true,
            },
        ))
    }

    pub(crate) fn cancel(&self) {
        let mut state = self.state.lock().expect("stdio MCP lane");
        state.closed = true;
        self.signal.cancel();
    }

    pub(crate) fn settle_by(&self, cutoff: Instant) -> bool {
        let mut state = self.state.lock().expect("stdio MCP lane");
        while state.live > 0 {
            let now = Instant::now();
            if now >= cutoff {
                return false;
            }
            (state, _) = self
                .settled
                .wait_timeout(state, cutoff - now)
                .expect("stdio MCP lane");
        }
        !state.failed
    }
}

impl Drop for LaneTask {
    fn drop(&mut self) {
        let mut state = self.lane.state.lock().expect("stdio MCP lane");
        state.live -= 1;
        state.failed |= !self.proven;
        self.lane.settled.notify_all();
    }
}

#[derive(serde::Serialize, serde::Deserialize)]
pub(crate) struct Retired {
    fingerprint: Option<[u8; 32]>,
    failure: Option<Failure>,
}

impl Retired {
    fn reply(&self) -> Reply {
        self.failure
            .map_or(Reply::Closed { stderr: None }, Reply::Failed)
    }
}

struct Session {
    fingerprint: [u8; 32],
    signal: ProcessSignal,
    capture_stderr: Arc<AtomicBool>,
    status: Arc<Mutex<Status>>,
    outgoing: mpsc::Sender<Vec<u8>>,
    incoming: mpsc::Receiver<Vec<u8>>,
    current: Option<Vec<u8>>,
    sequence: u64,
    offset: usize,
}

enum Status {
    Opening,
    Ready,
    Settled {
        failure: Option<Failure>,
        startup_stderr: Option<StartupStderr>,
    },
}

impl Sessions {
    pub(super) fn with_packages(packages: crate::skills::PluginAccess) -> Self {
        Self {
            packages: Some(packages),
            ..Self::default()
        }
    }
    pub(crate) fn bind_lane(&mut self, signal: ProcessSignal) -> Arc<Lane> {
        self.lane = Arc::new(Lane::new(signal));
        self.lane.clone()
    }

    pub(crate) fn exchange(
        &mut self,
        request: Request,
        operations: &Arc<Operations>,
        python: &managed_python::Catalog,
    ) -> Response {
        let key = request.key().clone();
        let reply = if operations.own_key(&key) {
            self.dispatch(request, &key, operations, python)
        } else {
            Reply::Failed(Failure::Foreign)
        };
        Response { key, reply }
    }

    fn dispatch(
        &mut self,
        request: Request,
        key: &ProcessOperationKey,
        operations: &Arc<Operations>,
        python: &managed_python::Catalog,
    ) -> Reply {
        if let Request::Open {
            source_id, launch, ..
        } = request
        {
            return self.open(key.operation, &source_id, launch, operations, python);
        }
        let id = key.operation;
        let close_capture_stderr = if let Request::Close { capture_stderr, .. } = request {
            if let Some(session) = self.entries.get(&id) {
                if capture_stderr {
                    session.capture_stderr.store(true, Ordering::Release);
                }
                session.signal.cancel();
            }
            Some(capture_stderr)
        } else {
            None
        };
        let Some(_worker) = operations.admit_auxiliary() else {
            return Reply::Failed(Failure::SettlementUnconfirmed);
        };
        if !self.entries.contains_key(&id) {
            let index = operations.identities();
            return match index.mcp(id) {
                Ok(Some(record)) => record.reply(),
                Ok(None) => {
                    if matches!(request, Request::Close { .. }) {
                        let closed = Retired {
                            fingerprint: None,
                            failure: Some(Failure::Unavailable),
                        };
                        if index.retire_mcp(id, &closed).is_err() {
                            return Reply::Failed(Failure::IdentityStorageUnavailable);
                        }
                    }
                    Reply::Failed(Failure::Unavailable)
                }
                Err(()) => Reply::Failed(Failure::IdentityStorageUnavailable),
            };
        }
        if let Some(reply) =
            self.retire_closed(id, operations, close_capture_stderr.unwrap_or(false))
        {
            return reply;
        }
        let session = self.entries.get_mut(&id).expect("live MCP session");
        match request {
            Request::Open { .. } => unreachable!("handled above"),
            Request::State { .. } => session.state(true),
            Request::Send { data_base64, .. } => session.send(&data_base64),
            Request::Receive {
                sequence, offset, ..
            } => session.receive(sequence.get(), offset.get()),
            Request::Close { .. } => Reply::Closing,
        }
    }

    fn retire_closed(
        &mut self,
        id: OperationId,
        operations: &Operations,
        include_stderr: bool,
    ) -> Option<Reply> {
        let session = self.entries.get(&id)?;
        if !session.signal.is_cancelled() {
            return None;
        }
        let (failure, startup_stderr) = match &*session.status.lock().expect("stdio MCP status") {
            Status::Settled {
                failure,
                startup_stderr,
            } => (*failure, startup_stderr.clone()),
            _ => return None,
        };
        if failure == Some(Failure::SettlementUnconfirmed) {
            return Some(Reply::Failed(Failure::SettlementUnconfirmed));
        }
        let retired = Retired {
            fingerprint: Some(session.fingerprint),
            failure,
        };
        if operations.identities().retire_mcp(id, &retired).is_err() {
            return Some(Reply::Failed(Failure::IdentityStorageUnavailable));
        }
        self.entries.remove(&id);
        if include_stderr && let Some(stderr) = startup_stderr {
            return Some(match failure {
                Some(failure) => Reply::StartupFailed { failure, stderr },
                None => Reply::Closed {
                    stderr: Some(stderr),
                },
            });
        }
        Some(retired.reply())
    }

    fn replay_open(
        &mut self,
        id: OperationId,
        fingerprint: [u8; 32],
        operations: &Operations,
    ) -> Result<Option<Reply>, ()> {
        if let Some(registered) = self.entries.get(&id) {
            if registered.fingerprint != fingerprint {
                return Ok(Some(Reply::Failed(Failure::Invalid)));
            }
            return Ok(Some(
                self.retire_closed(id, operations, false)
                    .unwrap_or_else(|| self.entries[&id].state(true)),
            ));
        }
        let index = operations.identities();
        let Some(mut retired) = index.mcp(id)? else {
            return Ok(None);
        };
        if retired.fingerprint.is_none() {
            retired.fingerprint = Some(fingerprint);
            index.retire_mcp(id, &retired)?;
        }
        Ok(Some(if retired.fingerprint == Some(fingerprint) {
            retired.reply()
        } else {
            Reply::Failed(Failure::Invalid)
        }))
    }

    fn plugin_binding(
        &self,
        root: &McpLaunchRoot,
    ) -> Result<Option<plugin_packages::LaunchBinding>, ()> {
        match root {
            McpLaunchRoot::Plugin(reference)
            | McpLaunchRoot::PluginPython {
                plugin: reference, ..
            } => self
                .packages
                .as_ref()
                .ok_or(())?
                .launch(reference)
                .map(Some)
                .map_err(|_| ()),
            _ => Ok(None),
        }
    }

    fn open(
        &mut self,
        id: OperationId,
        source_id: &str,
        launch: Launch,
        operations: &Arc<Operations>,
        python: &managed_python::Catalog,
    ) -> Reply {
        let Ok(bytes) = serde_json::to_vec(&(source_id, &launch)) else {
            return Reply::Failed(Failure::Invalid);
        };
        if source_id.is_empty() {
            return Reply::Failed(Failure::Invalid);
        }
        let fingerprint: [u8; 32] = Sha256::digest(bytes).into();
        let Some(_worker) = operations.admit_auxiliary() else {
            return Reply::Failed(Failure::Unavailable);
        };
        for closed in self.entries.keys().copied().collect::<Vec<_>>() {
            if closed != id {
                self.retire_closed(closed, operations, false);
            }
        }
        match self.replay_open(id, fingerprint, operations) {
            Ok(Some(reply)) => return reply,
            Err(()) => return Reply::Failed(Failure::IdentityStorageUnavailable),
            Ok(None) => {}
        }
        if self.entries.len() >= MAX_SESSIONS {
            return Reply::Failed(Failure::Capacity);
        }
        let Ok(plugin) = self.plugin_binding(&launch.root) else {
            return Reply::Failed(Failure::Unavailable);
        };
        let plan = match launch_parameters(launch, operations, python, plugin.as_ref()) {
            Ok(plan) => plan,
            Err(failure) => return Reply::Failed(failure),
        };
        if operations.identities().reserve_mcp(id).is_err() {
            return Reply::Failed(Failure::IdentityStorageUnavailable);
        }
        let (outgoing, requests) = mpsc::channel(MAX_PENDING_SENDS);
        let (replies, incoming) = mpsc::channel(1);
        let Some((signal, lane_task)) = self.lane.admit() else {
            return Reply::Failed(Failure::Unavailable);
        };
        let capture_stderr = Arc::new(AtomicBool::new(false));
        let status = Arc::new(Mutex::new(Status::Opening));
        self.entries.insert(
            id,
            Session {
                fingerprint,
                signal: signal.clone(),
                capture_stderr: capture_stderr.clone(),
                status: status.clone(),
                outgoing,
                incoming,
                current: None,
                sequence: 1,
                offset: 0,
            },
        );
        if !operations.start_auxiliary_owned(move |mut worker| async move {
            let mut lane_task = lane_task;
            let (spec, prepared) = match plan
                .resolve(plugin.as_ref(), &signal, &mut worker, &mut lane_task)
                .await
            {
                Ok(spec) => spec,
                Err(failure) => {
                    *status.lock().expect("stdio MCP status") = Status::Settled {
                        failure: Some(failure),
                        startup_stderr: None,
                    };
                    return;
                }
            };
            let _plugin = plugin;
            run(
                SessionRun {
                    prepared,
                    spec,
                    signal,
                    capture_stderr,
                    status,
                    requests,
                    replies,
                },
                worker,
                lane_task,
            )
            .await;
        }) {
            let session = self.entries.get(&id).expect("admitted MCP session");
            session.signal.cancel();
            *session.status.lock().expect("stdio MCP status") = Status::Settled {
                failure: Some(Failure::Unavailable),
                startup_stderr: None,
            };
            self.retire_closed(id, operations, false);
            return Reply::Failed(Failure::Unavailable);
        }
        Reply::Opening
    }
}

impl Drop for Session {
    fn drop(&mut self) {
        self.signal.cancel();
    }
}

impl Session {
    fn state(&self, include_startup_stderr: bool) -> Reply {
        match &*self.status.lock().expect("stdio MCP status") {
            Status::Opening | Status::Ready if self.signal.is_cancelled() => Reply::Closing,
            Status::Opening => Reply::Opening,
            Status::Ready => Reply::Ready,
            Status::Settled {
                failure: Some(failure),
                startup_stderr: Some(stderr),
            } if include_startup_stderr => Reply::StartupFailed {
                failure: *failure,
                stderr: stderr.clone(),
            },
            Status::Settled { failure, .. } => {
                failure.map_or(Reply::Closed { stderr: None }, Reply::Failed)
            }
        }
    }

    fn send(&self, encoded: &str) -> Reply {
        let result = if encoded.len() <= MAX_SEND_BYTES.div_ceil(3) * 4 {
            STANDARD.decode(encoded).ok().filter(|bytes| {
                bytes.len() <= MAX_SEND_BYTES
                    && !bytes.contains(&b'\n')
                    && !bytes.contains(&b'\r')
                    && serde_json::from_slice::<serde::de::IgnoredAny>(bytes).is_ok()
            })
        } else {
            None
        };
        let Some(message) = result else {
            return Reply::Failed(Failure::Invalid);
        };
        if self.signal.is_cancelled()
            || !matches!(
                *self.status.lock().expect("stdio MCP status"),
                Status::Ready
            )
        {
            return Reply::Failed(Failure::Unavailable);
        }
        match self.outgoing.try_send(message) {
            Ok(()) => Reply::Queued,
            Err(mpsc::error::TrySendError::Full(_)) => Reply::Failed(Failure::Capacity),
            Err(mpsc::error::TrySendError::Closed(_)) => Reply::Failed(Failure::Unavailable),
        }
    }

    fn receive(&mut self, sequence: u64, offset: u64) -> Reply {
        if self.sequence != sequence || self.offset as u64 != offset {
            return Reply::Failed(Failure::Invalid);
        }
        if self.current.is_none() {
            self.current = match self.incoming.try_recv() {
                Ok(message) => Some(message),
                Err(mpsc::error::TryRecvError::Empty) => return Reply::Pending,
                Err(mpsc::error::TryRecvError::Disconnected) => return self.state(false),
            };
        }
        let Some(current) = &self.current else {
            return Reply::Pending;
        };
        let end = (self.offset + MAX_RAW_CHUNK_BYTES).min(current.len());
        let data_base64 = STANDARD.encode(&current[self.offset..end]);
        let last = end == current.len();
        if last {
            self.current = None;
            self.sequence = self.sequence.checked_add(1).expect("stdio MCP sequence");
            self.offset = 0;
        } else {
            self.offset = end;
        }
        Reply::Page {
            sequence: sequence.into(),
            offset: offset.into(),
            data_base64,
            last,
        }
    }
}

enum LaunchPlan {
    Ready(
        InteractiveProcessSpec,
        Option<managed_python::PreparedPythonPackage>,
    ),
    Python(Box<managed_python::Catalog>, String, String),
}

impl LaunchPlan {
    async fn resolve(
        self,
        plugin: Option<&plugin_packages::LaunchBinding>,
        signal: &ProcessSignal,
        worker: &mut WorkerGuard,
        lane_task: &mut LaneTask,
    ) -> Result<
        (
            InteractiveProcessSpec,
            Option<managed_python::PreparedPythonPackage>,
        ),
        Failure,
    > {
        match self {
            Self::Ready(spec, package) => Ok((spec, package)),
            Self::Python(python, authority, name) => {
                let plugin = plugin.ok_or(Failure::Invalid)?;
                worker.physical_settlement(false);
                lane_task.proven = false;
                let prepared = python
                    .plugin_launch(plugin, &authority, name, signal.clone())
                    .await;
                lane_task.proven = !matches!(
                    prepared,
                    Err(managed_python::PythonToolError::Unconfirmed(_))
                );
                worker.physical_settlement(lane_task.proven);
                prepared
                    .map(|(spec, package)| (spec, Some(package)))
                    .map_err(|_| {
                        if lane_task.proven {
                            Failure::Spawn
                        } else {
                            Failure::SettlementUnconfirmed
                        }
                    })
            }
        }
    }
}

fn launch_parameters(
    launch: Launch,
    operations: &Operations,
    python: &managed_python::Catalog,
    plugin: Option<&plugin_packages::LaunchBinding>,
) -> Result<LaunchPlan, Failure> {
    if launch.args.len() > 128
        || launch.environment.len() > 128
        || operations.workspace_root().verify().is_err()
    {
        return Err(Failure::Invalid);
    }
    if matches!(
        &launch.root,
        McpLaunchRoot::ManagedPython(_) | McpLaunchRoot::PluginPython { .. }
    ) && (!launch.program.as_os_str().is_empty()
        || !launch.args.is_empty()
        || !launch.environment.is_empty()
        || !launch.cwd.as_os_str().is_empty())
    {
        return Err(Failure::Invalid);
    }
    if let McpLaunchRoot::PluginPython { plugin, name } = &launch.root {
        managed_python::validate_identifier(name).map_err(|_| Failure::Invalid)?;
        return Ok(LaunchPlan::Python(
            Box::new(python.clone()),
            plugin.authority.clone(),
            name.clone(),
        ));
    }
    if let McpLaunchRoot::ManagedPython(source) = &launch.root {
        return python
            .prepared_launch(source, operations)
            .map(|(spec, package)| LaunchPlan::Ready(spec, Some(package)))
            .ok_or(Failure::Invalid);
    }
    if matches!(launch.root, McpLaunchRoot::Plugin(_)) {
        return plugin_packages::launch_spec(plugin.ok_or(Failure::Invalid)?, launch)
            .map(|spec| LaunchPlan::Ready(spec, None));
    }
    if launch
        .cwd
        .components()
        .any(|part| !matches!(part, Component::Normal(_)))
    {
        return Err(Failure::Invalid);
    }
    operations
        .workspace_root()
        .descend(&launch.cwd)
        .and_then(|directory| directory.verify())
        .map_err(|_| Failure::Invalid)?;
    let cwd = operations.workspace().join(&launch.cwd);
    let args = client_arguments(
        operations.workspace_root(),
        operations.workspace(),
        &launch.program,
        launch.args,
    )
    .ok_or(Failure::Invalid)?;
    let program = client_program(
        operations.workspace_root(),
        operations.workspace(),
        &launch.cwd,
        launch.program,
    )
    .ok_or(Failure::Invalid)?;
    Ok(LaunchPlan::Ready(
        InteractiveProcessSpec {
            cwd,
            program,
            args,
            environment: launch.environment.into_iter().collect(),
        },
        None,
    ))
}

fn client_program(
    root: &rustx_confined_fs::PackageDirectory,
    workspace: &std::path::Path,
    cwd: &std::path::Path,
    program: std::path::PathBuf,
) -> Option<std::path::PathBuf> {
    let bytes = program.as_os_str().as_encoded_bytes();
    if bytes.is_empty()
        || bytes.contains(&0)
        || program
            .to_str()
            .is_some_and(rustx_execution_protocol::mcp::foreign_stdio_path)
        || program
            .components()
            .any(|part| part == Component::ParentDir)
    {
        return None;
    }
    let relative = if program.is_absolute() {
        let Ok(path) = program.strip_prefix(workspace) else {
            return std::fs::metadata(&program)
                .ok()?
                .is_file()
                .then_some(program);
        };
        path.to_path_buf()
    } else if bytes.contains(&b'/') || program.starts_with(".") {
        cwd.join(program)
    } else {
        return Some(program);
    };
    let normalized = relative
        .components()
        .filter_map(|part| match part {
            Component::Normal(name) => Some(name),
            _ => None,
        })
        .collect::<std::path::PathBuf>();
    let resolved = root.resolve_resource(workspace, &normalized).ok()?.entry?;
    resolved
        .metadata
        .is_file
        .then(|| workspace.join(resolved.relative_path))
}

fn client_arguments(
    root: &rustx_confined_fs::PackageDirectory,
    workspace: &std::path::Path,
    program: &std::path::Path,
    args: Vec<String>,
) -> Option<Vec<String>> {
    use rustx_execution_protocol::{EntryKind, mcp::StdioPathKind};

    for arg in rustx_execution_protocol::mcp::stdio_argument_paths(program, &args) {
        let arg = arg.ok()?;
        let path = Path::new(arg.value);
        let existing = || existing_argument(root, workspace, path).ok();
        let admitted = match arg.kind {
            StdioPathKind::Input => existing()?.is_some(),
            StdioPathKind::Directory => existing()? == Some(EntryKind::Directory),
            StdioPathKind::CommonJs => commonjs_input_exists(root, workspace, path, existing()?)?,
            StdioPathKind::OptionalInput => optional_argument_is_admitted(root, workspace, path),
            StdioPathKind::WritableLeaf => {
                existing()?.is_some() || writable_parent(root, workspace, path)
            }
        };
        if !admitted {
            return None;
        }
    }
    Some(args)
}

fn existing_argument(
    root: &rustx_confined_fs::PackageDirectory,
    workspace: &Path,
    path: &Path,
) -> io::Result<Option<rustx_execution_protocol::EntryKind>> {
    use rustx_execution_protocol::EntryKind;

    if !path.is_absolute() || path.components().any(|part| part == Component::ParentDir) {
        return Err(io::ErrorKind::InvalidInput.into());
    }
    let classify = |is_file, is_directory| {
        if is_file {
            EntryKind::RegularFile
        } else if is_directory {
            EntryKind::Directory
        } else {
            EntryKind::Other
        }
    };
    if path == workspace {
        root.verify()?;
        return Ok(Some(EntryKind::Directory));
    }
    if let Ok(relative) = path.strip_prefix(workspace) {
        if let Some(entry) = root.resolve_resource(workspace, relative)?.entry {
            return Ok(Some(classify(
                entry.metadata.is_file,
                entry.metadata.is_directory,
            )));
        }
        return match std::fs::symlink_metadata(path) {
            Ok(_) => Err(io::ErrorKind::PermissionDenied.into()),
            Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(None),
            Err(error) => Err(error),
        };
    }
    match std::fs::symlink_metadata(path) {
        Ok(_) => {
            let metadata = std::fs::metadata(path)?;
            Ok(Some(classify(metadata.is_file(), metadata.is_dir())))
        }
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(error) => Err(error),
    }
}

fn optional_argument_is_admitted(
    root: &rustx_confined_fs::PackageDirectory,
    workspace: &Path,
    path: &Path,
) -> bool {
    if !path.is_absolute() || path.components().any(|part| part == Component::ParentDir) {
        return false;
    }
    if path == workspace {
        return root.verify().is_ok();
    }
    let Ok(relative) = path.strip_prefix(workspace) else {
        return existing_argument(root, workspace, path).is_ok();
    };
    root.resolve_resource(workspace, relative)
        .is_ok_and(|resolution| {
            resolution.entry.is_some()
                || resolution.unresolved_path.is_some_and(|unresolved| {
                    root.entry_metadata(&unresolved)
                        .is_err_and(|error| error.kind() == io::ErrorKind::NotFound)
                })
        })
}

fn commonjs_input_exists(
    root: &rustx_confined_fs::PackageDirectory,
    workspace: &Path,
    path: &Path,
    exact: Option<rustx_execution_protocol::EntryKind>,
) -> Option<bool> {
    use rustx_execution_protocol::EntryKind;

    if exact == Some(EntryKind::RegularFile) {
        return Some(true);
    }
    for extension in [".js", ".json", ".node"] {
        let mut candidate = path.as_os_str().to_owned();
        candidate.push(extension);
        if existing_argument(root, workspace, Path::new(&candidate)).ok()?
            == Some(EntryKind::RegularFile)
        {
            return Some(true);
        }
    }
    Some(exact == Some(EntryKind::Directory))
}

fn writable_parent(
    root: &rustx_confined_fs::PackageDirectory,
    workspace: &std::path::Path,
    path: &std::path::Path,
) -> bool {
    let Some(parent) = path.parent() else {
        return false;
    };
    let parent = if let Ok(relative) = parent.strip_prefix(workspace) {
        if relative.as_os_str().is_empty() {
            if root.verify().is_err() {
                return false;
            }
            workspace.to_path_buf()
        } else {
            let Some(entry) = root
                .resolve_resource(workspace, relative)
                .ok()
                .and_then(|result| result.entry)
            else {
                return false;
            };
            if !entry.metadata.is_directory {
                return false;
            }
            workspace.join(entry.relative_path)
        }
    } else {
        parent.to_path_buf()
    };
    std::fs::metadata(&parent).is_ok_and(|metadata| metadata.is_dir())
        && nix::unistd::access(
            &parent,
            nix::unistd::AccessFlags::W_OK | nix::unistd::AccessFlags::X_OK,
        )
        .is_ok()
}

struct SessionRun {
    prepared: Option<managed_python::PreparedPythonPackage>,
    spec: InteractiveProcessSpec,
    signal: ProcessSignal,
    capture_stderr: Arc<AtomicBool>,
    status: Arc<Mutex<Status>>,
    requests: mpsc::Receiver<Vec<u8>>,
    replies: mpsc::Sender<Vec<u8>>,
}

struct PhysicalRun {
    process: SupervisedInteractiveProcess,
    failure: Option<Failure>,
    proven: bool,
}

async fn run_physical_process(
    spec: InteractiveProcessSpec,
    signal: &ProcessSignal,
    status: &Mutex<Status>,
    requests: mpsc::Receiver<Vec<u8>>,
    replies: &mpsc::Sender<Vec<u8>>,
    mut worker: WorkerGuard,
    mut lane_task: LaneTask,
) -> Option<PhysicalRun> {
    worker.physical_settlement(false);
    lane_task.proven = false;
    let Ok(mut process) = SupervisedInteractiveProcess::spawn_cancellable(spec, signal.clone())
    else {
        worker.physical_settlement(true);
        lane_task.proven = true;
        return None;
    };
    let failure = if let (Some(stdout), Some(stdin)) = (process.stdout.take(), process.stdin.take())
    {
        *status.lock().expect("stdio MCP status") = Status::Ready;
        transfer(stdout, stdin, requests, replies, signal).await
    } else {
        Some(Failure::Transport)
    };
    process.request_shutdown();
    let proven = process.wait_for_settlement().await.is_ok();
    worker.physical_settlement(proven);
    lane_task.proven = proven;
    Some(PhysicalRun {
        process,
        failure,
        proven,
    })
}

async fn run(session: SessionRun, worker: WorkerGuard, lane_task: LaneTask) {
    let Ok(marker) = session
        .prepared
        .as_ref()
        .map(managed_python::PreparedPythonPackage::launch_marker)
        .transpose()
    else {
        *session.status.lock().expect("stdio MCP status") = Status::Settled {
            failure: Some(Failure::Unavailable),
            startup_stderr: None,
        };
        return;
    };
    let outcome = run_physical_process(
        session.spec,
        &session.signal,
        &session.status,
        session.requests,
        &session.replies,
        worker,
        lane_task,
    )
    .await;
    if outcome.as_ref().is_none_or(|run| run.proven)
        && let Some(marker) = marker
    {
        let _ = std::fs::remove_file(marker);
    }
    let Some(PhysicalRun {
        process,
        failure,
        proven,
    }) = outcome
    else {
        *session.status.lock().expect("stdio MCP status") = Status::Settled {
            failure: Some(Failure::Unavailable),
            startup_stderr: None,
        };
        return;
    };
    let spawn_failed = proven && process.spawn_failed();
    let want_stderr = proven
        && (spawn_failed || failure.is_some() || session.capture_stderr.load(Ordering::Acquire));
    let startup_stderr = if want_stderr {
        let cutoff = tokio::time::Instant::now() + STARTUP_STDERR_BUDGET;
        Some(
            process
                .complete_stderr_by(cutoff)
                .await
                .filter(|text| text.len() <= MAX_STARTUP_STDERR_BYTES)
                .map_or(StartupStderr::Incomplete, |text| StartupStderr::Complete {
                    text,
                }),
        )
    } else {
        None
    };
    *session.status.lock().expect("stdio MCP status") = Status::Settled {
        failure: if !proven {
            Some(Failure::SettlementUnconfirmed)
        } else if spawn_failed {
            Some(Failure::Spawn)
        } else {
            failure
        },
        startup_stderr,
    };
}

enum LineFrame {
    Record(Vec<u8>),
    InvalidRecord,
    Eof,
}

async fn read_json_line<R: tokio::io::AsyncRead + Unpin>(
    reader: &mut BufReader<R>,
    line_buf: &mut Vec<u8>,
    limit: usize,
) -> LineFrame {
    loop {
        let remaining = limit.saturating_add(1).saturating_sub(line_buf.len());
        let read = (&mut *reader)
            .take(remaining as u64)
            .read_until(b'\n', line_buf)
            .await;
        match read {
            Ok(0) | Err(_) => return LineFrame::Eof,
            Ok(_) => {
                if line_buf.len() > limit {
                    return LineFrame::InvalidRecord;
                }
                if line_buf.last() != Some(&b'\n') {
                    return LineFrame::Eof;
                }
            }
        }
        let line = line_buf
            .strip_suffix(b"\n")
            .unwrap_or(line_buf)
            .strip_suffix(b"\r")
            .unwrap_or_else(|| line_buf.strip_suffix(b"\n").unwrap_or(line_buf));
        if line.is_empty() {
            line_buf.clear();
            continue;
        }
        let json = line.strip_prefix(b"\xEF\xBB\xBF").unwrap_or(line);
        let valid_json = serde_json::from_slice::<serde::de::IgnoredAny>(json).is_ok();
        if !valid_json {
            line_buf.clear();
            continue;
        }
        let record = line.to_vec();
        line_buf.clear();
        return LineFrame::Record(record);
    }
}

async fn transfer(
    stdout: tokio::process::ChildStdout,
    stdin: tokio::process::ChildStdin,
    mut requests: mpsc::Receiver<Vec<u8>>,
    replies: &mpsc::Sender<Vec<u8>>,
    signal: &ProcessSignal,
) -> Option<Failure> {
    let mut reader = BufReader::new(stdout);
    let mut line_buf = Vec::new();
    let stdin = Arc::new(tokio::sync::Mutex::new(stdin));
    let mut sending: Option<BoxFuture<'static, Result<(), Option<Failure>>>> = None;
    let mut pending = None;
    loop {
        tokio::select! {
            biased;
            () = signal.cancelled() => return None,
            sent = poll_send(sending.as_mut()), if sending.is_some() => {
                if let Err(failure) = sent {
                    return failure;
                }
                sending = None;
            }
            capacity = replies.reserve(), if pending.is_some() => {
                let Ok(capacity) = capacity else { return None; };
                capacity.send(pending.take().expect("buffered response"));
            }
            message = requests.recv(), if sending.is_none() => {
                let message = message?;
                let writer = stdin.clone();
                sending = Some(Box::pin(async move {
                    let write = async {
                        let mut guard = writer.lock().await;
                        guard.write_all(&message).await?;
                        guard.write_all(b"\n").await?;
                        guard.flush().await
                    };
                    match tokio::time::timeout(SEND_BUDGET, write).await {
                        Ok(Ok(())) => Ok(()),
                        _ => Err(Some(Failure::Transport)),
                    }
                }));
            }
            frame = read_json_line(&mut reader, &mut line_buf, MAX_RECORD_BYTES), if pending.is_none() => match frame {
                LineFrame::Record(bytes) => pending = Some(bytes),
                LineFrame::InvalidRecord => return Some(Failure::InvalidRecord),
                LineFrame::Eof => return Some(Failure::Transport),
            },
        }
    }
}

async fn poll_send<F: Future>(sending: Option<F>) -> F::Output {
    match sending {
        Some(sending) => sending.await,
        None => std::future::pending().await,
    }
}

#[cfg(test)]
mod identity_tests {
    use super::*;
    use rustx_execution_protocol::{
        Admission, ClientInstanceId, EnvironmentId, Generation, PROTOCOL_VERSION, SessionId,
        process::ServerIncarnation,
    };

    fn fixture(
        workspace: &Path,
    ) -> (
        Arc<Operations>,
        managed_python::Catalog,
        ProcessOperationKey,
    ) {
        let key = ProcessOperationKey {
            incarnation: ServerIncarnation::generate(),
            session: SessionId::new("session"),
            instance: ClientInstanceId::new("client"),
            generation: Generation::try_from(1_u64).unwrap(),
            operation: OperationId::new(),
        };
        let operations = Operations::new(Admission {
            version: PROTOCOL_VERSION,
            server_incarnation: key.incarnation,
            session: key.session.clone(),
            environment: EnvironmentId::new("env"),
            instance: key.instance.clone(),
            generation: key.generation,
            workspace: workspace.to_owned(),
        })
        .unwrap();
        (
            Arc::new(operations),
            managed_python::Catalog::new(workspace),
            key,
        )
    }

    fn open(key: &ProcessOperationKey, source: &str) -> Request {
        Request::Open {
            key: key.clone(),
            source_id: source.into(),
            launch: Launch {
                program: "/bin/cat".into(),
                args: Vec::new(),
                cwd: std::path::PathBuf::new(),
                environment: std::collections::BTreeMap::new(),
                root: McpLaunchRoot::Workspace,
            },
        }
    }

    fn park(sessions: &mut Sessions, key: &ProcessOperationKey) -> Arc<Mutex<Status>> {
        let Request::Open {
            source_id, launch, ..
        } = open(key, "source")
        else {
            unreachable!()
        };
        let status = Arc::new(Mutex::new(Status::Opening));
        sessions.entries.insert(
            key.operation,
            Session {
                fingerprint: Sha256::digest(serde_json::to_vec(&(source_id, launch)).unwrap())
                    .into(),
                signal: ProcessSignal::new(),
                capture_stderr: Arc::new(AtomicBool::new(false)),
                status: status.clone(),
                outgoing: mpsc::channel(1).0,
                incoming: mpsc::channel(1).1,
                current: None,
                sequence: 1,
                offset: 0,
            },
        );
        status
    }

    #[test]
    fn late_close_reclaims_only_proven_sessions_and_replays_beyond_4096() {
        let dir = tempfile::tempdir().unwrap();
        let (ops, python, first) = fixture(dir.path());
        let mut sessions = Sessions::default();
        let exchange =
            |sessions: &mut Sessions, request| sessions.exchange(request, &ops, &python).reply;
        let status = park(&mut sessions, &first);
        let close = Request::Close {
            key: first.clone(),
            capture_stderr: false,
        };
        assert_eq!(exchange(&mut sessions, close.clone()), Reply::Closing);
        assert_eq!(
            exchange(&mut sessions, open(&first, "source")),
            Reply::Closing
        );
        assert!(ops.identities().mcp(first.operation).unwrap().is_none());
        *status.lock().unwrap() = Status::Settled {
            failure: Some(Failure::Transport),
            startup_stderr: None,
        };
        let mut abandoned = first.clone();
        abandoned.operation = OperationId::new();
        assert_eq!(
            exchange(
                &mut sessions,
                Request::Close {
                    key: abandoned.clone(),
                    capture_stderr: false,
                }
            ),
            Reply::Failed(Failure::Unavailable)
        );
        assert_eq!(
            exchange(&mut sessions, open(&abandoned, "source")),
            Reply::Failed(Failure::Unavailable)
        );
        assert_eq!(
            exchange(&mut sessions, open(&abandoned, "other")),
            Reply::Failed(Failure::Invalid)
        );
        assert!(sessions.entries.is_empty());
        for _ in 0..4097 {
            let mut key = first.clone();
            key.operation = OperationId::new();
            *park(&mut sessions, &key).lock().unwrap() = Status::Settled {
                failure: None,
                startup_stderr: None,
            };
            assert_eq!(
                exchange(
                    &mut sessions,
                    Request::Close {
                        key,
                        capture_stderr: false,
                    }
                ),
                Reply::Closed { stderr: None }
            );
        }
        sessions.bind_lane(ops.auxiliary_signal());
        assert_eq!(
            exchange(&mut sessions, open(&first, "source")),
            Reply::Failed(Failure::Transport)
        );
        assert_eq!(
            exchange(&mut sessions, open(&first, "other")),
            Reply::Failed(Failure::Invalid)
        );
        assert_eq!(
            exchange(&mut sessions, close),
            Reply::Failed(Failure::Transport)
        );
        assert!(sessions.entries.is_empty());
        let mut next = first;
        next.operation = OperationId::new();
        assert_eq!(
            exchange(&mut sessions, open(&next, "source")),
            Reply::Opening
        );
        sessions.lane.cancel();
        ops.shutdown().unwrap();
    }

    #[test]
    fn unproven_close_and_failed_retirement_keep_the_owner() {
        let dir = tempfile::tempdir().unwrap();
        let (ops, python, key) = fixture(dir.path());
        let mut sessions = Sessions::default();
        let status = park(&mut sessions, &key);
        let close = || Request::Close {
            key: key.clone(),
            capture_stderr: false,
        };
        *status.lock().unwrap() = Status::Settled {
            failure: Some(Failure::SettlementUnconfirmed),
            startup_stderr: None,
        };
        assert_eq!(
            sessions.exchange(close(), &ops, &python).reply,
            Reply::Failed(Failure::SettlementUnconfirmed)
        );
        assert!(sessions.entries.contains_key(&key.operation));
        assert!(ops.identities().mcp(key.operation).unwrap().is_none());
        let mut other = key.clone();
        other.operation = OperationId::new();
        *park(&mut sessions, &other).lock().unwrap() = Status::Settled {
            failure: None,
            startup_stderr: None,
        };
        ops.identities().refuse_writes();
        let failure = sessions
            .exchange(
                Request::Close {
                    key: other.clone(),
                    capture_stderr: false,
                },
                &ops,
                &python,
            )
            .reply;
        assert_eq!(failure, Reply::Failed(Failure::IdentityStorageUnavailable));
        assert!(!failure.proves_close());
        assert_eq!(sessions.entries.len(), 2);
        other.operation = OperationId::new();
        assert_eq!(
            sessions
                .exchange(open(&other, "source"), &ops, &python)
                .reply,
            Reply::Failed(Failure::IdentityStorageUnavailable)
        );
        assert_eq!(sessions.entries.len(), 2);
        ops.shutdown().unwrap();
    }

    #[tokio::test]
    async fn bounded_line_reader_skips_noise_and_rejects_oversized_records() {
        let input =
            b"not json noise\n\xEF\xBB\xBF\n\n\xEF\xBB\xBF{\"jsonrpc\":\"2.0\",\"id\":1}\r\n";
        let mut reader = BufReader::new(&input[..]);
        let mut line_buf = Vec::new();
        let LineFrame::Record(record) = read_json_line(&mut reader, &mut line_buf, 64).await else {
            panic!("expected valid JSON record");
        };
        assert_eq!(record, b"\xEF\xBB\xBF{\"jsonrpc\":\"2.0\",\"id\":1}");
        assert!(matches!(
            read_json_line(&mut reader, &mut line_buf, 64).await,
            LineFrame::Eof
        ));

        let oversized = b"{\"a\":\"1234567890\"}\n";
        let mut reader = BufReader::new(&oversized[..]);
        line_buf.clear();
        assert!(matches!(
            read_json_line(&mut reader, &mut line_buf, 8).await,
            LineFrame::InvalidRecord
        ));
    }
}

#[cfg(test)]
mod launch_tests {
    use std::os::unix::fs::symlink;
    use std::path::{Path, PathBuf};

    use super::{client_arguments, client_program};

    #[test]
    fn client_accepts_named_shell_options_and_url_inputs() {
        let temp = tempfile::tempdir().unwrap();
        let workspace = temp.path().canonicalize().unwrap();
        let root = rustx_confined_fs::PackageDirectory::open(&workspace).unwrap();
        let script = workspace.join("server.sh");
        std::fs::write(&script, "exit 0").unwrap();
        let args = vec![
            "-O".into(),
            "extglob".into(),
            script.into_os_string().into_string().unwrap(),
        ];
        assert_eq!(
            client_arguments(&root, &workspace, Path::new("/bin/bash"), args.clone()),
            Some(args)
        );
        let python_args = vec![
            "--check-hash-based-pycs".into(),
            "always".into(),
            workspace.join("server.py").display().to_string(),
        ];
        assert!(
            client_arguments(&root, &workspace, Path::new("python3"), python_args.clone())
                .is_none()
        );
        std::fs::write(workspace.join("server.py"), "pass").unwrap();
        assert_eq!(
            client_arguments(&root, &workspace, Path::new("python3"), python_args.clone()),
            Some(python_args)
        );
        for args in [
            vec!["server.py".into()],
            vec!["--".into(), "server.py".into()],
            vec!["-u".into(), "server.py".into()],
        ] {
            assert!(client_arguments(&root, &workspace, Path::new("python3"), args).is_none());
        }
        let ambiguous = vec!["--unknown".into(), "opaque".into(), "server.py".into()];
        assert_eq!(
            client_arguments(&root, &workspace, Path::new("python3"), ambiguous.clone()),
            Some(ambiguous)
        );
        let urls = vec![
            "--input".into(),
            "https://example.test/feed".into(),
            "--input=https://example.test/two".into(),
        ];
        assert_eq!(
            client_arguments(&root, &workspace, Path::new("feed"), urls.clone()),
            Some(urls)
        );
    }

    #[test]
    fn generic_input_options_preserve_presets_but_check_explicit_paths() {
        let temp = tempfile::tempdir().unwrap();
        let workspace = temp.path().canonicalize().unwrap();
        let root = rustx_confined_fs::PackageDirectory::open(&workspace).unwrap();
        let presets = vec![
            "--config=production".into(),
            "--input".into(),
            "production".into(),
        ];
        assert_eq!(
            client_arguments(&root, &workspace, Path::new("fixture"), presets.clone()),
            Some(presets)
        );
        let input = workspace.join("input.json");
        let args = vec![
            "--config=production".into(),
            "--input".into(),
            input.display().to_string(),
        ];
        assert!(client_arguments(&root, &workspace, Path::new("fixture"), args.clone()).is_none());
        std::fs::write(input, "fixture").unwrap();
        assert_eq!(
            client_arguments(&root, &workspace, Path::new("fixture"), args.clone()),
            Some(args)
        );
    }

    #[test]
    #[allow(clippy::too_many_lines)]
    fn path_valued_programs_stay_in_the_client_workspace() {
        let temporary = tempfile::tempdir().unwrap();
        let base = temporary.path().canonicalize().unwrap();
        let workspace = base.join("workspace");
        let commands = workspace.join("commands");
        std::fs::create_dir_all(&commands).unwrap();
        let executable = commands.join("peer");
        std::fs::write(&executable, "authorized").unwrap();
        std::fs::write(base.join("external"), "outside").unwrap();
        symlink("peer", commands.join("linked")).unwrap();
        symlink("../../external", commands.join("outside")).unwrap();
        let root = rustx_confined_fs::PackageDirectory::open(&workspace).unwrap();
        let resolve =
            |name: PathBuf| client_program(&root, &workspace, Path::new("commands"), name);

        assert_eq!(resolve("./linked".into()), Some(executable.clone()));
        assert_eq!(resolve(commands.join("linked")), Some(executable));
        assert_eq!(resolve("./outside".into()), None);
        assert_eq!(resolve(commands.join("outside")), None);
        assert_eq!(resolve("../../external".into()), None);
        assert_eq!(resolve(workspace.join("../external")), None);
        assert_eq!(resolve("/bin/sh".into()), Some("/bin/sh".into()));
        assert_eq!(resolve("sh".into()), Some("sh".into()));
        assert_eq!(resolve(base.join("missing")), None);
        let args = vec![format!("--config={}", commands.join("peer").display())];
        assert_eq!(
            client_arguments(&root, &workspace, Path::new("fixture"), args.clone()),
            Some(args)
        );
        assert!(
            client_arguments(
                &root,
                &workspace,
                Path::new("python3"),
                vec![base.join("missing.py").display().to_string()]
            )
            .is_none()
        );
        assert!(
            client_arguments(
                &root,
                &workspace,
                Path::new("fixture"),
                vec![base.join("missing.py").display().to_string()]
            )
            .is_some()
        );
        assert!(
            client_arguments(
                &root,
                &workspace,
                Path::new("fixture"),
                vec!["./relative.py".into()]
            )
            .is_none()
        );
        assert!(
            client_arguments(
                &root,
                &workspace,
                Path::new("/bin/sh"),
                vec!["-c".into(), "printf 'x/y'".into()]
            )
            .is_some()
        );
        for program in ["/bin/sh", "/usr/bin/env"] {
            for flag in ["-lc", "-ic"] {
                let args = if program.ends_with("env") {
                    vec!["bash".into(), flag.into(), "exec /some/server.py".into()]
                } else {
                    vec![flag.into(), "exec /some/server.py".into()]
                };
                assert_eq!(
                    client_arguments(&root, &workspace, Path::new(program), args.clone()),
                    Some(args)
                );
            }
        }
        for path in [commands.join("new.log"), base.join("new.log")] {
            let args = vec![format!("--log-file={}", path.display())];
            assert_eq!(
                client_arguments(&root, &workspace, Path::new("fixture"), args.clone()),
                Some(args)
            );
        }
        let missing_parent = base.join("absent/new.log");
        assert!(
            client_arguments(
                &root,
                &workspace,
                Path::new("fixture"),
                vec![format!("--log-file={}", missing_parent.display())]
            )
            .is_none()
        );
        assert!(
            client_arguments(
                &root,
                &workspace,
                Path::new("fixture"),
                vec![format!("--config={}", base.join("missing.toml").display())]
            )
            .is_none()
        );
        assert!(
            client_arguments(
                &root,
                &workspace,
                Path::new("fixture"),
                vec!["--input".into(), base.join("missing").display().to_string()]
            )
            .is_none()
        );
        assert!(
            client_arguments(
                &root,
                &workspace,
                Path::new("python3"),
                vec!["-m".into(), "package.server".into()]
            )
            .is_some()
        );
        assert!(
            client_arguments(
                &root,
                &workspace,
                Path::new("/usr/bin/env"),
                vec!["python3".into(), "-c".into(), "print('x/y')".into()]
            )
            .is_some()
        );
    }
}
