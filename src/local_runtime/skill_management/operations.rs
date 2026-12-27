use super::super::configuration::{
    UserConfigManager,
    observation::digest,
    settings::{
        ResourceTransfer, SettingsError, SourceMutation, SourceTarget, TransferOperation,
        TransferRejection,
    },
};
use super::super::settings::{SourceDirectory, is_writer_artifact};
use super::LocalExecutionEndpoint;
use crate::package_io::{self, PackageDirectory};
use crate::runtime::{CancellationSignal, resources::SourceScope};
use crate::skills::{
    AutomaticSkillRoot, SKILLS_ROOT, SkillDiscovery, SkillDiscoveryConfig, SkillDiscoveryOutcome,
    SkillPackage, SkillSource,
    package::{SKILL_MARKDOWN_FILE, validate_skill_name},
};
use base64::{Engine as _, engine::general_purpose::STANDARD};
use rustix::fs::{AtFlags, FileType, Mode, OFlags, RenameFlags, renameat_with};
use rustx_confined_fs::TreeNames;
use rustx_execution_protocol::{
    EntryKind, EntryStamp, TreeMutation, transport::PAGE_REQUEST_TIMEOUT,
};
use sha2::{Digest, Sha256};
use std::ffi::{OsStr, OsString};
use std::fs::{self, File, Metadata, Permissions};
use std::io::{self, Read, Write};
use std::os::fd::OwnedFd;
use std::os::unix::fs::{MetadataExt, PermissionsExt};
use std::path::{Path, PathBuf};
use std::time::Instant;

#[cfg(test)]
mod tests;

const OWNED_DIRECTORY: OFlags = OFlags::RDONLY
    .union(OFlags::DIRECTORY)
    .union(OFlags::NOFOLLOW)
    .union(OFlags::CLOEXEC);

fn managed_root<'a>(package: &'a SkillPackage, collection: &Path) -> Option<&'a Path> {
    let marker = package.offered_source();
    let root = marker.parent()?;
    (marker.file_name()? == SKILL_MARKDOWN_FILE
        && marker == package.instruction_source()
        && root != collection
        && root.starts_with(collection))
    .then_some(root)
}

fn directory_metadata(directory: &PackageDirectory) -> io::Result<Metadata> {
    File::from(directory.descriptor().try_clone()?).metadata()
}

fn stamp(meta: &Metadata) -> (u64, u64, u64, u32, i64, i64, i64, i64) {
    (
        meta.dev(),
        meta.ino(),
        meta.len(),
        meta.mode(),
        meta.mtime(),
        meta.mtime_nsec(),
        meta.ctime(),
        meta.ctime_nsec(),
    )
}

pub(super) fn operation_revision(package: &SkillPackage, collection: &Path) -> Option<String> {
    let root = managed_root(package, collection)?;
    let directory = PackageDirectory::open(root).ok()?;
    let root_metadata = directory_metadata(&directory).ok()?;
    let marker = directory
        .file(Path::new(SKILL_MARKDOWN_FILE))
        .ok()?
        .metadata()
        .ok()?;
    digest(&(
        root,
        root_metadata.dev(),
        root_metadata.ino(),
        stamp(&marker),
        package.version_id(),
    ))
    .ok()
}

pub(super) struct BoundOperation<'a> {
    root: &'a Path,
    directory: EntryStamp,
    instruction: EntryStamp,
}

impl<'a> BoundOperation<'a> {
    pub(super) fn capture(
        package: &'a SkillPackage,
        endpoint: &LocalExecutionEndpoint,
    ) -> io::Result<Option<Self>> {
        let collection = endpoint.workspace().join(".agents").join(SKILLS_ROOT);
        let Some(root) = managed_root(package, &collection) else {
            return Ok(None);
        };
        Self::capture_root(root, endpoint)
    }

    fn capture_root(root: &'a Path, endpoint: &LocalExecutionEndpoint) -> io::Result<Option<Self>> {
        let deadline = std::time::Instant::now() + PAGE_REQUEST_TIMEOUT;
        let (directory, instruction) =
            endpoint.read_workspace_source(root, deadline, |client, path| {
                Ok((
                    client.entry_metadata_until(path, deadline)?,
                    client.entry_metadata_until(&path.join(SKILL_MARKDOWN_FILE), deadline)?,
                ))
            })?;
        Ok(
            (directory.kind == EntryKind::Directory && instruction.kind == EntryKind::RegularFile)
                .then_some(Self {
                    root,
                    directory,
                    instruction,
                }),
        )
    }

    pub(super) fn revision(&self, package: &SkillPackage) -> Result<String, SettingsError> {
        digest(&(
            self.root,
            &self.directory.stamp,
            &self.instruction.stamp,
            package.version_id(),
        ))
        .map_err(|error| SettingsError::Io(io::Error::other(error)))
    }

    pub(super) fn retire(self, endpoint: &LocalExecutionEndpoint) -> io::Result<()> {
        let lifetime = endpoint.workspace_lifetime();
        endpoint.mutate_tree(
            TreeMutation::RetireSkill {
                path: self.root.to_path_buf(),
                directory_revision: self.directory.stamp.revision,
                instruction_revision: self.instruction.stamp.revision,
            },
            || {
                if lifetime.is_cancelled() {
                    Err(io::ErrorKind::NotConnected.into())
                } else {
                    Ok(())
                }
            },
        )
    }
}

pub(super) struct Restore<'a> {
    root: &'a Path,
    pub(super) revision: String,
    pub(super) bound: Option<BoundOperation<'a>>,
}

impl<'a> Restore<'a> {
    pub(super) fn capture(
        workspace: &Path,
        endpoint: Option<&LocalExecutionEndpoint>,
        discovery: &'a SkillDiscoveryOutcome,
        name: &str,
    ) -> Option<Self> {
        use crate::skills::SkillDiagnostic;
        let row = discovery.invalid.iter().find(|row| row.name == name)?;
        let observed = discovery.diagnostics.iter().find_map(|fact| match fact {
            SkillDiagnostic::PackageInvalid {
                source: SkillSource::Workspace,
                package,
                revision,
                ..
            } if package == &row.location => revision.as_deref(),
            _ => None,
        })?;
        Self::from_marker(workspace, endpoint, row, observed)
    }

