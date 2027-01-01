use super::{PluginDirectorySource, PluginInventory, evidence};
use crate::local_runtime::{
    configuration::{
        UserConfigManager,
        settings::{SettingsError, SourceTarget},
    },
    plugin_resources::{user_plugin_root, workspace_plugin_root},
    session_runtime_manager::LocalExecutionEndpoint,
    settings::SourceDirectory,
};
use rustix::fs::{Mode, OFlags, RenameFlags, mkdirat, openat, renameat_with};
use rustx_confined_fs::PackageDirectory;
use rustx_execution_protocol::{
    EntryKind,
    skills::{
        MAX_PACKAGE_ENTRIES, MAX_PLUGIN_DENIALS, MAX_SKILL_BYTES, PLUGIN_IMPORT_DENIALS,
        PackageCollection, Reply, Request, valid_package_path,
    },
};
use rustx_execution_server::{LocalConnection, WriteOutcomeUnknown};
use rustx_transcript::runtime::cancellation::CancellationSignal;
use sha2::{Digest, Sha256};
use std::{
    ffi::OsStr,
    fs::File,
    io::{self, Read, Write},
    path::{Path, PathBuf},
    sync::Arc,
    time::{Duration, Instant},
};
use {crate::plugins::MANIFEST_PATH, rustx_declarations::plugins::PluginBindingKey};

pub(crate) enum ImportSource {
    Server {
        path: PathBuf,
        grant: Option<CancellationSignal>,
        root: PackageDirectory,
    },
    Client {
        path: PathBuf,
        endpoint: Arc<LocalExecutionEndpoint>,
    },
}

impl ImportSource {
    pub(crate) fn open(
        source: PluginDirectorySource,
        endpoint: Option<Arc<LocalExecutionEndpoint>>,
        configuration: &UserConfigManager,
        environment: &crate::local_runtime::environment::Environment,
    ) -> Result<Self, SettingsError> {
        match source {
            PluginDirectorySource::Server { directory } => {
                if !rustx_execution_protocol::is_normalized_absolute_path(&directory) {
                    return Err(SettingsError::Invalid);
                }
                let standing = user_plugin_root(configuration.source_bindings());
                let grant = environment.retirement(&directory);
                if !(directory.starts_with(&standing) && directory != standing) && grant.is_none() {
                    return Err(import_source_denied());
                }
                let root = PackageDirectory::open(&directory).map_err(source_io)?;
                Ok(Self::Server {
                    path: directory,
                    grant,
                    root,
                })
            }
            PluginDirectorySource::Client {
                workspace,
                relative_directory,
                ..
            } => {
                let endpoint = endpoint
                    .filter(|endpoint| endpoint.workspace() == workspace)
                    .ok_or(SettingsError::ExecutionUnavailable)?;
                if !valid_package_path(&relative_directory) {
                    return Err(SettingsError::Invalid);
                }
                Ok(Self::Client {
                    path: workspace.join(relative_directory),
                    endpoint,
                })
            }
        }
    }

    pub(crate) fn server_path(&self) -> Option<&Path> {
        match self {
            Self::Server { path, .. } => Some(path),
            Self::Client { .. } => None,
        }
    }

    pub(crate) fn client_path(&self) -> Option<(&Path, &Arc<LocalExecutionEndpoint>)> {
        match self {
            Self::Client { path, endpoint } => Some((path, endpoint)),
            Self::Server { .. } => None,
        }
    }

    pub(crate) fn verify(&self) -> io::Result<()> {
        match self {
            Self::Server { root, grant, .. } => {
                if grant.as_ref().is_some_and(CancellationSignal::is_cancelled) {
                    return Err(io::ErrorKind::PermissionDenied.into());
                }
                root.verify()
            }
            Self::Client { endpoint, .. } => endpoint
                .control()
                .map(|_| ())
                .ok_or(io::ErrorKind::NotConnected.into()),
        }
    }

