//! A binding owns frozen Python sources until their Server candidate releases them.

mod files;
mod workbench;
use super::{
    PythonToolPackage, PythonToolStore, ScannedPackage, scan_package, validate_identifier,
};
use crate::process::Operations;
use base64::{Engine as _, engine::general_purpose::STANDARD};
use rustx_confined_fs::PackageDirectory;
use rustx_execution_protocol::{
    ReadError,
    mcp::{PythonSourceReply, PythonSourceRequest, PythonSourceScope},
    process::{OperationId, ProcessOperationKey},
};
use rustx_process_supervisor::{
    interactive_process::InteractiveProcessSpec, signal::ProcessSignal,
};
use std::{
    collections::BTreeMap,
    io,
    path::{Path, PathBuf},
    sync::{Arc, Mutex, atomic::AtomicU64},
};

const MAX_CAPTURE_OWNERS: usize = 256;
const MAX_CAPTURE_WORKERS: usize = 4;

#[derive(Clone)]
pub(crate) struct Catalog {
    workspace: PathBuf,
    user: Option<PathBuf>,
    store_root: Option<PathBuf>,
    store: Arc<Mutex<Option<PythonToolStore>>>,
    captures: SourceCleanup,
    capture_workers: Arc<tokio::sync::Semaphore>,
    build_workers: Arc<tokio::sync::Semaphore>,
}

struct Capture {
    scope: PythonSourceScope,
    name: String,
    signal: ProcessSignal,
    inspect: bool,
    result: Arc<Mutex<Option<Result<ScannedPackage, ReadError>>>>,
    preparation: Arc<Mutex<Preparation>>,
}

#[derive(Default)]
struct Captures {
    jobs: BTreeMap<OperationId, workbench::Job>,
    closed: bool,
    entries: BTreeMap<OperationId, Arc<Capture>>,
}

#[derive(Clone, Default)]
pub(crate) struct SourceCleanup {
    captures: Arc<Mutex<Captures>>,
    bytes: Arc<AtomicU64>,
}

impl SourceCleanup {
    pub(crate) fn close(&self) -> bool {
        let entries = {
            let mut state = self.captures.lock().expect("Python sources");
            state.closed = true;
            state.jobs.clear();
            std::mem::take(&mut state.entries)
        };
        drop(entries);
        self.bytes.load(std::sync::atomic::Ordering::Acquire) == 0
    }

    fn get(&self, id: OperationId) -> Option<Arc<Capture>> {
        self.captures
            .lock()
            .expect("Python sources")
            .entries
            .get(&id)
            .cloned()
    }

    fn observe(&self, id: OperationId) -> PythonSourceReply {
        let Some(capture) = self.get(id) else {
            return PythonSourceReply::Refused(ReadError::NotFound);
        };
        let reply = capture.observe();
        if capture.inspect && !matches!(reply, PythonSourceReply::Capturing) {
            self.release(id);
        }
        reply
    }

    fn release(&self, id: OperationId) {
        let removed = self
            .captures
            .lock()
            .expect("Python sources")
            .entries
            .remove(&id);
        drop(removed);
    }
}

#[derive(Default)]
enum Preparation {
    #[default]
    Idle,
    Running,
    Failed,
    Ready((InteractiveProcessSpec, super::PreparedPythonPackage)),
}

struct SourceLaunch {
    package: PythonToolPackage,
    store_root: PathBuf,
    workspace: PathBuf,
    store: Arc<Mutex<Option<PythonToolStore>>>,
}

impl SourceLaunch {
    async fn prepare(
        self,
        lifetime: &ProcessSignal,
    ) -> Result<(InteractiveProcessSpec, super::PreparedPythonPackage), super::PythonToolError>
    {
        let Self {
            package,
            store_root,
            workspace,
            store,
        } = self;
        let execution_cwd = workspace.clone();
        let store = tokio::task::spawn_blocking(move || {
            let mut slot = store.lock().expect("Managed Python Store");
            if let Some(store) = slot.as_ref() {
                return Ok(store.clone());
            }
            let directory = super::private_store_path(&store_root, &workspace)?;
            let store = PythonToolStore::new(directory)?;
            *slot = Some(store.clone());
            Ok::<_, super::PythonToolError>(store)
        })
        .await
        .map_err(super::io_error)??;
        let prepared = store.ensure_prepared(&package, lifetime).await?;
        Ok((prepared.launch(execution_cwd), prepared))
    }
}