    pub(super) fn from_marker(
        workspace: &Path,
        endpoint: Option<&LocalExecutionEndpoint>,
        row: &'a crate::skills::SkillProvenance,
        observed: &str,
    ) -> Option<Self> {
        if row.source != SkillSource::Workspace
            || row.shadowed.is_empty()
            || row
                .shadowed
                .iter()
                .any(|entry| entry.source != SkillSource::User)
        {
            return None;
        }
        let marker = Path::new(&row.location);
        let root = marker.parent()?;
        let collection = AutomaticSkillRoot::workspace(workspace).root;
        if marker.file_name()? != SKILL_MARKDOWN_FILE
            || root == collection
            || !root.starts_with(&collection)
            || row.location.contains(char::REPLACEMENT_CHARACTER)
        {
            return None;
        }
        let (identity, directory_stamp, bound) = if let Some(endpoint) = endpoint {
            let operation = BoundOperation::capture_root(root, endpoint).ok()??;
            if operation.instruction.stamp.revision != observed {
                return None;
            }
            let (_, identity) = endpoint.mcp_workspace_identity()?;
            (
                (identity.device.get(), identity.inode.get()),
                operation.directory.stamp.revision.clone(),
                Some(operation),
            )
        } else {
            let directory = rustx_confined_fs::PackageDirectory::open(root).ok()?;
            let instruction = directory
                .entry_metadata(Path::new(SKILL_MARKDOWN_FILE))
                .ok()?;
            if !instruction.is_file || instruction.revision != observed {
                return None;
            }
            let identity = SourceDirectory::observe(workspace).ok()??.identity();
            (
                identity,
                directory.entry_metadata(Path::new("")).ok()?.revision,
                None,
            )
        };
        let hash = digest(&(identity, &row.name, root, directory_stamp, observed)).ok()?;
        Some(Self {
            root,
            revision: format!("restore:{hash}"),
            bound,
        })
    }
}

#[derive(PartialEq, Eq)]
struct Tree {
    root_mode: u32,
    fingerprint: [u8; 32],
}

enum Visit {
    Enter,
    File,
    Leave,
}

impl Tree {
    fn scan(
        directory: &PackageDirectory,
        signal: &CancellationSignal,
        copying: bool,
    ) -> io::Result<Self> {
        Self::walk(directory, signal, copying, |_, _, _| Ok(()))
    }

    fn walk(
        directory: &PackageDirectory,
        signal: &CancellationSignal,
        copying: bool,
        mut visit: impl FnMut(&Path, Visit, &Metadata) -> io::Result<()>,
    ) -> io::Result<Self> {
        let root = directory_metadata(directory)?;
        let mut hash = Sha256::new();
        let mut path = PathBuf::new();
        let mut stack = vec![(
            directory.child(OsStr::new("."))?,
            TreeNames::default(),
            root.clone(),
        )];
        while let Some((parent, names, before)) = stack.last_mut() {
            let Some(name) = names.next(parent.descriptor(), false, || {
                package_io::check_cancelled(signal)
            })?
            else {
                parent.verify()?;
                if stamp(&directory_metadata(parent)?) != stamp(before) {
                    return Err(io::Error::other("Skill directory changed during traversal"));
                }
                if !path.as_os_str().is_empty() {
                    visit(&path, Visit::Leave, before)?;
                    path.pop();
                }
                stack.pop();
                continue;
            };
            if is_writer_artifact(&name) {
                continue;
            }
            let listed = rustix::fs::statat(parent.descriptor(), &name, AtFlags::SYMLINK_NOFOLLOW)?;
            let child = FileType::from_raw_mode(listed.st_mode)
                .is_dir()
                .then(|| parent.child(&name))
                .transpose()?;
            let meta = if let Some(child) = &child {
                directory_metadata(child)?
            } else if copying {
                parent.file(Path::new(&name))?.metadata()?
            } else {
                continue;
            };
            if meta.dev() != root.dev() {
                return Err(io::Error::other(
                    "Skill package crosses a filesystem boundary",
                ));
            }
            path.push(name);
            hash.update(path.as_os_str().as_encoded_bytes());
            hash.update([0]);
            hash.update(digest(&stamp(&meta)).map_err(io::Error::other)?);
            if let Some(child) = child {
                visit(&path, Visit::Enter, &meta)?;
                stack.push((child, TreeNames::default(), meta));
            } else {
                visit(&path, Visit::File, &meta)?;
                path.pop();
            }
        }
        Ok(Self {
            root_mode: root.mode(),
            fingerprint: hash.finalize().into(),
        })
    }

    fn copy_to(
        &self,
        source: &PackageDirectory,
        destination: &Path,
        signal: &CancellationSignal,
        on_content: impl FnOnce(),
    ) -> io::Result<()> {
        on_content();
        let copied = Self::walk(source, signal, true, |relative, event, meta| {
            let path = destination.join(relative);
            match event {
                Visit::Enter => return fs::create_dir(path),
                Visit::Leave => return Ok(()),
                Visit::File => {}
            }
            let mut output = File::options().write(true).create_new(true).open(path)?;
            let observed =
                package_io::stream(source, relative, signal, |chunk| output.write_all(chunk))?;
            if stamp(&observed.metadata) != stamp(meta) {
                return Err(io::Error::other("Skill file changed during transfer"));
            }
            output.set_permissions(Permissions::from_mode(meta.mode() & 0o777))?;
            output.sync_all()
        })?;
        if copied != *self {
            return Err(io::Error::other("Skill package changed during transfer"));
        }
        Ok(())
    }
}

fn stage_in(parent: &Path) -> io::Result<tempfile::TempDir> {
    tempfile::Builder::new()
        .prefix(".rustx-skill-")
        .tempdir_in(parent)
}

fn lock_skill_collections<'a>(
    source_target: &SourceTarget,
    source: &'a SourceDirectory,
    destination: &'a SourceDirectory,
) -> Result<(File, File), SettingsError> {
    let (first, second) = if source_target.scope() == SourceScope::User {
        (source, destination)
    } else {
        (destination, source)
    };
    let first = first
        .lock(OsStr::new(SKILLS_ROOT))
        .map_err(SettingsError::Io)?;
    let second = second
        .lock(OsStr::new(SKILLS_ROOT))
        .map_err(SettingsError::Io)?;
    Ok((first, second))
}

struct OwnedStage {
    path: PathBuf,
    name: OsString,
    identity: (u64, u64),
    cleanup: bool,
}

impl OwnedStage {
    fn create(parent: &Path) -> io::Result<Self> {
        let temporary = stage_in(parent)?;
        let path = temporary.keep();
        let name = path
            .file_name()
            .ok_or_else(|| io::Error::other("skill stage has no name"))?
            .to_os_string();
        let directory = PackageDirectory::open(&path)?;
        let metadata = directory_metadata(&directory)?;
        Ok(Self {
            path,
            name,
            identity: (metadata.dev(), metadata.ino()),
            cleanup: true,
        })
    }

