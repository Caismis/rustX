use super::loader::PluginReader;
use crate::local_runtime::session_runtime_manager::LocalExecutionEndpoint;
use rustx_confined_fs::{FileMetadata, PackageDirectory};
use rustx_execution_protocol::skills::ClientPluginRef;
use rustx_execution_protocol::{DecimalU64, EntryKind, EntryStamp, FileStamp};
use rustx_execution_server::{DirectoryListing, LocalConnection, RangeRead};
use rustx_packages::skills::frontmatter::{BUFFER_BYTES, plugin_prefix};
use rustx_transcript::runtime::cancellation::CancellationSignal;
use std::{
    cell::{Cell, RefCell},
    collections::BTreeSet,
    io::{self, BufReader, Read},
    path::{Path, PathBuf},
    time::{Duration, Instant},
};

const OBSERVATION_BYTES: u64 = 16 * 1024 * 1024;
const OBSERVATION_ENTRIES: usize = 4096;
const PAGE_ENTRIES: u32 = 128;

#[cfg(test)]
thread_local! {
    pub(super) static STANDARD_OPERATIONS: RefCell<Vec<PathBuf>> = const { RefCell::new(Vec::new()) };
}

pub(super) struct ReadBudget<'a> {
    signal: &'a CancellationSignal,
    pub deadline: Instant,
    bytes: Cell<u64>,
    entries: Cell<usize>,
}

impl<'a> ReadBudget<'a> {
    pub fn new(signal: &'a CancellationSignal) -> Self {
        Self {
            signal,
            deadline: Instant::now() + Duration::from_secs(8),
            bytes: Cell::new(OBSERVATION_BYTES),
            entries: Cell::new(OBSERVATION_ENTRIES),
        }
    }

    /// Independent parsing budget, sharing the collection deadline and cancellation.
    pub fn for_package(&self) -> Self {
        Self {
            deadline: self.deadline,
            ..Self::new(self.signal)
        }
    }

    pub fn check(&self) -> io::Result<()> {
        rustx_packages::package_io::check_cancelled(self.signal)?;
        if Instant::now() >= self.deadline {
            return Err(io::ErrorKind::TimedOut.into());
        }
        Ok(())
    }

    fn spend_bytes(&self, amount: u64) -> io::Result<()> {
        self.bytes.set(
            self.bytes
                .get()
                .checked_sub(amount)
                .ok_or(io::ErrorKind::FileTooLarge)?,
        );
        Ok(())
    }

    fn spend_entries(&self, amount: usize) -> io::Result<()> {
        self.entries.set(
            self.entries
                .get()
                .checked_sub(amount)
                .ok_or(io::ErrorKind::FileTooLarge)?,
        );
        Ok(())
    }
}

#[derive(Clone, Copy)]
pub(super) enum CollectionAccess<'a> {
    Local,
    Workspace(&'a LocalExecutionEndpoint),
}