impl Drop for Capture {
    fn drop(&mut self) {
        self.signal.cancel();
    }
}

impl Catalog {
    pub(crate) fn new(workspace: &Path) -> Self {
        let user = crate::client_user_root();
        let store_root = std::env::var_os("XDG_DATA_HOME")
            .map(PathBuf::from)
            .filter(|path| path.is_absolute())
            .or_else(|| crate::client_home_directory().map(|home| home.join(".local/share")))
            .map(|data| data.join("rustx/environments/python-tools"));
        Self {
            workspace: workspace.to_path_buf(),
            user,
            store_root,
            store: Arc::default(),
            captures: SourceCleanup::default(),
            capture_workers: Arc::new(tokio::sync::Semaphore::new(MAX_CAPTURE_WORKERS)),
            build_workers: Arc::new(tokio::sync::Semaphore::new(4)),
        }
    }

    pub(crate) fn cleanup(&self) -> SourceCleanup {
        self.captures.clone()
    }

    fn root(&self, scope: PythonSourceScope) -> Option<PathBuf> {
        match scope {
            PythonSourceScope::User => Some(self.user.as_ref()?.join(".agents/tools")),
            PythonSourceScope::Workspace => Some(self.workspace.join(".agents/tools")),
        }
    }

    fn names(
        &self,
        scope: PythonSourceScope,
        after: Option<&str>,
        expected: Option<&str>,
    ) -> PythonSourceReply {
        let unavailable = || PythonSourceReply::Refused(ReadError::Unavailable);
        let absent = || {
            if expected.is_some() {
                unavailable()
            } else {
                PythonSourceReply::Names {
                    names: Vec::new(),
                    revision: None,
                }
            }
        };
        let Some(root) = self.root(scope) else {
            return absent();
        };
        let directory = match PackageDirectory::open(&root) {
            Ok(directory) => directory,
            Err(error) if error.kind() == io::ErrorKind::NotFound => return absent(),
            Err(error) if error.kind() == io::ErrorKind::NotADirectory && expected.is_none() => {
                return PythonSourceReply::CollectionInvalid;
            }
            Err(_) => return unavailable(),
        };
        let Ok(before) = directory.entry_metadata(Path::new("")) else {
            return unavailable();
        };
        if expected.is_some_and(|value| value != before.revision) {
            return unavailable();
        }
        let Ok(names) = directory.names_after_matching(
            after,
            rustx_execution_protocol::MAX_DIRECTORY_PAGE_ENTRIES,
            |name| {
                Ok(name
                    .to_str()
                    .is_some_and(|name| name.len() <= 128 && validate_identifier(name).is_ok()))
            },
        ) else {
            return unavailable();
        };
        if directory.entry_metadata(Path::new("")).as_ref().ok() != Some(&before)
            || directory.verify().is_err()
        {
            return unavailable();
        }
        PythonSourceReply::Names {
            names,
            revision: Some(before.revision),
        }
    }

    pub(crate) fn exchange(
        &mut self,
        request: PythonSourceRequest,
        operations: &Arc<Operations>,
    ) -> PythonSourceReply {
        match request {
            PythonSourceRequest::Workbench {
                key,
                scope,
                name,
                action,
            } if operations.own_key(&key) => {
                self.begin(key.operation, scope, name, action, operations)
            }
            PythonSourceRequest::WorkbenchState { key } if operations.own_key(&key) => {
                self.observe_job(key.operation, false)
            }
            PythonSourceRequest::WorkbenchStop { key } if operations.own_key(&key) => {
                self.observe_job(key.operation, true)
            }
            PythonSourceRequest::List {
                scope,
                after,
                expected_revision,
            } => self.names(scope, after.as_deref(), expected_revision.as_deref()),
            PythonSourceRequest::Inspect { key, scope, name } if operations.own_key(&key) => {
                self.capture(key.operation, scope, name, operations, true)
            }
            PythonSourceRequest::Capture { key, scope, name } if operations.own_key(&key) => {
                self.capture(key.operation, scope, name, operations, false)
            }
            PythonSourceRequest::State { key } if operations.own_key(&key) => {
                self.captures.observe(key.operation)
            }
            PythonSourceRequest::Prepare { key } if operations.own_key(&key) => {
                self.prepare(key.operation, operations)
            }
            PythonSourceRequest::Release { key } if operations.own_key(&key) => {
                self.captures.release(key.operation);
                PythonSourceReply::Released
            }
            _ => PythonSourceReply::Refused(ReadError::Invalid),
        }
    }