    fn disarm(&mut self) {
        self.cleanup = false;
    }

    fn path(&self) -> &Path {
        &self.path
    }
}

impl Drop for OwnedStage {
    fn drop(&mut self) {
        if self.cleanup {
            let _ = remove_owned_tree(&self.path, self.identity);
        }
    }
}

pub(in crate::local_runtime) struct PreparedSkillTransfer {
    source_target: SourceTarget,
    destination_target: SourceTarget,
    operation: TransferOperation,
    source_name: String,
    destination_name: String,
    expected: String,
    stage: OwnedStage,
    tree: Tree,
    source_identity: (u64, u64),
}

fn publish(
    stage: &mut OwnedStage,
    destination: &SourceDirectory,
    installed: &Path,
) -> Result<PackageDirectory, SettingsError> {
    let name = installed.file_name().ok_or(SettingsError::Invalid)?;
    destination.confirm().map_err(SettingsError::Io)?;
    if !stage_name_is(destination, &stage.name, stage.identity) {
        return Err(SettingsError::Io(std::io::Error::other(
            "stage directory replaced externally",
        )));
    }
    match renameat_with(
        destination.descriptor(),
        &stage.name,
        destination.descriptor(),
        name,
        RenameFlags::NOREPLACE,
    ) {
        Ok(()) => {
            stage.disarm();
            destination.sync().map_err(|_| SettingsError::Committed)?;
        }
        Err(rustix::io::Errno::EXIST) => {
            return Err(SettingsError::TransferRejected(
                TransferRejection::NameTaken,
            ));
        }
        Err(error) => return Err(SettingsError::Io(error.into())),
    }
    let directory = PackageDirectory::open(installed).map_err(|_| SettingsError::Committed)?;
    let identity = directory_metadata(&directory).map_err(|_| SettingsError::Committed)?;
    if (identity.dev(), identity.ino()) != stage.identity {
        return Err(SettingsError::Committed);
    }
    Ok(directory)
}

fn stage_name_is(parent: &SourceDirectory, name: &OsStr, identity: (u64, u64)) -> bool {
    // `O_DIRECTORY | O_NOFOLLOW` rejects a symlink without following it.
    // The stored identity comes from `std` metadata, whose `dev`/`ino` are
    // already normalized; rustix `st_dev` is `i32` on Darwin and must not be
    // compared with that tuple directly.
    let Ok(opened) = rustix::fs::openat(parent.descriptor(), name, OWNED_DIRECTORY, Mode::empty())
    else {
        return false;
    };
    let Ok(listed) = rustix::fs::statat(parent.descriptor(), name, AtFlags::SYMLINK_NOFOLLOW)
    else {
        return false;
    };
    let Ok(current) = rustix::fs::fstat(&opened) else {
        return false;
    };
    if (listed.st_dev, listed.st_ino) != (current.st_dev, current.st_ino) {
        return false;
    }
    File::from(opened)
        .metadata()
        .is_ok_and(|metadata| (metadata.dev(), metadata.ino()) == identity)
}

fn retire(path: &Path, directory: &PackageDirectory) -> Result<(), SettingsError> {
    let parent = path.parent().ok_or(SettingsError::Invalid)?;
    let source = SourceDirectory::observe(parent)
        .map_err(SettingsError::Io)?
        .ok_or(SettingsError::Invalid)?;
    let name = path.file_name().ok_or(SettingsError::Invalid)?;
    let metadata = directory_metadata(directory).map_err(SettingsError::Io)?;
    let identity = (metadata.dev(), metadata.ino());
    let original_mode = Mode::from_raw_mode((metadata.mode() & 0o7777) as _);
    source.confirm().map_err(SettingsError::Io)?;
    directory.verify().map_err(|_| SettingsError::Invalid)?;
    // Renaming a non-writable directory fails with EACCES on XNU (seen on the
    // macOS-15 runners): widen the root before moving it aside. If the move
    // never happens the package stays in place, so the recorded mode must be
    // put back on every failure path below.
    rustix::fs::fchmod(directory.descriptor(), Mode::from_raw_mode(0o700))
        .map_err(|error| SettingsError::Io(error.into()))?;
    let stage_name = match rename_aside(&source, name) {
        Ok(stage_name) => stage_name,
        Err(error) => {
            let _ = rustix::fs::fchmod(directory.descriptor(), original_mode);
            return Err(error);
        }
    };
    let stage_path = parent.join(&stage_name);
    let Ok(retired) = PackageDirectory::open(&stage_path) else {
        return Err(SettingsError::Committed);
    };
    let moved = directory_metadata(&retired).map_err(|_| SettingsError::Committed)?;
    if (moved.dev(), moved.ino()) != identity {
        if renameat_with(
            source.descriptor(),
            &stage_name,
            source.descriptor(),
            name,
            RenameFlags::NOREPLACE,
        )
        .is_err()
            || source.sync().is_err()
        {
            return Err(SettingsError::Committed);
        }
        let _ = rustix::fs::fchmod(directory.descriptor(), original_mode);
        return Err(SettingsError::Invalid);
    }
    if source.sync().is_err() {
        return Err(SettingsError::Committed);
    }
    remove_owned_tree(&stage_path, identity).map_err(|_| SettingsError::Committed)
}

fn rename_aside(parent: &SourceDirectory, name: &OsStr) -> Result<OsString, SettingsError> {
    for _ in 0..8 {
        let stage_name = format!(".rustx-skill-{}", uuid::Uuid::now_v7().simple());
        match renameat_with(
            parent.descriptor(),
            name,
            parent.descriptor(),
            stage_name.as_str(),
            RenameFlags::NOREPLACE,
        ) {
            Ok(()) => return Ok(OsString::from(stage_name)),
            Err(rustix::io::Errno::EXIST) => {}
            Err(error) => return Err(SettingsError::Io(error.into())),
        }
    }
    Err(SettingsError::Io(std::io::Error::other(
        "stage names exhausted",
    )))
}