impl CollectionAccess<'_> {
    /// Directory membership is a stream, independent of each package's
    /// component parsing budget. Release the Client lane before the visitor
    /// opens any package on the same connection.
    pub fn visit_installations(
        self,
        path: &Path,
        budget: &ReadBudget<'_>,
        mut visit: impl FnMut(
            rustx_declarations::plugins::PluginBindingKey,
            EntryKind,
        ) -> io::Result<()>,
    ) -> io::Result<()> {
        #[cfg(test)]
        STANDARD_OPERATIONS.with(|operations| operations.borrow_mut().push(path.to_path_buf()));
        budget.check()?;
        let mut consider = |name: String, kind| {
            budget.check()?;
            if matches!(kind, EntryKind::Directory | EntryKind::Symlink)
                && let Ok(binding) = rustx_declarations::plugins::PluginBindingKey::try_from(name)
            {
                visit(binding, kind)?;
            }
            Ok::<_, io::Error>(())
        };
        match self {
            Self::Local => {
                let root = match PackageDirectory::open(path) {
                    Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(()),
                    result => result?,
                };
                let before = root.entry_metadata(Path::new(""))?;
                root.visit_names(|name| {
                    budget.check()?;
                    if let Some(name) = name.to_str() {
                        consider(
                            name.to_owned(),
                            stamp(root.entry_metadata(Path::new(name))?).kind,
                        )?;
                    }
                    Ok(())
                })?;
                if before != root.entry_metadata(Path::new(""))? {
                    return Err(io::ErrorKind::AlreadyExists.into());
                }
                Ok(())
            }
            Self::Workspace(endpoint) => {
                let mut after = None;
                let mut revision = None;
                loop {
                    budget.check()?;
                    let page = endpoint.read_workspace_source(
                        path,
                        budget.deadline,
                        |connection, relative| {
                            if relative != Path::new(".agents/plugins") {
                                return Err(io::ErrorKind::InvalidInput.into());
                            }
                            connection.plugin_directory_page_until(
                                after.as_deref(),
                                revision.as_deref(),
                                budget.deadline,
                            )
                        },
                    );
                    let page = match page {
                        Err(error)
                            if after.is_none() && error.kind() == io::ErrorKind::NotFound =>
                        {
                            return Ok(());
                        }
                        result => result?,
                    };
                    let full =
                        page.entries.len() == rustx_execution_protocol::MAX_DIRECTORY_PAGE_ENTRIES;
                    after = page.entries.last().map(|entry| entry.name.clone());
                    revision = Some(page.revision);
                    for entry in page.entries {
                        consider(entry.name, entry.metadata.kind)?;
                    }
                    if !full {
                        return endpoint.read_workspace_source(
                            path,
                            budget.deadline,
                            |connection, relative| {
                                let current =
                                    connection.entry_metadata_until(relative, budget.deadline)?;
                                if current.kind != EntryKind::Directory
                                    || Some(&current.stamp.revision) != revision.as_ref()
                                {
                                    return Err(io::ErrorKind::AlreadyExists.into());
                                }
                                Ok(())
                            },
                        );
                    }
                }
            }
        }
    }

    pub fn read_host_state(
        self,
        path: &Path,
        budget: &ReadBudget<'_>,
        limit: u64,
    ) -> io::Result<Option<Vec<u8>>> {
        budget.check()?;
        let result = match self {
            Self::Local => {
                let parent = path.parent().ok_or(io::ErrorKind::InvalidInput)?;
                match PackageDirectory::open(parent) {
                    Ok(root) => {
                        let name = Path::new(path.file_name().ok_or(io::ErrorKind::InvalidInput)?);
                        root.entry_metadata(name).and_then(|metadata| {
                            if metadata.size > limit {
                                return Err(io::ErrorKind::FileTooLarge.into());
                            }
                            local_file(&root, name, budget, false, Some(&stamp(metadata).stamp))
                        })
                    }
                    Err(error) => Err(error),
                }
            }
            Self::Workspace(endpoint) => {
                endpoint.read_workspace_source(path, budget.deadline, |connection, relative| {
                    let metadata = connection.entry_metadata_until(relative, budget.deadline)?;
                    require_kind(&metadata, EntryKind::RegularFile)?;
                    if metadata.stamp.size.get() > limit {
                        return Err(io::ErrorKind::FileTooLarge.into());
                    }
                    wire_file(connection, relative, &metadata.stamp, budget, false)
                })
            }
        };
        match result {
            Ok(bytes) => Ok(Some(bytes)),
            Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(None),
            Err(error) => Err(error),
        }
    }
}

pub(super) struct PackageReader<'a> {
    access: CollectionAccess<'a>,
    path: PathBuf,
    budget: &'a ReadBudget<'a>,
    local: Option<PackageDirectory>,
    pub manifest_paths: RefCell<BTreeSet<PathBuf>>,
}

impl<'a> PackageReader<'a> {
    pub fn open(
        access: CollectionAccess<'a>,
        path: PathBuf,
        budget: &'a ReadBudget<'a>,
    ) -> io::Result<Self> {
        let local = match access {
            CollectionAccess::Local => Some(PackageDirectory::open(&path)?),
            CollectionAccess::Workspace(_) => None,
        };
        Ok(Self {
            access,
            path,
            budget,
            local,
            manifest_paths: RefCell::default(),
        })
    }

