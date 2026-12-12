//! Depth-first traversal. Only the active directory chain and bounded batches
//! are retained. No queued subtree, file contents or complete directory list.
use super::{
    Authority, checked_atomic_write, conflict, invalid, open, parent, sync_cleanup_parent,
};
use rustix::fs::{AtFlags, Dir, Mode, RenameFlags};
use rustx_confined_fs::{FileMetadata, PackageDirectory};
use std::ffi::{OsStr, OsString};
use std::io::{self, Read, Write};
use std::os::unix::ffi::OsStrExt as _;
use std::path::Path;

const BATCH: usize = 64;

fn stamp(directory: &PackageDirectory, leaf: &OsStr) -> io::Result<FileMetadata> {
    directory.verify()?;
    FileMetadata::stat(&nix::sys::stat::fstatat(
        directory.descriptor(),
        leaf,
        nix::fcntl::AtFlags::AT_SYMLINK_NOFOLLOW,
    )?)
}

fn verify(directory: &PackageDirectory, leaf: &OsStr, expected: &FileMetadata) -> io::Result<()> {
    if stamp(directory, leaf)? != *expected {
        return Err(conflict());
    }
    Ok(())
}

struct Frame {
    source: PackageDirectory,
    leaf: OsString,
    revision: FileMetadata,
    destination: Option<PackageDirectory>,
    cursor: Option<Dir>,
    batch: Vec<OsString>,
}

impl Frame {
    fn enter(
        parent: &PackageDirectory,
        leaf: &OsStr,
        revision: FileMetadata,
        destination: Option<PackageDirectory>,
    ) -> io::Result<Self> {
        let source = parent.child(leaf)?;
        verify(&source, OsStr::new("."), &revision)?;
        Ok(Self {
            source,
            leaf: leaf.to_owned(),
            revision,
            destination,
            cursor: None,
            batch: Vec::new(),
        })
    }

    fn next(&mut self, authority: &Authority<'_>) -> io::Result<Option<OsString>> {
        authority.check()?;
        if self.batch.is_empty() {
            // Deletion changes the directory stream. Always reopen it after a
            // drained batch so a shifted directory offset cannot skip a child.
            if self.destination.is_none() || self.cursor.is_none() {
                self.cursor = Some(Dir::read_from(self.source.descriptor())?);
            }
            for entry in self.cursor.as_mut().expect("open directory stream") {
                authority.check()?;
                let entry = entry?;
                let name = entry.file_name().to_bytes();
                if name == b"." || name == b".." {
                    continue;
                }
                self.batch.push(OsStr::from_bytes(name).to_owned());
                if self.batch.len() == BATCH {
                    break;
                }
            }
            self.batch.sort_unstable_by(|a, b| b.cmp(a));
        }
        verify(&self.source, OsStr::new("."), &self.revision)?;
        Ok(self.batch.pop())
    }

    fn after_unlink(&mut self) -> io::Result<()> {
        // The unlink changed this directory's own revision. Its retained
        // descriptor chain still has to prove the original path identity.
        self.revision = stamp(&self.source, OsStr::new("."))?;
        Ok(())
    }
}

fn unlink(
    parent: &PackageDirectory,
    leaf: &OsStr,
    before: &FileMetadata,
    authority: &Authority<'_>,
) -> io::Result<()> {
    let flags = if before.is_directory {
        AtFlags::REMOVEDIR
    } else if before.is_file || before.is_symlink {
        AtFlags::empty()
    } else {
        return Err(invalid(
            "remove requires a regular file, symlink or directory",
        ));
    };
    authority.commit(|| {
        verify(parent, leaf, before)?;
        rustix::fs::unlinkat(parent.descriptor(), leaf, flags)?;
        Ok(())
    })?;
    sync_cleanup_parent(parent)
}

pub(super) fn remove(
    parent: &PackageDirectory,
    leaf: &OsStr,
    recursive: bool,
    force: bool,
    authority: &Authority<'_>,
    require_directory: bool,
) -> io::Result<()> {
    let before = match stamp(parent, leaf) {
        Err(error) if force && error.kind() == io::ErrorKind::NotFound => {
            return sync_cleanup_parent(parent);
        }
        result => result?,
    };
    if require_directory && !before.is_directory {
        return Err(invalid("upload cleanup requires a directory"));
    }
    if !before.is_directory || !recursive {
        return unlink(parent, leaf, &before, authority);
    }
    let mut stack = vec![Frame::enter(parent, leaf, before, None)?];
    while let Some(frame) = stack.last_mut() {
        if let Some(name) = frame.next(authority)? {
            let metadata = stamp(&frame.source, &name)?;
            if metadata.is_directory {
                let child = Frame::enter(&frame.source, &name, metadata, None)?;
                stack.push(child);
            } else {
                unlink(&frame.source, &name, &metadata, authority)?;
                frame.after_unlink()?;
            }
        } else {
            let done = stack.pop().expect("active directory");
            if let Some(ancestor) = stack.last_mut() {
                unlink(&ancestor.source, &done.leaf, &done.revision, authority)?;
                ancestor.after_unlink()?;
            } else {
                unlink(parent, &done.leaf, &done.revision, authority)?;
            }
        }
    }
    Ok(())
}

