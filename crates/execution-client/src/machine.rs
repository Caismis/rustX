//! Data and control ownership for Session contexts on one Client.

use std::collections::HashMap;
use std::io;
use std::os::unix::fs::MetadataExt as _;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, mpsc};
use std::time::{Duration, Instant};

use rustx_confined_fs::PackageDirectory;
use rustx_execution_protocol::machine::{
    ContextId, DirectoryIdentity, MachineAdmission, MachinePaths, MachineRequest, ResolvedDirectory,
};
use rustx_execution_protocol::transport::{EncodedRecord, PAGE_REQUEST_TIMEOUT, encode_record};
use rustx_execution_protocol::{
    Admission, ClientReply, ClientRequest, Generation, ReadError, SessionId, TreeControl,
    TreeProgress,
};
use rustx_execution_transport::RecordChannel;

#[cfg(test)]
use super::ClientControlWorker;
use super::{
    CLIENT_TEARDOWN_BUDGET, ClientRevocation, DataState, browse, changes, managed_python, mcp,
    mcp_environment, mutation, process, read_error, saves, skill_worker, skills, watch,
};

pub(super) struct ContextControl {
    pub(super) operations: Arc<process::Operations>,
    pub(super) arbitration: Arc<mutation::Arbitration>,
    pub(super) watches: Arc<watch::Watches>,
    saves: Arc<Mutex<saves::Saves>>,
    python: managed_python::SourceCleanup,
    mcp: Arc<mcp::Lane>,
    closing: AtomicBool,
}

impl ContextControl {
    fn fence_lane(&self) {
        self.arbitration.request_revoke();
        self.mcp.cancel();
    }

    fn stop(&self) {
        self.closing.store(true, Ordering::Release);
        self.fence_lane();
        self.operations.revoke();
    }

    fn settle(&self, cutoff: Instant) -> bool {
        let grants = self.arbitration.revoke_by(cutoff);
        let watches = self.watches.shutdown();
        let mcp = self.mcp.settle_by(cutoff);
        let processes = self
            .operations
            .finish_revocation(cutoff.saturating_duration_since(Instant::now()));
        let python = self.python.close();
        let saves = saves::Saves::close_by(&self.saves, cutoff);
        grants && watches && mcp && processes.is_ok() && python && saves
    }
}

#[derive(Default)]
pub(super) struct Contexts(Mutex<HashMap<ContextId, Arc<ContextControl>>>);

impl Contexts {
    fn snapshot(&self) -> Vec<Arc<ContextControl>> {
        self.0
            .lock()
            .expect("execution contexts")
            .values()
            .cloned()
            .collect()
    }

    pub(super) fn get(&self, id: &ContextId) -> Option<Arc<ContextControl>> {
        self.0
            .lock()
            .expect("execution contexts")
            .get(id)
            .filter(|context| !context.closing.load(Ordering::Acquire))
            .cloned()
    }

    pub(super) fn stop(&self) {
        for context in self.snapshot() {
            context.stop();
        }
    }

    pub(super) fn fence_lane(&self) {
        for context in self.snapshot() {
            context.fence_lane();
        }
    }

    pub(super) fn settle(&self, cutoff: Instant) -> bool {
        let contexts = self.snapshot();
        for context in &contexts {
            context.stop();
        }
        let mut settled = true;
        for context in contexts {
            settled &= context.settle(cutoff);
        }
        settled
    }

    pub(super) fn maintain(&self, stop: &mpsc::Receiver<()>) {
        while let Err(mpsc::RecvTimeoutError::Timeout) =
            stop.recv_timeout(Duration::from_millis(250))
        {
            for context in self.snapshot() {
                if let Ok(mut saves) = context.saves.try_lock() {
                    saves.reap_expired(Instant::now());
                }
            }
        }
    }
}

struct Context {
    control: Arc<ContextControl>,
    data: DataState,
    writes: Option<mutation::Writes>,
}

