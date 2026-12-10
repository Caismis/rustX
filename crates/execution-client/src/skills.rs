//! Fixed-root inquiries for global User Skills.

use std::fs::{File, Metadata};
use std::io::{self, Read};
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Condvar, Mutex};
use std::time::Instant;

use rustx_confined_fs::{NestedMounts, PackageDirectory};
#[cfg(test)]
use rustx_execution_protocol::is_normalized_absolute_path;
use rustx_execution_protocol::save::Sha256Hex;
use rustx_execution_protocol::skills::{
    COLLECTION_PROOF_DIRECTORY, COLLECTION_PROOF_MARKER, COLLECTION_PROOF_MARKER_CONTENT,
    COLLECTION_PROOF_PUBLICATION, EntryIdentity, MAX_DIGEST_BYTES, PackageIdentity, Probe, Reply,
    Request, valid_identity_packages, valid_package_path, valid_probe_name, valid_standalone_names,
};
use sha2::{Digest, Sha256};

pub(super) struct UserSkills {
    root: Option<PathBuf>,
    selected_collection: Option<PathBuf>,
    transfer: super::skill_transfer::Transfer,
    plugins: super::skill_transfer::Transfer,
    // Preserve failed terminal cleanup across authenticated recovery.
    closed: Option<bool>,
    #[cfg(test)]
    dispatch_hold: Option<(std::sync::mpsc::Sender<()>, std::sync::mpsc::Receiver<()>)>,
    #[cfg(test)]
    panic_after_reply: bool,
}

/// A data-lane lookup only shares committed leases with the transfer worker.
#[derive(Clone)]
pub(super) struct PluginAccess {
    root: Option<PathBuf>,
    leases: Arc<Mutex<super::skill_transfer::LeaseRegistry>>,
}

impl PluginAccess {
    pub(super) fn launch(
        &self,
        reference: &rustx_execution_protocol::skills::ClientPluginRef,
    ) -> io::Result<super::plugin_packages::LaunchBinding> {
        let root = self.root.as_deref().ok_or(io::ErrorKind::NotFound)?;
        let retained = super::skill_transfer::Transfer::plugin_root(&self.leases, root, reference)?;
        super::plugin_packages::launch_binding(root, reference, retained)
    }
}

/// A Skill cleanup keeps its physical owner across bounded waits and lane recovery.
#[derive(Default)]
pub(super) struct SkillCleanup {
    state: Mutex<CleanupState>,
    finished: Condvar,
}

#[derive(Default)]
enum CleanupState {
    #[default]
    Idle,
    Running,
    Finished(bool),
}

impl SkillCleanup {
    pub(super) fn close_by(
        self: &Arc<Self>,
        registry: Arc<Mutex<UserSkills>>,
        worker: &crate::skill_worker::Worker,
        cutoff: Instant,
    ) -> bool {
        self.start_by(registry, worker, cutoff) && self.wait_by(cutoff)
    }

    pub(super) fn reset_by(
        self: &Arc<Self>,
        registry: Arc<Mutex<UserSkills>>,
        worker: &crate::skill_worker::Worker,
        cutoff: Instant,
    ) -> bool {
        self.start_work_by(worker, cutoff, move || {
            registry
                .lock()
                .is_ok_and(|mut skills| skills.lane_lost().is_ok())
        }) && self.wait_by(cutoff)
    }

    pub(super) fn start_by(
        self: &Arc<Self>,
        registry: Arc<Mutex<UserSkills>>,
        worker: &crate::skill_worker::Worker,
        cutoff: Instant,
    ) -> bool {
        self.start_work_by(worker, cutoff, move || {
            registry.lock().is_ok_and(|mut skills| skills.close())
        })
    }

    /// Only the final session owner may abandon an unowned registry. A running
    /// worker keeps its Arc and completes the same physical cleanup after exit.
    pub(super) fn abandon_unowned(&self, registry: Arc<Mutex<UserSkills>>) {
        let state = self.state.lock().expect("User Skills cleanup");
        if matches!(*state, CleanupState::Running) {
            return;
        }
        if let Ok(registry) = Arc::try_unwrap(registry) {
            let mut skills = registry
                .into_inner()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            skills.transfer.abandon();
            skills.plugins.abandon();
        }
    }

    #[cfg(test)]
    fn run_by(
        self: &Arc<Self>,
        cutoff: Instant,
        cleanup: impl FnOnce() -> bool + Send + 'static,
    ) -> bool {
        self.start_work_by(&crate::skill_worker::Worker::default(), cutoff, cleanup)
            && self.wait_by(cutoff)
    }

    fn start_work_by(
        self: &Arc<Self>,
        worker: &crate::skill_worker::Worker,
        cutoff: Instant,
        cleanup: impl FnOnce() -> bool + Send + 'static,
    ) -> bool {
        let mut state = self.state.lock().expect("User Skills cleanup");
        if Instant::now() >= cutoff {
            return false;
        }
        if matches!(*state, CleanupState::Idle) {
            let completion = self.clone();
            if worker
                .submit(move || {
                    let settled = std::panic::catch_unwind(std::panic::AssertUnwindSafe(cleanup))
                        .unwrap_or(false);
                    *completion.state.lock().expect("User Skills cleanup") =
                        CleanupState::Finished(settled);
                    completion.finished.notify_all();
                })
                .is_err()
            {
                return false;
            }
            *state = CleanupState::Running;
        }
        true
    }

    fn wait_by(&self, cutoff: Instant) -> bool {
        let mut state = self.state.lock().expect("User Skills cleanup");
        loop {
            // Check after every wake, including a completion at the cutoff:
            // physical settlement never earns a receipt past this turn's budget.
            let now = Instant::now();
            if now >= cutoff {
                return false;
            }
            match *state {
                CleanupState::Finished(settled) => return settled,
                CleanupState::Running => {
                    (state, _) = self
                        .finished
                        .wait_timeout(state, cutoff.saturating_duration_since(now))
                        .expect("User Skills cleanup");
                }
                CleanupState::Idle => return false,
            }
        }
    }
}

impl UserSkills {
    #[cfg(test)]
    pub(super) fn panic_after_dispatch_for_test(&mut self) {
        self.panic_after_reply = true;
    }

    #[cfg(test)]
    pub(super) fn hold_dispatch_for_test(
        &mut self,
        entered: std::sync::mpsc::Sender<()>,
        release: std::sync::mpsc::Receiver<()>,
    ) {
        self.dispatch_hold = Some((entered, release));
    }

    pub(super) fn close(&mut self) -> bool {
        *self.closed.get_or_insert_with(|| {
            let skills = self.transfer.close();
            let plugins = self.plugins.close();
            skills.and(plugins).is_ok()
        })
    }

    pub(super) fn lane_lost(&mut self) -> io::Result<()> {
        let skills = self.transfer.lane_lost();
        let plugins = self.plugins.lane_lost();
        skills.and(plugins)
    }

    pub(super) fn plugin_access(&self) -> PluginAccess {
        PluginAccess {
            root: self.root.clone(),
            leases: self.plugins.plugin_leases(),
        }
    }

    pub(super) fn plugin_root(
        &self,
        reference: &rustx_execution_protocol::skills::ClientPluginRef,
    ) -> io::Result<(PackageDirectory, PathBuf, Arc<File>)> {
        super::skill_transfer::Transfer::plugin_root(
            &self.plugins.plugin_leases(),
            self.root.as_deref().ok_or(io::ErrorKind::NotFound)?,
            reference,
        )
    }

