use super::super::execution::workspace_entry;
use super::super::{LocalExecutionEndpoint, SessionRuntimeManager};
use crate::local_runtime::configuration::settings::SourceTarget;
use crate::plugins::{PLUGIN_COLLECTION, PLUGIN_REFRESH_STATE, PluginBindingKey};
use crate::runtime::identity::SessionId;
use rustx_execution_protocol::watch::{ConfigWatchBatch, ConfigWatchSpec, MAX_CONFIG_WATCH_SPECS};
use rustx_execution_server::{ConfigWatchWakeGuard, ControlHandle};
use std::collections::{BTreeMap, BTreeSet};
use std::ffi::{OsStr, OsString};
use std::io;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use tokio::sync::{Notify, watch};
use tokio::task::JoinSet;
use tokio::time::{Duration, Instant, MissedTickBehavior};
use tokio_util::sync::CancellationToken;

const BINDING_RECHECK: Duration = Duration::from_millis(500);
const COALESCE_WINDOW: Duration = Duration::from_millis(40);
const BUSY_RETRY_FALLBACK: Duration = Duration::from_millis(25);
const COVERAGE_RECHECK: Duration = Duration::from_secs(5);

const FIXED_RECURSIVE_SUBDIRS: [&str; 6] = [
    "skills",
    "agents",
    "hooks",
    "workflows",
    "tools",
    PLUGIN_COLLECTION,
];

type WatchPlan = BTreeMap<PathBuf, Option<BTreeSet<OsString>>>;

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
struct SourceGroupKey {
    pair_id: u64,
    workspace: PathBuf,
}

#[derive(Clone)]
struct SessionBinding {
    endpoint: Arc<LocalExecutionEndpoint>,
    lane: ControlHandle,
}

struct GroupHandle {
    members: watch::Sender<BTreeMap<SessionId, SessionBinding>>,
    stop: CancellationToken,
}

struct BuiltWatchSpecs {
    specs: Vec<ConfigWatchSpec>,
    incomplete: bool,
}

struct BoundCaptureResult {
    retained: bool,
    next_recovery_due: Instant,
}

struct WakeLatch {
    pending: AtomicBool,
    notify: Notify,
}

impl WakeLatch {
    fn new() -> Self {
        Self {
            pending: AtomicBool::new(false),
            notify: Notify::new(),
        }
    }

    fn signal(&self) {
        self.pending.store(true, Ordering::SeqCst);
        self.notify.notify_one();
    }

    fn clear(&self) {
        self.pending.store(false, Ordering::SeqCst);
    }

    fn is_pending(&self) -> bool {
        self.pending.load(Ordering::SeqCst)
    }

    fn notified(&self) -> tokio::sync::futures::Notified<'_> {
        self.notify.notified()
    }
}

struct WorkspaceWatchPlan {
    specs: Vec<ConfigWatchSpec>,
    skill_paths: WatchPlan,
    instruction_paths: WatchPlan,
    plugin_paths: WatchPlan,
    python_roots: BTreeSet<PathBuf>,
    incomplete_coverage: bool,
    incomplete_python: BTreeSet<crate::capabilities::ToolSourceId>,
}

#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
struct ChangedFamilies(u8);

impl ChangedFamilies {
    const RUSTX_TOML: u8 = 1 << 0;
    const INSTRUCTIONS: u8 = 1 << 1;
    const SKILLS: u8 = 1 << 2;
    const PLUGINS: u8 = 1 << 3;
    const PYTHON: u8 = 1 << 4;
    const OTHER_RESOURCES: u8 = 1 << 5;
    const FULL_RESYNC: u8 = 1 << 6;

    fn set(&mut self, flag: u8) {
        self.0 |= flag;
    }

    #[cfg(test)]
    fn contains(self, flag: u8) -> bool {
        (self.0 & flag) != 0
    }

    fn any(self) -> bool {
        self.0 != 0
    }

