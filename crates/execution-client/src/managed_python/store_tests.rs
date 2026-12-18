use super::*;
use rustx_process_supervisor::process_runner::{CapturedProcessResult, RunnerTestControl};
use std::sync::atomic::{AtomicUsize, Ordering};
use tokio::sync::{mpsc, oneshot};

struct BuildGate {
    staging: PathBuf,
    resume: oneshot::Sender<()>,
}

struct GatedRunner {
    uv_version: AtomicUsize,
    probes: AtomicUsize,
    count: AtomicUsize,
    staged: mpsc::UnboundedSender<BuildGate>,
}

impl SupervisedProcessRunner for GatedRunner {
    fn run(
        &self,
        spec: SupervisedCommandSpec,
        _control: Option<RunnerTestControl>,
    ) -> futures_util::future::BoxFuture<'_, Result<CapturedProcessResult, String>> {
        Box::pin(async move {
            let mut stdout = Vec::new();
            let mut intent = ProcessOutcomeIntent::Completed;
            if spec.command.ends_with(" --version") {
                stdout = if spec.command.contains("fixture-uv") {
                    self.probes.fetch_add(1, Ordering::SeqCst);
                    format!("uv {}.0.0\n", self.uv_version.load(Ordering::SeqCst)).into_bytes()
                } else {
                    b"Python 3.12.9\n".to_vec()
                };
            } else if spec.command.contains(" sync ") {
                self.count.fetch_add(1, Ordering::SeqCst);
                let (resume, resumed) = oneshot::channel();
                self.staged
                    .send(BuildGate {
                        staging: spec.cwd.clone(),
                        resume,
                    })
                    .expect("build gate observer");
                tokio::select! {
                    biased;
                    () = spec.cancellation.cancelled() => {
                        intent = ProcessOutcomeIntent::Cancelled;
                    }
                    release = resumed => {
                        release.expect("staged build owner");
                        let python = venv_python(&spec.cwd);
                        std::fs::create_dir_all(python.parent().unwrap()).unwrap();
                        std::os::unix::fs::symlink("/bin/sh", python).unwrap();
                    }
                }
            } else {
                assert!(spec.command.contains(" lock "));
            }
            Ok(CapturedProcessResult {
                exit_code: (intent == ProcessOutcomeIntent::Completed).then_some(0),
                intent,
                physical_settlement_proven: true,
                stdout,
                stderr: Vec::new(),
            })
        })
    }
}

struct StoreFixture {
    root: tempfile::TempDir,
    package: PythonToolPackage,
    runner: Arc<GatedRunner>,
    stages: mpsc::UnboundedReceiver<BuildGate>,
}

impl StoreFixture {
    fn new() -> Self {
        let root = tempfile::tempdir_in(env!("CARGO_MANIFEST_DIR")).unwrap();
        let authored = root.path().join(".agents/tools/fixture");
        std::fs::create_dir_all(&authored).unwrap();
        std::fs::write(authored.join(SERVER_FILE), b"mcp = None\n").unwrap();
        std::fs::write(authored.join(REQUIREMENTS_FILE), b"").unwrap();
        let package = discover_package(
            &authored,
            "fixture",
            &ProcessSignal::new(),
            Arc::default(),
            None,
        )
        .unwrap()
        .0;
        let (notifications, stages) = mpsc::unbounded_channel();
        let runner = Arc::new(GatedRunner {
            uv_version: AtomicUsize::new(1),
            probes: AtomicUsize::new(0),
            count: AtomicUsize::new(0),
            staged: notifications,
        });
        Self {
            root,
            package,
            runner,
            stages,
        }
    }

    fn store(&self) -> PythonToolStore {
        let mut store = PythonToolStore::new(self.root.path().join("store")).unwrap();
        let inner = Arc::get_mut(&mut store.inner).unwrap();
        inner.runner = self.runner.clone();
        inner.uv_binary = PathBuf::from("/fixture-uv");
        inner.python_binary = PathBuf::from("/bin/sh");
        store
    }

    fn start(
        &self,
        store: PythonToolStore,
        cancellation: ProcessSignal,
    ) -> tokio::task::JoinHandle<Result<PreparedPythonPackage, PythonToolError>> {
        let package = self.package.clone();
        tokio::spawn(async move { store.ensure_prepared(&package, &cancellation).await })
    }