    pub(super) fn plugin_reply(
        &mut self,
        request: &Request,
        workspace: &Path,
        arbitration: &super::mutation::Arbitration,
    ) -> rustx_execution_protocol::ClientReply {
        use rustx_execution_protocol::ClientReply;
        let mut dispatch = || -> io::Result<Reply> {
            if self.closed.is_some() {
                return Err(io::ErrorKind::NotConnected.into());
            }
            let root = self.root.as_deref().ok_or(io::ErrorKind::NotFound)?;
            match request {
                Request::ReleaseLease { lease } => Ok(self.plugins.release_lease(*lease)),
                Request::BeginPluginInstallation {
                    workspace_authority,
                } => {
                    let workspace =
                        super::plugin_packages::workspace_root(workspace, workspace_authority)?;
                    arbitration.check_grant()?;
                    self.plugins
                        .begin_installation(&workspace, workspace_authority)
                }
                Request::CapturePluginImport {
                    relative_directory,
                    workspace_authority,
                } => {
                    if !rustx_execution_protocol::skills::valid_package_path(relative_directory) {
                        return Err(io::ErrorKind::InvalidInput.into());
                    }
                    let source =
                        super::plugin_packages::workspace_root(workspace, workspace_authority)?
                            .descend(relative_directory)?;
                    self.plugins.capture_workspace(
                        &source,
                        &workspace.join(relative_directory),
                        arbitration,
                    )
                }
                Request::PublishPluginInstallation {
                    binding,
                    workspace_authority,
                    manifest_digest,
                    denied_paths,
                } => {
                    super::plugin_packages::validate_binding(binding)?;
                    let workspace =
                        super::plugin_packages::workspace_root(workspace, workspace_authority)?;
                    self.plugins.publish_installation(
                        &workspace,
                        workspace_authority,
                        binding,
                        (manifest_digest, denied_paths),
                        arbitration,
                    )
                }
                Request::RemovePluginInstallation {
                    binding,
                    workspace_authority,
                    installation_revision,
                } => {
                    super::plugin_packages::validate_binding(binding)?;
                    let workspace =
                        super::plugin_packages::workspace_root(workspace, workspace_authority)?;
                    super::skill_transfer::Transfer::remove_installation(
                        &workspace,
                        binding,
                        installation_revision,
                        arbitration,
                    )
                }
                Request::WorkspacePluginFileMode {
                    path,
                    workspace_authority,
                    revision,
                } => super::plugin_packages::workspace_file_mode(
                    workspace,
                    workspace_authority,
                    path,
                    revision,
                ),
                Request::CaptureWorkspace {
                    installation,
                    workspace_authority,
                } => {
                    let (source, path) = super::plugin_packages::workspace_package(
                        workspace,
                        installation,
                        workspace_authority,
                    )?;
                    self.plugins.capture_workspace(&source, &path, arbitration)
                }
                _ => self.plugins.dispatch(
                    root,
                    &root.join(rustx_execution_protocol::skills::PLUGIN_CACHE),
                    request,
                    arbitration,
                ),
            }
        };
        dispatch().map_or_else(
            |error| super::plugin_packages::error_reply(&error),
            ClientReply::PluginPackages,
        )
    }

    pub(super) fn reply(
        &mut self,
        request: &Request,
        arbitration: &super::mutation::Arbitration,
    ) -> rustx_execution_protocol::ClientReply {
        #[cfg(test)]
        if let Some((entered, release)) = self.dispatch_hold.take() {
            let _ = entered.send(());
            let _ = release.recv();
        }
        let reply = match self.dispatch(request, arbitration) {
            Ok(reply) => rustx_execution_protocol::ClientReply::UserSkills(reply),
            Err(error) => rustx_execution_protocol::ClientReply::Error {
                kind: if error.kind() == io::ErrorKind::FileTooLarge {
                    rustx_execution_protocol::ReadError::SkillTooLarge
                } else {
                    super::read_error(&error)
                },
            },
        };
        #[cfg(test)]
        assert!(
            !self.panic_after_reply,
            "injected panic after physical Skill dispatch"
        );
        reply
    }
    pub(super) fn from_environment() -> Self {
        Self::from_root(crate::client_user_root())
    }

    #[cfg(test)]
    pub(super) fn from_home(home: Option<PathBuf>) -> Self {
        Self::from_root(
            home.filter(|home| is_normalized_absolute_path(home))
                .and_then(|home| crate::resolve_user_root(&home).ok()),
        )
    }

    fn from_root(root: Option<PathBuf>) -> Self {
        Self {
            root,
            selected_collection: None,
            transfer: super::skill_transfer::Transfer::default(),
            plugins: super::skill_transfer::Transfer::for_plugins(),
            closed: None,
            #[cfg(test)]
            dispatch_hold: None,
            #[cfg(test)]
            panic_after_reply: false,
        }
    }

    pub(super) fn dispatch(
        &mut self,
        request: &Request,
        arbitration: &super::mutation::Arbitration,
    ) -> io::Result<Reply> {
        if self.closed.is_some() {
            return Err(io::ErrorKind::NotConnected.into());
        }
        match request {
            Request::ReleaseLease { lease } => Ok(self.transfer.release_lease(*lease)),
            Request::Root { .. } | Request::RootIdentity => {
                self.inquire_checked(request, Some(arbitration))
            }
            Request::Collection { .. } => {
                let reply = self.inquire_checked(request, Some(arbitration))?;
                let Reply::Collection { path, .. } = &reply else {
                    return Err(io::ErrorKind::InvalidData.into());
                };
                if self
                    .selected_collection
                    .as_ref()
                    .is_some_and(|selected| selected != path)
                {
                    return Err(io::Error::new(
                        io::ErrorKind::InvalidData,
                        "Client Skill collection changed",
                    ));
                }
                self.selected_collection = Some(path.clone());
                Ok(reply)
            }
            Request::Packages { .. } | Request::Standalone { .. } | Request::Digest { .. } => {
                self.check_selected_collection()?;
                self.inquire_checked(request, Some(arbitration))
            }
            _ => {
                arbitration.check_grant()?;
                let root = self.root.as_ref().ok_or_else(|| {
                    io::Error::new(
                        io::ErrorKind::PermissionDenied,
                        "Client home is unavailable",
                    )
                })?;
                let cleanup = matches!(request, Request::AbortPackage | Request::EndSync { .. });
                let collection = match (&self.selected_collection, cleanup) {
                    (Some(selected), true) => selected.clone(),
                    _ => Self::collection_path(root)?,
                };
                if !cleanup
                    && self
                        .selected_collection
                        .as_ref()
                        .is_some_and(|selected| selected != &collection)
                {
                    return Err(io::Error::new(
                        io::ErrorKind::InvalidData,
                        "Client Skill collection changed",
                    ));
                }
                let selected = self.selected_collection.get_or_insert(collection);
                self.transfer.dispatch(root, selected, request, arbitration)
            }
        }
    }

