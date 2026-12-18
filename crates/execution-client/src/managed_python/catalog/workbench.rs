//! Short-lived editor operations. No Python process or filesystem watcher is
//! started by opening the editor. Completion is consumed once by its binding.
use super::super::{
    PythonToolError as Error, PythonToolPackage, PythonToolStore,
    environment::{EnvironmentQuery, PackageStore},
    io_error, private_store_path, scan_package, validate_identifier,
};
use super::{
    Catalog, OperationId, Operations, ProcessSignal, PythonSourceReply as Reply, PythonSourceScope,
    ReadError, files,
};
use rustx_execution_protocol::python::{PythonAction as Action, PythonOutcome as Outcome};
use std::{path::Path, sync::Mutex};

mod trial;

pub(super) struct Job {
    signal: ProcessSignal,
    result: tokio::sync::oneshot::Receiver<Outcome>,
}
impl Drop for Job {
    fn drop(&mut self) {
        self.signal.cancel();
    }
}

impl Catalog {
    pub(super) fn observe_job(&self, id: OperationId, stop: bool) -> Reply {
        let mut state = self.captures.captures.lock().expect("Python jobs");
        let Some(job) = state.jobs.get_mut(&id) else {
            return Reply::Refused(ReadError::NotFound);
        };
        let result = if stop {
            Reply::Released
        } else {
            match job.result.try_recv() {
                Ok(outcome) => Reply::Workbench(outcome),
                Err(tokio::sync::oneshot::error::TryRecvError::Empty) => return Reply::Capturing,
                Err(_) => Reply::Refused(ReadError::Unavailable),
            }
        };
        state.jobs.remove(&id);
        result
    }
    pub(super) fn begin(
        &self,
        id: OperationId,
        scope: PythonSourceScope,
        name: String,
        action: Action,
        operations: &Operations,
    ) -> Reply {
        if validate_identifier(&name).is_err() || name.len() > 128 {
            return Reply::Refused(ReadError::Invalid);
        }
        let Some(root) = self.root(scope) else {
            return Reply::Refused(ReadError::Unavailable);
        };
        let mut state = self.captures.captures.lock().expect("Python jobs");
        if state.closed
            || state.jobs.contains_key(&id)
            || state.jobs.len() >= super::MAX_CAPTURE_WORKERS
        {
            return Reply::Refused(ReadError::Busy);
        }
        let Ok(permit) = self.capture_workers.clone().try_acquire_owned() else {
            return Reply::Refused(ReadError::Busy);
        };
        let (send, result) = tokio::sync::oneshot::channel();
        let signal = operations.auxiliary_signal();
        let job = Job {
            signal: signal.clone(),
            result,
        };
        let client = self.clone();
        if !operations.start_auxiliary_owned(move |mut worker| async move {
            let _permit = permit;
            worker.physical_settlement(false);
            let output = client.work(root.as_path(), name, action, signal).await;
            worker.physical_settlement(!matches!(output, Err(Error::Unconfirmed(_))));
            let _ = send.send(output.unwrap_or_else(|e| Outcome::Error {
                message: e.to_string().chars().take(2048).collect(),
            }));
        }) {
            return Reply::Refused(ReadError::Unavailable);
        }
        state.jobs.insert(id, job);
        Reply::Capturing
    }

    async fn retire(
        &self,
        root: &Path,
        name: String,
        revision: Option<String>,
        signal: ProcessSignal,
    ) -> Result<Outcome, Error> {
        let path = root.join(&name);
        let fence = PackageStore::for_retirement(
            self.store_root.as_deref(),
            &self.workspace,
            &path,
            &name,
            &signal,
        )
        .await?;
        let root = root.to_owned();
        tokio::task::spawn_blocking(move || {
            if signal.is_cancelled() {
                return Ok(Outcome::Cancelled);
            }
            if let Some(ref revision) = revision {
                files::publish(&root, &name, Some(revision), None).map_err(io_error)?;
            } else if path.try_exists().map_err(io_error)? {
                return Err(io_error("Python package was recreated"));
            }
            if let Some(store) = fence
                && let Err(error) = store.retire()
            {
                if revision.is_none() {
                    return Err(error);
                }
                // The conditional deletion has committed. Environment cleanup
                // can be retried independently without repeating the mutation.
                tracing::warn!(%error,"Python package removed with pending environment cleanup");
            }
            Ok(Outcome::Deleted)
        })
        .await
        .map_err(io_error)?
    }

