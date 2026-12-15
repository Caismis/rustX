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

#[derive(Debug, Default)]
struct PendingBatch {
    paths: BTreeSet<PathBuf>,
    bytes: usize,
    resync_required: bool,
    has_events: bool,
    notified: bool,
}

impl PendingBatch {
    fn record_path(&mut self, relative: PathBuf) -> bool {
        self.has_events = true;
        if self.resync_required {
            return !self.notified;
        }
        let Some(spelling) = relative.to_str() else {
            return self.mark_resync();
        };
        if relative_entry(&relative).is_err() {
            return self.mark_resync();
        }
        if self.paths.contains(&relative) {
            return !self.notified;
        }
        let charge = path_wire_charge(Path::new(spelling));
        if self.paths.len() >= MAX_CONFIG_WATCH_PATHS
            || self.bytes.saturating_add(charge) > MAX_CONFIG_WATCH_BYTES
        {
            return self.mark_resync();
        }
        self.bytes += charge;
        self.paths.insert(relative);
        !self.notified
    }

    fn mark_resync(&mut self) -> bool {
        self.paths.clear();
        self.bytes = 0;
        self.resync_required = true;
        self.has_events = true;
        !self.notified
    }

    fn drain(&mut self) -> ConfigWatchBatch {
        let paths = std::mem::take(&mut self.paths);
        self.bytes = 0;
        let resync_required = std::mem::take(&mut self.resync_required);
        self.has_events = false;
        self.notified = false;
        ConfigWatchBatch {
            changed_paths: paths.into_iter().collect(),
            resync_required,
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

#[derive(Default)]
struct ConfigWatcherState {
    closed: bool,
    subscribers: HashMap<ContextId, Subscriber>,
    logical_counts: HashMap<(AuthorizationScope, PathBuf), PathWatchCounts>,
    physical_counts: HashMap<PathBuf, PathWatchCounts>,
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
            let mut state = self.state.lock().expect("config watcher state");
            if state.closed {
                return ConfigWatchReply::Refused {
                    kind: ReadError::Unavailable,
                };
            }
            state.remove_subscriber(&context);
            return ConfigWatchReply::Synced { complete: true };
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
        let mut state = self.state.lock().expect("config watcher state");
        if state.closed {
            return ConfigWatchReply::Refused {
                kind: ReadError::Unavailable,
            };
        }
        if let Err(error) = state.ensure_backend(&self.state) {
            tracing::warn!(%error, "configuration file watcher initialization failed");
            return ConfigWatchReply::Refused {
                kind: ReadError::Unavailable,
            };
        }
        let complete =
            state.reconcile_subscriber(context, scope, workspace.to_path_buf(), &desired_keys);
        ConfigWatchReply::Synced { complete }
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
        self.state
            .lock()
            .expect("config watcher state")
            .remove_subscriber(context);
    }

    pub(crate) fn clear(&self) {
        let mut state = self.state.lock().expect("config watcher state");
        let contexts: Vec<_> = state.subscribers.keys().cloned().collect();
        for context in contexts {
            state.remove_subscriber(&context);
        }
    }

    pub(crate) fn shutdown(&self) {
        let (backend, worker) = {
            let mut state = self.state.lock().expect("config watcher state");
            state.closed = true;
            state.subscribers.clear();
            state.logical_counts.clear();
            state.physical_counts.clear();
            state.wake = None;
            (state.backend.take(), state.worker.take())
        };
        drop(backend);
        if let Some(worker) = worker {
            let _ = worker.join();
        }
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

    fn reconcile_subscriber(
        &mut self,
        context: ContextId,
        scope: AuthorizationScope,
        workspace: PathBuf,
        desired_keys: &[SubscriberWatchKey],
    ) -> bool {
        let desired_set: HashSet<&SubscriberWatchKey> = desired_keys.iter().collect();
        let existing_same_scope = self
            .subscribers
            .get(&context)
            .is_some_and(|sub| sub.scope == scope && sub.workspace == workspace);
        let pending = if existing_same_scope {
            None
        } else {
            self.remove_subscriber(&context)
                .map(|previous| previous.pending)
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
            self.release_watch(&scope, &actual);
        }

        let mut new_watched = HashMap::with_capacity(desired_keys.len());
        let mut complete = true;
        for key in desired_keys {
            let Some(next_state) = actual_watch_path(&scope, &key.matched) else {
                if let Some(previous) = retained.remove(key) {
                    self.release_watch(&scope, &previous.actual);
                }
                complete = false;
                continue;
            };
            if let Some(previous) = retained.remove(key) {
                if previous.actual == next_state.actual {
                    new_watched.insert(key.clone(), next_state);
                    continue;
                }
                if self.acquire_watch(&scope, &next_state.actual) {
                    self.release_watch(&scope, &previous.actual);
                    new_watched.insert(key.clone(), next_state);
                } else {
                    new_watched.insert(key.clone(), previous);
                    complete = false;
                }
            } else if self.acquire_watch(&scope, &next_state.actual) {
                new_watched.insert(key.clone(), next_state);
            } else {
                complete = false;
            }
        }

        self.subscribers.insert(
            context,
            Subscriber {
                scope,
                workspace,
                watched: new_watched,
                pending: preserved_pending,
            },
        );
        complete
    }

    fn remove_subscriber(&mut self, context: &ContextId) -> Option<Subscriber> {
        let subscriber = self.subscribers.remove(context)?;
        for watch_state in subscriber.watched.values() {
            self.release_watch(&subscriber.scope, &watch_state.actual);
        }
        Some(subscriber)
    }

    fn acquire_watch(&mut self, scope: &AuthorizationScope, actual: &WatchPath) -> bool {
        let physical_before = self
            .physical_counts
            .get(&actual.path)
            .copied()
            .and_then(PathWatchCounts::effective_mode);
        let mut next_physical = self
            .physical_counts
            .get(&actual.path)
            .copied()
            .unwrap_or_default();
        next_physical.add(actual.recursive);
        let physical_after = next_physical.effective_mode();

        if physical_before != physical_after
            && let Some(target_mode) = physical_after
            && !self.apply_native_mode(&actual.path, physical_before, target_mode)
        {
            return false;
        }

        self.logical_counts
            .entry((scope.clone(), actual.path.clone()))
            .or_default()
            .add(actual.recursive);
        self.physical_counts
            .insert(actual.path.clone(), next_physical);
        true
    }

    fn release_watch(&mut self, scope: &AuthorizationScope, actual: &WatchPath) {
        let logical_key = (scope.clone(), actual.path.clone());
        if let Some(counts) = self.logical_counts.get_mut(&logical_key) {
            counts.remove(actual.recursive);
            if counts.is_empty() {
                self.logical_counts.remove(&logical_key);
            }
        }

        let Some(counts) = self.physical_counts.get_mut(&actual.path) else {
            return;
        };
        let physical_before = counts.effective_mode();
        counts.remove(actual.recursive);
        let physical_after = counts.effective_mode();
        if counts.is_empty() {
            self.physical_counts.remove(&actual.path);
        }

        if physical_before == physical_after {
            return;
        }
        match physical_after {
            None => {
                if let Some(backend) = self.backend.as_mut() {
                    let _ = backend.unwatch(&actual.path);
                }
            }
            Some(target_mode) => {
                let _ = self.apply_native_mode(&actual.path, physical_before, target_mode);
            }
        }
    }

    fn apply_native_mode(
        &mut self,
        path: &Path,
        previous: Option<RecursiveMode>,
        next: RecursiveMode,
    ) -> bool {
        let Some(backend) = self.backend.as_mut() else {
            return false;
        };
        if previous.is_some() {
            let _ = backend.unwatch(path);
        }
        if let Err(error) = backend.watch(path, next) {
            tracing::warn!(
                %error,
                path = %path.display(),
                ?next,
                "failed to register native configuration watch"
            );
            if let Some(previous_mode) = previous {
                let _ = backend.watch(path, previous_mode);
            }
            return false;
        }
        true
    }

    fn rebind_physical_path(&mut self, path: &Path) -> bool {
        let Some(mode) = self
            .physical_counts
            .get(path)
            .copied()
            .and_then(PathWatchCounts::effective_mode)
        else {
            return true;
        };
        let Some(backend) = self.backend.as_mut() else {
            return false;
        };
        let _ = backend.unwatch(path);
        if !path.exists() {
            return true;
        }
        if let Err(error) = backend.watch(path, mode) {
            tracing::warn!(
                %error,
                path = %path.display(),
                ?mode,
                "failed to rebind native configuration watch"
            );
            return false;
        }
        true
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
                state.mark_all_resync()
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
    let (transition_wake, replaced_paths) = apply_watch_transitions(state, transitions);
    should_wake |= transition_wake;
    should_wake |= rebind_replaced_watches(state, paths_to_rebind, &replaced_paths);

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
            let existed_before = subscriber
                .watched
                .get(&key)
                .is_some_and(|existing| existing.last_exists);
            let exists_now = next.as_ref().is_some_and(|next| next.last_exists);
            if existed_before != exists_now
                && let Ok(relative) = key.requested.path.strip_prefix(&subscriber.workspace)
            {
                should_wake |= subscriber.pending.record_path(relative.to_path_buf());
            }
            transitions.push(WatchTransition {
                context: context.clone(),
                key,
                next,
            });
        }
    }

    (should_wake, transitions)
}

fn apply_watch_transitions(
    state: &mut ConfigWatcherState,
    transitions: Vec<WatchTransition>,
) -> (bool, BTreeSet<PathBuf>) {
    let mut should_wake = false;
    let mut replaced_paths = BTreeSet::new();

    for WatchTransition { context, key, next } in transitions {
        let Some((scope, previous)) = state.subscribers.get(&context).and_then(|sub| {
            sub.watched
                .get(&key)
                .map(|s| (sub.scope.clone(), s.clone()))
        }) else {
            continue;
        };
        match next {
            Some(next_state) if next_state.actual == previous.actual => {
                if let Some(sub) = state.subscribers.get_mut(&context)
                    && let Some(entry) = sub.watched.get_mut(&key)
                {
                    entry.last_exists = next_state.last_exists;
                    entry.fallback = next_state.fallback;
                }
            }
            Some(next_state) => {
                if state.acquire_watch(&scope, &next_state.actual) {
                    state.release_watch(&scope, &previous.actual);
                    replaced_paths.insert(next_state.actual.path.clone());
                    if let Some(sub) = state.subscribers.get_mut(&context) {
                        sub.watched.insert(key, next_state);
                    }
                } else if let Some(sub) = state.subscribers.get_mut(&context) {
                    should_wake |= sub.pending.mark_resync();
                }
            }
            None => {
                state.release_watch(&scope, &previous.actual);
                if let Some(sub) = state.subscribers.get_mut(&context) {
                    sub.watched.remove(&key);
                    should_wake |= sub.pending.mark_resync();
                }
            }
        }
    }

    (should_wake, replaced_paths)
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
        if !state.rebind_physical_path(&path) {
            should_wake |= state.mark_all_resync();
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

    struct RecordingBackend {
        calls: Arc<Mutex<Vec<BackendCall>>>,
        fail_watches: Arc<Mutex<HashSet<PathBuf>>>,
    }

    struct RecordingRig {
        watcher: ConfigWatcher,
        calls: Arc<Mutex<Vec<BackendCall>>>,
        fail_watches: Arc<Mutex<HashSet<PathBuf>>>,
    }

    impl RecordingRig {
        fn create() -> Self {
            let calls = Arc::new(Mutex::new(Vec::new()));
            let fail_watches = Arc::new(Mutex::new(HashSet::new()));
            let backend = Box::new(RecordingBackend {
                calls: Arc::clone(&calls),
                fail_watches: Arc::clone(&fail_watches),
            });
            Self {
                watcher: ConfigWatcher::with_backend_for_test(backend),
                calls,
                fail_watches,
            }
        }
    }

    impl WatchBackend for RecordingBackend {
        fn watch(&mut self, path: &Path, mode: RecursiveMode) -> notify::Result<()> {
            if self.fail_watches.lock().unwrap().contains(path) {
                return Err(notify::Error::generic("injected watch failure"));
            }
            self.calls
                .lock()
                .unwrap()
                .push(BackendCall::Watch(path.to_path_buf(), mode));
            Ok(())
        }

        fn unwatch(&mut self, path: &Path) -> notify::Result<()> {
            self.calls
                .lock()
                .unwrap()
                .push(BackendCall::Unwatch(path.to_path_buf()));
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

    fn wait_until_ready(
        watcher: &ConfigWatcher,
        arbitration: &mutation::Arbitration,
        expected: &ContextId,
    ) {
        let deadline = Instant::now() + Duration::from_secs(5);
        loop {
            let ready = watcher.take_ready_contexts();
            if ready.contains(expected) {
                return;
            }
            let remaining = deadline.saturating_duration_since(Instant::now());
            assert!(
                !remaining.is_zero(),
                "timed out waiting for ready configuration watch {expected:?}"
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

        for version in [b"v2", b"v3"] {
            let staging = workspace.join(".AGENTS.md.tmp");
            fs::write(&staging, version).unwrap();
            fs::rename(&staging, workspace.join("AGENTS.md")).unwrap();
            wait_until_ready(&watcher, &arbitration, &ctx);
            let ConfigWatchReply::Drained(batch) = watcher.drain(&ctx) else {
                panic!("expected drained batch");
            };
            assert!(
                batch.resync_required || batch.changed_paths.contains(&PathBuf::from("AGENTS.md")),
                "expected AGENTS.md change, got {batch:?}"
            );
        }

        let replacement = workspace.join(".agents/skills.new");
        let backup = workspace.join(".agents/skills.old");
        fs::create_dir(&replacement).unwrap();
        fs::rename(&skills, &backup).unwrap();
        fs::rename(&replacement, &skills).unwrap();
        wait_until_ready(&watcher, &arbitration, &ctx);
        let _ = watcher.drain(&ctx);

        fs::create_dir(skills.join("new-skill")).unwrap();
        fs::write(skills.join("new-skill/SKILL.md"), b"# Skill").unwrap();
        wait_until_ready(&watcher, &arbitration, &ctx);
        let ConfigWatchReply::Drained(batch) = watcher.drain(&ctx) else {
            panic!("expected drained batch");
        };
        assert!(
            batch.resync_required
                || batch
                    .changed_paths
                    .iter()
                    .any(|path| path.starts_with(".agents/skills")),
            "expected change under replacement .agents/skills, got {batch:?}"
        );

        watcher.shutdown();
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
