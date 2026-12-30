use std::collections::BTreeMap;
use std::ffi::OsString;
use std::io;
use std::os::unix::fs::PermissionsExt as _;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

use rustx_confined_fs::PackageDirectory;
use rustx_execution_protocol::output_name::{
    DIRECTORY_PREFIX, LOG_SUFFIX, OutputOwner, RANDOM_HEX_DIGITS,
};
use rustx_execution_protocol::process::{
    BASH_PREVIEW_BYTES, BashCaptureResult, BashCaptureState, MAX_BASH_CAPTURE_BYTES,
    MAX_BASH_CAPTURES, OperationId, ProcessOperationKey, ProcessStream,
};
use rustx_execution_protocol::save::{ContentFormat, Locator};
use rustx_process_supervisor::output_text::{IncrementalUtf8Decoder, TextPreviewCapture};
use sha2::{Digest as _, Sha256};
use tokio::io::AsyncWriteExt as _;
use tokio::sync::{OwnedSemaphorePermit, Semaphore};

#[cfg(test)]
type AllocationHold = (
    OperationId,
    std::sync::mpsc::Sender<()>,
    std::sync::mpsc::Receiver<()>,
);

const NAME_ATTEMPTS: usize = 16;
const COMBINED_JSON_BYTES: usize = 48 * 1024;

pub(crate) struct Captures {
    directory: Mutex<Option<Arc<Directory>>>,
    slots: Arc<Semaphore>,
    #[cfg(test)]
    allocation_hold: Mutex<Option<AllocationHold>>,
    #[cfg(test)]
    append_failure: Mutex<Option<OperationId>>,
}

struct Directory {
    root: PackageDirectory,
    canonical: PathBuf,
    published: Mutex<BTreeMap<OsString, String>>,
}

pub(crate) struct CaptureFile {
    file: std::fs::File,
    name: std::ffi::OsString,
    directory: Arc<Directory>,
    _slot: OwnedSemaphorePermit,
    pub(crate) raw_stdout: bool,
    removed: tokio::sync::Mutex<bool>,
    readable: AtomicBool,
    #[cfg(test)]
    pub(crate) fail_next_unlink: AtomicBool,
    #[cfg(test)]
    fail_append_and_rollback: AtomicBool,
}

impl Captures {
    pub(crate) fn new() -> Self {
        Self::with_capacity(MAX_BASH_CAPTURES)
    }

    pub(crate) fn with_capacity(slots: usize) -> Self {
        Self {
            directory: Mutex::new(None),
            slots: Arc::new(Semaphore::new(slots)),
            #[cfg(test)]
            allocation_hold: Mutex::new(None),
            #[cfg(test)]
            append_failure: Mutex::new(None),
        }
    }

    pub(crate) fn close(&self) -> io::Result<()> {
        let mut owned = self.directory.lock().expect("capture directory");
        if let Some(directory) = owned.as_ref() {
            if Arc::strong_count(directory) != 1 {
                return Err(io::Error::other("Bash capture files still have an owner"));
            }
            directory.root.verify()?;
            let mut published = directory.published.lock().expect("published Bash logs");
            while let Some((name, identity)) = published.first_key_value() {
                match directory.root.file(Path::new(name)) {
                    Ok(file) => {
                        if rustx_confined_fs::FileMetadata::of(&file)?.identity != *identity {
                            return Err(io::ErrorKind::PermissionDenied.into());
                        }
                        rustix::fs::unlinkat(
                            directory.root.descriptor(),
                            name.as_os_str(),
                            rustix::fs::AtFlags::empty(),
                        )?;
                    }
                    Err(error) if error.kind() == io::ErrorKind::NotFound => {}
                    Err(error) => return Err(error),
                }
                published.pop_first();
            }
            drop(published);
            std::fs::remove_dir(&directory.canonical)?;
            *owned = None;
        }
        Ok(())
    }

    pub(crate) fn path(&self) -> Option<std::path::PathBuf> {
        self.directory
            .lock()
            .unwrap()
            .as_ref()
            .map(|directory| directory.canonical.clone())
    }

    #[cfg(test)]
    pub(crate) fn available(&self) -> usize {
        self.slots.available_permits()
    }

    #[cfg(test)]
    pub(crate) fn hold_allocation(
        &self,
        operation: OperationId,
        entered: std::sync::mpsc::Sender<()>,
        resume: std::sync::mpsc::Receiver<()>,
    ) {
        *self.allocation_hold.lock().unwrap() = Some((operation, entered, resume));
    }

