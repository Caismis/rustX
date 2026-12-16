//! Bounded, descriptor-relative file tree mutations in the Client workspace.
use crate::mutation::Arbitration;
use base64::{Engine as _, engine::general_purpose::STANDARD};
use progress::{Authority, with_mutation};
use rustix::fs::{AtFlags, Mode, OFlags};
use rustx_confined_fs::{Expectation, FileMetadata, PackageDirectory, WriteTarget};
use rustx_execution_protocol::skills::valid_skill_stage_name;
use rustx_execution_protocol::{ClientReply, MAX_RAW_CHUNK_BYTES, TreeMutation, TreeProgress};
use std::ffi::{OsStr, OsString};
use std::fs::File;
use std::io::{self, Write};
use std::os::unix::fs::MetadataExt as _;
use std::path::{Component, Path};
use walk::Removal;

#[cfg(test)]
mod capacity_tests;
mod progress;
mod walk;

pub(super) fn mutate(
    root: &PackageDirectory,
    arbitration: &Arbitration,
    request: &TreeMutation,
    report: &mut dyn FnMut(TreeProgress) -> io::Result<()>,
) -> ClientReply {
    with_mutation(arbitration, report, |authority| {
        execute(root, authority, request)
    })
}

pub(super) fn remove_upload_batch(
    root: &PackageDirectory,
    arbitration: &Arbitration,
    batch_id: &str,
    report: &mut dyn FnMut(TreeProgress) -> io::Result<()>,
) -> ClientReply {
    with_mutation(arbitration, report, |authority| {
        let agents = match root.child(OsStr::new(".agents")) {
            Err(error) if error.kind() == io::ErrorKind::NotFound => {
                return sync_cleanup_parent(root);
            }
            result => result?,
        };
        let directory = match agents.child(OsStr::new("uploads")) {
            Err(error) if error.kind() == io::ErrorKind::NotFound => {
                return sync_cleanup_parent(&agents);
            }
            result => result?,
        };
        walk::remove(
            &directory,
            OsStr::new(batch_id),
            true,
            true,
            authority,
            Removal::UploadDirectory,
        )
    })
}

// Retried cleanup can observe an unlink that has yet to reach durable storage.
pub(super) fn sync_cleanup_parent(directory: &PackageDirectory) -> io::Result<()> {
    directory.verify()?;
    #[cfg(test)]
    if FAIL_DIRECTORY_SYNC.replace(false) {
        return Err(io::Error::other("injected directory sync failure"));
    }
    rustix::fs::fsync(directory.descriptor()).map_err(Into::into)
}

fn create_directories(
    root: &PackageDirectory,
    path: &Path,
    authority: &Authority<'_>,
) -> io::Result<()> {
    leaf_path(path)?;
    let mut current = root.child(OsStr::new("."))?;
    for part in path.components() {
        authority.check()?;
        let Component::Normal(name) = part else {
            return Err(invalid("directory path requires normal components"));
        };
        match mkdir(&current, name, authority) {
            Ok(()) => {}
            Err(error) if error.kind() == io::ErrorKind::AlreadyExists => {}
            Err(error) => return Err(error),
        }
        current = current.child(name)?;
    }
    rustix::fs::fsync(current.descriptor()).map_err(Into::into)
}

fn execute(
    root: &PackageDirectory,
    authority: &Authority<'_>,
    request: &TreeMutation,
) -> io::Result<()> {
    match request {
        TreeMutation::CreateDirectory {
            path,
            recursive: true,
        } => create_directories(root, path, authority),
        TreeMutation::CreateDirectory {
            path,
            recursive: false,
        } => {
            let (directory, leaf) = parent(root, path, authority)?;
            mkdir(&directory, &leaf, authority)
        }
        TreeMutation::WriteUploadChunk {
            path,
            offset,
            data_base64,
        } => write_upload_chunk(root, path, offset.get(), data_base64, authority),
        TreeMutation::Remove {
            path,
            recursive,
            force,
        } => {
            let (directory, leaf) = match parent(root, path, authority) {
                Err(error) if *force && error.kind() == io::ErrorKind::NotFound => return Ok(()),
                result => result?,
            };
            walk::remove(
                &directory,
                &leaf,
                *recursive,
                *force,
                authority,
                Removal::Entry,
            )
        }
        TreeMutation::DiscardSkillStage { path, identity } => {
            if !skill_stage(path) {
                return Err(invalid("invalid Skill stage"));
            }
            let (directory, leaf) = parent(root, path, authority)?;
            walk::remove(
                &directory,
                &leaf,
                true,
                true,
                authority,
                Removal::SkillDirectory(identity),
            )
        }
        TreeMutation::RemoveFile {
            path,
            expected_revision,
        } => remove_file(root, path, expected_revision, authority),
        TreeMutation::RetireSkill {
            path,
            directory_revision,
            instruction_revision,
        } => retire_skill(
            root,
            path,
            directory_revision,
            instruction_revision,
            authority,
        ),
        TreeMutation::SetSkillMode { path, mode } => set_skill_mode(root, path, *mode, authority),
        TreeMutation::PublishDirectory {
            source,
            destination,
            identity,
            root_mode,
        } => publish_directory(root, source, identity, destination, *root_mode, authority),
        TreeMutation::Move {
            source,
            destination,
        } => walk::move_entry(root, source, destination, authority),
        TreeMutation::Copy {
            source,
            destination,
            recursive,
        } => {
            if destination.starts_with(source) {
                return Err(invalid("copy destination must not be inside source"));
            }
            let (source, source_leaf) = parent(root, source, authority)?;
            let (destination, destination_leaf) = parent(root, destination, authority)?;
            walk::copy(
                &source,
                &source_leaf,
                &destination,
                &destination_leaf,
                *recursive,
                authority,
            )
        }
    }
}