/// Remove one unpublished or retired tree after proving it is still the inode
/// this owner created or renamed aside. A replaced symlink or directory is
/// left untouched, including its mode.
fn remove_owned_tree(path: &Path, identity: (u64, u64)) -> io::Result<()> {
    let directory = PackageDirectory::open(path)?;
    directory.verify()?;
    let metadata = directory_metadata(&directory)?;
    if (metadata.dev(), metadata.ino()) != identity {
        return Err(io::Error::other("refusing to clean a replaced skill stage"));
    }
    clear_owned_directory(directory.descriptor())?;
    let parent = path
        .parent()
        .ok_or_else(|| io::Error::other("skill stage has no parent"))?;
    let name = path
        .file_name()
        .ok_or_else(|| io::Error::other("skill stage has no name"))?;
    let parent = PackageDirectory::open(parent)?;
    parent.verify()?;
    let listed = rustix::fs::statat(parent.descriptor(), name, AtFlags::SYMLINK_NOFOLLOW)?;
    let opened = rustix::fs::fstat(directory.descriptor())?;
    if (listed.st_dev, listed.st_ino) != (opened.st_dev, opened.st_ino) {
        return Err(io::Error::other(
            "refusing to remove a replaced skill stage",
        ));
    }
    rustix::fs::unlinkat(parent.descriptor(), name, AtFlags::REMOVEDIR)?;
    Ok(())
}

fn clear_owned_directory(fd: &OwnedFd) -> io::Result<()> {
    let root = rustix::fs::fstat(fd)?;
    rustix::fs::fchmod(fd, Mode::from_raw_mode(0o700))?;
    let mut stack = vec![(fd.try_clone()?, OsString::new(), TreeNames::default())];
    while let Some((parent, _, names)) = stack.last_mut() {
        if let Some(name) = names.next(parent, true, || Ok(()))? {
            let listed = rustix::fs::statat(&*parent, &name, AtFlags::SYMLINK_NOFOLLOW)?;
            if !FileType::from_raw_mode(listed.st_mode).is_dir() {
                rustix::fs::unlinkat(&*parent, &name, AtFlags::empty())?;
                continue;
            }
            let child = rustix::fs::openat(&*parent, &name, OWNED_DIRECTORY, Mode::empty())?;
            let opened = rustix::fs::fstat(&child)?;
            if opened.st_dev != root.st_dev
                || (opened.st_dev, opened.st_ino) != (listed.st_dev, listed.st_ino)
            {
                return Err(io::Error::other(
                    "refusing to follow a replaced skill entry",
                ));
            }
            rustix::fs::fchmod(&child, Mode::from_raw_mode(0o700))?;
            stack.push((child, name, TreeNames::default()));
        } else {
            let (child, name, _) = stack.pop().expect("active directory");
            let Some((parent, _, _)) = stack.last() else {
                break;
            };
            let opened = rustix::fs::fstat(&child)?;
            let listed = rustix::fs::statat(parent, &name, AtFlags::SYMLINK_NOFOLLOW)?;
            if (listed.st_dev, listed.st_ino) != (opened.st_dev, opened.st_ino) {
                return Err(io::Error::other(
                    "refusing to remove a replaced skill entry",
                ));
            }
            rustix::fs::unlinkat(parent, &name, AtFlags::REMOVEDIR)?;
        }
    }
    Ok(())
}

fn bound_tree(
    endpoint: &LocalExecutionEndpoint,
    root: &Path,
    signal: &CancellationSignal,
    mut visit: impl FnMut(&Path, Visit, &EntryStamp) -> io::Result<()>,
) -> io::Result<[u8; 32]> {
    struct Frame {
        directory: Option<EntryStamp>,
        entries: std::vec::IntoIter<rustx_execution_protocol::PageEntry>,
        offset: Option<u32>,
        revision: Option<String>,
    }
    let frame = |directory| Frame {
        directory,
        entries: Vec::new().into_iter(),
        offset: Some(0),
        revision: None,
    };
    let mut stack = vec![frame(None)];
    let mut path = PathBuf::new();
    let mut hash = Sha256::new();
    while let Some(current) = stack.last_mut() {
        package_io::check_cancelled(signal)?;
        if let Some(entry) = current.entries.next() {
            path.push(entry.name);
            hash.update(digest(&(&path, &entry.metadata)).map_err(io::Error::other)?);
            match entry.metadata.kind {
                EntryKind::Directory => {
                    visit(&path, Visit::Enter, &entry.metadata)?;
                    stack.push(frame(Some(entry.metadata)));
                }
                EntryKind::RegularFile => {
                    visit(&path, Visit::File, &entry.metadata)?;
                    path.pop();
                }
                _ => return Err(io::ErrorKind::InvalidData.into()),
            }
        } else if let Some(offset) = current.offset {
            let deadline = Instant::now() + PAGE_REQUEST_TIMEOUT;
            let page = endpoint.read_workspace_source(
                &root.join(&path),
                deadline,
                |client, relative| {
                    client.directory_page_until(
                        relative,
                        offset,
                        u32::try_from(rustx_execution_protocol::MAX_DIRECTORY_PAGE_ENTRIES)
                            .expect("directory page limit"),
                        current.revision.as_deref(),
                        deadline,
                    )
                },
            )?;
            current.revision = Some(page.revision);
            current.entries = page.entries.into_iter();
            current.offset = page.next_offset;
        } else {
            if let Some(directory) = &current.directory {
                visit(&path, Visit::Leave, directory)?;
                path.pop();
            }
            stack.pop();
        }
    }
    Ok(hash.finalize().into())
}

fn upload_file(
    endpoint: &LocalExecutionEndpoint,
    source: &Path,
    path: &Path,
    signal: &CancellationSignal,
) -> io::Result<()> {
    let mut file = File::open(source)?;
    let mut buffer = vec![0; rustx_execution_protocol::MAX_RAW_CHUNK_BYTES];
    let mut offset = 0_u64;
    loop {
        package_io::check_cancelled(signal)?;
        let count = file.read(&mut buffer)?;
        if count == 0 && offset != 0 {
            break;
        }
        mutate_bound_skill(
            endpoint,
            TreeMutation::WriteUploadChunk {
                path: path.to_owned(),
                offset: offset.into(),
                data_base64: STANDARD.encode(&buffer[..count]),
            },
        )?;
        if count == 0 {
            break;
        }
        offset += count as u64;
    }
    Ok(())
}

fn download_file(
    endpoint: &LocalExecutionEndpoint,
    source: &Path,
    destination: &Path,
    entry: &EntryStamp,
    signal: &CancellationSignal,
) -> io::Result<()> {
    let mut file = File::options()
        .create_new(true)
        .write(true)
        .open(destination)?;
    let mut offset = 0;
    loop {
        package_io::check_cancelled(signal)?;
        let deadline = Instant::now() + PAGE_REQUEST_TIMEOUT;
        let chunk = endpoint.read_workspace_source(source, deadline, |client, path| {
            client.read_range_admitted(
                path,
                offset,
                u32::try_from(rustx_execution_protocol::MAX_RAW_CHUNK_BYTES).expect("range bound"),
                Some(&entry.stamp.revision),
                deadline,
                || package_io::check_cancelled(signal),
                || (),
            )
        })?;
        if chunk.metadata != entry.stamp {
            return Err(io::ErrorKind::InvalidData.into());
        }
        file.write_all(&chunk.bytes)?;
        let Some(next) = chunk.next_offset else { break };
        offset = next;
    }
    file.set_permissions(Permissions::from_mode(entry.mode & 0o777))?;
    file.sync_all()
}

