//! Staged, bounded copies into an ownership-marked User Skill cache.
//!
//! Published versions are immutable so replacing a Skill never removes a
//! directory still referenced by another bound session. The cache is an
//! isolated child of the official collection; cleanup touches private stages
//! only, never the standing User root or an unmarked directory.

use std::collections::BTreeMap;
use std::ffi::OsStr;
use std::fs::File;
use std::io::{self, Read, Write};
use std::os::unix::fs::{FileExt as _, MetadataExt as _};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Weak};

use base64::Engine as _;
use rustix::fs::{AtFlags, FlockOperation, Mode, OFlags};
use rustx_confined_fs::PackageDirectory;
use rustx_execution_protocol::skills::{
    BatchEntry, CACHE_DIRECTORY as CACHE, CACHE_LOCK, ClientPluginRef, LeaseId, MAX_BATCH_BYTES,
    MAX_PACKAGE_ENTRIES, MAX_SKILL_BYTES, MAX_SKILL_CHUNK_BYTES, MAX_SYNC_BYTES, PLUGIN_CACHE,
    PackageCollection, Reply, Request, valid_cache_id, valid_entry_batch, valid_package_path,
};

use super::mutation::Arbitration;

const MARKER: &str = ".rustx-owned";
const MARKER_CONTENT: &[u8] = b"rustx user skill cache v1\n";
const AUTHORITY_LOCK: &str = ".lock";
const RETIRED_PREFIX: &str = ".retired-";
const VERSION_MARKER: &str = ".version";
const INTENT_SUFFIX: &str = ".intent";
const LEASE: &str = ".lease";
const SIZE: &str = ".bytes";
const PLUGIN_DENIALS: &str = ".plugin-denials";
const MAX_CACHE_VERSIONS: usize = 1024;
const MAX_CACHE_BYTES: u64 = 4 * 1024 * 1024 * 1024;
const MAX_CACHE_AUTHORITIES: usize = 64;
const MAX_PLUGIN_AUTHORITIES: usize = 256;

#[derive(Default)]
pub(super) struct Transfer {
    plugins: bool,
    sync: Option<Sync>,
    leases: Arc<std::sync::Mutex<LeaseRegistry>>,
    shared_leases: BTreeMap<(String, String), Weak<File>>,
}

pub(super) type LeaseRegistry = BTreeMap<LeaseId, (String, BTreeMap<String, Arc<File>>)>;

struct Sync {
    authority: String,
    owner: PackageDirectory,
    _lock: File,
    stage: Option<Stage>,
    bytes: u64,
    retained: BTreeMap<String, Arc<File>>,
}

struct Stage {
    name: String,
    version: String,
    data: PackageDirectory,
    file: Option<PendingFile>,
    bytes: u64,
    entries: usize,
    // An applied batch prefix must be aborted before this stage can be reused.
    failed: bool,
    lease: File,
}

struct PendingFile {
    file: File,
    length: u64,
    received: u64,
    executable: bool,
}

enum DecodedEntry<'a> {
    Directory(&'a Path),
    File {
        path: &'a Path,
        executable: bool,
        bytes: Vec<u8>,
    },
}

impl Transfer {
    pub(super) fn for_plugins() -> Self {
        let mut transfer = Self::default();
        transfer.plugins = true;
        transfer
    }

    fn collection(&self) -> PackageCollection {
        if self.plugins {
            PackageCollection::Plugin
        } else {
            PackageCollection::Skill
        }
    }

    pub(super) fn plugin_leases(&self) -> Arc<std::sync::Mutex<LeaseRegistry>> {
        self.leases.clone()
    }

    pub(super) fn plugin_root(
        leases: &std::sync::Mutex<LeaseRegistry>,
        root: &Path,
        reference: &ClientPluginRef,
    ) -> io::Result<(PackageDirectory, PathBuf, Arc<File>)> {
        let pin = leases
            .lock()
            .expect("Package leases")
            .get(&reference.lease)
            .filter(|(authority, _)| *authority == reference.authority)
            .and_then(|(_, versions)| versions.get(&reference.cache_key))
            .ok_or(io::ErrorKind::PermissionDenied)?
            .clone();
        let path = Path::new(PLUGIN_CACHE)
            .join(CACHE)
            .join(&reference.authority)
            .join(&reference.cache_key)
            .join("data");
        let directory = PackageDirectory::open(root)?.descend(&path)?;
        Ok((directory, root.join(path), pin))
    }

    /// Give up only the in-memory owner when no terminal worker remains.
    /// The owned stage and journal remain for next-bind recovery;
    /// ordinary Drop still cleans stages while this explicit path performs no I/O.
    pub(super) fn abandon(&mut self) {
        self.sync = None;
        self.leases.lock().expect("Package leases").clear();
        self.shared_leases.clear();
    }

    /// Terminal teardown also releases leases retained across lane recovery.
    pub(super) fn close(&mut self) -> io::Result<()> {
        let cleanup = self.lane_lost();
        self.leases.lock().expect("Package leases").clear();
        self.shared_leases.clear();
        cleanup
    }

    /// Discard unfinished work and keep leases held by catalog readers.
    pub(super) fn lane_lost(&mut self) -> io::Result<()> {
        let cleanup = self.abort();
        self.sync = None;
        self.remove_dead_leases();
        cleanup
    }

    pub(super) fn dispatch(
        &mut self,
        root: &Path,
        selected_collection: &Path,
        request: &Request,
        arbitration: &Arbitration,
    ) -> io::Result<Reply> {
        match request {
            Request::BeginSync { authority } => {
                self.begin_sync(root, selected_collection, authority)
            }
            Request::BeginPackage { version } => self.begin_package(version),
            Request::Retain { version } => self.retain(version),
            Request::Entries { entries } => self.entries(entries, arbitration),
            Request::BeginFile {
                path,
                length,
                executable,
            } => self.begin_file(path, length.get(), *executable),
            Request::Chunk {
                offset,
                data_base64,
            } => self.chunk(offset.get(), data_base64),
            Request::EndFile => self.end_file(),
            Request::Publish if !self.plugins => self.publish(arbitration),
            Request::PublishPlugin {
                name,
                version,
                denied_paths,
            } if self.plugins => {
                if !rustx_execution_protocol::skills::valid_plugin_denials(denied_paths) {
                    return Err(io::ErrorKind::InvalidInput.into());
                }
                let sync = self.sync.as_ref().ok_or(io::ErrorKind::InvalidInput)?;
                let stage = sync.stage.as_ref().ok_or(io::ErrorKind::InvalidInput)?;
                super::plugin_packages::verify_manifest(&stage.data, name, version.as_deref())?;
                if !denied_paths.is_empty() {
                    let directory = sync.owner.child(OsStr::new(&stage.name))?;
                    let bytes = serde_json::to_vec(denied_paths).map_err(io::Error::other)?;
                    write_new(&directory, PLUGIN_DENIALS, &bytes)?;
                }
                self.publish(arbitration)
            }
            Request::AbortPackage => {
                self.abort()?;
                Ok(Reply::Accepted)
            }
            Request::EndSync { lease } => self.end_sync(*lease),
            _ => Err(io::ErrorKind::InvalidInput.into()),
        }
    }

    fn end_sync(&mut self, lease: Option<LeaseId>) -> io::Result<Reply> {
        if let Some(lease) = lease {
            if self
                .leases
                .lock()
                .expect("Package leases")
                .contains_key(&lease)
            {
                return Err(io::ErrorKind::AlreadyExists.into());
            }
            let sync = self.sync.take().ok_or(io::ErrorKind::InvalidInput)?;
            if let Some(stage) = sync.stage {
                let cleanup = cleanup_work_item(&sync.owner, &stage.name);
                drop(sync.retained);
                self.remove_dead_leases();
                cleanup?;
                return Err(io::ErrorKind::InvalidInput.into());
            }
            if !sync.retained.is_empty() {
                self.leases
                    .lock()
                    .expect("Package leases")
                    .insert(lease, (sync.authority, sync.retained));
            }
        } else {
            self.lane_lost()?;
        }
        self.remove_dead_leases();
        Ok(Reply::SyncEnded)
    }

    pub(super) fn release_lease(&mut self, lease: LeaseId) -> Reply {
        self.leases.lock().expect("Package leases").remove(&lease);
        self.remove_dead_leases();
        Reply::LeaseReleased
    }

    fn remove_dead_leases(&mut self) {
        self.shared_leases
            .retain(|_, lease| lease.strong_count() > 0);
    }

    fn begin_sync(
        &mut self,
        root: &Path,
        selected_collection: &Path,
        authority: &str,
    ) -> io::Result<Reply> {
        if self.sync.is_some() || !valid_cache_id(authority) {
            return Err(io::ErrorKind::InvalidInput.into());
        }
        let product = ensure_selected_collection(root)?;
        let collection = match self.collection() {
            PackageCollection::Skill => {
                if super::skills::UserSkills::collection_path(root)? != selected_collection {
                    return Err(io::ErrorKind::PermissionDenied.into());
                }
                ensure_selected_collection(selected_collection)?
            }
            PackageCollection::Plugin => ensure_directory(&product, OsStr::new(PLUGIN_CACHE))?.0,
        };
        product.verify()?;
        self.begin_collection_sync(&collection, authority)
    }

    pub(super) fn begin_installation(
        &mut self,
        workspace: &PackageDirectory,
        authority: &str,
    ) -> io::Result<Reply> {
        if self.sync.is_some() || !valid_cache_id(authority) {
            return Err(io::ErrorKind::InvalidInput.into());
        }
        let (agents, _) = ensure_directory(workspace, OsStr::new(".agents"))?;
        let stage = ensure_owned(&agents, OsStr::new(".rustx-plugin-install"))?;
        self.begin_collection_sync(&stage, authority)
    }

    fn begin_collection_sync(
        &mut self,
        collection: &PackageDirectory,
        authority: &str,
    ) -> io::Result<Reply> {
        // Serialize creation and marker verification across Client processes.
        // Never truncate or unlink an existing file at this reserved name.
        let initializer = File::from(rustix::fs::openat(
            collection.descriptor(),
            CACHE_LOCK,
            OFlags::RDWR | OFlags::CREATE | OFlags::NOFOLLOW | OFlags::CLOEXEC,
            Mode::from_raw_mode(0o600),
        )?);
        if !initializer.metadata()?.is_file() {
            return Err(io::ErrorKind::PermissionDenied.into());
        }
        match rustix::fs::flock(&initializer, FlockOperation::NonBlockingLockExclusive) {
            Ok(()) => {}
            Err(rustix::io::Errno::AGAIN) => return Ok(Reply::Busy),
            Err(error) => return Err(error.into()),
        }
        let cache = ensure_owned(collection, OsStr::new(CACHE))?;
        cleanup_owner_initializations(&cache)?;
        cleanup_retired_authorities(&cache)?;
        let authority_limit = if self.plugins {
            MAX_PLUGIN_AUTHORITIES
        } else {
            MAX_CACHE_AUTHORITIES
        };
        make_authority_room(&cache, authority, authority_limit)?;
        let owner = ensure_owned(&cache, OsStr::new(authority))?;
        let Some(lock) = lock_authority(&owner)? else {
            return Ok(Reply::Busy);
        };
        recover_pruning(&owner)?;
        cleanup_stages(&owner)?;
        self.sync = Some(Sync {
            authority: authority.to_owned(),
            owner,
            _lock: lock,
            stage: None,
            bytes: 0,
            retained: BTreeMap::new(),
        });
        Ok(Reply::SyncStarted)
    }

    pub(super) fn publish_installation(
        &mut self,
        workspace: &PackageDirectory,
        authority: &str,
        binding: &str,
        (manifest_digest, denied_paths): (&str, &[PathBuf]),
        arbitration: &Arbitration,
    ) -> io::Result<Reply> {
        use rustx_execution_protocol::skills::{PLUGIN_IMPORT_DENIALS, valid_plugin_denials};

        if !valid_plugin_denials(denied_paths) {
            return Err(io::ErrorKind::InvalidInput.into());
        }
        let agents = workspace.child(OsStr::new(".agents"))?;
        let owner = agents
            .child(OsStr::new(".rustx-plugin-install"))?
            .child(OsStr::new(CACHE))?
            .child(OsStr::new(authority))?;
        let sync = self.sync.as_ref().ok_or(io::ErrorKind::InvalidInput)?;
        if owner.entry_metadata(Path::new(""))? != sync.owner.entry_metadata(Path::new(""))? {
            return Err(io::ErrorKind::PermissionDenied.into());
        }
        let stage = sync
            .stage
            .as_ref()
            .filter(|stage| !stage.failed && stage.file.is_none())
            .ok_or(io::ErrorKind::InvalidInput)?;
        let digest = super::plugin_packages::manifest_digest(&stage.data)?;
        if digest != manifest_digest {
            return Err(io::ErrorKind::AlreadyExists.into());
        }
        if !denied_paths.is_empty() {
            let mut report = open_new(&stage.data, PLUGIN_IMPORT_DENIALS)?;
            serde_json::to_writer(&mut report, denied_paths).map_err(io::Error::other)?;
            report.sync_all()?;
            rustix::fs::fsync(stage.data.descriptor())?;
        }
        let (collection, _) = ensure_directory(&agents, OsStr::new("plugins"))?;
        let private = sync.owner.child(OsStr::new(&stage.name))?;
        arbitration.with_grant(|| {
            workspace.verify()?;
            collection.verify()?;
            private.verify()?;
            stage.data.verify()?;
            rustix::fs::renameat_with(
                private.descriptor(),
                "data",
                collection.descriptor(),
                binding,
                rustix::fs::RenameFlags::NOREPLACE,
            )?;
            Ok(())
        })?;
        let _ = self.abort();
        Ok(Reply::PluginInstallationChanged)
    }

    pub(super) fn remove_installation(
        workspace: &PackageDirectory,
        binding: &str,
        expected: &str,
        arbitration: &Arbitration,
    ) -> io::Result<Reply> {
        let agents = workspace.child(OsStr::new(".agents"))?;
        let collection = agents.child(OsStr::new("plugins"))?;
        let (retired, name) = retire_package(
            &collection,
            OsStr::new(binding),
            &agents,
            ".rustx-plugin-retired",
            expected,
            None,
            arbitration,
        )?;
        let _ = remove_tree(&retired, OsStr::new(&name), &mut (MAX_PACKAGE_ENTRIES + 1));
        let _ = remove_intent(&retired, &name);
        Ok(Reply::PluginInstallationChanged)
    }

    pub(super) fn capture_workspace(
        &mut self,
        source: &PackageDirectory,
        path: &Path,
        arbitration: &Arbitration,
    ) -> io::Result<Reply> {
        if !self.plugins {
            return Err(io::ErrorKind::PermissionDenied.into());
        }
        let mut denied_paths = Vec::new();
        let result =
            self.copy_local_directory(source, path, Path::new(""), arbitration, &mut denied_paths);
        if result.is_err() {
            self.abort()?;
        }
        result.map(|()| Reply::PluginCaptured { denied_paths })
    }

    fn copy_local_directory(
        &mut self,
        source: &PackageDirectory,
        path: &Path,
        relative: &Path,
        arbitration: &Arbitration,
        denied_paths: &mut Vec<PathBuf>,
    ) -> io::Result<()> {
        arbitration.check_grant()?;
        let resolved = super::plugin_packages::resolve(source, path, relative)?;
        let directory = source.descend(&resolved.relative_path)?;
        let stage = self
            .sync
            .as_ref()
            .and_then(|sync| sync.stage.as_ref())
            .ok_or(io::ErrorKind::InvalidInput)?;
        for name in directory.names(MAX_PACKAGE_ENTRIES.saturating_sub(stage.entries))? {
            arbitration.check_grant()?;
            let child = relative.join(name);
            if child == Path::new(rustx_execution_protocol::skills::PLUGIN_IMPORT_DENIALS) {
                continue;
            }
            if !valid_package_path(&child) {
                return Err(io::ErrorKind::InvalidInput.into());
            }
            let Some(entry) = super::plugin_packages::resolve_copy_entry(source, path, &child)?
            else {
                if denied_paths.len() < rustx_execution_protocol::skills::MAX_PLUGIN_DENIALS {
                    denied_paths.push(child);
                }
                continue;
            };
            if entry.metadata.is_directory {
                self.entries(
                    &[BatchEntry::Directory {
                        path: child.clone(),
                    }],
                    arbitration,
                )?;
                self.copy_local_directory(source, path, &child, arbitration, denied_paths)?;
            } else {
                let mut file = source.file(&entry.relative_path)?;
                if rustx_confined_fs::FileMetadata::of(&file)? != entry.metadata {
                    return Err(io::ErrorKind::AlreadyExists.into());
                }
                let executable = file.metadata()?.mode() & 0o111 != 0;
                self.begin_file(&child, entry.metadata.size, executable)?;
                self.copy_local_file(&mut file, arbitration)?;
                self.end_file()?;
                if rustx_confined_fs::FileMetadata::of(&file)? != entry.metadata {
                    return Err(io::ErrorKind::AlreadyExists.into());
                }
            }
            if super::plugin_packages::resolve(source, path, &child)? != entry {
                return Err(io::ErrorKind::AlreadyExists.into());
            }
        }
        directory.verify()?;
        if super::plugin_packages::resolve(source, path, relative)? != resolved {
            return Err(io::ErrorKind::AlreadyExists.into());
        }
        Ok(())
    }

    fn copy_local_file(&mut self, input: &mut File, arbitration: &Arbitration) -> io::Result<()> {
        let pending = self
            .sync
            .as_mut()
            .and_then(|sync| sync.stage.as_mut())
            .and_then(|stage| stage.file.as_mut())
            .ok_or(io::ErrorKind::InvalidInput)?;
        let mut buffer = vec![0; MAX_SKILL_CHUNK_BYTES];
        while pending.received < pending.length {
            arbitration.check_grant()?;
            let remaining = (pending.length - pending.received).min(buffer.len() as u64);
            let count =
                input.read(&mut buffer[..usize::try_from(remaining).expect("bounded buffer")])?;
            if count == 0 {
                return Err(io::ErrorKind::UnexpectedEof.into());
            }
            pending.file.write_all(&buffer[..count])?;
            pending.received += count as u64;
        }
        Ok(())
    }