impl Context {
    fn new(
        admission: Admission,
        plugin_access: skills::PluginAccess,
        expected: Option<DirectoryIdentity>,
        budget: mutation::WriteBudget,
    ) -> Result<Self, ReadError> {
        let workspace = &admission.workspace;
        if !browse::absolute(workspace) {
            return Err(ReadError::Invalid);
        }
        let operations = Arc::new(
            process::Operations::new(admission.clone()).map_err(|error| read_error(&error))?,
        );
        let root = operations.workspace_root();
        check_identity(root, expected)?;
        let mut data = DataState {
            mcp: mcp::Sessions::with_packages(plugin_access),
            python: managed_python::Catalog::new(workspace),
            changes: changes::Changes::default(),
        };
        let mcp = data.mcp.bind_lane(operations.auxiliary_signal());
        let control = Arc::new(ContextControl {
            operations,
            arbitration: Arc::new(mutation::Arbitration::new()),
            watches: Arc::new(watch::Watches::new()),
            mcp,
            saves: Arc::new(Mutex::new(saves::Saves::new(admission))),
            python: data.python.cleanup(),
            closing: AtomicBool::new(false),
        });
        let writes = Self::writes(&control, budget);
        Ok(Self {
            control,
            data,
            writes: Some(writes),
        })
    }

    fn writes(control: &ContextControl, budget: mutation::WriteBudget) -> mutation::Writes {
        mutation::Writes::with_budget(
            control.arbitration.clone(),
            Some(mutation::FileWritePolicy::for_workspace(
                control.operations.workspace(),
            )),
            budget,
        )
    }

    fn reset_lane(&mut self, cutoff: Instant) -> bool {
        let control = &self.control;
        let mcp = control.mcp.settle_by(cutoff);
        let watches = control.watches.shutdown();
        if !mcp || !watches {
            return false;
        }
        let old = self.writes.take().expect("live context has writes");
        let next_ticket = old.ticket_sequence();
        let budget = old.budget.clone();
        drop(old);
        let operations = control.operations.clone();
        let mcp = self.data.mcp.bind_lane(operations.auxiliary_signal());
        self.control = Arc::new(ContextControl {
            operations,
            arbitration: Arc::new(mutation::Arbitration::new()),
            watches: Arc::new(watch::Watches::new()),
            mcp,
            saves: control.saves.clone(),
            python: self.data.python.cleanup(),
            closing: AtomicBool::new(false),
        });
        let mut writes = Self::writes(&self.control, budget);
        writes.continue_ticket_sequence(next_ticket);
        self.writes = Some(writes);
        true
    }

    fn dispatch(
        &mut self,
        context_id: &ContextId,
        request: ClientRequest,
        lane: &mut DataLane<'_>,
    ) -> io::Result<ClientReply> {
        let control = &self.control;
        let operations = &control.operations;
        super::dispatch_session(
            context_id,
            request,
            operations.workspace_root(),
            &control.arbitration,
            operations,
            operations.workspace(),
            &control.watches,
            &control.saves,
            &mut self.data,
            self.writes.as_mut().expect("live context has writes"),
            lane,
        )
    }
}

pub(super) struct Machine {
    pub(super) controls: Arc<Contexts>,
    pub(super) config_watches: Arc<watch::ConfigWatcher>,
    contexts: HashMap<ContextId, Context>,
    active_generations: HashMap<SessionId, Generation>,
    /// A machine-wide high-water mark rejects retired IDs without tombstones.
    latest_generation: Option<Generation>,
    admission: MachineAdmission,
    write_budget: mutation::WriteBudget,
    paths: MachinePaths,
    grants: mcp_environment::Grants,
    pub(super) skills: Arc<Mutex<skills::UserSkills>>,
    plugin_access: skills::PluginAccess,
}

pub(super) struct DataLane<'a> {
    pub(super) arbitration: &'a Arc<mutation::Arbitration>,
    pub(super) skill_lane: &'a Arc<skill_worker::Lane>,
    pub(super) revocation: &'a ClientRevocation,
    pub(super) skills: &'a Arc<Mutex<skills::UserSkills>>,
    pub(super) tree_progress: &'a mut dyn FnMut(TreeProgress) -> io::Result<()>,
    pub(super) grants: &'a mcp_environment::Grants,
    pub(super) config_watches: &'a Arc<watch::ConfigWatcher>,
}

impl Machine {
    pub(super) fn new(
        admission: MachineAdmission,
        paths: MachinePaths,
        grants: mcp_environment::Grants,
        skills: Arc<Mutex<skills::UserSkills>>,
        plugin_access: skills::PluginAccess,
    ) -> Self {
        Self {
            controls: Arc::default(),
            config_watches: Arc::new(watch::ConfigWatcher::new()),
            contexts: HashMap::new(),
            active_generations: HashMap::new(),
            latest_generation: None,
            admission,
            write_budget: mutation::WriteBudget::default(),
            paths,
            grants,
            skills,
            plugin_access,
        }
    }