    async fn stage(&mut self) -> BuildGate {
        tokio::time::timeout(std::time::Duration::from_secs(5), self.stages.recv())
            .await
            .expect("build liveness guard")
            .expect("physical stage")
    }
}

#[tokio::test]
async fn same_store_joins_one_owner_and_waiter_drop_cannot_release_its_stage() {
    let mut fixture = StoreFixture::new();
    let store = fixture.store();
    let owner_signal = ProcessSignal::new();
    let owner = fixture.start(store.clone(), owner_signal.clone());
    let stage = fixture.stage().await;
    let attached_to = store
        .inner
        .in_flight
        .lock()
        .unwrap()
        .values()
        .next()
        .unwrap()
        .clone();
    let unshared = Arc::strong_count(&attached_to);
    let waiter = fixture.start(store.clone(), ProcessSignal::new());
    tokio::time::timeout(std::time::Duration::from_secs(5), async {
        while Arc::strong_count(&attached_to) <= unshared {
            tokio::task::yield_now().await;
        }
    })
    .await
    .expect("waiter joined the registered build");
    waiter.abort();
    assert!(waiter.await.unwrap_err().is_cancelled());
    assert_eq!(fixture.runner.count.load(Ordering::SeqCst), 1);
    assert!(stage.staging.is_dir());

    owner_signal.cancel();
    assert!(matches!(
        owner.await.unwrap(),
        Err(PythonToolError::Environment(_))
    ));
    assert!(!stage.staging.exists());
    assert!(store.inner.in_flight.lock().unwrap().is_empty());
    assert!(
        !store
            .query(&fixture.package)
            .status(false, &ProcessSignal::new())
            .await
            .unwrap()
            .ready
    );
}