    fn begin_package(&mut self, version: &str) -> io::Result<Reply> {
        let sync = self.sync.as_mut().ok_or(io::ErrorKind::InvalidInput)?;
        if sync.stage.is_some() || !valid_cache_id(version) {
            return Err(io::ErrorKind::InvalidInput.into());
        }
        sync.owner.verify()?;
        match rustix::fs::statat(sync.owner.descriptor(), version, AtFlags::SYMLINK_NOFOLLOW) {
            Ok(_) => return Ok(Reply::VersionExists),
            Err(rustix::io::Errno::NOENT) => {}
            Err(error) => return Err(error.into()),
        }
        let name = reserve_work(&sync.owner, ".stage-")?;
        if let Err(error) = rustix::fs::mkdirat(
            sync.owner.descriptor(),
            name.as_str(),
            Mode::from_raw_mode(0o700),
        ) {
            remove_intent(&sync.owner, &name)?;
            return Err(error.into());
        }
        let setup = (|| {
            let stage = sync.owner.child(OsStr::new(&name))?;
            write_new(&stage, VERSION_MARKER, MARKER_CONTENT)?;
            open_new(&stage, &publication_name(&name)?)?;
            let lease = open_new(&stage, LEASE)?;
            rustix::fs::flock(&lease, FlockOperation::NonBlockingLockShared)?;
            rustix::fs::mkdirat(stage.descriptor(), "data", Mode::from_raw_mode(0o700))?;
            let data = stage.child(OsStr::new("data"))?;
            Ok::<_, io::Error>((data, lease))
        })();
        let (data, lease) = match setup {
            Ok(stage) => stage,
            Err(error) => {
                cleanup_work_item(&sync.owner, &name)?;
                return Err(error);
            }
        };
        // Reserve room for a whole package before opening its transfer window.
        // Rolling bytes never drops a lease or publishes a partial stage.
        if MAX_SYNC_BYTES - sync.bytes < MAX_SKILL_BYTES {
            sync.bytes = 0;
        }
        sync.stage = Some(Stage {
            name,
            version: version.to_owned(),
            data,
            file: None,
            bytes: 0,
            entries: 0,
            failed: false,
            lease,
        });
        Ok(Reply::Accepted)
    }

    fn retain(&mut self, version: &str) -> io::Result<Reply> {
        if !valid_cache_id(version) {
            return Err(io::ErrorKind::InvalidInput.into());
        }
        let sync = self.sync.as_mut().ok_or(io::ErrorKind::InvalidInput)?;
        if sync.stage.is_some() {
            return Err(io::ErrorKind::InvalidInput.into());
        }
        let version_dir = sync.owner.child(OsStr::new(version))?;
        verify_marker(&version_dir, VERSION_MARKER)?;
        let bytes = version_size(&version_dir)?;
        if !sync.retained.contains_key(version) {
            if MAX_SYNC_BYTES - sync.bytes < MAX_SKILL_BYTES {
                sync.bytes = 0;
            }
            let key = (sync.authority.clone(), version.to_owned());
            let lease = if let Some(lease) = self.shared_leases.get(&key).and_then(Weak::upgrade) {
                lease
            } else {
                let lease = open_existing(&version_dir, LEASE)?;
                rustix::fs::flock(&lease, FlockOperation::NonBlockingLockShared)?;
                let lease = Arc::new(lease);
                self.shared_leases.insert(key, Arc::downgrade(&lease));
                lease
            };
            sync.retained.insert(version.to_owned(), lease);
            sync.bytes += bytes;
        }
        let denied_paths = if self.plugins {
            match open_existing(&version_dir, PLUGIN_DENIALS) {
                Ok(file) => {
                    let mut bytes = Vec::new();
                    file.take(65_537).read_to_end(&mut bytes)?;
                    if bytes.len() > 65_536 {
                        return Err(io::ErrorKind::InvalidData.into());
                    }
                    let paths: Vec<PathBuf> =
                        serde_json::from_slice(&bytes).map_err(io::Error::other)?;
                    if !rustx_execution_protocol::skills::valid_plugin_denials(&paths) {
                        return Err(io::ErrorKind::InvalidData.into());
                    }
                    paths
                }
                Err(error) if error.kind() == io::ErrorKind::NotFound => Vec::new(),
                Err(error) => return Err(error),
            }
        } else {
            Vec::new()
        };
        Ok(Reply::Retained {
            package: PathBuf::from(CACHE)
                .join(&sync.authority)
                .join(version)
                .join("data"),
            bytes: rustx_execution_protocol::DecimalU64::new(bytes),
            denied_paths,
        })
    }

    fn entries(&mut self, entries: &[BatchEntry], arbitration: &Arbitration) -> io::Result<Reply> {
        self.entries_with_hook(entries, arbitration, |_| {})
    }

    fn entries_with_hook(
        &mut self,
        entries: &[BatchEntry],
        arbitration: &Arbitration,
        mut before_entry: impl FnMut(usize),
    ) -> io::Result<Reply> {
        if !valid_entry_batch(entries) {
            return Err(io::ErrorKind::InvalidInput.into());
        }
        let mut decoded = Vec::with_capacity(entries.len());
        let mut bytes = 0usize;
        for entry in entries {
            decoded.push(match entry {
                BatchEntry::Directory { path } => DecodedEntry::Directory(path),
                BatchEntry::File {
                    path,
                    executable,
                    data_base64,
                } => {
                    let data = base64::engine::general_purpose::STANDARD
                        .decode(data_base64)
                        .map_err(|_| io::ErrorKind::InvalidInput)?;
                    if data.len() > MAX_BATCH_BYTES.saturating_sub(bytes) {
                        return Err(io::ErrorKind::InvalidInput.into());
                    }
                    bytes += data.len();
                    DecodedEntry::File {
                        path,
                        executable: *executable,
                        bytes: data,
                    }
                }
            });
        }
        // All structural/content checks and aggregate quotas precede any write.
        let sync = self.sync.as_ref().ok_or(io::ErrorKind::InvalidInput)?;
        let stage = sync.stage.as_ref().ok_or(io::ErrorKind::InvalidInput)?;
        if stage.failed {
            return Err(io::ErrorKind::InvalidData.into());
        }
        if stage.file.is_some() {
            return Err(io::ErrorKind::InvalidInput.into());
        }
        if entries.len() > MAX_PACKAGE_ENTRIES.saturating_sub(stage.entries)
            || bytes as u64 > MAX_SKILL_BYTES.saturating_sub(stage.bytes)
            || bytes as u64 > MAX_SYNC_BYTES.saturating_sub(sync.bytes)
        {
            return Err(io::ErrorKind::FileTooLarge.into());
        }
        let result = (|| {
            for (index, entry) in decoded.into_iter().enumerate() {
                before_entry(index);
                arbitration.check_grant()?;
                match entry {
                    DecodedEntry::Directory(path) => {
                        self.directory(path)?;
                    }
                    DecodedEntry::File {
                        path,
                        executable,
                        bytes,
                    } => {
                        self.begin_file(path, bytes.len() as u64, executable)?;
                        if !bytes.is_empty() {
                            self.append(0, &bytes)?;
                        }
                        self.end_file()?;
                    }
                }
            }
            arbitration.check_grant()?;
            Ok(Reply::Accepted)
        })();
        if result.is_err()
            && let Some(stage) = self.sync.as_mut().and_then(|sync| sync.stage.as_mut())
        {
            // A failed prefix remains private and owned until ordinary abort
            // or lane cleanup removes it. It can never become a published version.
            stage.failed = true;
        }
        result
    }

    fn directory(&mut self, path: &Path) -> io::Result<Reply> {
        let stage = self.stage()?;
        if stage.file.is_some() {
            return Err(io::ErrorKind::InvalidInput.into());
        }
        let (parent, leaf) = stage_parent(stage, path)?;
        rustix::fs::mkdirat(parent.descriptor(), leaf, Mode::from_raw_mode(0o700))?;
        stage.entries += 1;
        Ok(Reply::Accepted)
    }

    fn begin_file(&mut self, path: &Path, length: u64, executable: bool) -> io::Result<Reply> {
        let sync = self.sync.as_mut().ok_or(io::ErrorKind::InvalidInput)?;
        let stage = sync.stage.as_mut().ok_or(io::ErrorKind::InvalidInput)?;
        if stage.failed {
            return Err(io::ErrorKind::InvalidData.into());
        }
        if stage.file.is_some()
            || length > MAX_SKILL_BYTES.saturating_sub(stage.bytes)
            || length > MAX_SYNC_BYTES.saturating_sub(sync.bytes)
        {
            return Err(io::ErrorKind::FileTooLarge.into());
        }
        let (parent, leaf) = stage_parent(stage, path)?;
        parent.verify()?;
        let file = File::from(rustix::fs::openat(
            parent.descriptor(),
            leaf,
            OFlags::WRONLY | OFlags::CREATE | OFlags::EXCL | OFlags::NOFOLLOW | OFlags::CLOEXEC,
            Mode::from_raw_mode(0o600),
        )?);
        stage.entries += 1;
        stage.bytes += length;
        sync.bytes += length;
        stage.file = Some(PendingFile {
            file,
            length,
            received: 0,
            executable,
        });
        Ok(Reply::Accepted)
    }

    fn chunk(&mut self, offset: u64, encoded: &str) -> io::Result<Reply> {
        if encoded.len() > MAX_SKILL_CHUNK_BYTES.div_ceil(3) * 4 {
            return Err(io::ErrorKind::InvalidInput.into());
        }
        let received = self
            .stage()?
            .file
            .as_ref()
            .ok_or(io::ErrorKind::InvalidInput)?
            .received;
        if offset != received {
            return Err(io::ErrorKind::InvalidInput.into());
        }
        let bytes = base64::engine::general_purpose::STANDARD
            .decode(encoded)
            .map_err(|_| io::ErrorKind::InvalidInput)?;
        self.append(offset, &bytes)
    }

    fn append(&mut self, offset: u64, bytes: &[u8]) -> io::Result<Reply> {
        let pending = self
            .stage()?
            .file
            .as_mut()
            .ok_or(io::ErrorKind::InvalidInput)?;
        if offset != pending.received
            || bytes.is_empty()
            || bytes.len() > MAX_SKILL_CHUNK_BYTES
            || bytes.len() as u64 > pending.length.saturating_sub(pending.received)
        {
            return Err(io::ErrorKind::InvalidInput.into());
        }
        pending.file.write_all_at(bytes, offset)?;
        pending.received += bytes.len() as u64;
        Ok(Reply::Accepted)
    }

    fn end_file(&mut self) -> io::Result<Reply> {
        let stage = self.stage()?;
        let pending = stage.file.as_ref().ok_or(io::ErrorKind::InvalidInput)?;
        if pending.received != pending.length {
            return Err(io::ErrorKind::InvalidData.into());
        }
        rustix::fs::fchmod(
            &pending.file,
            Mode::from_raw_mode(if pending.executable { 0o700 } else { 0o600 }),
        )?;
        stage.file = None;
        Ok(Reply::Accepted)
    }

    fn publish(&mut self, arbitration: &Arbitration) -> io::Result<Reply> {
        self.publish_with_limit(arbitration, MAX_CACHE_BYTES)
    }

    fn publish_with_limit(
        &mut self,
        arbitration: &Arbitration,
        byte_limit: u64,
    ) -> io::Result<Reply> {
        self.publish_with_hook(arbitration, byte_limit, || {})
    }

    fn publish_with_hook(
        &mut self,
        arbitration: &Arbitration,
        byte_limit: u64,
        before_commit: impl FnOnce(),
    ) -> io::Result<Reply> {
        let sync = self.sync.as_mut().ok_or(io::ErrorKind::InvalidInput)?;
        let stage = sync.stage.as_ref().ok_or(io::ErrorKind::InvalidInput)?;
        if stage.failed {
            return Err(io::ErrorKind::InvalidData.into());
        }
        if stage.file.is_some() {
            return Err(io::ErrorKind::InvalidInput.into());
        }
        sync.owner.verify()?;
        stage.data.verify()?;
        let stage_directory = sync.owner.child(OsStr::new(&stage.name))?;
        write_new(&stage_directory, SIZE, stage.bytes.to_string().as_bytes())?;
        let reservations = plan_prune(
            &sync.owner,
            &stage_directory,
            &stage.name,
            &stage.version,
            stage.bytes,
            byte_limit,
        )?;
        before_commit();
        let mut rollback_failed = false;
        let mut publication_collision = false;
        #[cfg(any(target_os = "linux", target_os = "macos"))]
        let moved = arbitration.with_grant(|| {
            let mut retired_count = 0;
            let result =
                retire_versions(&sync.owner, &reservations, &mut retired_count).and_then(|()| {
                    let renamed = rustix::fs::renameat_with(
                        sync.owner.descriptor(),
                        stage.name.as_str(),
                        sync.owner.descriptor(),
                        stage.version.as_str(),
                        rustix::fs::RenameFlags::NOREPLACE,
                    );
                    publication_collision = renamed == Err(rustix::io::Errno::EXIST);
                    renamed.map_err(Into::into)
                });
            if result.is_err() {
                let mut rollback_error = None;
                for (name, retired) in reservations[..retired_count].iter().rev() {
                    if let Err(error) = rustix::fs::renameat_with(
                        sync.owner.descriptor(),
                        retired.as_str(),
                        sync.owner.descriptor(),
                        name.as_os_str(),
                        rustix::fs::RenameFlags::NOREPLACE,
                    ) {
                        rollback_error.get_or_insert(error);
                    }
                }
                if let Some(error) = rollback_error {
                    rollback_failed = true;
                    return Err(io::Error::other(format!(
                        "failed to restore a retired Skill version: {error}"
                    )));
                }
            }
            result
        });
        #[cfg(not(any(target_os = "linux", target_os = "macos")))]
        let moved: io::Result<()> = Err(io::ErrorKind::Unsupported.into());
        // Cleanup can be slow, so it stays outside the grant. A committed
        // replacement is retained for the rest of this sync, and the next
        // sync recovers pending journals before it can retire that proof.
        if !rollback_failed {
            for (_, retired) in &reservations {
                if moved.is_ok() {
                    let _ = cleanup_prune_item(&sync.owner, retired);
                } else {
                    let _ = remove_intent(&sync.owner, retired);
                }
            }
        }
        match moved {
            Ok(()) => {
                let stage = sync.stage.take().expect("stage is present");
                // The published version is already visible. A leftover intent
                // is harmless and will be removed on the next sync.
                let _ = remove_intent(&sync.owner, &stage.name);
                let lease = Arc::new(stage.lease);
                self.shared_leases.insert(
                    (sync.authority.clone(), stage.version.clone()),
                    Arc::downgrade(&lease),
                );
                sync.retained.insert(stage.version.clone(), lease);
                Ok(Reply::Published {
                    package: PathBuf::from(CACHE)
                        .join(&sync.authority)
                        .join(stage.version)
                        .join("data"),
                })
            }
            Err(error) if publication_collision && error.kind() == io::ErrorKind::AlreadyExists => {
                self.abort()?;
                Ok(Reply::VersionExists)
            }
            Err(error) => Err(error),
        }
    }

    fn stage(&mut self) -> io::Result<&mut Stage> {
        let stage = self
            .sync
            .as_mut()
            .and_then(|sync| sync.stage.as_mut())
            .ok_or(io::ErrorKind::InvalidInput)?;
        if stage.failed {
            return Err(io::ErrorKind::InvalidData.into());
        }
        Ok(stage)
    }

    fn abort(&mut self) -> io::Result<()> {
        if let Some(sync) = &mut self.sync
            && let Some(stage) = sync.stage.take()
        {
            cleanup_work_item(&sync.owner, &stage.name)?;
        }
        Ok(())
    }
}

impl Drop for Transfer {
    fn drop(&mut self) {
        let _ = self.abort();
    }
}

fn stage_parent<'a>(stage: &Stage, path: &'a Path) -> io::Result<(PackageDirectory, &'a OsStr)> {
    if stage.entries >= MAX_PACKAGE_ENTRIES || !valid_package_path(path) {
        return Err(io::ErrorKind::InvalidInput.into());
    }
    let parent = stage.data.descend(path.parent().unwrap_or(Path::new("")))?;
    Ok((parent, path.file_name().ok_or(io::ErrorKind::InvalidInput)?))
}

pub(super) fn ensure_directory(
    parent: &PackageDirectory,
    name: &OsStr,
) -> io::Result<(PackageDirectory, bool)> {
    parent.verify()?;
    let created = match rustix::fs::mkdirat(parent.descriptor(), name, Mode::from_raw_mode(0o700)) {
        Ok(()) => true,
        Err(rustix::io::Errno::EXIST) => false,
        Err(error) => return Err(error.into()),
    };
    Ok((parent.child(name)?, created))
}