    #[cfg(test)]
    pub(crate) fn fail_append_and_rollback_for(&self, operation: OperationId) {
        *self.append_failure.lock().unwrap() = Some(operation);
    }

    pub(crate) fn with_retired<T>(
        &self,
        locator: &Locator,
        identity: &str,
        read: impl FnOnce(&PackageDirectory, &Path, std::fs::File) -> io::Result<T>,
    ) -> io::Result<T> {
        let directory = self
            .directory
            .lock()
            .expect("capture directory")
            .clone()
            .ok_or(io::ErrorKind::NotFound)?;
        directory.root.verify()?;
        if Path::new(locator.as_str()).parent() != Some(directory.canonical.as_path()) {
            return Err(io::ErrorKind::NotFound.into());
        }
        let path = Path::new(locator.file_name());
        let file = directory.root.file(path)?;
        if rustx_confined_fs::FileMetadata::of(&file)?.identity != identity {
            return Err(io::ErrorKind::InvalidData.into());
        }
        read(&directory.root, path, file)
    }

    #[cfg(test)]
    pub(crate) fn create(&self, operation: OperationId) -> io::Result<Arc<CaptureFile>> {
        use rustx_execution_protocol::{
            ClientInstanceId, Generation, SessionId, process::ServerIncarnation,
        };
        self.allocate_bash(
            &ProcessOperationKey {
                incarnation: ServerIncarnation::generate(),
                session: SessionId::new("session-1"),
                instance: ClientInstanceId::new("client-1"),
                generation: Generation::try_from(1u64).unwrap(),
                operation,
            },
            false,
        )
    }

    pub(crate) fn allocate_bash(
        &self,
        key: &ProcessOperationKey,
        raw_stdout: bool,
    ) -> io::Result<Arc<CaptureFile>> {
        self.allocate_file(OutputOwner::Bash(key), raw_stdout, LOG_SUFFIX)
    }

    pub(crate) fn allocate_save(
        &self,
        operation: OperationId,
        format: ContentFormat,
    ) -> io::Result<Arc<CaptureFile>> {
        self.allocate_file(OutputOwner::Save(operation), false, format.suffix())
    }

    fn allocate_file(
        &self,
        owner: OutputOwner<'_>,
        raw_stdout: bool,
        suffix: &str,
    ) -> io::Result<Arc<CaptureFile>> {
        #[cfg(test)]
        let operation = owner.operation();
        let slot = self.slots.clone().try_acquire_owned().map_err(|_| {
            io::Error::new(io::ErrorKind::WouldBlock, "capture file capacity exhausted")
        })?;
        #[cfg(test)]
        {
            let hold = {
                let mut armed = self.allocation_hold.lock().unwrap();
                if armed.as_ref().is_some_and(|(key, ..)| *key == operation) {
                    armed.take()
                } else {
                    None
                }
            };
            if let Some((_, entered, resume)) = hold {
                entered.send(()).unwrap();
                resume.recv().unwrap();
            }
        }
        let retained = self.directory.lock().expect("capture directory").clone();
        let directory = if let Some(retained) = retained {
            retained
        } else {
            let mut temporary = exclusive((0..NAME_ATTEMPTS).map(|_| directory_name()), |name| {
                tempfile::Builder::new()
                    .prefix(name)
                    .rand_bytes(0)
                    .permissions(std::fs::Permissions::from_mode(0o700))
                    .tempdir()
            })?;
            let canonical = temporary.path().canonicalize()?;
            let root = PackageDirectory::open(&canonical)?;
            let mut directory = self.directory.lock().expect("capture directory");
            if let Some(retained) = directory.as_ref() {
                retained.clone()
            } else {
                temporary.disable_cleanup(true);
                directory
                    .insert(Arc::new(Directory {
                        root,
                        canonical,
                        published: Mutex::default(),
                    }))
                    .clone()
            }
        };
        let parent = directory
            .canonical
            .file_name()
            .and_then(|name| name.to_str())
            .ok_or(io::ErrorKind::InvalidData)?;
        let file = exclusive(owner.stems(parent).map(Ok), |name| {
            tempfile::Builder::new()
                .prefix(name)
                .rand_bytes(0)
                .suffix(suffix)
                .tempfile_in(&directory.canonical)
        })?;
        if matches!(owner, OutputOwner::Bash(_)) && !raw_stdout {
            file.as_file()
                .set_permissions(std::fs::Permissions::from_mode(0o400))?;
        }
        let (file, mut path) = file.into_parts();
        let name = path.file_name().expect("capture filename").to_owned();
        path.disable_cleanup(true);
        Ok(Arc::new(CaptureFile {
            file,
            name,
            directory,
            _slot: slot,
            raw_stdout,
            removed: tokio::sync::Mutex::new(false),
            readable: AtomicBool::new(true),
            #[cfg(test)]
            fail_next_unlink: AtomicBool::new(false),
            #[cfg(test)]
            fail_append_and_rollback: AtomicBool::new({
                let mut armed = self.append_failure.lock().unwrap();
                if *armed == Some(operation) {
                    *armed = None;
                    true
                } else {
                    false
                }
            }),
        }))
    }
}