    fn resume(
        &self,
        id: &ContextId,
        workspace: &std::path::Path,
        expected: Option<DirectoryIdentity>,
    ) -> Result<(), ReadError> {
        let context = self.contexts.get(id).ok_or(ReadError::UnknownContext)?;
        if context.control.closing.load(Ordering::Acquire) {
            return Err(ReadError::UnknownContext);
        }
        let operations = &context.control.operations;
        if operations.workspace().as_os_str() != workspace.as_os_str() {
            return Err(ReadError::Conflict);
        }
        let root = operations.workspace_root();
        root.verify().map_err(|error| read_error(&error))?;
        check_identity(root, expected)
    }

    fn open(
        &mut self,
        id: ContextId,
        workspace: PathBuf,
        expected: Option<DirectoryIdentity>,
        arbitration: &mutation::Arbitration,
    ) -> Result<(), ReadError> {
        if self.contexts.contains_key(&id) {
            return self.resume(&id, &workspace, expected);
        }
        if self
            .latest_generation
            .is_some_and(|latest| id.generation <= latest)
        {
            return Err(ReadError::UnknownContext);
        }
        if self.active_generations.contains_key(&id.session) {
            // A failed close can be retried with the same ID. Its generation
            // retains ownership until cleanup actually settles.
            return Err(ReadError::Conflict);
        }
        let admission = self
            .admission
            .session(id.session.clone(), id.generation, workspace);
        let context = Context::new(
            admission,
            self.plugin_access.clone(),
            expected,
            self.write_budget.clone(),
        )?;
        // Admit under the same lock the control worker uses to snapshot the
        // revoke set. Either the worker sees this context or it never opens.
        let mut controls = self.controls.0.lock().expect("execution contexts");
        if arbitration.is_revoked() {
            return Err(ReadError::Unavailable);
        }
        controls.insert(id.clone(), context.control.clone());
        self.active_generations
            .insert(id.session.clone(), id.generation);
        self.latest_generation = Some(id.generation);
        self.contexts.insert(id, context);
        Ok(())
    }

    fn close(&mut self, id: &ContextId, cutoff: Instant) -> Result<(), ReadError> {
        let context = self.contexts.get_mut(id).ok_or(ReadError::UnknownContext)?;
        context.control.stop();
        self.config_watches.unsubscribe(id);
        drop(context.writes.take());
        if !context.control.settle(cutoff) {
            return Err(ReadError::Unavailable);
        }
        self.controls
            .0
            .lock()
            .expect("execution contexts")
            .remove(id);
        self.contexts.remove(id);
        self.active_generations.remove(&id.session);
        Ok(())
    }

    pub(super) fn reset_lane(&mut self, cutoff: Instant) -> bool {
        self.config_watches.clear();
        let mut closing = Vec::new();
        for (id, context) in &mut self.contexts {
            if context.control.closing.load(Ordering::Acquire)
                || context
                    .control
                    .operations
                    .workspace_root()
                    .verify()
                    .is_err()
            {
                closing.push(id.clone());
            } else if !context.reset_lane(cutoff) {
                return false;
            }
        }
        for id in closing {
            if self.close(&id, cutoff).is_err() {
                return false;
            }
        }
        let mut controls = self.controls.0.lock().expect("execution contexts");
        for (id, context) in &self.contexts {
            controls.insert(id.clone(), context.control.clone());
        }
        true
    }

    pub(super) fn shutdown(self) -> io::Result<()> {
        self.config_watches.shutdown();
        let mut result = Ok(());
        for (_, context) in self.contexts {
            context.control.stop();
            drop(context.writes);
            if !context
                .control
                .settle(Instant::now() + CLIENT_TEARDOWN_BUDGET)
                && result.is_ok()
            {
                result = Err(io::Error::other("unresolved execution context cleanup"));
            }
            if let Err(error) = context.control.operations.shutdown()
                && result.is_ok()
            {
                result = Err(error);
            }
        }
        result
    }