    fn local_entry(
        &self,
        root: &PackageDirectory,
        relative: &Path,
    ) -> io::Result<Option<(PathBuf, EntryStamp)>> {
        self.budget.check()?;
        let resolved = root.resolve_resource(&self.path, relative)?;
        if relative == Path::new(super::manifest::MANIFEST_PATH) {
            self.manifest_paths
                .borrow_mut()
                .extend(resolved.link_paths.iter().map(|path| self.path.join(path)));
            self.manifest_paths.borrow_mut().extend(
                resolved
                    .unresolved_path
                    .iter()
                    .map(|path| self.path.join(path)),
            );
        }
        match resolved.entry {
            Some(entry) => {
                if relative == Path::new(super::manifest::MANIFEST_PATH) {
                    self.manifest_paths
                        .borrow_mut()
                        .insert(self.path.join(&entry.relative_path));
                }
                Ok(Some((entry.relative_path, stamp(entry.metadata))))
            }
            None if resolved.link_paths.is_empty() => Ok(None),
            None => Err(unsafe_entry()),
        }
    }

    fn wire_entry(
        &self,
        connection: &mut LocalConnection,
        package: &Path,
        relative: &Path,
    ) -> io::Result<Option<(PathBuf, EntryStamp)>> {
        self.budget.check()?;
        let resolution = connection.resolve_resource_in_root_until(
            relative,
            Some(package),
            self.budget.deadline,
        )?;
        if relative == Path::new(super::manifest::MANIFEST_PATH) {
            self.manifest_paths.borrow_mut().extend(
                resolution
                    .dependencies
                    .iter()
                    .map(|path| self.path.join(path)),
            );
            self.manifest_paths.borrow_mut().extend(
                resolution
                    .entry
                    .iter()
                    .map(|(path, _)| self.path.join(path)),
            );
        }
        if let Some((resolved, stamp)) = resolution.entry {
            return Ok(Some((package.join(resolved), stamp)));
        }
        let first = resolution
            .dependencies
            .first()
            .ok_or(io::ErrorKind::InvalidData)?;
        match connection.entry_metadata_until(&package.join(first), self.budget.deadline) {
            Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(None),
            Err(error) => Err(error),
            Ok(_) => Err(unsafe_entry()),
        }
    }

    fn read<T>(
        &self,
        relative: &Path,
        kind: EntryKind,
        host: impl Fn(&PackageDirectory, &Path, &EntryStamp) -> io::Result<T>,
        client: impl Fn(&mut LocalConnection, &Path, &EntryStamp) -> io::Result<T>,
    ) -> io::Result<Option<T>> {
        #[cfg(test)]
        STANDARD_OPERATIONS
            .with(|operations| operations.borrow_mut().push(self.path.join(relative)));
        match self.access {
            CollectionAccess::Local => {
                let root = self.local.as_ref().expect("local package directory");
                let Some((resolved, stamp)) = self.local_entry(root, relative)? else {
                    return Ok(None);
                };
                require_kind(&stamp, kind)?;
                let result = host(root, &resolved, &stamp)?;
                if self.local_entry(root, relative)? != Some((resolved, stamp)) {
                    return Err(io::ErrorKind::AlreadyExists.into());
                }
                Ok(Some(result))
            }
            CollectionAccess::Workspace(endpoint) => endpoint.read_workspace_source(
                &self.path,
                self.budget.deadline,
                |connection, package| {
                    let Some((resolved, stamp)) = self.wire_entry(connection, package, relative)?
                    else {
                        return Ok(None);
                    };
                    require_kind(&stamp, kind)?;
                    let result = client(connection, &resolved, &stamp)?;
                    if self.wire_entry(connection, package, relative)? != Some((resolved, stamp)) {
                        return Err(io::ErrorKind::AlreadyExists.into());
                    }
                    Ok(Some(result))
                },
            ),
        }
    }

    fn read_file(&self, relative: &Path, prefix: bool) -> io::Result<Option<Vec<u8>>> {
        self.read(
            relative,
            EntryKind::RegularFile,
            |root, resolved, stamp| {
                local_file(root, resolved, self.budget, prefix, Some(&stamp.stamp))
            },
            |connection, resolved, stamp| {
                wire_file(connection, resolved, &stamp.stamp, self.budget, prefix)
            },
        )
    }
}