    fn capture(
        &mut self,
        id: OperationId,
        scope: PythonSourceScope,
        name: String,
        operations: &Arc<Operations>,
        inspect: bool,
    ) -> PythonSourceReply {
        if name.len() > 128 || validate_identifier(&name).is_err() {
            return PythonSourceReply::Refused(ReadError::Invalid);
        }
        let mut captures = self.captures.captures.lock().expect("Python sources");
        if captures.closed {
            return PythonSourceReply::Refused(ReadError::Unavailable);
        }
        if let Some(existing) = captures.entries.get(&id) {
            return if existing.scope == scope
                && existing.name == name
                && existing.inspect == inspect
            {
                drop(captures);
                self.captures.observe(id)
            } else {
                PythonSourceReply::Refused(ReadError::Invalid)
            };
        }
        if captures.entries.len() >= MAX_CAPTURE_OWNERS {
            return PythonSourceReply::Refused(ReadError::Busy);
        }
        let Ok(worker_capacity) = self.capture_workers.clone().try_acquire_owned() else {
            return PythonSourceReply::Refused(ReadError::Busy);
        };
        let Some(root) = self.root(scope) else {
            return PythonSourceReply::Refused(ReadError::Unavailable);
        };
        let signal = operations.auxiliary_signal();
        let result = Arc::new(Mutex::new(None));
        captures.entries.insert(
            id,
            Arc::new(Capture {
                inspect,
                scope,
                name: name.clone(),
                signal: signal.clone(),
                result: result.clone(),
                preparation: Arc::default(),
            }),
        );
        drop(captures);
        let quota = self.captures.bytes.clone();
        #[cfg(test)]
        let hold = operations.take_capture_hold(id);
        if !operations.start_auxiliary_owned(move |mut worker| async move {
            worker.physical_settlement(false);
            let _ = tokio::task::spawn_blocking(move || {
                let outcome = match scan_package(
                    &root.join(&name),
                    &name,
                    &signal,
                    (!inspect).then_some(quota),
                    #[cfg(test)]
                    hold,
                ) {
                    Ok(scan) => Ok(scan),
                    Err(super::PythonToolError::InvalidPackage(_)) => Err(ReadError::Invalid),
                    Err(_) => Err(ReadError::Unavailable),
                };
                *result.lock().expect("Python source capture") = Some(outcome);
                drop(result);
                drop(worker_capacity);
                worker.physical_settlement(true);
            })
            .await;
        }) {
            self.captures.release(id);
            return PythonSourceReply::Refused(ReadError::Unavailable);
        }
        PythonSourceReply::Capturing
    }