    pub(super) fn serve(
        &mut self,
        channel: &mut RecordChannel,
        arbitration: &Arc<mutation::Arbitration>,
        skill_lane: &Arc<skill_worker::Lane>,
        revocation: &ClientRevocation,
    ) -> io::Result<()> {
        loop {
            let request: MachineRequest = channel.receive(None)?;
            let mut transport_error = None;
            let encoded = self.dispatch(
                request,
                arbitration,
                skill_lane,
                revocation,
                &mut |progress| {
                    let deadline = Some(Instant::now() + PAGE_REQUEST_TIMEOUT);
                    let receipt = encode_record(&ClientReply::TreeProgress(progress))?;
                    let control = channel
                        .send(&receipt, deadline)
                        .and_then(|()| channel.receive::<TreeControl>(deadline));
                    match control {
                        Ok(control) if control.steps == progress.steps => {
                            if control.proceed {
                                Ok(())
                            } else {
                                Err(io::ErrorKind::PermissionDenied.into())
                            }
                        }
                        result => {
                            // Unwind private staging before abandoning a broken lane.
                            transport_error = Some(
                                result
                                    .err()
                                    .unwrap_or_else(|| io::ErrorKind::InvalidData.into()),
                            );
                            Err(io::ErrorKind::BrokenPipe.into())
                        }
                    }
                },
            )?;
            if let Some(error) = transport_error {
                return Err(error);
            }
            channel.send(&encoded, None)?;
        }
    }

    fn dispatch(
        &mut self,
        request: MachineRequest,
        arbitration: &Arc<mutation::Arbitration>,
        skill_lane: &Arc<skill_worker::Lane>,
        revocation: &ClientRevocation,
        tree_progress: &mut dyn FnMut(TreeProgress) -> io::Result<()>,
    ) -> io::Result<EncodedRecord> {
        if revocation.started() || arbitration.is_revoked() {
            return encode_record(&unavailable());
        }
        let reply = match request {
            MachineRequest::Ping => ClientReply::Pong,
            MachineRequest::ListDirectory {
                path,
                filter,
                cursor,
            } => {
                return browse::list_record(
                    path,
                    &self.paths.home,
                    filter.as_deref(),
                    cursor.as_deref(),
                );
            }
            MachineRequest::CreateDirectory { parent, name } => arbitration
                .with_grant(|| Ok(browse::create(&parent, &name)))
                .unwrap_or_else(|_| unavailable()),
            MachineRequest::ResolveDirectory { path } => browse::resolve(&path),
            MachineRequest::OpenContext {
                context,
                workspace,
                expected,
            } => self
                .open(context, workspace, expected, arbitration)
                .map_or_else(context_error, |()| ClientReply::ContextOpened),
            MachineRequest::ResumeContext { context, workspace } => self
                .resume(&context, &workspace, None)
                .map_or_else(context_error, |()| ClientReply::ContextOpened),
            MachineRequest::RemoveSessionUploads { workspace, session } => {
                remove_session_uploads(&workspace, &session, arbitration, tree_progress)
            }
            MachineRequest::CloseContext { context } => self
                .close(&context, Instant::now() + CLIENT_TEARDOWN_BUDGET)
                .map_or_else(context_error, |()| ClientReply::ContextClosed),
            MachineRequest::Session { context, request } => {
                let context_id = context.clone();
                let Some(context) = self
                    .contexts
                    .get_mut(&context)
                    .filter(|context| !context.control.closing.load(Ordering::Acquire))
                else {
                    return encode_record(&context_error(ReadError::UnknownContext));
                };
                context.dispatch(
                    &context_id,
                    request,
                    &mut DataLane {
                        tree_progress,
                        arbitration,
                        skill_lane,
                        revocation,
                        skills: &self.skills,
                        grants: &self.grants,
                        config_watches: &self.config_watches,
                    },
                )?
            }
        };
        encode_record(&reply)
    }
}