/// Move the matching package out of view. The caller owns cleanup and the intent.
pub(super) fn retire_package(
    collection: &PackageDirectory,
    leaf: &OsStr,
    agents: &PackageDirectory,
    retirement: &str,
    expected: &str,
    instruction_revision: Option<&str>,
    arbitration: &Arbitration,
) -> io::Result<(PackageDirectory, String)> {
    arbitration.check_grant()?;
    let retired = ensure_owned(agents, OsStr::new(retirement))?;
    let name = reserve_work(&retired, ".stage-")?;
    let result = arbitration.with_grant(|| {
        collection.verify()?;
        retired.verify()?;
        let stamp = collection.entry_metadata(Path::new(leaf))?;
        if !stamp.is_directory || stamp.revision != expected {
            return Err(io::ErrorKind::AlreadyExists.into());
        }
        let mut readonly = None;
        if let Some(expected) = instruction_revision {
            let package = collection.child(leaf)?;
            let instructions = package.entry_metadata(Path::new("SKILL.md"))?;
            if !instructions.is_file
                || instructions.revision != expected
                || package.entry_metadata(Path::new(""))?.revision != stamp.revision
            {
                return Err(io::ErrorKind::AlreadyExists.into());
            }
            // Moving a directory to another parent updates its `..` link on Linux.
            if stamp.mode & 0o200 == 0 {
                rustix::fs::fchmod(
                    package.descriptor(),
                    Mode::from_raw_mode(stamp.mode | 0o200),
                )?;
                readonly = Some(package);
            }
        }
        if let Err(error) = rustix::fs::renameat_with(
            collection.descriptor(),
            leaf,
            retired.descriptor(),
            name.as_str(),
            rustix::fs::RenameFlags::NOREPLACE,
        ) {
            if let Some(package) = readonly {
                rustix::fs::fchmod(package.descriptor(), Mode::from_raw_mode(stamp.mode))?;
            }
            return Err(error.into());
        }
        Ok(())
    });
    if let Err(error) = result {
        remove_intent(&retired, &name)?;
        return Err(error);
    }
    Ok((retired, name))
}

fn ensure_selected_collection(path: &Path) -> io::Result<PackageDirectory> {
    if !rustx_execution_protocol::is_normalized_absolute_path(path) {
        return Err(io::ErrorKind::InvalidInput.into());
    }
    let mut ancestor = path;
    let mut missing = Vec::new();
    let mut directory = loop {
        match PackageDirectory::open(ancestor) {
            Ok(directory) => break directory,
            Err(error) if error.kind() == io::ErrorKind::NotFound => {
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
    };
    for name in missing.iter().rev() {
        directory = ensure_directory(&directory, name)?.0;
    }
    Ok(directory)
}

// The collection initializer lock serializes this protocol for both levels.
// The intent is created before the stage and survives until after publication.
fn ensure_owned(parent: &PackageDirectory, name: &OsStr) -> io::Result<PackageDirectory> {
    let name_text = name.to_str().ok_or(io::ErrorKind::InvalidInput)?;
    let stage = format!(".init-{name_text}");
    let intent = format!("{stage}{INTENT_SUFFIX}");
    match parent.child(name) {
        Ok(directory) => {
            // A final name is never recovered based on an intent: it must
            // already have its complete marker before it became visible.
            verify_marker(&directory, MARKER)?;
            match verify_intent(parent, &intent) {
                Ok(()) => cleanup_work_item(parent, &stage)?,
                Err(error) if error.kind() == io::ErrorKind::NotFound => {}
                Err(error) => return Err(error),
            }
            return Ok(directory);
        }
        Err(error) if error.kind() == io::ErrorKind::NotFound => {}
        Err(error) => return Err(error),
    }
    match verify_intent(parent, &intent) {
        Ok(()) => {
            // An incomplete marker or directory is safe to discard only
            // because the preexisting intent owns this private stage.
            cleanup_work_item(parent, &stage)?;
        }
        Err(error) if error.kind() == io::ErrorKind::NotFound => {}
        Err(error) => return Err(error),
    }
    parent.verify()?;
    match rustix::fs::statat(
        parent.descriptor(),
        stage.as_str(),
        AtFlags::SYMLINK_NOFOLLOW,
    ) {
        Ok(_) => return Err(io::ErrorKind::AlreadyExists.into()),
        Err(rustix::io::Errno::NOENT) => {}
        Err(error) => return Err(error.into()),
    }
    open_new(parent, &intent)?;
    rustix::fs::mkdirat(
        parent.descriptor(),
        stage.as_str(),
        Mode::from_raw_mode(0o700),
    )?;
    let directory = parent.child(OsStr::new(&stage))?;
    write_new(&directory, MARKER, MARKER_CONTENT)?;
    directory.verify()?;
    parent.verify()?;
    #[cfg(any(target_os = "linux", target_os = "macos"))]
    rustix::fs::renameat_with(
        parent.descriptor(),
        stage.as_str(),
        parent.descriptor(),
        name,
        rustix::fs::RenameFlags::NOREPLACE,
    )?;
    #[cfg(not(any(target_os = "linux", target_os = "macos")))]
    return Err(io::ErrorKind::Unsupported.into());
    remove_intent(parent, &stage)?;
    parent.child(name)
}

// The caller holds the collection initializer throughout. Read a whole page
// before any rename/unlink, then resume strictly past its final name. Neither
// raw directory offsets nor a live readdir stream survive our own mutations.
fn visit_cache_names(
    cache: &PackageDirectory,
    mut visit: impl FnMut(&str) -> io::Result<()>,
) -> io::Result<()> {
    const PAGE: usize = 128;
    let mut after = None;
    loop {
        let mut names = cache.names_after(after.as_deref(), PAGE)?;
        for name in &names {
            visit(name)?;
        }
        if names.len() < PAGE {
            return cache.verify();
        }
        after = names.pop();
    }
}

// Interrupted initializations for a different authority must not accumulate
// indefinitely when later syncs choose other authorities.
fn cleanup_owner_initializations(cache: &PackageDirectory) -> io::Result<()> {
    visit_cache_names(cache, |text| {
        if let Some(stage) = text.strip_suffix(INTENT_SUFFIX)
            && stage.strip_prefix(".init-").is_some_and(valid_cache_id)
        {
            // cleanup_work_item verifies the complete intent before deletion.
            cleanup_work_item(cache, stage)?;
        }
        Ok(())
    })
}

fn open_new(directory: &PackageDirectory, name: &str) -> io::Result<File> {
    directory.verify()?;
    Ok(File::from(rustix::fs::openat(
        directory.descriptor(),
        name,
        OFlags::RDWR | OFlags::CREATE | OFlags::EXCL | OFlags::NOFOLLOW | OFlags::CLOEXEC,
        Mode::from_raw_mode(0o600),
    )?))
}

fn open_existing(directory: &PackageDirectory, name: &str) -> io::Result<File> {
    directory.verify()?;
    let file = File::from(rustix::fs::openat(
        directory.descriptor(),
        name,
        OFlags::RDWR | OFlags::NOFOLLOW | OFlags::CLOEXEC,
        Mode::empty(),
    )?);
    if !file.metadata()?.is_file() {
        return Err(io::ErrorKind::PermissionDenied.into());
    }
    Ok(file)
}

fn write_new(directory: &PackageDirectory, name: &str, bytes: &[u8]) -> io::Result<()> {
    open_new(directory, name)?.write_all(bytes)
}

fn verify_marker(directory: &PackageDirectory, name: &str) -> io::Result<()> {
    let mut marker = directory.file(Path::new(name))?;
    let mut content = Vec::new();
    Read::by_ref(&mut marker)
        .take(128)
        .read_to_end(&mut content)?;
    if content != MARKER_CONTENT {
        return Err(io::ErrorKind::PermissionDenied.into());
    }
    Ok(())
}

fn version_size(directory: &PackageDirectory) -> io::Result<u64> {
    let mut file = directory.file(Path::new(SIZE))?;
    let mut size = String::new();
    Read::by_ref(&mut file).take(32).read_to_string(&mut size)?;
    let size: u64 = size.parse().map_err(|_| io::ErrorKind::InvalidData)?;
    if size > MAX_SKILL_BYTES {
        return Err(io::ErrorKind::InvalidData.into());
    }
    Ok(size)
}

fn lock_authority(owner: &PackageDirectory) -> io::Result<Option<File>> {
    owner.verify()?;
    let file = File::from(rustix::fs::openat(
        owner.descriptor(),
        AUTHORITY_LOCK,
        OFlags::RDWR | OFlags::CREATE | OFlags::NOFOLLOW | OFlags::CLOEXEC,
        Mode::from_raw_mode(0o600),
    )?);
    if !file.metadata()?.is_file() {
        return Err(io::ErrorKind::PermissionDenied.into());
    }
    match rustix::fs::flock(&file, FlockOperation::NonBlockingLockExclusive) {
        Ok(()) => Ok(Some(file)),
        Err(rustix::io::Errno::AGAIN) => Ok(None),
        Err(error) => Err(error.into()),
    }
}

// The collection initializer stays locked through eviction and new-owner
// creation. A resumed sync cannot reopen an authority while it is retired.
fn make_authority_room(cache: &PackageDirectory, requested: &str, limit: usize) -> io::Result<()> {
    let mut remaining = 0usize;
    let mut present = false;
    cache.visit_names(|name| {
        if name.to_str().is_some_and(valid_cache_id) {
            remaining += 1;
            present |= name == OsStr::new(requested);
        }
        Ok(())
    })?;
    if remaining < limit || present {
        return Ok(());
    }
    visit_cache_names(cache, |name| {
        if remaining >= limit
            && valid_cache_id(name)
            && retire_inactive_authority(cache, OsStr::new(name))?
        {
            remaining -= 1;
        }
        Ok(())
    })?;
    if remaining < limit {
        return Ok(());
    }
    Err(io::Error::new(
        io::ErrorKind::FileTooLarge,
        "live or unowned User Skill authorities exhaust the cache bound",
    ))
}

fn retire_inactive_authority(cache: &PackageDirectory, name: &OsStr) -> io::Result<bool> {
    let Ok(owner) = cache.child(name) else {
        return Ok(false);
    };
    if verify_marker(&owner, MARKER).is_err() {
        return Ok(false);
    }
    let Some(_lock) = lock_authority(&owner)? else {
        return Ok(false);
    };
    recover_pruning(&owner)?;
    cleanup_stages(&owner)?;
    for child in owner.names(MAX_CACHE_VERSIONS * 2 + 4)? {
        let Some(text) = child.to_str() else {
            return Ok(false);
        };
        if matches!(text, MARKER | AUTHORITY_LOCK) {
            continue;
        }
        let version = valid_cache_id(text);
        if !version && !stage_name(text) {
            return Ok(false);
        }
        let Ok(directory) = owner.child(child.as_os_str()) else {
            return Ok(false);
        };
        if verify_marker(&directory, VERSION_MARKER).is_err() {
            return Ok(false);
        }
        if version {
            let Ok(lease) = open_existing(&directory, LEASE) else {
                return Ok(false);
            };
            // Retain and Publish both require the authority lock. Until we
            // drop it, a version that has no lease cannot acquire one.
            match rustix::fs::flock(&lease, FlockOperation::NonBlockingLockExclusive) {
                Ok(()) => {}
                Err(rustix::io::Errno::AGAIN) => return Ok(false),
                Err(error) => return Err(error.into()),
            }
        }
    }
    owner.verify()?;
    cache.verify()?;
    let retired = mark_retired(cache, name)?;
    cleanup_retired_authority(cache, OsStr::new(&retired))?;
    Ok(true)
}

fn mark_retired(cache: &PackageDirectory, name: &OsStr) -> io::Result<String> {
    let authority = name.to_str().ok_or(io::ErrorKind::InvalidInput)?;
    let retired = format!("{RETIRED_PREFIX}{authority}");
    #[cfg(any(target_os = "linux", target_os = "macos"))]
    rustix::fs::renameat_with(
        cache.descriptor(),
        name,
        cache.descriptor(),
        retired.as_str(),
        rustix::fs::RenameFlags::NOREPLACE,
    )?;
    #[cfg(not(any(target_os = "linux", target_os = "macos")))]
    return Err(io::ErrorKind::Unsupported.into());
    Ok(retired)
}

fn cleanup_retired_authorities(cache: &PackageDirectory) -> io::Result<()> {
    visit_cache_names(cache, |name| {
        if name
            .strip_prefix(RETIRED_PREFIX)
            .is_some_and(valid_cache_id)
        {
            cleanup_retired_authority(cache, OsStr::new(name))?;
        }
        Ok(())
    })
}

fn cleanup_retired_authority(cache: &PackageDirectory, name: &OsStr) -> io::Result<()> {
    let retired = cache.child(name)?;
    let children = retired.names(MAX_CACHE_VERSIONS * 2 + 4)?;
    match verify_marker(&retired, MARKER) {
        Ok(()) => {
            for child in children {
                let text = child.to_str().ok_or(io::ErrorKind::InvalidData)?;
                match text {
                    MARKER => {}
                    AUTHORITY_LOCK => {
                        rustix::fs::unlinkat(retired.descriptor(), text, AtFlags::empty())?;
                    }
                    _ if valid_cache_id(text) || stage_name(text) => {
                        // A prior cleanup may have removed a child marker.
                        // The enclosing authority's marker owns the retirement.
                        remove_tree(&retired, child.as_os_str(), &mut (MAX_PACKAGE_ENTRIES + 5))?;
                    }
                    _ => return Err(io::ErrorKind::PermissionDenied.into()),
                }
            }
            retired.verify()?;
            rustix::fs::unlinkat(retired.descriptor(), MARKER, AtFlags::empty())?;
        }
        // The last step of an interrupted cleanup can leave an empty
        // reserved directory. No child is removed without an ownership marker.
        Err(error) if error.kind() == io::ErrorKind::NotFound && children.is_empty() => {}
        Err(error) => return Err(error),
    }
    cache.verify()?;
    rustix::fs::unlinkat(cache.descriptor(), name, AtFlags::REMOVEDIR)?;
    Ok(())
}

/// Plan eviction of oldest unleased versions when a package would exceed the
/// per-authority retention bound. The caller holds the authority lock, so a
/// version found unleased cannot acquire a new lease during publication.
fn plan_prune(
    owner: &PackageDirectory,
    stage: &PackageDirectory,
    stage_name: &str,
    version: &str,
    incoming: u64,
    byte_limit: u64,
) -> io::Result<Vec<(PathBuf, String)>> {
    let mut versions = Vec::new();
    let mut bytes = 0u64;
    for name in owner.names(MAX_CACHE_VERSIONS * 2 + 4)? {
        let Some(text) = name.to_str() else { continue };
        if !valid_cache_id(text) {
            continue;
        }
        let directory = owner.child(name.as_os_str())?;
        verify_marker(&directory, VERSION_MARKER)?;
        let size = version_size(&directory)?;
        bytes = bytes.checked_add(size).ok_or(io::ErrorKind::FileTooLarge)?;
        let modified = directory.file(Path::new(SIZE))?.metadata()?.modified()?;
        versions.push((modified, name, size));
    }
    versions.sort_by_key(|(modified, _, _)| *modified);
    let mut count = versions.len();
    let mut selected = Vec::new();
    for (_, name, size) in versions {
        if count < MAX_CACHE_VERSIONS && bytes.saturating_add(incoming) <= byte_limit {
            break;
        }
        let directory = owner.child(name.as_os_str())?;
        let lease = open_existing(&directory, LEASE)?;
        match rustix::fs::flock(&lease, FlockOperation::NonBlockingLockExclusive) {
            Ok(()) => {
                selected.push(name);
                bytes -= size;
                count -= 1;
            }
            Err(rustix::io::Errno::AGAIN) => {}
            Err(error) => return Err(error.into()),
        }
    }
    if count >= MAX_CACHE_VERSIONS || bytes.saturating_add(incoming) > byte_limit {
        return Err(io::Error::new(
            io::ErrorKind::FileTooLarge,
            "live User Skill versions exhaust the cache bound",
        ));
    }
    // Reserve every cleanup intent before retiring any version.
    let mut reservations = Vec::new();
    let (_, stage_inode) = directory_identity(stage)?;
    verify_intent(stage, &publication_name(stage_name)?)?;
    for original in &selected {
        let token = stage_name
            .strip_prefix(".stage-")
            .ok_or(io::ErrorKind::InvalidInput)?;
        let original = original.to_str().ok_or(io::ErrorKind::InvalidInput)?;
        let name = format!(".prune-{token}-{version}-{original}-{stage_inode:x}");
        match reserve_prune(owner, stage, &name) {
            Ok(name) => reservations.push(name),
            Err(error) => {
                for name in &reservations {
                    remove_intent(owner, name)?;
                }
                return Err(error);
            }
        }
    }
    Ok(selected.into_iter().zip(reservations).collect())
}

// The caller holds the mutation grant across these namespace transitions and
// the new version's publication; recursive cleanup happens afterward.
fn retire_versions(
    owner: &PackageDirectory,
    reservations: &[(PathBuf, String)],
    retired_count: &mut usize,
) -> io::Result<()> {
    for (name, retired) in reservations {
        #[cfg(any(target_os = "linux", target_os = "macos"))]
        let renamed = rustix::fs::renameat_with(
            owner.descriptor(),
            name.as_os_str(),
            owner.descriptor(),
            retired.as_str(),
            rustix::fs::RenameFlags::NOREPLACE,
        );
        #[cfg(not(any(target_os = "linux", target_os = "macos")))]
        let renamed: Result<(), rustix::io::Errno> = Err(rustix::io::Errno::NOTSUP);
        renamed?;
        *retired_count += 1;
    }
    Ok(())
}

#[cfg(test)]
fn prune(owner: &PackageDirectory, incoming: u64, byte_limit: u64) -> io::Result<()> {
    let name = reserve_work(owner, ".stage-")?;
    rustix::fs::mkdirat(
        owner.descriptor(),
        name.as_str(),
        Mode::from_raw_mode(0o700),
    )?;
    let stage = owner.child(OsStr::new(&name))?;
    write_new(&stage, VERSION_MARKER, MARKER_CONTENT)?;
    open_new(&stage, &publication_name(&name)?)?;
    let result = (|| {
        let reservations = plan_prune(owner, &stage, &name, &"f".repeat(64), incoming, byte_limit)?;
        retire_versions(owner, &reservations, &mut 0)?;
        for (_, retired) in &reservations {
            cleanup_prune_item(owner, retired)?;
        }
        Ok(())
    })();
    cleanup_work_item(owner, &name)?;
    result
}

// The reserved name and zero-length regular file form an atomic journal
// intent; stage publication is proved separately by its publication ID.
fn reserve_prune(
    owner: &PackageDirectory,
    stage: &PackageDirectory,
    name: &str,
) -> io::Result<String> {
    owner.verify()?;
    stage.verify()?;
    match rustix::fs::statat(owner.descriptor(), name, AtFlags::SYMLINK_NOFOLLOW) {
        Ok(_) => return Err(io::ErrorKind::AlreadyExists.into()),
        Err(rustix::io::Errno::NOENT) => {}
        Err(error) => return Err(error.into()),
    }
    open_new(owner, &format!("{name}{INTENT_SUFFIX}"))?;
    Ok(name.to_owned())
}

// Reserve a random work name with an ownership intent before creating or
// moving any directory there. Only complete intents authorize cleanup.
fn reserve_work(owner: &PackageDirectory, prefix: &str) -> io::Result<String> {
    let mut random = [0u8; 16];
    getrandom::fill(&mut random).map_err(io::Error::other)?;
    let mut name = prefix.to_owned();
    for byte in random {
        use std::fmt::Write as _;
        write!(&mut name, "{byte:02x}").expect("writing to String");
    }
    owner.verify()?;
    match rustix::fs::statat(owner.descriptor(), name.as_str(), AtFlags::SYMLINK_NOFOLLOW) {
        Ok(_) => return Err(io::ErrorKind::AlreadyExists.into()),
        Err(rustix::io::Errno::NOENT) => {}
        Err(error) => return Err(error.into()),
    }
    // Creation itself is the complete intent, so a crash cannot leave a
    // partially written reservation that recovery cannot recognize.
    open_new(owner, &format!("{name}{INTENT_SUFFIX}"))?;
    Ok(name)
}

pub(super) fn remove_intent(owner: &PackageDirectory, name: &str) -> io::Result<()> {
    owner.verify()?;
    rustix::fs::unlinkat(
        owner.descriptor(),
        format!("{name}{INTENT_SUFFIX}").as_str(),
        AtFlags::empty(),
    )?;
    Ok(())
}

fn verify_intent(owner: &PackageDirectory, name: &str) -> io::Result<()> {
    let intent = owner.file(Path::new(name))?;
    let metadata = intent.metadata()?;
    if !metadata.is_file() || metadata.len() != 0 {
        return Err(io::ErrorKind::PermissionDenied.into());
    }
    Ok(())
}

fn cleanup_work_item(owner: &PackageDirectory, name: &str) -> io::Result<()> {
    verify_intent(owner, &format!("{name}{INTENT_SUFFIX}"))?;
    match rustix::fs::statat(owner.descriptor(), name, AtFlags::SYMLINK_NOFOLLOW) {
        Ok(_) => remove_tree(owner, OsStr::new(name), &mut (MAX_PACKAGE_ENTRIES + 5))?,
        Err(rustix::io::Errno::NOENT) => {}
        Err(error) => return Err(error.into()),
    }
    remove_intent(owner, name)
}

fn cleanup_stages(owner: &PackageDirectory) -> io::Result<()> {
    for name in owner.names(MAX_CACHE_VERSIONS * 2 + 4)? {
        let Some(text) = name.to_str() else { continue };
        let Some(work) = text.strip_suffix(INTENT_SUFFIX) else {
            continue;
        };
        if !stage_name(work) {
            continue;
        }
        // Do not claim unmarked files or directories left by another actor.
        if verify_intent(owner, text).is_ok() {
            cleanup_work_item(owner, work)?;
        }
    }
    Ok(())
}

fn stage_name(name: &str) -> bool {
    work_name(name, ".stage-")
}

fn publication_name(stage: &str) -> io::Result<String> {
    if !stage_name(stage) {
        return Err(io::ErrorKind::InvalidInput.into());
    }
    Ok(format!(".publication-{}", &stage[".stage-".len()..]))
}

fn directory_identity(directory: &PackageDirectory) -> io::Result<(u64, u64)> {
    let metadata = File::from(directory.descriptor().try_clone()?).metadata()?;
    Ok((metadata.dev(), metadata.ino()))
}

// Device IDs can change between mounts. The journal and replacement must
// share their current device; only the staged inode persists across reopen.
fn same_stage_directory(stage_inode: u64, directory: (u64, u64), journal_device: u64) -> bool {
    directory == (journal_device, stage_inode)
}

// Decode only the names that this implementation can have reserved.
fn prune_parts(name: &str) -> Option<(&str, &str, &str, u64)> {
    let mut parts = name.strip_prefix(".prune-")?.split('-');
    let token = parts.next()?;
    let replacement = parts.next()?;
    let original = parts.next()?;
    let inode = u64::from_str_radix(parts.next()?, 16).ok()?;
    if parts.next().is_some()
        || !work_name(&format!(".stage-{token}"), ".stage-")
        || !valid_cache_id(replacement)
        || !valid_cache_id(original)
    {
        return None;
    }
    Some((token, replacement, original, inode))
}

fn cleanup_prune_item(owner: &PackageDirectory, name: &str) -> io::Result<()> {
    verify_intent(owner, &format!("{name}{INTENT_SUFFIX}"))?;
    let directory = match owner.child(OsStr::new(name)) {
        Ok(directory) => directory,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return remove_intent(owner, name),
        Err(error) => return Err(error),
    };
    let children = directory.names(MAX_PACKAGE_ENTRIES + 4)?;
    match verify_marker(&directory, VERSION_MARKER) {
        Ok(()) => {
            // Keep the ownership marker until all other entries are gone.
            // An interrupted cleanup can then safely resume.
            let mut remaining = MAX_PACKAGE_ENTRIES + 4;
            for entry in children {
                if entry == Path::new(VERSION_MARKER) {
                    continue;
                }
                if remaining == 0 {
                    return Err(io::ErrorKind::FileTooLarge.into());
                }
                remaining -= 1;
                let metadata = rustix::fs::statat(
                    directory.descriptor(),
                    entry.as_os_str(),
                    AtFlags::SYMLINK_NOFOLLOW,
                )?;
                if rustix::fs::FileType::from_raw_mode(metadata.st_mode)
                    == rustix::fs::FileType::Directory
                {
                    remove_tree(&directory, entry.as_os_str(), &mut remaining)?;
                } else {
                    rustix::fs::unlinkat(
                        directory.descriptor(),
                        entry.as_os_str(),
                        AtFlags::empty(),
                    )?;
                }
            }
            directory.verify()?;
            rustix::fs::unlinkat(directory.descriptor(), VERSION_MARKER, AtFlags::empty())?;
        }
        Err(error) if error.kind() == io::ErrorKind::NotFound && children.is_empty() => {}
        Err(error) => return Err(error),
    }
    owner.verify()?;
    rustix::fs::unlinkat(owner.descriptor(), name, AtFlags::REMOVEDIR)?;
    remove_intent(owner, name)
}

// Resolve every retirement before deleting any unfinished stage or considering
// authority retirement. Publication evidence moves with the staged directory.
fn recover_pruning(owner: &PackageDirectory) -> io::Result<()> {
    for entry in owner.names(MAX_CACHE_VERSIONS * 2 + 4)? {
        let Some(intent) = entry.to_str() else {
            continue;
        };
        let Some(name) = intent.strip_suffix(INTENT_SUFFIX) else {
            continue;
        };
        let Some((token, replacement, original, inode)) = prune_parts(name) else {
            continue;
        };
        verify_intent(owner, intent)?;
        let journal = owner.file(Path::new(intent))?.metadata()?;
        // A destination may collide while the staged inode still exists.
        // Only the stage-to-final rename removes the authorized stage name.
        let stage_absent = match rustix::fs::statat(
            owner.descriptor(),
            format!(".stage-{token}").as_str(),
            AtFlags::SYMLINK_NOFOLLOW,
        ) {
            Ok(_) => false,
            Err(rustix::io::Errno::NOENT) => true,
            Err(error) => return Err(error.into()),
        };
        let committed =
            match rustix::fs::statat(owner.descriptor(), replacement, AtFlags::SYMLINK_NOFOLLOW) {
                Ok(metadata)
                    if rustix::fs::FileType::from_raw_mode(metadata.st_mode)
                        != rustix::fs::FileType::Directory =>
                {
                    false
                }
                Ok(_) => {
                    let directory = owner.child(OsStr::new(replacement))?;
                    if same_stage_directory(inode, directory_identity(&directory)?, journal.dev()) {
                        match verify_intent(&directory, &format!(".publication-{token}")) {
                            Ok(()) => true,
                            Err(error) if error.kind() == io::ErrorKind::NotFound => false,
                            Err(error) => return Err(error),
                        }
                    } else {
                        false
                    }
                }
                Err(rustix::io::Errno::NOENT) => false,
                Err(error) => return Err(error.into()),
            };
        if committed && !stage_absent {
            return Err(io::ErrorKind::PermissionDenied.into());
        }
        if committed {
            cleanup_prune_item(owner, name)?;
        } else {
            match rustix::fs::statat(owner.descriptor(), name, AtFlags::SYMLINK_NOFOLLOW) {
                Ok(_) => {
                    let retired = owner.child(OsStr::new(name))?;
                    verify_marker(&retired, VERSION_MARKER)?;
                    #[cfg(any(target_os = "linux", target_os = "macos"))]
                    rustix::fs::renameat_with(
                        owner.descriptor(),
                        name,
                        owner.descriptor(),
                        original,
                        rustix::fs::RenameFlags::NOREPLACE,
                    )?;
                    #[cfg(not(any(target_os = "linux", target_os = "macos")))]
                    return Err(io::ErrorKind::Unsupported.into());
                }
                Err(rustix::io::Errno::NOENT) => {}
                Err(error) => return Err(error.into()),
            }
            remove_intent(owner, name)?;
        }
    }
    Ok(())
}

fn work_name(name: &str, prefix: &str) -> bool {
    name.strip_prefix(prefix).is_some_and(|suffix| {
        suffix.len() == 32
            && suffix
                .bytes()
                .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte))
    })
}