    fn prepare(&self, id: OperationId, operations: &Operations) -> PythonSourceReply {
        let Some(capture) = self.captures.get(id) else {
            return PythonSourceReply::Refused(ReadError::NotFound);
        };
        let mut preparation = capture.preparation.lock().expect("Python preparation");
        match &*preparation {
            Preparation::Ready(_) => return PythonSourceReply::Prepared,
            Preparation::Running => return PythonSourceReply::Preparing,
            Preparation::Failed => return PythonSourceReply::Refused(ReadError::Unavailable),
            Preparation::Idle => {}
        }
        let Ok(worker_capacity) = self.build_workers.clone().try_acquire_owned() else {
            return PythonSourceReply::Refused(ReadError::Busy);
        };
        let Some(store_root) = self.store_root.clone() else {
            return PythonSourceReply::Refused(ReadError::Unavailable);
        };
        let package = match capture
            .result
            .lock()
            .expect("Python source capture")
            .as_ref()
        {
            Some(Ok(scan)) => match &scan.frozen {
                Some(package) => package.clone(),
                None => return PythonSourceReply::Refused(ReadError::Invalid),
            },
            Some(Err(error)) => return PythonSourceReply::Refused(*error),
            None => return PythonSourceReply::Capturing,
        };
        let launch = SourceLaunch {
            package,
            store_root,
            workspace: self.workspace.clone(),
            store: self.store.clone(),
        };
        let owner = capture.preparation.clone();
        let lifetime = operations.auxiliary_signal();
        *preparation = Preparation::Running;
        drop(preparation);
        if operations.start_auxiliary_owned(move |mut guard| async move {
            let _worker_capacity = worker_capacity;
            guard.physical_settlement(false);
            let prepared = launch.prepare(&lifetime).await;
            guard.physical_settlement(!matches!(
                prepared,
                Err(super::PythonToolError::Unconfirmed(_))
            ));
            *owner.lock().expect("Python preparation") = match prepared {
                Ok(spec) => Preparation::Ready(spec),
                Err(_) => Preparation::Failed,
            };
        }) {
            PythonSourceReply::Preparing
        } else {
            *capture.preparation.lock().expect("Python preparation") = Preparation::Failed;
            PythonSourceReply::Refused(ReadError::Unavailable)
        }
    }

    pub(crate) async fn plugin_launch(
        &self,
        plugin: &crate::plugin_packages::LaunchBinding,
        authority: &str,
        name: String,
        signal: ProcessSignal,
    ) -> Result<(InteractiveProcessSpec, super::PreparedPythonPackage), super::PythonToolError>
    {
        let root = plugin.root_path.clone();
        let quota = self.captures.bytes.clone();
        plugin.root.verify().map_err(super::io_error)?;
        let capacity = self
            .capture_workers
            .clone()
            .try_acquire_owned()
            .map_err(super::io_error)?;
        let cancellation = signal.clone();
        let id = name.clone();
        let mut package = tokio::task::spawn_blocking(move || {
            let name = id;
            let _capacity = capacity;
            validate_identifier(&name)?;
            let scan = scan_package(
                &root.join("tools").join(&name),
                &name,
                &cancellation,
                Some(quota),
                #[cfg(test)]
                None,
            )?;
            if scan.permissions.is_some() {
                return Err(super::PythonToolError::InvalidPackage(
                    "Plugin tools cannot specify permissions.toml".into(),
                ));
            }
            let package = scan.frozen.expect("requested source capture");

            Ok::<_, super::PythonToolError>(package)
        })
        .await
        .map_err(super::io_error)??;
        plugin.root.verify().map_err(super::io_error)?;
        package.bind_plugin(authority);
        let _build = self.build_workers.try_acquire().map_err(super::io_error)?;
        SourceLaunch {
            package,
            workspace: self.workspace.clone(),
            store: self.store.clone(),
            store_root: self
                .store_root
                .clone()
                .ok_or_else(|| super::PythonToolError::Storage("Missing Python store".into()))?,
        }
        .prepare(&signal)
        .await
    }

    pub(crate) fn prepared_launch(
        &self,
        key: &ProcessOperationKey,
        operations: &Operations,
    ) -> Option<(InteractiveProcessSpec, super::PreparedPythonPackage)> {
        if !operations.own_key(key) {
            return None;
        }
        match &*self.captures.get(key.operation)?.preparation.lock().ok()? {
            Preparation::Ready(spec) => Some(spec.clone()),
            _ => None,
        }
    }
}