impl PluginReader for PackageReader<'_> {
    fn has_file(&self, relative: &Path) -> io::Result<bool> {
        self.read(
            relative,
            EntryKind::RegularFile,
            |_, _, _| Ok(()),
            |_, _, _| Ok(()),
        )
        .map(|entry| entry.is_some())
    }

    fn file(&self, relative: &Path) -> io::Result<Option<Vec<u8>>> {
        self.read_file(relative, false)
    }

    fn directories(&self, relative: &Path) -> io::Result<Option<Vec<String>>> {
        self.read(
            relative,
            EntryKind::Directory,
            |root, resolved, _| local_children(&root.descend(resolved)?, self.budget),
            |connection, resolved, _| wire_children(connection, resolved, self.budget),
        )
        .map(|entries| {
            entries.map(|entries| {
                entries
                    .into_iter()
                    .filter_map(|(name, kind)| {
                        matches!(kind, EntryKind::Directory | EntryKind::Symlink).then_some(name)
                    })
                    .collect()
            })
        })
    }

    fn frontmatter(&self, relative: &Path) -> io::Result<Option<Vec<u8>>> {
        self.read_file(relative, true)
    }
}

pub(crate) fn read_retained_descriptor(
    connection: &mut LocalConnection,
    package: &ClientPluginRef,
    reference: &rustx_declarations::plugins::PluginRef,
    signal: &CancellationSignal,
    deadline: Instant,
    #[cfg(test)] marker_reads: &std::sync::atomic::AtomicU64,
) -> io::Result<super::PluginDescriptor> {
    let mut budget = ReadBudget::new(signal);
    budget.deadline = budget.deadline.min(deadline);
    let reader = RetainedReader {
        connection: RefCell::new(connection),
        package,
        budget: &budget,
        #[cfg(test)]
        marker_reads,
    };
    let (manifest, diagnostics) = super::loader::read_manifest(&reader);
    let manifest = manifest.ok_or_else(|| {
        io::Error::new(
            io::ErrorKind::InvalidData,
            "Invalid retained plugin.json on the Execution Client",
        )
    })?;
    if manifest.name != reference.name
        || manifest.version.as_deref()
            != match &reference.release {
                rustx_declarations::plugins::PluginRelease::Version(version) => {
                    Some(version.as_str())
                }
                rustx_declarations::plugins::PluginRelease::Unversioned => None,
            }
    {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "Retained plugin manifest differs from the captured release",
        ));
    }
    let descriptor = super::loader::load_descriptor(&reader, manifest, diagnostics);
    budget.check()?;
    if !reader.connection.borrow().is_current() {
        return Err(io::ErrorKind::NotConnected.into());
    }
    Ok(descriptor)
}

struct RetainedReader<'a, 'b> {
    connection: RefCell<&'a mut LocalConnection>,
    package: &'a ClientPluginRef,
    budget: &'b ReadBudget<'b>,
    #[cfg(test)]
    marker_reads: &'b std::sync::atomic::AtomicU64,
}

impl RetainedReader<'_, '_> {
    fn read<T>(
        &self,
        relative: &Path,
        kind: EntryKind,
        read: impl FnOnce(&mut LocalConnection, &EntryStamp) -> io::Result<T>,
    ) -> io::Result<Option<T>> {
        self.budget.check()?;
        let mut connection = self.connection.borrow_mut();
        let stamp = match connection.plugin_metadata(self.package, relative, self.budget.deadline) {
            Ok(stamp) => stamp,
            Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(None),
            Err(error) => return Err(error),
        };
        require_kind(&stamp, kind)?;
        let value = read(&mut connection, &stamp)?;
        if connection.plugin_metadata(self.package, relative, self.budget.deadline)? != stamp {
            return Err(io::ErrorKind::AlreadyExists.into());
        }
        Ok(Some(value))
    }

    fn read_file(&self, relative: &Path, prefix: bool) -> io::Result<Option<Vec<u8>>> {
        self.read(relative, EntryKind::RegularFile, |connection, stamp| {
            #[cfg(test)]
            self.marker_reads
                .fetch_add(1, std::sync::atomic::Ordering::Relaxed);
            read_wire_marker(&stamp.stamp, self.budget, prefix, |offset, limit| {
                connection.plugin_range(
                    self.package,
                    relative,
                    offset,
                    limit,
                    &stamp.stamp.revision,
                    self.budget.deadline,
                )
            })
        })
    }
}

impl PluginReader for RetainedReader<'_, '_> {
    fn has_file(&self, relative: &Path) -> io::Result<bool> {
        self.read(relative, EntryKind::RegularFile, |_, _| Ok(()))
            .map(|entry| entry.is_some())
    }

    fn file(&self, relative: &Path) -> io::Result<Option<Vec<u8>>> {
        self.read_file(relative, false)
    }