fn directory_name() -> io::Result<String> {
    let mut random = [0; RANDOM_HEX_DIGITS / 2];
    getrandom::fill(&mut random).map_err(io::Error::other)?;
    Ok(format!(
        "{DIRECTORY_PREFIX}{:016x}",
        u64::from_be_bytes(random)
    ))
}

fn exclusive<T>(
    names: impl Iterator<Item = io::Result<String>>,
    create: impl Fn(&str) -> io::Result<T>,
) -> io::Result<T> {
    for name in names {
        match create(&name?) {
            Err(error) if error.kind() == io::ErrorKind::AlreadyExists => {}
            created => return created,
        }
    }
    Err(io::Error::new(
        io::ErrorKind::AlreadyExists,
        "capture name collision budget exhausted",
    ))
}

impl CaptureFile {
    #[cfg(test)]
    pub(crate) fn name(&self) -> &std::ffi::OsStr {
        &self.name
    }

    pub(crate) fn save_locator(&self) -> Option<Locator> {
        Locator::parse(self.directory.canonical.join(&self.name).to_str()?)
    }

    pub(crate) fn append_at(&self, offset: u64, bytes: &[u8]) -> io::Result<()> {
        use std::os::unix::fs::FileExt as _;
        let removed = self.removed.blocking_lock();
        if *removed || !self.readable.load(Ordering::Acquire) {
            return Err(io::ErrorKind::NotFound.into());
        }
        if self.file.metadata()?.len() != offset {
            return Err(io::ErrorKind::InvalidData.into());
        }
        if let Err(error) = self.file.write_all_at(bytes, offset) {
            self.readable
                .store(self.file.set_len(offset).is_ok(), Ordering::Release);
            return Err(error);
        }
        Ok(())
    }

    pub(crate) fn sync_for_publication(&self, length: u64) -> io::Result<()> {
        self.read_verified(|_, _, file| {
            if file.metadata()?.len() != length {
                return Err(io::ErrorKind::InvalidData.into());
            }
            self.file.sync_all()
        })?
    }

    pub(crate) fn read_verified<T>(
        &self,
        read: impl FnOnce(&PackageDirectory, &Path, std::fs::File) -> T,
    ) -> io::Result<T> {
        use std::os::unix::fs::MetadataExt as _;
        self.read(|root, name| {
            let named_file = root.file(name)?;
            let named = named_file.metadata()?;
            let owned = self.file.metadata()?;
            if (named.dev(), named.ino()) != (owned.dev(), owned.ino()) {
                return Err(io::ErrorKind::InvalidData.into());
            }
            Ok(read(root, name, named_file))
        })
        .unwrap_or_else(|| Err(io::ErrorKind::NotFound.into()))
    }

    pub(crate) fn output_path(&self, sealed_length: Option<u64>) -> io::Result<PathBuf> {
        self.read_verified(|_, _, file| {
            let path = self.directory.canonical.join(&self.name);
            if self.raw_stdout || path.to_str().is_none() {
                return Err(io::ErrorKind::InvalidData.into());
            }
            if let Some(length) = sealed_length {
                if file.metadata()?.len() != length {
                    return Err(io::ErrorKind::InvalidData.into());
                }
                let identity = rustx_confined_fs::FileMetadata::of(&file)?.identity;
                self.directory
                    .published
                    .lock()
                    .expect("published Bash logs")
                    .insert(self.name.clone(), identity);
            }
            Ok(path)
        })?
    }