    pub(crate) fn manifest_digest(&self) -> Result<String, SettingsError> {
        self.verify().map_err(source_io)?;
        let bytes = match self {
            Self::Server { path, root, .. } => manifest_bytes(root, path).map_err(source_io)?,
            Self::Client { path, endpoint } => endpoint
                .read_workspace_source(path, deadline(), |connection, relative| {
                    let deadline = deadline();
                    let authority = connection.plugin_source_authority(deadline)?;
                    let (manifest_path, stamp) = connection
                        .resolve_plugin_import_entry_until(
                            relative,
                            Path::new(MANIFEST_PATH),
                            &authority,
                            deadline,
                        )?
                        .entry
                        .ok_or(io::ErrorKind::NotFound)?;
                    let manifest_path = relative.join(manifest_path);
                    let (bytes, current) = connection.read_bounded_file(
                        &manifest_path,
                        rustx_bounded_file::MAX_RESOURCE_BYTES,
                        deadline,
                        || Ok(()),
                    )?;
                    if stamp.stamp != current {
                        return Err(io::ErrorKind::AlreadyExists.into());
                    }
                    Ok(bytes)
                })
                .map_err(source_io)?,
        };
        crate::plugins::parse_manifest(&bytes, &mut Vec::new())
            .map_err(|_| SettingsError::Invalid)?;
        Ok(digest(&bytes))
    }
}

pub(crate) fn deadline() -> Instant {
    Instant::now() + Duration::from_secs(120)
}

pub(crate) fn digest(bytes: &[u8]) -> String {
    format!("{:x}", Sha256::digest(bytes))
}

pub(crate) fn root_revision(
    target: &SourceTarget,
    config: &UserConfigManager,
    endpoint: Option<&LocalExecutionEndpoint>,
) -> io::Result<String> {
    if let Some(endpoint) = endpoint {
        return endpoint.read_workspace_source(
            endpoint.workspace(),
            deadline(),
            |connection, _| connection.plugin_source_authority(deadline()),
        );
    }
    let path = target
        .workspace()
        .unwrap_or(&config.source_bindings().home_directory);
    Ok(evidence(&(
        path,
        PackageDirectory::open(path)?
            .entry_metadata(Path::new(""))?
            .identity,
    )))
}

pub(crate) fn installation_revision(
    path: &Path,
    endpoint: Option<&LocalExecutionEndpoint>,
) -> io::Result<String> {
    if let Some(endpoint) = endpoint {
        let deadline = deadline();
        return endpoint.read_workspace_source(path, deadline, |connection, relative| {
            Ok(connection
                .entry_metadata_until(relative, deadline)?
                .stamp
                .revision)
        });
    }
    let directory = PackageDirectory::open(path.parent().ok_or(io::ErrorKind::InvalidInput)?)?;
    Ok(directory
        .entry_metadata(Path::new(
            path.file_name().ok_or(io::ErrorKind::InvalidInput)?,
        ))?
        .revision)
}

pub(crate) fn check_directory(
    target: &SourceTarget,
    inventory: &PluginInventory,
    expected: &str,
) -> Result<(), SettingsError> {
    let current = inventory
        .directory_revision
        .as_deref()
        .ok_or(SettingsError::ExecutionUnavailable)?;
    if current == expected {
        Ok(())
    } else {
        Err(conflict(target, expected, current))
    }
}

pub(crate) fn conflict(target: &SourceTarget, expected: &str, actual: &str) -> SettingsError {
    SettingsError::Conflict {
        scope: target.scope(),
        expected: expected.into(),
        actual: actual.into(),
    }
}

fn import_source_denied() -> SettingsError {
    SettingsError::TransferRejected(
        crate::local_runtime::configuration::settings::TransferRejection::PluginImportSourceDenied,
    )
}

pub(crate) fn source_io(error: io::Error) -> SettingsError {
    if error
        .get_ref()
        .is_some_and(<dyn std::error::Error + Send + Sync>::is::<WriteOutcomeUnknown>)
    {
        return SettingsError::Committed;
    }
    match error.kind() {
        io::ErrorKind::NotConnected | io::ErrorKind::BrokenPipe | io::ErrorKind::TimedOut => {
            SettingsError::ExecutionUnavailable
        }
        io::ErrorKind::PermissionDenied
        | io::ErrorKind::InvalidData
        | io::ErrorKind::InvalidInput
        | io::ErrorKind::FileTooLarge
        | io::ErrorKind::NotFound => SettingsError::Invalid,
        _ => SettingsError::Io(error),
    }
}

pub(crate) fn collection(target: &SourceTarget, config: &UserConfigManager) -> PathBuf {
    target.workspace().map_or_else(
        || user_plugin_root(config.source_bindings()),
        workspace_plugin_root,
    )
}