    fn preserve_python_cache(self) -> bool {
        self.any() && (self.0 & (Self::PYTHON | Self::RUSTX_TOML | Self::FULL_RESYNC)) == 0
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum SyncStatus {
    Complete,
    Incomplete,
    RetryRequired,
}

struct SessionWatchState {
    endpoint: Arc<LocalExecutionEndpoint>,
    lane: ControlHandle,
    wake_guard: ConfigWatchWakeGuard,
    plan: WorkspaceWatchPlan,
    synced_specs: Vec<ConfigWatchSpec>,
    sync_status: SyncStatus,
    needs_recapture: bool,
    plan_changed_recapture: bool,
    recovery_due: Option<Instant>,
}

impl SessionWatchState {
    fn incomplete_coverage(&self) -> bool {
        self.plan.incomplete_coverage || self.sync_status != SyncStatus::Complete
    }

    fn needs_recovery(&self) -> bool {
        self.incomplete_coverage()
            || self.needs_recapture
            || !self.plan.incomplete_python.is_empty()
    }
}

impl SessionRuntimeManager {
    pub(super) fn bound_source_bindings(&self) -> Vec<(SessionId, Arc<LocalExecutionEndpoint>)> {
        let sessions = self
            .sessions
            .configuration_bindings
            .lock()
            .expect("Session configuration bindings")
            .keys()
            .cloned()
            .collect::<Vec<_>>();
        sessions
            .into_iter()
            .filter_map(|session| {
                let endpoint = self
                    .execution
                    .configuration_endpoint(&session)
                    .ok()
                    .flatten()?;
                Some((session, endpoint))
            })
            .collect()
    }

    pub(in crate::local_runtime::session_runtime_manager) async fn run_bound_source_watch(
        &self,
        stop: CancellationToken,
    ) {
        let mut owners = BTreeMap::<SourceGroupKey, GroupHandle>::new();
        let mut workers = JoinSet::new();
        let mut config_changes = self.configuration_changes();
        let mut binding_recheck = tokio::time::interval(BINDING_RECHECK);
        binding_recheck.set_missed_tick_behavior(MissedTickBehavior::Skip);

        reconcile_source_groups(self, &stop, &mut owners, &mut workers);

        loop {
            tokio::select! {
                biased;
                () = stop.cancelled() => break,
                done = workers.join_next(), if !workers.is_empty() => {
                    if let Some(Ok(key)) = done {
                        owners.remove(&key);
                    }
                }
                changed = config_changes.changed() => {
                    if changed.is_ok() {
                        reconcile_source_groups(self, &stop, &mut owners, &mut workers);
                    }
                }
                _ = binding_recheck.tick() => {
                    reconcile_source_groups(self, &stop, &mut owners, &mut workers);
                }
            }
        }
        for owner in owners.into_values() {
            owner.stop.cancel();
        }
        while workers.join_next().await.is_some() {}
    }

    fn workspace_watch_plan(
        &self,
        session: &SessionId,
        workspace: &Path,
        lane: &ControlHandle,
    ) -> WorkspaceWatchPlan {
        let application = self.applications.lock();
        let bindings = self
            .sessions
            .configuration_bindings
            .lock()
            .expect("Session configuration bindings");
        let observed = application.bound_source_reads(session.as_str(), lane);
        let observed_skills = observed.and_then(|reads| reads.skills.as_ref());
        let latest_source = application
            .latest_bound_source(session.as_str())
            .map(|(source, _)| source);

        let skill_paths = observed_skills
            .map(|observation| &observation.paths)
            .or_else(|| latest_source.map(|source| &source.skill_discovery.observed_workspace))
            .or_else(|| {
                bindings
                    .get(session)
                    .map(|config| &config.skill_discovery.observed_workspace)
            })
            .cloned()
            .unwrap_or_default();

        let mut instruction_paths = WatchPlan::new();
        for dependency in observed.into_iter().flat_map(|reads| &reads.instructions) {
            if let Some((parent, name)) = dependency.parent().zip(dependency.file_name()) {
                named(
                    &mut instruction_paths,
                    parent.to_path_buf(),
                    [name.to_os_string()],
                );
            }
        }

        let mut incomplete_coverage =
            observed_skills.is_some_and(|observation| !observation.complete);

        let agents = workspace.join(".agents");
        let plugin_collection = agents.join(PLUGIN_COLLECTION);
        let mut plugin_paths = WatchPlan::new();
        let plugins = latest_source
            .or_else(|| bindings.get(session).map(std::ops::Deref::deref))
            .and_then(|source| source.plugin_catalogs.workspace.as_ref());
        if let Some(plugins) = plugins {
            incomplete_coverage |= !plugins.complete;
            for (directory, filter) in &plugins.watch_paths {
                if *directory == plugin_collection && filter.is_none() {
                    continue;
                }
                if let Some(names) = filter {
                    named(&mut plugin_paths, directory.clone(), names.iter().cloned());
                } else {
                    plugin_paths.insert(directory.clone(), None);
                }
            }
        }

        let mut incomplete_python = BTreeSet::new();
        let mut python_roots = BTreeSet::new();
        let mut python_watch_dirs = BTreeSet::new();
        let python = latest_source
            .map(|source| &source.managed_python)
            .or_else(|| bindings.get(session).map(|config| &config.managed_python));
        if let Some(python) = python {
            incomplete_coverage |= !python.discovery_diagnostics.is_empty();
            for (source, location) in &python.locations {
                if location.scope != crate::runtime::resources::SourceScope::Workspace {
                    continue;
                }
                python_roots.insert(location.path.clone());
                python_watch_dirs.insert(location.path.clone());
                let directories = python
                    .packages()
                    .get(source)
                    .and_then(|outcome| outcome.as_ref().ok())
                    .and_then(|package| package.watch_directories.as_deref());
                if let Some(directories) = directories {
                    for directory in directories {
                        python_watch_dirs.insert(location.path.join(directory));
                    }
                } else {
                    incomplete_python.insert(source.clone());
                }
            }
        }

        incomplete_coverage |=
            incomplete_python.is_empty() && application.bound_source_failed(session.as_str());

        let dynamic_paths = skill_paths
            .keys()
            .chain(instruction_paths.keys())
            .chain(plugin_paths.keys())
            .chain(python_watch_dirs.iter());
        let built = build_config_watch_specs(workspace, dynamic_paths);
        incomplete_coverage |= built.incomplete;

        WorkspaceWatchPlan {
            specs: built.specs,
            skill_paths,
            instruction_paths,
            plugin_paths,
            python_roots,
            incomplete_coverage,
            incomplete_python,
        }
    }
}

fn reconcile_source_groups(
    manager: &SessionRuntimeManager,
    stop: &CancellationToken,
    owners: &mut BTreeMap<SourceGroupKey, GroupHandle>,
    workers: &mut JoinSet<SourceGroupKey>,
) {
    let mut desired = BTreeMap::<SourceGroupKey, BTreeMap<SessionId, SessionBinding>>::new();
    for (session, endpoint) in manager.bound_source_bindings() {
        let Some(lane) = endpoint.control() else {
            continue;
        };
        let key = SourceGroupKey {
            pair_id: lane.pair_id(),
            workspace: endpoint.workspace().to_path_buf(),
        };
        desired
            .entry(key)
            .or_default()
            .insert(session, SessionBinding { endpoint, lane });
    }

    owners.retain(|key, handle| {
        let retained = desired.contains_key(key);
        if !retained {
            handle.stop.cancel();
        }
        retained
    });

    for (key, members) in desired {
        if let Some(handle) = owners.get(&key) {
            if !same_member_set(&handle.members.borrow(), &members) {
                handle.members.send_replace(members);
            }
            continue;
        }
        let (tx, rx) = watch::channel(members);
        let token = stop.child_token();
        let worker_manager = manager.clone();
        let worker_key = key.clone();
        let worker_stop = token.clone();
        workers.spawn(async move {
            watch_source_group(worker_manager, worker_key.clone(), rx, worker_stop).await;
            worker_key
        });
        owners.insert(
            key,
            GroupHandle {
                members: tx,
                stop: token,
            },
        );
    }
}

fn same_member_set(
    current: &BTreeMap<SessionId, SessionBinding>,
    desired: &BTreeMap<SessionId, SessionBinding>,
) -> bool {
    current.len() == desired.len()
        && current
            .iter()
            .zip(desired.iter())
            .all(|((a_id, a), (b_id, b))| {
                a_id == b_id && Arc::ptr_eq(&a.endpoint, &b.endpoint) && a.lane.same_pair(&b.lane)
            })
}

fn named(plan: &mut WatchPlan, parent: PathBuf, names: impl IntoIterator<Item = OsString>) {
    if let Some(filter) = plan.entry(parent).or_insert_with(|| Some(BTreeSet::new())) {
        filter.extend(names);
    }
}

fn build_config_watch_specs<'a>(
    workspace: &Path,
    dynamic_paths: impl IntoIterator<Item = &'a PathBuf>,
) -> BuiltWatchSpecs {
    let recursive_roots: Vec<PathBuf> = FIXED_RECURSIVE_SUBDIRS
        .iter()
        .map(|sub| Path::new(".agents").join(sub))
        .collect();

    let mut fixed = Vec::with_capacity(2 + recursive_roots.len());
    fixed.push(ConfigWatchSpec {
        path: PathBuf::new(),
        recursive: false,
    });
    fixed.push(ConfigWatchSpec {
        path: PathBuf::from(".agents"),
        recursive: false,
    });
    for root in &recursive_roots {
        fixed.push(ConfigWatchSpec {
            path: root.clone(),
            recursive: true,
        });
    }

    let mut extra = BTreeSet::new();
    let mut incomplete = false;
    for path in dynamic_paths {
        let Ok(relative) = workspace_entry(workspace, path) else {
            incomplete = true;
            continue;
        };
        if relative.as_os_str().is_empty() || relative == Path::new(".agents") {
            continue;
        }
        if recursive_roots
            .iter()
            .any(|root| relative.starts_with(root))
        {
            continue;
        }
        extra.insert(relative);
    }

    let total = fixed.len() + extra.len();
    if total > MAX_CONFIG_WATCH_SPECS {
        incomplete = true;
    }

    let remaining_budget = MAX_CONFIG_WATCH_SPECS.saturating_sub(fixed.len());
    fixed.extend(
        extra
            .into_iter()
            .take(remaining_budget)
            .map(|path| ConfigWatchSpec {
                path,
                recursive: false,
            }),
    );
    fixed.sort();
    fixed.dedup();
    BuiltWatchSpecs {
        specs: fixed,
        incomplete,
    }
}

fn os_eq_ignore_ascii_case(a: &OsStr, b: &OsStr) -> bool {
    a.as_encoded_bytes()
        .eq_ignore_ascii_case(b.as_encoded_bytes())
}

fn str_eq_ignore_ascii_case(a: &OsStr, b: &str) -> bool {
    a.as_encoded_bytes().eq_ignore_ascii_case(b.as_bytes())
}

fn matches_watch_plan_entry(watch_plan: &WatchPlan, absolute: &Path) -> bool {
    if watch_plan
        .keys()
        .any(|dir| dir == absolute || dir.starts_with(absolute))
    {
        return true;
    }
    let Some((parent, name)) = absolute.parent().zip(absolute.file_name()) else {
        return false;
    };
    let Some(filter) = watch_plan.get(parent) else {
        return false;
    };
    filter.as_ref().is_none_or(|names| {
        names
            .iter()
            .any(|expected| os_eq_ignore_ascii_case(name, expected))
    })
}

fn classify_batch(
    batch: &ConfigWatchBatch,
    workspace: &Path,
    plan: &WorkspaceWatchPlan,
) -> ChangedFamilies {
    let mut families = ChangedFamilies::default();
    if batch.resync_required || batch.coverage_lost {
        families.set(ChangedFamilies::FULL_RESYNC);
        return families;
    }

    for relative in &batch.changed_paths {
        if relative.as_os_str().is_empty() {
            families.set(ChangedFamilies::FULL_RESYNC);
            continue;
        }
        let mut comps = relative.components();
        let Some(first) = comps.next() else {
            families.set(ChangedFamilies::FULL_RESYNC);
            continue;
        };
        let first_os = first.as_os_str();
        let next_comp = comps.next();

        if str_eq_ignore_ascii_case(first_os, ".agents") {
            match next_comp {
                None => {
                    families.set(ChangedFamilies::FULL_RESYNC);
                }
                Some(sub) => {
                    let sub_os = sub.as_os_str();
                    let third_comp = comps.next();
                    if str_eq_ignore_ascii_case(sub_os, "mcp.toml") && third_comp.is_none() {
                        families.set(ChangedFamilies::OTHER_RESOURCES);
                    } else if str_eq_ignore_ascii_case(sub_os, PLUGIN_REFRESH_STATE)
                        && third_comp.is_none()
                    {
                        families.set(ChangedFamilies::PLUGINS);
                    } else if str_eq_ignore_ascii_case(sub_os, "skills") {
                        families.set(ChangedFamilies::SKILLS);
                    } else if str_eq_ignore_ascii_case(sub_os, "tools") {
                        families.set(ChangedFamilies::PYTHON);
                        families.set(ChangedFamilies::OTHER_RESOURCES);
                    } else if str_eq_ignore_ascii_case(sub_os, "agents")
                        || str_eq_ignore_ascii_case(sub_os, "hooks")
                        || str_eq_ignore_ascii_case(sub_os, "workflows")
                    {
                        families.set(ChangedFamilies::OTHER_RESOURCES);
                    } else if str_eq_ignore_ascii_case(sub_os, PLUGIN_COLLECTION) {
                        match third_comp {
                            None => families.set(ChangedFamilies::PLUGINS),
                            Some(slot) => {
                                if slot.as_os_str().to_str().is_some_and(|name| {
                                    PluginBindingKey::try_from(name.to_owned()).is_ok()
                                }) {
                                    families.set(ChangedFamilies::PLUGINS);
                                }
                            }
                        }
                    }
                }
            }
        } else if next_comp.is_none() {
            if str_eq_ignore_ascii_case(first_os, "rustx.toml") {
                families.set(ChangedFamilies::RUSTX_TOML);
            } else if str_eq_ignore_ascii_case(first_os, "AGENTS.md") {
                families.set(ChangedFamilies::INSTRUCTIONS);
            }
        }

        let absolute = workspace.join(relative);
        if matches_watch_plan_entry(&plan.skill_paths, &absolute) {
            families.set(ChangedFamilies::SKILLS);
        }
        if matches_watch_plan_entry(&plan.instruction_paths, &absolute) {
            families.set(ChangedFamilies::INSTRUCTIONS);
        }
        if matches_watch_plan_entry(&plan.plugin_paths, &absolute) {
            families.set(ChangedFamilies::PLUGINS);
        }
        if plan
            .python_roots
            .iter()
            .any(|root| absolute.starts_with(root) || root.starts_with(&absolute))
        {
            families.set(ChangedFamilies::PYTHON);
        }
    }

    families
}

#[cfg(test)]
fn recovery_due(manager: &SessionRuntimeManager, changed: bool) {
    if !changed {
        manager
            .configuration
            .test_hooks
            .reach("bound_source_recovery_due");
    }
}

#[cfg(test)]
fn record_python_fallback(manager: &SessionRuntimeManager, updated: bool) {
    manager
        .configuration
        .test_hooks
        .reach("bound_python_fallback_checked");
    if updated {
        manager
            .configuration
            .test_hooks
            .reach("bound_configuration_watch_resynced");
    }
}

#[cfg(not(test))]
fn record_python_fallback(manager: &SessionRuntimeManager, updated: bool) {
    let _ = (manager, updated);
}

async fn sync_with_retry(
    endpoint: &Arc<LocalExecutionEndpoint>,
    lane: &ControlHandle,
    _wake_guard: &ConfigWatchWakeGuard,
    specs: &[ConfigWatchSpec],
    stop: &CancellationToken,
) -> io::Result<bool> {
    let released_notify = endpoint.connection_released();
    loop {
        if stop.is_cancelled() || !lane.is_live() {
            return Err(io::ErrorKind::NotConnected.into());
        }
        let released = released_notify.notified();
        tokio::pin!(released);
        released.as_mut().enable();
        let binding = Arc::clone(endpoint);
        let turn = lane.clone();
        let desired = specs.to_vec();
        let outcome = tokio::task::spawn_blocking(move || {
            binding.sync_config_watch(&desired, || {
                binding
                    .with_control_lane(&turn, || ())
                    .ok_or_else(|| io::ErrorKind::NotConnected.into())
            })
        })
        .await
        .map_err(|_| io::Error::from(io::ErrorKind::BrokenPipe))?;
        match outcome {
            Ok((complete, _)) => return Ok(complete),
            Err(error) if error.kind() == io::ErrorKind::WouldBlock => {
                tokio::select! {
                    biased;
                    () = stop.cancelled() => return Err(io::ErrorKind::NotConnected.into()),
                    () = &mut released => {}
                    () = tokio::time::sleep(BUSY_RETRY_FALLBACK) => {}
                }
            }
            Err(error) => return Err(error),
        }
    }
}

async fn drain_with_retry(
    endpoint: &Arc<LocalExecutionEndpoint>,
    lane: &ControlHandle,
    stop: &CancellationToken,
) -> io::Result<ConfigWatchBatch> {
    let released_notify = endpoint.connection_released();
    loop {
        if stop.is_cancelled() || !lane.is_live() {
            return Err(io::ErrorKind::NotConnected.into());
        }
        let released = released_notify.notified();
        tokio::pin!(released);
        released.as_mut().enable();
        let binding = Arc::clone(endpoint);
        let turn = lane.clone();
        let outcome = tokio::task::spawn_blocking(move || binding.drain_config_watch(&turn))
            .await
            .map_err(|_| io::Error::from(io::ErrorKind::BrokenPipe))?;
        match outcome {
            Ok(batch) => return Ok(batch),
            Err(error) if error.kind() == io::ErrorKind::WouldBlock => {
                tokio::select! {
                    biased;
                    () = stop.cancelled() => return Err(io::ErrorKind::NotConnected.into()),
                    () = &mut released => {}
                    () = tokio::time::sleep(BUSY_RETRY_FALLBACK) => {}
                }
            }
            Err(error) => return Err(error),
        }
    }
}

async fn cancel_session_watch(endpoint: Arc<LocalExecutionEndpoint>, lane: ControlHandle) {
    let _ = tokio::task::spawn_blocking(move || {
        if endpoint
            .control()
            .is_some_and(|current| current.same_pair(&lane))
        {
            let _ = endpoint.cancel_config_watch(&lane);
        }
    })
    .await;
}

async fn run_bound_capture(
    manager: &SessionRuntimeManager,
    session: &SessionId,
    endpoint: &Arc<LocalExecutionEndpoint>,
    lane: &ControlHandle,
    native_change: bool,
    preserve_python: bool,
    signal_recovery_due: bool,
) -> Option<BoundCaptureResult> {
    let worker = manager.clone();
    let id = session.clone();
    let binding = Arc::clone(endpoint);
    let turn = lane.clone();
    let outcome = tokio::task::spawn_blocking(move || {
        #[cfg(test)]
        if signal_recovery_due {
            recovery_due(&worker, false);
        }
        #[cfg(not(test))]
        let _ = signal_recovery_due;
        let retained = worker.observe_bound_source_selective(
            &id,
            &binding,
            turn,
            native_change,
            preserve_python,
        );
        let next_recovery_due = Instant::now() + COVERAGE_RECHECK;
        #[cfg(test)]
        worker
            .configuration
            .test_hooks
            .reach("bound_configuration_watch_resynced");
        BoundCaptureResult {
            retained,
            next_recovery_due,
        }
    })
    .await
    .ok()?;
    #[cfg(test)]
    if outcome.retained {
        manager.source_watch_capture_gate().park().await;
    }
    Some(outcome)
}

async fn run_incomplete_python_check(
    manager: &SessionRuntimeManager,
    session: &SessionId,
    endpoint: &Arc<LocalExecutionEndpoint>,
    lane: &ControlHandle,
    incomplete_python: &BTreeSet<crate::capabilities::ToolSourceId>,
) -> Option<Instant> {
    let worker = manager.clone();
    let id = session.clone();
    let binding = Arc::clone(endpoint);
    let turn = lane.clone();
    let incomplete = incomplete_python.clone();
    let next_due = tokio::task::spawn_blocking(move || {
        let updated = worker.observe_incomplete_bound_python(&id, &binding, turn, &incomplete);
        let next_due = Instant::now() + COVERAGE_RECHECK;
        record_python_fallback(&worker, updated);
        next_due
    })
    .await
    .ok()?;
    #[cfg(test)]
    manager.source_watch_capture_gate().park().await;
    Some(next_due)
}

async fn sync_state_specs(
    state: &mut SessionWatchState,
    specs: &[ConfigWatchSpec],
    stop: &CancellationToken,
) -> bool {
    match sync_with_retry(&state.endpoint, &state.lane, &state.wake_guard, specs, stop).await {
        Ok(complete) => {
            specs.clone_into(&mut state.synced_specs);
            state.sync_status = if complete {
                SyncStatus::Complete
            } else {
                SyncStatus::Incomplete
            };
            true
        }
        Err(error) if error.kind() == io::ErrorKind::NotConnected || !state.lane.is_live() => false,
        Err(_) => {
            state.sync_status = SyncStatus::RetryRequired;
            true
        }
    }
}

async fn initialize_session_watch(
    manager: &SessionRuntimeManager,
    workspace: &Path,
    session: &SessionId,
    binding: SessionBinding,
    wake_cb: &Arc<dyn Fn() + Send + Sync>,
    stop: &CancellationToken,
) -> Option<SessionWatchState> {
    let wake_guard = binding
        .lane
        .subscribe_config_watch_wake(Arc::clone(wake_cb))
        .ok()?;
    let plan = manager.workspace_watch_plan(session, workspace, &binding.lane);
    let (synced_specs, sync_status) = match sync_with_retry(
        &binding.endpoint,
        &binding.lane,
        &wake_guard,
        &plan.specs,
        stop,
    )
    .await
    {
        Ok(true) => (plan.specs.clone(), SyncStatus::Complete),
        Ok(false) => (plan.specs.clone(), SyncStatus::Incomplete),
        Err(error) if error.kind() == io::ErrorKind::NotConnected || !binding.lane.is_live() => {
            return None;
        }
        Err(error) => {
            tracing::debug!(kind = ?error.kind(), "configuration watch sync incomplete");
            (Vec::new(), SyncStatus::RetryRequired)
        }
    };

    let capture = run_bound_capture(
        manager,
        session,
        &binding.endpoint,
        &binding.lane,
        false,
        false,
        false,
    )
    .await?;
    let mut next_recovery_due = capture.next_recovery_due;

    let mut state = SessionWatchState {
        endpoint: binding.endpoint,
        lane: binding.lane,
        wake_guard,
        plan,
        synced_specs,
        sync_status,
        needs_recapture: !capture.retained,
        plan_changed_recapture: false,
        recovery_due: None,
    };

    let after_plan = manager.workspace_watch_plan(session, workspace, &state.lane);
    if after_plan.specs == state.synced_specs {
        state.plan = after_plan;
    } else {
        if !sync_state_specs(&mut state, &after_plan.specs, stop).await {
            return None;
        }
        state.plan = after_plan;
        if let Some(recapture) = run_bound_capture(
            manager,
            session,
            &state.endpoint,
            &state.lane,
            false,
            false,
            false,
        )
        .await
        {
            state.needs_recapture = !recapture.retained;
            next_recovery_due = recapture.next_recovery_due;
        }
        state.plan = manager.workspace_watch_plan(session, workspace, &state.lane);
    }

    state.recovery_due = state.needs_recovery().then_some(next_recovery_due);
    Some(state)
}

struct SourceGroupRunner {
    manager: SessionRuntimeManager,
    workspace: PathBuf,
    group_lane: ControlHandle,
    stop: CancellationToken,
    wake_latch: Arc<WakeLatch>,
    wake_cb: Arc<dyn Fn() + Send + Sync>,
    sessions: BTreeMap<SessionId, SessionWatchState>,
    plan_sync_due: Option<Instant>,
}

impl SourceGroupRunner {
    fn new(
        manager: SessionRuntimeManager,
        workspace: PathBuf,
        group_lane: ControlHandle,
        stop: CancellationToken,
    ) -> Self {
        let wake_latch = Arc::new(WakeLatch::new());
        let wake_cb: Arc<dyn Fn() + Send + Sync> = {
            let latch = Arc::clone(&wake_latch);
            Arc::new(move || latch.signal())
        };
        Self {
            manager,
            workspace,
            group_lane,
            stop,
            wake_latch,
            wake_cb,
            sessions: BTreeMap::new(),
            plan_sync_due: None,
        }
    }