fn mutate_bound_skill(endpoint: &LocalExecutionEndpoint, mutation: TreeMutation) -> io::Result<()> {
    let lifetime = endpoint.workspace_lifetime();
    endpoint.mutate_tree(mutation, || {
        if lifetime.is_cancelled() {
            Err(io::ErrorKind::NotConnected.into())
        } else {
            Ok(())
        }
    })
}

fn bound_skill_copy_selection(
    manager: &UserConfigManager,
    endpoint: &LocalExecutionEndpoint,
    name: &str,
) -> Result<(), SettingsError> {
    use crate::local_runtime::{agent_resources, resource_directory::BoundDefinitions};
    let root = manager.resource_root(&SourceTarget::User).join("agents");
    let captured =
        BoundDefinitions::capture_agents(endpoint).map_err(|_| SettingsError::Invalid)?;
    let (global, _) =
        agent_resources::load_authorized(None, &root).map_err(|_| SettingsError::Invalid)?;
    let (project, _) = agent_resources::load(Some(endpoint.workspace()), &root, Some(&captured))
        .map_err(|_| SettingsError::Invalid)?;
    let selected = global
        .definitions()
        .chain(project.definitions())
        .any(|agent| agent.skills().iter().any(|selected| selected == name));
    if selected {
        return Err(SettingsError::TransferRejected(
            TransferRejection::NameEnabled,
        ));
    }
    Ok(())
}

