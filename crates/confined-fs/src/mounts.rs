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
        Self::separates_with_locations(protected, target, DescriptorLocation::inspect)
    }

    #[cfg(target_os = "linux")]
    fn separates_with_locations(
        protected: &std::fs::File,
        target: &std::fs::File,
        inspect: impl Fn(&std::fs::File) -> Option<DescriptorLocation>,
    ) -> Option<bool> {
        let mounts = MountInventory::inspect()?;
        let source = inspect(protected)?;
        let destination = inspect(target)?;
        let separate = mounts.separates(&source, &destination)?;
        if !mounts.unchanged_for(&MountInventory::inspect()?, &source.path, &destination.path)
            || source != inspect(protected)?
            || destination != inspect(target)?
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
enum MountRoot {
    /// A plain absolute path within the backing filesystem.
    Path(PathBuf),
    /// A namespace handle such as `net:[4026533709]`. It addresses nothing
    /// by path: descriptors inside such a mount keep failing closed.
    Opaque,
}

#[cfg(target_os = "linux")]
#[derive(PartialEq, Eq)]
struct MountRecord {
    id: u64,
    parent: u64,
    device: (u32, u32),
    root: MountRoot,
    point: PathBuf,
}

#[cfg(target_os = "linux")]
struct MountInventory(Vec<MountRecord>);

#[cfg(target_os = "linux")]
impl MountInventory {
    fn unchanged_for(&self, after: &Self, protected: &Path, target: &Path) -> bool {
        self.relevant_records(protected, target) == after.relevant_records(protected, target)
    }

    fn relevant_records(
        &self,
        protected: &Path,
        target: &Path,
    ) -> std::collections::BTreeMap<u64, &MountRecord> {
        // Containing mounts determine the descriptor coordinates. Every
        // protected descendant matters, including mounts newly added there.
        // Ordering by ID makes unrelated mount-table ordering immaterial.
        self.0
            .iter()
            .filter(|record| {
                protected.starts_with(&record.point)
                    || target.starts_with(&record.point)
                    || record.point.starts_with(protected)
            })
            .map(|record| (record.id, record))
            .collect()
    }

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
            let parent = number(fields[1])?;
            if id == 0 || !ids.insert(id) {
                return None;
            }
            let device = std::str::from_utf8(fields[2]).ok()?.split_once(':')?;
            records.push(MountRecord {
                id,
                parent,
                device: (device.0.parse().ok()?, device.1.parse().ok()?),
                root: decode_mount_root(fields[3], fields[separator + 1])?,
                point: decode_mount_point(fields[4])?,
            });
        }
        (!records.is_empty()).then_some(Self(records))
    }

    fn record(&self, location: &DescriptorLocation) -> Option<&MountRecord> {
        let mount = location.mount?;
        let record = self.0.iter().find(|record| record.id == mount)?;
        location.path.strip_prefix(&record.point).ok()?;
        Some(record)
    }

    fn coordinate(&self, location: &DescriptorLocation) -> Option<PathBuf> {
        let record = self.record(location)?;
        let MountRoot::Path(root) = &record.root else {
            return None;
        };
        Some(root.join(location.path.strip_prefix(&record.point).ok()?))
    }

    fn backing_device(&self, location: &DescriptorLocation) -> Option<(u32, u32)> {
        if location.mount.is_some() {
            // Btrfs subvolumes can report distinct fstat devices within one
            // mount. The verified mount ID identifies its backing superblock.
            return Some(self.record(location)?.device);
        }
        let enclosing = self
            .0
            .iter()
            .filter(|record| location.path.starts_with(&record.point))
            .collect::<Vec<_>>();
        let depth = enclosing
            .iter()
            .map(|record| record.point.components().count())
            .max()?;
        // Stacked mounts can share a point. fstat identifies a candidate
        // backing device without proving a mount ID or a backing root.
        enclosing
            .iter()
            .any(|record| {
                record.point.components().count() == depth && record.device == location.device
            })
            .then_some(location.device)
    }

    fn separates(&self, source: &DescriptorLocation, target: &DescriptorLocation) -> Option<bool> {
        let source_device = self.backing_device(source)?;
        let target_device = self.backing_device(target)?;
        let relevant = |record: &&MountRecord| {
            record.point.starts_with(&source.path) && record.point != source.path
        };
        if source_device != target_device
            && self
                .0
                .iter()
                .filter(relevant)
                .all(|record| record.device != target_device)
        {
            return Some(true);
        }
        let protected = self.coordinate(source)?;
        let destination = self.coordinate(target)?;
        if source_device == target_device && destination.starts_with(protected) {
            return Some(false);
        }
        // Mounted assets can live on another device or expose another subtree
        // of this device. Only overlapping backing roots affect this target.
        // Opaque namespace roots address no path, so they never overlap one.
        Some(
            !self
                .0
                .iter()
                .filter(relevant)
                .any(|record| match &record.root {
                    MountRoot::Path(root) => {
                        record.device == target_device && destination.starts_with(root)
                    }
                    MountRoot::Opaque => false,
                }),
        )
    }
}