    fn directories(&self, relative: &Path) -> io::Result<Option<Vec<String>>> {
        self.read(relative, EntryKind::Directory, |connection, _| {
            let entries = collect_wire_children(self.budget, |offset, revision| {
                connection.plugin_directory(
                    self.package,
                    relative,
                    offset,
                    PAGE_ENTRIES,
                    revision,
                    self.budget.deadline,
                )
            })?;
            Ok(entries
                .into_iter()
                .filter_map(|(name, kind)| (kind == EntryKind::Directory).then_some(name))
                .collect())
        })
    }

    fn frontmatter(&self, relative: &Path) -> io::Result<Option<Vec<u8>>> {
        self.read_file(relative, true)
    }
}

fn unsafe_entry() -> io::Error {
    io::Error::new(
        io::ErrorKind::InvalidData,
        "invalid or uncontained package entry",
    )
}

fn require_kind(metadata: &EntryStamp, kind: EntryKind) -> io::Result<()> {
    if metadata.kind != kind {
        return Err(unsafe_entry());
    }
    Ok(())
}

fn stamp(metadata: FileMetadata) -> EntryStamp {
    let kind = if metadata.is_file {
        EntryKind::RegularFile
    } else if metadata.is_directory {
        EntryKind::Directory
    } else if metadata.is_symlink {
        EntryKind::Symlink
    } else {
        EntryKind::Other
    };
    EntryStamp {
        kind,
        mode: metadata.mode,
        stamp: FileStamp {
            size: DecimalU64::new(metadata.size),
            revision: metadata.revision,
            identity: metadata.identity,
            modified_at_ms: metadata.modified_at_ms,
        },
    }
}

fn local_children(
    root: &PackageDirectory,
    budget: &ReadBudget<'_>,
) -> io::Result<Vec<(String, EntryKind)>> {
    let names = root.names(budget.entries.get())?;
    budget.spend_entries(names.len())?;
    names
        .into_iter()
        .filter(|name| name.to_str().is_some())
        .map(|name| {
            budget.check()?;
            let kind = stamp(root.entry_metadata(&name)?).kind;
            Ok((
                name.into_os_string().into_string().expect("UTF-8 name"),
                kind,
            ))
        })
        .collect()
}

fn wire_children(
    connection: &mut LocalConnection,
    path: &Path,
    budget: &ReadBudget<'_>,
) -> io::Result<Vec<(String, EntryKind)>> {
    collect_wire_children(budget, |offset, revision| {
        connection.directory_page_until(path, offset, PAGE_ENTRIES, revision, budget.deadline)
    })
}

fn collect_wire_children(
    budget: &ReadBudget<'_>,
    mut page: impl FnMut(u32, Option<&str>) -> io::Result<DirectoryListing>,
) -> io::Result<Vec<(String, EntryKind)>> {
    let mut entries = Vec::new();
    let mut revision = None;
    let mut offset = 0;
    loop {
        budget.check()?;
        let page = page(offset, revision.as_deref())?;
        budget.spend_entries(page.entries.len())?;
        entries.extend(
            page.entries
                .into_iter()
                .map(|entry| (entry.name, entry.metadata.kind)),
        );
        let Some(next) = page.next_offset else {
            return Ok(entries);
        };
        offset = next;
        revision = Some(page.revision);
    }
}

fn local_file(
    root: &PackageDirectory,
    path: &Path,
    budget: &ReadBudget<'_>,
    prefix: bool,
    expected: Option<&FileStamp>,
) -> io::Result<Vec<u8>> {
    let file = root.file(path)?;
    let before = stamp(FileMetadata::of(&file)?).stamp;
    if expected.is_some_and(|expected| *expected != before) {
        return Err(io::ErrorKind::AlreadyExists.into());
    }
    let bytes = read_marker(&file, &before, budget, prefix)?;
    if stamp(FileMetadata::of(&file)?).stamp != before
        || stamp(root.entry_metadata(path)?).stamp != before
    {
        return Err(io::ErrorKind::AlreadyExists.into());
    }
    Ok(bytes)
}