    fn is_active(&self) -> bool {
        !self.stop.is_cancelled() && !self.sessions.is_empty() && self.group_lane.is_live()
    }

    fn next_recovery_due(&self) -> Option<Instant> {
        self.sessions.values().filter_map(|s| s.recovery_due).min()
    }

    async fn remove_dead_sessions(&mut self, dead: Vec<SessionId>) {
        for id in dead {
            if let Some(state) = self.sessions.remove(&id) {
                drop(state.wake_guard);
                cancel_session_watch(state.endpoint, state.lane).await;
            }
        }
    }

    async fn reconcile_members(&mut self, desired: BTreeMap<SessionId, SessionBinding>) {
        let removed: Vec<SessionId> = self
            .sessions
            .iter()
            .filter(|(id, state)| {
                !desired.get(*id).is_some_and(|binding| {
                    Arc::ptr_eq(&state.endpoint, &binding.endpoint)
                        && state.lane.same_pair(&binding.lane)
                })
            })
            .map(|(id, _)| id.clone())
            .collect();
        self.remove_dead_sessions(removed).await;

        for (id, binding) in desired {
            if self.sessions.contains_key(&id) {
                continue;
            }
            if self.stop.is_cancelled() {
                break;
            }
            if let Some(state) = initialize_session_watch(
                &self.manager,
                &self.workspace,
                &id,
                binding,
                &self.wake_cb,
                &self.stop,
            )
            .await
            {
                self.sessions.insert(id, state);
            }
        }
    }

