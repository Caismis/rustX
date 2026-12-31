//! Generations are immutable except for new content-addressed source snapshots
//! and launch markers. Only the atomic current file selects a generation.
use super::*;

#[derive(Debug)]
pub(crate) struct EnvironmentStatus {
    /// The declared dependencies match the last preparation. Only Prepare probes live versions.
    pub ready: bool,
    pub obsolete: u64,
    pub bytes: Option<u64>,
    pub python: String,
}

#[derive(Serialize, Deserialize)]
struct Current {
    generation: String,
    snapshot: String,
    fingerprint: String,
    python: String,
    uv: String,
}

pub(super) struct PackageStore {
    root: PathBuf,
    _lock: DirectoryLock,
}

fn generation(name: &str) -> bool {
    name.strip_prefix("env-")
        .is_some_and(|id| id.len() == 32 && id.bytes().all(|b| b.is_ascii_hexdigit()))
}

// The logical fingerprint survives relocation. Mutable selection and cleanup
// belong to a specific source directory, even for identical packages. Paths
// come from the Client's confined directory walk, never from manifest origin.
pub(super) fn standalone_key(path: &Path, name: &str) -> String {
    let mut hash = Sha256::new();
    hash.update(b"standalone\0");
    hash.update(name.as_bytes());
    hash.update(b"\0");
    hash.update(path.as_os_str().as_encoded_bytes());
    hex_digest(&hash.finalize())
}

impl PythonToolPackage {
    fn is_current_source(&self) -> bool {
        let Ok(current) = PackageDirectory::open(&self.root) else {
            return false;
        };
        let Ok(metadata) = rustix::fs::fstat(current.descriptor()) else {
            return false;
        };
        let Ok(pinned) = rustix::fs::fstat(&self.source.directory) else {
            return false;
        };
        (metadata.st_dev, metadata.st_ino) == (pinned.st_dev, pinned.st_ino)
            && current.verify().is_ok()
    }

    pub(super) fn bind_plugin(&mut self, authority: &str) {
        // Release paths change on upgrade. The installation authority persists.
        self.name = format!("plugin_{authority}_{}", self.name);
        self.store_key = hex_digest(&Sha256::digest(self.name.as_bytes()));
    }
}

fn snapshot(name: &str) -> bool {
    name.strip_prefix("sha256:")
        .is_some_and(|digest| digest.len() == 64 && digest.bytes().all(|b| b.is_ascii_hexdigit()))
}

fn current(root: &Path) -> Result<Option<Current>, PythonToolError> {
    let directory = PackageDirectory::open(root).map_err(io_error)?;
    let mut file = match directory.file(Path::new("current")) {
        Ok(file) => file.take(64 * 1024),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(io_error(e)),
    };
    let state: Current = serde_json::from_reader(&mut file).map_err(io_error)?;
    if !generation(&state.generation) || !snapshot(&state.snapshot) {
        return Err(io_error("invalid Python generation"));
    }
    Ok(Some(state))
}

const RETIRED: &str = ".retired";

#[derive(Debug)]
pub(super) struct GenerationLease {
    pub(super) file: File,
    pub(super) path: PathBuf,
}

impl Drop for GenerationLease {
    fn drop(&mut self) {
        // Release before checking retirement. Either the deleter observes an
        // idle generation, or the last holder sees its durable retirement mark.
        if self.file.unlock().is_err() || !self.path.join(RETIRED).is_file() {
            return;
        }
        let path = self.path.clone();
        let collect = move || {
            if let Err(error) = reclaim_retired(&path) {
                tracing::warn!(%error,"Python generation retirement deferred");
            }
        };
        if let Ok(runtime) = tokio::runtime::Handle::try_current() {
            drop(runtime.spawn_blocking(collect));
        } else {
            collect();
        }
    }
}

fn exclusive(path: &Path) -> Result<Option<(PackageDirectory, File)>, PythonToolError> {
    let directory = match PackageDirectory::open(path) {
        Ok(directory) => directory,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(io_error(e)),
    };
    let lease = File::from(directory.descriptor().try_clone().map_err(io_error)?);
    match lease.try_lock() {
        Ok(()) => (),
        Err(std::fs::TryLockError::WouldBlock) => return Ok(None),
        Err(e) => return Err(io_error(e)),
    }
    let mut started = false;
    directory
        .visit_names(|name| {
            started |= name.as_encoded_bytes().starts_with(b".launch-");
            Ok(())
        })
        .map_err(io_error)?;
    Ok((!started).then_some((directory, lease)))
}