fn manifest_bytes(root: &PackageDirectory, path: &Path) -> io::Result<Vec<u8>> {
    let relative = root
        .resolve_resource(path, Path::new(MANIFEST_PATH))?
        .entry
        .ok_or(io::ErrorKind::NotFound)?
        .relative_path;
    let mut bytes = Vec::new();
    root.file(&relative)?
        .take(rustx_bounded_file::MAX_RESOURCE_BYTES + 1)
        .read_to_end(&mut bytes)?;
    if bytes.len() as u64 > rustx_bounded_file::MAX_RESOURCE_BYTES {
        return Err(io::ErrorKind::FileTooLarge.into());
    }
    Ok(bytes)
}

pub(crate) struct LocalInstallation {
    owner: SourceDirectory,
    stage: tempfile::TempDir,
    private: PackageDirectory,
    path: PathBuf,
}

impl LocalInstallation {
    pub(crate) fn open(path: PathBuf) -> io::Result<Self> {
        let agents = path.parent().ok_or(io::ErrorKind::InvalidInput)?;
        let owner = SourceDirectory::create_directory(agents)?;
        let stage_root = owner.private_child(".rustx-plugin-install")?;
        let stage = tempfile::Builder::new()
            .prefix("transaction-")
            .tempdir_in(agents.join(".rustx-plugin-install"))?;
        if !stage_root.holds() {
            return Err(io::ErrorKind::PermissionDenied.into());
        }
        let private = PackageDirectory::open(stage.path())?;
        Ok(Self {
            owner,
            stage,
            private,
            path,
        })
    }

    pub(crate) fn import(
        &self,
        source: &ImportSource,
        binding: &PluginBindingKey,
        authorize: impl FnOnce() -> Result<(), SettingsError>,
    ) -> Result<Vec<PathBuf>, SettingsError> {
        let manifest = source.manifest_digest()?;
        mkdirat(
            self.private.descriptor(),
            "data",
            Mode::from_raw_mode(0o700),
        )
        .map_err(io::Error::from)
        .map_err(source_io)?;
        let destination = self.private.child(OsStr::new("data")).map_err(source_io)?;
        let mut budget = CopyBudget {
            remaining: MAX_SKILL_BYTES,
            entries: MAX_PACKAGE_ENTRIES,
            deadline: deadline(),
            denied: Vec::new(),
        };
        match source {
            ImportSource::Server { root, path, .. } => {
                budget.local(root, path, Path::new(""), &destination)
            }
            ImportSource::Client { path, endpoint } => {
                endpoint.read_workspace_source(path, budget.deadline, |connection, relative| {
                    let authority = connection.plugin_source_authority(budget.deadline)?;
                    budget.remote(
                        connection,
                        &authority,
                        relative,
                        Path::new(""),
                        &destination,
                    )
                })
            }
        }
        .map_err(source_io)?;
        if digest(
            &manifest_bytes(&destination, &self.stage.path().join("data")).map_err(source_io)?,
        ) != manifest
        {
            return Err(SettingsError::Invalid);
        }
        if !budget.denied.is_empty() {
            let mut report = create_file(&destination, OsStr::new(PLUGIN_IMPORT_DENIALS), false)
                .map_err(source_io)?;
            serde_json::to_writer(&mut report, &budget.denied)
                .map_err(io::Error::other)
                .map_err(source_io)?;
            report.sync_all().map_err(source_io)?;
            rustix::fs::fsync(destination.descriptor())
                .map_err(io::Error::from)
                .map_err(source_io)?;
        }
        let _lock = self.owner.lock(OsStr::new("plugins")).map_err(source_io)?;
        let collection_directory =
            SourceDirectory::create_directory(&self.path).map_err(source_io)?;
        authorize()?;
        let publish = || {
            source.verify()?;
            self.private.verify()?;
            destination.verify()?;
            let collection = PackageDirectory::open(&self.path)?;
            if !collection_directory.holds() {
                return Err(io::ErrorKind::PermissionDenied.into());
            }
            renameat_with(
                self.private.descriptor(),
                "data",
                collection.descriptor(),
                binding.as_str(),
                RenameFlags::NOREPLACE,
            )?;
            Ok(())
        };
        let result = match source {
            ImportSource::Server {
                grant: Some(grant), ..
            } => grant
                .with_active(publish)
                .ok_or_else(import_source_denied)?,
            _ => publish(),
        };
        result.map_err(source_io)?;
        collection_directory
            .confirm()
            .map_err(|_| SettingsError::Committed)?;
        Ok(budget.denied)
    }

