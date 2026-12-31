mod managed;
use super::{EndpointAuthority, LocalExecutionEndpoint, SessionId, SessionRuntimeManager, sibling};
use crate::local_runtime::environment::workspaces::{
    LOCAL_RECOVERY_KEY, REMOTE_RECOVERY_KEY, WorkspaceRegistration, Workspaces,
};
use rustx_execution_protocol::{
    Capability, EnvironmentId, Generation,
    machine::{BrowseDirectory, ContextId, MachinePaths},
    transport::{LOCAL_HANDSHAKE_TIMEOUT, PAGE_REQUEST_TIMEOUT},
};
use rustx_execution_server::{LocalConnection, RecoveryFence, UploadBatchCleanup};
use std::{
    io,
    num::NonZeroU64,
    path::{Path, PathBuf},
    sync::{
        Arc, Mutex, OnceLock,
        atomic::{AtomicU64, Ordering},
    },
    time::Instant,
};
use tokio_util::{sync::CancellationToken, task::TaskTracker};
use uuid::Uuid;

struct LocalMachine {
    endpoint: Arc<LocalExecutionEndpoint>,
    supervisor: tokio::task::JoinHandle<()>,
}

pub(super) struct MachineEnvironment {
    local: tokio::sync::Mutex<Option<LocalMachine>>,
    recovery_deadline: OnceLock<Instant>,
    remote: OnceLock<Arc<LocalExecutionEndpoint>>,
    workspaces: Mutex<Option<Workspaces>>,
    mutation: tokio::sync::Mutex<()>,
    observations: Mutex<std::collections::HashMap<Uuid, Arc<LocalExecutionEndpoint>>>,
    tasks: TaskTracker,
    stop: CancellationToken,
    shutdown_error: Mutex<Option<String>>,
    generation: AtomicU64,
}

impl Default for MachineEnvironment {
    fn default() -> Self {
        Self {
            local: tokio::sync::Mutex::default(),
            recovery_deadline: OnceLock::new(),
            remote: OnceLock::new(),
            workspaces: Mutex::default(),
            mutation: tokio::sync::Mutex::default(),
            observations: Mutex::default(),
            tasks: TaskTracker::new(),
            stop: CancellationToken::new(),
            shutdown_error: Mutex::default(),
            generation: AtomicU64::new(1),
        }
    }
}

#[derive(serde::Serialize)]
pub(crate) struct WorkspaceBrowseInfo {
    pub(crate) environment_id: EnvironmentId,
    #[serde(flatten)]
    pub(crate) paths: MachinePaths,
    pub(crate) capabilities: Vec<Capability>,
}

impl MachineEnvironment {
    fn id(&self) -> EnvironmentId {
        self.remote.get().map_or_else(
            || EnvironmentId::new("local"),
            |machine| machine.reservation().context.environment.clone(),
        )
    }

    fn with_workspaces<T>(
        &self,
        root: &Path,
        operation: impl FnOnce(&mut Workspaces) -> io::Result<T>,
    ) -> io::Result<T> {
        let mut state = self.workspaces.lock().expect("workspace registry");
        if state.is_none() {
            *state = Some(Workspaces::open(root)?);
        }
        operation(state.as_mut().expect("opened registry"))
    }

    pub(super) fn generation(&self) -> io::Result<Generation> {
        let generation = self
            .generation
            .try_update(Ordering::Relaxed, Ordering::Relaxed, |generation| {
                generation.checked_add(1)
            })
            .map_err(|_| io::Error::other("execution generation exhausted"))?;
        Ok(Generation::new(
            NonZeroU64::new(generation).expect("starts at one"),
        ))
    }
}

impl LocalExecutionEndpoint {
    pub(crate) fn upload_workspace(
        &self,
    ) -> io::Result<crate::local_runtime::session::uploads::UploadWorkspace> {
        let EndpointAuthority::Context {
            workspace_identity, ..
        } = self.authority
        else {
            return Err(io::ErrorKind::NotConnected.into());
        };
        let admission = self.admission().ok_or(io::ErrorKind::NotConnected)?;
        Ok(crate::local_runtime::session::uploads::UploadWorkspace {
            environment_id: admission.environment.clone(),
            path: self.workspace().to_path_buf(),
            identity: workspace_identity,
        })
    }