fn reclaim_retired(path: &Path) -> Result<(), PythonToolError> {
    // A concurrent last lease release may already have removed this directory.
    let result = (|| {
        if let Some((directory, _lease)) = exclusive(path)? {
            directory.file(Path::new(RETIRED)).map_err(io_error)?;
            directory.verify().map_err(io_error)?;
            std::fs::remove_dir_all(path).map_err(io_error)?;
        }
        Ok(())
    })();
    if result.is_err() && matches!(path.try_exists(), Ok(false)) {
        return Ok(());
    }
    result
}

fn mark_retired(path: &Path) -> Result<(), PythonToolError> {
    let directory = PackageDirectory::open(path).map_err(io_error)?;
    match rustix::fs::openat(
        directory.descriptor(),
        RETIRED,
        rustix::fs::OFlags::WRONLY
            | rustix::fs::OFlags::CREATE
            | rustix::fs::OFlags::EXCL
            | rustix::fs::OFlags::CLOEXEC,
        rustix::fs::Mode::RUSR,
    ) {
        Ok(_) | Err(rustix::io::Errno::EXIST) => (),
        Err(e) => return Err(io_error(e)),
    }
    Ok(())
}

impl PackageStore {
    pub(super) async fn for_retirement(
        store: Option<&Path>,
        workspace: &Path,
        path: &Path,
        name: &str,
        signal: &ProcessSignal,
    ) -> Result<Option<Self>, PythonToolError> {
        let Some(store) = store else { return Ok(None) };
        // First publication and deletion must serialize even before the
        // first environment exists. Keep this lock directory across deletions.
        let root = private_store_path(store, workspace)?;
        std::fs::create_dir_all(root.join(PACKAGES_DIRECTORY)).map_err(io_error)?;
        Self::lock(&root, &standalone_key(path, name), signal)
            .await
            .map(Some)
    }

    // The package lock spans conditional source deletion and deselection. A
    // same-named replacement can publish only after retirement has finished.
    pub(super) fn retire(&self) -> Result<(), PythonToolError> {
        match std::fs::remove_file(self.root.join("current")) {
            Ok(()) => (),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => (),
            Err(e) => return Err(io_error(e)),
        }
        let mut result = Ok(());
        for path in entries(&self.root, generation, &ProcessSignal::new())? {
            if let Err(error) = mark_retired(&path).and_then(|()| reclaim_retired(&path))
                && !path
                    .symlink_metadata()
                    .is_err_and(|e| e.kind() == std::io::ErrorKind::NotFound)
            {
                result = Err(error);
            }
        }
        result
    }

    pub(super) async fn lock(
        store: &Path,
        key: &str,
        signal: &ProcessSignal,
    ) -> Result<Self, PythonToolError> {
        let root = store.join(PACKAGES_DIRECTORY).join(key);
        let parent = PackageDirectory::open(&store.join(PACKAGES_DIRECTORY)).map_err(io_error)?;
        match rustix::fs::mkdirat(
            parent.descriptor(),
            root.file_name().unwrap(),
            rustix::fs::Mode::RWXU,
        ) {
            Ok(()) | Err(rustix::io::Errno::EXIST) => (),
            Err(e) => return Err(io_error(e)),
        }
        Self::lock_existing(root, signal).await
    }

    async fn lock_existing(root: PathBuf, signal: &ProcessSignal) -> Result<Self, PythonToolError> {
        let directory = PackageDirectory::open(&root).map_err(io_error)?;
        let file = Self::lock_directory(&directory, File::try_lock, signal).await?;
        Ok(Self { root, _lock: file })
    }

    async fn lock_directory(
        directory: &PackageDirectory,
        acquire: fn(&File) -> Result<(), std::fs::TryLockError>,
        signal: &ProcessSignal,
    ) -> Result<DirectoryLock, PythonToolError> {
        let file = File::from(directory.descriptor().try_clone().map_err(io_error)?);
        loop {
            check_cancelled(signal).map_err(io_error)?;
            match acquire(&file) {
                Ok(()) => break,
                Err(std::fs::TryLockError::WouldBlock) => tokio::select! {
                    () = signal.cancelled() => return Err(io_error("Python package lock cancelled")),
                    () = tokio::time::sleep(std::time::Duration::from_millis(40)) => {}
                },
                Err(e) => return Err(io_error(e)),
            }
        }
        let lock = DirectoryLock(file);
        directory.verify().map_err(io_error)?;
        Ok(lock)
    }

