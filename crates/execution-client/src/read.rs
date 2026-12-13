//! Logical line reads over a finite prefix of a Client file or live log.

use std::io::Read as _;
use std::path::Path;

use rustx_confined_fs::{FileMetadata, PackageDirectory, PageLimits, TextPage};
use rustx_execution_protocol::{
    ClientReply, DecimalU64, MAX_TEXT_BYTES, MAX_TEXT_LINES, ReadError,
};

use super::{line_end, read_error, relative_entry, stamp};

pub(super) fn read_lines(
    root: &PackageDirectory,
    relative_path: &Path,
    offset: DecimalU64,
    limit: Option<DecimalU64>,
    expected_revision: Option<&str>,
) -> ClientReply {
    match snapshot(
        root,
        relative_path,
        offset.get(),
        limit.map(DecimalU64::get),
        expected_revision,
        #[cfg(test)]
        || {},
    ) {
        Ok((before, page)) => ClientReply::Lines {
            metadata: stamp(&before).stamp,
            text: page.text,
            total_lines: DecimalU64::new(page.total_lines),
            shown_lines: page.shown_lines,
            end: line_end(page.end),
        },
        Err(kind) => ClientReply::Error { kind },
    }
}

fn snapshot(
    root: &PackageDirectory,
    path: &Path,
    offset: u64,
    limit: Option<u64>,
    expected_revision: Option<&str>,
    #[cfg(test)] after_scan: impl FnOnce(),
) -> Result<(FileMetadata, TextPage), ReadError> {
    let relative = relative_entry(path)?;
    if relative.as_os_str().is_empty() || offset == 0 || limit == Some(0) {
        return Err(ReadError::Invalid);
    }
    let open = || root.file(relative).map_err(|error| read_error(&error));
    let file = open()?;
    let before = FileMetadata::of(&file).map_err(|_| ReadError::Unavailable)?;
    if expected_revision.is_some_and(|expected| expected != before.revision) {
        return Err(ReadError::Conflict);
    }
    let limits = PageLimits {
        max_bytes: MAX_TEXT_BYTES,
        max_lines: MAX_TEXT_LINES,
    };
    let scan = |source: &std::fs::File| {
        limits
            .scan_text(source.take(before.size), offset, limit)
            .map_err(|error| {
                if error.kind() == std::io::ErrorKind::InvalidData {
                    ReadError::InvalidUtf8
                } else {
                    read_error(&error)
                }
            })
    };
    let page = scan(&file)?;
    if page.original_bytes != before.size {
        return Err(ReadError::Conflict);
    }
    #[cfg(test)]
    after_scan();
    let reopened = open().map_err(|_| ReadError::Conflict)?;
    let after = FileMetadata::of(&file).map_err(|_| ReadError::Conflict)?;
    let current = FileMetadata::of(&reopened).map_err(|_| ReadError::Conflict)?;
    if after == before && current == before {
        return Ok((before, page));
    }
    // A pinned reader requires its exact revision. An unpinned read can
    // tolerate a live append only on the same file and only if a second
    // scan of the original extent agrees on text, counts and boundaries.
    // Both scans stop at the opening size, regardless of ongoing growth.
    if expected_revision.is_some()
        || after.identity != before.identity
        || current.identity != before.identity
        || after.mode != before.mode
        || current.mode != before.mode
        || after.size < before.size
        || current.size < after.size
        || current.size <= before.size
        || scan(&reopened).map_err(|_| ReadError::Conflict)? != page
    {
        return Err(ReadError::Conflict);
    }
    Ok((before, page))
}

#[cfg(test)]
mod tests {
    use std::io::Write as _;

    use super::*;

    #[test]
    fn an_append_does_not_extend_the_snapshot_or_weaken_revision_pins() {
        let dir = tempfile::tempdir().unwrap();
        let root = PackageDirectory::open(&dir.path().canonicalize().unwrap()).unwrap();
        let name = Path::new("log");
        let path = dir.path().join(name);
        let append = || {
            std::fs::OpenOptions::new()
                .append(true)
                .open(&path)
                .unwrap()
                .write_all(b"\nnew line")
                .unwrap();
        };
        std::fs::write(&path, b"first\nsecond").unwrap();
        let (stamp, page) = snapshot(&root, name, 2, None, None, append).unwrap();
        assert_eq!(stamp.size, 12);
        assert_eq!(page.original_bytes, 12);
        assert_eq!(page.total_lines, 2);
        assert_eq!(page.text, "second");
        let (current, page) = snapshot(&root, name, 3, None, None, || {}).unwrap();
        assert_eq!(page.text, "new line");
        assert_eq!(
            snapshot(&root, name, 1, None, Some(&current.revision), append),
            Err(ReadError::Conflict)
        );
    }

    #[test]
    fn a_rewrite_or_replacement_is_not_an_append() {
        let dir = tempfile::tempdir().unwrap();
        let root = PackageDirectory::open(&dir.path().canonicalize().unwrap()).unwrap();
        let name = Path::new("log");
        let path = dir.path().join(name);
        std::fs::write(&path, b"old").unwrap();
        assert_eq!(
            snapshot(&root, name, 1, None, None, || {
                std::fs::write(&path, b"new content").unwrap();
            }),
            Err(ReadError::Conflict)
        );
        assert_eq!(
            snapshot(&root, name, 1, None, None, || {
                std::fs::rename(&path, dir.path().join("rotated")).unwrap();
                std::fs::write(&path, b"new content\nmore").unwrap();
            }),
            Err(ReadError::Conflict)
        );
    }
}