    pub(super) fn open_machine_context(
        self: &Arc<Self>,
        id: &ContextId,
        registration: &WorkspaceRegistration,
    ) -> io::Result<Arc<Self>> {
        let path = &registration.path;
        let identity = registration.identity;
        let deadline = Instant::now() + PAGE_REQUEST_TIMEOUT;
        self.with_bounded_data_connection(deadline, |connection| {
            let lane = connection.control().ok_or(io::ErrorKind::NotConnected)?;
            let admission = connection
                .open_context(id.clone(), path.clone(), Some(identity))?
                .clone();
            let workspace_skills = {
                let mut scopes = self
                    .reservation()
                    .skill_scopes
                    .lock()
                    .expect("workspace skill scopes");
                scopes.retain(|_, scope| scope.strong_count() > 0);
                let scope = scopes.entry((registration.id, identity)).or_default();
                scope.upgrade().unwrap_or_else(|| {
                    let skills = Arc::default();
                    *scope = Arc::downgrade(&skills);
                    skills
                })
            };
            Ok(Arc::new_cyclic(|endpoint| {
                let mut context = Self::from_authority(
                    path.clone(),
                    EndpointAuthority::Context {
                        machine: Arc::clone(self),
                        id: id.clone(),
                        lane: std::sync::Mutex::new(lane),
                        workspace_id: registration.id,
                        workspace_skills,
                        workspace_identity: identity,
                        endpoint: endpoint.clone(),
                    },
                );
                context.connection_released = self.connection_released.clone();
                context.data_slots = self.data_slots.clone();
                context.agent_writer = self.agent_writer.clone();
                let _ = context.admission.set(admission);
                let _ = context.user_root.set(connection.user_root().to_owned());
                let _ = context
                    .stdio_mcp
                    .set(connection.supports(Capability::StdioMcp));
                let _ = context
                    .managed_output
                    .set(connection.supports(Capability::ManagedOutput));
                context
            }))
        })
    }
}

fn check_cancelled(cancelled: &CancellationToken) -> io::Result<()> {
    if cancelled.is_cancelled() {
        Err(io::ErrorKind::Interrupted.into())
    } else {
        Ok(())
    }
}

impl SessionRuntimeManager {
    pub(super) async fn workspace_machine(&self) -> io::Result<Arc<LocalExecutionEndpoint>> {
        let environment = &self.execution.machine;
        if environment.stop.is_cancelled() {
            return Err(io::ErrorKind::NotConnected.into());
        }
        if let Some(remote) = environment.remote.get() {
            return Ok(remote.clone());
        }
        let manager = self.clone();
        let cutoff = tokio::time::Instant::now() + LOCAL_HANDSHAKE_TIMEOUT;
        environment
            .tasks
            .spawn(async move { manager.start_local_machine(cutoff).await })
            .await
            .map_err(io::Error::other)?
    }

    /// Reserves an externally supervised machine over a local Unix socket.
    ///
    /// # Errors
    /// Returns an error if settlement or binding reservation fails.
    pub async fn reserve_unix_workspace_machine(&self) -> io::Result<Arc<LocalExecutionEndpoint>> {
        self.reserve_unix_machine_by(Instant::now()).await
    }