    pub(super) async fn prepare(
        &self,
        inner: &PythonToolStoreInner,
        package: &PythonToolPackage,
        python: &str,
        uv: &str,
        signal: &ProcessSignal,
        rebuild: bool,
    ) -> Result<PreparedPythonPackage, PythonToolError> {
        let fingerprint = package_fingerprint(package, python, uv);
        if !rebuild
            && package.is_current_source()
            && let Some(mut active) = current(&self.root)?
            && active.fingerprint == fingerprint
        {
            let state = self.root.join(&active.generation);
            if let Some(prepared) = read_prepared_state(
                &state,
                package,
                &fingerprint,
                python,
                uv,
                &inner.python_binary,
                signal,
            )? {
                ensure_snapshot(&prepared.source_root, package, signal).await?;
                if active.snapshot != package.source_digest {
                    active.snapshot.clone_from(&package.source_digest);
                    self.select(package, &active, signal).await?;
                }
                return Ok(prepared);
            }
        }
        let mut id = [0; 16];
        getrandom::fill(&mut id).map_err(io_error)?;
        let generation = format!("env-{}", hex_digest(&id));
        let prepared = materialize_package(
            inner,
            package,
            &self.root.join(&generation),
            &fingerprint,
            python,
            uv,
            signal,
        )
        .await?;
        let active = Current {
            generation,
            snapshot: package.source_digest.clone(),
            fingerprint,
            python: python.into(),
            uv: uv.into(),
        };
        let selected = self.select(package, &active, signal).await;
        if !matches!(selected, Ok(true)) {
            // Only this admitted caller owns a generation that was never selected.
            mark_retired(&prepared.state_dir)?;
        }
        selected?;
        Ok(prepared)
    }

    async fn select(
        &self,
        package: &PythonToolPackage,
        active: &Current,
        signal: &ProcessSignal,
    ) -> Result<bool, PythonToolError> {
        if !package.is_current_source() {
            return Ok(false);
        }
        let mut file = tempfile::NamedTempFile::new_in(&self.root).map_err(io_error)?;
        serde_json::to_writer(&mut file, active).map_err(io_error)?;
        #[cfg(test)]
        if let Some(gate) = &package.before_select {
            gate.wait().await;
            gate.wait().await;
        }

        // Editor saves exchange source directories under the exclusive tools
        // lock. Only the identity recheck and atomic selection need its shared
        // counterpart. The uv build and snapshot copy already finished.
        let parent = package
            .root
            .parent()
            .ok_or_else(|| io_error("Missing Python collection"))?;
        let tools = match PackageDirectory::open(parent) {
            Ok(directory) => directory,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(false),
            Err(e) => return Err(io_error(e)),
        };
        let _collection = Self::lock_directory(&tools, File::try_lock_shared, signal).await?;
        if !package.is_current_source() {
            return Ok(false);
        }
        signal
            .with_active(|| file.persist(self.root.join("current")))
            .ok_or_else(|| io_error("Python publication cancelled"))?
            .map_err(io_error)?;
        Ok(true)
    }
}

async fn ensure_snapshot(
    path: &Path,
    package: &PythonToolPackage,
    signal: &ProcessSignal,
) -> Result<(), PythonToolError> {
    let parent = path.parent().expect("snapshot parent");
    let directory = PackageDirectory::open(parent).map_err(io_error)?;
    if path
        .symlink_metadata()
        .is_err_and(|e| e.kind() == std::io::ErrorKind::NotFound)
    {
        let staging = tempfile::tempdir_in(parent).map_err(io_error)?;
        stage_source(package, staging.path(), signal).await?;
        directory.verify().map_err(io_error)?;
        signal
            .with_active(|| {
                rustix::fs::renameat_with(
                    directory.descriptor(),
                    staging.path().file_name().unwrap(),
                    directory.descriptor(),
                    path.file_name().unwrap(),
                    rustix::fs::RenameFlags::NOREPLACE,
                )
            })
            .ok_or_else(|| io_error("Python snapshot cancelled"))?
            .map_err(io_error)?;
        return Ok(());
    }
    let path = path.to_owned();
    let digest = package.source_digest.clone();
    let signal = signal.clone();
    tokio::task::spawn_blocking(move || {
        let (files, _) = collect_files(&path, &signal)?;
        if source_digest(&path, &files, &signal)? != digest {
            return Err(io_error(
                "prepared Python snapshot does not match the captured package",
            ));
        }
        Ok(())
    })
    .await
    .map_err(io_error)?
}