    pub(crate) fn remove(
        &self,
        binding: &PluginBindingKey,
        expected: &str,
        authorize: impl FnOnce() -> Result<(), SettingsError>,
    ) -> Result<(), SettingsError> {
        let _lock = self.owner.lock(OsStr::new("plugins")).map_err(source_io)?;
        let collection_directory =
            SourceDirectory::create_directory(&self.path).map_err(source_io)?;
        authorize()?;
        let collection = PackageDirectory::open(&self.path).map_err(source_io)?;
        self.private.verify().map_err(source_io)?;
        let stamp = collection
            .entry_metadata(Path::new(binding.as_str()))
            .map_err(source_io)?;
        if stamp.revision != expected || !stamp.is_directory || !collection_directory.holds() {
            return Err(SettingsError::Invalid);
        }
        renameat_with(
            collection.descriptor(),
            binding.as_str(),
            self.private.descriptor(),
            "retired",
            RenameFlags::NOREPLACE,
        )
        .map_err(io::Error::from)
        .map_err(source_io)?;
        collection_directory
            .confirm()
            .map_err(|_| SettingsError::Committed)
    }
}

struct CopyBudget {
    remaining: u64,
    entries: usize,
    deadline: Instant,
    denied: Vec<PathBuf>,
}

impl CopyBudget {
    fn deny(&mut self, path: PathBuf) {
        if self.denied.len() < MAX_PLUGIN_DENIALS {
            self.denied.push(path);
        }
    }
    fn entry(&mut self, name: &Path) -> io::Result<()> {
        self.entries = self
            .entries
            .checked_sub(1)
            .ok_or(io::ErrorKind::FileTooLarge)?;
        if !valid_package_path(name) {
            return Err(io::ErrorKind::InvalidInput.into());
        }
        if Instant::now() >= self.deadline {
            return Err(io::ErrorKind::TimedOut.into());
        }
        Ok(())
    }

    fn bytes(&mut self, bytes: u64) -> io::Result<()> {
        self.remaining = self
            .remaining
            .checked_sub(bytes)
            .ok_or(io::ErrorKind::FileTooLarge)?;
        Ok(())
    }

    fn local(
        &mut self,
        root: &PackageDirectory,
        physical: &Path,
        relative: &Path,
        destination: &PackageDirectory,
    ) -> io::Result<()> {
        let resolve = |name: &Path| {
            root.resolve_resource(physical, name)?
                .entry
                .ok_or_else(|| io::Error::from(io::ErrorKind::InvalidData))
        };
        let directory = resolve(relative)?;
        let source = root.descend(&directory.relative_path)?;
        for name in source.names(self.entries)? {
            let path = relative.join(&name);
            if path == Path::new(PLUGIN_IMPORT_DENIALS) {
                continue;
            }
            self.entry(&path)?;
            let resolution = root.resolve_resource(physical, &path)?;
            let Some(observed) = resolution.entry else {
                if resolution.link_paths.is_empty() {
                    return Err(io::ErrorKind::AlreadyExists.into());
                }
                self.deny(path);
                continue;
            };
            if observed.metadata.is_directory {
                let child = create_directory(destination, name.as_os_str())?;
                self.local(root, physical, &path, &child)?;
            } else if observed.metadata.is_file {
                use std::os::unix::fs::PermissionsExt as _;
                let mut input = root.file(&observed.relative_path)?;
                let mut output = create_file(
                    destination,
                    name.as_os_str(),
                    input.metadata()?.permissions().mode() & 0o111 != 0,
                )?;
                self.bytes(observed.metadata.size)?;
                if rustx_confined_fs::FileMetadata::of(&input)? != observed.metadata {
                    return Err(io::ErrorKind::AlreadyExists.into());
                }
                let size = io::copy(
                    &mut (&mut input).take(observed.metadata.size + 1),
                    &mut output,
                )?;
                if size != observed.metadata.size
                    || rustx_confined_fs::FileMetadata::of(&input)? != observed.metadata
                {
                    return Err(io::ErrorKind::AlreadyExists.into());
                }
                output.sync_all()?;
            } else {
                return Err(io::ErrorKind::InvalidData.into());
            }
            let verified = resolve(&path)?;
            if verified.relative_path != observed.relative_path
                || verified.metadata != observed.metadata
            {
                return Err(io::ErrorKind::AlreadyExists.into());
            }
        }
        source.verify()?;
        let verified = resolve(relative)?;
        if verified.relative_path != directory.relative_path
            || verified.metadata != directory.metadata
        {
            return Err(io::ErrorKind::AlreadyExists.into());
        }
        rustix::fs::fsync(destination.descriptor())?;
        Ok(())
    }