#[tokio::test]
async fn independent_stores_reuse_the_exclusive_winner_and_refuse_corruption() {
    let mut fixture = StoreFixture::new();
    let first = fixture.store();
    let second = fixture.store();
    let primary = fixture.start(first.clone(), ProcessSignal::new());
    let winning = fixture.stage().await;
    let other = fixture.start(second.clone(), ProcessSignal::new());

    winning.resume.send(()).unwrap();
    let prepared = primary.await.unwrap().unwrap();
    let original = std::fs::metadata(&prepared.state_dir).unwrap();

    assert_eq!(other.await.unwrap().unwrap().state_dir, prepared.state_dir);
    assert!(!winning.staging.exists());

    assert_eq!(
        std::fs::metadata(&prepared.state_dir).unwrap().ino(),
        original.ino()
    );

    let manifest = prepared.state_dir.join(MANIFEST_FILE);
    let source = prepared.source_root.join(SERVER_FILE);
    for path in [manifest, source] {
        let valid = std::fs::read(&path).unwrap();
        std::fs::write(&path, b"invalid content").unwrap();
        assert!(matches!(
            second
                .ensure_prepared(&fixture.package, &ProcessSignal::new())
                .await,
            Err(PythonToolError::Storage(_)),
        ));
        assert_eq!(std::fs::read(&path).unwrap(), b"invalid content");
        std::fs::write(path, valid).unwrap();
    }
    let python = venv_python(&prepared.state_dir);
    std::fs::remove_file(&python).unwrap();
    std::os::unix::fs::symlink("/bin/false", &python).unwrap();
    assert!(matches!(
        first
            .ensure_prepared(&fixture.package, &ProcessSignal::new())
            .await,
        Err(PythonToolError::Storage(_)),
    ));
    assert_eq!(python.read_link().unwrap(), Path::new("/bin/false"));
    assert_eq!(fixture.runner.count.load(Ordering::SeqCst), 1);
    assert_eq!(
        std::fs::read_dir(first.inner.root.join(PACKAGES_DIRECTORY))
            .unwrap()
            .count(),
        1
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn overlapping_and_post_publish_callers_run_one_physical_build() {
    let mut fixture = StoreFixture::new();
    let store = fixture.store();
    let first = fixture.start(store.clone(), ProcessSignal::new());
    let stage = fixture.stage().await;
    let attached_to = store
        .inner
        .in_flight
        .lock()
        .unwrap()
        .values()
        .next()
        .unwrap()
        .clone();
    let unshared = Arc::strong_count(&attached_to);
    let second = fixture.start(store.clone(), ProcessSignal::new());
    tokio::time::timeout(std::time::Duration::from_secs(5), async {
        while Arc::strong_count(&attached_to) <= unshared {
            tokio::task::yield_now().await;
        }
    })
    .await
    .expect("second caller joined the in-flight build");
    stage.resume.send(()).unwrap();
    let first_prepared = first.await.unwrap().expect("first preparation");
    let second_prepared = second.await.unwrap().expect("second preparation");
    assert_eq!(first_prepared.state_dir, second_prepared.state_dir);
    let third_prepared = store
        .ensure_prepared(&fixture.package, &ProcessSignal::new())
        .await
        .expect("post-publish preparation");
    assert_eq!(third_prepared.state_dir, first_prepared.state_dir);
    assert_eq!(
        fixture.runner.count.load(Ordering::SeqCst),
        1,
        "overlapping and post-publish callers must run exactly one physical build"
    );
}

#[tokio::test]
async fn source_changes_reuse_the_environment_and_cleanup_respects_live_launches() {
    let mut fixture = StoreFixture::new();
    let store = fixture.store();
    let signal = ProcessSignal::new();
    let first = fixture.start(store.clone(), signal.clone());
    let stage = fixture.stage().await;
    let root = fixture.package.root.clone();
    std::fs::write(root.join(SERVER_FILE), "mcp = 2").unwrap();
    let revised = discover_package(&root, "fixture", &signal, Arc::default(), None)
        .unwrap()
        .0;
    let other = fixture.store();
    stage.resume.send(()).unwrap();
    let first = first.await.unwrap().unwrap();
    let second = other.ensure_prepared(&revised, &signal).await.unwrap();
    assert_eq!(first.state_dir, second.state_dir);
    assert_ne!(first.source_root, second.source_root);
    assert_eq!(
        std::fs::read_to_string(first.source_root.join(SERVER_FILE)).unwrap(),
        "mcp = None\n"
    );
    assert_eq!(
        std::fs::read_to_string(second.source_root.join(SERVER_FILE)).unwrap(),
        "mcp = 2"
    );
    assert_eq!(fixture.runner.count.load(Ordering::SeqCst), 1);
    let summary = other.query(&revised).status(false, &signal).await.unwrap();
    assert!(summary.ready);
    assert_eq!(summary.python, "3.12.9");
    assert_eq!(summary.bytes, None);
    let marker = first.launch_marker().unwrap();
    let rebuild = tokio::spawn({
        let package = revised.clone();
        async move { store.rebuild(&package, &ProcessSignal::new()).await }
    });
    fixture.stage().await.resume.send(()).unwrap();
    let next = rebuild.await.unwrap().unwrap();
    assert_ne!(first.state_dir, next.state_dir);
    let status = other.query(&revised).status(true, &signal).await.unwrap();
    assert_eq!(status.obsolete, 1);
    assert!(status.bytes.unwrap() > 0);
    let old = first.state_dir.clone();
    drop(first);
    drop(second);
    let restarted = fixture.store();
    assert_eq!(restarted.query(&revised).cleanup(&signal).await.unwrap(), 0);
    std::fs::remove_file(marker).unwrap();
    assert_eq!(restarted.query(&revised).cleanup(&signal).await.unwrap(), 1);
    assert!(!old.exists());
    assert!(next.state_dir.exists());
    assert_eq!(restarted.query(&revised).cleanup(&signal).await.unwrap(), 0);
}

#[tokio::test]
async fn cancelled_rebuild_preserves_selection_and_a_live_handle_pins_the_previous_generation() {
    let mut fixture = StoreFixture::new();
    let store = fixture.store();
    let signal = ProcessSignal::new();
    let first = fixture.start(store.clone(), signal.clone());
    fixture.stage().await.resume.send(()).unwrap();
    let first = first.await.unwrap().unwrap();
    let package = fixture.package.clone();
    let cancellation = ProcessSignal::new();
    let rebuild = tokio::spawn({
        let store = store.clone();
        let signal = cancellation.clone();
        async move { store.rebuild(&package, &signal).await }
    });
    let _stage = fixture.stage().await;
    cancellation.cancel();
    assert!(rebuild.await.unwrap().is_err());
    let reopened = fixture.store();
    let current = reopened
        .ensure_prepared(&fixture.package, &signal)
        .await
        .unwrap();
    assert_eq!(first.state_dir, current.state_dir);
    drop(current);

    std::fs::write(
        fixture.package.root.join(REQUIREMENTS_FILE),
        "httpx>=0.25\n",
    )
    .unwrap();
    fixture.package = discover_package(
        &fixture.package.root,
        "fixture",
        &signal,
        Arc::default(),
        None,
    )
    .unwrap()
    .0;
    assert!(
        !store
            .query(&fixture.package)
            .status(false, &signal)
            .await
            .unwrap()
            .ready
    );
    let next = fixture.start(store.clone(), signal.clone());
    fixture.stage().await.resume.send(()).unwrap();
    let next = next.await.unwrap().unwrap();
    assert_ne!(next.state_dir, first.state_dir);
    assert_eq!(
        reopened
            .query(&fixture.package)
            .cleanup(&signal)
            .await
            .unwrap(),
        0
    );
    drop(first);
    assert_eq!(
        reopened
            .query(&fixture.package)
            .cleanup(&signal)
            .await
            .unwrap(),
        1
    );

    let usage = store
        .query(&fixture.package)
        .status(true, &signal)
        .await
        .unwrap()
        .bytes;
    std::os::unix::fs::symlink(fixture.root.path(), next.state_dir.join("outside")).unwrap();
    assert_eq!(
        store
            .query(&fixture.package)
            .status(true, &signal)
            .await
            .unwrap()
            .bytes,
        usage
    );
}

#[tokio::test]
async fn identical_names_in_different_roots_never_join_builds_or_share_cleanup() {
    let mut fixture = StoreFixture::new();
    let store = fixture.store();
    let signal = ProcessSignal::new();
    let other_root = fixture.root.path().join("another-workspace/fixture");
    std::fs::create_dir_all(&other_root).unwrap();
    for name in [SERVER_FILE, REQUIREMENTS_FILE] {
        std::fs::copy(fixture.package.root.join(name), other_root.join(name)).unwrap();
    }
    let other = discover_package(&other_root, "fixture", &signal, Arc::default(), None)
        .unwrap()
        .0;
    assert_eq!(fixture.package.source_digest, other.source_digest);
    assert_eq!(
        package_fingerprint(&fixture.package, "python", "uv"),
        package_fingerprint(&other, "python", "uv")
    );
    let a = fixture.start(store.clone(), signal.clone());
    let first_stage = fixture.stage().await;
    let b = tokio::spawn({
        let store = store.clone();
        let package = other.clone();
        async move { store.ensure_prepared(&package, &ProcessSignal::new()).await }
    });
    fixture.stage().await.resume.send(()).unwrap();
    first_stage.resume.send(()).unwrap();
    let first = a.await.unwrap().unwrap();
    let second = b.await.unwrap().unwrap();
    let old = first.state_dir.clone();
    let independent = second.state_dir.clone();
    assert_ne!(old.parent(), independent.parent());
    drop(first);
    drop(second);
    let rebuild = tokio::spawn({
        let store = store.clone();
        let package = fixture.package.clone();
        async move { store.rebuild(&package, &ProcessSignal::new()).await }
    });
    fixture.stage().await.resume.send(()).unwrap();
    rebuild.await.unwrap().unwrap();
    assert_eq!(store.query(&other).cleanup(&signal).await.unwrap(), 0);
    assert!(old.exists());
    assert_eq!(
        store
            .query(&fixture.package)
            .cleanup(&signal)
            .await
            .unwrap(),
        1
    );
    assert!(!old.exists());
    assert_eq!(
        store
            .ensure_prepared(&other, &signal)
            .await
            .unwrap()
            .state_dir,
        independent
    );

    let mut plugin = fixture.package.clone();
    plugin.bind_plugin("installation");
    let mut upgrade = other.clone();
    upgrade.bind_plugin("installation");
    let mut separate = other;
    separate.bind_plugin("different");
    assert_eq!(plugin.store_key, upgrade.store_key);
    assert_ne!(plugin.store_key, separate.store_key);
}

#[tokio::test]
async fn cleanup_prunes_only_unleased_snapshots_and_preserves_the_last_selection() {
    let mut fixture = StoreFixture::new();
    let store = fixture.store();
    let signal = ProcessSignal::new();
    let first = fixture.start(store.clone(), signal.clone());
    fixture.stage().await.resume.send(()).unwrap();
    let first = first.await.unwrap().unwrap();
    let previous = first.source_root.clone();
    let mut paths = Vec::new();
    for revision in 1..=3 {
        let path = &fixture.package.root;
        std::fs::write(path.join(SERVER_FILE), format!("mcp = {revision}")).unwrap();
        let package = discover_package(path, "fixture", &signal, Arc::default(), None)
            .unwrap()
            .0;
        paths.push(
            store
                .ensure_prepared(&package, &signal)
                .await
                .unwrap()
                .source_root,
        );
    }
    let latest = paths.pop().unwrap();
    let query = || store.query(&fixture.package);
    assert_eq!(query().status(false, &signal).await.unwrap().obsolete, 3);
    assert_eq!(query().cleanup(&signal).await.unwrap(), 0);
    let marker = first.launch_marker().unwrap();
    drop(first);
    assert_eq!(query().cleanup(&signal).await.unwrap(), 0);
    assert!(previous.exists());
    std::fs::remove_file(marker).unwrap();
    assert_eq!(query().cleanup(&signal).await.unwrap(), 3);
    assert!(!previous.exists());
    assert!(paths.iter().all(|p| !p.exists()));
    assert!(latest.join(SERVER_FILE).is_file());
    assert_eq!(query().status(false, &signal).await.unwrap().obsolete, 0);
    assert_eq!(query().cleanup(&signal).await.unwrap(), 0);
    assert_eq!(fixture.runner.count.load(Ordering::SeqCst), 1);
}

#[tokio::test]
async fn prepare_recovers_a_missing_selected_generation() {
    let mut fixture = StoreFixture::new();
    let store = fixture.store();
    let signal = ProcessSignal::new();
    let first = fixture.start(store.clone(), signal.clone());
    fixture.stage().await.resume.send(()).unwrap();
    let first = first.await.unwrap().unwrap();
    let dir = first.state_dir.clone();
    drop(first);
    std::fs::remove_dir_all(dir).unwrap();
    let status = store
        .query(&fixture.package)
        .status(false, &signal)
        .await
        .unwrap();
    assert!(!status.ready);
    let prepare = fixture.start(store.clone(), signal.clone());
    fixture.stage().await.resume.send(()).unwrap();
    let restored = prepare.await.unwrap().unwrap();
    assert!(restored.state_dir.is_dir());
    assert!(
        store
            .query(&fixture.package)
            .status(false, &signal)
            .await
            .unwrap()
            .ready
    );
}

#[tokio::test]
async fn plugin_launcher_excludes_workspace_from_import_path() {
    let mut fixture = StoreFixture::new();
    fixture.package.bind_plugin(&"a".repeat(64));
    let first = fixture.start(fixture.store(), ProcessSignal::new());
    fixture.stage().await.resume.send(()).unwrap();
    let prepared = first.await.unwrap().unwrap();
    let spec = prepared.launch(fixture.root.path().to_owned());
    assert_eq!(&spec.args[..4], ["-I", "-B", "-m", "fastmcp.cli"]);
}

#[tokio::test]
async fn status_reports_last_preparation_but_prepare_probes_an_in_place_uv_upgrade() {
    let mut fixture = StoreFixture::new();
    let store = fixture.store();
    let signal = ProcessSignal::new();
    let first = fixture.start(store.clone(), signal.clone());
    fixture.stage().await.resume.send(()).unwrap();
    let first = first.await.unwrap().unwrap();
    fixture.runner.uv_version.store(2, Ordering::SeqCst);
    assert!(
        store
            .query(&fixture.package)
            .status(false, &signal)
            .await
            .unwrap()
            .ready
    );
    assert_eq!(fixture.runner.probes.load(Ordering::SeqCst), 1);
    let next = fixture.start(store, signal);
    fixture.stage().await.resume.send(()).unwrap();
    assert_ne!(next.await.unwrap().unwrap().state_dir, first.state_dir);
    assert_eq!(fixture.runner.probes.load(Ordering::SeqCst), 2);
}

async fn wait_for_reclaim(path: &Path) {
    tokio::time::timeout(std::time::Duration::from_secs(5), async {
        while path.exists() {
            tokio::task::yield_now().await;
        }
    })
    .await
    .expect("retired generation was reclaimed");
}

#[tokio::test]
async fn first_preparation_cannot_pass_deletion_before_the_store_exists() {
    let mut fixture = StoreFixture::new();
    let signal = ProcessSignal::new();
    let workspace = fixture.root.path().join("workspace");
    std::fs::create_dir(&workspace).unwrap();
    let root = fixture.root.path().join("store");
    assert!(!root.exists());
    let fence = PackageStore::for_retirement(
        Some(&root),
        &workspace,
        &fixture.package.root,
        &fixture.package.name,
        &signal,
    )
    .await
    .unwrap()
    .expect("deletion must fence a first publisher");
    let store = fixture.store();
    let first = fixture.start(store.clone(), signal.clone());
    // The owner has registered and must take the lock before staging.
    tokio::time::timeout(std::time::Duration::from_secs(5), async {
        while store.inner.in_flight.lock().unwrap().is_empty() {
            tokio::task::yield_now().await;
        }
    })
    .await
    .unwrap();
    assert_eq!(fixture.runner.count.load(Ordering::SeqCst), 0);
    std::fs::remove_dir_all(&fixture.package.root).unwrap();
    fence.retire().unwrap();
    drop(fence);
    fixture.stage().await.resume.send(()).unwrap();
    let admitted = first.await.unwrap().unwrap();
    assert!(admitted.source_root.join(SERVER_FILE).exists());
    let path = admitted.state_dir.clone();
    assert!(!path.parent().unwrap().join("current").exists());
    drop(admitted);
    wait_for_reclaim(&path).await;
}

#[tokio::test]
async fn delayed_capture_cannot_select_a_generation_or_snapshot_for_a_recreated_name() {
    for requirements in ["httpx==0.28.1\n", ""] {
        let mut fixture = StoreFixture::new();
        let store = fixture.store();
        let signal = ProcessSignal::new();
        let old = fixture.package.clone();
        let first = fixture.start(store.clone(), signal.clone());
        fixture.stage().await.resume.send(()).unwrap();
        let original = first.await.unwrap().unwrap();
        let path = original.state_dir.clone();
        let current = path.parent().unwrap().join("current");
        let fence = PackageStore::lock(&store.inner.root, &old.store_key, &signal)
            .await
            .unwrap();
        std::fs::remove_dir_all(&old.root).unwrap();
        fence.retire().unwrap();
        drop(fence);
        assert!(!current.exists());
        drop(original);
        wait_for_reclaim(&path).await;
        std::fs::create_dir(&old.root).unwrap();
        std::fs::write(old.root.join(REQUIREMENTS_FILE), requirements).unwrap();
        std::fs::write(old.root.join(SERVER_FILE), "mcp = 2").unwrap();
        fixture.package = discover_package(&old.root, &old.name, &signal, Arc::default(), None)
            .unwrap()
            .0;
        let next = fixture.start(store.clone(), signal.clone());
        fixture.stage().await.resume.send(()).unwrap();
        let next = next.await.unwrap().unwrap();
        let selection = std::fs::read(&current).unwrap();
        fixture.package = old;
        let delayed = fixture.start(store.clone(), signal.clone());
        fixture.stage().await.resume.send(()).unwrap();
        let delayed = delayed.await.unwrap().unwrap();
        let retired = delayed.state_dir.clone();
        assert_ne!(next.state_dir, retired);
        assert_eq!(
            std::fs::read_to_string(delayed.source_root.join(SERVER_FILE)).unwrap(),
            "mcp = None\n"
        );
        assert_eq!(std::fs::read(&current).unwrap(), selection);
        drop(delayed);
        wait_for_reclaim(&retired).await;
        assert_eq!(std::fs::read(&current).unwrap(), selection);
        assert!(next.source_root.join(SERVER_FILE).exists());
    }
}

#[tokio::test]
async fn identical_recreation_cannot_join_the_in_flight_owner_of_an_old_capture() {
    let mut fixture = StoreFixture::new();
    let store = fixture.store();
    let signal = ProcessSignal::new();
    let root = fixture.package.root.clone();
    std::fs::remove_dir_all(&root).unwrap();
    std::fs::create_dir(&root).unwrap();
    std::fs::write(root.join(SERVER_FILE), "mcp = None\n").unwrap();
    std::fs::write(root.join(REQUIREMENTS_FILE), "").unwrap();
    let old = fixture.start(store.clone(), signal.clone());
    let gate = fixture.stage().await;
    let replacement = discover_package(&root, "fixture", &signal, Arc::default(), None)
        .unwrap()
        .0;
    assert_eq!(replacement.source_digest, fixture.package.source_digest);
    fixture.package = replacement;
    let new = fixture.start(store.clone(), signal);
    tokio::time::timeout(std::time::Duration::from_secs(5), async {
        while store.inner.in_flight.lock().unwrap().len() != 2 {
            tokio::task::yield_now().await;
        }
    })
    .await
    .expect("distinct publication owners");
    gate.resume.send(()).unwrap();
    let old = old.await.unwrap().unwrap();
    let path = old.state_dir.clone();
    fixture.stage().await.resume.send(()).unwrap();
    let new = new.await.unwrap().unwrap();
    assert_ne!(new.state_dir, path);
    drop(old);
    wait_for_reclaim(&path).await;
    assert!(new.state_dir.parent().unwrap().join("current").exists());
}

#[tokio::test]
async fn editor_save_wins_before_selection_for_new_builds_and_reused_snapshots() {
    use rustx_execution_protocol::python::{PythonAction, PythonOutcome};

    for reuse in [false, true] {
        let mut fixture = StoreFixture::new();
        let store = fixture.store();
        let signal = ProcessSignal::new();
        let first = fixture.start(store.clone(), signal.clone());
        fixture.stage().await.resume.send(()).unwrap();
        let original = first.await.unwrap().unwrap();
        let current = original.state_dir.parent().unwrap().join("current");
        let selection = std::fs::read(&current).unwrap();

        let root = fixture.package.root.clone();
        let tools = root.parent().unwrap();
        let editor = Catalog::new(fixture.root.path());
        let save = async |source: &str, requirements: &str| {
            let PythonOutcome::Package {
                mut files,
                revision,
            } = editor
                .work(tools, "fixture".into(), PythonAction::Read, signal.clone())
                .await
                .unwrap()
            else {
                panic!("read package")
            };
            files.insert(SERVER_FILE.into(), source.into());
            files.insert(REQUIREMENTS_FILE.into(), requirements.into());
            editor
                .work(
                    tools,
                    "fixture".into(),
                    PythonAction::Save {
                        files,
                        revision: Some(revision),
                    },
                    signal.clone(),
                )
                .await
                .unwrap();
        };
        save("mcp = 2", if reuse { "" } else { "httpx==0.28.0" }).await;
        fixture.package = discover_package(&root, "fixture", &signal, Arc::default(), None)
            .unwrap()
            .0;
        let gate = Arc::new(tokio::sync::Barrier::new(2));
        fixture.package.before_select = Some(gate.clone());
        let owner = fixture.start(store.clone(), signal.clone());
        if !reuse {
            fixture.stage().await.resume.send(()).unwrap();
        }
        tokio::time::timeout(std::time::Duration::from_secs(5), gate.wait())
            .await
            .unwrap();
        save("mcp = 3", "httpx==0.28.1").await;
        gate.wait().await;
        let admitted = owner.await.unwrap().unwrap();
        assert_eq!(
            std::fs::read_to_string(admitted.source_root.join(SERVER_FILE)).unwrap(),
            "mcp = 2"
        );
        assert_eq!(
            std::fs::read_to_string(root.join(SERVER_FILE)).unwrap(),
            "mcp = 3"
        );
        assert_eq!(std::fs::read(&current).unwrap(), selection);
        assert_eq!(admitted.state_dir == original.state_dir, reuse);
        let path = admitted.state_dir.clone();
        drop(admitted);
        if !reuse {
            wait_for_reclaim(&path).await;
        }
        assert!(original.state_dir.exists());
    }
}