impl UserConfigManager {
    #[allow(clippy::too_many_lines)]
    pub(in crate::local_runtime) fn transfer_bound_skill(
        &self,
        endpoint: &LocalExecutionEndpoint,
        from: SourceScope,
        operation: TransferOperation,
        source_name: &str,
        destination_name: &str,
        expected: &str,
    ) -> Result<String, SettingsError> {
        use crate::local_runtime::plugin_management::directory::source_io;
        validate_skill_name(source_name).map_err(|_| SettingsError::Invalid)?;
        validate_skill_name(destination_name).map_err(|_| SettingsError::Invalid)?;
        let user = SourceTarget::User;
        let user_collection = self.skill_collection(&user);
        let project_collection = endpoint.workspace().join(".agents").join(SKILLS_ROOT);
        let to_project = from == SourceScope::User;
        let moving = operation == TransferOperation::Move;
        let rewrite = !moving || source_name != destination_name;
        let staged_user = if to_project {
            let package =
                self.skill_for_operation(&user, &user_collection, source_name, expected)?;
            let source = managed_root(&package, &user_collection)
                .ok_or(SettingsError::Invalid)?
                .to_path_buf();
            let source_dir = PackageDirectory::open(&source).map_err(SettingsError::Io)?;
            let snapshot =
                Tree::scan(&source_dir, &self.resource_io, true).map_err(SettingsError::Io)?;
            let local = tempfile::tempdir().map_err(SettingsError::Io)?;
            snapshot
                .copy_to(&source_dir, local.path(), &self.resource_io, || {
                    #[cfg(test)]
                    self.test_hooks.reach("skill_content_preparing");
                })
                .map_err(SettingsError::Io)?;
            Some((source, source_dir, snapshot, local))
        } else {
            None
        };
        let user_dir = if to_project {
            SourceDirectory::observe(&user_collection)
                .map_err(SettingsError::Io)?
                .ok_or(SettingsError::Invalid)?
        } else {
            SourceDirectory::create_directory(&user_collection).map_err(SettingsError::Io)?
        };
        let _lock = user_dir
            .lock(OsStr::new(SKILLS_ROOT))
            .map_err(SettingsError::Io)?;
        let client_identity = endpoint
            .read_workspace_source(
                &project_collection,
                std::time::Instant::now() + PAGE_REQUEST_TIMEOUT,
                |client, path| match client.entry_metadata(path) {
                    Ok(entry) => Ok(Some(entry.stamp.identity)),
                    Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(None),
                    Err(error) => Err(error),
                },
            )
            .map_err(source_io)?;
        let (device, inode) = user_dir.identity();
        if client_identity.as_deref() == Some(&format!("{device}:{inode}")) {
            return Err(SettingsError::TransferRejected(
                TransferRejection::SameDirectory,
            ));
        }
        let read_project = || {
            SkillDiscovery::with_config(SkillDiscoveryConfig {
                automatic: vec![AutomaticSkillRoot {
                    source: SkillSource::Workspace,
                    root: project_collection.clone(),
                }],
            })
            .with_cancellation(self.resource_io.clone())
            .verify_bound(endpoint)
            .map_err(source_io)
        };
        let users = self.discover_skill_scope(&user, &user_collection);
        let projects = read_project()?;
        for (catalog, source) in [(&users, to_project), (&projects, !to_project)] {
            if !(source && source_name == destination_name && moving)
                && catalog
                    .provenance
                    .iter()
                    .chain(&catalog.invalid)
                    .any(|row| row.name == destination_name)
            {
                return Err(SettingsError::TransferRejected(
                    TransferRejection::NameTaken,
                ));
            }
        }
        if !moving {
            bound_skill_copy_selection(self, endpoint, destination_name)?;
        }
        let missing = || SettingsError::Conflict {
            scope: from,
            expected: expected.into(),
            actual: "missing".into(),
        };
        if let Some((source, source_dir, snapshot, local)) = staged_user {
            if rewrite {
                crate::skills::frontmatter::rewrite(
                    &local.path().join(SKILL_MARKDOWN_FILE),
                    destination_name,
                    !moving,
                    &self.resource_io,
                )
                .map_err(SettingsError::Io)?;
            }
            let stage = project_collection.join(format!(".rustx-skill-{}", uuid::Uuid::new_v4()));
            if client_identity.is_none() {
                mutate_bound_skill(
                    endpoint,
                    TreeMutation::CreateDirectory {
                        path: project_collection.clone(),
                        recursive: true,
                    },
                )
                .map_err(source_io)?;
            }
            mutate_bound_skill(
                endpoint,
                TreeMutation::CreateDirectory {
                    path: stage.clone(),
                    recursive: false,
                },
            )
            .map_err(source_io)?;
            let deadline = Instant::now() + PAGE_REQUEST_TIMEOUT;
            let identity = endpoint
                .read_workspace_source(&stage, deadline, |client, path| {
                    client
                        .entry_metadata_until(path, deadline)
                        .map(|entry| entry.stamp.identity)
                })
                .map_err(|_| SettingsError::Committed)?;
            let mut published = false;
            let transfer = (|| {
                let uploaded = Tree::walk(
                    &source_dir,
                    &self.resource_io,
                    true,
                    |relative, event, meta| {
                        let path = stage.join(relative);
                        match event {
                            Visit::Enter => {
                                return mutate_bound_skill(
                                    endpoint,
                                    TreeMutation::CreateDirectory {
                                        path,
                                        recursive: false,
                                    },
                                );
                            }
                            Visit::File => upload_file(
                                endpoint,
                                &local.path().join(relative),
                                &path,
                                &self.resource_io,
                            )?,
                            Visit::Leave => {}
                        }
                        #[cfg(test)]
                        if self.test_hooks.fault("cancel_skill_upload") {
                            self.resource_io.cancel();
                        }
                        package_io::check_cancelled(&self.resource_io)?;
                        mutate_bound_skill(
                            endpoint,
                            TreeMutation::SetSkillMode {
                                path,
                                mode: meta.mode() & 0o777,
                            },
                        )
                    },
                )
                .map_err(source_io)?;
                self.skill_for_operation(&user, &user_collection, source_name, expected)?;
                let latest =
                    Tree::scan(&source_dir, &self.resource_io, true).map_err(SettingsError::Io)?;
                if snapshot != uploaded || snapshot != latest {
                    return Err(SettingsError::Invalid);
                }
                mutate_bound_skill(
                    endpoint,
                    TreeMutation::PublishDirectory {
                        source: stage.clone(),
                        identity: identity.clone(),
                        destination: project_collection.join(destination_name),
                        root_mode: snapshot.root_mode & 0o777,
                    },
                )
                .map_err(|error| {
                    if error.kind() == io::ErrorKind::AlreadyExists {
                        SettingsError::TransferRejected(TransferRejection::NameTaken)
                    } else {
                        source_io(error)
                    }
                })?;
                published = true;
                let installed_catalog = read_project().map_err(|_| SettingsError::Committed)?;
                let installed = installed_catalog
                    .packages
                    .iter()
                    .find(|skill| skill.name() == destination_name)
                    .ok_or(SettingsError::Committed)?;
                let revision = BoundOperation::capture(installed, endpoint)
                    .ok()
                    .flatten()
                    .and_then(|operation| operation.revision(installed).ok())
                    .ok_or(SettingsError::Committed)?;
                if moving {
                    if snapshot
                        != Tree::scan(&source_dir, &self.resource_io, true)
                            .map_err(|_| SettingsError::Committed)?
                    {
                        return Err(SettingsError::Committed);
                    }
                    retire(&source, &source_dir).map_err(|_| SettingsError::Committed)?;
                }
                Ok(revision)
            })();
            if !published {
                mutate_bound_skill(
                    endpoint,
                    TreeMutation::DiscardSkillStage {
                        path: stage,
                        identity,
                    },
                )
                .map_err(|_| SettingsError::Committed)?;
            }
            return transfer;
        }
        let package = projects
            .packages
            .iter()
            .find(|skill| skill.name() == source_name)
            .ok_or_else(missing)?;
        let source = BoundOperation::capture(package, endpoint)
            .map_err(source_io)?
            .ok_or_else(missing)?;
        let actual = source.revision(package)?;
        if actual != expected {
            return Err(SettingsError::Conflict {
                scope: from,
                expected: expected.into(),
                actual,
            });
        }
        let mut stage = OwnedStage::create(&user_collection).map_err(SettingsError::Io)?;
        let entries = bound_tree(
            endpoint,
            source.root,
            &self.resource_io,
            |relative, event, entry| {
                let destination = stage.path().join(relative);
                match event {
                    Visit::Enter => fs::create_dir(destination),
                    Visit::File => download_file(
                        endpoint,
                        &source.root.join(relative),
                        &destination,
                        entry,
                        &self.resource_io,
                    ),
                    Visit::Leave => {
                        let file = File::open(destination)?;
                        file.set_permissions(Permissions::from_mode(entry.mode & 0o777))?;
                        file.sync_all()
                    }
                }
            },
        )
        .map_err(source_io)?;
        let revalidate = || bound_tree(endpoint, source.root, &self.resource_io, |_, _, _| Ok(()));
        if rewrite {
            crate::skills::frontmatter::rewrite(
                &stage.path().join(SKILL_MARKDOWN_FILE),
                destination_name,
                !moving,
                &self.resource_io,
            )
            .map_err(SettingsError::Io)?;
        }
        let stage_directory = File::open(stage.path()).map_err(SettingsError::Io)?;
        stage_directory
            .set_permissions(Permissions::from_mode(source.directory.mode))
            .and_then(|()| stage_directory.sync_all())
            .map_err(SettingsError::Io)?;
        if revalidate().map_err(source_io)? != entries {
            return Err(SettingsError::Invalid);
        }
        publish(
            &mut stage,
            &user_dir,
            &user_collection.join(destination_name),
        )?;
        let revision = self
            .discover_skill_scope(&user, &user_collection)
            .packages
            .into_iter()
            .find(|skill| skill.name() == destination_name)
            .and_then(|skill| operation_revision(&skill, &user_collection))
            .ok_or(SettingsError::Committed)?;
        if moving {
            if revalidate().map_err(|_| SettingsError::Committed)? != entries {
                return Err(SettingsError::Committed);
            }
            source
                .retire(endpoint)
                .map_err(|_| SettingsError::Committed)?;
        }
        Ok(revision)
    }

    fn skill_collection(&self, target: &SourceTarget) -> PathBuf {
        self.resource_root(target).join(SKILLS_ROOT)
    }

    fn discover_skill_scope(&self, target: &SourceTarget, root: &Path) -> SkillDiscoveryOutcome {
        let source = match target {
            SourceTarget::User => SkillSource::User,
            SourceTarget::Workspace { .. } => SkillSource::Workspace,
        };
        SkillDiscovery::with_config(SkillDiscoveryConfig {
            automatic: vec![AutomaticSkillRoot {
                source,
                root: root.to_path_buf(),
            }],
        })
        .with_cancellation(self.resource_io.clone())
        .discover()
    }