fn entries(
    root: &Path,
    include: impl Fn(&str) -> bool,
    signal: &ProcessSignal,
) -> Result<Vec<PathBuf>, PythonToolError> {
    let mut paths = Vec::new();
    PackageDirectory::open(root)
        .map_err(io_error)?
        .visit_names(|name| {
            check_cancelled(signal)?;
            if name.to_str().is_some_and(&include) {
                paths.push(root.join(name));
            }
            Ok(())
        })
        .map_err(io_error)?;
    Ok(paths)
}

fn old_snapshots(
    path: &Path,
    active: &Current,
    signal: &ProcessSignal,
) -> Result<Vec<PathBuf>, PythonToolError> {
    entries(
        &path.join(SOURCE_DIRECTORY),
        |name| snapshot(name) && name != active.snapshot,
        signal,
    )
}

pub(super) struct EnvironmentQuery {
    root: PathBuf,
    name: String,
    requirements: Vec<String>,
    python: PathBuf,
    uv: PathBuf,
}

impl PythonToolStore {
    pub(super) fn query(&self, package: &PythonToolPackage) -> EnvironmentQuery {
        EnvironmentQuery {
            root: self
                .inner
                .root
                .join(PACKAGES_DIRECTORY)
                .join(&package.store_key),
            name: package.name.clone(),
            requirements: package.requirements.clone(),
            python: self.inner.python_binary.clone(),
            uv: self.inner.uv_binary.clone(),
        }
    }
}

impl EnvironmentQuery {
    // Called on the blocking pool. Metadata operations neither reserve a staging
    // domain nor capture sources. Reuse the declaration parser on the same open
    // file, checking its identity and contents before accepting the result.
    pub(super) fn open(
        path: &Path,
        name: String,
        store: &Path,
        workspace: &Path,
        signal: &ProcessSignal,
    ) -> Result<Self, PythonToolError> {
        const MAX_BYTES: u64 = 128 * 1024;
        let directory = PackageDirectory::open(path).map_err(io_error)?;
        let relative = Path::new(REQUIREMENTS_FILE);
        let file = directory.file(relative).map_err(io_error)?;
        let before = stamp(&file.metadata().map_err(io_error)?);
        let mut bytes = Vec::new();
        (&file)
            .take(MAX_BYTES + 1)
            .read_to_end(&mut bytes)
            .map_err(io_error)?;
        if bytes.len() as u64 > MAX_BYTES {
            return Err(io_error("requirements.txt exceeds 128 KiB"));
        }
        check_cancelled(signal).map_err(io_error)?;
        let mut parser = requirements::Parser::default();
        parser.push(&bytes, &file)?;
        let requirements = parser.finish(&file)?;
        if before
            != stamp(
                &directory
                    .file(relative)
                    .map_err(io_error)?
                    .metadata()
                    .map_err(io_error)?,
            )
        {
            return Err(io_error("Python requirements changed during inspection"));
        }
        let root = store_path(store, workspace, false)?;
        Ok(Self {
            root: root
                .join(PACKAGES_DIRECTORY)
                .join(standalone_key(path, &name)),
            name,
            requirements,
            python: resolve_executable("python3"),
            uv: resolve_executable("uv"),
        })
    }

    pub(super) async fn status(
        self,
        measure: bool,
        cancellation: &ProcessSignal,
    ) -> Result<EnvironmentStatus, PythonToolError> {
        let signal = cancellation.clone();
        tokio::task::spawn_blocking(move || {
            let root = self.root;
            let mut status = EnvironmentStatus {
                ready: false,
                obsolete: 0,
                bytes: measure.then_some(0),
                python: String::new(),
            };
            if !root.try_exists().map_err(io_error)? {
                return Ok(status);
            }
            let active = current(&root)?;
            if let Some(state) = &active {
                status.python = state
                    .python
                    .rsplit_once("(Python ")
                    .map_or_default(|(_, version)| version.trim_end_matches(')').to_owned());
                status.ready = state.fingerprint
                    == package_fingerprint_with(
                        &self.name,
                        &self.requirements,
                        &state.python,
                        &state.uv,
                        MANAGED_FASTMCP_VERSION,
                    )
                    && state
                        .python
                        .starts_with(&format!("{} (", self.python.display()))
                    && state.uv.starts_with(&format!("{} (", self.uv.display()))
                    && verify_environment(
                        &root.join(&state.generation),
                        &self.name,
                        &state.fingerprint,
                        &state.python,
                        &state.uv,
                        &self.python,
                        &signal,
                    )
                    .unwrap_or(false);
            }
            for path in entries(&root, generation, &signal)? {
                check_cancelled(&signal).map_err(io_error)?;
                status.obsolete += match &active {
                    Some(state) if path == root.join(&state.generation) => {
                        old_snapshots(&path, state, &signal)?.len() as u64
                    }
                    _ => 1,
                };
                if let Some(bytes) = &mut status.bytes {
                    *bytes = bytes.saturating_add(usage(&path, &signal)?);
                }
            }
            Ok(status)
        })
        .await
        .map_err(io_error)?
    }

