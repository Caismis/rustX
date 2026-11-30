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
        Some(Self(
            MountInventory::inspect()?
                .0
                .into_iter()
                .map(|record| record.point)
                .filter(|point| point.starts_with(root))
                .collect(),
        ))
    }

    /// Prove that two retained directories occupy separate backing paths,
    /// including every filesystem mounted below the protected directory.
    /// Missing or unstable namespace and descriptor evidence returns `None`.
    #[must_use]
    #[cfg(target_os = "linux")]
    pub fn separates_directories(
        protected: &std::fs::File,
        target: &std::fs::File,
    ) -> Option<bool> {
        let mounts = MountInventory::inspect()?;
        let source = DescriptorLocation::inspect(protected)?;
        let destination = DescriptorLocation::inspect(target)?;
        let separate = mounts.separates(&source, &destination)?;
        if mounts != MountInventory::inspect()?
            || source != DescriptorLocation::inspect(protected)?
            || destination != DescriptorLocation::inspect(target)?
        {
            return None;
        }
        Some(separate)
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

    #[cfg(all(target_os = "linux", test))]
    fn parse(table: &[u8], root: &Path) -> Option<Self> {
        Some(Self(
            MountInventory::parse(table)?
                .0
                .into_iter()
                .map(|record| record.point)
                .filter(|point| point.starts_with(root))
                .collect(),
        ))
    }
}

#[cfg(target_os = "linux")]
#[derive(PartialEq, Eq)]
struct MountRecord {
    id: u64,
    device: (u32, u32),
    root: PathBuf,
    point: PathBuf,
}

#[cfg(target_os = "linux")]
#[derive(PartialEq, Eq)]
struct MountInventory(Vec<MountRecord>);

#[cfg(target_os = "linux")]
impl MountInventory {
    fn inspect() -> Option<Self> {
        use std::io::Read as _;

        const MAX_MOUNT_TABLE_BYTES: u64 = 4 * 1024 * 1024;
        let mountinfo = std::fs::File::open("/proc/self/mountinfo").ok()?;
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
        Self::parse(&bytes)
    }

    fn parse(table: &[u8]) -> Option<Self> {
        let mut records = Vec::new();
        let mut ids = std::collections::BTreeSet::new();
        for line in table.strip_suffix(b"\n")?.split(|byte| *byte == b'\n') {
            let fields = line.split(|byte| *byte == b' ').collect::<Vec<_>>();
            let separator = fields.iter().position(|field| *field == b"-")?;
            if separator < 6 || fields.len() != separator + 4 {
                return None;
            }
            let number = |field| std::str::from_utf8(field).ok()?.parse::<u64>().ok();
            let id = number(fields[0])?;
            number(fields[1])?;
            if id == 0 || !ids.insert(id) {
                return None;
            }
            let device = std::str::from_utf8(fields[2]).ok()?.split_once(':')?;
            records.push(MountRecord {
                id,
                device: (device.0.parse().ok()?, device.1.parse().ok()?),
                root: decode_mount_point(fields[3])?,
                point: decode_mount_point(fields[4])?,
            });
        }
        (!records.is_empty()).then_some(Self(records))
    }

    fn coordinate(&self, location: &DescriptorLocation) -> Option<PathBuf> {
        let record = self.0.iter().find(|record| record.id == location.mount)?;
        if record.device != location.device {
            return None;
        }
        Some(
            record
                .root
                .join(location.path.strip_prefix(&record.point).ok()?),
        )
    }

    fn separates(&self, source: &DescriptorLocation, target: &DescriptorLocation) -> Option<bool> {
        let protected = self.coordinate(source)?;
        let destination = self.coordinate(target)?;
        if source.device == target.device && destination.starts_with(protected) {
            return Some(false);
        }
        // Mounted assets can live on another device or expose another subtree
        // of this device. Only overlapping backing roots affect this target.
        Some(!self.0.iter().any(|record| {
            record.point.starts_with(&source.path)
                && record.point != source.path
                && record.device == target.device
                && destination.starts_with(&record.root)
        }))
    }
}

#[cfg(target_os = "linux")]
#[derive(PartialEq, Eq)]
struct DescriptorLocation {
    mount: u64,
    device: (u32, u32),
    inode: u64,
    path: PathBuf,
}