    async fn reserve_unix_machine_by(
        &self,
        recovery_deadline: Instant,
    ) -> io::Result<Arc<LocalExecutionEndpoint>> {
        let runtime = self.configuration.runtime_root().to_path_buf();
        let generation = self.execution.machine.generation()?;
        let stop = self.execution.machine.stop.clone();
        tokio::task::spawn_blocking(move || {
            let marker = SessionId::parse(LOCAL_RECOVERY_KEY).map_err(io::Error::other)?;
            let owner = rustx_execution_protocol::SessionId::new(marker.as_str());
            loop {
                check_cancelled(&stop)?;
                match RecoveryFence::require_session_settled(&runtime, &owner) {
                    Err(error)
                        if error.kind() == io::ErrorKind::WouldBlock
                            && Instant::now() < recovery_deadline =>
                    {
                        std::thread::sleep(std::time::Duration::from_millis(100));
                    }
                    result => break result?,
                }
            }
            LocalExecutionEndpoint::reserve_local_machine(
                &marker,
                EnvironmentId::new("local"),
                generation,
            )?
            .with_recovery_fence(&runtime)
            .map(Arc::new)
        })
        .await
        .map_err(io::Error::other)?
    }

    async fn start_local_machine(
        &self,
        cutoff: tokio::time::Instant,
    ) -> io::Result<Arc<LocalExecutionEndpoint>> {
        let environment = &self.execution.machine;
        let deadline = tokio::time::sleep_until(cutoff);
        tokio::pin!(deadline);
        let timeout = || {
            io::Error::new(
                io::ErrorKind::TimedOut,
                "local execution Client has not reconnected or settled",
            )
        };
        let mut local = tokio::select! {
            biased;
            () = environment.stop.cancelled() => return Err(io::ErrorKind::NotConnected.into()),
            () = &mut deadline => return Err(timeout()),
            local = environment.local.lock() => local,
        };
        if let Some(machine) = local.as_mut() {
            let exited = loop {
                let changed = machine.endpoint.connection_released.notified();
                if machine.endpoint.control().is_some() {
                    return Ok(machine.endpoint.clone());
                }
                tokio::select! {
                    biased;
                    () = environment.stop.cancelled() => return Err(io::ErrorKind::NotConnected.into()),
                    result = &mut machine.supervisor => break result,
                    () = &mut deadline => return Err(timeout()),
                    () = changed => {}
                }
            };
            *local = None;
            exited.map_err(io::Error::other)?;
            check_cancelled(&environment.stop)?;
        }
        let recovery_deadline = *environment
            .recovery_deadline
            .get_or_init(|| Instant::now() + LOCAL_HANDSHAKE_TIMEOUT);
        let endpoint = self.reserve_unix_machine_by(recovery_deadline).await?;
        #[cfg(test)]
        endpoint.install_startup_hooks(self.configuration.test_hooks.clone());
        let home = &self.configuration.source_bindings().home_directory;
        let mut child = sibling::launch_sibling(endpoint.clone(), Some(home))
            .await
            .map_err(io::Error::other)?;
        let machine = endpoint.clone();
        let manager = self.clone();
        let supervisor = environment.tasks.spawn(async move {
            let environment = &manager.execution.machine;
            let exiting = tokio::select! {
                result = child.wait() => Some(result),
                () = environment.stop.cancelled() => None,
            };
            if let Some(exiting) = exiting {
                #[cfg(target_os = "linux")]
                let settlement = Self::retire_dead_local_execution(machine.clone())
                    .await
                    .map_err(io::Error::other);
                #[cfg(not(target_os = "linux"))]
                let settlement = machine.clone().settle().await;
                match settlement {
                    Ok(()) => {
                        let _workspaces =
                            environment.workspaces.lock().expect("workspace registry");
                        manager.execution.retire_machine_contexts(&machine);
                    }
                    Err(error) => {
                        tracing::warn!(?exiting, %error, "Client exit settlement is unconfirmed");
                    }
                }
            } else {
                let result = machine.settle().await;
                let exited = tokio::time::timeout(LOCAL_HANDSHAKE_TIMEOUT, child.wait()).await;
                let failure = match exited {
                    Ok(Ok(status)) if status.success() => {
                        result.err().map(|error| error.to_string())
                    }
                    Ok(Ok(status)) => Some(format!("execution Client exited {status}")),
                    Ok(Err(error)) => Some(error.to_string()),
                    Err(_) => {
                        let _ = child.terminate().await;
                        Some("execution Client required forced termination".into())
                    }
                };
                *environment.shutdown_error.lock().expect("machine shutdown") = failure;
            }
        });
        *local = Some(LocalMachine {
            endpoint: endpoint.clone(),
            supervisor,
        });
        Ok(endpoint)
    }