    fn check_selected_collection(&self) -> io::Result<()> {
        if let (Some(root), Some(selected)) = (&self.root, &self.selected_collection)
            && &Self::collection_path(root)? != selected
        {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "Client Skill collection changed",
            ));
        }
        Ok(())
    }

    #[cfg(test)]
    fn inquire(&self, request: &Request) -> io::Result<Reply> {
        self.inquire_checked(request, None)
    }

    #[allow(clippy::too_many_lines, reason = "one fixed-root inquiry dispatcher")]
    fn inquire_checked(
        &self,
        request: &Request,
        arbitration: Option<&super::mutation::Arbitration>,
    ) -> io::Result<Reply> {
        let root = self.root.as_ref().ok_or_else(|| {
            io::Error::new(
                io::ErrorKind::PermissionDenied,
                "Client home is unavailable",
            )
        })?;
        match request {
            Request::Root { probe } => {
                let probe = match probe {
                    Some(name) if valid_probe_name(name) => Self::probe(root, name, arbitration)?,
                    Some(_) => return Err(io::ErrorKind::InvalidInput.into()),
                    None => None,
                };
                Ok(Reply::Root {
                    path: root.clone(),
                    probe,
                })
            }
            Request::RootIdentity => {
                let identity = match PackageDirectory::open(root) {
                    Ok(directory) => Some(Self::directory_identity(&directory)?),
                    Err(error)
                        if matches!(
                            error.kind(),
                            io::ErrorKind::NotFound
                                | io::ErrorKind::NotADirectory
                                | io::ErrorKind::PermissionDenied
                        ) =>
                    {
                        None
                    }
                    Err(error) => return Err(error),
                };
                Ok(Reply::RootIdentity {
                    path: root.clone(),
                    identity,
                })
            }
            Request::Collection { probe } => {
                let collection = Self::collection_path(root)?;
                let directory = match PackageDirectory::open(&collection) {
                    Ok(directory) => Some(directory),
                    Err(error)
                        if matches!(
                            error.kind(),
                            io::ErrorKind::NotFound | io::ErrorKind::NotADirectory
                        ) =>
                    {
                        None
                    }
                    Err(error) => return Err(error),
                };
                let identity = directory
                    .as_ref()
                    .map(Self::directory_identity)
                    .transpose()?;
                let probe = match probe {
                    Some(name) if valid_probe_name(name) => {
                        if let Some(directory) = &directory {
                            Self::collection_probe(directory, name, arbitration)?
                        } else {
                            None
                        }
                    }
                    Some(_) => return Err(io::ErrorKind::InvalidInput.into()),
                    None => None,
                };
                if let Some(directory) = &directory {
                    directory.verify()?;
                }
                if Self::collection_path(root)? != collection {
                    return Err(io::ErrorKind::InvalidData.into());
                }
                Ok(Reply::Collection {
                    path: collection,
                    identity,
                    probe,
                })
            }
            Request::Packages { packages } => {
                if !valid_identity_packages(packages) {
                    return Err(io::ErrorKind::InvalidInput.into());
                }
                let collection = Self::collection_path(root)?;
                if self
                    .selected_collection
                    .as_ref()
                    .is_some_and(|selected| selected != &collection)
                {
                    return Err(io::ErrorKind::InvalidData.into());
                }
                let directory = match PackageDirectory::open(&collection) {
                    Ok(directory) => directory,
                    Err(error)
                        if matches!(
                            error.kind(),
                            io::ErrorKind::NotFound
                                | io::ErrorKind::PermissionDenied
                                | io::ErrorKind::NotADirectory
                        ) =>
                    {
                        return Ok(Reply::Packages {
                            packages: vec![None; packages.len()],
                        });
                    }
                    Err(error) => return Err(error),
                };
                let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
                let mounts = NestedMounts::inspect(&collection);
                let mut identities = Vec::with_capacity(packages.len());
                for package in packages {
                    if let Some(arbitration) = arbitration {
                        arbitration.check_grant()?;
                    }
                    if std::time::Instant::now() >= deadline {
                        return Err(io::ErrorKind::TimedOut.into());
                    }
                    let identity = if mounts
                        .as_ref()
                        .is_some_and(|mounts| mounts.has_no_mount_below(&collection.join(package)))
                    {
                        Self::package_identity(&directory, package)?
                    } else {
                        None
                    };
                    identities.push(identity);
                }
                let mounts = NestedMounts::inspect(&collection);
                for (package, identity) in packages.iter().zip(&mut identities) {
                    if !mounts
                        .as_ref()
                        .is_some_and(|mounts| mounts.has_no_mount_below(&collection.join(package)))
                    {
                        *identity = None;
                    }
                }
                directory.verify()?;
                if Self::collection_path(root)? != collection
                    || self
                        .selected_collection
                        .as_ref()
                        .is_some_and(|selected| selected != &collection)
                {
                    return Err(io::ErrorKind::InvalidData.into());
                }
                Ok(Reply::Packages {
                    packages: identities,
                })
            }
            Request::Standalone { names } => {
                if !valid_standalone_names(names) {
                    return Err(io::ErrorKind::InvalidInput.into());
                }
                let collection = Self::collection_path(root)?;
                if self
                    .selected_collection
                    .as_ref()
                    .is_some_and(|selected| selected != &collection)
                {
                    return Err(io::ErrorKind::InvalidData.into());
                }
                let directory = match PackageDirectory::open(&collection) {
                    Ok(directory) => directory,
                    Err(error)
                        if matches!(
                            error.kind(),
                            io::ErrorKind::NotFound
                                | io::ErrorKind::NotADirectory
                                | io::ErrorKind::PermissionDenied
                        ) =>
                    {
                        return Ok(Reply::Standalone {
                            identities: vec![None; names.len()],
                        });
                    }
                    Err(error) => return Err(error),
                };
                let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
                let mut identities = Vec::with_capacity(names.len());
                for name in names {
                    if let Some(arbitration) = arbitration {
                        arbitration.check_grant()?;
                    }
                    if std::time::Instant::now() >= deadline {
                        return Err(io::ErrorKind::TimedOut.into());
                    }
                    identities.push(Self::standalone_identity(&directory, name)?);
                }
                directory.verify()?;
                if Self::collection_path(root)? != collection
                    || self
                        .selected_collection
                        .as_ref()
                        .is_some_and(|selected| selected != &collection)
                {
                    return Err(io::ErrorKind::InvalidData.into());
                }
                Ok(Reply::Standalone { identities })
            }
            Request::Digest { package } => {
                if !valid_package_path(package) {
                    return Err(io::ErrorKind::InvalidInput.into());
                }
                let collection = Self::collection_path(root)?;
                if self
                    .selected_collection
                    .as_ref()
                    .is_some_and(|selected| selected != &collection)
                {
                    return Err(io::ErrorKind::InvalidData.into());
                }
                let directory = match PackageDirectory::open(&collection) {
                    Ok(directory) => directory,
                    Err(error)
                        if matches!(
                            error.kind(),
                            io::ErrorKind::NotFound | io::ErrorKind::NotADirectory
                        ) =>
                    {
                        return Ok(Reply::Digest { digest: None });
                    }
                    Err(error) => return Err(error),
                };
                let path = package.join("SKILL.md");
                let digest = match directory.file(&path).and_then(|file| {
                    let opened = rustx_confined_fs::FileMetadata::of(&file)?;
                    let hash = bounded_digest(file, MAX_DIGEST_BYTES, arbitration)?;
                    let named = directory.entry_metadata(&path)?;
                    Ok(hash.filter(|_| named == opened).map(|(_, digest)| digest))
                }) {
                    Ok(digest) => digest,
                    Err(error) if error.kind() == io::ErrorKind::NotFound => None,
                    Err(error) => return Err(error),
                };
                directory.verify()?;
                if Self::collection_path(root)? != collection
                    || self
                        .selected_collection
                        .as_ref()
                        .is_some_and(|selected| selected != &collection)
                {
                    return Err(io::ErrorKind::InvalidData.into());
                }
                Ok(Reply::Digest { digest })
            }
            _ => Err(io::ErrorKind::InvalidInput.into()),
        }
    }

    /// Resolve only the Client-selected collection and its existing local
    /// ancestors. Missing suffixes are returned without creating anything.
    pub(super) fn collection_path(root: &Path) -> io::Result<PathBuf> {
        let requested = root.join(".agents/skills");
        let mut ancestor = requested.as_path();
        let mut missing = Vec::new();
        loop {
            match ancestor.canonicalize() {
                Ok(mut physical) => {
                    if std::fs::metadata(&physical)?.is_dir() {
                        PackageDirectory::open(&physical)?.verify()?;
                    }
                    for component in missing.iter().rev() {
                        physical.push(component);
                    }
                    return Ok(physical);
                }
                Err(error)
                    if matches!(
                        error.kind(),
                        io::ErrorKind::NotFound | io::ErrorKind::NotADirectory
                    ) =>
                {
                    match std::fs::symlink_metadata(ancestor) {
                        Ok(_) => return Err(io::ErrorKind::NotFound.into()),
                        Err(missing_error)
                            if matches!(
                                missing_error.kind(),
                                io::ErrorKind::NotFound | io::ErrorKind::NotADirectory
                            ) => {}
                        Err(other) => return Err(other),
                    }
                    missing.push(
                        ancestor
                            .file_name()
                            .ok_or(io::ErrorKind::InvalidInput)?
                            .to_owned(),
                    );
                    ancestor = ancestor.parent().ok_or(io::ErrorKind::InvalidInput)?;
                }
                Err(error) => return Err(error),
            }
        }
    }

    fn package_identity(
        root: &PackageDirectory,
        relative: &Path,
    ) -> io::Result<Option<PackageIdentity>> {
        let package = match root.descend(relative) {
            Ok(package) => package,
            Err(error)
                if matches!(
                    error.kind(),
                    io::ErrorKind::NotFound
                        | io::ErrorKind::NotADirectory
                        | io::ErrorKind::PermissionDenied
                ) || error.raw_os_error() == Some(libc::ELOOP) =>
            {
                return Ok(None);
            }
            Err(error) => return Err(error),
        };
        let named = match package.entry_metadata(Path::new("SKILL.md")) {
            Ok(metadata) if metadata.is_file => metadata,
            Ok(_) => return Ok(None),
            Err(error)
                if matches!(
                    error.kind(),
                    io::ErrorKind::NotFound
                        | io::ErrorKind::NotADirectory
                        | io::ErrorKind::PermissionDenied
                ) =>
            {
                return Ok(None);
            }
            Err(error) => return Err(error),
        };
        let marker = match package.file(Path::new("SKILL.md")) {
            Ok(marker) => marker,
            Err(error)
                if matches!(
                    error.kind(),
                    io::ErrorKind::NotFound
                        | io::ErrorKind::NotADirectory
                        | io::ErrorKind::PermissionDenied
                ) || error.raw_os_error() == Some(libc::ELOOP) =>
            {
                return Ok(None);
            }
            Err(error) => return Err(error),
        };
        let opened = rustx_confined_fs::FileMetadata::of(&marker)?;
        if named != opened || package.entry_metadata(Path::new("SKILL.md"))? != opened {
            return Ok(None);
        }
        let directory = Self::directory_identity(&package)?;
        let marker = marker.metadata()?;
        package.verify()?;
        Ok(Some(PackageIdentity {
            directory,
            marker: EntryIdentity {
                device: rustx_execution_protocol::DecimalU64::new(marker.dev()),
                inode: rustx_execution_protocol::DecimalU64::new(marker.ino()),
            },
        }))
    }

    fn standalone_identity(
        root: &PackageDirectory,
        name: &str,
    ) -> io::Result<Option<EntryIdentity>> {
        let path = Path::new(name);
        let named = match root.entry_metadata(path) {
            Ok(metadata) if metadata.is_file => metadata,
            Ok(_) => return Ok(None),
            Err(error)
                if matches!(
                    error.kind(),
                    io::ErrorKind::NotFound
                        | io::ErrorKind::NotADirectory
                        | io::ErrorKind::PermissionDenied
                ) =>
            {
                return Ok(None);
            }
            Err(error) => return Err(error),
        };
        let file = match root.file(path) {
            Ok(file) => file,
            Err(error)
                if matches!(
                    error.kind(),
                    io::ErrorKind::NotFound
                        | io::ErrorKind::NotADirectory
                        | io::ErrorKind::PermissionDenied
                ) || error.raw_os_error() == Some(libc::ELOOP) =>
            {
                return Ok(None);
            }
            Err(error) => return Err(error),
        };
        if rustx_confined_fs::FileMetadata::of(&file)? != named
            || root.entry_metadata(path)? != named
        {
            return Ok(None);
        }
        let metadata = file.metadata()?;
        root.verify()?;
        Ok(Some(EntryIdentity {
            device: rustx_execution_protocol::DecimalU64::new(metadata.dev()),
            inode: rustx_execution_protocol::DecimalU64::new(metadata.ino()),
        }))
    }

    fn directory_identity(directory: &PackageDirectory) -> io::Result<EntryIdentity> {
        directory.verify()?;
        let metadata = File::from(directory.descriptor().try_clone()?).metadata()?;
        Ok(EntryIdentity {
            device: rustx_execution_protocol::DecimalU64::new(metadata.dev()),
            inode: rustx_execution_protocol::DecimalU64::new(metadata.ino()),
        })
    }

    fn probe(
        root: &Path,
        name: &str,
        arbitration: Option<&super::mutation::Arbitration>,
    ) -> io::Result<Option<Probe>> {
        let directory = match PackageDirectory::open(root) {
            Ok(directory) => directory,
            Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(None),
            Err(error) => return Err(error),
        };
        Self::probe_opened(&directory, name, arbitration)
    }

    fn collection_probe(
        collection: &PackageDirectory,
        name: &str,
        arbitration: Option<&super::mutation::Arbitration>,
    ) -> io::Result<Option<Probe>> {
        let publication_path = Path::new(COLLECTION_PROOF_PUBLICATION);
        let named = match collection.entry_metadata(publication_path) {
            Ok(metadata) if metadata.is_file && metadata.size == 0 => metadata,
            _ => return Ok(None),
        };
        let Ok(publication) = collection.file(publication_path) else {
            return Ok(None);
        };
        let opened = rustx_confined_fs::FileMetadata::of(&publication)?;
        if opened != named || publication.metadata()?.mode() & 0o077 != 0 {
            return Ok(None);
        }
        let directory = match collection.child(std::ffi::OsStr::new(COLLECTION_PROOF_DIRECTORY)) {
            Ok(directory) => directory,
            Err(error)
                if matches!(
                    error.kind(),
                    io::ErrorKind::NotFound
                        | io::ErrorKind::NotADirectory
                        | io::ErrorKind::PermissionDenied
                ) || error.raw_os_error() == Some(libc::ELOOP) =>
            {
                return Ok(None);
            }
            Err(error) => return Err(error),
        };
        let mut marker = match directory.file(Path::new(COLLECTION_PROOF_MARKER)) {
            Ok(file) => file,
            Err(error)
                if matches!(
                    error.kind(),
                    io::ErrorKind::NotFound
                        | io::ErrorKind::NotADirectory
                        | io::ErrorKind::PermissionDenied
                ) || error.raw_os_error() == Some(libc::ELOOP) =>
            {
                return Ok(None);
            }
            Err(error) => return Err(error),
        };
        let marker_opened = rustx_confined_fs::FileMetadata::of(&marker)?;
        let mut content = Vec::new();
        Read::by_ref(&mut marker)
            .take(128)
            .read_to_end(&mut content)?;
        if content != COLLECTION_PROOF_MARKER_CONTENT
            || rustx_confined_fs::FileMetadata::of(&marker)? != marker_opened
            || directory.entry_metadata(Path::new(COLLECTION_PROOF_MARKER))? != marker_opened
        {
            return Ok(None);
        }
        let probe = Self::probe_opened(&directory, name, arbitration)?;
        if rustx_confined_fs::FileMetadata::of(&publication)? != opened
            || collection.entry_metadata(publication_path).ok().as_ref() != Some(&opened)
        {
            return Ok(None);
        }
        Ok(probe)
    }

    fn probe_opened(
        directory: &PackageDirectory,
        name: &str,
        arbitration: Option<&super::mutation::Arbitration>,
    ) -> io::Result<Option<Probe>> {
        let file = match directory.file(Path::new(name)) {
            Ok(file) => file,
            Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(None),
            Err(error) => return Err(error),
        };
        let opened = rustx_confined_fs::FileMetadata::of(&file)?;
        let digest = bounded_digest(file, 64, arbitration)?;
        if directory.entry_metadata(Path::new(name))? != opened {
            return Ok(None);
        }
        Ok(digest.map(|(metadata, digest)| Probe {
            device: rustx_execution_protocol::DecimalU64::new(metadata.dev()),
            inode: rustx_execution_protocol::DecimalU64::new(metadata.ino()),
            digest,
        }))
    }
}