    pub(in crate::managed_python) async fn work(
        &self,
        root: &Path,
        name: String,
        action: Action,
        signal: ProcessSignal,
    ) -> Result<Outcome, Error> {
        match action {
            Action::Delete { revision } => {
                return self.retire(root, name, Some(revision), signal).await;
            }
            Action::Clean if !root.join(&name).try_exists().map_err(io_error)? => {
                return self.retire(root, name, None, signal).await;
            }
            _ => {}
        }
        let user_root = self.user.clone();
        let root = root.to_path_buf();
        let store = self.store.clone();
        let store_root = self.store_root.clone();
        let workspace = self.workspace.clone();
        let quota = self.captures.bytes.clone();
        let cancel = signal.clone();
        let prepared = tokio::task::spawn_blocking(move || {
            let path = root.join(&name);
            let package = |files| {
                Ok(Work::Done(Outcome::Package {
                    revision: files::revision(&files),
                    files,
                }))
            };
            if cancel.is_cancelled() {
                return Ok(Work::Done(Outcome::Cancelled));
            }
            match action {
                Action::Read => return package(files::load(&path).map_err(io_error)?),
                Action::Save { files, revision } => {
                    if revision.is_none()
                        && let Some(user) = user_root
                        && user.join(".agents/tools") == root
                    {
                        files::ensure_user_root(&user).map_err(io_error)?;
                    }
                    files::publish(&root, &name, revision.as_deref(), Some(&files))
                        .map_err(io_error)?;
                    return package(files);
                }
                Action::Cancel { .. } => return Ok(Work::Done(Outcome::Cancelled)),
                Action::Status { .. } | Action::Clean => {
                    let query = EnvironmentQuery::open(
                        &path,
                        name,
                        store_root
                            .as_deref()
                            .ok_or_else(|| io_error("Missing environment root"))?,
                        &workspace,
                        &cancel,
                    )?;
                    return Ok(Work::Query(query, action));
                }
                _ => {}
            }
            let scan = scan_package(
                &path,
                &name,
                &cancel,
                Some(quota),
                #[cfg(test)]
                None,
            )?;
            let package = scan
                .frozen
                .ok_or_else(|| io_error("Missing frozen package"))?;
            if let Action::Run { revision, .. } | Action::Inspect { revision, .. } = &action {
                verify(&package, scan.permissions, revision)?;
            }
            let store = environment(&store, &workspace, store_root.as_deref())?;
            Ok::<_, Error>(Work::Environment(Box::new((package, store, action))))
        })
        .await
        .map_err(io_error)??;
        match prepared {
            Work::Done(result) => Ok(result),
            Work::Query(query, action) => {
                if matches!(action, Action::Clean) {
                    query.cleanup(&signal).await?;
                }
                describe(
                    query,
                    matches!(action, Action::Status { measure: true }),
                    &signal,
                )
                .await
            }
            Work::Environment(input) => {
                let (package, store, action) = *input;
                self.environment_operation(package, &store, action, &signal)
                    .await
            }
        }
    }

    async fn environment_operation(
        &self,
        package: PythonToolPackage,
        store: &PythonToolStore,
        action: Action,
        signal: &ProcessSignal,
    ) -> Result<Outcome, Error> {
        match action {
            Action::Prepare { .. } => {
                store.ensure_prepared(&package, signal).await?;
            }
            Action::Rebuild { .. } => {
                store.rebuild(&package, signal).await?;
            }
            Action::Inspect { .. } | Action::Run { .. } => {
                let prepared = store.ensure_prepared(&package, signal).await?;
                return trial::execute(&prepared, &self.workspace, action, signal).await;
            }
            _ => return Err(io_error("Invalid environment operation")),
        }
        describe(store.query(&package), false, signal).await
    }
}

async fn describe(
    query: EnvironmentQuery,
    measure: bool,
    signal: &ProcessSignal,
) -> Result<Outcome, Error> {
    let state = query.status(measure, signal).await?;
    Ok(Outcome::Environment {
        ready: state.ready,
        obsolete: state.obsolete,
        bytes: state.bytes,
        python: state.python,
    })
}

enum Work {
    Query(EnvironmentQuery, Action),
    Done(Outcome),
    Environment(Box<(PythonToolPackage, PythonToolStore, Action)>),
}

fn environment(
    store: &Mutex<Option<PythonToolStore>>,
    workspace: &Path,
    root: Option<&Path>,
) -> Result<PythonToolStore, Error> {
    let mut slot = store.lock().expect("Python environment");
    if let Some(stored) = slot.as_ref() {
        return Ok(stored.clone());
    }
    let path = private_store_path(
        root.ok_or_else(|| io_error("Missing environment root"))?,
        workspace,
    )?;
    let store = PythonToolStore::new(path)?;
    *slot = Some(store.clone());
    Ok(store)
}