    #[cfg(all(test, target_os = "linux"))]
    pub(super) async fn install_pending_local_machine(
        &self,
        endpoint: Arc<LocalExecutionEndpoint>,
    ) {
        *self.execution.machine.local.lock().await = Some(LocalMachine {
            endpoint,
            supervisor: tokio::spawn(std::future::pending()),
        });
    }

    #[cfg(test)]
    pub(crate) async fn settle_fixture_local_machine(&self) -> io::Result<()> {
        if let Some(machine) = self.execution.machine.local.lock().await.take() {
            machine.endpoint.settle().await?;
        }
        let tasks = &self.execution.machine.tasks;
        tasks.close();
        tasks.wait().await;
        tasks.reopen();
        Ok(())
    }

    pub(crate) async fn shutdown_workspace_machine(&self) -> Result<(), String> {
        let environment = &self.execution.machine;
        environment.stop.cancel();
        environment.tasks.close();
        environment.tasks.wait().await;
        if let Some(remote) = environment.remote.get() {
            remote
                .clone()
                .settle()
                .await
                .map_err(|error| error.to_string())?;
        }
        environment
            .shutdown_error
            .lock()
            .expect("machine shutdown")
            .take()
            .map_or(Ok(()), Err)
    }

    async fn machine_file<T: Send + 'static>(
        &self,
        operation: impl FnOnce(&mut LocalConnection) -> io::Result<T> + Send + 'static,
    ) -> io::Result<T> {
        let machine = self.workspace_machine().await?;
        tokio::task::spawn_blocking(move || {
            let mut operation = Some(operation);
            machine.with_bounded_data_connection(
                Instant::now() + PAGE_REQUEST_TIMEOUT,
                |connection| {
                    Ok(operation.take().expect("machine request admitted once")(
                        connection,
                    ))
                },
            )?
        })
        .await
        .map_err(io::Error::other)?
    }

    pub(crate) async fn reserve_remote_workspace_machine(
        &self,
        listen: std::net::SocketAddr,
        advertise: std::net::IpAddr,
        bootstrap: PathBuf,
        public_url: Option<String>,
    ) -> io::Result<Arc<LocalExecutionEndpoint>> {
        let runtime = self.configuration.runtime_root().to_path_buf();
        tokio::task::spawn_blocking(move || {
            RecoveryFence::require_session_settled(
                &runtime,
                &rustx_execution_protocol::SessionId::new(REMOTE_RECOVERY_KEY),
            )?;
            LocalExecutionEndpoint::new_websocket(
                listen,
                advertise,
                bootstrap,
                public_url.as_deref(),
            )?
            .with_recovery_fence(&runtime)
            .map(Arc::new)
        })
        .await
        .map_err(io::Error::other)?
    }

    pub(crate) async fn settle_remote_workspace_machine(&self) -> io::Result<()> {
        if let Some(remote) = self.execution.machine.remote.get() {
            remote.clone().settle().await?;
        }
        Ok(())
    }

    /// Installs the externally supervised Client as the execution environment.
    ///
    /// # Errors
    /// Returns an error when an external Client has already been configured.
    pub fn use_remote_workspace_machine(
        &self,
        endpoint: Arc<LocalExecutionEndpoint>,
    ) -> Result<(), String> {
        self.execution
            .machine
            .remote
            .set(endpoint)
            .map_err(|_| "remote execution environment is already configured".to_string())?;
        Ok(())
    }

    pub(crate) async fn cleanup_upload_batch(
        &self,
        batch_id: &str,
        workspace: &crate::local_runtime::session::uploads::UploadWorkspace,
    ) -> io::Result<()> {
        if workspace.environment_id != self.execution.machine.id() {
            return Err(io::Error::new(
                io::ErrorKind::NotConnected,
                "the upload's execution environment is unavailable",
            ));
        }
        let batch = batch_id.to_owned();
        let directory = rustx_execution_protocol::machine::ResolvedDirectory {
            path: workspace.path.clone(),
            identity: workspace.identity,
        };
        let outcome = self
            .machine_file(move |connection| connection.remove_upload_batch(directory, batch))
            .await?;
        if outcome == UploadBatchCleanup::WorkspaceReplaced {
            use std::io::Write as _;
            #[allow(
                clippy::unnecessary_debug_formatting,
                reason = "Workspace paths can contain line breaks and control characters"
            )]
            let _ = writeln!(
                io::stderr().lock(),
                "rustx app-server: upload cleanup skipped: workspace replaced (batch {batch_id}, environment {}, workspace {:?})",
                workspace.environment_id,
                workspace.path,
            );
        }
        Ok(())
    }

    pub(crate) async fn workspace_browse_info(
        &self,
        cancelled: CancellationToken,
    ) -> io::Result<WorkspaceBrowseInfo> {
        let environment_id = self.execution.machine.id();
        self.machine_file(move |connection| {
            check_cancelled(&cancelled)?;
            Ok(WorkspaceBrowseInfo {
                environment_id,
                paths: connection
                    .machine_paths()
                    .cloned()
                    .ok_or(io::ErrorKind::NotConnected)?,
                capabilities: connection.capabilities().iter().copied().collect(),
            })
        })
        .await
    }

    pub(crate) async fn browse_workspace_directory(
        &self,
        path: PathBuf,
        filter: Option<String>,
        cursor: Option<String>,
        cancelled: CancellationToken,
    ) -> io::Result<BrowseDirectory> {
        self.machine_file(move |connection| {
            check_cancelled(&cancelled)?;
            connection.list_directory(&path, filter.as_deref(), cursor.as_deref())
        })
        .await
    }

    pub(crate) async fn create_workspace_directory(
        &self,
        parent: PathBuf,
        name: String,
        cancelled: CancellationToken,
    ) -> io::Result<PathBuf> {
        self.machine_file(move |connection| {
            check_cancelled(&cancelled)?;
            connection.create_directory(&parent, &name)
        })
        .await
    }

    pub(crate) fn list_workspaces(&self) -> io::Result<Vec<WorkspaceRegistration>> {
        let environment = &self.execution.machine;
        environment.with_workspaces(self.configuration.runtime_root(), |records| {
            Ok(records.list(&environment.id()))
        })
    }

    pub(crate) fn registered_workspace(
        &self,
        workspace: &Path,
    ) -> io::Result<Option<WorkspaceRegistration>> {
        let environment = &self.execution.machine;
        environment.with_workspaces(self.configuration.runtime_root(), |records| {
            Ok(records.by_path(&environment.id(), workspace).cloned())
        })
    }

    pub(crate) fn require_registered_workspace(
        &self,
        path: &Path,
    ) -> io::Result<WorkspaceRegistration> {
        match self.registered_workspace(path)? {
            Some(row) if row.removing => Err(io::Error::new(
                io::ErrorKind::WouldBlock,
                "the Workspace is being removed",
            )),
            Some(row) => Ok(row),
            None => Err(io::Error::new(
                io::ErrorKind::NotFound,
                "the Workspace is not registered with the environment",
            )),
        }
    }

    pub(super) fn open_registered_session(
        &self,
        machine: &Arc<LocalExecutionEndpoint>,
        session: rustx_execution_protocol::SessionId,
        registration: &WorkspaceRegistration,
        slot: &super::Slot,
        cancelled: impl Fn() -> bool,
    ) -> io::Result<Arc<LocalExecutionEndpoint>> {
        let environment = &self.execution.machine;
        let check = || {
            if cancelled()
                || !matches!(
                    *slot.phase.lock().expect("execution slot phase"),
                    super::Phase::Preparing
                )
            {
                return Err(io::ErrorKind::Interrupted.into());
            }
            check_cancelled(&environment.stop)
        };
        environment.with_workspaces(self.configuration.runtime_root(), |records| {
            let row = records
                .by_path(&registration.environment_id, &slot.workspace)
                .filter(|row| row.id == registration.id && !row.removing)
                .ok_or_else(|| io::Error::new(io::ErrorKind::NotFound, "workspace was removed"))?;
            self.require_context_workspace_settled(records, row, check)?;
            RecoveryFence::require_session_settled(self.configuration.runtime_root(), &session)?;
            check()?;
            let context = ContextId {
                session,
                generation: environment.generation()?,
            };
            let endpoint = machine.open_machine_context(&context, row)?;
            if !slot.publish(&endpoint) {
                endpoint.fence_connection_by(Instant::now() + PAGE_REQUEST_TIMEOUT)?;
                return Err(io::ErrorKind::Interrupted.into());
            }
            Ok(endpoint)
        })
    }

    fn require_context_workspace_settled(
        &self,
        records: &Workspaces,
        row: &WorkspaceRegistration,
        check: impl Fn() -> io::Result<()>,
    ) -> io::Result<()> {
        let runtime = self.configuration.runtime_root();
        check()?;
        for owner in records.machine_owners(&row.path, Some(&row.environment_id)) {
            RecoveryFence::require_session_settled(runtime, &owner)?;
        }
        if RecoveryFence::workspace_pending_except(
            runtime,
            &row.path,
            &[LOCAL_RECOVERY_KEY, REMOTE_RECOVERY_KEY],
            check,
        )? {
            return Err(io::Error::other(
                "previous Workspace execution owner requires physical settlement",
            ));
        }
        Ok(())
    }

    pub(in crate::local_runtime::session_runtime_manager) async fn require_workspace_retirement_authority(
        &self,
        workspace: &Path,
    ) -> io::Result<()> {
        let environment = &self.execution.machine;
        let owns_machine = environment.remote.get().is_some()
            || environment
                .local
                .lock()
                .await
                .as_ref()
                .is_some_and(|machine| machine.endpoint.control().is_some());
        let current = owns_machine.then(|| environment.id());
        let runtime = self.configuration.runtime_root();
        environment.with_workspaces(runtime, |records| {
            for owner in records.machine_owners(workspace, current.as_ref()) {
                RecoveryFence::require_session_settled(runtime, &owner)?;
            }
            Ok(())
        })
    }

    pub(crate) fn workspace_by_id(&self, id: Uuid) -> io::Result<WorkspaceRegistration> {
        let environment = &self.execution.machine;
        environment.with_workspaces(self.configuration.runtime_root(), |records| {
            records
                .active(&environment.id(), id)
                .cloned()
                .ok_or_else(|| io::Error::new(io::ErrorKind::NotFound, "unknown workspace"))
        })
    }

    pub(in crate::local_runtime::session_runtime_manager) fn workspace_source_observations(
        &self,
    ) -> Vec<Arc<LocalExecutionEndpoint>> {
        self.execution
            .machine
            .observations
            .lock()
            .expect("workspace observations")
            .values()
            .cloned()
            .collect()
    }

    pub(crate) async fn workspace_observation(
        &self,
        id: Uuid,
    ) -> io::Result<super::SessionExecutionScope> {
        let machine = self.workspace_machine().await?;
        let manager = self.clone();
        let owner = SessionId::parse(format!("ses_{id}")).map_err(io::Error::other)?;
        let cancelled = self.execution.machine.stop.child_token();
        let _cancel_on_drop = cancelled.clone().drop_guard();
        tokio::task::spawn_blocking(move || {
            let environment = &manager.execution.machine;
            environment.with_workspaces(manager.configuration.runtime_root(), |records| {
                let row = records.active(&environment.id(), id).ok_or(io::ErrorKind::NotFound)?;
                let mut observations = environment.observations.lock().expect("workspace observations");
                if let Some(endpoint) = observations.get(&id) {
                    if endpoint.control().is_some() {
                        return Ok(super::SessionExecutionScope::for_client(owner, endpoint.clone()));
                    }
                    if matches!(&endpoint.authority, EndpointAuthority::Context { machine: previous, .. } if Arc::ptr_eq(previous, &machine)) {
                        endpoint.fence_connection_by(Instant::now() + PAGE_REQUEST_TIMEOUT)?;
                    }
                }
                manager.require_context_workspace_settled(records, row, || check_cancelled(&cancelled))?;
                let context = ContextId {
                    session: rustx_execution_protocol::SessionId::new(owner.as_str()),
                    generation: environment.generation()?,
                };
                let endpoint = machine.open_machine_context(&context, row)?;
                observations.insert(id, endpoint.clone());
                Ok(super::SessionExecutionScope::for_client(owner, endpoint))
            })
        }).await.map_err(io::Error::other)?
    }

    pub(crate) async fn execution_session_workspace(
        &self,
        session: &SessionId,
    ) -> io::Result<PathBuf> {
        let catalog = self.sessions.catalog.lock().await;
        let (_, settings) = catalog.lineage(session, None).map_err(io::Error::other)?;
        Ok(settings.input().cwd)
    }

    /// Registers or reuses each workspace explicitly selected by the launcher.
    ///
    /// # Errors
    /// Returns a registry, Client transport or directory resolution error.
    pub async fn seed_workspaces(&self, paths: &[PathBuf]) -> io::Result<()> {
        let environment = &self.execution.machine;
        let runtime = self.configuration.runtime_root();
        for path in paths {
            let requested = path.clone();
            let directory = match self
                .machine_file(move |connection| connection.resolve_directory(&requested))
                .await
            {
                Ok(directory) => directory,
                Err(error)
                    if matches!(
                        error.kind(),
                        io::ErrorKind::NotFound | io::ErrorKind::NotADirectory
                    ) =>
                {
                    eprintln!(
                        "rustx app-server: launcher Workspace {} unavailable ({error})",
                        path.display()
                    );
                    continue;
                }
                Err(error) => return Err(error),
            };
            environment.with_workspaces(runtime, |records| {
                if let Some(row) = records.by_path(&environment.id(), path)
                    && row.path != directory.path
                {
                    eprintln!(
                        "rustx app-server: launcher Workspace {} has been replaced",
                        path.display()
                    );
                    return Ok(());
                }
                match records.register(environment.id(), directory, None) {
                    Ok(_) => Ok(()),
                    Err(error)
                        if matches!(
                            error.kind(),
                            io::ErrorKind::AlreadyExists | io::ErrorKind::WouldBlock
                        ) =>
                    {
                        eprintln!(
                            "rustx app-server: launcher Workspace {} unavailable ({error})",
                            path.display()
                        );
                        Ok(())
                    }
                    Err(error) => Err(error),
                }
            })?;
        }
        Ok(())
    }

    /// Registers a directory through the execution machine and opens a context
    /// for a Session already created by the embedding application.
    ///
    /// # Errors
    /// Returns an error if the Session, Workspace or Client is unavailable.
    pub async fn bind_existing_session_workspace(
        &self,
        session: &SessionId,
    ) -> Result<
        Arc<LocalExecutionEndpoint>,
        crate::local_runtime::session_runtime_manager::RuntimeManagerError,
    > {
        let (_, settings) = self
            .sessions
            .catalog
            .lock()
            .await
            .lineage(session, None)
            .map_err(super::error)?;
        self.register_workspace(settings.cwd, None, CancellationToken::new())
            .await
            .map_err(super::error)?;
        self.session_file_endpoint(session).await
    }

    pub(crate) async fn register_workspace(
        &self,
        path: PathBuf,
        display_name: Option<String>,
        cancelled: CancellationToken,
    ) -> io::Result<WorkspaceRegistration> {
        let pending = cancelled.clone();
        let resolved = self
            .machine_file(move |connection| {
                check_cancelled(&pending)?;
                connection.resolve_directory(&path)
            })
            .await?;
        let environment = &self.execution.machine;
        environment.with_workspaces(self.configuration.runtime_root(), |records| {
            check_cancelled(&cancelled)?;
            records.register(environment.id(), resolved, display_name)
        })
    }

    pub(in crate::local_runtime::session_runtime_manager) fn require_unused_workspace(
        &self,
        catalog: &crate::local_runtime::session::SessionCatalog,
        row: &WorkspaceRegistration,
    ) -> io::Result<()> {
        if catalog.uses_workspace(row.id, &row.path)
            || self
                .execution
                .slots
                .lock()
                .expect("execution slots")
                .values()
                .any(|slot| slot.workspace.starts_with(&row.path))
        {
            return Err(io::Error::new(
                io::ErrorKind::WouldBlock,
                "workspace is in use by a session",
            ));
        }
        Ok(())
    }

    fn begin_workspace_removal(
        &self,
        id: Uuid,
        machine_reserved: bool,
        delete: bool,
        cancelled: &CancellationToken,
    ) -> io::Result<(WorkspaceRegistration, Vec<Arc<LocalExecutionEndpoint>>)> {
        let environment = &self.execution.machine;
        let runtime = self.configuration.runtime_root();
        let catalog = delete.then(|| self.sessions.catalog.blocking_lock());
        environment.with_workspaces(runtime, |records| {
            check_cancelled(cancelled)?;
            if let Some(catalog) = &catalog {
                let row = records.require_deletable(&environment.id(), id)?;
                self.require_unused_workspace(catalog, row)?;
            }
            let registration = records.begin_remove(&environment.id(), id)?;
            if !machine_reserved {
                RecoveryFence::require_session_settled(
                    runtime,
                    &rustx_execution_protocol::SessionId::new(LOCAL_RECOVERY_KEY),
                )?;
            }
            self.require_context_workspace_settled(records, &registration, || {
                check_cancelled(cancelled)
            })?;
            let mut endpoints = self.execution.close_workspace_admission(&registration.path);
            if let Some(observation) = environment
                .observations
                .lock()
                .expect("workspace observations")
                .get(&id)
            {
                observation.close_dispatch();
                endpoints.push(observation.clone());
            }
            Ok((registration, endpoints))
        })
    }

    pub(crate) async fn remove_workspace(&self, id: Uuid) -> io::Result<()> {
        self.retire_workspace(id, false).await
    }

    pub(crate) async fn delete_managed_workspace(&self, id: Uuid) -> io::Result<()> {
        self.retire_workspace(id, true).await
    }

    async fn retire_workspace(&self, id: Uuid, delete: bool) -> io::Result<()> {
        let _mutation = self.execution.machine.mutation.lock().await;
        let environment = &self.execution.machine;
        let runtime = self.configuration.runtime_root();
        let machine_reserved =
            environment.remote.get().is_some() || environment.local.lock().await.is_some();
        let manager = self.clone();
        let cancelled = environment.stop.child_token();
        let _cancel_on_drop = cancelled.clone().drop_guard();
        let (workspace, endpoints) = tokio::task::spawn_blocking(move || {
            manager.begin_workspace_removal(id, machine_reserved, delete, &cancelled)
        })
        .await
        .map_err(io::Error::other)??;
        let results = futures_util::future::join_all(
            endpoints.into_iter().map(LocalExecutionEndpoint::settle),
        )
        .await;
        for result in results {
            result?;
        }
        if delete {
            self.workspace_operation(
                rustx_execution_protocol::machine::WorkspaceOperation::Delete {
                    parent: workspace
                        .path
                        .parent()
                        .ok_or(io::ErrorKind::InvalidData)?
                        .to_owned(),
                    id: id.to_string(),
                    identity: workspace.identity,
                },
            )
            .await?;
        }
        environment.with_workspaces(runtime, |records| records.finish_remove(id, delete))?;
        self.applications
            .lock()
            .forget_registered_source(&workspace.path, id);
        environment
            .observations
            .lock()
            .expect("workspace observations")
            .remove(&id);
        Ok(())
    }
}