fn skill_stage(path: &Path) -> bool {
    path.to_str()
        .and_then(|path| path.strip_prefix(".agents/skills/"))
        .is_some_and(valid_skill_stage_name)
}

fn skill_stage_entry(path: &Path) -> bool {
    let Some(relative) = path
        .to_str()
        .and_then(|path| path.strip_prefix(".agents/skills/"))
    else {
        return false;
    };
    relative.split_once('/').is_some_and(|(stage, entry)| {
        valid_skill_stage_name(stage) && entry.split('/').all(|part| !part.is_empty())
    })
}

fn set_skill_mode(
    root: &PackageDirectory,
    path: &Path,
    mode: u32,
    authority: &Authority<'_>,
) -> io::Result<()> {
    if !skill_stage_entry(path) {
        return Err(invalid("expected a staged Skill entry"));
    }
    let (directory, leaf) = parent(root, path, authority)?;
    let file = open(&directory, &leaf)?;
    let metadata = file.metadata()?;
    if !(metadata.is_dir() || metadata.is_file() && metadata.nlink() == 1) {
        return Err(invalid("invalid stage entry"));
    }
    authority.commit(|| {
        if directory.entry_metadata(Path::new(&leaf))? != FileMetadata::of(&file)? {
            return Err(conflict());
        }
        rustix::fs::fchmod(&file, Mode::from_raw_mode(mode & 0o777))?;
        Ok(())
    })?;
    file.sync_all()
}

fn publish_directory(
    root: &PackageDirectory,
    source: &Path,
    identity: &str,
    destination: &Path,
    root_mode: u32,
    authority: &Authority<'_>,
) -> io::Result<()> {
    if !skill_stage(source) || source.parent() != destination.parent() {
        return Err(invalid("invalid directory publication"));
    }
    let (directory, source_leaf) = parent(root, source, authority)?;
    let destination_leaf = leaf_path(destination)?;
    let staged = directory.child(&source_leaf)?;
    if staged.entry_metadata(Path::new(""))?.identity != identity {
        return Err(conflict());
    }
    authority.commit(|| {
        staged.verify()?;
        rustix::fs::fchmod(staged.descriptor(), Mode::from_raw_mode(root_mode & 0o777))?;
        rustix::fs::renameat_with(
            directory.descriptor(),
            &source_leaf,
            directory.descriptor(),
            destination_leaf,
            rustix::fs::RenameFlags::NOREPLACE,
        )?;
        Ok(())
    })?;
    rustix::fs::fsync(staged.descriptor())?;
    rustix::fs::fsync(directory.descriptor()).map_err(Into::into)
}

fn remove_file(
    root: &PackageDirectory,
    path: &Path,
    expected: &str,
    authority: &Authority<'_>,
) -> io::Result<()> {
    let (directory, leaf) = parent(root, path, authority)?;
    let file = open(&directory, &leaf)?;
    let observed = FileMetadata::of(&file)?;
    if !observed.is_file || observed.revision != expected {
        return Err(conflict());
    }
    authority.commit(|| {
        if directory.entry_metadata(Path::new(&leaf))? != observed {
            return Err(conflict());
        }
        rustix::fs::unlinkat(directory.descriptor(), &leaf, AtFlags::empty())?;
        Ok(())
    })?;
    rustix::fs::fsync(directory.descriptor()).map_err(Into::into)
}