    async fn drain_group_batch(&mut self) -> Option<ConfigWatchBatch> {
        let session_ids: Vec<SessionId> = self.sessions.keys().cloned().collect();
        let mut dead = Vec::new();
        let mut group_paths = BTreeSet::new();
        let mut group_resync = false;
        let mut group_coverage_lost = false;
        let mut echo_endpoint: Option<Arc<LocalExecutionEndpoint>> = None;

        for id in &session_ids {
            let Some(state) = self.sessions.get(id) else {
                continue;
            };
            match drain_with_retry(&state.endpoint, &state.lane, &self.stop).await {
                Ok(batch) => {
                    if echo_endpoint.is_none() {
                        echo_endpoint = Some(Arc::clone(&state.endpoint));
                    }
                    group_resync |= batch.resync_required;
                    if batch.coverage_lost {
                        group_coverage_lost = true;
                        if let Some(session_state) = self.sessions.get_mut(id) {
                            session_state.sync_status = SyncStatus::Incomplete;
                        }
                    }
                    group_paths.extend(batch.changed_paths);
                }
                Err(error)
                    if error.kind() == io::ErrorKind::NotConnected || !state.lane.is_live() =>
                {
                    dead.push(id.clone());
                }
                Err(_) => {
                    if !self.group_lane.is_live() {
                        break;
                    }
                    group_resync = true;
                }
            }
        }
        self.remove_dead_sessions(dead).await;
        if !self.is_active() {
            return None;
        }

        let config_path = Path::new("rustx.toml");
        if !group_resync
            && group_paths.contains(config_path)
            && let Some(ep) = echo_endpoint
        {
            let worker = self.manager.clone();
            let workspace = self.workspace.clone();
            let is_echo = tokio::task::spawn_blocking(move || {
                worker.is_membership_echo(
                    &SourceTarget::Workspace {
                        directory: workspace,
                    },
                    Some(&ep),
                )
            })
            .await
            .unwrap_or(false);
            if is_echo {
                group_paths.remove(config_path);
            }
        }

        Some(ConfigWatchBatch {
            changed_paths: if group_resync {
                Vec::new()
            } else {
                group_paths.into_iter().collect()
            },
            resync_required: group_resync,
            coverage_lost: group_coverage_lost,
        })
    }