    pub(super) async fn cleanup(
        &self,
        cancellation: &ProcessSignal,
    ) -> Result<u64, PythonToolError> {
        if !self.root.try_exists().map_err(io_error)? {
            return Ok(0);
        }
        let store = PackageStore::lock_existing(self.root.clone(), cancellation).await?;
        let signal = cancellation.clone();
        tokio::task::spawn_blocking(move || {
            let active = current(&store.root)?;
            let mut removed = 0;
            for path in entries(&store.root, generation, &signal)? {
                check_cancelled(&signal).map_err(io_error)?;
                let Some((directory, _lease)) = exclusive(&path)? else {
                    continue;
                };
                let targets = match &active {
                    Some(state) if path == store.root.join(&state.generation) => {
                        old_snapshots(&path, state, &signal)?
                    }
                    _ => vec![path],
                };
                for target in targets {
                    check_cancelled(&signal).map_err(io_error)?;
                    directory.verify().map_err(io_error)?;
                    PackageDirectory::open(&target)
                        .map_err(io_error)?
                        .verify()
                        .map_err(io_error)?;
                    std::fs::remove_dir_all(target).map_err(io_error)?;
                    removed += 1;
                }
            }
            Ok(removed)
        })
        .await
        .map_err(io_error)?
    }
}

fn usage(root: &Path, signal: &ProcessSignal) -> Result<u64, PythonToolError> {
    let mut bytes = 0u64;
    let mut pending = vec![root.to_owned()];
    while let Some(path) = pending.pop() {
        check_cancelled(signal).map_err(io_error)?;
        let directory = PackageDirectory::open(&path).map_err(io_error)?;
        directory
            .visit_names(|name| {
                check_cancelled(signal)?;
                let stat = rustix::fs::statat(
                    directory.descriptor(),
                    name,
                    rustix::fs::AtFlags::SYMLINK_NOFOLLOW,
                )?;
                match rustix::fs::FileType::from_raw_mode(stat.st_mode) {
                    rustix::fs::FileType::Directory => pending.push(path.join(name)),
                    rustix::fs::FileType::RegularFile => {
                        bytes = bytes.saturating_add(stat.st_size.cast_unsigned());
                    }
                    _ => (),
                }
                Ok(())
            })
            .map_err(io_error)?;
    }
    Ok(bytes)
}

// A shared directory lock covers prepared handles. Once a child can exist,
// keep a persistent marker too: Client death releases its locks even when a
// supervised process outlives it. Only confirmed settlement removes the marker.
impl PreparedPythonPackage {
    pub(crate) fn launch_marker(&self) -> Result<PathBuf, PythonToolError> {
        let (_, marker) = tempfile::Builder::new()
            .prefix(".launch-")
            .tempfile_in(&self.state_dir)
            .map_err(io_error)?
            .keep()
            .map_err(io_error)?;
        Ok(marker)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn collection_lock_ends_before_inherited_descriptors_close() {
        let workspace = tempfile::tempdir().unwrap();
        let writer = File::open(workspace.path()).unwrap();
        for acquire in [File::try_lock_shared, File::try_lock] {
            let tools = PackageDirectory::open(workspace.path()).unwrap();
            let guard = PackageStore::lock_directory(&tools, acquire, &ProcessSignal::new())
                .await
                .unwrap();
            let inherited = tools.descriptor().try_clone().unwrap();
            drop(tools);
            assert!(matches!(
                writer.try_lock(),
                Err(std::fs::TryLockError::WouldBlock)
            ));
            drop(guard);
            writer.try_lock().unwrap();
            writer.unlock().unwrap();
            drop(inherited);
        }
    }
}