// Compare to the frozen bytes, never a second read of a mutable workspace.
fn verify(
    package: &PythonToolPackage,
    permissions: Option<Vec<u8>>,
    expected: &str,
) -> Result<(), Error> {
    use std::os::unix::fs::FileExt as _;
    let mut files = files::Files::new();
    let mut remaining = 128 * 1024u64;
    for (path, (offset, len, _)) in &package.source.entries {
        remaining = remaining
            .checked_sub(*len)
            .ok_or_else(|| io_error("Package too large"))?;
        let mut contents = vec![0; usize::try_from(*len).map_err(io_error)?];
        package
            .source
            .file
            .read_exact_at(&mut contents, *offset)
            .map_err(io_error)?;
        files.insert(
            path.to_str()
                .ok_or_else(|| io_error("Invalid path"))?
                .to_owned(),
            String::from_utf8(contents).map_err(io_error)?,
        );
    }
    if let Some(bytes) = permissions {
        files.insert(
            "permissions.toml".into(),
            String::from_utf8(bytes).map_err(io_error)?,
        );
    }
    if files::revision(&files) != expected {
        return Err(io_error("Python package changed. Reload before running."));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    #[tokio::test]
    async fn status_and_clean_read_only_bounded_requirements_without_initializing_storage() {
        let temporary = tempfile::tempdir_in(env!("CARGO_MANIFEST_DIR")).unwrap();
        let root = temporary.path().canonicalize().unwrap();
        let workspace = root.join("workspace");
        let package = workspace.join("sample");
        fs::create_dir_all(&package).unwrap();
        let requirements = package.join("requirements.txt");
        fs::write(&requirements, "httpx >= 0.24 # valid\n").unwrap();
        // A real source capture would refuse this entry.
        std::os::unix::fs::symlink("missing", package.join("server.py")).unwrap();
        let store = root.join("store");
        let mut catalog = Catalog::new(&workspace);
        catalog.store_root = Some(store.clone());
        let run = |action| catalog.work(&workspace, "sample".into(), action, ProcessSignal::new());
        for action in [
            Action::Status { measure: false },
            Action::Status { measure: true },
            Action::Clean,
        ] {
            let expected = matches!(action, Action::Status { measure: true }).then_some(0);
            let Outcome::Environment { ready, bytes, .. } = run(action).await.unwrap() else {
                panic!("expected environment metadata")
            };
            assert!(!ready);
            assert_eq!(bytes, expected);
        }
        assert!(!store.exists());
        assert!(catalog.store.lock().unwrap().is_none());
        fs::write(&requirements, vec![b' '; 128 * 1024 + 1]).unwrap();
        assert!(run(Action::Status { measure: false }).await.is_err());
        fs::remove_file(&requirements).unwrap();
        std::os::unix::fs::symlink("server.py", &requirements).unwrap();
        assert!(run(Action::Clean).await.is_err());
    }

    #[tokio::test]
    async fn deletion_reclaims_idle_versions_and_settlement_cannot_remove_a_replacement() {
        use crate::managed_python::environment::{GenerationLease, standalone_key};
        use std::os::unix::fs::PermissionsExt as _;
        let tmp = tempfile::tempdir_in(env!("CARGO_MANIFEST_DIR")).unwrap();
        let base = tmp.path().canonicalize().unwrap();
        let workspace = base.join("workspace");
        let tools = workspace.join(".agents/tools");
        let source = tools.join("sample");
        fs::create_dir_all(&source).unwrap();
        fs::write(source.join("server.py"), "mcp = None").unwrap();
        fs::write(source.join("requirements.txt"), "").unwrap();
        let authored = files::load(&source).unwrap();
        let revision = files::revision(&authored);
        let store = base.join("store");
        let root = store
            .join("packages")
            .join(standalone_key(&source, "sample"));
        let old = root.join(format!("env-{:032x}", 1));
        let idle = root.join(format!("env-{:032x}", 2));
        let replacement = root.join(format!("env-{:032x}", 3));
        fs::create_dir_all(&old).unwrap();
        fs::create_dir(&idle).unwrap();
        fs::set_permissions(&store, fs::Permissions::from_mode(0o700)).unwrap();
        fs::write(root.join("current"), b"previous selection").unwrap();
        let file = fs::File::open(&old).unwrap();
        file.lock_shared().unwrap();
        let lease = GenerationLease {
            file,
            path: old.clone(),
        };
        let marker = old.join(".launch-test");
        fs::write(&marker, []).unwrap();
        let mut catalog = Catalog::new(&workspace);
        catalog.store_root = Some(store);
        let run = |action| catalog.work(&tools, "sample".into(), action, ProcessSignal::new());
        assert!(
            run(Action::Delete {
                revision: "stale".into()
            })
            .await
            .is_err()
        );
        assert!(root.join("current").exists());
        let invalid = root.join(format!("env-{:032x}", 4));
        std::os::unix::fs::symlink(&workspace, &invalid).unwrap();
        assert!(matches!(
            run(Action::Delete { revision }).await.unwrap(),
            Outcome::Deleted
        ));
        assert!(!source.exists() && !idle.exists() && !root.join("current").exists());
        assert!(old.exists());
        assert!(invalid.is_symlink());
        assert!(run(Action::Clean).await.is_err());
        fs::remove_file(invalid).unwrap();
        run(Action::Clean).await.unwrap();
        assert!(old.exists());
        run(Action::Save {
            files: authored,
            revision: None,
        })
        .await
        .unwrap();
        fs::create_dir(&replacement).unwrap();
        fs::write(root.join("current"), b"replacement").unwrap();
        fs::remove_file(marker).unwrap();
        drop(lease);
        tokio::time::timeout(std::time::Duration::from_secs(5), async {
            while old.exists() {
                tokio::task::yield_now().await;
            }
        })
        .await
        .unwrap();
        assert!(replacement.exists() && source.exists());
        assert_eq!(fs::read(root.join("current")).unwrap(), b"replacement");
    }
}
