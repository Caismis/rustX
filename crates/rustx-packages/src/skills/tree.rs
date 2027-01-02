//! Physical readers for the shared Skill collection scanner.

use std::io;
use std::path::{Path, PathBuf};

use rustx_execution_protocol::EntryKind;

use rustx_transcript::runtime::cancellation::CancellationSignal;

pub trait SkillTree {
    fn canonical(&self, path: &Path) -> io::Result<PathBuf>;
    fn entry(&self, path: &Path) -> io::Result<Option<Entry>>;
    fn visit_children(
        &self,
        path: &Path,
        visit: &mut dyn FnMut(PathBuf) -> io::Result<()>,
    ) -> io::Result<()>;
    fn read_file(&self, path: &Path, bound: u64) -> io::Result<Vec<u8>>;
    fn frontmatter(
        &self,
        path: &Path,
        signal: &CancellationSignal,
        revision: &mut Option<rustx_execution_protocol::ResourceRevision>,
    ) -> io::Result<Vec<u8>>;
    fn observe(&self, path: &Path);
}

pub struct Entry {
    pub kind: EntryKind,
    pub link: bool,
}

pub struct Native;

impl SkillTree for Native {
    fn canonical(&self, path: &Path) -> io::Result<PathBuf> {
        path.canonicalize()
    }

    fn entry(&self, path: &Path) -> io::Result<Option<Entry>> {
        let metadata = match std::fs::symlink_metadata(path) {
            Ok(metadata) => metadata,
            Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(None),
            Err(error) => return Err(error),
        };
        let link = metadata.is_symlink();
        let target = if link {
            std::fs::metadata(path).ok()
        } else {
            Some(metadata)
        };
        let kind = match target {
            Some(target) if target.is_dir() => EntryKind::Directory,
            Some(target) if target.is_file() => EntryKind::RegularFile,
            _ => EntryKind::Other,
        };
        Ok(Some(Entry { kind, link }))
    }

    fn visit_children(
        &self,
        path: &Path,
        visit: &mut dyn FnMut(PathBuf) -> io::Result<()>,
    ) -> io::Result<()> {
        use std::os::unix::fs::MetadataExt;
        let revision = || {
            let meta = std::fs::metadata(path)?;
            Ok::<_, io::Error>((
                meta.dev(),
                meta.ino(),
                meta.ctime(),
                meta.ctime_nsec(),
                meta.mtime(),
                meta.mtime_nsec(),
            ))
        };
        let before = revision()?;
        for entry in std::fs::read_dir(path)? {
            visit(entry?.path())?;
        }
        if revision()? != before {
            return Err(io::Error::other("Skill directory changed during discovery"));
        }
        Ok(())
    }

    fn read_file(&self, path: &Path, bound: u64) -> io::Result<Vec<u8>> {
        rustx_bounded_file::read_with_limit_io(path, bound)
    }

    fn frontmatter(
        &self,
        path: &Path,
        signal: &CancellationSignal,
        revision: &mut Option<rustx_execution_protocol::ResourceRevision>,
    ) -> io::Result<Vec<u8>> {
        *revision = None;
        super::frontmatter::read(path, signal)
            .map_err(|error| io::Error::new(io::ErrorKind::InvalidData, error))
    }

    fn observe(&self, path: &Path) {
        rustx_bounded_file::record_read(path);
    }
}