    async fn handle_wake(&mut self) -> bool {
        if !self.group_lane.is_live() {
            return false;
        }
        tokio::select! {
            biased;
            () = self.stop.cancelled() => return false,
            () = tokio::time::sleep(COALESCE_WINDOW) => {}
        }
        if !self.group_lane.is_live() {
            return false;
        }
        self.wake_latch.clear();

        let Some(coalesced) = self.drain_group_batch().await else {
            return false;
        };

        let active_ids: Vec<SessionId> = self.sessions.keys().cloned().collect();
        let mut dead = Vec::new();
        for id in active_ids {
            let Some(state) = self.sessions.get_mut(&id) else {
                continue;
            };
            if coalesced.coverage_lost {
                state.sync_status = SyncStatus::Incomplete;
            }
            let families = classify_batch(&coalesced, &self.workspace, &state.plan);
            if !families.any() {
                continue;
            }
            if state.sync_status != SyncStatus::Complete {
                let repair_plan =
                    self.manager
                        .workspace_watch_plan(&id, &self.workspace, &state.lane);
                if !sync_state_specs(state, &repair_plan.specs, &self.stop).await {
                    dead.push(id);
                    continue;
                }
                state.plan = repair_plan;
            }
            let Some(capture) = run_bound_capture(
                &self.manager,
                &id,
                &state.endpoint,
                &state.lane,
                true,
                families.preserve_python_cache(),
                false,
            )
            .await
            else {
                break;
            };
            state.needs_recapture = !capture.retained;
            let new_plan = self
                .manager
                .workspace_watch_plan(&id, &self.workspace, &state.lane);
            if new_plan.specs == state.synced_specs {
                state.plan = new_plan;
            } else {
                state.plan = new_plan;
                state.plan_changed_recapture = true;
                self.plan_sync_due
                    .get_or_insert_with(|| Instant::now() + COALESCE_WINDOW);
            }
            state.recovery_due = state.needs_recovery().then_some(capture.next_recovery_due);
        }
        self.remove_dead_sessions(dead).await;
        self.is_active()
    }