fn remove_session_uploads(
    workspace: &ResolvedDirectory,
    session: &SessionId,
    arbitration: &mutation::Arbitration,
    tree_progress: &mut dyn FnMut(TreeProgress) -> io::Result<()>,
) -> ClientReply {
    let id = session.as_str();
    if id.is_empty()
        || matches!(id, "." | "..")
        || id.contains(|c: char| matches!(c, '/' | '\\') || c.is_control())
        || !browse::absolute(&workspace.path)
    {
        return context_error(ReadError::Invalid);
    }
    if let Err(error) = arbitration.check_grant() {
        return context_error(read_error(&error));
    }
    let filesystem_error = |error: io::Error| context_error(read_error(&error));
    let mut root = match PackageDirectory::open(Path::new("/")) {
        Ok(root) => root,
        Err(error) => return filesystem_error(error),
    };
    // The normalized absolute path has already been validated.
    let mut names = workspace.path.iter().skip(1).peekable();
    while let Some(name) = names.next() {
        match root.child(name) {
            Ok(child) => root = child,
            Err(error) => {
                if names.peek().is_none() {
                    // A no-follow directory open cannot distinguish an absent
                    // workspace from a replacement file or symlink.
                    match replaced_upload_workspace(&root, name, workspace.identity) {
                        Ok(Some(true)) => return ClientReply::UploadCleanupWorkspaceReplaced,
                        Ok(Some(false)) => return filesystem_error(error),
                        Ok(None) => {}
                        Err(error) => return filesystem_error(error),
                    }
                } else if !matches!(
                    error.kind(),
                    io::ErrorKind::NotFound | io::ErrorKind::NotADirectory
                ) && error.raw_os_error() != Some(nix::libc::ELOOP)
                {
                    return filesystem_error(error);
                }
                return match super::tree::sync_cleanup_parent(&root) {
                    Ok(()) => ClientReply::TreeMutated(TreeProgress::ZERO),
                    Err(error) => filesystem_error(error),
                };
            }
        }
    }
    match check_identity(&root, Some(workspace.identity)) {
        Ok(()) => super::tree::remove_session_uploads(&root, arbitration, id, tree_progress),
        Err(ReadError::Conflict) => ClientReply::UploadCleanupWorkspaceReplaced,
        Err(error) => context_error(error),
    }
}

fn replaced_upload_workspace(
    parent: &PackageDirectory,
    name: &std::ffi::OsStr,
    expected: DirectoryIdentity,
) -> io::Result<Option<bool>> {
    use rustix::fs::{AtFlags, FileType, statat};
    parent.verify()?;
    let entry = match statat(parent.descriptor(), name, AtFlags::SYMLINK_NOFOLLOW) {
        Ok(entry) => entry,
        Err(rustix::io::Errno::NOENT) => return Ok(None),
        Err(error) => return Err(error.into()),
    };
    #[allow(
        clippy::cast_sign_loss,
        clippy::unnecessary_cast,
        reason = "dev_t and ino_t are signed or narrower on some platforms"
    )]
    let identity = (entry.st_dev as u64, entry.st_ino as u64);
    Ok(Some(
        FileType::from_raw_mode(entry.st_mode) != FileType::Directory
            || identity != (expected.device.get(), expected.inode.get()),
    ))
}

fn check_identity(
    root: &PackageDirectory,
    expected: Option<DirectoryIdentity>,
) -> Result<(), ReadError> {
    if let Some(expected) = expected {
        let descriptor = root
            .descriptor()
            .try_clone()
            .map_err(|error| read_error(&error))?;
        let actual = std::fs::File::from(descriptor)
            .metadata()
            .map_err(|error| read_error(&error))?;
        if (actual.dev(), actual.ino()) != (expected.device.get(), expected.inode.get()) {
            return Err(ReadError::Conflict);
        }
    }
    Ok(())
}

fn context_error(kind: ReadError) -> ClientReply {
    ClientReply::Error { kind }
}

fn unavailable() -> ClientReply {
    context_error(ReadError::Unavailable)
}

#[cfg(test)]
pub(super) fn paths_for_test(home: &std::path::Path) -> MachinePaths {
    MachinePaths {
        cwd: home.to_owned(),
        home: home.to_owned(),
        roots: vec!["/".into()],
        user_root: home.join("rustx"),
    }
}

#[cfg(test)]
#[allow(clippy::too_many_arguments)]
pub(super) fn control_worker_for_test(
    channel: RecordChannel,
    arbitration: Arc<mutation::Arbitration>,
    shutdown: rustx_execution_transport::ChannelShutdown,
    operations: Arc<process::Operations>,
    watches: Arc<watch::Watches>,
    saves: Arc<Mutex<saves::Saves>>,
    python: managed_python::SourceCleanup,
    skill_lane: Arc<skill_worker::Lane>,
    skills: Arc<Mutex<skills::UserSkills>>,
    mcp: Arc<mcp::Lane>,
    revocation: Arc<ClientRevocation>,
) -> ClientControlWorker {
    let id = ContextId::from(operations.admission());
    let context = ContextControl {
        operations,
        arbitration: arbitration.clone(),
        watches,
        saves,
        python,
        mcp,
        closing: AtomicBool::new(false),
    };
    let contexts = Arc::new(Contexts(Mutex::new(HashMap::from([(
        id,
        Arc::new(context),
    )]))));
    super::client_control_worker(
        channel,
        arbitration,
        shutdown,
        contexts,
        Arc::new(watch::ConfigWatcher::new()),
        skill_lane,
        skills,
        revocation,
    )
}