#[cfg(target_os = "linux")]
impl DescriptorLocation {
    fn inspect(file: &std::fs::File) -> Option<Self> {
        use rustix::fs::{AtFlags, Mode, OFlags, StatxFlags, open, readlinkat_raw, statx};
        use std::os::fd::AsRawFd as _;
        use std::os::unix::ffi::OsStrExt as _;

        let mask = StatxFlags::MNT_ID | StatxFlags::INO | StatxFlags::TYPE;
        let before = statx(file, "", AtFlags::EMPTY_PATH, mask).ok()?;
        if before.stx_mask & mask.bits() != mask.bits()
            || rustix::fs::FileType::from_raw_mode(u32::from(before.stx_mode))
                != rustix::fs::FileType::Directory
        {
            return None;
        }
        let proc = open(
            "/proc/self/fd",
            OFlags::PATH | OFlags::DIRECTORY | OFlags::CLOEXEC,
            Mode::empty(),
        )
        .ok()?;
        if rustix::fs::fstatfs(&proc).ok()?.f_type != rustix::fs::PROC_SUPER_MAGIC {
            return None;
        }
        let mut buffer = [0; 4096];
        let length = readlinkat_raw(&proc, file.as_raw_fd().to_string(), &mut buffer[..]).ok()?;
        if length == buffer.len() {
            return None;
        }
        let path = PathBuf::from(std::ffi::OsStr::from_bytes(&buffer[..length]));
        if !plain_absolute_path(&path) {
            return None;
        }
        let current = open(
            &path,
            OFlags::PATH | OFlags::DIRECTORY | OFlags::NOFOLLOW | OFlags::CLOEXEC,
            Mode::empty(),
        )
        .ok()?;
        let after = statx(&current, "", AtFlags::EMPTY_PATH, mask).ok()?;
        if after.stx_mask & mask.bits() != mask.bits()
            || (
                before.stx_mnt_id,
                before.stx_dev_major,
                before.stx_dev_minor,
                before.stx_ino,
            ) != (
                after.stx_mnt_id,
                after.stx_dev_major,
                after.stx_dev_minor,
                after.stx_ino,
            )
        {
            return None;
        }
        Some(Self {
            mount: before.stx_mnt_id,
            device: (before.stx_dev_major, before.stx_dev_minor),
            inode: before.stx_ino,
            path,
        })
    }
}

#[cfg(target_os = "linux")]
fn plain_absolute_path(path: &Path) -> bool {
    path.is_absolute()
        && path.components().all(|component| {
            matches!(
                component,
                std::path::Component::RootDir | std::path::Component::Normal(_)
            )
        })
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
    plain_absolute_path(&path).then_some(path)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    #[cfg(target_os = "linux")]
    fn backing_coordinates_allow_disjoint_mounts_and_reject_protected_roots() {
        let table = b"11 10 8:1 / / rw - ext4 disk rw\n\
            12 11 8:1 /workspaces/project /workspace rw - ext4 disk rw\n\
            13 11 0:2 /assets /user/skills/package/assets ro - tmpfs assets ro\n\
            14 11 8:1 /libraries/data /user/skills/package/data ro - ext4 disk ro\n\
            15 11 8:1 /user/skills /skill-view ro - ext4 disk ro\n\
            16 11 0:2 /ordinary /other-workspace rw - tmpfs assets rw\n\
            17 11 0:2 /assets/templates /asset-view ro - tmpfs assets ro\n";
        let mounts = MountInventory::parse(table).unwrap();
        let location = |mount, device, path: &str| DescriptorLocation {
            mount,
            device,
            inode: 1,
            path: path.into(),
        };
        let protected = location(11, (8, 1), "/user/skills");
        let target = location(12, (8, 1), "/workspace");
        assert_eq!(mounts.separates(&protected, &target), Some(true));
        assert_eq!(
            mounts.separates(&protected, &location(16, (0, 2), "/other-workspace")),
            Some(true)
        );
        assert_eq!(
            mounts.separates(&protected, &location(15, (8, 1), "/skill-view/package")),
            Some(false)
        );
        assert_eq!(
            mounts.separates(&protected, &location(17, (0, 2), "/asset-view")),
            Some(false)
        );
        assert_eq!(
            mounts.separates(&protected, &location(11, (8, 1), "/libraries/data/entry")),
            Some(false)
        );
        assert_eq!(
            mounts.separates(&protected, &location(99, (8, 1), "/workspace")),
            None
        );
        assert_eq!(
            mounts.separates(&protected, &location(12, (8, 2), "/workspace")),
            None
        );
        assert_eq!(
            mounts.separates(&protected, &location(12, (8, 1), "/outside")),
            None
        );
    }

    #[test]
    #[cfg(target_os = "linux")]
    fn mount_inventory_rejects_incomplete_or_inconsistent_records() {
        for table in [
            b"11 10 8:1 / /skills rw - ext4 disk rw".as_slice(),
            b"11 10 8:1 /../untrusted /skills rw - ext4 disk rw\n",
            b"11 10 invalid / /skills rw - ext4 disk rw\n",
            b"11 10 8:1 / /skills rw - ext4 disk\n",
            b"11 10 8:1 / /skills rw - ext4 disk rw\n11 10 8:1 / /other rw - ext4 disk rw\n",
        ] {
            assert!(MountInventory::parse(table).is_none());
        }
    }

    #[test]
    #[cfg(target_os = "linux")]
    fn descriptor_locations_require_live_addresses_in_the_current_mount_inventory() {
        let root = tempfile::tempdir().unwrap();
        let protected = root.path().join("skills");
        let workspace = root.path().join("workspace");
        std::fs::create_dir(&protected).unwrap();
        std::fs::create_dir(&workspace).unwrap();
        let source = std::fs::File::open(&protected).unwrap();
        let target = std::fs::File::open(&workspace).unwrap();
        assert_eq!(
            NestedMounts::separates_directories(&source, &target),
            Some(true)
        );
        assert_eq!(
            NestedMounts::separates_directories(&source, &source),
            Some(false)
        );
        std::fs::remove_dir(&protected).unwrap();
        assert_eq!(NestedMounts::separates_directories(&source, &target), None);
    }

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