impl Capture {
    fn observe(&self) -> PythonSourceReply {
        match self.result.lock().expect("Python source capture").as_ref() {
            Some(Ok(scan)) => PythonSourceReply::Captured {
                digest: scan.digest.clone(),
                permissions_base64: scan
                    .permissions
                    .as_ref()
                    .map(|bytes| STANDARD.encode(bytes)),
                watch_directories: scan.watch_directories.clone(),
            },
            Some(Err(error)) => PythonSourceReply::Refused(*error),
            None => PythonSourceReply::Capturing,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn python_pages_resume_exclusively_and_reject_a_changed_generation() {
        let temporary = tempfile::tempdir().unwrap();
        let workspace = temporary.path().canonicalize().unwrap();
        let root = workspace.join(".agents/tools");
        std::fs::create_dir_all(&root).unwrap();
        for index in (0..257).rev() {
            std::fs::create_dir(root.join(format!("tool-{index:03}"))).unwrap();
        }
        std::fs::write(root.join("README.md"), []).unwrap();
        let catalog = Catalog::new(&workspace);
        let scope = PythonSourceScope::Workspace;
        let mut names = Vec::<String>::new();
        let mut revision = None::<String>;
        loop {
            let PythonSourceReply::Names {
                names: page,
                revision: observed,
            } = catalog.names(scope, names.last().map(String::as_str), revision.as_deref())
            else {
                panic!("expected a page of Python identifiers");
            };
            assert!(observed.is_some());
            let complete = page.len() < rustx_execution_protocol::MAX_DIRECTORY_PAGE_ENTRIES;
            names.extend(page);
            revision = observed;
            if complete {
                break;
            }
        }
        assert_eq!(
            names,
            (0..257).map(|i| format!("tool-{i:03}")).collect::<Vec<_>>()
        );
        std::fs::create_dir(root.join("another")).unwrap();
        assert!(matches!(
            catalog.names(scope, None, revision.as_deref()),
            PythonSourceReply::Refused(_)
        ));
    }

    #[test]
    fn inspection_releases_each_terminal_result_but_keeps_a_capture_until_release() {
        let cleanup = SourceCleanup::default();
        for index in 0..=MAX_CAPTURE_OWNERS + 1 {
            let id = OperationId::new();
            let inspect = index <= MAX_CAPTURE_OWNERS;
            let result = Arc::new(Mutex::new(None));
            cleanup.captures.lock().unwrap().entries.insert(
                id,
                Arc::new(Capture {
                    scope: PythonSourceScope::Workspace,
                    name: format!("tool-{index}"),
                    signal: ProcessSignal::new(),
                    inspect,
                    result: result.clone(),
                    preparation: Arc::default(),
                }),
            );
            assert_eq!(cleanup.observe(id), PythonSourceReply::Capturing);
            assert!(cleanup.get(id).is_some());
            let invalid = index == 0;
            *result.lock().unwrap() = Some(if invalid {
                Err(ReadError::Invalid)
            } else {
                Ok(ScannedPackage {
                    digest: format!("sha256:{index:064x}"),
                    permissions: None,
                    watch_directories: None,
                    frozen: None,
                })
            });
            let reply = cleanup.observe(id);
            if invalid {
                assert_eq!(reply, PythonSourceReply::Refused(ReadError::Invalid));
            } else {
                assert!(matches!(reply, PythonSourceReply::Captured { .. }));
            }
            assert_eq!(cleanup.get(id).is_some(), !inspect);
            if !inspect {
                cleanup.release(id);
            }
        }
        assert!(cleanup.captures.lock().unwrap().entries.is_empty());
        assert!(cleanup.close());
    }

    #[test]
    fn inspection_and_capture_agree_without_reserving_snapshot_bytes_for_inspection() {
        let temporary = tempfile::tempdir().unwrap();
        let root = temporary.path().canonicalize().unwrap();
        std::fs::write(root.join("server.py"), b"mcp = None").unwrap();
        std::fs::write(root.join("requirements.txt"), b"httpx\n").unwrap();
        let signal = ProcessSignal::new();
        let observed = scan_package(&root, "example", &signal, None, None).unwrap();
        assert!(observed.frozen.is_none());
        let captured = scan_package(&root, "example", &signal, Some(Arc::default()), None).unwrap();
        assert!(captured.frozen.is_some());
        assert_eq!(observed.digest, captured.digest);
        assert_eq!(observed.permissions, captured.permissions);
        std::fs::write(root.join("server.py"), b"mcp = 1").unwrap();
        let changed = scan_package(&root, "example", &signal, Some(Arc::default()), None).unwrap();
        assert_ne!(observed.digest, changed.digest);
    }
}