/// Hashes a single open regular file and refuses a changing observation.
/// `None` means over budget, never a digest of a prefix.
fn bounded_digest(
    mut file: File,
    limit: u64,
    arbitration: Option<&super::mutation::Arbitration>,
) -> io::Result<Option<(Metadata, Sha256Hex)>> {
    let before = file.metadata()?;
    if !before.is_file() {
        return Err(io::ErrorKind::PermissionDenied.into());
    }
    if before.len() > limit {
        return Ok(None);
    }
    let mut hash = Sha256::new();
    let mut count = 0u64;
    let mut buffer = [0u8; 16 * 1024];
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(25);
    loop {
        if let Some(arbitration) = arbitration {
            arbitration.check_grant()?;
        }
        if std::time::Instant::now() >= deadline {
            return Err(io::ErrorKind::TimedOut.into());
        }
        let read = file.read(&mut buffer)?;
        if read == 0 {
            break;
        }
        count += u64::try_from(read).expect("bounded read");
        if count > limit {
            return Ok(None);
        }
        hash.update(&buffer[..read]);
    }
    let after = file.metadata()?;
    let stamp = |m: &Metadata| {
        (
            m.dev(),
            m.ino(),
            m.len(),
            m.mtime(),
            m.mtime_nsec(),
            m.ctime(),
            m.ctime_nsec(),
        )
    };
    if stamp(&before) != stamp(&after) || count != after.len() {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "skill instruction changed during inquiry",
        ));
    }
    Ok(Some((
        after,
        Sha256Hex::from_digest(hash.finalize().into()),
    )))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;
    use std::time::Duration;

    #[test]
    fn plug641_mcp_launch_checks_leases_while_transfer_is_locked() {
        let home = tempfile::tempdir().unwrap();
        let registry = Mutex::new(UserSkills::from_home(Some(home.path().to_path_buf())));
        let transfer = registry.lock().unwrap();
        let access = transfer.plugin_access();
        let reference = rustx_execution_protocol::skills::ClientPluginRef {
            authority: "a".repeat(64),
            cache_key: "b".repeat(64),
            lease: "00000000-0000-4000-8000-000000000001".parse().unwrap(),
        };
        assert_eq!(
            access.launch(&reference).err().unwrap().kind(),
            io::ErrorKind::PermissionDenied
        );
        drop(transfer);
    }

    #[test]
    fn terminal_cleanup_does_not_start_after_an_expired_cutoff() {
        let cleanup = Arc::new(SkillCleanup::default());
        let started = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let observed = started.clone();
        assert!(!cleanup.run_by(Instant::now(), move || {
            observed.store(true, std::sync::atomic::Ordering::Release);
            true
        }));
        assert!(!started.load(std::sync::atomic::Ordering::Acquire));
        assert!(matches!(*cleanup.state.lock().unwrap(), CleanupState::Idle));
    }

    #[test]
    fn terminal_cleanup_keeps_one_pending_worker_across_turn_timeouts() {
        let cleanup = Arc::new(SkillCleanup::default());
        let (entered, started) = std::sync::mpsc::channel();
        let (release, held) = std::sync::mpsc::channel();
        let (reply, received) = std::sync::mpsc::channel();
        let first_turn = cleanup.clone();
        let caller = std::thread::spawn(move || {
            reply
                .send(
                    first_turn.run_by(Instant::now() + Duration::from_millis(25), move || {
                        entered.send(()).unwrap();
                        held.recv().unwrap();
                        true
                    }),
                )
                .unwrap();
        });
        started.recv_timeout(Duration::from_secs(5)).unwrap();
        let outcome = received.recv_timeout(Duration::from_secs(1));
        if outcome.is_err() {
            // Release a broken synchronous implementation before failing.
            release.send(()).unwrap();
            caller.join().unwrap();
            panic!("control did not return while cleanup remained pending");
        }
        assert!(!outcome.unwrap());
        caller.join().unwrap();
        assert!(!cleanup.run_by(Instant::now() + Duration::from_millis(25), || true));
        assert!(matches!(
            *cleanup.state.lock().unwrap(),
            CleanupState::Running
        ));
        release.send(()).unwrap();
        assert!(cleanup.run_by(Instant::now() + Duration::from_secs(5), || false));
        assert!(!cleanup.run_by(Instant::now(), || true));
    }

    #[test]
    fn terminal_cleanup_preserves_physical_failure_across_turns() {
        let cleanup = Arc::new(SkillCleanup::default());
        assert!(!cleanup.run_by(Instant::now() + Duration::from_secs(5), || false));
        assert!(!cleanup.run_by(Instant::now() + Duration::from_secs(5), || true));
    }

    #[derive(Clone, Copy)]
    enum SessionCleanupCase {
        TerminalPending,
        TerminalUnstarted,
        LossPending,
        LossRecovered,
        LossExpired,
    }

    #[allow(clippy::too_many_lines)] // Exercise the real session and physical cleanup owner together.
    fn session_exit_with_cleanup(scenario: SessionCleanupCase) {
        use rustx_execution_protocol::transport::{read_record, write_record};
        use rustx_execution_protocol::{
            ClientInstanceId, ControlPoll, ControlReply, ControlTurn, EnvironmentId, Generation,
            PROTOCOL_VERSION, PairingNonce,
        };
        use rustx_execution_transport::RecordChannel;
        use std::os::unix::net::UnixStream;
        use std::sync::atomic::{AtomicUsize, Ordering};

        fn mock_pair(
            admission: crate::MachineAdmission,
        ) -> (crate::Pair, std::thread::JoinHandle<()>) {
            let (data, server_data) = UnixStream::pair().unwrap();
            let (control, mut server_control) = UnixStream::pair().unwrap();
            server_control
                .set_read_timeout(Some(Duration::from_secs(5)))
                .unwrap();
            let peer = std::thread::spawn(move || {
                let mut data = Some(server_data);
                while let Ok(poll) = read_record::<ControlPoll>(&mut server_control) {
                    assert_ne!(poll.receipt, Some(ControlReply::Revoked));
                    write_record(
                        &mut server_control,
                        &ControlTurn {
                            sequence: poll.sequence,
                            health: poll.health,
                            request: None,
                        },
                    )
                    .unwrap();
                    drop(data.take());
                }
            });
            (
                crate::Pair {
                    data: RecordChannel::unix(data),
                    control: RecordChannel::unix(control),
                    challenge: PairingNonce::from_bytes([0; PairingNonce::LENGTH]),
                    admission,
                },
                peer,
            )
        }

        let terminal = matches!(
            scenario,
            SessionCleanupCase::TerminalPending | SessionCleanupCase::TerminalUnstarted
        );
        let pending = matches!(
            scenario,
            SessionCleanupCase::TerminalPending | SessionCleanupCase::LossPending
        );
        let recovered = matches!(scenario, SessionCleanupCase::LossRecovered);
        let expired = matches!(scenario, SessionCleanupCase::LossExpired);

        let home = tempfile::tempdir().unwrap();
        let workspace = home.path().canonicalize().unwrap();
        let mut skills = UserSkills::from_home(Some(workspace.clone()));
        let authority = "a".repeat(64);
        let arbitration = super::super::mutation::Arbitration::new();
        for request in [
            Request::BeginSync {
                authority: authority.clone(),
            },
            Request::BeginPackage {
                version: "c".repeat(64),
            },
            Request::Publish,
            Request::EndSync {
                lease: Some(rustx_execution_protocol::skills::LeaseId::new_v4()),
            },
            Request::BeginSync {
                authority: authority.clone(),
            },
            Request::BeginPackage {
                version: "b".repeat(64),
            },
        ] {
            skills.dispatch(&request, &arbitration).unwrap();
        }
        let owner = workspace
            .join("rustx/.agents/skills/.rustx-sync")
            .join(&authority);
        let version_lease =
            Arc::new(fs::File::open(owner.join("c".repeat(64)).join(".lease")).unwrap());
        let stage = fs::read_dir(owner)
            .unwrap()
            .map(|entry| entry.unwrap().path())
            .find(|path| {
                path.is_dir()
                    && path
                        .file_name()
                        .unwrap()
                        .to_string_lossy()
                        .starts_with(".stage-")
            })
            .unwrap();
        if expired {
            assert!(skills.close());
            skills = UserSkills::from_home(Some(workspace.clone()));
        }
        let plugin_access = skills.plugin_access();
        let skills = Arc::new(Mutex::new(skills));
        let scratch = workspace.join("python-scratch");
        fs::create_dir(&scratch).unwrap();
        fs::write(scratch.join("owned"), b"private scratch").unwrap();
        let revocation = Arc::new(crate::ClientRevocation::default());
        if terminal {
            revocation
                .state
                .store(crate::ClientRevocation::CLOSING, Ordering::Release);
        }
        let (release, held) = std::sync::mpsc::channel();
        let mut holder = None;
        if pending {
            let (entered, started) = std::sync::mpsc::channel();
            let registry = skills.clone();
            if terminal {
                assert!(revocation.skills.start_work_by(
                    &revocation.skill_worker,
                    Instant::now() + Duration::from_secs(5),
                    move || {
                        let mut skills = registry.lock().unwrap();
                        entered.send(()).unwrap();
                        held.recv().unwrap();
                        skills.close()
                    },
                ));
            } else {
                // Hold the actual registry before the fresh session loses its
                // lanes; the loss-reset worker must acquire it before re-pair.
                holder = Some(std::thread::spawn(move || {
                    let _guard = registry.lock().unwrap();
                    entered.send(()).unwrap();
                    held.recv().unwrap();
                }));
            }
            started.recv_timeout(Duration::from_secs(5)).unwrap();
        }
        let identity = crate::MachineAdmission {
            version: PROTOCOL_VERSION,
            server_incarnation: rustx_execution_protocol::process::ServerIncarnation::generate(),
            environment: EnvironmentId::new("env-cleanup"),
            instance: ClientInstanceId::new("client-cleanup"),
            generation: Generation::try_from(1u64).unwrap(),
        };
        let (pair, peer) = mock_pair(identity.clone());
        let extra_peers = Arc::new(Mutex::new(Vec::new()));
        let later_peers = extra_peers.clone();
        let attempts = Arc::new(AtomicUsize::new(0));
        let reconnects = attempts.clone();
        let completion = revocation.clone();
        let staged = stage.clone();
        let leased = version_lease.clone();
        let cleanup_path = scratch.clone();
        let (finished, result) = std::sync::mpsc::channel();
        let session = std::thread::spawn(move || {
            let machine = crate::machine::Machine::new(
                identity.clone(),
                crate::machine::paths_for_test(&workspace),
                crate::mcp_environment::Grants::default(),
                skills,
                plugin_access,
            );
            let outcome = crate::serve_machine_with_cleanup(
                pair,
                machine,
                |_| {
                    let attempt = reconnects.fetch_add(1, Ordering::Relaxed);
                    if recovered {
                        assert!(!staged.exists(), "re-pair follows physical stage removal");
                        assert_eq!(
                            rustix::fs::flock(
                                &*leased,
                                rustix::fs::FlockOperation::NonBlockingLockExclusive
                            ),
                            Err(rustix::io::Errno::WOULDBLOCK),
                            "a recoverable lane reset retains its published catalog lease",
                        );
                        if attempt == 0 {
                            let (replacement, peer) = mock_pair(identity.clone());
                            later_peers.lock().unwrap().push(peer);
                            return Ok(replacement);
                        }
                    }
                    Err(crate::PairFailure::Refused(if expired {
                        rustx_execution_protocol::Reject::AlreadyConnected
                    } else {
                        rustx_execution_protocol::Reject::Revoked
                    }))
                },
                &revocation,
                if matches!(scenario, SessionCleanupCase::TerminalUnstarted) {
                    Duration::ZERO
                } else {
                    Duration::from_millis(250)
                },
                || fs::remove_dir_all(cleanup_path),
            );
            finished.send(outcome).unwrap();
        });
        let outcome = result.recv_timeout(Duration::from_secs(2));
        if outcome.is_err() {
            // Allow a regressed blocking epilogue to exit before failing.
            if pending {
                release.send(()).unwrap();
            }
            session.join().unwrap();
            peer.join().unwrap();
            panic!("session exit exceeded the absolute cleanup cutoff");
        }
        assert_eq!(
            outcome.unwrap(),
            if recovered {
                Ok(())
            } else if expired {
                Err("same-instance recovery expired".into())
            } else {
                Err("unresolved User Skill transfer cleanup".into())
            }
        );
        session.join().unwrap();
        peer.join().unwrap();
        for peer in extra_peers.lock().unwrap().drain(..) {
            peer.join().unwrap();
        }
        if expired {
            assert!(attempts.load(Ordering::Relaxed) > 0);
        } else {
            assert_eq!(
                attempts.load(Ordering::Relaxed),
                if recovered {
                    2
                } else {
                    usize::from(pending && terminal)
                }
            );
        }
        assert!(
            !scratch.exists(),
            "independent scratch cleanup runs even when Skill cleanup is unresolved"
        );
        if !terminal {
            assert!(!completion.started(), "the loss happened without Revoke");
        }
        if !recovered && !expired {
            assert!(
                stage.is_dir(),
                "exit must not remove a worker-owned or abandoned stage"
            );
            if pending {
                release.send(()).unwrap();
                if terminal {
                    assert!(
                        completion
                            .skills
                            .wait_by(Instant::now() + Duration::from_secs(5))
                    );
                } else {
                    holder.take().unwrap().join().unwrap();
                    let cutoff = Instant::now() + Duration::from_secs(5);
                    while stage.exists() && Instant::now() < cutoff {
                        std::thread::sleep(Duration::from_millis(5));
                    }
                }
            } else {
                let mut fresh = UserSkills::from_home(Some(home.path().to_path_buf()));
                fresh
                    .dispatch(&Request::BeginSync { authority }, &arbitration)
                    .unwrap();
            }
        }
        assert!(
            !stage.exists(),
            "the single worker or next bind recovers the private stage"
        );
    }

    #[test]
    fn session_exit_after_repair_refusal_does_not_wait_for_pending_cleanup() {
        session_exit_with_cleanup(SessionCleanupCase::TerminalPending);
    }

    #[test]
    fn session_exit_after_expiry_abandons_unstarted_cleanup_for_recovery() {
        session_exit_with_cleanup(SessionCleanupCase::TerminalUnstarted);
    }

    #[test]
    fn session_loss_does_not_repair_while_skill_reset_is_pending() {
        session_exit_with_cleanup(SessionCleanupCase::LossPending);
    }

    #[test]
    fn session_loss_reset_preserves_published_leases_before_repair() {
        session_exit_with_cleanup(SessionCleanupCase::LossRecovered);
    }

    #[test]
    fn session_recovery_expiry_with_empty_registry_is_not_a_skill_cleanup_failure() {
        session_exit_with_cleanup(SessionCleanupCase::LossExpired);
    }

    #[test]
    fn digest_only_reads_the_fixed_skill_marker() {
        let home = tempfile::tempdir().unwrap();
        let package = home.path().join("rustx/.agents/skills/nested/example");
        fs::create_dir_all(&package).unwrap();
        fs::write(package.join("SKILL.md"), b"instructions").unwrap();
        fs::write(package.join("attachment"), b"first").unwrap();
        let skills = UserSkills::from_home(Some(home.path().to_path_buf()));
        let request = Request::Digest {
            package: "nested/example".into(),
        };
        let first = skills.inquire(&request).unwrap();
        fs::write(package.join("attachment"), b"changed").unwrap();
        assert_eq!(first, skills.inquire(&request).unwrap());
        fs::write(package.join("SKILL.md"), b"changed").unwrap();
        assert_ne!(first, skills.inquire(&request).unwrap());
        fs::remove_file(package.join("SKILL.md")).unwrap();
        assert_eq!(
            skills.inquire(&request).unwrap(),
            Reply::Digest { digest: None }
        );
        assert!(
            skills
                .inquire(&Request::Digest {
                    package: "../../outside".into()
                })
                .is_err()
        );
    }

    #[test]
    fn collection_proof_requires_a_private_published_file() {
        use std::os::unix::fs::PermissionsExt as _;
        let home = tempfile::tempdir().unwrap();
        let collection = home.path().join("rustx/.agents/skills");
        let proof = collection.join(COLLECTION_PROOF_DIRECTORY);
        fs::create_dir_all(&proof).unwrap();
        fs::write(
            proof.join(COLLECTION_PROOF_MARKER),
            COLLECTION_PROOF_MARKER_CONTENT,
        )
        .unwrap();
        let name = ".rustx-skill-probe-0123456789abcdef0123456789abcdef";
        fs::write(proof.join(name), b"fresh challenge").unwrap();
        let skills = UserSkills::from_home(Some(home.path().to_path_buf()));
        let read = || {
            skills
                .inquire(&Request::Collection {
                    probe: Some(name.into()),
                })
                .unwrap()
        };
        assert!(matches!(read(), Reply::Collection { probe: None, .. }));
        let publication = collection.join(COLLECTION_PROOF_PUBLICATION);
        fs::write(&publication, b"").unwrap();
        fs::set_permissions(&publication, fs::Permissions::from_mode(0o644)).unwrap();
        assert!(matches!(read(), Reply::Collection { probe: None, .. }));
        fs::set_permissions(&publication, fs::Permissions::from_mode(0o600)).unwrap();
        fs::write(&publication, b"partial").unwrap();
        assert!(matches!(read(), Reply::Collection { probe: None, .. }));
        fs::write(&publication, b"").unwrap();
        assert!(matches!(read(), Reply::Collection { probe: Some(_), .. }));
        fs::remove_file(&publication).unwrap();
        std::os::unix::fs::symlink(proof.join(COLLECTION_PROOF_MARKER), &publication).unwrap();
        assert!(matches!(read(), Reply::Collection { probe: None, .. }));
    }

    #[test]
    fn shared_root_proof_uses_a_fresh_reserved_file_and_identity() {
        let home = tempfile::tempdir().unwrap();
        let root = home.path().join("rustx");
        fs::create_dir(&root).unwrap();
        let name = ".rustx-skill-probe-0123456789abcdef0123456789abcdef";
        fs::write(root.join(name), b"fresh challenge").unwrap();
        let skills = UserSkills::from_home(Some(home.path().to_path_buf()));
        let Reply::Root {
            path,
            probe: Some(probe),
        } = skills
            .inquire(&Request::Root {
                probe: Some(name.into()),
            })
            .unwrap()
        else {
            panic!("probe is visible")
        };
        let metadata = fs::metadata(root.join(name)).unwrap();
        assert_eq!(path, root);
        assert_eq!(
            (probe.device.get(), probe.inode.get()),
            (metadata.dev(), metadata.ino())
        );
        assert!(
            skills
                .inquire(&Request::Root {
                    probe: Some("SKILL.md".into())
                })
                .is_err()
        );
    }

    #[test]
    fn oversized_instruction_is_a_cache_miss() {
        let home = tempfile::tempdir().unwrap();
        let package = home.path().join("rustx/.agents/skills/large");
        fs::create_dir_all(&package).unwrap();
        let file = File::create(package.join("SKILL.md")).unwrap();
        file.set_len(MAX_DIGEST_BYTES + 1).unwrap();
        let skills = UserSkills::from_home(Some(home.path().to_path_buf()));
        assert_eq!(
            skills
                .inquire(&Request::Digest {
                    package: "large".into()
                })
                .unwrap(),
            Reply::Digest { digest: None }
        );
    }

    #[test]
    fn instruction_digest_is_not_limited_to_one_mebibyte() {
        let home = tempfile::tempdir().unwrap();
        let package = home.path().join("rustx/.agents/skills/large-marker");
        fs::create_dir_all(&package).unwrap();
        let marker = vec![b'x'; 1024 * 1024 + 1];
        fs::write(package.join("SKILL.md"), &marker).unwrap();
        fs::write(package.join("attachment"), b"first").unwrap();
        let skills = UserSkills::from_home(Some(home.path().to_path_buf()));
        let request = Request::Digest {
            package: "large-marker".into(),
        };
        let expected = Reply::Digest {
            digest: Some(Sha256Hex::of(&marker)),
        };
        assert_eq!(skills.inquire(&request).unwrap(), expected);
        fs::write(package.join("attachment"), b"different").unwrap();
        assert_eq!(skills.inquire(&request).unwrap(), expected);
    }

    #[test]
    fn revoked_client_stops_instruction_hashing() {
        let home = tempfile::tempdir().unwrap();
        let package = home.path().join("rustx/.agents/skills/revoked");
        fs::create_dir_all(&package).unwrap();
        fs::write(package.join("SKILL.md"), vec![b'x'; 1024 * 1024 + 1]).unwrap();
        let mut skills = UserSkills::from_home(Some(home.path().to_path_buf()));
        let arbitration = super::super::mutation::Arbitration::new();
        arbitration.revoke();
        assert!(
            skills
                .dispatch(
                    &Request::Digest {
                        package: "revoked".into()
                    },
                    &arbitration
                )
                .is_err()
        );
    }

    #[test]
    fn collection_path_resolves_local_aliases_without_creating_missing_components() {
        let temporary = tempfile::tempdir().unwrap();
        let home = temporary.path().join("home");
        let physical_home = temporary.path().join("physical-home");
        fs::create_dir(&physical_home).unwrap();
        std::os::unix::fs::symlink(&physical_home, &home).unwrap();
        let product = physical_home.join("actual-product");
        fs::create_dir(&product).unwrap();
        std::os::unix::fs::symlink(&product, physical_home.join("rustx")).unwrap();
        let agents = temporary.path().join("actual-agents");
        fs::create_dir(&agents).unwrap();
        std::os::unix::fs::symlink(&agents, product.join(".agents")).unwrap();
        let root = crate::resolve_user_root(&home).unwrap();
        assert_eq!(root, product);
        assert_eq!(
            UserSkills::collection_path(&root).unwrap(),
            agents.join("skills")
        );
        assert!(!agents.join("skills").exists());
        std::os::unix::fs::symlink(temporary.path().join("missing"), agents.join("skills"))
            .unwrap();
        assert!(UserSkills::collection_path(&root).is_err());
    }

    #[test]
    fn non_directory_collection_is_unavailable_without_mutation() {
        for entry in [".agents", ".agents/skills"] {
            let home = tempfile::tempdir().unwrap();
            let product = home.path().join("rustx");
            fs::create_dir_all(product.join(entry).parent().unwrap()).unwrap();
            let file = product.join(entry);
            fs::write(&file, b"personal file").unwrap();
            let skills = UserSkills::from_home(Some(home.path().to_path_buf()));
            assert!(matches!(
                skills
                    .inquire(&Request::Collection { probe: None })
                    .unwrap(),
                Reply::Collection {
                    identity: None,
                    probe: None,
                    ..
                }
            ));
            assert_eq!(fs::read(file).unwrap(), b"personal file");
        }
    }

    #[test]
    fn package_identity_is_fixed_to_skill_marker_and_refuses_linked_packages() {
        let home = tempfile::tempdir().unwrap();
        let collection = home.path().join("rustx/.agents/skills");
        let package = collection.join("guide");
        fs::create_dir_all(&package).unwrap();
        fs::write(package.join("SKILL.md"), b"instructions").unwrap();
        std::os::unix::fs::symlink(&package, collection.join("alias")).unwrap();
        let skills = UserSkills::from_home(Some(home.path().to_path_buf()));
        let Reply::Packages { packages } = skills
            .inquire(&Request::Packages {
                packages: vec!["guide".into(), "alias".into()],
            })
            .unwrap()
        else {
            panic!("identity reply")
        };
        let collection = collection.canonicalize().unwrap();
        assert_eq!(
            packages[0].is_some(),
            NestedMounts::inspect(&collection).is_some()
        );
        assert!(packages[1].is_none());
        assert!(
            skills
                .inquire(&Request::Packages {
                    packages: vec!["../outside".into()]
                })
                .is_err()
        );
    }

    #[test]
    fn standalone_inquiry_is_bounded_and_refuses_links() {
        let home = tempfile::tempdir().unwrap();
        let collection = home.path().join("rustx/.agents/skills");
        fs::create_dir_all(&collection).unwrap();
        fs::write(collection.join("guide.md"), b"instructions").unwrap();
        std::os::unix::fs::symlink("guide.md", collection.join("linked.md")).unwrap();
        let skills = UserSkills::from_home(Some(home.path().to_path_buf()));
        let Reply::Standalone { identities } = skills
            .inquire(&Request::Standalone {
                names: vec!["guide.md".into(), "linked.md".into(), "absent.md".into()],
            })
            .unwrap()
        else {
            panic!("standalone identities")
        };
        let metadata = fs::metadata(collection.join("guide.md")).unwrap();
        assert_eq!(
            identities[0]
                .as_ref()
                .map(|identity| (identity.device.get(), identity.inode.get())),
            Some((metadata.dev(), metadata.ino()))
        );
        assert_eq!(identities[1..], [None, None]);
        for name in [
            "../secret.md",
            "subdir/secret.md",
            ".hidden.md",
            "secret.txt",
        ] {
            assert!(
                skills
                    .inquire(&Request::Standalone {
                        names: vec![name.into()]
                    })
                    .is_err()
            );
        }
    }

    #[test]
    fn root_identity_reports_only_the_configured_directory() {
        let home = tempfile::tempdir().unwrap();
        let root = home.path().join("rustx");
        fs::create_dir(&root).unwrap();
        let skills = UserSkills::from_home(Some(home.path().to_path_buf()));
        let Reply::RootIdentity {
            path,
            identity: Some(identity),
        } = skills.inquire(&Request::RootIdentity).unwrap()
        else {
            panic!("root identity")
        };
        let metadata = fs::metadata(&root).unwrap();
        assert_eq!(path, root);
        assert_eq!(
            (identity.device.get(), identity.inode.get()),
            (metadata.dev(), metadata.ino())
        );
    }

    #[test]
    fn retargeted_collection_is_rejected_before_transfer() {
        let home = tempfile::tempdir().unwrap();
        let product = home.path().join("rustx");
        let first = home.path().join("first");
        let second = home.path().join("second");
        fs::create_dir(&product).unwrap();
        fs::create_dir_all(first.join("skills")).unwrap();
        fs::create_dir_all(second.join("skills")).unwrap();
        std::os::unix::fs::symlink(&first, product.join(".agents")).unwrap();
        let mut skills = UserSkills::from_home(Some(home.path().to_path_buf()));
        let arbitration = super::super::mutation::Arbitration::new();
        let Reply::Collection { path, .. } = skills
            .dispatch(&Request::Collection { probe: None }, &arbitration)
            .unwrap()
        else {
            panic!("collection")
        };
        assert_eq!(path, first.join("skills"));
        fs::remove_file(product.join(".agents")).unwrap();
        std::os::unix::fs::symlink(&second, product.join(".agents")).unwrap();
        assert!(
            skills
                .dispatch(
                    &Request::BeginSync {
                        authority: "a".repeat(64)
                    },
                    &arbitration
                )
                .is_err()
        );
        assert!(!first.join("skills/.rustx-sync").exists());
        assert!(!second.join("skills/.rustx-sync").exists());
    }
}
