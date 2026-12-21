mod snapshot;

use std::ffi::OsStr;
use std::fs::File;
use std::io::{self, Write};
use std::os::unix::fs::MetadataExt as _;
use std::path::Path;

use rustix::fs::{self, AtFlags, Mode, OFlags, RenameFlags};
use rustx_confined_fs::PackageDirectory;
use rustx_execution_protocol::ClientReply;
use rustx_execution_protocol::machine::{
    DirectoryError, DirectoryIdentity, ResolvedDirectory, WorkspaceOperation, WorkspaceResult,
    valid_workspace_id,
};
use snapshot::Snapshot;

pub(super) fn reply(user_root: &Path, operation: WorkspaceOperation) -> ClientReply {
    run(user_root, operation).map_or_else(
        |_| ClientReply::DirectoryError(DirectoryError::Invalid),
        ClientReply::Workspace,
    )
}

fn require(ok: bool) -> io::Result<()> {
    if ok {
        Ok(())
    } else {
        Err(io::ErrorKind::InvalidInput.into())
    }
}

fn optional<T>(result: io::Result<T>) -> io::Result<Option<T>> {
    match result {
        Ok(value) => Ok(Some(value)),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(e),
    }
}

fn identity(dir: &PackageDirectory) -> io::Result<DirectoryIdentity> {
    dir.verify()?;
    let meta = File::from(dir.descriptor().try_clone()?).metadata()?;
    Ok(DirectoryIdentity {
        device: meta.dev().into(),
        inode: meta.ino().into(),
    })
}

fn mkdir(parent: &PackageDirectory, name: &OsStr) -> io::Result<PackageDirectory> {
    parent.verify()?;
    match fs::mkdirat(parent.descriptor(), name, Mode::RWXU) {
        Ok(()) => fs::fsync(parent.descriptor())?,
        Err(rustix::io::Errno::EXIST) => (),
        Err(e) => return Err(e.into()),
    }
    parent.child(name)
}

fn managed_root(user_root: &Path) -> io::Result<PackageDirectory> {
    let parent = PackageDirectory::open(user_root.parent().ok_or(io::ErrorKind::InvalidInput)?)?;
    let user = mkdir(
        &parent,
        user_root.file_name().ok_or(io::ErrorKind::InvalidInput)?,
    )?;
    let managed = mkdir(&user, OsStr::new("workspaces"))?;
    let meta = File::from(managed.descriptor().try_clone()?).metadata()?;
    require(meta.uid() == nix::unistd::geteuid().as_raw() && meta.mode() & 0o777 == 0o700)?;
    Ok(managed)
}

fn inspect(user_root: &Path, source: &ResolvedDirectory) -> io::Result<Snapshot> {
    require(source.path != user_root && !source.path.starts_with(user_root.join(".agents")))?;
    let root = PackageDirectory::open(&source.path)?;
    require(identity(&root)? == source.identity)?;
    Snapshot::inspect(&root)
}

fn run(user_root: &Path, operation: WorkspaceOperation) -> io::Result<WorkspaceResult> {
    let id = match &operation {
        WorkspaceOperation::Inspect { source } => {
            let mut result = inspect(user_root, source)?.result();
            result.directory = Some(source.clone());
            return Ok(result);
        }
        WorkspaceOperation::Stage { id, .. }
        | WorkspaceOperation::Publish { id, .. }
        | WorkspaceOperation::Delete { id, .. } => id.clone(),
    };
    require(valid_workspace_id(&id))?;
    let path = user_root.join("workspaces");
    let root = managed_root(user_root)?;
    let lock = File::from(root.descriptor().try_clone()?);
    lock.try_lock()?;
    let stage = format!(".stage-{id}");
    let mut result = WorkspaceResult::default();
    match operation {
        WorkspaceOperation::Inspect { .. } => unreachable!(),
        WorkspaceOperation::Stage { source, digest, .. } => {
            require(optional(root.entry_metadata(Path::new(&id)))?.is_none())?;
            let snapshot = source
                .as_ref()
                .map(|source| inspect(user_root, source))
                .transpose()?
                .unwrap_or_default();
            require(if source.is_some() {
                snapshot.digest() == digest
            } else {
                digest.is_empty()
            })?;
            let dir = reserve_owned_stage(&root, &stage, &id)?;
            let physical = identity(&dir)?;
            let staged = (|| {
                for (key, (exec, bytes)) in &snapshot.files {
                    write_new(&dir, Path::new(key), *exec, bytes)?;
                }
                verify_stage(&dir, &digest)?;
                if let Some(source) = source {
                    require(inspect(user_root, &source)? == snapshot)?;
                }
                dir.verify()
            })();
            if let Err(error) = staged {
                remove(&root, &stage, &id, physical)?;
                return Err(error);
            }
            result.directory = Some(ResolvedDirectory {
                path: path.join(stage),
                identity: physical,
            });
            result.digest = digest;
        }
        WorkspaceOperation::Publish {
            identity: expected,
            digest,
            ..
        } => {
            if let Some(dir) = optional(root.child(stage.as_ref()))? {
                verify_owner(&dir, &id, expected)?;
                verify_stage(&dir, &digest)?;
                dir.verify()?;
                rename(&root, &stage, &id)?;
            }
            let published = root.child(id.as_ref())?;
            verify_owner(&published, &id, expected)?;
            verify_stage(&published, &digest)?;
            result.directory = Some(ResolvedDirectory {
                path: path.join(id),
                identity: expected,
            });
            result.digest = digest;
        }
        WorkspaceOperation::Delete {
            identity: expected, ..
        } => {
            let retired = format!(".delete-{id}");
            if let Some(dir) = optional(root.child(id.as_ref()))? {
                verify_owner(&dir, &id, expected)?;
                rename(&root, &id, &retired)?;
            }
            if optional(root.child(retired.as_ref()))?.is_some() {
                remove(&root, &retired, &id, expected)?;
            }
        }
    }
    root.verify()?;
    Ok(result)
}