    fn skill_for_operation(
        &self,
        target: &SourceTarget,
        collection: &Path,
        name: &str,
        expected: &str,
    ) -> Result<SkillPackage, SettingsError> {
        let package = self
            .discover_skill_scope(target, collection)
            .packages
            .into_iter()
            .find(|package| package.name() == name);
        let actual = package
            .as_ref()
            .and_then(|package| operation_revision(package, collection))
            .unwrap_or_else(|| "missing".into());
        if actual != expected {
            return Err(SettingsError::Conflict {
                scope: target.scope(),
                expected: expected.into(),
                actual,
            });
        }
        package.ok_or(SettingsError::Invalid)
    }

    pub(in crate::local_runtime) fn delete_skill(
        &self,
        target: &SourceTarget,
        name: &str,
        expected: &str,
    ) -> Result<String, SettingsError> {
        let collection = self.skill_collection(target);
        let directory = SourceDirectory::observe(&collection)
            .map_err(SettingsError::Io)?
            .ok_or(SettingsError::Invalid)?;
        let _lock = directory
            .lock(OsStr::new(SKILLS_ROOT))
            .map_err(SettingsError::Io)?;
        let checked_root = || {
            if !expected.starts_with("restore:") {
                let package = self.skill_for_operation(target, &collection, name, expected)?;
                return managed_root(&package, &collection)
                    .map(Path::to_owned)
                    .ok_or(SettingsError::Invalid);
            }
            let workspace = target.workspace().ok_or(SettingsError::Invalid)?;
            let discovery = self
                .discover_skills(Some(workspace))
                .ok_or(SettingsError::Invalid)?;
            let restore = Restore::capture(workspace, None, &discovery, name);
            if let Some(operation) = &restore
                && operation.revision == expected
            {
                return Ok(operation.root.to_path_buf());
            }
            Err(SettingsError::Conflict {
                scope: target.scope(),
                expected: expected.into(),
                actual: restore.map_or_else(|| "missing".into(), |operation| operation.revision),
            })
        };
        let root = checked_root()?;
        let package_dir = PackageDirectory::open(&root).map_err(SettingsError::Io)?;
        Tree::scan(&package_dir, &self.resource_io, false).map_err(|_| SettingsError::Invalid)?;
        checked_root()?;
        retire(&root, &package_dir)?;
        Ok("missing".into())
    }

    pub(in crate::local_runtime) fn prepare_skill_content(
        &self,
        target: &SourceTarget,
        expected: &str,
        mutation: &SourceMutation,
    ) -> Result<Option<PreparedSkillTransfer>, SettingsError> {
        let SourceMutation::ResourceTransfer {
            from,
            operation,
            resource:
                ResourceTransfer::Skill {
                    source,
                    destination,
                },
        } = mutation
        else {
            return Ok(None);
        };
        if target.scope() != SourceScope::Workspace {
            return Err(SettingsError::Invalid);
        }
        let user = SourceTarget::User;
        let (source_target, destination_target) = if *from == SourceScope::User {
            (user, target.clone())
        } else {
            (target.clone(), user)
        };
        self.prepare_skill_transfer(
            &source_target,
            &destination_target,
            *operation,
            source,
            destination,
            expected,
        )
        .map(Some)
    }

    pub(in crate::local_runtime) fn prepare_skill_transfer(
        &self,
        source_target: &SourceTarget,
        destination_target: &SourceTarget,
        operation: TransferOperation,
        source_name: &str,
        destination_name: &str,
        expected: &str,
    ) -> Result<PreparedSkillTransfer, SettingsError> {
        validate_skill_name(destination_name).map_err(|_| SettingsError::Invalid)?;
        if operation == TransferOperation::Copy && source_name == destination_name {
            return Err(SettingsError::TransferRejected(
                TransferRejection::NameTaken,
            ));
        }
        let source_collection = self.skill_collection(source_target);
        let destination_collection = self.skill_collection(destination_target);
        let source = SourceDirectory::observe(&source_collection)
            .map_err(SettingsError::Io)?
            .ok_or(SettingsError::Invalid)?;
        let destination = SourceDirectory::create_directory(&destination_collection)
            .map_err(SettingsError::Io)?;
        if source.within(&destination).map_err(SettingsError::Io)?
            || destination.within(&source).map_err(SettingsError::Io)?
        {
            return Err(SettingsError::TransferRejected(
                TransferRejection::SameDirectory,
            ));
        }
        let package =
            self.skill_for_operation(source_target, &source_collection, source_name, expected)?;
        let root = managed_root(&package, &source_collection).ok_or(SettingsError::Invalid)?;
        let package_dir = PackageDirectory::open(root).map_err(SettingsError::Io)?;
        let moving = operation == TransferOperation::Move;
        self.admit_skill_destination(
            source_target,
            destination_target,
            source_name,
            destination_name,
            moving,
        )?;
        let identity = directory_metadata(&package_dir).map_err(SettingsError::Io)?;
        let source_identity = (identity.dev(), identity.ino());
        let stage = OwnedStage::create(&destination_collection).map_err(SettingsError::Io)?;
        let tree = Tree::scan(&package_dir, &self.resource_io, true)
            .map_err(|_| SettingsError::Invalid)?;
        if let Err(error) = tree.copy_to(&package_dir, stage.path(), &self.resource_io, || {
            #[cfg(test)]
            self.test_hooks.reach("skill_content_preparing");
        }) {
            return Err(self.classify_staging_failure(
                source_target,
                &source_collection,
                source_name,
                expected,
                &tree,
                error,
            ));
        }
        if (!moving || source_name != destination_name)
            && let Err(error) = crate::skills::frontmatter::rewrite(
                &stage.path().join(SKILL_MARKDOWN_FILE),
                destination_name,
                !moving,
                &self.resource_io,
            )
        {
            return Err(self.classify_staging_failure(
                source_target,
                &source_collection,
                source_name,
                expected,
                &tree,
                error,
            ));
        }
        let restored = Tree::walk(
            &package_dir,
            &self.resource_io,
            true,
            |relative, event, meta| {
                if matches!(event, Visit::Leave) {
                    let directory = File::open(stage.path().join(relative))?;
                    directory.set_permissions(Permissions::from_mode(meta.mode() & 0o777))?;
                    directory.sync_all()?;
                }
                Ok(())
            },
        )
        .map_err(SettingsError::Io)?;
        if restored != tree {
            return Err(SettingsError::Invalid);
        }
        File::open(stage.path())
            .and_then(|file| file.sync_all())
            .map_err(SettingsError::Io)?;
        Ok(PreparedSkillTransfer {
            source_target: source_target.clone(),
            destination_target: destination_target.clone(),
            operation,
            source_name: source_name.to_owned(),
            destination_name: destination_name.to_owned(),
            expected: expected.to_owned(),
            stage,
            tree,
            source_identity,
        })
    }

