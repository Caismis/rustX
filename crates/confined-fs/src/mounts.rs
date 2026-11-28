//! Read-only evidence about the current filesystem view of a package.

use std::path::{Path, PathBuf};

/// A snapshot of mount points at or below a canonical directory path.
pub struct NestedMounts(Vec<PathBuf>);

impl NestedMounts {
    /// Read a bounded snapshot of the current mount namespace. A platform or
    /// process that cannot supply mount evidence returns `None`.
    #[must_use]
    #[cfg(target_os = "linux")]
    pub fn inspect(root: &Path) -> Option<Self> {
        use std::fs::File;
        use std::io::Read as _;

        const MAX_MOUNT_TABLE_BYTES: u64 = 4 * 1024 * 1024;
        let mountinfo = File::open("/proc/self/mountinfo").ok()?;
        if rustix::fs::fstatfs(&mountinfo).ok()?.f_type != rustix::fs::PROC_SUPER_MAGIC {
            return None;
        }
        let mut bytes = Vec::new();
        mountinfo
            .take(MAX_MOUNT_TABLE_BYTES + 1)
            .read_to_end(&mut bytes)
            .ok()?;
        if bytes.len() as u64 > MAX_MOUNT_TABLE_BYTES {
            return None;
        }
        Self::parse(&bytes, root)
    }

    #[must_use]
    #[cfg(not(target_os = "linux"))]
    pub fn inspect(_root: &Path) -> Option<Self> {
        None
    }

    /// A mount at the package itself does not obscure its children when the
    /// caller has already positively identified the package directory.
    #[must_use]
    pub fn has_no_mount_below(&self, package: &Path) -> bool {
        !self
            .0
            .iter()
            .any(|mount| mount != package && mount.starts_with(package))
    }

    #[cfg(target_os = "linux")]
    fn parse(table: &[u8], root: &Path) -> Option<Self> {
        let mut mounts = Vec::new();
        for line in table.strip_suffix(b"\n")?.split(|byte| *byte == b'\n') {
            // mount ID, parent ID, major:minor, mount root, mount point
            let encoded = line.split(|byte| *byte == b' ').nth(4)?;
            let mount = decode_mount_point(encoded)?;
            if mount.starts_with(root) {
                mounts.push(mount);
            }
        }
        Some(Self(mounts))
    }
}

#[cfg(target_os = "linux")]
fn decode_mount_point(mut encoded: &[u8]) -> Option<PathBuf> {
    use std::ffi::OsString;
    use std::os::unix::ffi::OsStringExt as _;

    let mut decoded = Vec::with_capacity(encoded.len());
    while let Some((&byte, rest)) = encoded.split_first() {
        if byte != b'\\' {
            decoded.push(byte);
            encoded = rest;
            continue;
        }
        decoded.push(match rest.get(..3)? {
            b"040" => b' ',
            b"011" => b'\t',
            b"012" => b'\n',
            b"134" => b'\\',
            _ => return None,
        });
        encoded = &rest[3..];
    }
    let path = PathBuf::from(OsString::from_vec(decoded));
    path.is_absolute().then_some(path)
}

#[cfg(all(test, target_os = "linux"))]
mod tests {
    use super::*;

    #[test]
    fn snapshot_distinguishes_nested_mounts_from_roots_and_siblings() {
        let table = b"11 10 0:1 / /skills rw - tmpfs shared rw\n\
            12 11 0:2 / /skills/guide rw - tmpfs guide rw\n\
            13 12 0:2 /attachments /skills/guide/reference\\040files rw - tmpfs guide rw\n\
            14 11 0:3 / /skills/guides-other rw - tmpfs other rw\n";
        let mounts = NestedMounts::parse(table, Path::new("/skills")).unwrap();
        assert!(!mounts.has_no_mount_below(Path::new("/skills/guide")));
        assert!(mounts.has_no_mount_below(Path::new("/skills/guide/reference files")));
        assert!(mounts.has_no_mount_below(Path::new("/skills/guides-other")));
        assert!(mounts.has_no_mount_below(Path::new("/skills/guides")));
        assert!(NestedMounts::parse(b"11 10 0:1 / /skills\\", Path::new("/skills")).is_none());
    }
}
