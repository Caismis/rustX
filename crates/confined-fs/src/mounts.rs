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
    #[cfg(target_os = "macos")]
    #[allow(unsafe_code, reason = "bounded Darwin getfsstat kernel buffer")]
    pub fn inspect(root: &Path) -> Option<Self> {
        use nix::libc::{MNT_NOWAIT, c_int, getfsstat, statfs};
        use std::ffi::OsString;
        use std::os::unix::ffi::OsStringExt as _;

        const MAX_MOUNTS: usize = 4096;
        // SAFETY: a null, zero-length buffer is the documented count query.
        let listed = unsafe { getfsstat(std::ptr::null_mut(), 0, MNT_NOWAIT) };
        let slots = usize::try_from(listed).ok()?.checked_add(1)?;
        if listed == 0 || slots > MAX_MOUNTS {
            return None;
        }
        let mut records: Vec<statfs> = Vec::with_capacity(slots);
        let bytes = c_int::try_from(slots * std::mem::size_of::<statfs>()).ok()?;
        // SAFETY: the vector has space and alignment for the full byte count
        // passed to getfsstat. Darwin writes at most that many records.
        let read =
            usize::try_from(unsafe { getfsstat(records.as_mut_ptr(), bytes, MNT_NOWAIT) }).ok()?;
        // Treat a full buffer as an incomplete snapshot (the mount list grew).
        if read == 0 || read >= slots {
            return None;
        }
        // SAFETY: a successful getfsstat initialized exactly the returned records.
        unsafe { records.set_len(read) };

        let mut mounts = Vec::new();
        for record in records {
            let end = record.f_mntonname.iter().position(|byte| *byte == 0)?;
            let path = PathBuf::from(OsString::from_vec(
                record.f_mntonname[..end]
                    .iter()
                    .map(|byte| byte.to_ne_bytes()[0])
                    .collect(),
            ));
            if !path.is_absolute() {
                return None;
            }
            add_darwin_mount(&mut mounts, root, path);
        }
        Some(Self(mounts))
    }

    #[must_use]
    #[cfg(not(any(target_os = "linux", target_os = "macos")))]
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

#[cfg(any(target_os = "macos", test))]
fn add_darwin_mount(mounts: &mut Vec<PathBuf>, root: &Path, mount: PathBuf) {
    // The APFS Data volume and its firmlinked paths (including /Users) can
    // spell the same mount through either side of the system volume group.
    let data_volume = Path::new("/System/Volumes/Data");
    let alias = if let Ok(relative) = mount.strip_prefix(data_volume) {
        Path::new("/").join(relative)
    } else {
        data_volume.join(mount.strip_prefix("/").expect("absolute Darwin mount"))
    };
    if alias.starts_with(root) {
        mounts.push(alias);
    }
    if mount.starts_with(root) {
        mounts.push(mount);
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    #[cfg(target_os = "linux")]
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

    #[test]
    fn darwin_mounts_check_both_spellings_of_the_data_volume() {
        let logical = Path::new("/Users/test/skills");
        let physical = Path::new("/System/Volumes/Data/Users/test/skills");
        for (root, mount) in [(logical, physical), (physical, logical)] {
            let mut mounts = Vec::new();
            add_darwin_mount(&mut mounts, root, mount.join("guide/assets"));
            assert!(!NestedMounts(mounts).has_no_mount_below(&root.join("guide")));
        }
    }
}