    pub(in crate::local_runtime) fn commit_skill_transfer(
        &self,
        prepared: PreparedSkillTransfer,
    ) -> Result<String, SettingsError> {
        let PreparedSkillTransfer {
            source_target,
            destination_target,
            operation,
            source_name,
            destination_name,
            expected,
            mut stage,
            tree,
            source_identity,
        } = prepared;
        let source_collection = self.skill_collection(&source_target);
        let destination_collection = self.skill_collection(&destination_target);
        let source = SourceDirectory::observe(&source_collection)
            .map_err(SettingsError::Io)?
            .ok_or(SettingsError::Invalid)?;
        let destination = SourceDirectory::create_directory(&destination_collection)
            .map_err(SettingsError::Io)?;
        if source.within(&destination).map_err(SettingsError::Io)?
            || destination.within(&source).map_err(SettingsError::Io)?
        {
            return Err(SettingsError::TransferRejected(
                TransferRejection::SameDirectory,
            ));
        }
        let (_first, _second) = lock_skill_collections(&source_target, &source, &destination)?;
        let package =
            self.skill_for_operation(&source_target, &source_collection, &source_name, &expected)?;
        let root = managed_root(&package, &source_collection).ok_or(SettingsError::Invalid)?;
        let package_dir = PackageDirectory::open(root).map_err(SettingsError::Io)?;
        let identity = directory_metadata(&package_dir).map_err(SettingsError::Io)?;
        if (identity.dev(), identity.ino()) != source_identity || identity.mode() != tree.root_mode
        {
            return Err(SettingsError::Invalid);
        }
        let moving = operation == TransferOperation::Move;
        self.admit_skill_destination(
            &source_target,
            &destination_target,
            &source_name,
            &destination_name,
            moving,
        )?;
        let latest = Tree::scan(&package_dir, &self.resource_io, true)
            .map_err(|_| SettingsError::Invalid)?;
        if latest != tree || !source.holds() {
            return Err(SettingsError::Invalid);
        }
        let installed = destination_collection.join(&destination_name);
        let installed_directory = publish(&mut stage, &destination, &installed)?;
        rustix::fs::fchmod(
            installed_directory.descriptor(),
            Mode::from_raw_mode((tree.root_mode & 0o777) as _),
        )
        .map_err(|_| SettingsError::Committed)?;
        // The chmod rewrites the published directory's own inode: sync that
        // inode through the held descriptor before the mode is durable.
        super::super::settings::sync(installed_directory.descriptor(), &installed)
            .map_err(|_| SettingsError::Committed)?;
        let visible = self
            .discover_skill_scope(&destination_target, &destination_collection)
            .packages
            .into_iter()
            .find(|package| {
                package.name() == destination_name
                    && package.instruction_source() == installed.join(SKILL_MARKDOWN_FILE)
            });
        let Some(revision) = visible
            .as_ref()
            .and_then(|package| operation_revision(package, &destination_collection))
        else {
            retire(&installed, &installed_directory).map_err(|_| SettingsError::Committed)?;
            return Err(SettingsError::Invalid);
        };
        if moving {
            installed_directory
                .verify()
                .map_err(|_| SettingsError::Committed)?;
            let final_source = Tree::scan(&package_dir, &self.resource_io, true)
                .map_err(|_| SettingsError::Committed)?;
            if final_source != tree {
                return Err(SettingsError::Committed);
            }
            retire(root, &package_dir).map_err(|_| SettingsError::Committed)?;
        }
        Ok(revision)
    }

    pub(in crate::local_runtime) fn transfer_skill(
        &self,
        source_target: &SourceTarget,
        destination_target: &SourceTarget,
        operation: TransferOperation,
        source_name: &str,
        destination_name: &str,
        expected: &str,
    ) -> Result<String, SettingsError> {
        let prepared = self.prepare_skill_transfer(
            source_target,
            destination_target,
            operation,
            source_name,
            destination_name,
            expected,
        )?;
        self.commit_skill_transfer(prepared)
    }

    #[cfg(test)]
    pub(crate) fn skill_operation_revision(
        &self,
        target: &SourceTarget,
        name: &str,
    ) -> Option<String> {
        let collection = self.skill_collection(target);
        let package = self
            .discover_skill_scope(target, &collection)
            .packages
            .into_iter()
            .find(|package| package.name() == name)?;
        operation_revision(&package, &collection)
    }

    fn classify_staging_failure(
        &self,
        source_target: &SourceTarget,
        collection: &Path,
        name: &str,
        expected: &str,
        snapshot: &Tree,
        _error: io::Error,
    ) -> SettingsError {
        let package = match self.skill_for_operation(source_target, collection, name, expected) {
            Ok(package) => package,
            Err(error) => return error,
        };
        let Some(root) = managed_root(&package, collection) else {
            return SettingsError::Invalid;
        };
        let changed = PackageDirectory::open(root)
            .and_then(|directory| Tree::scan(&directory, &self.resource_io, true));
        match changed {
            Ok(latest) if latest != *snapshot => SettingsError::Invalid,
            Ok(_) => SettingsError::Io(std::io::Error::other(
                "post-operation tree still equals its snapshot",
            )),
            Err(error) => match self.skill_for_operation(source_target, collection, name, expected)
            {
                Err(error @ SettingsError::Conflict { .. }) => error,
                _ => SettingsError::Io(error),
            },
        }
    }

    fn admit_skill_destination(
        &self,
        source: &SourceTarget,
        destination: &SourceTarget,
        source_name: &str,
        name: &str,
        moving: bool,
    ) -> Result<(), SettingsError> {
        for target in [source, destination] {
            let collection = self.skill_collection(target);
            let discovered = self.discover_skill_scope(target, &collection);
            if !(target == source && source_name == name && moving)
                && discovered
                    .provenance
                    .iter()
                    .chain(&discovered.invalid)
                    .any(|row| row.name == name)
            {
                return Err(SettingsError::TransferRejected(
                    TransferRejection::NameTaken,
                ));
            }
            if !moving {
                let (agents, _) = crate::local_runtime::agent_resources::load_authorized(
                    target.workspace(),
                    &self.resource_root(&SourceTarget::User).join("agents"),
                )
                .map_err(|_| SettingsError::Invalid)?;
                let named_selected = agents
                    .definitions()
                    .any(|agent| agent.skills().iter().any(|selected| selected == name));
                if named_selected {
                    return Err(SettingsError::TransferRejected(
                        TransferRejection::NameEnabled,
                    ));
                }
            }
        }
        Ok(())
    }
}