    pub(crate) fn proves_empty(&self) -> bool {
        use std::os::unix::fs::MetadataExt as _;

        self.read(|root, name| {
            let owned = self.file.metadata()?;
            let named = root.file(name)?.metadata()?;
            Ok::<_, io::Error>(
                named.len() == 0 && owned.dev() == named.dev() && owned.ino() == named.ino(),
            )
        })
        .is_some_and(|result| matches!(result, Ok(true)))
    }

    pub(crate) fn discard(&self) -> io::Result<()> {
        use rustix::fs::{AtFlags, fstat, statat, unlinkat};

        let mut removed = self.removed.blocking_lock();
        if *removed {
            return Ok(());
        }
        if self
            .directory
            .published
            .lock()
            .expect("published Bash logs")
            .contains_key(&self.name)
        {
            *removed = true;
            return Ok(());
        }
        let retained = fstat(&self.file)?;
        if retained.st_nlink == 0 {
            *removed = true;
            return Ok(());
        }
        let name = self.name.as_os_str();
        let root = &self.directory.root;
        root.verify()?;
        match statat(root.descriptor(), name, AtFlags::SYMLINK_NOFOLLOW) {
            Ok(named) => {
                if (named.st_dev, named.st_ino) != (retained.st_dev, retained.st_ino) {
                    return Err(io::ErrorKind::PermissionDenied.into());
                }
                #[cfg(test)]
                if self.fail_next_unlink.swap(false, Ordering::AcqRel) {
                    return Err(io::ErrorKind::PermissionDenied.into());
                }
                match unlinkat(root.descriptor(), name, AtFlags::empty()) {
                    Ok(()) | Err(rustix::io::Errno::NOENT) => {}
                    Err(error) => return Err(error.into()),
                }
            }
            Err(rustix::io::Errno::NOENT) => {}
            Err(error) => return Err(error.into()),
        }
        if fstat(&self.file)?.st_nlink != 0 {
            return Err(io::Error::other("Bash capture still has directory links"));
        }
        *removed = true;
        Ok(())
    }

    pub(crate) fn stdout_page(
        &self,
        length: u64,
        offset: u64,
        limit: usize,
    ) -> io::Result<Vec<u8>> {
        use std::os::unix::fs::FileExt as _;
        self.read_verified(|_, _, file| {
            if !self.raw_stdout || file.metadata()?.len() != length || offset >= length {
                return Err(io::ErrorKind::InvalidData.into());
            }
            let mut bytes =
                vec![0; limit.min(usize::try_from(length - offset).unwrap_or(usize::MAX))];
            file.read_exact_at(&mut bytes, offset)?;
            Ok(bytes)
        })?
    }

    pub(crate) fn tail(&self) -> io::Result<(String, bool)> {
        use std::os::unix::fs::FileExt as _;
        self.read(|root, name| {
            let file = root.file(name)?;
            let end = file.metadata()?.len();
            let start = end.saturating_sub(BASH_PREVIEW_BYTES as u64);
            let mut bytes = vec![0; usize::try_from(end - start).expect("bounded Bash tail")];
            file.read_exact_at(&mut bytes, start)?;
            let first = bytes
                .iter()
                .position(|byte| byte & 0xc0 != 0x80)
                .unwrap_or(bytes.len());
            let text = std::str::from_utf8(&bytes[first..]).map_err(io::Error::other)?;
            Ok((text.to_owned(), start > 0))
        })
        .ok_or_else(|| io::Error::other("Bash capture is unavailable"))?
    }

    pub(crate) fn read<T>(&self, read: impl FnOnce(&PackageDirectory, &Path) -> T) -> Option<T> {
        let removed = self.removed.blocking_lock();
        if *removed || !self.readable.load(Ordering::Acquire) {
            return None;
        }
        Some(read(&self.directory.root, Path::new(&self.name)))
    }
}

pub(crate) struct Capture {
    stdout: Stream,
    stderr: Stream,
    combined: TextPreviewCapture,
    file: Option<Arc<CaptureFile>>,
    writer: Option<tokio::fs::File>,
    stored: u64,
    raw_stdout: bool,
    hash: Sha256,
    failed: bool,
}

struct Stream {
    decoder: IncrementalUtf8Decoder,
    preview: TextPreviewCapture,
}

impl Stream {
    fn new() -> Self {
        Self {
            decoder: IncrementalUtf8Decoder::default(),
            preview: TextPreviewCapture::new(BASH_PREVIEW_BYTES),
        }
    }
}