    async fn handle_plan_sync_due(&mut self) {
        self.plan_sync_due = None;
        let pending_ids: Vec<SessionId> = self
            .sessions
            .iter()
            .filter(|(_, state)| state.plan_changed_recapture)
            .map(|(id, _)| id.clone())
            .collect();
        let mut dead = Vec::new();
        for id in pending_ids {
            let Some(state) = self.sessions.get_mut(&id) else {
                continue;
            };
            state.plan_changed_recapture = false;
            let plan = self
                .manager
                .workspace_watch_plan(&id, &self.workspace, &state.lane);
            if !sync_state_specs(state, &plan.specs, &self.stop).await {
                dead.push(id);
                continue;
            }
            state.plan = plan;
            let Some(capture) = run_bound_capture(
                &self.manager,
                &id,
                &state.endpoint,
                &state.lane,
                false,
                false,
                false,
            )
            .await
            else {
                break;
            };
            state.needs_recapture = !capture.retained;
            let after_plan = self
                .manager
                .workspace_watch_plan(&id, &self.workspace, &state.lane);
            if after_plan.specs != state.synced_specs
                && !sync_state_specs(state, &after_plan.specs, &self.stop).await
            {
                dead.push(id);
                continue;
            }
            state.plan = after_plan;
            state.recovery_due = state.needs_recovery().then_some(capture.next_recovery_due);
        }
        self.remove_dead_sessions(dead).await;
    }