#[cfg(target_os = "linux")]
#[derive(PartialEq, Eq)]
struct DescriptorLocation {
    mount: Option<u64>,
    device: (u32, u32),
    inode: u64,
    path: PathBuf,
}

#[cfg(target_os = "linux")]
impl DescriptorLocation {
    fn inspect(file: &std::fs::File) -> Option<Self> {
        Self::inspect_with_mount(file, descriptor_mount)
    }

    fn inspect_with_mount(
        file: &std::fs::File,
        mount: impl Fn(&std::fs::File) -> Result<Option<u64>, ()>,
    ) -> Option<Self> {
        use rustix::fs::{Mode, OFlags, fstat, major, minor, open, readlinkat_raw};
        use std::os::fd::AsRawFd as _;
        use std::os::unix::ffi::OsStrExt as _;

        let before = fstat(file).ok()?;
        if rustix::fs::FileType::from_raw_mode(before.st_mode) != rustix::fs::FileType::Directory {
            return None;
        }
        let before_mount = mount(file).ok()?;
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
        let current = std::fs::File::from(
            open(
                &path,
                OFlags::PATH | OFlags::DIRECTORY | OFlags::NOFOLLOW | OFlags::CLOEXEC,
                Mode::empty(),
            )
            .ok()?,
        );
        let after = fstat(&current).ok()?;
        if (before.st_dev, before.st_ino) != (after.st_dev, after.st_ino)
            || before_mount != mount(&current).ok()?
        {
            return None;
        }
        Some(Self {
            mount: before_mount,
            device: (major(before.st_dev), minor(before.st_dev)),
            inode: before.st_ino,
            path,
        })
    }
}

#[cfg(target_os = "linux")]
fn descriptor_mount(file: &std::fs::File) -> Result<Option<u64>, ()> {
    use rustix::fs::{Mode, OFlags, open, openat};
    use std::io::Read as _;
    use std::os::fd::AsRawFd as _;
    const MAX_FDINFO_BYTES: u64 = 64 * 1024;

    // fdinfo's mount ID predates statx and remains available when statx is
    // blocked. A missing ID never weakens the descriptor/address checks.
    let Ok(directory) = open(
        "/proc/self/fdinfo",
        OFlags::RDONLY | OFlags::DIRECTORY | OFlags::CLOEXEC,
        Mode::empty(),
    ) else {
        return Ok(None);
    };
    if rustix::fs::fstatfs(&directory).map_err(|_| ())?.f_type != rustix::fs::PROC_SUPER_MAGIC {
        return Err(());
    }
    let Ok(info) = openat(
        &directory,
        file.as_raw_fd().to_string(),
        OFlags::RDONLY | OFlags::NOFOLLOW | OFlags::CLOEXEC,
        Mode::empty(),
    ) else {
        return Ok(None);
    };
    if rustix::fs::fstatfs(&info).map_err(|_| ())?.f_type != rustix::fs::PROC_SUPER_MAGIC {
        return Err(());
    }
    let mut bytes = Vec::new();
    std::fs::File::from(info)
        .take(MAX_FDINFO_BYTES + 1)
        .read_to_end(&mut bytes)
        .map_err(|_| ())?;
    if bytes.len() as u64 > MAX_FDINFO_BYTES {
        return Err(());
    }
    parse_descriptor_mount(&bytes)
}