impl Capture {
    pub(crate) fn new(file: Option<Arc<CaptureFile>>) -> Self {
        Self {
            stdout: Stream::new(),
            stderr: Stream::new(),
            combined: TextPreviewCapture::new(BASH_PREVIEW_BYTES),
            raw_stdout: file.as_ref().is_some_and(|file| file.raw_stdout),
            hash: Sha256::new(),
            file,
            writer: None,
            stored: 0,
            failed: false,
        }
    }

    pub(crate) async fn push(
        &mut self,
        stream: ProcessStream,
        bytes: Option<&[u8]>,
        allocate: impl FnOnce() -> tokio::task::JoinHandle<io::Result<Arc<CaptureFile>>>,
    ) {
        if self.raw_stdout
            && !self.failed
            && stream == ProcessStream::Stdout
            && let Some(bytes) = bytes
            && let Err(error) = self.append(&[], bytes).await
        {
            tracing::warn!(%error, "Bash stdout capture failed");
            self.failed = true;
        }
        let lane = match stream {
            ProcessStream::Stdout | ProcessStream::Pty => &mut self.stdout,
            ProcessStream::Stderr => &mut self.stderr,
        };
        let text = match bytes {
            Some(bytes) => lane.decoder.push(bytes),
            None => lane.decoder.finish().into(),
        };
        if text.is_empty() {
            return;
        }
        lane.preview.push(&text);
        let prefix = self.combined.push_with_spill(&text);
        if self.failed || self.raw_stdout {
            return;
        }
        self.store(prefix, &text, allocate).await;
    }

    async fn store(
        &mut self,
        prefix: Option<String>,
        text: &str,
        allocate: impl FnOnce() -> tokio::task::JoinHandle<io::Result<Arc<CaptureFile>>>,
    ) {
        let prefix = if self.file.is_none() {
            let Some(prefix) = prefix else {
                return;
            };
            self.file = allocate().await.ok().and_then(Result::ok);
            prefix
        } else {
            String::new()
        };
        if let Err(error) = self.append(prefix.as_bytes(), text.as_bytes()).await {
            tracing::warn!(%error, "Bash output capture failed");
            self.failed = true;
        }
    }

    async fn append(&mut self, prefix: &[u8], text: &[u8]) -> io::Result<()> {
        let file = self
            .file
            .as_ref()
            .ok_or_else(|| io::Error::other("missing capture file"))?;
        let size = (prefix.len() + text.len()) as u64;
        if self.raw_stdout && self.stored + size > MAX_BASH_CAPTURE_BYTES {
            return Err(io::Error::other("Bash capture byte limit reached"));
        }
        let removed = file.removed.lock().await;
        if *removed {
            return Err(io::ErrorKind::NotFound.into());
        }
        let writer = if let Some(writer) = self.writer.as_mut() {
            writer
        } else {
            self.writer
                .insert(tokio::fs::File::from_std(file.file.try_clone()?))
        };
        #[cfg(test)]
        let fail = file.fail_append_and_rollback.swap(false, Ordering::AcqRel);
        #[cfg(not(test))]
        let fail = false;
        let result = async {
            if fail {
                let first = prefix.first().unwrap_or(&text[0]);
                writer.write_all(std::slice::from_ref(first)).await?;
                writer.flush().await?;
                return Err(if file.raw_stdout {
                    io::ErrorKind::StorageFull.into()
                } else {
                    io::Error::other("injected Bash capture append failure")
                });
            }
            writer.write_all(prefix).await?;
            writer.write_all(text).await?;
            writer.flush().await
        }
        .await;
        if result.is_err() {
            let rolled_back = !fail && writer.set_len(self.stored).await.is_ok();
            file.readable.store(rolled_back, Ordering::Release);
        } else {
            self.hash.update(prefix);
            self.hash.update(text);
            self.stored += size;
        }
        result
    }