fn remove_tree(parent: &PackageDirectory, name: &OsStr, remaining: &mut usize) -> io::Result<()> {
    let directory = parent.child(name)?;
    for entry in directory.names(*remaining)? {
        if *remaining == 0 {
            return Err(io::ErrorKind::FileTooLarge.into());
        }
        *remaining -= 1;
        let leaf = entry.as_os_str();
        let metadata = rustix::fs::statat(directory.descriptor(), leaf, AtFlags::SYMLINK_NOFOLLOW)?;
        if rustix::fs::FileType::from_raw_mode(metadata.st_mode) == rustix::fs::FileType::Directory
        {
            remove_tree(&directory, leaf, remaining)?;
        } else {
            rustix::fs::unlinkat(directory.descriptor(), leaf, AtFlags::empty())?;
        }
    }
    parent.verify()?;
    rustix::fs::unlinkat(parent.descriptor(), name, AtFlags::REMOVEDIR)?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use rustx_execution_protocol::DecimalU64;
    use std::fs;
    use std::os::unix::fs::PermissionsExt;

    fn authority() -> String {
        "a".repeat(64)
    }

    #[test]
    fn plug641_p3_forged_or_released_ref_is_refused() {
        let home = tempfile::tempdir().unwrap();
        let root = home.path().join("rustx");
        let arbitration = Arbitration::new();
        let mut transfer = Transfer::for_plugins();
        let mut reference = ClientPluginRef {
            authority: authority(),
            cache_key: version('b'),
            lease: "00000000-0000-4000-8000-000000000001".parse().unwrap(),
        };
        call(
            &mut transfer,
            &root,
            &arbitration,
            Request::BeginSync {
                authority: reference.authority.clone(),
            },
        )
        .unwrap();
        transfer.begin_package(&reference.cache_key).unwrap();
        transfer
            .entries(
                &[batch_file(
                    "plugin.json",
                    br#"{"name":"fixture","version":"1"}"#,
                    false,
                )],
                &arbitration,
            )
            .unwrap();
        call(
            &mut transfer,
            &root,
            &arbitration,
            Request::PublishPlugin {
                name: "fixture".into(),
                version: Some("1".into()),
                denied_paths: Vec::new(),
            },
        )
        .unwrap();
        let leases = transfer.plugin_leases();
        assert!(Transfer::plugin_root(&leases, &root, &reference).is_err());
        transfer.end_sync(Some(reference.lease)).unwrap();
        let (directory, _, process_lease) =
            Transfer::plugin_root(&leases, &root, &reference).unwrap();
        let forged = ClientPluginRef {
            cache_key: version('c'),
            ..reference.clone()
        };
        assert!(Transfer::plugin_root(&leases, &root, &forged).is_err());
        let forged = ClientPluginRef {
            authority: version('c'),
            ..reference.clone()
        };
        assert!(Transfer::plugin_root(&leases, &root, &forged).is_err());
        transfer.release_lease(reference.lease);
        assert!(Transfer::plugin_root(&leases, &root, &reference).is_err());
        directory.verify().unwrap();
        assert_eq!(Arc::strong_count(&process_lease), 1);
        reference.lease = "00000000-0000-4000-8000-000000000002".parse().unwrap();
        assert!(Transfer::plugin_root(&leases, &root, &reference).is_err());
    }

    #[test]
    fn plug641_p3_cold_copy_bounds_modes_links_and_aborts() {
        let home = tempfile::tempdir().unwrap();
        let root = home.path().join("rustx");
        let source = home.path().join("source");
        fs::create_dir(&source).unwrap();
        fs::write(source.join("plugin.json"), br#"{"name":"fixture"}"#).unwrap();
        fs::write(source.join("peer"), b"fixture").unwrap();
        fs::set_permissions(source.join("peer"), fs::Permissions::from_mode(0o755)).unwrap();
        std::os::unix::fs::symlink("peer", source.join("alias")).unwrap();
        std::os::unix::fs::symlink("../outside", source.join("escape")).unwrap();
        fs::write(home.path().join("outside"), b"private").unwrap();
        let directory = PackageDirectory::open(&source).unwrap();
        let arbitration = Arbitration::new();
        let mut transfer = Transfer::for_plugins();
        let version = version('b');
        call(
            &mut transfer,
            &root,
            &arbitration,
            Request::BeginSync {
                authority: authority(),
            },
        )
        .unwrap();
        assert!(transfer.retain(&version).is_err());
        let oversized = fs::File::create(source.join("too-large")).unwrap();
        oversized.set_len(MAX_SKILL_BYTES + 1).unwrap();
        transfer.begin_package(&version).unwrap();
        assert!(
            transfer
                .capture_workspace(&directory, &source, &arbitration)
                .is_err()
        );
        assert!(transfer.sync.as_ref().unwrap().stage.is_none());
        fs::remove_file(source.join("too-large")).unwrap();
        transfer.begin_package(&version).unwrap();
        std::os::unix::fs::symlink("missing", source.join("broken")).unwrap();
        let Reply::PluginCaptured { denied_paths } = transfer
            .capture_workspace(&directory, &source, &arbitration)
            .unwrap()
        else {
            panic!("expected a captured package")
        };
        assert_eq!(
            denied_paths,
            [PathBuf::from("broken"), PathBuf::from("escape")]
        );
        let Reply::Published { package } = call(
            &mut transfer,
            &root,
            &arbitration,
            Request::PublishPlugin {
                name: "fixture".into(),
                version: None,
                denied_paths: denied_paths.clone(),
            },
        )
        .unwrap() else {
            panic!("plugin must publish");
        };
        assert!(
            matches!(transfer.retain(&version).unwrap(), Reply::Retained { denied_paths: observed, .. } if observed == denied_paths)
        );
        let installed = root.join(PLUGIN_CACHE).join(package);
        assert!(!installed.join("escape").exists());
        assert!(!installed.join("broken").exists());
        let alias = installed.join("alias");
        assert_eq!(fs::read(&alias).unwrap(), b"fixture");
        assert_eq!(
            fs::symlink_metadata(alias).unwrap().permissions().mode() & 0o700,
            0o700
        );
    }

    #[test]
    fn missing_home_is_created_only_for_a_required_transfer_and_never_cleaned() {
        let temporary = tempfile::tempdir().unwrap();
        let home = temporary.path().join("missing/one/two/three");
        let root = home.join("rustx");
        let mut skills = super::super::skills::UserSkills::from_home(Some(home.clone()));
        let arbitration = Arbitration::new();
        assert!(matches!(
            skills
                .dispatch(&Request::Collection { probe: None }, &arbitration)
                .unwrap(),
            Reply::Collection { identity: None, .. }
        ));
        assert!(!home.exists());
        let mut transfer = Transfer::default();
        assert_eq!(
            call(
                &mut transfer,
                &root,
                &arbitration,
                Request::BeginSync {
                    authority: authority()
                }
            )
            .unwrap(),
            Reply::SyncStarted
        );
        assert!(root.join(".agents/skills/.rustx-sync").is_dir());
        assert_eq!(fs::metadata(&home).unwrap().permissions().mode() & 0o077, 0);
        transfer.lane_lost().unwrap();
        transfer.lane_lost().unwrap();
        assert!(home.is_dir());
    }
    fn version(byte: char) -> String {
        byte.to_string().repeat(64)
    }
    #[allow(
        clippy::needless_pass_by_value,
        reason = "test helper owns each constructed request"
    )]
    fn call(
        transfer: &mut Transfer,
        root: &Path,
        arbitration: &Arbitration,
        request: Request,
    ) -> io::Result<Reply> {
        let collection = super::super::skills::UserSkills::collection_path(root)?;
        transfer.dispatch(root, &collection, &request, arbitration)
    }

    fn batch_fixture() -> (tempfile::TempDir, PathBuf, Transfer) {
        let home = tempfile::tempdir().unwrap();
        let root = home.path().join("rustx");
        let collection = super::super::skills::UserSkills::collection_path(&root).unwrap();
        let mut transfer = Transfer::default();
        transfer
            .begin_sync(&root, &collection, &authority())
            .unwrap();
        transfer.begin_package(&version('b')).unwrap();
        (home, root, transfer)
    }

    fn batch_file(path: &str, bytes: &[u8], executable: bool) -> BatchEntry {
        BatchEntry::File {
            path: path.into(),
            executable,
            data_base64: base64::engine::general_purpose::STANDARD.encode(bytes),
        }
    }

    fn assert_empty_batch_stage(transfer: &Transfer) {
        let sync = transfer.sync.as_ref().unwrap();
        let stage = sync.stage.as_ref().unwrap();
        assert_eq!(
            stage.data.names(MAX_PACKAGE_ENTRIES).unwrap(),
            [] as [PathBuf; 0]
        );
        assert_eq!(stage.bytes, 0);
        assert_eq!(stage.entries, 0);
        assert!(stage.file.is_none());
        assert!(!stage.failed);
        assert_eq!(sync.bytes, 0);
    }

    #[test]
    fn malformed_entry_batch_does_not_write_or_poison_existing_stage() {
        use rustx_execution_protocol::skills::{MAX_BATCH_ENTRIES, MAX_BATCH_PATH_BYTES};
        let (_home, root, mut transfer) = batch_fixture();
        let arbitration = Arbitration::new();
        let long_paths: Vec<_> = (0..MAX_BATCH_ENTRIES)
            .map(|index| BatchEntry::Directory {
                path: format!("{}/entry-{index:03}", "p".repeat(250)).into(),
            })
            .collect();
        assert!(
            long_paths
                .iter()
                .map(|entry| entry.path().as_os_str().len())
                .sum::<usize>()
                > MAX_BATCH_PATH_BYTES
        );
        for entries in [
            Vec::new(),
            vec![
                batch_file("first", b"valid", false),
                BatchEntry::File {
                    path: "bad".into(),
                    executable: false,
                    data_base64: "!!!!".into(),
                },
            ],
            vec![
                batch_file("first", b"valid", false),
                BatchEntry::Directory {
                    path: "../escape".into(),
                },
            ],
            (0..=MAX_BATCH_ENTRIES)
                .map(|index| batch_file(&format!("file-{index}"), b"", false))
                .collect(),
            long_paths,
        ] {
            assert_eq!(
                transfer.entries(&entries, &arbitration).unwrap_err().kind(),
                io::ErrorKind::InvalidInput
            );
            assert_empty_batch_stage(&transfer);
        }
        transfer
            .entries(&[batch_file("SKILL.md", b"keep", false)], &arbitration)
            .unwrap();
        assert!(
            transfer
                .entries(
                    &[BatchEntry::File {
                        path: "bad".into(),
                        executable: false,
                        data_base64: "!!!!".into(),
                    }],
                    &arbitration
                )
                .is_err()
        );
        let Reply::Published { package } = transfer.publish(&arbitration).unwrap() else {
            panic!("valid previous contents remain publishable");
        };
        assert_eq!(
            fs::read(root.join(".agents/skills").join(package).join("SKILL.md")).unwrap(),
            b"keep"
        );
    }

    #[test]
    fn batch_decoding_checks_exact_aggregate_before_any_write() {
        let (_home, _root, mut transfer) = batch_fixture();
        let arbitration = Arbitration::new();
        for entries in [
            vec![batch_file(
                "too-large",
                &vec![b'x'; MAX_BATCH_BYTES + 1],
                false,
            )],
            vec![
                batch_file("first", &vec![b'x'; MAX_BATCH_BYTES - 1], false),
                batch_file("second", b"xx", false),
            ],
        ] {
            // Both overflow shapes pass the encoded-length bound, including
            // the same base64 length at the single-file raw cap boundary.
            assert!(valid_entry_batch(&entries));
            assert_eq!(
                transfer.entries(&entries, &arbitration).unwrap_err().kind(),
                io::ErrorKind::InvalidInput
            );
            assert_empty_batch_stage(&transfer);
        }
        let entries = [
            batch_file("first", &vec![b'x'; MAX_BATCH_BYTES - 1], false),
            batch_file("second", b"y", false),
        ];
        assert_eq!(
            transfer.entries(&entries, &arbitration).unwrap(),
            Reply::Accepted
        );
        let sync = transfer.sync.as_ref().unwrap();
        let stage = sync.stage.as_ref().unwrap();
        assert_eq!(stage.bytes, MAX_BATCH_BYTES as u64);
        assert_eq!(sync.bytes, MAX_BATCH_BYTES as u64);
        assert_eq!(stage.entries, 2);
        assert_eq!(
            stage
                .data
                .file(Path::new("first"))
                .unwrap()
                .metadata()
                .unwrap()
                .len(),
            (MAX_BATCH_BYTES - 1) as u64
        );
        assert_eq!(
            stage
                .data
                .file(Path::new("second"))
                .unwrap()
                .metadata()
                .unwrap()
                .len(),
            1
        );
    }

    #[test]
    fn a_new_batch_keeps_previous_skill_leases_and_starts_with_fresh_bytes() {
        let (_home, root, mut transfer) = batch_fixture();
        let arbitration = Arbitration::new();
        call(
            &mut transfer,
            &root,
            &arbitration,
            Request::Entries {
                entries: vec![batch_file("SKILL.md", b"first", false)],
            },
        )
        .unwrap();
        let Reply::Published { package } = transfer.publish(&arbitration).unwrap() else {
            panic!("first package must publish");
        };
        transfer.sync.as_mut().unwrap().bytes = MAX_SYNC_BYTES;
        transfer.begin_package(&version('c')).unwrap();
        assert_empty_batch_stage(&transfer);
        assert!(
            transfer
                .sync
                .as_ref()
                .unwrap()
                .retained
                .contains_key(&version('b'))
        );
        assert_eq!(
            fs::read(root.join(".agents/skills").join(package).join("SKILL.md")).unwrap(),
            b"first"
        );
    }

    #[test]
    fn ordered_entry_batch_preserves_directories_contents_modes_and_empty_files() {
        let (_home, root, mut transfer) = batch_fixture();
        let arbitration = Arbitration::new();
        let entries = vec![
            BatchEntry::Directory {
                path: "scripts".into(),
            },
            BatchEntry::Directory {
                path: "scripts/nested".into(),
            },
            batch_file("SKILL.md", b"instructions", false),
            batch_file("scripts/run.sh", b"#!/bin/sh\n", true),
            batch_file("scripts/empty", b"", false),
            batch_file("scripts/nested/data", &[0, 255, 10], false),
        ];
        assert_eq!(
            call(
                &mut transfer,
                &root,
                &arbitration,
                Request::Entries { entries }
            )
            .unwrap(),
            Reply::Accepted
        );
        let sync = transfer.sync.as_ref().unwrap();
        let stage = sync.stage.as_ref().unwrap();
        assert_eq!(stage.entries, 6);
        assert_eq!(stage.bytes, 25);
        assert_eq!(sync.bytes, 25);
        assert!(stage.file.is_none());
        let Reply::Published { package } = transfer.publish(&arbitration).unwrap() else {
            panic!("the complete batch must publish");
        };
        let data = root.join(".agents/skills").join(package);
        assert_eq!(fs::read(data.join("SKILL.md")).unwrap(), b"instructions");
        assert_eq!(
            fs::read(data.join("scripts/run.sh")).unwrap(),
            b"#!/bin/sh\n"
        );
        assert_eq!(fs::read(data.join("scripts/empty")).unwrap(), [] as [u8; 0]);
        assert_eq!(
            fs::read(data.join("scripts/nested/data")).unwrap(),
            [0, 255, 10]
        );
        assert_eq!(
            fs::metadata(data.join("scripts/run.sh"))
                .unwrap()
                .permissions()
                .mode()
                & 0o777,
            0o700
        );
        assert_eq!(
            fs::metadata(data.join("scripts/empty"))
                .unwrap()
                .permissions()
                .mode()
                & 0o777,
            0o600
        );
    }

    #[test]
    fn batch_rejects_open_file_and_stage_quotas_before_writing() {
        use rustx_execution_protocol::skills::MAX_BATCH_ENTRIES;
        let (_home, _root, mut transfer) = batch_fixture();
        let arbitration = Arbitration::new();
        let two_bytes = [batch_file("new", b"xy", false)];
        for (stage_bytes, sync_bytes) in [(MAX_SKILL_BYTES - 1, 0), (0, MAX_SYNC_BYTES - 1)] {
            let sync = transfer.sync.as_mut().unwrap();
            sync.bytes = sync_bytes;
            sync.stage.as_mut().unwrap().bytes = stage_bytes;
            assert_eq!(
                transfer
                    .entries(&two_bytes, &arbitration)
                    .unwrap_err()
                    .kind(),
                io::ErrorKind::FileTooLarge
            );
            let stage = transfer.sync.as_ref().unwrap().stage.as_ref().unwrap();
            assert_eq!(
                stage.data.names(MAX_PACKAGE_ENTRIES).unwrap(),
                [] as [PathBuf; 0]
            );
            assert!(!stage.failed);
        }
        let sync = transfer.sync.as_mut().unwrap();
        sync.bytes = 0;
        let stage = sync.stage.as_mut().unwrap();
        stage.bytes = 0;
        stage.entries = MAX_PACKAGE_ENTRIES - 1;
        let empty_files = [batch_file("one", b"", false), batch_file("two", b"", false)];
        assert_eq!(
            transfer
                .entries(&empty_files, &arbitration)
                .unwrap_err()
                .kind(),
            io::ErrorKind::FileTooLarge
        );
        transfer
            .sync
            .as_mut()
            .unwrap()
            .stage
            .as_mut()
            .unwrap()
            .entries = 0;
        transfer.begin_file(Path::new("pending"), 2, false).unwrap();
        transfer.chunk(0, "eA==").unwrap();
        assert_eq!(
            transfer
                .entries(&empty_files, &arbitration)
                .unwrap_err()
                .kind(),
            io::ErrorKind::InvalidInput
        );
        let stage = transfer.sync.as_ref().unwrap().stage.as_ref().unwrap();
        assert_eq!(stage.file.as_ref().unwrap().received, 1);
        assert!(!stage.failed);
        transfer.chunk(1, "eQ==").unwrap();
        transfer.end_file().unwrap();
        let maximum: Vec<_> = (0..MAX_BATCH_ENTRIES)
            .map(|index| batch_file(&format!("empty-{index}"), b"", false))
            .collect();
        assert_eq!(
            transfer.entries(&maximum, &arbitration).unwrap(),
            Reply::Accepted
        );
        assert_eq!(
            transfer
                .sync
                .as_ref()
                .unwrap()
                .stage
                .as_ref()
                .unwrap()
                .entries,
            MAX_BATCH_ENTRIES + 1
        );
    }

    #[test]
    fn partial_batch_failure_is_unpublishable_until_owned_abort() {
        let (_home, root, mut transfer) = batch_fixture();
        let arbitration = Arbitration::new();
        transfer.directory(Path::new("existing")).unwrap();
        let name = transfer
            .sync
            .as_ref()
            .unwrap()
            .stage
            .as_ref()
            .unwrap()
            .name
            .clone();
        let stage_path = root
            .join(".agents/skills")
            .join(CACHE)
            .join(authority())
            .join(name);
        let entries = [
            batch_file("SKILL.md", b"partial", false),
            BatchEntry::Directory {
                path: "existing".into(),
            },
        ];
        assert_eq!(
            transfer.entries(&entries, &arbitration).unwrap_err().kind(),
            io::ErrorKind::AlreadyExists
        );
        assert_eq!(
            fs::read(stage_path.join("data/SKILL.md")).unwrap(),
            b"partial"
        );
        assert!(
            transfer
                .sync
                .as_ref()
                .unwrap()
                .stage
                .as_ref()
                .unwrap()
                .failed
        );
        assert_eq!(
            transfer.publish(&arbitration).unwrap_err().kind(),
            io::ErrorKind::InvalidData
        );
        assert!(!stage_path.join(SIZE).exists());
        assert!(transfer.begin_file(Path::new("later"), 0, false).is_err());
        assert!(
            transfer
                .entries(&[batch_file("later", b"", false)], &arbitration)
                .is_err()
        );
        assert_eq!(
            call(&mut transfer, &root, &arbitration, Request::AbortPackage).unwrap(),
            Reply::Accepted
        );
        assert!(!stage_path.exists());
        assert!(transfer.sync.as_ref().unwrap().stage.is_none());
        transfer.begin_package(&version('c')).unwrap();
        transfer
            .entries(
                &[batch_file("SKILL.md", b"replacement", false)],
                &arbitration,
            )
            .unwrap();
        assert!(matches!(
            transfer.publish(&arbitration).unwrap(),
            Reply::Published { .. }
        ));
    }

    #[test]
    fn cancellation_between_batch_entries_fences_the_remaining_prefix() {
        let (_home, _root, mut transfer) = batch_fixture();
        let arbitration = Arbitration::new();
        let entries = [
            batch_file("SKILL.md", b"first", false),
            batch_file("late", b"second", false),
        ];
        assert_eq!(
            transfer
                .entries_with_hook(&entries, &arbitration, |index| {
                    if index == 1 {
                        arbitration.request_revoke();
                    }
                })
                .unwrap_err()
                .kind(),
            io::ErrorKind::PermissionDenied
        );
        let stage = transfer.sync.as_ref().unwrap().stage.as_ref().unwrap();
        assert_eq!(stage.entries, 1);
        assert!(stage.data.file(Path::new("late")).is_err());
        assert!(stage.failed);
        assert_eq!(
            transfer.publish(&Arbitration::new()).unwrap_err().kind(),
            io::ErrorKind::InvalidData
        );
        transfer.lane_lost().unwrap();
        assert!(transfer.sync.is_none());
    }

    #[test]
    fn full_skill_chunk_frame_writes_exactly_and_plus_one_is_rejected_before_write() {
        use rustx_execution_protocol::transport::{read_record, write_record};
        use rustx_execution_protocol::{ClientRequest, MAX_ENCODED_FRAME_BYTES};
        let framed_chunk = |bytes: &[u8], offset| {
            let request = ClientRequest::UserSkills(Request::Chunk {
                offset: DecimalU64::new(offset),
                data_base64: base64::engine::general_purpose::STANDARD.encode(bytes),
            });
            let mut frame = Vec::new();
            write_record(&mut frame, &request).unwrap();
            assert!(frame.len() <= MAX_ENCODED_FRAME_BYTES);
            let ClientRequest::UserSkills(request) =
                read_record(&mut io::Cursor::new(frame)).unwrap()
            else {
                panic!("the unchanged Chunk request must round trip");
            };
            request
        };
        let home = tempfile::tempdir().unwrap();
        let root = home.path().join("rustx");
        let arbitration = Arbitration::new();
        let mut transfer = Transfer::default();
        assert_eq!(
            call(
                &mut transfer,
                &root,
                &arbitration,
                Request::BeginSync {
                    authority: authority()
                }
            )
            .unwrap(),
            Reply::SyncStarted
        );
        for request in [
            Request::BeginPackage {
                version: version('b'),
            },
            Request::BeginFile {
                path: "SKILL.md".into(),
                length: DecimalU64::new((MAX_SKILL_CHUNK_BYTES + 1) as u64),
                executable: false,
            },
        ] {
            assert_eq!(
                call(&mut transfer, &root, &arbitration, request).unwrap(),
                Reply::Accepted
            );
        }
        let full = vec![b'x'; MAX_SKILL_CHUNK_BYTES];
        let oversized = vec![b'x'; MAX_SKILL_CHUNK_BYTES + 1];
        assert_eq!(
            base64::engine::general_purpose::STANDARD
                .encode(&full)
                .len(),
            base64::engine::general_purpose::STANDARD
                .encode(&oversized)
                .len()
        );
        assert_eq!(
            call(
                &mut transfer,
                &root,
                &arbitration,
                framed_chunk(&oversized, 0)
            )
            .unwrap_err()
            .kind(),
            io::ErrorKind::InvalidInput
        );
        let pending = transfer.stage().unwrap().file.as_ref().unwrap();
        assert_eq!(pending.received, 0);
        assert_eq!(pending.file.metadata().unwrap().len(), 0);
        assert_eq!(
            call(&mut transfer, &root, &arbitration, framed_chunk(&full, 0)).unwrap(),
            Reply::Accepted
        );
        assert_eq!(
            call(
                &mut transfer,
                &root,
                &arbitration,
                framed_chunk(b"y", MAX_SKILL_CHUNK_BYTES as u64)
            )
            .unwrap(),
            Reply::Accepted
        );
        call(&mut transfer, &root, &arbitration, Request::EndFile).unwrap();
        let Reply::Published { package } =
            call(&mut transfer, &root, &arbitration, Request::Publish).unwrap()
        else {
            panic!("the full bounded chunk plus its separate tail must publish");
        };
        let mut expected = full;
        expected.push(b'y');
        assert_eq!(
            fs::read(root.join(".agents/skills").join(package).join("SKILL.md")).unwrap(),
            expected
        );
        transfer.end_sync(None).unwrap();
    }

    #[test]
    fn plugin_scale_cleanup_crosses_129_names_and_fences_bad_intents_before_admission() {
        let home = tempfile::tempdir().unwrap();
        let root = home.path().canonicalize().unwrap();
        let collection = ensure_selected_collection(&root.join(PLUGIN_CACHE)).unwrap();
        let cache = ensure_owned(&collection, OsStr::new(CACHE)).unwrap();
        let path = root.join(PLUGIN_CACHE).join(CACHE);
        for index in 0..129 {
            let name = format!(".init-{index:064x}");
            open_new(&cache, &format!("{name}{INTENT_SUFFIX}")).unwrap();
            let stage = ensure_directory(&cache, OsStr::new(&name)).unwrap().0;
            write_new(&stage, MARKER, b"partial").unwrap();
            let retired = format!("{RETIRED_PREFIX}{index:064x}");
            let old = ensure_directory(&cache, OsStr::new(&retired)).unwrap().0;
            write_new(&old, MARKER, MARKER_CONTENT).unwrap();
        }
        let unowned = format!(".init-{}", version('e'));
        fs::create_dir(path.join(&unowned)).unwrap();
        fs::write(path.join(&unowned).join("personal"), b"keep").unwrap();
        let bad = path.join(format!("{unowned}{INTENT_SUFFIX}"));
        fs::write(&bad, b"incomplete").unwrap();
        let mut transfer = Transfer::for_plugins();
        assert_eq!(
            transfer
                .begin_collection_sync(&collection, &authority())
                .unwrap_err()
                .kind(),
            io::ErrorKind::PermissionDenied
        );
        assert!(!path.join(authority()).exists());
        fs::remove_file(bad).unwrap();
        let invalid = path.join(format!("{RETIRED_PREFIX}{}", version('f')));
        fs::create_dir(&invalid).unwrap();
        fs::write(invalid.join(MARKER), b"partial").unwrap();
        assert!(
            transfer
                .begin_collection_sync(&collection, &authority())
                .is_err()
        );
        assert!(!path.join(authority()).exists());
        assert_eq!(fs::read(invalid.join(MARKER)).unwrap(), b"partial");
        fs::remove_dir_all(invalid).unwrap();
        assert_eq!(
            transfer
                .begin_collection_sync(&collection, &authority())
                .unwrap(),
            Reply::SyncStarted
        );
        assert_eq!(
            fs::read(path.join(&unowned).join("personal")).unwrap(),
            b"keep"
        );
        assert_eq!(fs::read_dir(&path).unwrap().count(), 3);
        verify_marker(&cache, MARKER).unwrap();
        verify_marker(&cache.child(OsStr::new(&authority())).unwrap(), MARKER).unwrap();
    }

    #[test]
    fn plugin_scale_257th_authority_waits_for_the_final_process_lease() {
        let home = tempfile::tempdir().unwrap();
        let root = home.path().canonicalize().unwrap();
        let mut transfer = Transfer::for_plugins();
        let arbitration = Arbitration::new();
        let id = |index: usize| format!("{index:064x}");
        let reference = ClientPluginRef {
            authority: id(0),
            cache_key: version('b'),
            lease: LeaseId::new_v4(),
        };
        let begin = |transfer: &mut Transfer, index| transfer.begin_sync(&root, &root, &id(index));
        assert_eq!(begin(&mut transfer, 0).unwrap(), Reply::SyncStarted);
        transfer.begin_package(&reference.cache_key).unwrap();
        let bytes = br#"{"name":"fixture","version":"1"}"#;
        transfer
            .entries(&[batch_file("plugin.json", bytes, false)], &arbitration)
            .unwrap();
        call(
            &mut transfer,
            &root,
            &arbitration,
            Request::PublishPlugin {
                name: "fixture".into(),
                version: Some("1".into()),
                denied_paths: Vec::new(),
            },
        )
        .unwrap();
        transfer.end_sync(Some(reference.lease)).unwrap();
        let leases = transfer.plugin_leases();
        let (_, retained, process) = Transfer::plugin_root(&leases, &root, &reference).unwrap();
        let path = root.join(PLUGIN_CACHE).join(CACHE);
        let cache = PackageDirectory::open(&path).unwrap();
        let mut locks = Vec::new();
        for index in 1..MAX_PLUGIN_AUTHORITIES {
            let owner = ensure_owned(&cache, OsStr::new(&id(index))).unwrap();
            locks.push(lock_authority(&owner).unwrap().unwrap());
        }
        for index in 0..257 {
            fs::write(path.join(format!("unrelated-{index}")), []).unwrap();
        }
        assert_eq!(
            begin(&mut transfer, 256).unwrap_err().kind(),
            io::ErrorKind::FileTooLarge
        );
        assert_eq!(
            transfer.release_lease(reference.lease),
            Reply::LeaseReleased
        );
        assert!(Transfer::plugin_root(&leases, &root, &reference).is_err());
        assert_eq!(
            begin(&mut transfer, 256).unwrap_err().kind(),
            io::ErrorKind::FileTooLarge
        );
        assert_eq!(fs::read(retained.join("plugin.json")).unwrap(), bytes);
        assert!(!path.join(id(256)).exists());
        drop(process);
        assert_eq!(begin(&mut transfer, 256).unwrap(), Reply::SyncStarted);
        assert!(!path.join(id(0)).exists());
        assert!(path.join(id(256)).is_dir());
        assert!(path.join("unrelated-256").is_file());
        drop(locks);
    }

    #[test]
    fn authority_limit_reclaims_inactive_owners_and_preserves_live_versions() {
        let temporary = tempfile::tempdir().unwrap();
        let root = temporary.path().canonicalize().unwrap().join("rustx");
        let arbitration = Arbitration::new();
        let begin = |transfer: &mut Transfer, authority| {
            call(
                transfer,
                &root,
                &arbitration,
                Request::BeginSync { authority },
            )
            .unwrap()
        };
        let authority = |index: usize| format!("{index:064x}");
        let bytes = b"live instructions";
        let mut reader = Transfer::default();
        assert_eq!(begin(&mut reader, authority(0)), Reply::SyncStarted);
        let published = [
            Request::BeginPackage {
                version: version('a'),
            },
            Request::BeginFile {
                path: "SKILL.md".into(),
                length: DecimalU64::new(bytes.len() as u64),
                executable: false,
            },
            Request::Chunk {
                offset: DecimalU64::new(0),
                data_base64: base64::engine::general_purpose::STANDARD.encode(bytes),
            },
            Request::EndFile,
        ];
        for request in published {
            assert_eq!(
                call(&mut reader, &root, &arbitration, request).unwrap(),
                Reply::Accepted
            );
        }
        let Reply::Published { package } =
            call(&mut reader, &root, &arbitration, Request::Publish).unwrap()
        else {
            panic!("expected a published version");
        };
        reader.end_sync(Some(LeaseId::new_v4())).unwrap();

        let mut active = Transfer::default();
        assert_eq!(begin(&mut active, authority(1)), Reply::SyncStarted);
        let mut inactive = Transfer::default();
        for index in 2..MAX_CACHE_AUTHORITIES {
            assert_eq!(begin(&mut inactive, authority(index)), Reply::SyncStarted);
            inactive.lane_lost().unwrap();
        }
        assert_eq!(
            begin(&mut inactive, authority(MAX_CACHE_AUTHORITIES)),
            Reply::SyncStarted
        );
        let collection = root.join(".agents/skills");
        assert_eq!(
            fs::read(collection.join(package).join("SKILL.md")).unwrap(),
            bytes
        );
        let cache = collection.join(CACHE);
        assert!(cache.join(authority(1)).is_dir());
        assert_eq!(
            fs::read_dir(cache)
                .unwrap()
                .filter(|entry| entry.as_ref().unwrap().file_type().unwrap().is_dir())
                .count(),
            MAX_CACHE_AUTHORITIES
        );
    }

    #[test]
    fn interrupted_owner_initialization_recovers_only_owned_stages() {
        for level in [0, 1] {
            for marker in [
                None,
                Some(None),
                Some(Some(b"partial".as_slice())),
                Some(Some(MARKER_CONTENT)),
            ] {
                let home = tempfile::tempdir().unwrap();
                let root = home.path().join("rustx");
                let collection = super::super::skills::UserSkills::collection_path(&root).unwrap();
                let parent_path = if level == 0 {
                    collection.clone()
                } else {
                    collection.join(CACHE)
                };
                let parent = ensure_selected_collection(&collection).unwrap();
                let (parent, name) = if level == 0 {
                    (parent, CACHE.to_owned())
                } else {
                    (
                        ensure_owned(&parent, OsStr::new(CACHE)).unwrap(),
                        authority(),
                    )
                };
                let stage = format!(".init-{name}");
                open_new(&parent, &format!("{stage}{INTENT_SUFFIX}")).unwrap();
                if let Some(marker) = marker {
                    rustix::fs::mkdirat(
                        parent.descriptor(),
                        stage.as_str(),
                        Mode::from_raw_mode(0o700),
                    )
                    .unwrap();
                    let staged = parent.child(OsStr::new(&stage)).unwrap();
                    if let Some(marker) = marker {
                        write_new(&staged, MARKER, marker).unwrap();
                    }
                }
                assert!(matches!(
                    Transfer::default().begin_sync(&root, &collection, &authority()),
                    Ok(Reply::SyncStarted)
                ));
                assert!(!parent_path.join(&stage).exists());
                assert!(!parent_path.join(format!("{stage}{INTENT_SUFFIX}")).exists());
                verify_marker(&parent.child(OsStr::new(&name)).unwrap(), MARKER).unwrap();
            }
        }
    }

    #[test]
    fn owner_initialization_rejects_unknown_final_and_stage_directories() {
        for level in [0, 1] {
            for final_name in [false, true] {
                let home = tempfile::tempdir().unwrap();
                let root = home.path().join("rustx");
                let collection = super::super::skills::UserSkills::collection_path(&root).unwrap();
                let parent_path = if level == 0 {
                    collection.clone()
                } else {
                    collection.join(CACHE)
                };
                let parent = ensure_selected_collection(&collection).unwrap();
                let (parent, name) = if level == 0 {
                    (parent, CACHE.to_owned())
                } else {
                    (
                        ensure_owned(&parent, OsStr::new(CACHE)).unwrap(),
                        authority(),
                    )
                };
                let unknown = if final_name {
                    name
                } else {
                    format!(".init-{name}")
                };
                let directory = ensure_directory(&parent, OsStr::new(&unknown)).unwrap().0;
                write_new(&directory, "personal", b"keep").unwrap();
                assert!(
                    Transfer::default()
                        .begin_sync(&root, &collection, &authority())
                        .is_err()
                );
                assert_eq!(
                    fs::read(parent_path.join(unknown).join("personal")).unwrap(),
                    b"keep"
                );
            }
        }
    }

    #[test]
    fn different_authority_cleans_interrupted_owned_initialization() {
        let home = tempfile::tempdir().unwrap();
        let root = home.path().join("rustx");
        let collection = super::super::skills::UserSkills::collection_path(&root).unwrap();
        let parent = ensure_selected_collection(&collection).unwrap();
        let cache = ensure_owned(&parent, OsStr::new(CACHE)).unwrap();
        let abandoned = format!(".init-{}", authority());
        open_new(&cache, &format!("{abandoned}{INTENT_SUFFIX}")).unwrap();
        let stage = ensure_directory(&cache, OsStr::new(&abandoned)).unwrap().0;
        write_new(&stage, MARKER, b"partial").unwrap();
        let mut transfer = Transfer::default();
        assert_eq!(
            transfer
                .begin_sync(&root, &collection, &version('b'))
                .unwrap(),
            Reply::SyncStarted
        );
        assert!(!collection.join(CACHE).join(&abandoned).exists());
        assert!(
            !collection
                .join(CACHE)
                .join(format!("{abandoned}{INTENT_SUFFIX}"))
                .exists()
        );
    }

    #[test]
    fn partial_final_marker_is_not_recovered_even_with_an_intent() {
        for level in [0, 1] {
            let home = tempfile::tempdir().unwrap();
            let root = home.path().join("rustx");
            let collection = super::super::skills::UserSkills::collection_path(&root).unwrap();
            let parent = ensure_selected_collection(&collection).unwrap();
            let (parent, name) = if level == 0 {
                (parent, CACHE.to_owned())
            } else {
                (
                    ensure_owned(&parent, OsStr::new(CACHE)).unwrap(),
                    authority(),
                )
            };
            let directory = ensure_directory(&parent, OsStr::new(&name)).unwrap().0;
            write_new(&directory, MARKER, b"partial").unwrap();
            open_new(&parent, &format!(".init-{name}{INTENT_SUFFIX}")).unwrap();
            assert!(
                Transfer::default()
                    .begin_sync(&root, &collection, &authority())
                    .is_err()
            );
            let mut bytes = Vec::new();
            directory
                .file(Path::new(MARKER))
                .unwrap()
                .read_to_end(&mut bytes)
                .unwrap();
            assert_eq!(bytes, b"partial");
        }
    }

    #[test]
    fn rejected_publish_preserves_unleased_reusable_version() {
        let home = tempfile::tempdir().unwrap();
        let root = home.path().join("rustx");
        let collection = super::super::skills::UserSkills::collection_path(&root).unwrap();
        let mut transfer = Transfer::default();
        transfer
            .begin_sync(&root, &collection, &authority())
            .unwrap();
        let owner = &transfer.sync.as_ref().unwrap().owner;
        for name in [version('a'), version('b')] {
            let dir = ensure_directory(owner, OsStr::new(&name)).unwrap().0;
            write_new(&dir, VERSION_MARKER, MARKER_CONTENT).unwrap();
            write_new(&dir, SIZE, b"1").unwrap();
            write_new(&dir, LEASE, b"").unwrap();
            let data = ensure_directory(&dir, OsStr::new("data")).unwrap().0;
            write_new(&data, "SKILL.md", b"x").unwrap();
        }
        let pinned =
            open_existing(&owner.child(OsStr::new(&version('b'))).unwrap(), LEASE).unwrap();
        rustix::fs::flock(&pinned, FlockOperation::NonBlockingLockShared).unwrap();
        transfer.begin_package(&version('c')).unwrap();
        transfer
            .begin_file(Path::new("SKILL.md"), 2, false)
            .unwrap();
        transfer.chunk(0, "eHg=").unwrap();
        transfer.end_file().unwrap();
        assert_eq!(
            transfer
                .publish_with_limit(&Arbitration::new(), 2)
                .unwrap_err()
                .kind(),
            io::ErrorKind::FileTooLarge
        );
        transfer.abort().unwrap();
        assert!(matches!(
            transfer.retain(&version('a')),
            Ok(Reply::Retained { .. })
        ));
        assert_eq!(
            fs::read(
                collection
                    .join(CACHE)
                    .join(authority())
                    .join(version('a'))
                    .join("data/SKILL.md")
            )
            .unwrap(),
            b"x"
        );
    }

    #[test]
    fn revoked_after_eviction_planning_preserves_published_version() {
        let home = tempfile::tempdir().unwrap();
        let root = home.path().join("rustx");
        let collection = super::super::skills::UserSkills::collection_path(&root).unwrap();
        let mut transfer = Transfer::default();
        transfer
            .begin_sync(&root, &collection, &authority())
            .unwrap();
        let owner = &transfer.sync.as_ref().unwrap().owner;
        let old = version('a');
        let directory = ensure_directory(owner, OsStr::new(&old)).unwrap().0;
        write_new(&directory, VERSION_MARKER, MARKER_CONTENT).unwrap();
        write_new(&directory, SIZE, b"1").unwrap();
        write_new(&directory, LEASE, b"").unwrap();
        let data = ensure_directory(&directory, OsStr::new("data")).unwrap().0;
        write_new(&data, "SKILL.md", b"x").unwrap();
        let new = version('b');
        transfer.begin_package(&new).unwrap();
        transfer
            .begin_file(Path::new("SKILL.md"), 1, false)
            .unwrap();
        transfer.chunk(0, "eQ==").unwrap();
        transfer.end_file().unwrap();
        let arbitration = Arbitration::new();
        let barrier = std::sync::Barrier::new(2);
        std::thread::scope(|scope| {
            let worker = scope.spawn(|| {
                transfer.publish_with_hook(&arbitration, 1, || {
                    barrier.wait();
                    barrier.wait();
                })
            });
            // The worker has finished a feasible eviction plan and reserved
            // the intent, but has yet to request the publication grant.
            barrier.wait();
            arbitration.revoke();
            barrier.wait();
            assert_eq!(
                worker.join().unwrap().unwrap_err().kind(),
                io::ErrorKind::PermissionDenied
            );
        });
        let owner_path = collection.join(CACHE).join(authority());
        assert_eq!(
            fs::read(owner_path.join(old).join("data/SKILL.md")).unwrap(),
            b"x"
        );
        assert!(!owner_path.join(new).exists());
    }

    #[test]
    fn publication_collision_restores_retired_version() {
        let home = tempfile::tempdir().unwrap();
        let root = home.path().join("rustx");
        let collection = super::super::skills::UserSkills::collection_path(&root).unwrap();
        let mut transfer = Transfer::default();
        transfer
            .begin_sync(&root, &collection, &authority())
            .unwrap();
        let owner = &transfer.sync.as_ref().unwrap().owner;
        let old = version('a');
        let directory = ensure_directory(owner, OsStr::new(&old)).unwrap().0;
        write_new(&directory, VERSION_MARKER, MARKER_CONTENT).unwrap();
        write_new(&directory, SIZE, b"1").unwrap();
        write_new(&directory, LEASE, b"").unwrap();
        let data = ensure_directory(&directory, OsStr::new("data")).unwrap().0;
        write_new(&data, "SKILL.md", b"x").unwrap();
        let new = version('b');
        transfer.begin_package(&new).unwrap();
        transfer
            .begin_file(Path::new("SKILL.md"), 1, false)
            .unwrap();
        transfer.chunk(0, "eQ==").unwrap();
        transfer.end_file().unwrap();
        let owner_path = collection.join(CACHE).join(authority());
        let collision = owner_path.join(&new);
        let result = transfer
            .publish_with_hook(&Arbitration::new(), 1, || {
                fs::create_dir(&collision).unwrap();
                fs::write(collision.join("personal"), b"keep").unwrap();
            })
            .unwrap();
        assert_eq!(result, Reply::VersionExists);
        assert_eq!(
            fs::read(owner_path.join(old).join("data/SKILL.md")).unwrap(),
            b"x"
        );
        assert_eq!(fs::read(collision.join("personal")).unwrap(), b"keep");
    }

    #[test]
    fn interrupted_authority_retirement_allows_the_same_authority_to_bind() {
        let temporary = tempfile::tempdir().unwrap();
        let root = temporary.path().canonicalize().unwrap().join("rustx");
        let arbitration = Arbitration::new();
        let request = || Request::BeginSync {
            authority: authority(),
        };
        let mut transfer = Transfer::default();
        assert_eq!(
            call(&mut transfer, &root, &arbitration, request()).unwrap(),
            Reply::SyncStarted
        );
        let cache_path = root.join(".agents/skills").join(CACHE);
        let cache = PackageDirectory::open(&cache_path).unwrap();
        let authority = authority();
        let owner = cache.child(OsStr::new(&authority)).unwrap();
        let version = version('a');
        let stage = ensure_directory(&owner, OsStr::new(&version)).unwrap().0;
        write_new(&stage, VERSION_MARKER, MARKER_CONTENT).unwrap();
        let data = ensure_directory(&stage, OsStr::new("data")).unwrap().0;
        write_new(&data, "SKILL.md", b"retired instructions").unwrap();
        transfer.lane_lost().unwrap();

        let retired = mark_retired(&cache, OsStr::new(&authority)).unwrap();
        let retired_path = cache_path.join(retired);
        fs::remove_file(retired_path.join(&version).join(VERSION_MARKER)).unwrap();

        assert_eq!(
            call(&mut transfer, &root, &arbitration, request()).unwrap(),
            Reply::SyncStarted
        );
        assert!(!retired_path.exists());
        let owner = cache.child(OsStr::new(&authority)).unwrap();
        verify_marker(&owner, MARKER).unwrap();
        assert!(!cache_path.join(authority).join(version).exists());
    }

    #[test]
    #[allow(
        clippy::too_many_lines,
        reason = "one staged package lifecycle with two bound clients"
    )]
    fn packages_are_staged_immutable_and_do_not_touch_personal_skills() {
        let home = tempfile::tempdir().unwrap();
        let root = home.path().join("rustx");
        let personal = root.join(".agents/skills/personal");
        fs::create_dir_all(&personal).unwrap();
        fs::write(personal.join("SKILL.md"), b"personal").unwrap();
        let arbitration = Arbitration::new();
        let mut first = Transfer::default();
        assert_eq!(
            call(
                &mut first,
                &root,
                &arbitration,
                Request::BeginSync {
                    authority: authority()
                }
            )
            .unwrap(),
            Reply::SyncStarted
        );
        let mut second = Transfer::default();
        assert_eq!(
            call(
                &mut second,
                &root,
                &arbitration,
                Request::BeginSync {
                    authority: authority()
                }
            )
            .unwrap(),
            Reply::Busy
        );
        assert_eq!(
            call(
                &mut first,
                &root,
                &arbitration,
                Request::BeginPackage {
                    version: version('b')
                }
            )
            .unwrap(),
            Reply::Accepted
        );
        assert_eq!(
            call(
                &mut first,
                &root,
                &arbitration,
                Request::Entries {
                    entries: vec![BatchEntry::Directory {
                        path: "scripts".into()
                    }],
                }
            )
            .unwrap(),
            Reply::Accepted
        );
        for (name, bytes, executable) in [
            ("SKILL.md", b"instructions".as_slice(), false),
            ("scripts/run", b"script".as_slice(), true),
        ] {
            call(
                &mut first,
                &root,
                &arbitration,
                Request::BeginFile {
                    path: name.into(),
                    length: DecimalU64::new(bytes.len() as u64),
                    executable,
                },
            )
            .unwrap();
            call(
                &mut first,
                &root,
                &arbitration,
                Request::Chunk {
                    offset: DecimalU64::new(0),
                    data_base64: base64::engine::general_purpose::STANDARD.encode(bytes),
                },
            )
            .unwrap();
            call(&mut first, &root, &arbitration, Request::EndFile).unwrap();
        }
        let Reply::Published { package } =
            call(&mut first, &root, &arbitration, Request::Publish).unwrap()
        else {
            panic!("published")
        };
        let data = root.join(".agents/skills").join(&package);
        assert_eq!(fs::read(data.join("SKILL.md")).unwrap(), b"instructions");
        assert_eq!(fs::read(data.join("scripts/run")).unwrap(), b"script");
        assert_ne!(
            fs::metadata(data.join("scripts/run"))
                .unwrap()
                .permissions()
                .mode()
                & 0o111,
            0
        );
        assert_eq!(
            call(
                &mut first,
                &root,
                &arbitration,
                Request::EndSync {
                    lease: Some(LeaseId::new_v4())
                }
            )
            .unwrap(),
            Reply::SyncEnded
        );
        assert_eq!(
            call(
                &mut second,
                &root,
                &arbitration,
                Request::BeginSync {
                    authority: authority()
                }
            )
            .unwrap(),
            Reply::SyncStarted
        );
        assert_eq!(
            call(
                &mut second,
                &root,
                &arbitration,
                Request::Retain {
                    version: version('b')
                }
            )
            .unwrap(),
            Reply::Retained {
                package,
                bytes: DecimalU64::new(18),
                denied_paths: Vec::new(),
            }
        );
        call(
            &mut second,
            &root,
            &arbitration,
            Request::BeginPackage {
                version: version('c'),
            },
        )
        .unwrap();
        call(
            &mut second,
            &root,
            &arbitration,
            Request::BeginFile {
                path: "SKILL.md".into(),
                length: DecimalU64::new(3),
                executable: false,
            },
        )
        .unwrap();
        call(
            &mut second,
            &root,
            &arbitration,
            Request::Chunk {
                offset: DecimalU64::new(0),
                data_base64: "bmV3".into(),
            },
        )
        .unwrap();
        call(&mut second, &root, &arbitration, Request::EndFile).unwrap();
        call(&mut second, &root, &arbitration, Request::Publish).unwrap();
        drop(second);
        drop(first);
        assert_eq!(fs::read(data.join("SKILL.md")).unwrap(), b"instructions");
        assert_eq!(fs::read(personal.join("SKILL.md")).unwrap(), b"personal");
    }

    #[test]
    fn refuses_unowned_cache_and_never_cleans_personal_content() {
        let home = tempfile::tempdir().unwrap();
        let root = home.path().join("rustx");
        let cache = root.join(".agents/skills/.rustx-sync");
        fs::create_dir_all(&cache).unwrap();
        fs::write(cache.join("personal"), b"keep").unwrap();
        let mut transfer = Transfer::default();
        assert!(
            call(
                &mut transfer,
                &root,
                &Arbitration::new(),
                Request::BeginSync {
                    authority: authority()
                }
            )
            .is_err()
        );
        drop(transfer);
        assert_eq!(fs::read(cache.join("personal")).unwrap(), b"keep");
    }

    #[test]
    fn caps_and_cancelled_stages_leave_no_published_version() {
        let home = tempfile::tempdir().unwrap();
        let root = home.path().join("rustx");
        let arbitration = Arbitration::new();
        let mut skills =
            super::super::skills::UserSkills::from_home(Some(home.path().to_path_buf()));
        skills
            .dispatch(
                &Request::BeginSync {
                    authority: authority(),
                },
                &arbitration,
            )
            .unwrap();
        skills
            .dispatch(
                &Request::BeginPackage {
                    version: version('d'),
                },
                &arbitration,
            )
            .unwrap();
        assert!(
            skills
                .dispatch(
                    &Request::BeginFile {
                        path: "large".into(),
                        length: DecimalU64::new(MAX_SKILL_BYTES + 1),
                        executable: false
                    },
                    &arbitration
                )
                .is_err()
        );
        assert!(
            skills
                .dispatch(
                    &Request::BeginFile {
                        path: "../outside".into(),
                        length: DecimalU64::new(0),
                        executable: false
                    },
                    &arbitration
                )
                .is_err()
        );
        arbitration.revoke();
        assert!(skills.dispatch(&Request::Publish, &arbitration).is_err());
        drop(skills);
        let owner = root.join(".agents/skills/.rustx-sync").join(authority());
        assert!(!owner.join(version('d')).exists());
        assert!(fs::read_dir(owner).unwrap().all(|entry| {
            !entry
                .unwrap()
                .file_name()
                .to_string_lossy()
                .starts_with(".stage-")
        }));
    }

    #[test]
    fn interrupted_stages_recover_before_and_after_the_version_marker() {
        let home = tempfile::tempdir().unwrap();
        let root = home.path().join("rustx");
        let collection = super::super::skills::UserSkills::collection_path(&root).unwrap();
        let authority = authority();
        let mut transfer = Transfer::default();
        transfer.begin_sync(&root, &collection, &authority).unwrap();
        let owner = &transfer.sync.as_ref().unwrap().owner;
        let before_creation = reserve_work(owner, ".stage-").unwrap();
        let before_marker = reserve_work(owner, ".stage-").unwrap();
        rustix::fs::mkdirat(
            owner.descriptor(),
            before_marker.as_str(),
            Mode::from_raw_mode(0o700),
        )
        .unwrap();
        let after_marker = reserve_work(owner, ".stage-").unwrap();
        rustix::fs::mkdirat(
            owner.descriptor(),
            after_marker.as_str(),
            Mode::from_raw_mode(0o700),
        )
        .unwrap();
        let stage = owner.child(OsStr::new(&after_marker)).unwrap();
        write_new(&stage, VERSION_MARKER, MARKER_CONTENT).unwrap();
        write_new(&stage, "partial", b"work").unwrap();
        let unknown = format!(".stage-{}", "f".repeat(32));
        rustix::fs::mkdirat(
            owner.descriptor(),
            unknown.as_str(),
            Mode::from_raw_mode(0o700),
        )
        .unwrap();
        let unknown_path = collection.join(CACHE).join(&authority).join(&unknown);
        fs::write(unknown_path.join("personal"), b"keep").unwrap();
        transfer.lane_lost().unwrap();

        assert_eq!(
            transfer.begin_sync(&root, &collection, &authority).unwrap(),
            Reply::SyncStarted
        );
        let owner_path = collection.join(CACHE).join(&authority);
        for name in [before_creation, before_marker, after_marker] {
            assert!(!owner_path.join(&name).exists());
            assert!(!owner_path.join(format!("{name}{INTENT_SUFFIX}")).exists());
        }
        assert_eq!(fs::read(unknown_path.join("personal")).unwrap(), b"keep");
        assert_eq!(
            transfer.begin_package(&version('a')).unwrap(),
            Reply::Accepted
        );
    }

    #[test]
    fn interrupted_pruning_restores_version_on_next_bind() {
        for cut in 0..4 {
            let home = tempfile::tempdir().unwrap();
            let root = home.path().join("rustx");
            let collection = super::super::skills::UserSkills::collection_path(&root).unwrap();
            let authority = authority();
            let mut transfer = Transfer::default();
            transfer.begin_sync(&root, &collection, &authority).unwrap();
            let owner = &transfer.sync.as_ref().unwrap().owner;
            let original = version('b');
            let directory = ensure_directory(owner, OsStr::new(&original)).unwrap().0;
            write_new(&directory, VERSION_MARKER, MARKER_CONTENT).unwrap();
            write_new(&directory, LEASE, b"").unwrap();
            write_new(&directory, SIZE, b"1").unwrap();
            let data = ensure_directory(&directory, OsStr::new("data")).unwrap().0;
            write_new(&data, "SKILL.md", b"x").unwrap();
            let replacement = version('c');
            transfer.begin_package(&replacement).unwrap();
            let sync = transfer.sync.as_mut().unwrap();
            let stage = sync.stage.take().unwrap();
            let directory = sync.owner.child(OsStr::new(&stage.name)).unwrap();
            let reservations =
                plan_prune(&sync.owner, &directory, &stage.name, &replacement, 1, 1).unwrap();
            // A regular intent and publication ID have independent inodes;
            // no hard link is needed to persist the pre-publication cut.
            let journal = sync
                .owner
                .file(Path::new(&format!("{}{INTENT_SUFFIX}", reservations[0].1)))
                .unwrap()
                .metadata()
                .unwrap();
            let proof = directory
                .file(Path::new(&publication_name(&stage.name).unwrap()))
                .unwrap()
                .metadata()
                .unwrap();
            assert_eq!((journal.len(), journal.nlink()), (0, 1));
            assert_eq!((proof.len(), proof.nlink()), (0, 1));
            assert_ne!((journal.dev(), journal.ino()), (proof.dev(), proof.ino()));
            retire_versions(&sync.owner, &reservations, &mut 0).unwrap();
            let owner_path = collection.join(CACHE).join(&authority);
            assert!(!owner_path.join(&original).exists());
            if cut == 1 {
                // A copied publication ID in another directory is not a
                // commit, even if the stage name is subsequently removed.
                let collision = ensure_directory(&sync.owner, OsStr::new(&replacement))
                    .unwrap()
                    .0;
                write_new(&collision, VERSION_MARKER, MARKER_CONTENT).unwrap();
                open_new(&collision, &publication_name(&stage.name).unwrap()).unwrap();
                // Even after the stage is removed, the collided directory's
                // inode differs from the staged directory.
                remove_tree(
                    &sync.owner,
                    OsStr::new(&stage.name),
                    &mut (MAX_PACKAGE_ENTRIES + 5),
                )
                .unwrap();
            } else if cut == 3 {
                fs::write(owner_path.join(&replacement), b"personal").unwrap();
            } else if cut == 2 {
                // Recovery itself can stop after restoring the name but
                // before removing its intent.
                rustix::fs::renameat_with(
                    sync.owner.descriptor(),
                    reservations[0].1.as_str(),
                    sync.owner.descriptor(),
                    original.as_str(),
                    rustix::fs::RenameFlags::NOREPLACE,
                )
                .unwrap();
            }
            // Persist the exact cut without running stage cleanup.
            drop(stage);
            drop(transfer);
            let mut resumed = Transfer::default();
            assert_eq!(
                resumed.begin_sync(&root, &collection, &authority).unwrap(),
                Reply::SyncStarted
            );
            assert!(matches!(
                resumed.retain(&original),
                Ok(Reply::Retained { .. })
            ));
            assert_eq!(
                fs::read(owner_path.join(&original).join("data/SKILL.md")).unwrap(),
                b"x"
            );
            assert_eq!(owner_path.join(&replacement).exists(), cut == 1 || cut == 3);
            assert!(!owner_path.join(&reservations[0].1).exists());
            assert!(
                !owner_path
                    .join(format!("{}{INTENT_SUFFIX}", reservations[0].1))
                    .exists()
            );
            resumed.lane_lost().unwrap();
            assert_eq!(
                resumed.begin_sync(&root, &collection, &authority).unwrap(),
                Reply::SyncStarted
            );
            assert!(matches!(
                resumed.retain(&original),
                Ok(Reply::Retained { .. })
            ));
        }
    }

    #[test]
    fn authority_retirement_recovers_pending_prune_before_checking_leases() {
        let home = tempfile::tempdir().unwrap();
        let root = home.path().join("rustx");
        let collection = super::super::skills::UserSkills::collection_path(&root).unwrap();
        let authority = authority();
        let mut transfer = Transfer::default();
        transfer.begin_sync(&root, &collection, &authority).unwrap();
        let owner = &transfer.sync.as_ref().unwrap().owner;
        let original = version('b');
        let directory = ensure_directory(owner, OsStr::new(&original)).unwrap().0;
        write_new(&directory, VERSION_MARKER, MARKER_CONTENT).unwrap();
        write_new(&directory, LEASE, b"").unwrap();
        write_new(&directory, SIZE, b"1").unwrap();
        let data = ensure_directory(&directory, OsStr::new("data")).unwrap().0;
        write_new(&data, "SKILL.md", b"x").unwrap();
        let lease = open_existing(&directory, LEASE).unwrap();
        let replacement = version('c');
        transfer.begin_package(&replacement).unwrap();
        let sync = transfer.sync.as_mut().unwrap();
        let stage = sync.stage.take().unwrap();
        let directory = sync.owner.child(OsStr::new(&stage.name)).unwrap();
        let reservations =
            plan_prune(&sync.owner, &directory, &stage.name, &replacement, 1, 1).unwrap();
        retire_versions(&sync.owner, &reservations, &mut 0).unwrap();
        rustix::fs::flock(&lease, FlockOperation::NonBlockingLockShared).unwrap();
        drop(stage);
        drop(transfer);
        let cache = PackageDirectory::open(&collection.join(CACHE)).unwrap();
        assert!(!retire_inactive_authority(&cache, OsStr::new(&authority)).unwrap());
        assert_eq!(
            fs::read(
                collection
                    .join(CACHE)
                    .join(authority)
                    .join(original)
                    .join("data/SKILL.md")
            )
            .unwrap(),
            b"x"
        );
    }

    #[test]
    fn committed_proof_uses_current_device_after_remapping() {
        let stage_inode = 0x1234;
        let creation_device = 0x50;
        let reopened_device = 0x60;
        assert_ne!(creation_device, reopened_device);
        assert!(same_stage_directory(
            stage_inode,
            (creation_device, stage_inode),
            creation_device
        ));
        assert!(same_stage_directory(
            stage_inode,
            (reopened_device, stage_inode),
            reopened_device
        ));
        assert!(!same_stage_directory(
            stage_inode,
            (reopened_device, stage_inode),
            creation_device
        ));
        assert!(!same_stage_directory(
            stage_inode,
            (reopened_device, stage_inode + 1),
            reopened_device
        ));
    }

    #[test]
    fn interrupted_pruning_cleans_committed_retirement_after_partial_cleanup() {
        for marker_removed in [false, true] {
            let home = tempfile::tempdir().unwrap();
            let root = home.path().join("rustx");
            let collection = super::super::skills::UserSkills::collection_path(&root).unwrap();
            let authority = authority();
            let mut transfer = Transfer::default();
            transfer.begin_sync(&root, &collection, &authority).unwrap();
            let owner = &transfer.sync.as_ref().unwrap().owner;
            let original = version('b');
            let directory = ensure_directory(owner, OsStr::new(&original)).unwrap().0;
            write_new(&directory, VERSION_MARKER, MARKER_CONTENT).unwrap();
            write_new(&directory, LEASE, b"").unwrap();
            write_new(&directory, SIZE, b"1").unwrap();
            let data = ensure_directory(&directory, OsStr::new("data")).unwrap().0;
            write_new(&data, "SKILL.md", b"x").unwrap();
            let replacement = version('c');
            transfer.begin_package(&replacement).unwrap();
            let sync = transfer.sync.as_mut().unwrap();
            let stage = sync.stage.take().unwrap();
            let directory = sync.owner.child(OsStr::new(&stage.name)).unwrap();
            let (_, stage_inode) = directory_identity(&directory).unwrap();
            let reservations =
                plan_prune(&sync.owner, &directory, &stage.name, &replacement, 1, 1).unwrap();
            let token = stage.name.strip_prefix(".stage-").unwrap();
            assert_eq!(
                reservations[0].1,
                format!(".prune-{token}-{replacement}-{original}-{stage_inode:x}")
            );
            retire_versions(&sync.owner, &reservations, &mut 0).unwrap();
            rustix::fs::renameat_with(
                sync.owner.descriptor(),
                stage.name.as_str(),
                sync.owner.descriptor(),
                replacement.as_str(),
                rustix::fs::RenameFlags::NOREPLACE,
            )
            .unwrap();
            let owner_path = collection.join(CACHE).join(&authority);
            let retired = owner_path.join(&reservations[0].1);
            fs::remove_file(retired.join("data/SKILL.md")).unwrap();
            if marker_removed {
                fs::remove_dir(retired.join("data")).unwrap();
                fs::remove_file(retired.join(LEASE)).unwrap();
                fs::remove_file(retired.join(SIZE)).unwrap();
                fs::remove_file(retired.join(VERSION_MARKER)).unwrap();
            }
            drop(stage);
            drop(transfer);
            let mut resumed = Transfer::default();
            assert_eq!(
                resumed.begin_sync(&root, &collection, &authority).unwrap(),
                Reply::SyncStarted
            );
            assert!(!retired.exists());
            assert!(
                !owner_path
                    .join(format!("{}{INTENT_SUFFIX}", reservations[0].1))
                    .exists()
            );
            assert!(owner_path.join(replacement).is_dir());
            assert_eq!(resumed.begin_package(&original).unwrap(), Reply::Accepted);
        }
    }

    #[test]
    #[allow(
        clippy::too_many_lines,
        reason = "one package shared across committed and provisional catalog leases"
    )]
    fn eviction_waits_for_the_last_catalog_lease() {
        let home = tempfile::tempdir().unwrap();
        let root = home.path().join("rustx");
        let arbitration = Arbitration::new();
        let mut transfer = Transfer::default();
        call(
            &mut transfer,
            &root,
            &arbitration,
            Request::BeginSync {
                authority: authority(),
            },
        )
        .unwrap();
        call(
            &mut transfer,
            &root,
            &arbitration,
            Request::BeginPackage {
                version: version('e'),
            },
        )
        .unwrap();
        call(
            &mut transfer,
            &root,
            &arbitration,
            Request::BeginFile {
                path: "SKILL.md".into(),
                length: DecimalU64::new(1),
                executable: false,
            },
        )
        .unwrap();
        call(
            &mut transfer,
            &root,
            &arbitration,
            Request::Chunk {
                offset: DecimalU64::new(0),
                data_base64: "eA==".into(),
            },
        )
        .unwrap();
        call(&mut transfer, &root, &arbitration, Request::EndFile).unwrap();
        call(&mut transfer, &root, &arbitration, Request::Publish).unwrap();
        let older = LeaseId::new_v4();
        transfer.end_sync(Some(older)).unwrap();
        let collection = super::super::skills::UserSkills::collection_path(&root).unwrap();
        transfer
            .begin_sync(&root, &collection, &authority())
            .unwrap();
        transfer.retain(&version('e')).unwrap();
        {
            let leases = transfer.leases.lock().unwrap();
            let published_lease = &leases[&older].1[&version('e')];
            let provisional_lease = &transfer.sync.as_ref().unwrap().retained[&version('e')];
            assert!(Arc::ptr_eq(published_lease, provisional_lease));
            assert_eq!(Arc::strong_count(published_lease), 2);
        }
        let current = LeaseId::new_v4();
        transfer.end_sync(Some(current)).unwrap();
        {
            let leases = transfer.leases.lock().unwrap();
            let published_lease = &leases[&older].1[&version('e')];
            let current_lease = &leases[&current].1[&version('e')];
            assert!(Arc::ptr_eq(published_lease, current_lease));
        }
        assert_eq!(transfer.shared_leases.len(), 1);
        let mut refreshes = Vec::new();
        for _ in 0..64 {
            transfer
                .begin_sync(&root, &collection, &authority())
                .unwrap();
            transfer.retain(&version('e')).unwrap();
            let refresh = LeaseId::new_v4();
            transfer.end_sync(Some(refresh)).unwrap();
            let leases = transfer.leases.lock().unwrap();
            assert!(Arc::ptr_eq(
                &leases[&older].1[&version('e')],
                &leases[&refresh].1[&version('e')]
            ));
            refreshes.push(refresh);
        }
        assert_eq!(
            Arc::strong_count(&transfer.leases.lock().unwrap()[&older].1[&version('e')]),
            66
        );
        for refresh in refreshes {
            transfer.release_lease(refresh);
        }
        transfer
            .begin_sync(&root, &collection, &authority())
            .unwrap();
        transfer.retain(&version('e')).unwrap();
        let owner = PackageDirectory::open(&collection.join(CACHE).join(authority())).unwrap();
        assert!(prune(&owner, 1, 1).is_err());
        assert_eq!(transfer.release_lease(older), Reply::LeaseReleased);
        assert!(prune(&owner, 1, 1).is_err());
        let readable = collection
            .join(CACHE)
            .join(authority())
            .join(version('e'))
            .join("data/SKILL.md");
        assert_eq!(fs::read(&readable).unwrap(), b"x");
        assert_eq!(transfer.release_lease(current), Reply::LeaseReleased);
        assert_eq!(transfer.release_lease(current), Reply::LeaseReleased);
        assert!(prune(&owner, 1, 1).is_err());
        assert_eq!(transfer.shared_leases.len(), 1);
        transfer.lane_lost().unwrap();
        assert!(transfer.shared_leases.is_empty());
        prune(&owner, 1, 1).unwrap();
        assert!(!readable.exists());
    }

    #[test]
    #[allow(
        clippy::too_many_lines,
        reason = "one lane loss across staged and published versions"
    )]
    fn lane_loss_discards_only_the_stage_and_keeps_published_leases() {
        let home = tempfile::tempdir().unwrap();
        let root = home.path().join("rustx");
        let arbitration = Arbitration::new();
        let mut first = Transfer::default();
        call(
            &mut first,
            &root,
            &arbitration,
            Request::BeginSync {
                authority: authority(),
            },
        )
        .unwrap();
        call(
            &mut first,
            &root,
            &arbitration,
            Request::BeginPackage {
                version: version('e'),
            },
        )
        .unwrap();
        call(
            &mut first,
            &root,
            &arbitration,
            Request::BeginFile {
                path: "SKILL.md".into(),
                length: DecimalU64::new(1),
                executable: false,
            },
        )
        .unwrap();
        call(
            &mut first,
            &root,
            &arbitration,
            Request::Chunk {
                offset: DecimalU64::new(0),
                data_base64: "eA==".into(),
            },
        )
        .unwrap();
        call(&mut first, &root, &arbitration, Request::EndFile).unwrap();
        call(&mut first, &root, &arbitration, Request::Publish).unwrap();
        let lease = LeaseId::new_v4();
        first.end_sync(Some(lease)).unwrap();
        let collection = super::super::skills::UserSkills::collection_path(&root).unwrap();
        first.begin_sync(&root, &collection, &authority()).unwrap();
        call(
            &mut first,
            &root,
            &arbitration,
            Request::BeginPackage {
                version: version('f'),
            },
        )
        .unwrap();
        call(
            &mut first,
            &root,
            &arbitration,
            Request::BeginFile {
                path: "SKILL.md".into(),
                length: DecimalU64::new(4),
                executable: false,
            },
        )
        .unwrap();
        call(
            &mut first,
            &root,
            &arbitration,
            Request::Chunk {
                offset: DecimalU64::new(0),
                data_base64: "eA==".into(),
            },
        )
        .unwrap();
        let owner = root.join(".agents/skills/.rustx-sync").join(authority());
        assert!(fs::read_dir(&owner).unwrap().any(|entry| {
            entry
                .unwrap()
                .file_name()
                .to_string_lossy()
                .starts_with(".stage-")
        }));
        first.lane_lost().unwrap();
        first.lane_lost().unwrap();
        assert!(first.sync.is_none());
        assert!(first.leases.lock().unwrap().contains_key(&lease));
        assert!(!owner.join(version('f')).exists());
        assert!(fs::read_dir(&owner).unwrap().all(|entry| {
            !entry
                .unwrap()
                .file_name()
                .to_string_lossy()
                .starts_with(".stage-")
        }));
        assert_eq!(
            fs::read(owner.join(version('e')).join("data/SKILL.md")).unwrap(),
            b"x"
        );

        let mut second = Transfer::default();
        assert_eq!(
            call(
                &mut second,
                &root,
                &arbitration,
                Request::BeginSync {
                    authority: authority()
                }
            )
            .unwrap(),
            Reply::SyncStarted
        );
        assert!(matches!(
            call(
                &mut second,
                &root,
                &arbitration,
                Request::Retain {
                    version: version('e')
                }
            )
            .unwrap(),
            Reply::Retained { .. }
        ));
        assert_eq!(
            second.begin_package(&version('e')).unwrap(),
            Reply::VersionExists
        );
        assert!(second.sync.as_ref().unwrap().stage.is_none());
        drop(second);
        let lease = fs::OpenOptions::new()
            .read(true)
            .write(true)
            .open(owner.join(version('e')).join(LEASE))
            .unwrap();
        assert_eq!(
            rustix::fs::flock(&lease, FlockOperation::NonBlockingLockExclusive).unwrap_err(),
            rustix::io::Errno::AGAIN
        );
        drop(first);
        rustix::fs::flock(&lease, FlockOperation::NonBlockingLockExclusive).unwrap();
    }

    #[test]
    fn a_file_remains_pending_until_its_declared_bytes_have_arrived() {
        let home = tempfile::tempdir().unwrap();
        let root = home.path().join("rustx");
        let arbitration = Arbitration::new();
        let mut transfer = Transfer::default();
        let collection = super::super::skills::UserSkills::collection_path(&root).unwrap();
        transfer
            .begin_sync(&root, &collection, &authority())
            .unwrap();
        transfer.begin_package(&version('b')).unwrap();
        transfer
            .begin_file(Path::new("SKILL.md"), 2, false)
            .unwrap();
        transfer.chunk(0, "YQ==").unwrap();
        assert_eq!(
            transfer.end_file().unwrap_err().kind(),
            io::ErrorKind::InvalidData
        );
        assert_eq!(
            transfer.publish(&arbitration).unwrap_err().kind(),
            io::ErrorKind::InvalidInput
        );
        transfer.chunk(1, "Yg==").unwrap();
        transfer.end_file().unwrap();
        let Reply::Published { package } = transfer.publish(&arbitration).unwrap() else {
            panic!("completed stage must publish");
        };
        assert_eq!(
            fs::read(collection.join(package).join("SKILL.md")).unwrap(),
            b"ab"
        );
    }

    #[test]
    fn ending_sync_releases_the_lock_when_stage_cleanup_fails() {
        let home = tempfile::tempdir().unwrap();
        let root = home.path().join("rustx");
        let arbitration = Arbitration::new();
        let mut transfer = Transfer::default();
        let collection = super::super::skills::UserSkills::collection_path(&root).unwrap();
        let authority = authority();
        transfer.begin_sync(&root, &collection, &authority).unwrap();
        transfer.begin_package(&version('b')).unwrap();
        let owner = collection.join(CACHE).join(&authority);
        let moved = home.path().join("moved-owner");
        fs::rename(&owner, &moved).unwrap();
        assert!(
            transfer
                .dispatch(
                    &root,
                    &collection,
                    &Request::EndSync { lease: None },
                    &arbitration
                )
                .is_err()
        );
        fs::rename(moved, owner).unwrap();
        assert_eq!(
            transfer.begin_sync(&root, &collection, &authority).unwrap(),
            Reply::SyncStarted
        );
    }

    #[test]
    fn transfer_resolves_local_home_and_product_aliases() {
        use std::os::unix::fs::symlink;
        let temporary = tempfile::tempdir().unwrap();
        let base = temporary.path().canonicalize().unwrap();
        let home = base.join("home");
        let home_alias = base.join("home-alias");
        let product = base.join("configured-product");
        fs::create_dir(&home).unwrap();
        fs::create_dir(&product).unwrap();
        symlink(&home, &home_alias).unwrap();
        symlink(&product, home.join("rustx")).unwrap();
        let arbitration = Arbitration::new();
        let mut skills = crate::skills::UserSkills::from_home(Some(home_alias));
        let Reply::Collection { path, .. } = skills
            .dispatch(&Request::Collection { probe: None }, &arbitration)
            .unwrap()
        else {
            panic!("expected the Client-selected physical collection");
        };
        assert_eq!(path, product.canonicalize().unwrap().join(".agents/skills"));
        assert_eq!(
            skills
                .dispatch(
                    &Request::BeginSync {
                        authority: authority()
                    },
                    &arbitration,
                )
                .unwrap(),
            Reply::SyncStarted
        );
        assert!(
            product
                .join(".agents/skills/.rustx-sync")
                .join(authority())
                .is_dir()
        );
        skills.lane_lost().unwrap();
    }

    #[test]
    fn transfer_resolves_collection_and_agents_aliases() {
        use std::os::unix::fs::symlink;
        let temporary = tempfile::tempdir().unwrap();
        let base = temporary.path().canonicalize().unwrap();
        let arbitration = Arbitration::new();
        let mut transfer = Transfer::default();
        let alternate_root = base.join("alternate-product");
        let collection_target = base.join("collection-target");
        fs::create_dir_all(alternate_root.join(".agents")).unwrap();
        fs::create_dir(&collection_target).unwrap();
        symlink(&collection_target, alternate_root.join(".agents/skills")).unwrap();
        assert_eq!(
            call(
                &mut transfer,
                &alternate_root,
                &arbitration,
                Request::BeginSync {
                    authority: authority()
                }
            )
            .unwrap(),
            Reply::SyncStarted
        );
        assert!(
            collection_target
                .join(".rustx-sync")
                .join(authority())
                .is_dir()
        );
        transfer.lane_lost().unwrap();

        let third_root = base.join("third-product");
        let agents_target = base.join("agents-target");
        fs::create_dir(&third_root).unwrap();
        fs::create_dir(&agents_target).unwrap();
        symlink(&agents_target, third_root.join(".agents")).unwrap();
        assert_eq!(
            call(
                &mut transfer,
                &third_root,
                &arbitration,
                Request::BeginSync {
                    authority: authority()
                }
            )
            .unwrap(),
            Reply::SyncStarted
        );
        assert!(
            agents_target
                .join("skills/.rustx-sync")
                .join(authority())
                .is_dir()
        );
        transfer.lane_lost().unwrap();
    }

    #[test]
    fn transfer_refuses_symlinked_cache_directory() {
        use std::os::unix::fs::symlink;
        let temporary = tempfile::tempdir().unwrap();
        let base = temporary.path().canonicalize().unwrap();
        let arbitration = Arbitration::new();
        let mut transfer = Transfer::default();
        let unowned = base.join("unowned");
        fs::create_dir(&unowned).unwrap();
        let linked = base.join("linked-product");
        fs::create_dir_all(linked.join(".agents/skills")).unwrap();
        symlink(&unowned, linked.join(".agents/skills/.rustx-sync")).unwrap();
        assert!(
            call(
                &mut transfer,
                &linked,
                &arbitration,
                Request::BeginSync {
                    authority: authority()
                }
            )
            .is_err()
        );
        assert!(fs::read_dir(unowned).unwrap().next().is_none());
    }

    #[test]
    fn transfer_refuses_a_retargeted_collection_before_creating_cache() {
        use std::os::unix::fs::symlink;
        let temporary = tempfile::tempdir().unwrap();
        let root = temporary.path().join("rustx");
        let first = temporary.path().join("first");
        let second = temporary.path().join("second");
        fs::create_dir_all(root.join(".agents")).unwrap();
        fs::create_dir(&first).unwrap();
        fs::create_dir(&second).unwrap();
        let link = root.join(".agents/skills");
        symlink(&first, &link).unwrap();
        let selected = super::super::skills::UserSkills::collection_path(&root).unwrap();
        fs::remove_file(&link).unwrap();
        symlink(&second, &link).unwrap();
        let error = Transfer::default()
            .dispatch(
                &root,
                &selected,
                &Request::BeginSync {
                    authority: authority(),
                },
                &Arbitration::new(),
            )
            .unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::PermissionDenied);
        assert!(!first.join(".rustx-sync").exists());
        assert!(!second.join(".rustx-sync").exists());

        // Once a stage was authorized, a later alias change must not move
        // its cleanup to a different collection.
        fs::remove_file(&link).unwrap();
        symlink(&first, &link).unwrap();
        let mut transfer = Transfer::default();
        let arbitration = Arbitration::new();
        assert_eq!(
            transfer
                .dispatch(
                    &root,
                    &selected,
                    &Request::BeginSync {
                        authority: authority()
                    },
                    &arbitration
                )
                .unwrap(),
            Reply::SyncStarted
        );
        assert_eq!(
            transfer
                .dispatch(
                    &root,
                    &selected,
                    &Request::BeginPackage {
                        version: version('f')
                    },
                    &arbitration
                )
                .unwrap(),
            Reply::Accepted
        );
        fs::remove_file(&link).unwrap();
        symlink(&second, &link).unwrap();
        transfer.lane_lost().unwrap();
        let owner = first.join(".rustx-sync").join(authority());
        assert!(fs::read_dir(owner).unwrap().all(|entry| {
            !entry
                .unwrap()
                .file_name()
                .to_string_lossy()
                .starts_with(".stage-")
        }));
        assert!(!second.join(".rustx-sync").exists());
    }
}
