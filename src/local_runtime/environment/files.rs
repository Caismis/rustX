//! Shared protocol projections and bounded Skill reads.
pub use rustx_confined_fs::{DirectoryEntry, DirectoryPage, FileChunk, FileMetadata};
use rustx_packages::package_io::PackageDirectory;
use std::io;
use std::path::Path;

pub const CHUNK_BYTES: usize = 512 * 1024;

pub(crate) fn read_range(
    directory: &PackageDirectory,
    relative: &Path,
    offset: u64,
    max_bytes: usize,
    expected: Option<&str>,
) -> io::Result<FileChunk> {
    rustx_confined_fs::read_range(
        relative,
        offset,
        max_bytes,
        CHUNK_BYTES,
        expected,
        |relative| directory.file(relative),
    )
}