    async fn handle_recovery_due(&mut self) {
        let now = Instant::now();
        let due_ids: Vec<SessionId> = self
            .sessions
            .iter()
            .filter(|(_, state)| state.recovery_due.is_some_and(|due| due <= now))
            .map(|(id, _)| id.clone())
            .collect();
        let mut dead = Vec::new();
        for id in due_ids {
            let Some(state) = self.sessions.get_mut(&id) else {
                continue;
            };
            let was_incomplete = state.incomplete_coverage();
            let plan = self
                .manager
                .workspace_watch_plan(&id, &self.workspace, &state.lane);
            if (state.sync_status != SyncStatus::Complete || plan.specs != state.synced_specs)
                && !sync_state_specs(state, &plan.specs, &self.stop).await
            {
                dead.push(id);
                continue;
            }
            state.plan = plan;
            let full_recovery =
                was_incomplete || state.incomplete_coverage() || state.needs_recapture;
            if full_recovery {
                let Some(capture) = run_bound_capture(
                    &self.manager,
                    &id,
                    &state.endpoint,
                    &state.lane,
                    false,
                    false,
                    true,
                )
                .await
                else {
                    break;
                };
                state.needs_recapture = !capture.retained;
                state.plan = self
                    .manager
                    .workspace_watch_plan(&id, &self.workspace, &state.lane);
                state.recovery_due = state.needs_recovery().then_some(capture.next_recovery_due);
            } else if !state.plan.incomplete_python.is_empty() {
                let incomplete_python = state.plan.incomplete_python.clone();
                let Some(next_due) = run_incomplete_python_check(
                    &self.manager,
                    &id,
                    &state.endpoint,
                    &state.lane,
                    &incomplete_python,
                )
                .await
                else {
                    break;
                };
                state.plan = self
                    .manager
                    .workspace_watch_plan(&id, &self.workspace, &state.lane);
                state.recovery_due = state.needs_recovery().then_some(next_due);
            } else {
                state.recovery_due = None;
            }
        }
        self.remove_dead_sessions(dead).await;
    }

    fn handle_config_changed(&mut self) {
        for (id, state) in &mut self.sessions {
            let new_plan = self
                .manager
                .workspace_watch_plan(id, &self.workspace, &state.lane);
            if new_plan.specs == state.synced_specs {
                state.plan = new_plan;
                if state.needs_recovery() {
                    state
                        .recovery_due
                        .get_or_insert_with(|| Instant::now() + COVERAGE_RECHECK);
                } else {
                    state.recovery_due = None;
                }
            } else {
                state.plan = new_plan;
                state.plan_changed_recapture = true;
                self.plan_sync_due
                    .get_or_insert_with(|| Instant::now() + COALESCE_WINDOW);
            }
        }
    }

    async fn shutdown(self) {
        for state in self.sessions.into_values() {
            drop(state.wake_guard);
            cancel_session_watch(state.endpoint, state.lane).await;
        }
    }
}

async fn watch_source_group(
    manager: SessionRuntimeManager,
    key: SourceGroupKey,
    mut members: watch::Receiver<BTreeMap<SessionId, SessionBinding>>,
    stop: CancellationToken,
) {
    let initial_members = members.borrow_and_update().clone();
    let Some(group_lane) = initial_members.values().next().map(|b| b.lane.clone()) else {
        return;
    };
    let mut runner = SourceGroupRunner::new(manager, key.workspace, group_lane, stop);
    runner.reconcile_members(initial_members).await;

    let mut config_changes = runner.manager.configuration_changes();
    let _ = config_changes.borrow_and_update();

    loop {
        if !runner.is_active() {
            break;
        }

        let event = {
            let next_recovery = runner.next_recovery_due();
            let notified = runner.wake_latch.notified();
            tokio::pin!(notified);
            notified.as_mut().enable();

            if runner.wake_latch.is_pending() {
                GroupEvent::Wake
            } else {
                tokio::select! {
                    biased;
                    () = runner.stop.cancelled() => break,
                    changed = members.changed() => {
                        if changed.is_err() {
                            break;
                        }
                        GroupEvent::MembersChanged
                    }
                    () = &mut notified => GroupEvent::Wake,
                    () = async {
                        if let Some(due) = runner.plan_sync_due {
                            tokio::time::sleep_until(due).await;
                        }
                    }, if runner.plan_sync_due.is_some() => GroupEvent::PlanSyncDue,
                    () = async {
                        if let Some(due) = next_recovery {
                            tokio::time::sleep_until(due).await;
                        }
                    }, if next_recovery.is_some() => GroupEvent::RecoveryDue,
                    changed = config_changes.changed() => {
                        if changed.is_err() {
                            continue;
                        }
                        GroupEvent::ConfigChanged
                    }
                }
            }
        };

        match event {
            GroupEvent::MembersChanged => {
                let desired = members.borrow_and_update().clone();
                runner.reconcile_members(desired).await;
            }
            GroupEvent::Wake => {
                if !runner.handle_wake().await {
                    break;
                }
            }
            GroupEvent::PlanSyncDue => runner.handle_plan_sync_due().await,
            GroupEvent::RecoveryDue => runner.handle_recovery_due().await,
            GroupEvent::ConfigChanged => runner.handle_config_changed(),
        }
    }

    runner.shutdown().await;
}

enum GroupEvent {
    MembersChanged,
    Wake,
    PlanSyncDue,
    RecoveryDue,
    ConfigChanged,
}

#[cfg(test)]
mod tests {
    use super::*;