    pub(crate) async fn finish(
        mut self,
        streams_complete: bool,
        started: bool,
        signal: Option<i32>,
        allocate: impl FnOnce() -> tokio::task::JoinHandle<io::Result<Arc<CaptureFile>>>,
    ) -> (BashCaptureResult, bool) {
        if !self.raw_stdout
            && let Some(original) = self.combined.bound_json_string(COMBINED_JSON_BYTES)
            && self.file.is_none()
            && !self.failed
        {
            self.store(Some(original), "", allocate).await;
        }
        if (!self.raw_stdout || (!self.failed && streams_complete))
            && let Some(writer) = &self.writer
            && let Err(error) = writer.sync_all().await
        {
            tracing::warn!(%error, "Bash capture seal failed");
            self.failed = true;
        }
        let readable = self
            .file
            .as_ref()
            .is_some_and(|file| file.readable.load(Ordering::Acquire));
        let complete = !self.failed && streams_complete && (self.file.is_none() || readable);
        let total = self.combined.total();
        let (combined, combined_truncated) = self.combined.finish();
        let (stdout, stdout_truncated) = self.stdout.preview.finish();
        let (stderr, stderr_truncated) = self.stderr.preview.finish();
        let sha256 = self.hash.finalize().into();
        let text_seal = (readable && !self.raw_stdout).then_some(
            rustx_execution_protocol::process::BashTextSeal {
                length: self.stored.into(),
                sha256,
            },
        );
        let output = match (complete, readable, self.raw_stdout) {
            (true, true, true) => BashCaptureState::Stdout { sha256 },
            (true, true, false) => BashCaptureState::Complete,
            (true, false, _) => BashCaptureState::None,
            (false, true, _) => BashCaptureState::Partial,
            (false, false, _) => BashCaptureState::Unavailable,
        };
        (
            BashCaptureResult {
                stdout,
                stderr,
                combined,
                truncated: combined_truncated || stdout_truncated || stderr_truncated || !complete,
                total: complete.then(|| total.into()),
                output,
                text_seal,
                started,
                signal,
            },
            complete,
        )
    }
}

pub(super) fn reserved_log_target(
    request: &rustx_execution_protocol::ClientRequest,
    workspace: &Path,
) -> bool {
    use rustx_execution_protocol::ClientRequest;
    let path = match request {
        ClientRequest::ReadLines { relative_path, .. }
        | ClientRequest::ReadRange { relative_path, .. }
        | ClientRequest::ReadOfficePreviewRange { relative_path, .. }
        | ClientRequest::ReadDocument { relative_path, .. }
        | ClientRequest::PrepareWrite { relative_path, .. }
        | ClientRequest::BeginWrite { relative_path, .. }
        | ClientRequest::BeginEdit { relative_path, .. }
        | ClientRequest::PrepareEdit { relative_path, .. } => relative_path,
        ClientRequest::ReadDeliveryRange {
            source: rustx_execution_protocol::DeliverySource::File(path),
            ..
        } => path,
        ClientRequest::Search { relative_root, .. } => relative_root,
        _ => return false,
    };
    if path.extension().is_none_or(|ext| ext != "output") {
        return false;
    }
    private_log(
        &workspace.join(path),
        std::env::temp_dir().canonicalize().ok().as_deref(),
    )
}