    fn remote(
        &mut self,
        connection: &mut LocalConnection,
        authority: &str,
        root: &Path,
        relative: &Path,
        destination: &PackageDirectory,
    ) -> io::Result<()> {
        let directory = connection
            .resolve_plugin_import_entry_until(root, relative, authority, self.deadline)?
            .entry
            .ok_or(io::ErrorKind::InvalidData)?;
        if directory.1.kind != EntryKind::Directory {
            return Err(io::ErrorKind::InvalidData.into());
        }
        let observed_path = root.join(&directory.0);
        let mut listing = None;
        let mut offset = 0;
        loop {
            let page = connection.directory_page_until(
                &observed_path,
                offset,
                128,
                listing.as_deref(),
                self.deadline,
            )?;
            listing = Some(page.revision);
            for entry in page.entries {
                let child = relative.join(&entry.name);
                if child == Path::new(PLUGIN_IMPORT_DENIALS) {
                    continue;
                }
                self.entry(&child)?;
                let Some(resolved) = connection
                    .resolve_plugin_import_entry_until(root, &child, authority, self.deadline)?
                    .entry
                else {
                    if entry.metadata.kind != EntryKind::Symlink {
                        return Err(io::ErrorKind::AlreadyExists.into());
                    }
                    self.deny(child);
                    continue;
                };
                match resolved.1.kind {
                    EntryKind::Directory => {
                        let target = create_directory(destination, OsStr::new(&entry.name))?;
                        self.remote(connection, authority, root, &child, &target)?;
                    }
                    EntryKind::RegularFile => self.remote_file(
                        connection,
                        authority,
                        &root.join(resolved.0),
                        &resolved.1.stamp,
                        destination,
                        OsStr::new(&entry.name),
                    )?,
                    _ => return Err(io::ErrorKind::InvalidData.into()),
                }
            }
            let Some(next) = page.next_offset else {
                break;
            };
            offset = next;
        }
        if connection.entry_metadata_until(&observed_path, self.deadline)? != directory.1
            || connection.plugin_source_authority(self.deadline)? != authority
        {
            return Err(io::ErrorKind::AlreadyExists.into());
        }
        rustix::fs::fsync(destination.descriptor())?;
        Ok(())
    }

    fn remote_file(
        &mut self,
        connection: &mut LocalConnection,
        authority: &str,
        path: &Path,
        stamp: &rustx_execution_protocol::FileStamp,
        destination: &PackageDirectory,
        name: &OsStr,
    ) -> io::Result<()> {
        self.bytes(stamp.size.get())?;
        let request = Request::WorkspacePluginFileMode {
            path: path.to_path_buf(),
            workspace_authority: authority.into(),
            revision: stamp.revision.clone(),
        };
        let Reply::PluginFileMode { executable } = connection.package_transfer_until(
            PackageCollection::Plugin,
            &request,
            self.deadline,
        )?
        else {
            return Err(io::ErrorKind::InvalidData.into());
        };
        let mut output = create_file(destination, name, executable)?;
        let mut offset = 0;
        loop {
            let read = connection.read_range_admitted(
                path,
                offset,
                64 * 1024,
                Some(&stamp.revision),
                self.deadline,
                || Ok(()),
                || (),
            )?;
            if &read.metadata != stamp {
                return Err(io::ErrorKind::AlreadyExists.into());
            }
            output.write_all(&read.bytes)?;
            let Some(next) = read.next_offset else {
                break;
            };
            offset = next;
        }
        output.sync_all()
    }
}

fn create_file(parent: &PackageDirectory, name: &OsStr, executable: bool) -> io::Result<File> {
    let mode = Mode::from_raw_mode(if executable { 0o700 } else { 0o600 });
    Ok(File::from(openat(
        parent.descriptor(),
        name,
        OFlags::CREATE | OFlags::EXCL | OFlags::NOFOLLOW | OFlags::WRONLY | OFlags::CLOEXEC,
        mode,
    )?))
}

fn create_directory(parent: &PackageDirectory, name: &OsStr) -> io::Result<PackageDirectory> {
    mkdirat(parent.descriptor(), name, Mode::from_raw_mode(0o700))?;
    parent.child(name)
}
