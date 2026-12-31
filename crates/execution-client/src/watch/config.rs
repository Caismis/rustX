use std::collections::{BTreeSet, HashMap, HashSet};
use std::io;
use std::os::unix::fs::MetadataExt as _;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, Weak, mpsc};
use std::thread::JoinHandle;

use notify::event::ModifyKind;
use notify::{Event, EventKind, RecursiveMode};
use rustx_confined_fs::PackageDirectory;
use rustx_execution_protocol::ReadError;
use rustx_execution_protocol::machine::ContextId;
use rustx_execution_protocol::watch::{
    ConfigWatchBatch, ConfigWatchReply, ConfigWatchRequest, ConfigWatchSpec,
    MAX_CONFIG_WATCH_BYTES, MAX_CONFIG_WATCH_PATHS, MAX_CONFIG_WATCH_SPECS,
    MAX_READY_CONFIG_WATCHES,
};

use crate::{mutation, read_error, relative_entry};

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
struct AuthorizationScope {
    canonical_root: PathBuf,
    device: u64,
    inode: u64,
}

impl AuthorizationScope {
    fn from_workspace(root: &PackageDirectory, workspace: &Path) -> io::Result<Self> {
        root.verify()?;
        let stat = rustix::fs::fstat(root.descriptor())?;
        #[allow(
            clippy::cast_sign_loss,
            clippy::unnecessary_cast,
            reason = "dev_t and ino_t are signed or narrower on some platforms"
        )]
        let (device, inode) = (stat.st_dev as u64, stat.st_ino as u64);
        let canonical_root = workspace.canonicalize()?;
        let canonical_meta = std::fs::metadata(&canonical_root)?;
        if (canonical_meta.dev(), canonical_meta.ino()) != (device, inode) {
            return Err(io::Error::new(
                io::ErrorKind::PermissionDenied,
                "workspace identity changed during configuration watch authorization",
            ));
        }
        Ok(Self {
            canonical_root,
            device,
            inode,
        })
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
struct WatchPath {
    path: PathBuf,
    recursive: bool,
}

#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
struct PathWatchCounts {
    non_recursive: usize,
    recursive: usize,
}

impl PathWatchCounts {
    fn add(&mut self, recursive: bool) {
        if recursive {
            self.recursive += 1;
        } else {
            self.non_recursive += 1;
        }
    }

    fn remove(&mut self, recursive: bool) {
        if recursive {
            self.recursive = self.recursive.saturating_sub(1);
        } else {
            self.non_recursive = self.non_recursive.saturating_sub(1);
        }
    }

    fn is_empty(self) -> bool {
        self.non_recursive == 0 && self.recursive == 0
    }