fn read_marker(
    reader: impl Read,
    before: &FileStamp,
    budget: &ReadBudget<'_>,
    prefix: bool,
) -> io::Result<Vec<u8>> {
    let reader = BudgetedRead {
        inner: reader,
        budget,
    };
    if prefix {
        return plugin_prefix(
            &mut BufReader::with_capacity(BUFFER_BYTES, reader),
            budget.signal,
        )
        .map(|(bytes, _)| bytes);
    }
    let limit = rustx_bounded_file::MAX_RESOURCE_BYTES;
    if before.size.get() > limit {
        return Err(io::ErrorKind::FileTooLarge.into());
    }
    let mut reader = reader.take(limit + 1);
    let mut bytes = Vec::new();
    let mut chunk = [0; BUFFER_BYTES];
    loop {
        match reader.read(&mut chunk) {
            Ok(0) => break,
            Ok(count) => bytes.extend_from_slice(&chunk[..count]),
            Err(error) if error.kind() == io::ErrorKind::Interrupted => budget.check()?,
            Err(error) => return Err(error),
        }
    }
    if bytes.len() as u64 != before.size.get() {
        return Err(io::ErrorKind::AlreadyExists.into());
    }
    Ok(bytes)
}

struct BudgetedRead<'a, R> {
    inner: R,
    budget: &'a ReadBudget<'a>,
}

impl<R: Read> Read for BudgetedRead<'_, R> {
    fn read(&mut self, out: &mut [u8]) -> io::Result<usize> {
        self.budget.check()?;
        let limit = out
            .len()
            .min(usize::try_from(self.budget.bytes.get()).unwrap_or(usize::MAX));
        if limit == 0 && !out.is_empty() {
            return Err(io::ErrorKind::FileTooLarge.into());
        }
        let count = self.inner.read(&mut out[..limit])?;
        self.budget.spend_bytes(count as u64)?;
        Ok(count)
    }
}

fn wire_file(
    connection: &mut LocalConnection,
    path: &Path,
    stamp: &FileStamp,
    budget: &ReadBudget<'_>,
    prefix: bool,
) -> io::Result<Vec<u8>> {
    read_wire_marker(stamp, budget, prefix, |offset, limit| {
        connection.read_range_admitted(
            path,
            offset,
            limit,
            Some(&stamp.revision),
            budget.deadline,
            || budget.check(),
            || (),
        )
    })
}

fn read_wire_marker(
    stamp: &FileStamp,
    budget: &ReadBudget<'_>,
    prefix: bool,
    mut fetch: impl FnMut(u64, u32) -> io::Result<RangeRead>,
) -> io::Result<Vec<u8>> {
    let mut offset = 0;
    let reader = |out: &mut [u8]| -> io::Result<usize> {
        if offset == stamp.size.get() || out.is_empty() {
            return Ok(0);
        }
        let limit = out.len().min(rustx_execution_protocol::MAX_RAW_CHUNK_BYTES);
        let page = fetch(offset, u32::try_from(limit).unwrap_or(u32::MAX))?;
        if &page.metadata != stamp || page.bytes.is_empty() {
            return Err(io::ErrorKind::AlreadyExists.into());
        }
        out[..page.bytes.len()].copy_from_slice(&page.bytes);
        offset += page.bytes.len() as u64;
        Ok(page.bytes.len())
    };
    read_marker(RangeReader(reader), stamp, budget, prefix)
}

struct RangeReader<F>(F);
impl<F: FnMut(&mut [u8]) -> io::Result<usize>> Read for RangeReader<F> {
    fn read(&mut self, out: &mut [u8]) -> io::Result<usize> {
        self.0(out)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn marker_read_stops_when_cancelled_between_chunks() {
        let (result, read) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            let file = tempfile::tempfile().unwrap();
            file.set_len(2).unwrap();
            let before = stamp(FileMetadata::of(&file).unwrap()).stamp;
            let signal = CancellationSignal::new();
            let budget = ReadBudget::new(&signal);
            let mut first = true;
            let reader = RangeReader(|buffer: &mut [u8]| {
                if std::mem::take(&mut first) {
                    return Err(io::ErrorKind::Interrupted.into());
                }
                buffer[0] = b'{';
                signal.cancel();
                Ok(1)
            });
            let error = read_marker(reader, &before, &budget, false).unwrap_err();
            result.send(error).unwrap();
        });
        let error = read
            .recv_timeout(Duration::from_secs(5))
            .expect("cancellation must stop the marker reader");
        assert_eq!(error.kind(), io::ErrorKind::Interrupted);
        assert_eq!(error.to_string(), "package I/O cancelled");
    }
}