fn retire_skill(
    root: &PackageDirectory,
    path: &Path,
    directory_revision: &str,
    instruction_revision: &str,
    authority: &Authority<'_>,
) -> io::Result<()> {
    let skills = Path::new(".agents/skills");
    if !path.starts_with(skills) || path == skills {
        return Err(invalid("skill path must name a Workspace skill package"));
    }
    let (collection, leaf) = parent(root, path, authority)?;
    let agents = root.child(OsStr::new(".agents"))?;
    let identity = collection.entry_metadata(Path::new(&leaf))?.identity;
    let (retired, name) = super::skill_transfer::retire_package(
        &collection,
        &leaf,
        &agents,
        ".rustx-skill-retired",
        directory_revision,
        Some(instruction_revision),
        authority.arbitration,
    )?;
    authority.changed();
    sync_cleanup_parent(&collection)?;
    walk::remove(
        &retired,
        OsStr::new(&name),
        true,
        false,
        authority,
        Removal::SkillDirectory(&identity),
    )?;
    authority.commit(|| super::skill_transfer::remove_intent(&retired, &name))?;
    sync_cleanup_parent(&retired)
}

fn leaf_path(relative: &Path) -> io::Result<&OsStr> {
    super::relative_entry(relative)
        .map_err(|_| invalid("operation requires a workspace-relative leaf"))?;
    relative
        .file_name()
        .ok_or_else(|| invalid("operation requires a leaf path"))
}

fn invalid(message: &'static str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidInput, message)
}

fn conflict() -> io::Error {
    io::Error::new(io::ErrorKind::AlreadyExists, "filesystem revision conflict")
}

fn parent(
    root: &PackageDirectory,
    relative: &Path,
    authority: &Authority<'_>,
) -> io::Result<(PackageDirectory, OsString)> {
    let leaf = leaf_path(relative)?;
    let mut directory = root.child(OsStr::new("."))?;
    for name in relative.parent().unwrap_or(Path::new("")) {
        authority.check()?;
        directory = directory.child(name)?;
    }
    Ok((directory, leaf.to_os_string()))
}

fn open(directory: &PackageDirectory, leaf: &OsStr) -> io::Result<File> {
    directory.verify()?;
    Ok(File::from(rustix::fs::openat(
        directory.descriptor(),
        leaf,
        OFlags::RDONLY | OFlags::NOFOLLOW | OFlags::NONBLOCK | OFlags::CLOEXEC | OFlags::NOCTTY,
        Mode::empty(),
    )?))
}

fn write_upload_chunk(
    root: &PackageDirectory,
    path: &Path,
    offset: u64,
    encoded: &str,
    authority: &Authority<'_>,
) -> io::Result<()> {
    let upload = path
        .strip_prefix(".agents/uploads")
        .ok()
        .and_then(Path::parent)
        .and_then(Path::to_str)
        .is_some_and(rustx_execution_protocol::machine::valid_upload_batch_id);
    if (!upload && !skill_stage_entry(path)) || encoded.len() > MAX_RAW_CHUNK_BYTES.div_ceil(3) * 4
    {
        return Err(invalid("invalid upload chunk"));
    }
    let bytes = STANDARD.decode(encoded).map_err(io::Error::other)?;
    if bytes.len() > MAX_RAW_CHUNK_BYTES || (bytes.is_empty() && offset != 0) {
        return Err(invalid("invalid upload chunk size"));
    }
    let (directory, leaf) = parent(root, path, authority)?;
    let flags =
        OFlags::WRONLY | OFlags::NOFOLLOW | OFlags::NONBLOCK | OFlags::CLOEXEC | OFlags::NOCTTY;
    if offset == 0 {
        return atomic_write(&directory, &leaf, None, authority, |file| {
            file.write_all(&bytes)
        })
        .map(|_| ());
    }
    directory.verify()?;
    let mut file = File::from(rustix::fs::openat(
        directory.descriptor(),
        &leaf,
        flags | OFlags::APPEND,
        Mode::empty(),
    )?);
    let metadata = file.metadata()?;
    if !metadata.is_file() || metadata.nlink() != 1 || metadata.len() != offset {
        return Err(conflict());
    }
    authority.commit(|| {
        directory.verify()?;
        // A failed write may still publish a prefix of the chunk.
        file.write_all(&bytes).inspect_err(|_| authority.changed())
    })?;
    file.sync_all()
}