    fn empty_plan(workspace: &Path) -> WorkspaceWatchPlan {
        let built = build_config_watch_specs(workspace, std::iter::empty());
        WorkspaceWatchPlan {
            specs: built.specs,
            skill_paths: WatchPlan::new(),
            instruction_paths: WatchPlan::new(),
            plugin_paths: WatchPlan::new(),
            python_roots: BTreeSet::new(),
            incomplete_coverage: built.incomplete,
            incomplete_python: BTreeSet::new(),
        }
    }

    #[test]
    fn compact_specs_collapse_nested_agent_subtrees_and_preserve_external_dirs() {
        let workspace = Path::new("/workspace");
        let mut dynamic = Vec::new();
        for index in 0..1000 {
            dynamic.push(workspace.join(format!(".agents/skills/group-{index:04}/leaf")));
        }
        dynamic.push(workspace.join(".agents/tools/pkg/sub/deep"));
        dynamic.push(workspace.join("physical-skill"));
        dynamic.push(workspace.join("docs"));

        let BuiltWatchSpecs { specs, incomplete } =
            build_config_watch_specs(workspace, dynamic.iter());
        assert!(!incomplete);
        assert_eq!(specs.len(), 10);
        assert!(specs.contains(&ConfigWatchSpec {
            path: PathBuf::new(),
            recursive: false,
        }));
        assert!(specs.contains(&ConfigWatchSpec {
            path: PathBuf::from(".agents"),
            recursive: false,
        }));
        assert!(specs.contains(&ConfigWatchSpec {
            path: PathBuf::from(".agents/skills"),
            recursive: true,
        }));
        assert!(specs.contains(&ConfigWatchSpec {
            path: PathBuf::from(".agents/tools"),
            recursive: true,
        }));
        assert!(specs.contains(&ConfigWatchSpec {
            path: PathBuf::from("docs"),
            recursive: false,
        }));
        assert!(specs.contains(&ConfigWatchSpec {
            path: PathBuf::from("physical-skill"),
            recursive: false,
        }));
    }

    #[test]
    fn exceeding_spec_budget_or_out_of_workspace_path_marks_incomplete() {
        let workspace = Path::new("/workspace");
        let external = [PathBuf::from("/outside/dir")];
        let BuiltWatchSpecs { specs, incomplete } =
            build_config_watch_specs(workspace, external.iter());
        assert!(incomplete);
        assert_eq!(specs.len(), 8);

        let many: Vec<PathBuf> = (0..=MAX_CONFIG_WATCH_SPECS)
            .map(|i| workspace.join(format!("extra-{i:04}")))
            .collect();
        let BuiltWatchSpecs {
            specs: capped,
            incomplete: overflow,
        } = build_config_watch_specs(workspace, many.iter());
        assert!(overflow);
        assert_eq!(capped.len(), MAX_CONFIG_WATCH_SPECS);
    }

    #[test]
    fn classify_batch_filters_noise_and_preserves_python_cache_for_non_python_edits() {
        let workspace = Path::new("/workspace");
        let mut plan = empty_plan(workspace);
        named(
            &mut plan.instruction_paths,
            workspace.join("docs"),
            [OsString::from("policy.md")],
        );
        plan.skill_paths
            .insert(workspace.join("physical-skill"), None);

        let paths_batch = |paths: &[&str]| ConfigWatchBatch {
            changed_paths: paths.iter().map(PathBuf::from).collect(),
            resync_required: false,
            coverage_lost: false,
        };

        let noise = classify_batch(
            &paths_batch(&[
                "README.md",
                "src/main.rs",
                ".agents/uploads/file.bin",
                ".agents/plugins/.rustx-staging",
                "docs/unrelated.md",
            ]),
            workspace,
            &plan,
        );
        assert!(!noise.any());

        let skill = classify_batch(
            &paths_batch(&[".agents/skills/foo/SKILL.md"]),
            workspace,
            &plan,
        );
        assert!(skill.contains(ChangedFamilies::SKILLS));
        assert!(skill.preserve_python_cache());

        let swap = classify_batch(&paths_batch(&["physical-skill"]), workspace, &plan);
        assert!(swap.contains(ChangedFamilies::SKILLS));
        assert!(swap.preserve_python_cache());

        let instr = classify_batch(&paths_batch(&["docs"]), workspace, &plan);
        assert!(instr.contains(ChangedFamilies::INSTRUCTIONS));
        assert!(instr.preserve_python_cache());

        let python = classify_batch(
            &paths_batch(&[".agents/tools/pkg/server.py"]),
            workspace,
            &plan,
        );
        assert!(python.contains(ChangedFamilies::PYTHON));
        assert!(!python.preserve_python_cache());

        let toml = classify_batch(&paths_batch(&["rustx.toml"]), workspace, &plan);
        assert!(toml.contains(ChangedFamilies::RUSTX_TOML));
        assert!(!toml.preserve_python_cache());

        let resync = classify_batch(
            &ConfigWatchBatch {
                changed_paths: Vec::new(),
                resync_required: true,
                coverage_lost: false,
            },
            workspace,
            &plan,
        );
        assert!(resync.contains(ChangedFamilies::FULL_RESYNC));
        assert!(!resync.preserve_python_cache());

        let lost = classify_batch(
            &ConfigWatchBatch {
                changed_paths: Vec::new(),
                resync_required: true,
                coverage_lost: true,
            },
            workspace,
            &plan,
        );
        assert!(lost.contains(ChangedFamilies::FULL_RESYNC));
        assert!(!lost.preserve_python_cache());
    }
}