pub(super) fn private_log(target: &Path, temporary: Option<&Path>) -> bool {
    rustx_execution_protocol::output_name::is_log_path(target)
        && temporary.is_none_or(|root| target.parent().and_then(Path::parent) == Some(root))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn escaped_command_output_spills_once_and_keeps_the_original() {
        for size in [BASH_PREVIEW_BYTES, BASH_PREVIEW_BYTES + 1] {
            let captures = Captures::new();
            let mut file = None;
            let mut allocate = || {
                assert!(file.is_none());
                let result = captures.create(OperationId::new());
                file = Some(result.as_ref().unwrap().clone());
                tokio::spawn(async move { result })
            };
            let mut capture = Capture::new(None);
            let data = vec![0; size];
            capture
                .push(ProcessStream::Stdout, Some(&data), &mut allocate)
                .await;
            let (result, complete) = capture.finish(true, true, None, allocate).await;
            assert!(complete && result.truncated);
            assert_eq!(result.output, BashCaptureState::Complete);
            assert!(serde_json::to_string(&result.combined).unwrap().len() <= COMBINED_JSON_BYTES);
            let omitted = size - result.combined.matches('\0').count();
            assert!(
                result
                    .combined
                    .contains(&format!("truncated {omitted} bytes"))
            );
            tokio::task::spawn_blocking(move || {
                let file = file.unwrap();
                assert_eq!(
                    std::fs::read(file.output_path(None).unwrap()).unwrap(),
                    data
                );
                file.discard().unwrap();
                drop(file);
                captures.close().unwrap();
            })
            .await
            .unwrap();
        }
    }

    #[tokio::test]
    async fn lazy_spill_drains_mixed_streams_from_the_exact_preview_boundary() {
        let captures = Captures::new();
        let mut capture = Capture::new(None);
        let mut allocations = 0;
        let mut allocate = || {
            allocations += 1;
            let file = captures.create(OperationId::new());
            tokio::spawn(async move { file })
        };
        let prefix = "p".repeat(BASH_PREVIEW_BYTES - 1);
        capture
            .push(
                ProcessStream::Stdout,
                Some(prefix.as_bytes()),
                &mut allocate,
            )
            .await;
        capture
            .push(ProcessStream::Stdout, Some(b"\xf0\x9f"), &mut allocate)
            .await;
        capture
            .push(ProcessStream::Stderr, Some(b"E"), &mut allocate)
            .await;
        assert!(capture.file.is_none());
        capture
            .push(ProcessStream::Stdout, Some(b"\x8c\x8a"), &mut allocate)
            .await;
        let file = capture.file.clone().expect("first overflow");
        capture
            .push(ProcessStream::Stderr, Some(b"\xffend\xe2"), &mut allocate)
            .await;
        capture
            .push(ProcessStream::Stderr, None, &mut allocate)
            .await;
        assert_eq!(allocations, 1);
        let (result, complete) = capture.finish(true, true, None, || unreachable!()).await;
        let expected = format!("{prefix}E🌊\u{fffd}end\u{fffd}");
        assert!(complete && result.truncated);
        assert!(result.combined.ends_with("E🌊\u{fffd}end\u{fffd}"));
        assert_eq!(result.stderr, "E\u{fffd}end\u{fffd}");
        assert_eq!(result.output, BashCaptureState::Complete);
        let seal = result.text_seal.unwrap();
        assert_eq!(seal.length.get(), expected.len() as u64);
        assert_eq!(
            seal.sha256,
            <[u8; 32]>::from(Sha256::digest(expected.as_bytes()))
        );
        tokio::task::spawn_blocking(move || {
            assert_eq!(
                std::fs::read(file.output_path(None).unwrap()).unwrap(),
                expected.as_bytes()
            );
            file.discard().unwrap();
            drop(file);
            captures.close().unwrap();
        })
        .await
        .unwrap();
    }

    #[test]
    fn thirty_two_active_bash_captures_block_the_next_allocation_until_discard() {
        let captures = Captures::new();
        let mut active = (0..32)
            .map(|_| captures.create(OperationId::new()).unwrap())
            .collect::<Vec<_>>();
        let next = OperationId::new();
        assert!(
            matches!(captures.create(next), Err(error) if error.kind() == io::ErrorKind::WouldBlock)
        );
        active.pop().unwrap().discard().unwrap();
        active.push(captures.create(next).unwrap());
        assert_eq!(captures.available(), 0);
        for file in active {
            file.discard().unwrap();
        }
        assert_eq!(captures.available(), MAX_BASH_CAPTURES);
        captures.close().unwrap();
    }

    #[test]
    fn capture_and_save_names_are_compact_random_and_private() {
        use rustx_execution_protocol::output_name::is_log_path;
        use std::os::unix::fs::PermissionsExt as _;

        let captures = Captures::new();
        let operation = OperationId::new();
        let first = captures.create(operation).unwrap();
        let second = captures.create(OperationId::new()).unwrap();
        let directory = captures.path().unwrap();
        let log = directory.join(first.name());
        assert!(is_log_path(&log), "{log:?}");
        let read = |relative_path| rustx_execution_protocol::ClientRequest::ReadLines {
            relative_path,
            offset: 1.into(),
            limit: None,
            expected_revision: None,
        };
        let temp = std::env::temp_dir().canonicalize().unwrap();
        let relative = log.strip_prefix(&temp).unwrap().to_owned();
        assert!(super::reserved_log_target(&read(log.clone()), &temp));
        assert!(super::reserved_log_target(&read(relative.clone()), &temp));
        assert!(!super::reserved_log_target(
            &read(relative),
            &temp.join("workspace")
        ));
        assert_ne!(first.name(), second.name());
        let operation_hex = format!("{:032x}", operation.as_u128());
        assert!(!log.to_str().unwrap().contains(&operation_hex));
        assert_eq!(
            std::fs::metadata(&directory).unwrap().permissions().mode() & 0o777,
            0o700
        );
        first.append_at(0, "héllo".as_bytes()).unwrap();
        assert_eq!(std::fs::read(&log).unwrap(), "héllo".as_bytes());

        let saves = Captures::with_capacity(1);
        let image = saves
            .allocate_save(OperationId::new(), ContentFormat::Png)
            .unwrap();
        let locator = image.save_locator().unwrap();
        assert!(locator.file_name().starts_with("r-"));
        assert_eq!(
            std::path::Path::new(locator.as_str()).extension().unwrap(),
            "png"
        );
        assert_ne!(saves.path(), captures.path());
        for file in [first, second, image] {
            file.discard().unwrap();
        }
        captures.close().unwrap();
        saves.close().unwrap();
    }

    #[test]
    fn name_collisions_retry_within_a_bound_and_never_reuse_an_existing_name() {
        let attempts = std::cell::RefCell::new(Vec::new());
        let owner = OutputOwner::Save(OperationId::new());
        let names = || owner.stems("rx-1234567890abcdef").map(Ok);
        let created = exclusive(names(), |name| {
            attempts.borrow_mut().push(name.to_owned());
            if attempts.borrow().len() < 3 {
                Err(io::ErrorKind::AlreadyExists.into())
            } else {
                Ok(name.to_owned())
            }
        })
        .unwrap();
        assert_eq!(attempts.borrow().last(), Some(&created));
        assert!(rustx_execution_protocol::output_name::is_random_name(
            &created, "r-"
        ));
        attempts.borrow_mut().clear();
        let exhausted = exclusive(names(), |name| -> io::Result<()> {
            attempts.borrow_mut().push(name.to_owned());
            Err(io::ErrorKind::AlreadyExists.into())
        })
        .unwrap_err();
        assert_eq!(exhausted.kind(), io::ErrorKind::AlreadyExists);
        assert_eq!(attempts.borrow().len(), NAME_ATTEMPTS);
        let other = exclusive(names(), |_| -> io::Result<()> {
            Err(io::ErrorKind::PermissionDenied.into())
        })
        .unwrap_err();
        assert_eq!(other.kind(), io::ErrorKind::PermissionDenied);
    }

    #[test]
    fn workflow_stdout_capture_limit_is_physical_and_overflow_cannot_seal() {
        let captures = Captures::new();
        let file = captures
            .allocate_file(OutputOwner::Save(OperationId::new()), true, LOG_SUFFIX)
            .unwrap();
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        let (result, complete) = runtime.block_on(async {
            let mut capture = Capture::new(Some(file.clone()));
            let page = vec![b'a'; rustx_execution_protocol::process::MAX_PROCESS_DATA_BYTES];
            for _ in 0..MAX_BASH_CAPTURE_BYTES / page.len() as u64 {
                capture
                    .push(ProcessStream::Stdout, Some(&page), || unreachable!())
                    .await;
            }
            assert_eq!(capture.stored, MAX_BASH_CAPTURE_BYTES);
            assert!(!capture.failed);
            capture
                .push(ProcessStream::Stdout, Some(b"x"), || unreachable!())
                .await;
            capture.finish(true, true, None, || unreachable!()).await
        });
        assert!(!complete);
        assert_eq!(result.output, BashCaptureState::Partial);
        assert!(result.total.is_none() && result.truncated);
        assert_eq!(file.file.metadata().unwrap().len(), MAX_BASH_CAPTURE_BYTES);
        file.discard().unwrap();
        drop(file);
        assert_eq!(captures.available(), MAX_BASH_CAPTURES);
        captures.close().unwrap();
    }

    #[test]
    fn delivery_rejects_a_replaced_capture_after_descriptor_verification() {
        use rustx_execution_protocol::{ClientReply, ReadError};
        let captures = Captures::new();
        let file = captures.create(OperationId::new()).unwrap();
        file.append_at(0, b"owned").unwrap();
        let path = captures.path().unwrap().join(file.name());
        let reply = file
            .read_verified(|root, name, verified| {
                std::fs::rename(&path, path.with_extension("old")).unwrap();
                std::fs::write(&path, b"other").unwrap();
                crate::capture_range(
                    root,
                    name,
                    verified,
                    0.into(),
                    rustx_execution_protocol::MAX_RAW_CHUNK_BYTES,
                    None,
                )
            })
            .unwrap();
        assert!(
            matches!(
                reply,
                ClientReply::Error {
                    kind: ReadError::Conflict
                }
            ),
            "{reply:?}"
        );
        std::fs::remove_file(&path).unwrap();
        std::fs::rename(path.with_extension("old"), &path).unwrap();
        file.discard().unwrap();
        drop(file);
        captures.close().unwrap();
    }
}