#[cfg(target_os = "linux")]
fn parse_descriptor_mount(bytes: &[u8]) -> Result<Option<u64>, ()> {
    let mut mount = None;
    for line in bytes
        .strip_suffix(b"\n")
        .ok_or(())?
        .split(|byte| *byte == b'\n')
    {
        if let Some(value) = line.strip_prefix(b"mnt_id:") {
            if mount.is_some() {
                return Err(());
            }
            let id = std::str::from_utf8(value)
                .map_err(|_| ())?
                .trim()
                .parse()
                .map_err(|_| ())?;
            if id == 0 {
                return Err(());
            }
            mount = Some(id);
        }
    }
    Ok(mount)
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
fn decode_mount_root(encoded: &[u8], filesystem: &[u8]) -> Option<MountRoot> {
    if let Some(path) = decode_mount_point(encoded) {
        return Some(MountRoot::Path(path));
    }
    // Namespace filesystems report a `kind:[id]` handle instead of a path.
    // Anything else keeps the whole table unverifiable.
    if filesystem != b"nsfs" {
        return None;
    }
    let encoded = std::str::from_utf8(encoded).ok()?;
    let (kind, id) = encoded.split_once(':')?;
    let id = id.strip_prefix('[')?.strip_suffix(']')?;
    (!kind.is_empty()
        && kind
            .bytes()
            .all(|byte| byte.is_ascii_lowercase() || byte == b'_')
        && !id.is_empty()
        && id.bytes().all(|byte| byte.is_ascii_digit()))
    .then_some(MountRoot::Opaque)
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
    fn snapshot_revalidation_allows_unrelated_churn_and_record_reordering() {
        let before = MountInventory::parse(
            b"11 10 8:1 / / rw - ext4 disk rw\n\
            12 11 8:1 /workspaces/project /workspace rw - ext4 disk rw\n\
            13 11 0:2 /assets /skills/package/assets ro - tmpfs assets ro\n\
            14 11 0:3 / /unrelated/old rw - tmpfs old rw\n",
        )
        .unwrap();
        let after = MountInventory::parse(
            b"15 11 0:4 / /unrelated/new rw - tmpfs new rw\n\
            13 11 0:2 /assets /skills/package/assets ro - tmpfs assets ro\n\
            12 11 8:1 /workspaces/project /workspace rw - ext4 disk rw\n\
            11 10 8:1 / / rw - ext4 disk rw\n",
        )
        .unwrap();
        let source = DescriptorLocation {
            mount: Some(11),
            device: (8, 1),
            inode: 1,
            path: "/skills".into(),
        };
        let target = DescriptorLocation {
            mount: Some(12),
            device: (8, 1),
            inode: 2,
            path: "/workspace".into(),
        };
        assert_eq!(before.separates(&source, &target), Some(true));
        assert_eq!(after.separates(&source, &target), Some(true));
        assert!(before.unchanged_for(&after, &source.path, &target.path));
    }

    #[test]
    #[cfg(target_os = "linux")]
    fn snapshot_revalidation_rejects_descriptor_and_protected_subtree_changes() {
        let root = "11 10 8:1 / / rw - ext4 disk rw\n";
        let workspace = "12 11 8:1 /workspaces/project /workspace rw - ext4 disk rw\n";
        let assets = "13 11 0:2 /assets /skills/package/assets ro - tmpfs assets ro\n";
        let before =
            MountInventory::parse(format!("{root}{workspace}{assets}").as_bytes()).unwrap();
        for table in [
            format!("{root}{assets}"),
            format!("11 10 8:2 / / rw - ext4 other rw\n{workspace}{assets}"),
            format!("{root}12 11 8:1 /workspaces/other /workspace rw - ext4 disk rw\n{assets}"),
            format!("{root}12 20 8:1 /workspaces/project /workspace rw - ext4 disk rw\n{assets}"),
            format!("{root}{workspace}"),
            format!(
                "{root}{workspace}13 11 0:3 /assets /skills/package/assets ro - tmpfs other ro\n"
            ),
            format!("{root}{workspace}{assets}14 11 0:4 / /skills/new/assets ro - tmpfs new ro\n"),
            format!("{root}{workspace}{assets}14 11 0:4 / /skills ro - tmpfs new ro\n"),
            format!("{root}{workspace}{assets}14 11 0:4 / /workspace ro - tmpfs new ro\n"),
        ] {
            let after = MountInventory::parse(table.as_bytes()).unwrap();
            assert!(
                !before.unchanged_for(&after, Path::new("/skills"), Path::new("/workspace")),
                "{table}"
            );
        }
    }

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
            mount: Some(mount),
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
            Some(true)
        );
        let subvolume_source = location(11, (0, 51), "/user/skills");
        assert_eq!(
            mounts.separates(
                &subvolume_source,
                &location(15, (0, 52), "/skill-view/package")
            ),
            Some(false)
        );
        assert_eq!(
            mounts.separates(&subvolume_source, &location(12, (0, 53), "/workspace")),
            Some(true)
        );
        assert_eq!(
            mounts.separates(&subvolume_source, &location(17, (0, 54), "/asset-view")),
            Some(false)
        );
        assert_eq!(
            mounts.separates(&protected, &location(12, (8, 1), "/outside")),
            None
        );
    }

    #[test]
    #[cfg(target_os = "linux")]
    fn missing_mount_ids_only_allow_devices_outside_every_protected_mount() {
        let mounts = MountInventory::parse(
            b"11 10 8:1 / / rw - ext4 disk rw\n\
            12 11 0:2 /assets /skills/package/assets ro - tmpfs assets ro\n\
            13 11 0:3 / /workspace rw - tmpfs workspace rw\n\
            14 11 0:3 / /unrelated/assets ro - tmpfs workspace ro\n\
            15 11 0:2 /ordinary /asset-workspace rw - tmpfs assets rw\n",
        )
        .unwrap();
        let source = DescriptorLocation {
            mount: None,
            device: (8, 1),
            inode: 1,
            path: "/skills".into(),
        };
        let mut target = DescriptorLocation {
            mount: None,
            device: (0, 3),
            inode: 2,
            path: "/workspace".into(),
        };
        assert_eq!(mounts.separates(&source, &target), Some(true));
        for (device, path) in [
            ((8, 1), "/same-device-workspace"),
            ((0, 2), "/asset-workspace"),
        ] {
            target.device = device;
            target.path = path.into();
            assert_eq!(mounts.separates(&source, &target), None);
        }
        target.device = (0, 3);
        target.path = "/workspace".into();
        target.mount = Some(99);
        assert_eq!(mounts.separates(&source, &target), None);
        target.mount = Some(13);
        assert_eq!(mounts.separates(&source, &target), Some(true));
        target.device = (0, 4);
        assert_eq!(mounts.separates(&source, &target), Some(true));
        target.mount = None;
        assert_eq!(mounts.separates(&source, &target), None);
        target.device = (0, 3);
        let mut subvolume_source = source;
        subvolume_source.device = (0, 51);
        assert_eq!(mounts.separates(&subvolume_source, &target), None);
    }

    #[test]
    #[cfg(target_os = "linux")]
    fn descriptor_mount_ids_require_one_complete_valid_fdinfo_stamp() {
        assert_eq!(
            parse_descriptor_mount(b"pos:\t0\nflags:\t0100000\nmnt_id:\t42\nino:\t7\n"),
            Ok(Some(42))
        );
        assert_eq!(
            parse_descriptor_mount(b"pos:\t0\nflags:\t0100000\n"),
            Ok(None)
        );
        for bytes in [
            b"mnt_id:\t42".as_slice(),
            b"mnt_id:\t0\n",
            b"mnt_id:\tinvalid\n",
            b"mnt_id:\t42\nmnt_id:\t43\n",
        ] {
            assert_eq!(parse_descriptor_mount(bytes), Err(()));
        }
    }

    #[test]
    #[cfg(target_os = "linux")]
    fn missing_mount_ids_still_require_live_descriptor_addresses_and_stable_identity() {
        let root = tempfile::tempdir().unwrap();
        let path = root.path().join("skills");
        std::fs::create_dir(&path).unwrap();
        let source = std::fs::File::open(&path).unwrap();
        let target = std::fs::File::open("/proc").unwrap();
        assert_ne!(
            rustix::fs::fstat(&source).unwrap().st_dev,
            rustix::fs::fstat(&target).unwrap().st_dev
        );
        let inspect =
            |file: &std::fs::File| DescriptorLocation::inspect_with_mount(file, |_| Ok(None));
        assert_eq!(
            NestedMounts::separates_with_locations(&source, &target, inspect),
            Some(true)
        );
        assert_eq!(
            NestedMounts::separates_with_locations(&source, &source, inspect),
            None
        );
        let calls = std::cell::Cell::new(0);
        assert!(
            DescriptorLocation::inspect_with_mount(&source, |_| {
                let count = calls.get();
                calls.set(count + 1);
                Ok((count == 0).then_some(11))
            })
            .is_none()
        );
        std::fs::remove_dir(&path).unwrap();
        assert_eq!(
            NestedMounts::separates_with_locations(&source, &target, inspect),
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
            b"11 10 8:1 net:[123] /skills rw - ext4 disk rw\n",
            b"11 10 8:1 net:[x /skills rw - nsfs nsfs rw\n",
            b"11 10 8:1 net:[] /skills rw - nsfs nsfs rw\n".as_slice(),
            b"11 10 8:1 [4026533709] /skills rw - nsfs nsfs rw\n".as_slice(),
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
    #[cfg(target_os = "linux")]
    fn namespace_roots_parse_and_fail_closed_inside_their_mounts() {
        let table = b"11 10 8:1 / / rw - ext4 disk rw\n\
            12 11 0:5 net:[4026533709] /skills/netns rw shared:736 - nsfs nsfs rw\n\
            13 11 0:2 /assets /skills/assets rw - tmpfs assets rw\n";
        let mounts = MountInventory::parse(table).unwrap();
        let location = |mount, device, path: &str| DescriptorLocation {
            mount: Some(mount),
            device,
            inode: 1,
            path: path.into(),
        };
        // A descriptor inside an opaque-root mount coordinates to nothing.
        assert_eq!(
            mounts.separates(
                &location(11, (8, 1), "/skills"),
                &location(12, (0, 5), "/skills/netns/package")
            ),
            None
        );
        assert_eq!(
            mounts.separates(
                &location(11, (8, 1), "/skills"),
                &location(12, (8, 1), "/skills/netns/package")
            ),
            None
        );
        // Ordinary directories keep proving their coordinates beside the mount.
        assert_eq!(
            mounts.separates(
                &location(11, (8, 1), "/skills"),
                &location(13, (0, 2), "/skills/assets")
            ),
            Some(false)
        );
        assert_eq!(
            mounts.separates(
                &location(11, (8, 1), "/libraries"),
                &location(13, (0, 2), "/skills/assets")
            ),
            Some(true)
        );
    }

    #[test]
    #[cfg(target_os = "linux")]
    fn snapshot_accepts_namespace_mounts_below_the_package() {
        let table = b"11 10 8:1 / / rw - ext4 disk rw\n\
            12 11 0:5 net:[4026533709] /skills/netns rw - nsfs nsfs rw\n\
            13 11 0:5 mnt:[4026533158] /elsewhere rw - nsfs nsfs rw\n";
        let mounts = NestedMounts::parse(table, Path::new("/skills")).unwrap();
        assert!(!mounts.has_no_mount_below(Path::new("/skills")));
        assert!(mounts.has_no_mount_below(Path::new("/skills/netns/package")));
        assert!(mounts.has_no_mount_below(Path::new("/elsewhere")));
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