pub(super) fn copy(
    source: &PackageDirectory,
    source_leaf: &OsStr,
    destination: &PackageDirectory,
    destination_leaf: &OsStr,
    recursive: bool,
    authority: &Authority<'_>,
) -> io::Result<()> {
    let mut stack = Vec::new();
    if let Some(root) = copy_entry(
        source,
        source_leaf,
        destination,
        destination_leaf,
        recursive,
        authority,
    )? {
        stack.push(root);
    }
    while let Some(frame) = stack.last_mut() {
        let Some(name) = frame.next(authority)? else {
            frame
                .destination
                .as_ref()
                .expect("copy destination")
                .verify()?;
            stack.pop();
            continue;
        };
        let destination = frame.destination.as_ref().expect("copy destination");
        if let Some(child) = copy_entry(&frame.source, &name, destination, &name, true, authority)?
        {
            stack.push(child);
        }
    }
    Ok(())
}

fn copy_entry(
    source: &PackageDirectory,
    source_leaf: &OsStr,
    destination: &PackageDirectory,
    destination_leaf: &OsStr,
    recursive: bool,
    authority: &Authority<'_>,
) -> io::Result<Option<Frame>> {
    let input = open(source, source_leaf)?;
    let before = FileMetadata::of(&input)?;
    if before.is_directory {
        if !recursive {
            return Err(invalid("directory copy requires recursive"));
        }
        if destination.contains(&input)? {
            return Err(invalid("copy destination is physically inside source"));
        }
        authority.commit(|| {
            verify(source, source_leaf, &before)?;
            destination.verify()?;
            rustix::fs::mkdirat(
                destination.descriptor(),
                destination_leaf,
                Mode::from_raw_mode(0o700),
            )?;
            Ok(())
        })?;
        let child = destination.child(destination_leaf)?;
        sync_cleanup_parent(destination)?;
        return Frame::enter(source, source_leaf, before, Some(child)).map(Some);
    }
    if !before.is_file {
        return Err(invalid("copy requires a regular file or directory"));
    }
    checked_atomic_write(
        destination,
        destination_leaf,
        None,
        authority,
        |output| {
            output.set_permissions(input.metadata()?.permissions())?;
            let mut buffer = vec![0_u8; rustx_execution_protocol::MAX_RAW_CHUNK_BYTES];
            let mut remaining = before.size;
            loop {
                authority.check()?;
                source.verify()?;
                let count = (&input).read(&mut buffer)?;
                if count == 0 {
                    break;
                }
                remaining = remaining.checked_sub(count as u64).ok_or_else(conflict)?;
                output.write_all(&buffer[..count])?;
                let mut progress = authority.progress.get();
                progress.staged_bytes = progress
                    .staged_bytes
                    .get()
                    .saturating_add(count as u64)
                    .into();
                authority.progress.set(progress);
            }
            if remaining != 0 {
                return Err(conflict());
            }
            Ok(())
        },
        || {
            if FileMetadata::of(&input)? != before {
                return Err(conflict());
            }
            verify(source, source_leaf, &before)
        },
    )?;
    Ok(None)
}

pub(super) fn move_entry(
    root: &PackageDirectory,
    source: &Path,
    destination: &Path,
    authority: &Authority<'_>,
) -> io::Result<()> {
    if destination.starts_with(source) {
        return Err(invalid("move destination must not be inside source"));
    }
    let (source, leaf) = parent(root, source, authority)?;
    let (destination, target) = parent(root, destination, authority)?;
    let before = stamp(&source, &leaf)?;
    if before.is_directory {
        if destination.contains(&open(&source, &leaf)?)? {
            return Err(invalid("move destination is physically inside source"));
        }
    } else if !before.is_file && !before.is_symlink {
        return Err(invalid(
            "move requires a regular file, symlink or directory",
        ));
    }
    authority.commit(|| {
        destination.verify()?;
        verify(&source, &leaf, &before)?;
        rustix::fs::renameat_with(
            source.descriptor(),
            &leaf,
            destination.descriptor(),
            &target,
            RenameFlags::NOREPLACE,
        )?;
        Ok(())
    })?;
    sync_cleanup_parent(&destination)?;
    sync_cleanup_parent(&source)
}