fn verify_stage(dir: &PackageDirectory, digest: &str) -> io::Result<()> {
    if digest.is_empty() {
        return require(dir.names(1)?.is_empty());
    }
    require(Snapshot::staged(dir)?.digest() == digest)
}

fn rename(root: &PackageDirectory, from: &str, to: &str) -> io::Result<()> {
    root.verify()?;
    fs::renameat_with(
        root.descriptor(),
        from,
        root.descriptor(),
        to,
        RenameFlags::NOREPLACE,
    )?;
    fs::fsync(root.descriptor())?;
    Ok(())
}

fn write_new(dir: &PackageDirectory, path: &Path, exec: bool, bytes: &[u8]) -> io::Result<()> {
    let mut parent = dir.descend(Path::new("."))?;
    for part in path.parent().ok_or(io::ErrorKind::InvalidInput)? {
        parent = mkdir(&parent, part)?;
    }
    let name = path.file_name().ok_or(io::ErrorKind::InvalidInput)?;
    let mut file = File::from(fs::openat(
        parent.descriptor(),
        name,
        OFlags::WRONLY | OFlags::CREATE | OFlags::EXCL | OFlags::NOFOLLOW | OFlags::CLOEXEC,
        if exec {
            Mode::RWXU
        } else {
            Mode::RUSR | Mode::WUSR
        },
    )?);
    file.write_all(bytes)?;
    file.sync_all()?;
    fs::fsync(parent.descriptor())?;
    parent.verify()
}

const OWNER: &str = "user.rustx.workspace";

fn verify_owner(dir: &PackageDirectory, id: &str, expected: DirectoryIdentity) -> io::Result<()> {
    require(identity(dir)? == expected)?;
    let mut owner = [0u8; 36];
    let size = fs::fgetxattr(dir.descriptor(), OWNER, &mut owner[..])?;
    require(&owner[..size] == id.as_bytes())
}

fn reserve_owned_stage(
    root: &PackageDirectory,
    stage: &str,
    id: &str,
) -> io::Result<PackageDirectory> {
    if let Some(dir) = optional(root.child(stage.as_ref()))? {
        if dir.names(1).is_ok_and(|entries| entries.is_empty()) {
            dir.verify()?;
            fs::unlinkat(root.descriptor(), stage, AtFlags::REMOVEDIR)?;
        } else {
            remove(root, stage, id, identity(&dir)?)?;
        }
    }
    fs::mkdirat(root.descriptor(), stage, Mode::RWXU)?;
    let dir = root.child(stage.as_ref())?;
    fs::fsetxattr(
        dir.descriptor(),
        OWNER,
        id.as_bytes(),
        fs::XattrFlags::CREATE,
    )?;
    fs::fsync(dir.descriptor())?;
    fs::fsync(root.descriptor())?;
    Ok(dir)
}

fn remove(
    root: &PackageDirectory,
    name: &str,
    id: &str,
    expected: DirectoryIdentity,
) -> io::Result<()> {
    let dir = root.child(name.as_ref())?;
    verify_owner(&dir, id, expected)?;
    clear(&dir, expected, 0)?;
    dir.verify()?;
    fs::unlinkat(root.descriptor(), name, AtFlags::REMOVEDIR)?;
    fs::fsync(root.descriptor())?;
    Ok(())
}

fn clear(dir: &PackageDirectory, expected: DirectoryIdentity, depth: usize) -> io::Result<()> {
    require(depth < 256)?;
    dir.visit_names(|entry| {
        dir.verify()?;
        let flags = if dir.entry_metadata(Path::new(entry))?.is_directory {
            let child = dir.child(entry)?;
            require(identity(&child)?.device == expected.device)?;
            clear(&child, expected, depth + 1)?;
            child.verify()?;
            AtFlags::REMOVEDIR
        } else {
            AtFlags::empty()
        };
        fs::unlinkat(dir.descriptor(), entry, flags)?;
        Ok(())
    })
}

#[cfg(test)]
mod tests;