fn mkdir(directory: &PackageDirectory, name: &OsStr, authority: &Authority<'_>) -> io::Result<()> {
    authority.commit(|| {
        directory.verify()?;
        rustix::fs::mkdirat(directory.descriptor(), name, Mode::from_raw_mode(0o700))
            .map_err(Into::into)
    })?;
    rustix::fs::fsync(directory.descriptor()).map_err(Into::into)
}

fn atomic_write(
    directory: &PackageDirectory,
    leaf: &std::ffi::OsStr,
    expected: Option<&str>,
    authority: &Authority<'_>,
    write: impl FnOnce(&mut File) -> io::Result<()>,
) -> io::Result<FileMetadata> {
    checked_atomic_write(directory, leaf, expected, authority, write, || Ok(()))
}

fn checked_atomic_write(
    directory: &PackageDirectory,
    leaf: &OsStr,
    expected: Option<&str>,
    authority: &Authority<'_>,
    write: impl FnOnce(&mut File) -> io::Result<()>,
    verify_source: impl FnOnce() -> io::Result<()>,
) -> io::Result<FileMetadata> {
    let target = WriteTarget::prepare(
        directory.child(OsStr::new("."))?,
        leaf,
        Vec::new(),
        expected.map_or(Expectation::Absent, Expectation::Revision),
    )?;
    let result = super::mutation::stage_mutation(target, write).and_then(|staged| {
        authority.check()?;
        let visible = staged.publish_with_gate(|cross| {
            authority.commit(|| {
                verify_source()?;
                cross()
            })
        })?;
        visible.finish_with(|directory| {
            #[cfg(test)]
            if FAIL_DIRECTORY_SYNC.replace(false) {
                return Err(io::Error::other("injected directory sync failure"));
            }
            directory.sync_all()
        })
    });
    let cleanup = super::mutation::release_staging();
    result.and_then(|metadata| cleanup.map(|()| metadata))
}
#[cfg(test)]
thread_local! {static FAIL_DIRECTORY_SYNC:std::cell::Cell<bool>=const {std::cell::Cell::new(false)};}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::PermissionsExt;

    fn fixture() -> (tempfile::TempDir, String) {
        let temporary = tempfile::tempdir().unwrap();
        let root = temporary
            .path()
            .canonicalize()
            .unwrap()
            .display()
            .to_string();
        (temporary, root)
    }

    fn authority(arbitration: &Arbitration) -> Authority<'_> {
        Authority::new(arbitration, &|_| Ok(()))
    }

    #[test]
    fn upload_cleanup_requires_parent_sync_after_unlink_and_on_retries() {
        let (temporary, root) = fixture();
        let directory = PackageDirectory::open(Path::new(&root)).unwrap();
        let arbitration = Arbitration::new();
        let batch = "550e8400-e29b-41d4-a716-446655440000";
        let uploads = temporary.path().join(".agents/uploads");
        for path in [
            temporary.path().to_owned(),
            temporary.path().join(".agents"),
            uploads.clone(),
        ] {
            std::fs::create_dir_all(path).unwrap();
            FAIL_DIRECTORY_SYNC.set(true);
            assert_eq!(
                remove_upload_batch(&directory, &arbitration, batch, &mut |_| Ok(())),
                ClientReply::Error {
                    kind: rustx_execution_protocol::ReadError::Unavailable,
                }
            );
            assert!(!uploads.join(batch).exists());
            assert!(matches!(
                remove_upload_batch(&directory, &arbitration, batch, &mut |_| Ok(())),
                ClientReply::TreeMutated(_)
            ));
        }

        std::fs::create_dir(uploads.join(batch)).unwrap();
        FAIL_DIRECTORY_SYNC.set(true);
        assert!(matches!(
            remove_upload_batch(&directory, &arbitration, batch, &mut |_| Ok(())),
            ClientReply::TreeOutcomeUnknown {
                kind: rustx_execution_protocol::ReadError::Unavailable,
                progress,
            } if progress.changes.get() == 1
        ));
        assert!(!uploads.join(batch).exists());
        assert!(matches!(
            remove_upload_batch(&directory, &arbitration, batch, &mut |_| Ok(())),
            ClientReply::TreeMutated(_)
        ));
        assert!(uploads.is_dir());
    }

    #[test]
    fn atomic_faults_conflicts_and_permissions_preserve_the_current_file() {
        let (_temporary, root) = fixture();
        let path = format!("{root}/file");
        std::fs::write(&path, b"original").unwrap();
        let directory = PackageDirectory::open(Path::new(&root)).unwrap();
        let revision = Some(
            directory
                .entry_metadata(Path::new("file"))
                .unwrap()
                .revision,
        );
        let revision = revision.as_deref();
        let arbitration = Arbitration::new();
        let authority = authority(&arbitration);
        assert!(
            atomic_write(
                &directory,
                std::ffi::OsStr::new("file"),
                revision,
                &authority,
                |file| {
                    file.write_all(b"partial")?;
                    Err(io::Error::other("injected disk failure"))
                }
            )
            .is_err()
        );
        assert_eq!(std::fs::read(&path).unwrap(), b"original");
        assert!(
            atomic_write(
                &directory,
                std::ffi::OsStr::new("file"),
                revision,
                &authority,
                |file| {
                    file.write_all(b"stale")?;
                    std::fs::write(&path, b"external")
                }
            )
            .is_err()
        );
        assert_eq!(std::fs::read(&path).unwrap(), b"external");
        assert_eq!(
            directory.names(16).unwrap(),
            vec![std::path::PathBuf::from("file")]
        );
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o750)).unwrap();
        let revision = directory
            .entry_metadata(Path::new("file"))
            .unwrap()
            .revision;
        atomic_write(
            &directory,
            std::ffi::OsStr::new("file"),
            Some(&revision),
            &authority,
            |file| file.write_all(b"replacement"),
        )
        .unwrap();
        assert_eq!(
            std::fs::metadata(&path).unwrap().permissions().mode() & 0o777,
            0o750
        );
    }
    #[test]
    fn parent_replacement_before_commit_cannot_redirect_an_atomic_write() {
        let (temporary, root) = fixture();
        std::fs::create_dir(temporary.path().join("parent")).unwrap();
        std::fs::write(temporary.path().join("parent/file"), b"original").unwrap();
        let directory = PackageDirectory::open(&Path::new(&root).join("parent")).unwrap();
        let revision = directory
            .entry_metadata(Path::new("file"))
            .unwrap()
            .revision;
        let outside = tempfile::tempdir().unwrap();
        std::fs::write(outside.path().join("file"), b"private").unwrap();
        let arbitration = Arbitration::new();
        let authority = authority(&arbitration);
        let result = atomic_write(
            &directory,
            std::ffi::OsStr::new("file"),
            Some(&revision),
            &authority,
            |file| {
                file.write_all(b"new")?;
                std::fs::rename(
                    temporary.path().join("parent"),
                    temporary.path().join("retired"),
                )?;
                std::os::unix::fs::symlink(outside.path(), temporary.path().join("parent"))
            },
        );
        assert!(result.is_err());
        assert_eq!(
            std::fs::read(outside.path().join("file")).unwrap(),
            b"private"
        );
        assert_eq!(
            std::fs::read(temporary.path().join("retired/file")).unwrap(),
            b"original"
        );
    }
    #[test]
    fn root_revocation_during_staging_prevents_commit_without_waiting_on_file_io() {
        let (_temporary, root) = fixture();
        let directory = PackageDirectory::open(Path::new(&root)).unwrap();
        let path = format!("{root}/file");
        std::fs::write(&path, b"original").unwrap();
        let revision = directory
            .entry_metadata(Path::new("file"))
            .unwrap()
            .revision;
        let arbitration = Arbitration::new();
        let authority = authority(&arbitration);
        let result = atomic_write(
            &directory,
            OsStr::new("file"),
            Some(&revision),
            &authority,
            |file| {
                file.write_all(b"replacement")?;
                arbitration.revoke();
                Ok(())
            },
        );
        assert_eq!(authority.progress.get().changes.get(), 0);
        assert!(result.is_err());
        assert_eq!(std::fs::read(path).unwrap(), b"original");
    }
    #[test]
    fn failure_after_publication_reports_unknown_outcome_and_keeps_committed_bytes() {
        let (_temporary, root) = fixture();
        let path = format!("{root}/file");
        let arbitration = Arbitration::new();
        let authority = authority(&arbitration);
        let directory = PackageDirectory::open(Path::new(&root)).unwrap();
        let leaf = std::ffi::OsStr::new("file");
        let revision = atomic_write(&directory, leaf, None, &authority, |file| {
            file.write_all(b"original")
        })
        .unwrap()
        .revision;
        FAIL_DIRECTORY_SYNC.set(true);
        let error = atomic_write(&directory, leaf, Some(&revision), &authority, |file| {
            file.write_all(b"committed")
        })
        .unwrap_err();
        assert!(
            error
                .get_ref()
                .unwrap()
                .is::<rustx_confined_fs::CommitUnknown>()
        );
        assert_eq!(std::fs::read(path).unwrap(), b"committed");
    }
}