    fn effective_mode(self) -> Option<RecursiveMode> {
        if self.recursive > 0 {
            Some(RecursiveMode::Recursive)
        } else if self.non_recursive > 0 {
            Some(RecursiveMode::NonRecursive)
        } else {
            None
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
struct SubscriberWatchKey {
    requested: WatchPath,
    matched: WatchPath,
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct SubscriberWatchState {
    actual: WatchPath,
    last_exists: bool,
    fallback: bool,
}

#[derive(Debug)]
enum PendingKind {
    Paths {
        paths: BTreeSet<PathBuf>,
        bytes: usize,
    },
    Resync {
        coverage_lost: bool,
    },
}

impl Default for PendingKind {
    fn default() -> Self {
        Self::Paths {
            paths: BTreeSet::new(),
            bytes: 0,
        }
    }
}

#[derive(Debug, Default)]
struct PendingBatch {
    kind: PendingKind,
    has_events: bool,
    notified: bool,
}

impl PendingBatch {
    fn record_path(&mut self, relative: PathBuf) -> bool {
        self.has_events = true;
        if matches!(self.kind, PendingKind::Resync { .. }) {
            return !self.notified;
        }
        let Some(spelling) = relative.to_str() else {
            return self.mark_resync();
        };
        if relative_entry(&relative).is_err() {
            return self.mark_resync();
        }
        let charge = path_wire_charge(Path::new(spelling));
        let overflow = match &mut self.kind {
            PendingKind::Paths { paths, bytes } => {
                if paths.contains(&relative) {
                    return !self.notified;
                }
                if paths.len() >= MAX_CONFIG_WATCH_PATHS
                    || bytes.saturating_add(charge) > MAX_CONFIG_WATCH_BYTES
                {
                    true
                } else {
                    *bytes += charge;
                    paths.insert(relative);
                    false
                }
            }
            PendingKind::Resync { .. } => return !self.notified,
        };
        if overflow {
            return self.mark_resync();
        }
        !self.notified
    }

    fn mark_resync(&mut self) -> bool {
        let coverage_lost = matches!(
            self.kind,
            PendingKind::Resync {
                coverage_lost: true
            }
        );
        self.kind = PendingKind::Resync { coverage_lost };
        self.has_events = true;
        !self.notified
    }

    fn mark_coverage_lost(&mut self) -> bool {
        self.kind = PendingKind::Resync {
            coverage_lost: true,
        };
        self.has_events = true;
        !self.notified
    }

    fn drain(&mut self) -> ConfigWatchBatch {
        let kind = std::mem::take(&mut self.kind);
        self.has_events = false;
        self.notified = false;
        match kind {
            PendingKind::Paths { paths, .. } => ConfigWatchBatch {
                changed_paths: paths.into_iter().collect(),
                resync_required: false,
                coverage_lost: false,
            },
            PendingKind::Resync { coverage_lost } => ConfigWatchBatch {
                changed_paths: Vec::new(),
                resync_required: true,
                coverage_lost,
            },
        }
    }
}

struct Subscriber {
    scope: AuthorizationScope,
    workspace: PathBuf,
    watched: HashMap<SubscriberWatchKey, SubscriberWatchState>,
    pending: PendingBatch,
}

trait WatchBackend: Send {
    fn watch(&mut self, path: &Path, mode: RecursiveMode) -> notify::Result<()>;
    fn unwatch(&mut self, path: &Path) -> notify::Result<()>;
}

impl WatchBackend for notify::RecommendedWatcher {
    fn watch(&mut self, path: &Path, mode: RecursiveMode) -> notify::Result<()> {
        notify::Watcher::watch(self, path, mode)
    }

    fn unwatch(&mut self, path: &Path) -> notify::Result<()> {
        notify::Watcher::unwatch(self, path)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct InstalledWatch {
    mode: RecursiveMode,
    needs_repair: bool,
}

#[derive(Default)]
struct ConfigWatcherState {
    closed: bool,
    subscribers: HashMap<ContextId, Subscriber>,
    logical_counts: HashMap<(AuthorizationScope, PathBuf), PathWatchCounts>,
    physical_counts: HashMap<PathBuf, PathWatchCounts>,
    installed: HashMap<PathBuf, InstalledWatch>,
    backend: Option<Box<dyn WatchBackend>>,
    worker: Option<JoinHandle<()>>,
    wake: Option<Weak<mutation::Arbitration>>,
}

pub(crate) struct ConfigWatcher {
    state: Arc<Mutex<ConfigWatcherState>>,
}

impl ConfigWatcher {
    pub(crate) fn new() -> Self {
        Self {
            state: Arc::new(Mutex::new(ConfigWatcherState::default())),
        }
    }

    #[cfg(test)]
    fn with_backend_for_test(backend: Box<dyn WatchBackend>) -> Self {
        Self {
            state: Arc::new(Mutex::new(ConfigWatcherState {
                backend: Some(backend),
                ..ConfigWatcherState::default()
            })),
        }
    }

    pub(crate) fn attach_wake(&self, arbitration: &Arc<mutation::Arbitration>) {
        let should_wake = {
            let mut state = self.state.lock().expect("config watcher state");
            state.wake = Some(Arc::downgrade(arbitration));
            state
                .subscribers
                .values()
                .any(|sub| sub.pending.has_events && !sub.pending.notified)
        };
        if should_wake {
            arbitration.wake_worker();
        }
    }

    pub(crate) fn detach_wake(&self) {
        self.state.lock().expect("config watcher state").wake = None;
    }

    pub(crate) fn dispatch(
        &self,
        context: &ContextId,
        root: &PackageDirectory,
        workspace: &Path,
        request: ConfigWatchRequest,
    ) -> ConfigWatchReply {
        match request {
            ConfigWatchRequest::Sync { watches } => {
                self.sync(context.clone(), root, workspace, &watches)
            }
            ConfigWatchRequest::Drain => self.drain(context),
        }
    }

    pub(crate) fn sync(
        &self,
        context: ContextId,
        root: &PackageDirectory,
        workspace: &Path,
        watches: &[ConfigWatchSpec],
    ) -> ConfigWatchReply {
        if watches.len() > MAX_CONFIG_WATCH_SPECS {
            return ConfigWatchReply::Refused {
                kind: ReadError::Invalid,
            };
        }
        for spec in watches {
            if spec.path.as_os_str().len() > 4096
                || spec.path.to_str().is_none()
                || relative_entry(&spec.path).is_err()
            {
                return ConfigWatchReply::Refused {
                    kind: ReadError::Invalid,
                };
            }
        }
        if watches.is_empty() {
            let (reply, wake) = {
                let mut state = self.state.lock().expect("config watcher state");
                if state.closed {
                    (
                        ConfigWatchReply::Refused {
                            kind: ReadError::Unavailable,
                        },
                        None,
                    )
                } else {
                    let should_wake = state
                        .remove_subscriber(&context)
                        .is_some_and(|(_, wake)| wake);
                    let wake = should_wake
                        .then(|| state.wake.as_ref().and_then(Weak::upgrade))
                        .flatten();
                    (ConfigWatchReply::Synced { complete: true }, wake)
                }
            };
            if let Some(arbitration) = wake {
                arbitration.wake_worker();
            }
            return reply;
        }
        let scope = match AuthorizationScope::from_workspace(root, workspace) {
            Ok(scope) => scope,
            Err(error) => {
                return ConfigWatchReply::Refused {
                    kind: read_error(&error),
                };
            }
        };
        let desired_keys = build_watch_keys(workspace, &scope, watches);
        let (reply, wake) = {
            let mut state = self.state.lock().expect("config watcher state");
            if state.closed {
                (
                    ConfigWatchReply::Refused {
                        kind: ReadError::Unavailable,
                    },
                    None,
                )
            } else if let Err(error) = state.ensure_backend(&self.state) {
                tracing::warn!(%error, "configuration file watcher initialization failed");
                (
                    ConfigWatchReply::Refused {
                        kind: ReadError::Unavailable,
                    },
                    None,
                )
            } else {
                let (complete, should_wake) = state.reconcile_subscriber(
                    context,
                    scope,
                    workspace.to_path_buf(),
                    &desired_keys,
                );
                let wake = should_wake
                    .then(|| state.wake.as_ref().and_then(Weak::upgrade))
                    .flatten();
                (ConfigWatchReply::Synced { complete }, wake)
            }
        };
        if let Some(arbitration) = wake {
            arbitration.wake_worker();
        }
        reply
    }

    pub(crate) fn drain(&self, context: &ContextId) -> ConfigWatchReply {
        let mut state = self.state.lock().expect("config watcher state");
        if state.closed {
            return ConfigWatchReply::Refused {
                kind: ReadError::Unavailable,
            };
        }
        let batch = state
            .subscribers
            .get_mut(context)
            .map_or_else(ConfigWatchBatch::default, |sub| sub.pending.drain());
        ConfigWatchReply::Drained(batch)
    }

    pub(crate) fn take_ready_contexts(&self) -> Vec<ContextId> {
        let (ready, wake_more) = {
            let mut state = self.state.lock().expect("config watcher state");
            let mut ready = Vec::new();
            let mut has_remaining = false;
            for (context, subscriber) in &mut state.subscribers {
                if subscriber.pending.has_events && !subscriber.pending.notified {
                    if ready.len() < MAX_READY_CONFIG_WATCHES {
                        subscriber.pending.notified = true;
                        ready.push(context.clone());
                    } else {
                        has_remaining = true;
                        break;
                    }
                }
            }
            let wake_more = if has_remaining {
                state.wake.as_ref().and_then(Weak::upgrade)
            } else {
                None
            };
            (ready, wake_more)
        };
        if let Some(arbitration) = wake_more {
            arbitration.wake_worker();
        }
        ready
    }

    pub(crate) fn unsubscribe(&self, context: &ContextId) {
        let wake = {
            let mut state = self.state.lock().expect("config watcher state");
            let should_wake = state
                .remove_subscriber(context)
                .is_some_and(|(_, wake)| wake);
            should_wake
                .then(|| state.wake.as_ref().and_then(Weak::upgrade))
                .flatten()
        };
        if let Some(arbitration) = wake {
            arbitration.wake_worker();
        }
    }

    pub(crate) fn clear(&self) {
        let mut state = self.state.lock().expect("config watcher state");
        let contexts: Vec<_> = state.subscribers.keys().cloned().collect();
        for context in contexts {
            let _ = state.remove_subscriber(&context);
        }
        state.installed.clear();
    }

    pub(crate) fn shutdown(&self) {
        let (backend, worker) = {
            let mut state = self.state.lock().expect("config watcher state");
            state.closed = true;
            state.subscribers.clear();
            state.logical_counts.clear();
            state.physical_counts.clear();
            state.installed.clear();
            state.wake = None;
            (state.backend.take(), state.worker.take())
        };
        drop(backend);
        if let Some(worker) = worker {
            let _ = worker.join();
        }
    }

    #[cfg(test)]
    fn installed_mode_for_test(&self, path: &Path) -> Option<RecursiveMode> {
        self.installed_watch_for_test(path).map(|watch| watch.mode)
    }

    #[cfg(test)]
    fn installed_watch_for_test(&self, path: &Path) -> Option<InstalledWatch> {
        self.state
            .lock()
            .expect("config watcher state")
            .installed
            .get(path)
            .copied()
    }

    #[cfg(test)]
    fn handle_event_for_test(&self, event: notify::Result<Event>) {
        if !should_dispatch_event(&event) {
            return;
        }
        handle_native_event(&self.state, event);
    }
}

impl Drop for ConfigWatcher {
    fn drop(&mut self) {
        self.shutdown();
    }
}

impl ConfigWatcherState {
    fn ensure_backend(&mut self, shared: &Arc<Mutex<Self>>) -> io::Result<()> {
        if self.backend.is_some() {
            return Ok(());
        }
        let (event_tx, event_rx) = mpsc::channel();
        let watcher = notify::recommended_watcher(move |event: notify::Result<Event>| {
            if !should_dispatch_event(&event) {
                return;
            }
            let _ = event_tx.send(event);
        })
        .map_err(io::Error::other)?;
        let worker_state = Arc::clone(shared);
        let worker = std::thread::Builder::new()
            .name("execution-config-watch".to_owned())
            .spawn(move || {
                while let Ok(event) = event_rx.recv() {
                    handle_native_event(&worker_state, event);
                }
            })?;
        self.backend = Some(Box::new(watcher));
        self.worker = Some(worker);
        Ok(())
    }

    fn desired_mode(&self, path: &Path) -> Option<RecursiveMode> {
        self.physical_counts
            .get(path)
            .copied()
            .and_then(PathWatchCounts::effective_mode)
    }

    fn is_installed_at_desired(&self, path: &Path) -> bool {
        let Some(desired) = self.desired_mode(path) else {
            return false;
        };
        self.installed
            .get(path)
            .is_some_and(|installed| installed.mode == desired && !installed.needs_repair)
    }

    fn reconcile_subscriber(
        &mut self,
        context: ContextId,
        scope: AuthorizationScope,
        workspace: PathBuf,
        desired_keys: &[SubscriberWatchKey],
    ) -> (bool, bool) {
        let desired_set: HashSet<&SubscriberWatchKey> = desired_keys.iter().collect();
        let existing_same_scope = self
            .subscribers
            .get(&context)
            .is_some_and(|sub| sub.scope == scope && sub.workspace == workspace);
        let mut should_wake = false;
        let pending = if existing_same_scope {
            None
        } else {
            self.remove_subscriber(&context)
                .map(|(previous, remove_wake)| {
                    should_wake |= remove_wake;
                    previous.pending
                })
        };

        let mut old_watched = self
            .subscribers
            .remove(&context)
            .map(|sub| (sub.watched, sub.pending));

        let mut removed_actuals = Vec::new();
        let mut retained = HashMap::new();
        let preserved_pending = if let Some((watched, existing_pending)) = old_watched.take() {
            for (key, watch_state) in watched {
                if desired_set.contains(&key) {
                    retained.insert(key, watch_state);
                } else {
                    removed_actuals.push(watch_state.actual);
                }
            }
            existing_pending
        } else {
            pending.unwrap_or_default()
        };

        for actual in removed_actuals {
            should_wake |= self.release_watch(&scope, &actual);
        }

        let mut new_watched = HashMap::with_capacity(desired_keys.len());
        let mut complete = true;
        for key in desired_keys {
            let Some(next_state) = actual_watch_path(&scope, &key.matched) else {
                if let Some(previous) = retained.remove(key) {
                    should_wake |= self.release_watch(&scope, &previous.actual);
                }
                complete = false;
                continue;
            };
            if let Some(previous) = retained.remove(key) {
                if previous.actual == next_state.actual {
                    if !self.is_installed_at_desired(&next_state.actual.path) {
                        let (reconciled, wake) =
                            self.reconcile_physical_watch(&next_state.actual.path, false);
                        should_wake |= wake;
                        if !reconciled {
                            complete = false;
                        }
                    }
                    new_watched.insert(key.clone(), next_state);
                    continue;
                }
                let (acquired, acquire_wake) = self.acquire_watch(&scope, &next_state.actual);
                should_wake |= acquire_wake;
                if acquired {
                    should_wake |= self.release_watch(&scope, &previous.actual);
                    new_watched.insert(key.clone(), next_state);
                } else {
                    new_watched.insert(key.clone(), previous);
                    complete = false;
                }
            } else {
                let (acquired, acquire_wake) = self.acquire_watch(&scope, &next_state.actual);
                should_wake |= acquire_wake;
                if acquired {
                    new_watched.insert(key.clone(), next_state);
                } else {
                    complete = false;
                }
            }
        }

        complete &= new_watched
            .values()
            .all(|watch| self.is_installed_at_desired(&watch.actual.path));
        let transitions = new_watched
            .iter()
            .filter_map(|(key, watch)| follow_fallback(&context, &scope, key, watch))
            .collect();
        self.subscribers.insert(
            context,
            Subscriber {
                scope,
                workspace,
                watched: new_watched,
                pending: preserved_pending,
            },
        );
        let applied = apply_watch_transitions(self, transitions);
        (
            complete && applied.complete,
            should_wake || applied.should_wake,
        )
    }

    fn remove_subscriber(&mut self, context: &ContextId) -> Option<(Subscriber, bool)> {
        let subscriber = self.subscribers.remove(context)?;
        let mut should_wake = false;
        for watch_state in subscriber.watched.values() {
            should_wake |= self.release_watch(&subscriber.scope, &watch_state.actual);
        }
        Some((subscriber, should_wake))
    }

    fn acquire_watch(&mut self, scope: &AuthorizationScope, actual: &WatchPath) -> (bool, bool) {
        self.logical_counts
            .entry((scope.clone(), actual.path.clone()))
            .or_default()
            .add(actual.recursive);
        self.physical_counts
            .entry(actual.path.clone())
            .or_default()
            .add(actual.recursive);

        let attempted_mode = self.desired_mode(&actual.path);
        let (acquired, mut should_wake) = self.reconcile_physical_watch(&actual.path, false);
        if acquired {
            return (true, should_wake);
        }

        self.decrement_counts(scope, actual);
        if let Some(restored_mode) = self.desired_mode(&actual.path)
            && Some(restored_mode) != attempted_mode
        {
            let (restored, restore_wake) = self.reconcile_physical_watch(&actual.path, false);
            should_wake |= restore_wake;
            if !restored {
                should_wake |= self.mark_subscribers_coverage_lost(&actual.path);
            }
        }
        (false, should_wake)
    }

    fn release_watch(&mut self, scope: &AuthorizationScope, actual: &WatchPath) -> bool {
        let previous_desired = self.desired_mode(&actual.path);
        if !self.decrement_counts(scope, actual) {
            return false;
        }
        if self.desired_mode(&actual.path) == previous_desired {
            return false;
        }
        let (reconciled, mut should_wake) = self.reconcile_physical_watch(&actual.path, false);
        if !reconciled {
            should_wake |= self.mark_subscribers_coverage_lost(&actual.path);
        }
        should_wake
    }

    fn decrement_counts(&mut self, scope: &AuthorizationScope, actual: &WatchPath) -> bool {
        let logical_key = (scope.clone(), actual.path.clone());
        if let Some(counts) = self.logical_counts.get_mut(&logical_key) {
            counts.remove(actual.recursive);
            if counts.is_empty() {
                self.logical_counts.remove(&logical_key);
            }
        }

        let Some(counts) = self.physical_counts.get_mut(&actual.path) else {
            return false;
        };
        counts.remove(actual.recursive);
        if counts.is_empty() {
            self.physical_counts.remove(&actual.path);
        }
        true
    }

    fn reconcile_physical_watch(&mut self, path: &Path, force_rebind: bool) -> (bool, bool) {
        let desired = self.desired_mode(path);
        if self.backend.is_none() {
            self.installed.remove(path);
            return (desired.is_none(), false);
        }
        match desired {
            None => {
                let should_wake = self.installed.remove(path).is_some_and(|removed| {
                    self.unwatch_path(
                        path,
                        removed.mode == RecursiveMode::Recursive,
                        "failed to remove native configuration watch",
                    )
                });
                (true, should_wake)
            }
            Some(mode) => {
                let mut should_wake = false;
                if force_rebind && let Some(removed) = self.installed.remove(path) {
                    should_wake |= self.unwatch_path(
                        path,
                        removed.mode == RecursiveMode::Recursive,
                        "failed to unwatch replaced native configuration watch",
                    );
                }
                if let Some(current) = self.installed.get(path).copied() {
                    if current.mode == mode && !current.needs_repair {
                        return (true, should_wake);
                    }
                    if current.mode != mode {
                        self.installed.remove(path);
                        should_wake |= self.unwatch_path(
                            path,
                            current.mode == RecursiveMode::Recursive,
                            "failed to unwatch reconfigured native configuration watch",
                        );
                    }
                }
                let watch_result = self
                    .backend
                    .as_mut()
                    .expect("checked config watch backend")
                    .watch(path, mode);
                match watch_result {
                    Ok(()) => {
                        self.installed.insert(
                            path.to_path_buf(),
                            InstalledWatch {
                                mode,
                                needs_repair: false,
                            },
                        );
                        (true, should_wake)
                    }
                    Err(error) => {
                        tracing::warn!(
                            %error,
                            path = %path.display(),
                            ?mode,
                            "failed to register native configuration watch"
                        );
                        if !self.installed.contains_key(path) && mode == RecursiveMode::Recursive {
                            should_wake |= self.rollback_partial_recursive_watch(path);
                        }
                        (false, should_wake)
                    }
                }
            }
        }
    }

    fn unwatch_path(&mut self, path: &Path, recursive: bool, warning: &str) -> bool {
        if let Some(backend) = self.backend.as_mut()
            && let Err(error) = backend.unwatch(path)
        {
            tracing::warn!(%error, path = %path.display(), "{warning}");
        }
        self.restore_installed_overlaps(path, recursive)
    }

    fn rollback_partial_recursive_watch(&mut self, path: &Path) -> bool {
        let recursive_ancestors: Vec<PathBuf> = self
            .installed
            .iter()
            .filter(|(other, watch)| {
                other.as_path() != path
                    && path.starts_with(other)
                    && watch.mode == RecursiveMode::Recursive
            })
            .map(|(other, _)| other.clone())
            .collect();
        if !recursive_ancestors.is_empty() {
            let mut should_wake = false;
            for ancestor in recursive_ancestors {
                if let Some(entry) = self.installed.get_mut(&ancestor) {
                    entry.needs_repair = true;
                }
                should_wake |= self.mark_subscribers_coverage_lost(&ancestor);
            }
            return should_wake;
        }
        if let Some(backend) = self.backend.as_mut() {
            let _ = backend.unwatch(path);
        }
        self.restore_installed_overlaps(path, true)
    }

    fn restore_installed_overlaps(&mut self, path: &Path, include_descendants: bool) -> bool {
        let affected: Vec<(PathBuf, RecursiveMode)> = self
            .installed
            .iter()
            .filter(|(other, watch)| {
                other.as_path() != path
                    && ((include_descendants && other.starts_with(path))
                        || (path.starts_with(other) && watch.mode == RecursiveMode::Recursive))
            })
            .map(|(other, watch)| (other.clone(), watch.mode))
            .collect();
        if affected.is_empty() {
            return false;
        }
        let mut should_wake = false;
        for (other, mode) in affected {
            let restored = self
                .backend
                .as_mut()
                .is_some_and(|backend| backend.watch(&other, mode).is_ok());
            if let Some(entry) = self.installed.get_mut(&other) {
                entry.needs_repair = !restored;
            }
            if restored {
                should_wake |= self.mark_subscribers_resync(&other);
            } else {
                should_wake |= self.mark_subscribers_coverage_lost(&other);
            }
        }
        should_wake
    }

    fn mark_subscribers_resync(&mut self, path: &Path) -> bool {
        let mut should_wake = false;
        for subscriber in self.subscribers.values_mut() {
            if subscriber
                .watched
                .values()
                .any(|watch_state| watch_state.actual.path == path)
            {
                should_wake |= subscriber.pending.mark_resync();
            }
        }
        should_wake
    }

    fn mark_subscribers_coverage_lost(&mut self, path: &Path) -> bool {
        let mut should_wake = false;
        for subscriber in self.subscribers.values_mut() {
            if subscriber
                .watched
                .values()
                .any(|watch_state| watch_state.actual.path == path)
            {
                should_wake |= subscriber.pending.mark_coverage_lost();
            }
        }
        should_wake
    }

    fn handle_backend_error(&mut self, error: &notify::Error) -> bool {
        let mut affected_roots = Vec::new();
        if !error.paths.is_empty() && !matches!(error.kind, notify::ErrorKind::MaxFilesWatch) {
            for (watched_path, installed) in &mut self.installed {
                if error
                    .paths
                    .iter()
                    .any(|path| path.starts_with(watched_path) || watched_path.starts_with(path))
                {
                    installed.needs_repair = true;
                    affected_roots.push(watched_path.clone());
                }
            }
        }
        if affected_roots.is_empty() {
            for installed in self.installed.values_mut() {
                installed.needs_repair = true;
            }
            return self.mark_all_coverage_lost();
        }
        let mut should_wake = false;
        for watched_path in affected_roots {
            should_wake |= self.mark_subscribers_coverage_lost(&watched_path);
        }
        should_wake
    }

    fn mark_all_coverage_lost(&mut self) -> bool {
        let mut should_wake = false;
        for subscriber in self.subscribers.values_mut() {
            should_wake |= subscriber.pending.mark_coverage_lost();
        }
        should_wake
    }

    fn mark_all_resync(&mut self) -> bool {
        let mut should_wake = false;
        for subscriber in self.subscribers.values_mut() {
            should_wake |= subscriber.pending.mark_resync();
        }
        should_wake
    }
}

fn should_dispatch_event(event: &notify::Result<Event>) -> bool {
    match event {
        Ok(event) => {
            event.need_rescan()
                || matches!(
                    event.kind,
                    EventKind::Create(_) | EventKind::Modify(_) | EventKind::Remove(_)
                )
        }
        Err(_) => true,
    }
}

fn is_structural_event(kind: EventKind) -> bool {
    matches!(
        kind,
        EventKind::Create(_) | EventKind::Remove(_) | EventKind::Modify(ModifyKind::Name(_))
    )
}

fn handle_native_event(shared: &Arc<Mutex<ConfigWatcherState>>, event: notify::Result<Event>) {
    let wake = {
        let mut state = shared.lock().expect("config watcher state");
        if state.closed {
            return;
        }
        let should_wake = match event {
            Err(error) => {
                tracing::warn!(%error, "configuration file watcher error");
                state.handle_backend_error(&error)
            }
            Ok(event) => process_mutating_event(&mut state, &event),
        };
        if should_wake {
            state.wake.as_ref().and_then(Weak::upgrade)
        } else {
            None
        }
    };
    if let Some(arbitration) = wake {
        arbitration.wake_worker();
    }
}

struct WatchTransition {
    context: ContextId,
    key: SubscriberWatchKey,
    next: Option<SubscriberWatchState>,
}

fn process_mutating_event(state: &mut ConfigWatcherState, event: &Event) -> bool {
    if event.need_rescan() || event.paths.is_empty() {
        return state.mark_all_resync();
    }

    let structural = is_structural_event(event.kind);
    let paths_to_rebind = if structural {
        state
            .physical_counts
            .keys()
            .filter(|watched_path| {
                event
                    .paths
                    .iter()
                    .any(|event_path| watched_path.starts_with(event_path))
            })
            .cloned()
            .collect()
    } else {
        BTreeSet::new()
    };

    let (mut should_wake, transitions) =
        collect_subscriber_changes(&mut state.subscribers, &event.paths, structural);
    let applied = apply_watch_transitions(state, transitions);
    should_wake |= applied.should_wake;
    should_wake |= rebind_replaced_watches(state, paths_to_rebind, &applied.replaced_paths);

    should_wake
}

fn collect_subscriber_changes(
    subscribers: &mut HashMap<ContextId, Subscriber>,
    event_paths: &[PathBuf],
    structural: bool,
) -> (bool, Vec<WatchTransition>) {
    let mut should_wake = false;
    let mut transitions = Vec::new();

    for (context, subscriber) in subscribers {
        let mut matched_paths = Vec::new();
        let mut reevaluate_keys = HashSet::new();

        for (key, watch_state) in &subscriber.watched {
            let mut key_affected = false;
            for event_path in event_paths {
                if let Some(relative) =
                    changed_path_for_event(&subscriber.workspace, key, event_path)
                {
                    matched_paths.push(relative);
                    if structural
                        && (event_path == &key.matched.path
                            || event_path == &key.requested.path
                            || key.matched.path.starts_with(event_path)
                            || key.requested.path.starts_with(event_path)
                            || watch_state.actual.path.starts_with(event_path))
                    {
                        key_affected = true;
                    }
                } else if structural
                    && (watch_state.fallback
                        || event_path == &watch_state.actual.path
                        || watch_state.actual.path.starts_with(event_path))
                    && (key.matched.path.starts_with(event_path)
                        || key.requested.path.starts_with(event_path)
                        || event_path == &watch_state.actual.path)
                {
                    key_affected = true;
                }
            }
            if key_affected {
                reevaluate_keys.insert(key.clone());
            }
        }

        for relative in matched_paths {
            should_wake |= subscriber.pending.record_path(relative);
        }

        for key in reevaluate_keys {
            let next = actual_watch_path(&subscriber.scope, &key.matched);
            transitions.push(WatchTransition {
                context: context.clone(),
                key,
                next,
            });
        }
    }

    (should_wake, transitions)
}

fn follow_fallback(
    context: &ContextId,
    scope: &AuthorizationScope,
    key: &SubscriberWatchKey,
    watch: &SubscriberWatchState,
) -> Option<WatchTransition> {
    if !watch.fallback {
        return None;
    }
    let current = actual_watch_path(scope, &key.matched)?;
    if (current.fallback && current.actual.path == watch.actual.path)
        || !current.actual.path.starts_with(&watch.actual.path)
    {
        return None;
    }
    Some(WatchTransition {
        context: context.clone(),
        key: key.clone(),
        next: Some(current),
    })
}

struct AppliedTransitions {
    should_wake: bool,
    replaced_paths: BTreeSet<PathBuf>,
    complete: bool,
}

fn apply_watch_transitions(
    state: &mut ConfigWatcherState,
    mut transitions: Vec<WatchTransition>,
) -> AppliedTransitions {
    let mut complete = true;
    let mut should_wake = false;
    let mut replaced_paths = BTreeSet::new();

    while let Some(WatchTransition { context, key, next }) = transitions.pop() {
        let Some(sub) = state.subscribers.get_mut(&context) else {
            continue;
        };
        let Some(previous) = sub.watched.get(&key).cloned() else {
            continue;
        };
        if previous.last_exists != next.as_ref().is_some_and(|current| current.last_exists)
            && let Ok(relative) = key.requested.path.strip_prefix(&sub.workspace)
        {
            should_wake |= sub.pending.record_path(relative.to_path_buf());
        }
        let scope = sub.scope.clone();
        match next {
            Some(next_state) if next_state.actual == previous.actual => {
                sub.watched.insert(key, next_state);
            }
            Some(next_state) => {
                let was_installed = state.installed.contains_key(&next_state.actual.path);
                let (acquired, acquire_wake) = state.acquire_watch(&scope, &next_state.actual);
                should_wake |= acquire_wake;
                if acquired {
                    should_wake |= state.release_watch(&scope, &previous.actual);
                    if !was_installed {
                        replaced_paths.insert(next_state.actual.path.clone());
                    }
                    transitions.extend(follow_fallback(&context, &scope, &key, &next_state));
                    if let Some(sub) = state.subscribers.get_mut(&context) {
                        sub.watched.insert(key, next_state);
                    }
                } else if let Some(sub) = state.subscribers.get_mut(&context) {
                    complete = false;
                    should_wake |= sub.pending.mark_coverage_lost();
                }
            }
            None => {
                complete = false;
                should_wake |= state.release_watch(&scope, &previous.actual);
                if let Some(sub) = state.subscribers.get_mut(&context) {
                    sub.watched.remove(&key);
                    should_wake |= sub.pending.mark_coverage_lost();
                }
            }
        }
    }

    AppliedTransitions {
        should_wake,
        replaced_paths,
        complete,
    }
}

fn rebind_replaced_watches(
    state: &mut ConfigWatcherState,
    paths_to_rebind: BTreeSet<PathBuf>,
    replaced_paths: &BTreeSet<PathBuf>,
) -> bool {
    let mut should_wake = false;
    for path in paths_to_rebind {
        if replaced_paths.contains(&path) {
            continue;
        }
        let (rebound, wake) = state.reconcile_physical_watch(&path, true);
        should_wake |= wake;
        if !rebound {
            should_wake |= state.mark_subscribers_coverage_lost(&path);
        }
    }
    should_wake
}

fn build_watch_keys(
    workspace: &Path,
    scope: &AuthorizationScope,
    watches: &[ConfigWatchSpec],
) -> Vec<SubscriberWatchKey> {
    let mut seen = HashSet::with_capacity(watches.len());
    let mut keys = Vec::with_capacity(watches.len());
    for spec in watches {
        let key = SubscriberWatchKey {
            requested: WatchPath {
                path: join_relative(workspace, &spec.path),
                recursive: spec.recursive,
            },
            matched: WatchPath {
                path: resolve_matched_path(scope, &spec.path),
                recursive: spec.recursive,
            },
        };
        if seen.insert(key.clone()) {
            keys.push(key);
        }
    }
    keys
}

fn join_relative(base: &Path, relative: &Path) -> PathBuf {
    if relative.as_os_str().is_empty() {
        base.to_path_buf()
    } else {
        base.join(relative)
    }
}

fn resolve_matched_path(scope: &AuthorizationScope, relative: &Path) -> PathBuf {
    let target = join_relative(&scope.canonical_root, relative);
    let mut cursor = target.as_path();
    loop {
        if let Ok(resolved) = cursor.canonicalize() {
            if resolved.starts_with(&scope.canonical_root) {
                let tail = target
                    .strip_prefix(cursor)
                    .unwrap_or_else(|_| Path::new(""));
                return join_relative(&resolved, tail);
            }
            return target;
        }
        if cursor == scope.canonical_root {
            return target;
        }
        let Some(parent) = cursor.parent() else {
            return target;
        };
        cursor = parent;
    }
}

fn watch_parent_directory_for_atomic_saves(
    scope: &AuthorizationScope,
    file_path: &Path,
) -> Option<SubscriberWatchState> {
    let parent = file_path.parent()?;
    if !parent.starts_with(&scope.canonical_root) {
        return None;
    }
    if !parent
        .canonicalize()
        .is_ok_and(|resolved| resolved.starts_with(&scope.canonical_root))
    {
        return None;
    }
    Some(SubscriberWatchState {
        actual: WatchPath {
            path: parent.to_path_buf(),
            recursive: false,
        },
        last_exists: true,
        fallback: false,
    })
}

fn actual_watch_path(
    scope: &AuthorizationScope,
    matched: &WatchPath,
) -> Option<SubscriberWatchState> {
    if !matched.path.starts_with(&scope.canonical_root) {
        return None;
    }
    if let Ok(meta) = std::fs::symlink_metadata(&matched.path) {
        if meta.is_dir() {
            if matched
                .path
                .canonicalize()
                .is_ok_and(|resolved| resolved.starts_with(&scope.canonical_root))
            {
                return Some(SubscriberWatchState {
                    actual: WatchPath {
                        path: matched.path.clone(),
                        recursive: matched.recursive,
                    },
                    last_exists: true,
                    fallback: false,
                });
            }
        } else if meta.is_file()
            && let Some(state) = watch_parent_directory_for_atomic_saves(scope, &matched.path)
        {
            return Some(state);
        }
    }

    let mut cursor = matched.path.parent();
    while let Some(ancestor) = cursor {
        if !ancestor.starts_with(&scope.canonical_root) {
            break;
        }
        if let Ok(meta) = std::fs::symlink_metadata(ancestor)
            && meta.is_dir()
            && ancestor
                .canonicalize()
                .is_ok_and(|resolved| resolved.starts_with(&scope.canonical_root))
        {
            return Some(SubscriberWatchState {
                actual: WatchPath {
                    path: ancestor.to_path_buf(),
                    recursive: false,
                },
                last_exists: false,
                fallback: true,
            });
        }
        if ancestor == scope.canonical_root {
            break;
        }
        cursor = ancestor.parent();
    }
    None
}

fn matches_watch(watch: &WatchPath, event_path: &Path) -> bool {
    if watch.recursive {
        event_path.starts_with(&watch.path)
    } else {
        event_path == watch.path || event_path.parent() == Some(watch.path.as_path())
    }
}

fn changed_path_for_event(
    workspace: &Path,
    key: &SubscriberWatchKey,
    event_path: &Path,
) -> Option<PathBuf> {
    if matches_watch(&key.matched, event_path) {
        let suffix = event_path.strip_prefix(&key.matched.path).ok()?;
        let base_relative = key.requested.path.strip_prefix(workspace).ok()?;
        return Some(join_relative(base_relative, suffix));
    }
    if matches_watch(&key.requested, event_path) {
        return event_path
            .strip_prefix(workspace)
            .ok()
            .map(Path::to_path_buf);
    }
    None
}

fn path_wire_charge(path: &Path) -> usize {
    path.as_os_str().len().saturating_mul(6).saturating_add(8)
}

#[cfg(test)]
mod tests {
    mod histories;

    use super::*;
    use notify::event::{AccessKind, AccessMode, CreateKind, DataChange, RenameMode};
    use rustx_execution_protocol::{Generation, SessionId};
    use std::fs;
    use std::time::{Duration, Instant};

    #[derive(Debug, Clone, PartialEq, Eq)]
    enum BackendCall {
        Watch(PathBuf, RecursiveMode),
        Unwatch(PathBuf),
    }

    type WatchHook = Arc<Mutex<Option<Box<dyn FnMut(&Path) + Send>>>>;

    struct RecordingBackend {
        calls: Arc<Mutex<Vec<BackendCall>>>,
        active_watches: Arc<Mutex<HashMap<PathBuf, RecursiveMode>>>,
        fail_watches: Arc<Mutex<HashSet<PathBuf>>>,
        partial_fail_roots: Arc<Mutex<HashMap<PathBuf, Vec<PathBuf>>>>,
        failed_watch_attempts: Arc<Mutex<Vec<(PathBuf, RecursiveMode)>>>,
        before_watch: WatchHook,
        on_unwatch: WatchHook,
    }

    struct RecordingRig {
        watcher: ConfigWatcher,
        calls: Arc<Mutex<Vec<BackendCall>>>,
        active_watches: Arc<Mutex<HashMap<PathBuf, RecursiveMode>>>,
        fail_watches: Arc<Mutex<HashSet<PathBuf>>>,
        partial_fail_roots: Arc<Mutex<HashMap<PathBuf, Vec<PathBuf>>>>,
        failed_watch_attempts: Arc<Mutex<Vec<(PathBuf, RecursiveMode)>>>,
        before_watch: WatchHook,
        on_unwatch: WatchHook,
    }

    impl RecordingRig {
        fn create() -> Self {
            let calls = Arc::new(Mutex::new(Vec::new()));
            let active_watches = Arc::new(Mutex::new(HashMap::new()));
            let fail_watches = Arc::new(Mutex::new(HashSet::new()));
            let partial_fail_roots = Arc::new(Mutex::new(HashMap::new()));
            let failed_watch_attempts = Arc::new(Mutex::new(Vec::new()));
            let before_watch = Arc::new(Mutex::new(None));
            let on_unwatch = Arc::new(Mutex::new(None));
            let backend = Box::new(RecordingBackend {
                calls: Arc::clone(&calls),
                active_watches: Arc::clone(&active_watches),
                fail_watches: Arc::clone(&fail_watches),
                partial_fail_roots: Arc::clone(&partial_fail_roots),
                failed_watch_attempts: Arc::clone(&failed_watch_attempts),
                before_watch: Arc::clone(&before_watch),
                on_unwatch: Arc::clone(&on_unwatch),
            });
            Self {
                watcher: ConfigWatcher::with_backend_for_test(backend),
                calls,
                active_watches,
                fail_watches,
                partial_fail_roots,
                failed_watch_attempts,
                before_watch,
                on_unwatch,
            }
        }
    }

    impl WatchBackend for RecordingBackend {
        fn watch(&mut self, path: &Path, mode: RecursiveMode) -> notify::Result<()> {
            if let Some(hook) = self.before_watch.lock().unwrap().as_mut() {
                hook(path);
            }
            if let Some(partial_children) =
                self.partial_fail_roots.lock().unwrap().get(path).cloned()
            {
                let mut active = self.active_watches.lock().unwrap();
                active.insert(path.to_path_buf(), mode);
                for child in partial_children {
                    active.insert(child, mode);
                }
                self.failed_watch_attempts
                    .lock()
                    .unwrap()
                    .push((path.to_path_buf(), mode));
                return Err(notify::Error::new(notify::ErrorKind::MaxFilesWatch)
                    .add_path(path.join("failing_child")));
            }
            if self.fail_watches.lock().unwrap().contains(path) {
                self.failed_watch_attempts
                    .lock()
                    .unwrap()
                    .push((path.to_path_buf(), mode));
                return Err(notify::Error::new(notify::ErrorKind::MaxFilesWatch)
                    .add_path(path.to_path_buf()));
            }
            self.active_watches
                .lock()
                .unwrap()
                .insert(path.to_path_buf(), mode);
            self.calls
                .lock()
                .unwrap()
                .push(BackendCall::Watch(path.to_path_buf(), mode));
            Ok(())
        }

        fn unwatch(&mut self, path: &Path) -> notify::Result<()> {
            let mut active = self.active_watches.lock().unwrap();
            let Some(removed_mode) = active.remove(path) else {
                return Err(notify::Error::watch_not_found().add_path(path.to_path_buf()));
            };
            if removed_mode == RecursiveMode::Recursive {
                active.retain(|watched, _| !watched.starts_with(path));
            }
            drop(active);
            self.calls
                .lock()
                .unwrap()
                .push(BackendCall::Unwatch(path.to_path_buf()));
            if let Some(hook) = self.on_unwatch.lock().unwrap().as_mut() {
                hook(path);
            }
            Ok(())
        }
    }

    fn context(name: &str, generation: u64) -> ContextId {
        ContextId {
            session: SessionId::new(name),
            generation: Generation::try_from(generation).unwrap(),
        }
    }

    fn spec(path: &str, recursive: bool) -> ConfigWatchSpec {
        ConfigWatchSpec {
            path: PathBuf::from(path),
            recursive,
        }
    }

    fn wait_for_change(
        watcher: &ConfigWatcher,
        arbitration: &mutation::Arbitration,
        context: &ContextId,
        expected: &str,
    ) {
        let deadline = Instant::now() + Duration::from_secs(5);
        loop {
            if watcher.take_ready_contexts().contains(context) {
                let ConfigWatchReply::Drained(batch) = watcher.drain(context) else {
                    panic!("expected drained batch");
                };
                assert!(!batch.coverage_lost && !batch.resync_required, "{batch:?}");
                if batch
                    .changed_paths
                    .iter()
                    .any(|path| path.starts_with(expected))
                {
                    return;
                }
            }
            let remaining = deadline.saturating_duration_since(Instant::now());
            assert!(
                !remaining.is_zero(),
                "timed out waiting for configuration change at {expected}"
            );
            let _ = arbitration.wait_worker(remaining.min(Duration::from_millis(50)));
        }
    }

    #[test]
    fn access_events_produce_zero_deliveries_and_zero_wakeups() {
        let temp = tempfile::tempdir().unwrap();
        let workspace = temp.path().canonicalize().unwrap();
        fs::write(workspace.join("AGENTS.md"), b"initial").unwrap();
        let root = PackageDirectory::open(&workspace).unwrap();

        let rig = RecordingRig::create();
        let watcher = &rig.watcher;
        let arbitration = Arc::new(mutation::Arbitration::new());
        watcher.attach_wake(&arbitration);

        let ctx = context("s1", 1);
        assert_eq!(
            watcher.sync(ctx.clone(), &root, &workspace, &[spec("AGENTS.md", false)]),
            ConfigWatchReply::Synced { complete: true }
        );

        for kind in [
            EventKind::Access(AccessKind::Open(AccessMode::Read)),
            EventKind::Access(AccessKind::Read),
            EventKind::Access(AccessKind::Close(AccessMode::Read)),
            EventKind::Access(AccessKind::Close(AccessMode::Write)),
        ] {
            watcher
                .handle_event_for_test(Ok(Event::new(kind).add_path(workspace.join("AGENTS.md"))));
        }

        assert_eq!(watcher.take_ready_contexts(), Vec::new());
        assert_eq!(
            watcher.drain(&ctx),
            ConfigWatchReply::Drained(ConfigWatchBatch::default())
        );

        let real = ConfigWatcher::new();
        let real_arb = Arc::new(mutation::Arbitration::new());
        real.attach_wake(&real_arb);
        assert_eq!(
            real.sync(ctx.clone(), &root, &workspace, &[spec("AGENTS.md", false)]),
            ConfigWatchReply::Synced { complete: true }
        );
        for _ in 0..10 {
            let _ = fs::read_to_string(workspace.join("AGENTS.md")).unwrap();
        }
        assert!(!real_arb.wait_worker(Duration::from_millis(80)));
        assert_eq!(real.take_ready_contexts(), Vec::new());
        real.shutdown();
    }

    #[test]
    fn shared_native_registration_refcounts_from_one_to_two_to_one_to_zero() {
        let temp = tempfile::tempdir().unwrap();
        let workspace = temp.path().canonicalize().unwrap();
        let skills_dir = workspace.join(".agents/skills");
        fs::create_dir_all(&skills_dir).unwrap();
        let root = PackageDirectory::open(&workspace).unwrap();

        let rig = RecordingRig::create();
        let watcher = &rig.watcher;
        let calls = &rig.calls;
        let c1 = context("s1", 1);
        let c2 = context("s2", 2);

        assert_eq!(
            watcher.sync(
                c1.clone(),
                &root,
                &workspace,
                &[spec(".agents/skills", true)]
            ),
            ConfigWatchReply::Synced { complete: true }
        );
        assert_eq!(
            *calls.lock().unwrap(),
            vec![BackendCall::Watch(
                skills_dir.clone(),
                RecursiveMode::Recursive
            )]
        );

        assert_eq!(
            watcher.sync(
                c2.clone(),
                &root,
                &workspace,
                &[spec(".agents/skills", true)]
            ),
            ConfigWatchReply::Synced { complete: true }
        );
        assert_eq!(calls.lock().unwrap().len(), 1);

        watcher.unsubscribe(&c1);
        assert_eq!(calls.lock().unwrap().len(), 1);

        watcher.unsubscribe(&c2);
        assert_eq!(
            *calls.lock().unwrap(),
            vec![
                BackendCall::Watch(skills_dir.clone(), RecursiveMode::Recursive),
                BackendCall::Unwatch(skills_dir),
            ]
        );
    }

    #[test]
    fn authorization_scopes_are_isolated_for_delivery_and_unwatch() {
        let temp = tempfile::tempdir().unwrap();
        let ws_a = temp.path().canonicalize().unwrap().join("ws_a");
        let ws_b = temp.path().canonicalize().unwrap().join("ws_b");
        fs::create_dir_all(ws_a.join(".agents")).unwrap();
        fs::create_dir_all(ws_b.join(".agents")).unwrap();
        let root_a = PackageDirectory::open(&ws_a).unwrap();
        let root_b = PackageDirectory::open(&ws_b).unwrap();

        let rig = RecordingRig::create();
        let watcher = &rig.watcher;
        let calls = &rig.calls;
        let ctx_a = context("session-a", 1);
        let ctx_b = context("session-b", 2);

        assert_eq!(
            watcher.sync(ctx_a.clone(), &root_a, &ws_a, &[spec(".agents", true)]),
            ConfigWatchReply::Synced { complete: true }
        );
        assert_eq!(
            watcher.sync(ctx_b.clone(), &root_b, &ws_b, &[spec(".agents", true)]),
            ConfigWatchReply::Synced { complete: true }
        );

        watcher
            .handle_event_for_test(Ok(Event::new(EventKind::Create(CreateKind::File))
                .add_path(ws_a.join(".agents/skill.md"))));
        assert_eq!(watcher.take_ready_contexts(), vec![ctx_a.clone()]);
        assert_eq!(
            watcher.drain(&ctx_a),
            ConfigWatchReply::Drained(ConfigWatchBatch {
                changed_paths: vec![PathBuf::from(".agents/skill.md")],
                resync_required: false,
                coverage_lost: false,
            })
        );
        assert_eq!(
            watcher.drain(&ctx_b),
            ConfigWatchReply::Drained(ConfigWatchBatch::default())
        );

        watcher.unsubscribe(&ctx_a);
        assert_eq!(
            calls.lock().unwrap().last(),
            Some(&BackendCall::Unwatch(ws_a.join(".agents")))
        );

        watcher.handle_event_for_test(Ok(Event::new(EventKind::Modify(ModifyKind::Data(
            DataChange::Content,
        )))
        .add_path(ws_b.join(".agents/config.toml"))));
        assert_eq!(watcher.take_ready_contexts(), vec![ctx_b.clone()]);
        assert_eq!(
            watcher.drain(&ctx_b),
            ConfigWatchReply::Drained(ConfigWatchBatch {
                changed_paths: vec![PathBuf::from(".agents/config.toml")],
                resync_required: false,
                coverage_lost: false,
            })
        );
    }

    #[test]
    fn missing_root_watches_nearest_ancestor_and_promotes_as_components_appear() {
        let temp = tempfile::tempdir().unwrap();
        let workspace = temp.path().canonicalize().unwrap();
        let root = PackageDirectory::open(&workspace).unwrap();

        let rig = RecordingRig::create();
        let watcher = &rig.watcher;
        let calls = &rig.calls;
        let ctx = context("s1", 1);

        assert_eq!(
            watcher.sync(
                ctx.clone(),
                &root,
                &workspace,
                &[spec(".agents/skills", true)]
            ),
            ConfigWatchReply::Synced { complete: true }
        );
        assert_eq!(
            *calls.lock().unwrap(),
            vec![BackendCall::Watch(
                workspace.clone(),
                RecursiveMode::NonRecursive
            )]
        );

        fs::create_dir(workspace.join(".agents")).unwrap();
        watcher
            .handle_event_for_test(Ok(Event::new(EventKind::Create(CreateKind::Folder))
                .add_path(workspace.join(".agents"))));
        assert_eq!(
            *calls.lock().unwrap(),
            vec![
                BackendCall::Watch(workspace.clone(), RecursiveMode::NonRecursive),
                BackendCall::Watch(workspace.join(".agents"), RecursiveMode::NonRecursive),
                BackendCall::Unwatch(workspace.clone()),
            ]
        );
        assert_eq!(watcher.take_ready_contexts(), Vec::new());

        fs::create_dir(workspace.join(".agents/skills")).unwrap();
        watcher.handle_event_for_test(Ok(Event::new(EventKind::Create(CreateKind::Folder))
            .add_path(workspace.join(".agents/skills"))));
        assert_eq!(
            *calls.lock().unwrap(),
            vec![
                BackendCall::Watch(workspace.clone(), RecursiveMode::NonRecursive),
                BackendCall::Watch(workspace.join(".agents"), RecursiveMode::NonRecursive),
                BackendCall::Unwatch(workspace.clone()),
                BackendCall::Watch(workspace.join(".agents/skills"), RecursiveMode::Recursive),
                BackendCall::Unwatch(workspace.join(".agents")),
            ]
        );
        assert_eq!(watcher.take_ready_contexts(), vec![ctx.clone()]);
        assert_eq!(
            watcher.drain(&ctx),
            ConfigWatchReply::Drained(ConfigWatchBatch {
                changed_paths: vec![PathBuf::from(".agents/skills")],
                resync_required: false,
                coverage_lost: false,
            })
        );
    }

    #[test]
    fn initial_sync_covers_a_target_created_during_fallback_registration() {
        for fail in [false, true] {
            let temp = tempfile::tempdir().unwrap();
            let workspace = temp.path().canonicalize().unwrap();
            let root = PackageDirectory::open(&workspace).unwrap();
            let rig = RecordingRig::create();
            let ctx = context("s1", 1);
            let parent = workspace.join(".agents");
            let skills = parent.join("skills");
            fs::create_dir(&parent).unwrap();
            *rig.before_watch.lock().unwrap() = Some(Box::new(|path| {
                if path.ends_with(".agents") {
                    fs::create_dir(path.join("skills")).unwrap();
                }
            }));
            if fail {
                rig.fail_watches.lock().unwrap().insert(skills.clone());
            }
            let sync = || {
                rig.watcher.sync(
                    ctx.clone(),
                    &root,
                    &workspace,
                    &[spec(".agents/skills", true)],
                )
            };
            assert_eq!(sync(), ConfigWatchReply::Synced { complete: !fail });
            assert_eq!(rig.watcher.take_ready_contexts(), vec![ctx.clone()]);
            if fail {
                assert!(matches!(
                    rig.watcher.drain(&ctx),
                    ConfigWatchReply::Drained(ConfigWatchBatch {
                        coverage_lost: true,
                        ..
                    })
                ));
                rig.fail_watches.lock().unwrap().clear();
                assert_eq!(sync(), ConfigWatchReply::Synced { complete: true });
            }
            assert_eq!(
                *rig.active_watches.lock().unwrap(),
                HashMap::from([(skills, RecursiveMode::Recursive)])
            );
        }
    }

    #[test]
    fn target_created_while_arming_its_parent_wakes_the_subscriber() {
        let temp = tempfile::tempdir().unwrap();
        let workspace = temp.path().canonicalize().unwrap();
        let root = PackageDirectory::open(&workspace).unwrap();
        let rig = RecordingRig::create();
        let ctx = context("s1", 1);
        assert_eq!(
            rig.watcher.sync(
                ctx.clone(),
                &root,
                &workspace,
                &[spec(".agents/skills", true)]
            ),
            ConfigWatchReply::Synced { complete: true }
        );
        let parent = workspace.join(".agents");
        fs::create_dir(&parent).unwrap();
        *rig.before_watch.lock().unwrap() = Some(Box::new(|path| {
            if path.ends_with(".agents") {
                fs::create_dir(path.join("skills")).unwrap();
            }
        }));
        rig.watcher.handle_event_for_test(Ok(
            Event::new(EventKind::Create(CreateKind::Folder)).add_path(parent.clone())
        ));
        assert_eq!(
            *rig.active_watches.lock().unwrap(),
            HashMap::from([(parent.join("skills"), RecursiveMode::Recursive)])
        );
        assert_eq!(rig.watcher.take_ready_contexts(), vec![ctx.clone()]);
        assert_eq!(
            rig.watcher.drain(&ctx),
            ConfigWatchReply::Drained(ConfigWatchBatch {
                changed_paths: vec![PathBuf::from(".agents/skills")],
                resync_required: false,
                coverage_lost: false,
            })
        );
    }

    #[test]
    fn atomic_drain_and_rearm_never_loses_concurrent_wakeups() {
        let temp = tempfile::tempdir().unwrap();
        let workspace = temp.path().canonicalize().unwrap();
        fs::create_dir(workspace.join(".agents")).unwrap();
        let root = PackageDirectory::open(&workspace).unwrap();

        let rig = RecordingRig::create();
        let watcher = &rig.watcher;
        let arbitration = Arc::new(mutation::Arbitration::new());
        watcher.attach_wake(&arbitration);
        let ctx = context("s1", 1);

        assert_eq!(
            watcher.sync(ctx.clone(), &root, &workspace, &[spec(".agents", true)]),
            ConfigWatchReply::Synced { complete: true }
        );

        watcher
            .handle_event_for_test(Ok(Event::new(EventKind::Create(CreateKind::File))
                .add_path(workspace.join(".agents/a"))));
        assert_eq!(watcher.take_ready_contexts(), vec![ctx.clone()]);
        assert_eq!(watcher.take_ready_contexts(), Vec::new());

        watcher
            .handle_event_for_test(Ok(Event::new(EventKind::Create(CreateKind::File))
                .add_path(workspace.join(".agents/b"))));
        assert_eq!(watcher.take_ready_contexts(), Vec::new());

        assert_eq!(
            watcher.drain(&ctx),
            ConfigWatchReply::Drained(ConfigWatchBatch {
                changed_paths: vec![PathBuf::from(".agents/a"), PathBuf::from(".agents/b")],
                resync_required: false,
                coverage_lost: false,
            })
        );

        watcher
            .handle_event_for_test(Ok(Event::new(EventKind::Create(CreateKind::File))
                .add_path(workspace.join(".agents/c"))));
        assert_eq!(watcher.take_ready_contexts(), vec![ctx.clone()]);
        assert_eq!(
            watcher.drain(&ctx),
            ConfigWatchReply::Drained(ConfigWatchBatch {
                changed_paths: vec![PathBuf::from(".agents/c")],
                resync_required: false,
                coverage_lost: false,
            })
        );
    }

    #[test]
    fn pending_batch_overflow_clears_paths_and_sets_resync_required() {
        let temp = tempfile::tempdir().unwrap();
        let workspace = temp.path().canonicalize().unwrap();
        fs::create_dir(workspace.join(".agents")).unwrap();
        let root = PackageDirectory::open(&workspace).unwrap();

        let rig = RecordingRig::create();
        let watcher = &rig.watcher;
        let ctx = context("s1", 1);

        assert_eq!(
            watcher.sync(ctx.clone(), &root, &workspace, &[spec(".agents", true)]),
            ConfigWatchReply::Synced { complete: true }
        );

        for index in 0..=MAX_CONFIG_WATCH_PATHS {
            watcher.handle_event_for_test(Ok(Event::new(EventKind::Create(CreateKind::File))
                .add_path(workspace.join(format!(".agents/file-{index:03}")))));
        }

        assert_eq!(watcher.take_ready_contexts(), vec![ctx.clone()]);
        assert_eq!(
            watcher.drain(&ctx),
            ConfigWatchReply::Drained(ConfigWatchBatch {
                changed_paths: Vec::new(),
                resync_required: true,
                coverage_lost: false,
            })
        );

        let long_name = "x".repeat(500);
        for index in 0..10 {
            watcher.handle_event_for_test(Ok(Event::new(EventKind::Create(CreateKind::File))
                .add_path(workspace.join(format!(".agents/{index}-{long_name}")))));
        }
        assert_eq!(watcher.take_ready_contexts(), vec![ctx.clone()]);
        assert_eq!(
            watcher.drain(&ctx),
            ConfigWatchReply::Drained(ConfigWatchBatch {
                changed_paths: Vec::new(),
                resync_required: true,
                coverage_lost: false,
            })
        );
    }

    #[test]
    fn backend_error_and_rescan_flag_mark_all_active_subscribers_for_resync() {
        let temp = tempfile::tempdir().unwrap();
        let workspace = temp.path().canonicalize().unwrap();
        fs::create_dir(workspace.join(".agents")).unwrap();
        let root = PackageDirectory::open(&workspace).unwrap();

        let rig = RecordingRig::create();
        let watcher = &rig.watcher;
        let ctx = context("s1", 1);
        rig.fail_watches
            .lock()
            .unwrap()
            .insert(workspace.join(".agents"));
        assert_eq!(
            watcher.sync(ctx.clone(), &root, &workspace, &[spec(".agents", true)]),
            ConfigWatchReply::Synced { complete: false }
        );
        rig.fail_watches.lock().unwrap().clear();
        assert_eq!(
            watcher.sync(ctx.clone(), &root, &workspace, &[spec(".agents", true)]),
            ConfigWatchReply::Synced { complete: true }
        );

        watcher.handle_event_for_test(Err(notify::Error::generic("inotify queue overflow")));
        assert_eq!(watcher.take_ready_contexts(), vec![ctx.clone()]);
        assert_eq!(
            watcher.drain(&ctx),
            ConfigWatchReply::Drained(ConfigWatchBatch {
                changed_paths: Vec::new(),
                resync_required: true,
                coverage_lost: true,
            })
        );

        let rescan = Event::new(EventKind::Other).set_flag(notify::event::Flag::Rescan);
        watcher.handle_event_for_test(Ok(rescan));
        assert_eq!(watcher.take_ready_contexts(), vec![ctx.clone()]);
        assert_eq!(
            watcher.drain(&ctx),
            ConfigWatchReply::Drained(ConfigWatchBatch {
                changed_paths: Vec::new(),
                resync_required: true,
                coverage_lost: false,
            })
        );
    }

    #[test]
    fn real_native_watcher_handles_in_place_directory_replacement_and_atomic_file_saves() {
        let temp = tempfile::tempdir().unwrap();
        let workspace = temp.path().canonicalize().unwrap();
        let skills = workspace.join(".agents/skills");
        fs::create_dir_all(&skills).unwrap();
        fs::write(workspace.join("AGENTS.md"), b"v1").unwrap();
        let root = PackageDirectory::open(&workspace).unwrap();

        let watcher = ConfigWatcher::new();
        let arbitration = Arc::new(mutation::Arbitration::new());
        watcher.attach_wake(&arbitration);
        let ctx = context("s1", 1);

        assert_eq!(
            watcher.sync(
                ctx.clone(),
                &root,
                &workspace,
                &[spec("AGENTS.md", false), spec(".agents/skills", true)]
            ),
            ConfigWatchReply::Synced { complete: true }
        );

        let save = |version: &[u8]| {
            let staging = workspace.join(".AGENTS.md.tmp");
            fs::write(&staging, version).unwrap();
            fs::rename(&staging, workspace.join("AGENTS.md")).unwrap();
            wait_for_change(&watcher, &arbitration, &ctx, "AGENTS.md");
        };
        save(b"v2");

        let replacement = workspace.join(".agents/skills.new");
        let backup = workspace.join(".agents/skills.old");
        fs::create_dir(&replacement).unwrap();
        fs::rename(&skills, &backup).unwrap();
        fs::rename(&replacement, &skills).unwrap();
        wait_for_change(&watcher, &arbitration, &ctx, ".agents/skills");

        // Separate the saves so duplicate rename callbacks cannot satisfy both waits.
        save(b"v3");
        fs::create_dir(skills.join("new-skill")).unwrap();
        fs::write(skills.join("new-skill/SKILL.md"), b"# Skill").unwrap();
        wait_for_change(&watcher, &arbitration, &ctx, ".agents/skills/new-skill");

        watcher.shutdown();
    }

    #[test]
    fn replacement_before_fallback_registration_restores_recursive_coverage() {
        let temp = tempfile::tempdir().unwrap();
        let workspace = temp.path().canonicalize().unwrap();
        let parent = workspace.join(".agents");
        let skills = parent.join("skills");
        let replacement = parent.join("skills.new");
        fs::create_dir_all(&skills).unwrap();
        fs::create_dir(&replacement).unwrap();
        let root = PackageDirectory::open(&workspace).unwrap();
        let rig = RecordingRig::create();
        let ctx = context("s1", 1);
        assert_eq!(
            rig.watcher.sync(
                ctx.clone(),
                &root,
                &workspace,
                &[spec(".agents/skills", true)]
            ),
            ConfigWatchReply::Synced { complete: true }
        );

        fs::rename(&skills, parent.join("skills.old")).unwrap();
        *rig.before_watch.lock().unwrap() = Some(Box::new(move |path| {
            if path == parent {
                fs::rename(&replacement, path.join("skills")).unwrap();
            }
        }));
        rig.watcher
            .handle_event_for_test(Ok(Event::new(EventKind::Modify(ModifyKind::Name(
                RenameMode::From,
            )))
            .add_path(skills.clone())));

        assert!(skills.is_dir());
        assert_eq!(
            *rig.active_watches.lock().unwrap(),
            HashMap::from([(skills, RecursiveMode::Recursive)])
        );
        let ConfigWatchReply::Drained(batch) = rig.watcher.drain(&ctx) else {
            panic!("expected drained batch");
        };
        assert!(!batch.coverage_lost && !batch.resync_required);
        assert_eq!(batch.changed_paths, [PathBuf::from(".agents/skills")]);
    }

    #[test]
    fn rebind_fires_on_directory_rename_event_with_recording_backend() {
        let temp = tempfile::tempdir().unwrap();
        let workspace = temp.path().canonicalize().unwrap();
        let skills = workspace.join(".agents/skills");
        fs::create_dir_all(&skills).unwrap();
        let root = PackageDirectory::open(&workspace).unwrap();

        let rig = RecordingRig::create();
        let watcher = &rig.watcher;
        let calls = &rig.calls;
        let ctx = context("s1", 1);

        assert_eq!(
            watcher.sync(
                ctx.clone(),
                &root,
                &workspace,
                &[spec(".agents/skills", true)]
            ),
            ConfigWatchReply::Synced { complete: true }
        );
        calls.lock().unwrap().clear();

        watcher.handle_event_for_test(Ok(Event::new(EventKind::Modify(ModifyKind::Name(
            RenameMode::From,
        )))
        .add_path(skills.clone())));
        assert_eq!(
            *calls.lock().unwrap(),
            vec![
                BackendCall::Unwatch(skills.clone()),
                BackendCall::Watch(skills, RecursiveMode::Recursive),
            ]
        );
        assert_eq!(watcher.take_ready_contexts(), vec![ctx]);
    }

    #[test]
    fn failed_rebind_reports_coverage_lost_and_recovers_for_both_subscribers_on_sync() {
        let temp = tempfile::tempdir().unwrap();
        let workspace = temp.path().canonicalize().unwrap();
        let skills = workspace.join(".agents/skills");
        fs::create_dir_all(&skills).unwrap();
        let root = PackageDirectory::open(&workspace).unwrap();

        let rig = RecordingRig::create();
        let watcher = &rig.watcher;
        let calls = &rig.calls;
        let arbitration = Arc::new(mutation::Arbitration::new());
        watcher.attach_wake(&arbitration);
        let c1 = context("s1", 1);
        let c2 = context("s2", 2);
        let specs = [spec(".agents/skills", true)];

        assert_eq!(
            watcher.sync(c1.clone(), &root, &workspace, &specs),
            ConfigWatchReply::Synced { complete: true }
        );
        assert_eq!(
            watcher.sync(c2.clone(), &root, &workspace, &specs),
            ConfigWatchReply::Synced { complete: true }
        );
        assert_eq!(
            watcher.installed_mode_for_test(&skills),
            Some(RecursiveMode::Recursive)
        );
        calls.lock().unwrap().clear();

        rig.fail_watches.lock().unwrap().insert(skills.clone());
        watcher.handle_event_for_test(Ok(Event::new(EventKind::Modify(ModifyKind::Name(
            RenameMode::From,
        )))
        .add_path(skills.clone())));

        assert_eq!(watcher.installed_mode_for_test(&skills), None);
        assert_eq!(
            *calls.lock().unwrap(),
            vec![BackendCall::Unwatch(skills.clone())]
        );
        let ready: HashSet<_> = watcher.take_ready_contexts().into_iter().collect();
        let expected_ready: HashSet<_> = [c1.clone(), c2.clone()].into_iter().collect();
        assert_eq!(ready, expected_ready);
        for ctx in [&c1, &c2] {
            assert_eq!(
                watcher.drain(ctx),
                ConfigWatchReply::Drained(ConfigWatchBatch {
                    changed_paths: Vec::new(),
                    resync_required: true,
                    coverage_lost: true,
                })
            );
        }

        assert_eq!(
            watcher.sync(c1.clone(), &root, &workspace, &specs),
            ConfigWatchReply::Synced { complete: false }
        );
        assert_eq!(watcher.installed_mode_for_test(&skills), None);

        rig.fail_watches.lock().unwrap().clear();
        calls.lock().unwrap().clear();
        assert_eq!(
            watcher.sync(c1.clone(), &root, &workspace, &specs),
            ConfigWatchReply::Synced { complete: true }
        );
        assert_eq!(
            watcher.installed_mode_for_test(&skills),
            Some(RecursiveMode::Recursive)
        );
        assert_eq!(
            *calls.lock().unwrap(),
            vec![BackendCall::Watch(skills.clone(), RecursiveMode::Recursive)]
        );

        watcher.handle_event_for_test(Ok(Event::new(EventKind::Modify(ModifyKind::Data(
            DataChange::Content,
        )))
        .add_path(skills.join("alpha/SKILL.md"))));
        let ready_after: HashSet<_> = watcher.take_ready_contexts().into_iter().collect();
        assert_eq!(ready_after, expected_ready);
        for ctx in [&c1, &c2] {
            assert_eq!(
                watcher.drain(ctx),
                ConfigWatchReply::Drained(ConfigWatchBatch {
                    changed_paths: vec![PathBuf::from(".agents/skills/alpha/SKILL.md")],
                    resync_required: false,
                    coverage_lost: false,
                })
            );
        }
    }

    #[test]
    fn failed_downgrade_reports_coverage_lost_and_recovers_on_sync() {
        let temp = tempfile::tempdir().unwrap();
        let workspace = temp.path().canonicalize().unwrap();
        let skills = workspace.join(".agents/skills");
        fs::create_dir_all(&skills).unwrap();
        let root = PackageDirectory::open(&workspace).unwrap();

        let rig = RecordingRig::create();
        let watcher = &rig.watcher;
        let calls = &rig.calls;
        let arbitration = Arc::new(mutation::Arbitration::new());
        watcher.attach_wake(&arbitration);
        let sub_a = context("recursive-sub", 1);
        let sub_b = context("non-recursive-sub", 2);
        let sub_b_specs = [spec(".agents/skills", false)];

        assert_eq!(
            watcher.sync(
                sub_a.clone(),
                &root,
                &workspace,
                &[spec(".agents/skills", true)]
            ),
            ConfigWatchReply::Synced { complete: true }
        );
        assert_eq!(
            watcher.sync(sub_b.clone(), &root, &workspace, &sub_b_specs),
            ConfigWatchReply::Synced { complete: true }
        );
        assert_eq!(
            watcher.installed_mode_for_test(&skills),
            Some(RecursiveMode::Recursive)
        );
        calls.lock().unwrap().clear();

        rig.fail_watches.lock().unwrap().insert(skills.clone());
        watcher.unsubscribe(&sub_a);

        assert_eq!(watcher.installed_mode_for_test(&skills), None);
        assert_eq!(
            *calls.lock().unwrap(),
            vec![BackendCall::Unwatch(skills.clone())]
        );
        let wake_start = Instant::now();
        assert!(!arbitration.wait_worker(Duration::from_secs(1)));
        assert!(
            wake_start.elapsed() < Duration::from_millis(200),
            "downgrade failure must wake the control worker promptly"
        );
        assert_eq!(watcher.take_ready_contexts(), vec![sub_b.clone()]);
        assert_eq!(
            watcher.drain(&sub_b),
            ConfigWatchReply::Drained(ConfigWatchBatch {
                changed_paths: Vec::new(),
                resync_required: true,
                coverage_lost: true,
            })
        );

        assert_eq!(
            watcher.sync(sub_b.clone(), &root, &workspace, &sub_b_specs),
            ConfigWatchReply::Synced { complete: false }
        );
        assert_eq!(watcher.installed_mode_for_test(&skills), None);

        rig.fail_watches.lock().unwrap().clear();
        calls.lock().unwrap().clear();
        assert_eq!(
            watcher.sync(sub_b.clone(), &root, &workspace, &sub_b_specs),
            ConfigWatchReply::Synced { complete: true }
        );
        assert_eq!(
            watcher.installed_mode_for_test(&skills),
            Some(RecursiveMode::NonRecursive)
        );
        assert_eq!(
            *calls.lock().unwrap(),
            vec![BackendCall::Watch(
                skills.clone(),
                RecursiveMode::NonRecursive
            )]
        );

        watcher.handle_event_for_test(Ok(Event::new(EventKind::Modify(ModifyKind::Data(
            DataChange::Content,
        )))
        .add_path(skills.join("SKILL.md"))));
        assert_eq!(watcher.take_ready_contexts(), vec![sub_b.clone()]);
        assert_eq!(
            watcher.drain(&sub_b),
            ConfigWatchReply::Drained(ConfigWatchBatch {
                changed_paths: vec![PathBuf::from(".agents/skills/SKILL.md")],
                resync_required: false,
                coverage_lost: false,
            })
        );
    }

    #[test]
    fn async_descendant_watch_failure_requires_backend_repair_and_delivers_after_sync() {
        let temp = tempfile::tempdir().unwrap();
        let workspace = temp.path().canonicalize().unwrap();
        let skills = workspace.join(".agents/skills");
        let new_sub = skills.join("new_sub");
        fs::create_dir_all(&new_sub).unwrap();
        let root = PackageDirectory::open(&workspace).unwrap();

        let rig = RecordingRig::create();
        let watcher = &rig.watcher;
        let c1 = context("s1", 1);
        let c2 = context("s2", 2);
        let specs = [spec(".agents/skills", true)];
        let expected_ready: HashSet<_> = [c1.clone(), c2.clone()].into_iter().collect();
        let degraded = InstalledWatch {
            mode: RecursiveMode::Recursive,
            needs_repair: true,
        };
        let healthy = InstalledWatch {
            mode: RecursiveMode::Recursive,
            needs_repair: false,
        };

        for ctx in [&c1, &c2] {
            assert_eq!(
                watcher.sync(ctx.clone(), &root, &workspace, &specs),
                ConfigWatchReply::Synced { complete: true }
            );
        }
        rig.calls.lock().unwrap().clear();

        watcher.handle_event_for_test(Err(
            notify::Error::new(notify::ErrorKind::MaxFilesWatch).add_path(new_sub.clone())
        ));
        assert_eq!(watcher.installed_watch_for_test(&skills), Some(degraded));
        assert_eq!(
            watcher
                .take_ready_contexts()
                .into_iter()
                .collect::<HashSet<_>>(),
            expected_ready
        );
        for ctx in [&c1, &c2] {
            assert_eq!(
                watcher.drain(ctx),
                ConfigWatchReply::Drained(ConfigWatchBatch {
                    changed_paths: Vec::new(),
                    resync_required: true,
                    coverage_lost: true,
                })
            );
        }

        rig.fail_watches.lock().unwrap().insert(skills.clone());
        for ctx in [&c1, &c2] {
            assert_eq!(
                watcher.sync(ctx.clone(), &root, &workspace, &specs),
                ConfigWatchReply::Synced { complete: false }
            );
        }
        assert_eq!(
            *rig.failed_watch_attempts.lock().unwrap(),
            vec![
                (skills.clone(), RecursiveMode::Recursive),
                (skills.clone(), RecursiveMode::Recursive),
            ]
        );
        assert!(rig.calls.lock().unwrap().is_empty());

        rig.fail_watches.lock().unwrap().clear();
        assert_eq!(
            watcher.sync(c1.clone(), &root, &workspace, &specs),
            ConfigWatchReply::Synced { complete: true }
        );
        assert_eq!(
            *rig.calls.lock().unwrap(),
            vec![BackendCall::Watch(skills.clone(), RecursiveMode::Recursive)]
        );
        assert_eq!(
            watcher.sync(c2.clone(), &root, &workspace, &specs),
            ConfigWatchReply::Synced { complete: true }
        );
        assert_eq!(rig.calls.lock().unwrap().len(), 1);
        assert_eq!(watcher.installed_watch_for_test(&skills), Some(healthy));

        watcher.handle_event_for_test(Ok(Event::new(EventKind::Modify(ModifyKind::Data(
            DataChange::Content,
        )))
        .add_path(new_sub.join("SKILL.md"))));
        assert_eq!(
            watcher
                .take_ready_contexts()
                .into_iter()
                .collect::<HashSet<_>>(),
            expected_ready
        );
        for ctx in [&c1, &c2] {
            assert_eq!(
                watcher.drain(ctx),
                ConfigWatchReply::Drained(ConfigWatchBatch {
                    changed_paths: vec![PathBuf::from(".agents/skills/new_sub/SKILL.md")],
                    resync_required: false,
                    coverage_lost: false,
                })
            );
        }
    }

    #[test]
    fn degraded_watch_still_unwatches_on_unsubscribe() {
        let temp = tempfile::tempdir().unwrap();
        let workspace = temp.path().canonicalize().unwrap();
        let skills = workspace.join(".agents/skills");
        fs::create_dir_all(&skills).unwrap();
        let root = PackageDirectory::open(&workspace).unwrap();

        let rig = RecordingRig::create();
        let watcher = &rig.watcher;
        let calls = &rig.calls;
        let c1 = context("s1", 1);
        let c2 = context("s2", 2);
        let specs = [spec(".agents/skills", true)];

        for ctx in [&c1, &c2] {
            assert_eq!(
                watcher.sync(ctx.clone(), &root, &workspace, &specs),
                ConfigWatchReply::Synced { complete: true }
            );
        }
        calls.lock().unwrap().clear();

        watcher
            .handle_event_for_test(Err(notify::Error::new(notify::ErrorKind::MaxFilesWatch)
                .add_path(skills.join("new_sub"))));
        assert_eq!(
            watcher.installed_watch_for_test(&skills),
            Some(InstalledWatch {
                mode: RecursiveMode::Recursive,
                needs_repair: true,
            })
        );

        watcher.unsubscribe(&c1);
        assert!(calls.lock().unwrap().is_empty());
        watcher.unsubscribe(&c2);
        assert_eq!(
            *calls.lock().unwrap(),
            vec![BackendCall::Unwatch(skills.clone())]
        );
        assert_eq!(watcher.installed_watch_for_test(&skills), None);
    }

    #[test]
    fn partial_initial_recursive_registration_rolls_back_to_baseline_on_cancel() {
        let temp = tempfile::tempdir().unwrap();
        let workspace = temp.path().canonicalize().unwrap();
        let skills = workspace.join(".agents/skills");
        let child_ok = skills.join("alpha");
        let child_fail = skills.join("beta");
        fs::create_dir_all(&child_ok).unwrap();
        fs::create_dir_all(&child_fail).unwrap();
        let root = PackageDirectory::open(&workspace).unwrap();

        let rig = RecordingRig::create();
        let watcher = &rig.watcher;
        let c1 = context("s1", 1);
        let specs = [spec(".agents/skills", true)];

        rig.partial_fail_roots
            .lock()
            .unwrap()
            .insert(skills.clone(), vec![child_ok.clone()]);

        assert_eq!(
            watcher.sync(c1.clone(), &root, &workspace, &specs),
            ConfigWatchReply::Synced { complete: false }
        );
        assert!(rig.active_watches.lock().unwrap().is_empty());
        assert_eq!(watcher.installed_watch_for_test(&skills), None);

        watcher.unsubscribe(&c1);
        assert!(rig.active_watches.lock().unwrap().is_empty());
        assert_eq!(watcher.installed_watch_for_test(&skills), None);

        rig.partial_fail_roots.lock().unwrap().clear();
        assert_eq!(
            watcher.sync(c1.clone(), &root, &workspace, &specs),
            ConfigWatchReply::Synced { complete: true }
        );
        assert_eq!(
            rig.active_watches.lock().unwrap().get(&skills).copied(),
            Some(RecursiveMode::Recursive)
        );
        watcher.unsubscribe(&c1);
        assert!(rig.active_watches.lock().unwrap().is_empty());
    }

    #[test]
    fn partial_recursive_rollback_preserves_other_subscribers_descendant_watch() {
        let temp = tempfile::tempdir().unwrap();
        let workspace = temp.path().canonicalize().unwrap();
        let skills = workspace.join(".agents/skills");
        let alpha = skills.join("alpha");
        let beta = skills.join("beta");
        fs::create_dir_all(&alpha).unwrap();
        fs::create_dir_all(&beta).unwrap();
        let alpha_skill = alpha.join("SKILL.md");
        fs::write(&alpha_skill, b"initial").unwrap();
        let root = PackageDirectory::open(&workspace).unwrap();

        let rig = RecordingRig::create();
        let watcher = &rig.watcher;
        let arbitration = Arc::new(mutation::Arbitration::new());
        watcher.attach_wake(&arbitration);
        let c1 = context("s1", 1);
        let c2 = context("s2", 2);

        assert_eq!(
            watcher.sync(
                c1.clone(),
                &root,
                &workspace,
                &[spec(".agents/skills/alpha", true)]
            ),
            ConfigWatchReply::Synced { complete: true }
        );
        assert_eq!(
            *rig.active_watches.lock().unwrap(),
            HashMap::from([(alpha.clone(), RecursiveMode::Recursive)])
        );

        let gap_file = alpha_skill.clone();
        let expected_parent = skills.clone();
        *rig.on_unwatch.lock().unwrap() = Some(Box::new(move |unwatched| {
            if unwatched == expected_parent {
                fs::write(&gap_file, b"edited during rollback gap").unwrap();
            }
        }));
        rig.partial_fail_roots
            .lock()
            .unwrap()
            .insert(skills.clone(), vec![beta.clone()]);
        assert_eq!(
            watcher.sync(
                c2.clone(),
                &root,
                &workspace,
                &[spec(".agents/skills", true)]
            ),
            ConfigWatchReply::Synced { complete: false }
        );
        *rig.on_unwatch.lock().unwrap() = None;

        assert_eq!(
            fs::read_to_string(&alpha_skill).unwrap(),
            "edited during rollback gap"
        );
        assert_eq!(
            *rig.active_watches.lock().unwrap(),
            HashMap::from([(alpha.clone(), RecursiveMode::Recursive)])
        );
        assert_eq!(
            watcher.installed_watch_for_test(&alpha),
            Some(InstalledWatch {
                mode: RecursiveMode::Recursive,
                needs_repair: false,
            })
        );
        let wake_start = Instant::now();
        assert!(!arbitration.wait_worker(Duration::from_secs(1)));
        assert!(wake_start.elapsed() < Duration::from_millis(200));
        assert_eq!(watcher.take_ready_contexts(), vec![c1.clone()]);
        assert_eq!(
            watcher.drain(&c1),
            ConfigWatchReply::Drained(ConfigWatchBatch {
                changed_paths: Vec::new(),
                resync_required: true,
                coverage_lost: false,
            })
        );

        watcher.handle_event_for_test(Ok(Event::new(EventKind::Modify(ModifyKind::Data(
            DataChange::Content,
        )))
        .add_path(alpha_skill)));
        assert_eq!(watcher.take_ready_contexts(), vec![c1.clone()]);
        assert_eq!(
            watcher.drain(&c1),
            ConfigWatchReply::Drained(ConfigWatchBatch {
                changed_paths: vec![PathBuf::from(".agents/skills/alpha/SKILL.md")],
                resync_required: false,
                coverage_lost: false,
            })
        );

        watcher.unsubscribe(&c2);
        assert_eq!(
            *rig.active_watches.lock().unwrap(),
            HashMap::from([(alpha.clone(), RecursiveMode::Recursive)])
        );
        watcher.unsubscribe(&c1);
        assert!(rig.active_watches.lock().unwrap().is_empty());
    }

    #[test]
    fn teardown_on_unsubscribe_clear_and_shutdown_releases_everything() {
        let temp = tempfile::tempdir().unwrap();
        let workspace = temp.path().canonicalize().unwrap();
        fs::create_dir_all(workspace.join(".agents/skills")).unwrap();
        let root = PackageDirectory::open(&workspace).unwrap();

        let rig = RecordingRig::create();
        let watcher = &rig.watcher;
        let calls = &rig.calls;
        let c1 = context("s1", 1);
        let c2 = context("s2", 2);

        assert_eq!(
            watcher.sync(
                c1.clone(),
                &root,
                &workspace,
                &[spec(".agents/skills", true)]
            ),
            ConfigWatchReply::Synced { complete: true }
        );
        assert_eq!(
            watcher.sync(c2.clone(), &root, &workspace, &[spec(".agents", false)]),
            ConfigWatchReply::Synced { complete: true }
        );

        assert_eq!(
            watcher.sync(c1.clone(), &root, &workspace, &[]),
            ConfigWatchReply::Synced { complete: true }
        );
        assert!(
            calls
                .lock()
                .unwrap()
                .contains(&BackendCall::Unwatch(workspace.join(".agents/skills")))
        );

        watcher.clear();
        assert!(
            calls
                .lock()
                .unwrap()
                .contains(&BackendCall::Unwatch(workspace.join(".agents")))
        );
        assert_eq!(
            watcher.sync(c2.clone(), &root, &workspace, &[spec(".agents", false)]),
            ConfigWatchReply::Synced { complete: true }
        );

        watcher.shutdown();
        watcher.shutdown();
        assert_eq!(
            watcher.sync(c2.clone(), &root, &workspace, &[spec(".agents", false)]),
            ConfigWatchReply::Refused {
                kind: ReadError::Unavailable
            }
        );
        assert_eq!(
            watcher.drain(&c2),
            ConfigWatchReply::Refused {
                kind: ReadError::Unavailable
            }
        );
    }
}
