//! Host/Client User Skill filesystem identity.
//!
//! Device and inode values alone are not globally unique across machines.
//! Local Unix bindings share a kernel; remote bindings require a fresh
//! challenge before identities on its filesystem can establish sharing.

use std::collections::BTreeMap;
use std::fs::File;
use std::io::{self, Read, Write};
use std::os::unix::ffi::OsStrExt;
use std::os::unix::fs::{MetadataExt, OpenOptionsExt};
use std::path::{Path, PathBuf};
use std::time::Instant;

use base64::Engine as _;
use rustix::fs::{AtFlags, FlockOperation, Mode, OFlags};
use rustx_confined_fs::{FileMetadata, NestedMounts, PackageDirectory};
use rustx_execution_protocol::DecimalU64;
use rustx_execution_protocol::save::Sha256Hex;
use rustx_execution_protocol::skills::{
    BatchEntry, CACHE_DIRECTORY, CACHE_LOCK, COLLECTION_PROOF_DIRECTORY, COLLECTION_PROOF_MARKER,
    COLLECTION_PROOF_MARKER_CONTENT, COLLECTION_PROOF_PUBLICATION, EntryIdentity, MAX_BATCH_BYTES,
    MAX_BATCH_ENTRIES, MAX_BATCH_PATH_BYTES, MAX_DIGEST_BYTES, MAX_PACKAGE_DEPTH,
    MAX_PACKAGE_ENTRIES, MAX_PACKAGE_PATH_BYTES, MAX_SKILL_BYTES, MAX_SKILL_CHUNK_BYTES,
    MAX_SYNC_BYTES, PackageCollection, PackageIdentity, Probe, Reply, Request, valid_entry_batch,
    valid_identity_packages, valid_package_path, valid_standalone_names,
};
use rustx_execution_server::LocalConnection;
use sha2::{Digest, Sha256};

use super::{LocalExecutionEndpoint, UserSkillLease};
use crate::skills::package::{SkillColdCopyLimit, SkillMarkerChanged};

struct ProbeFile<'a> {
    root: &'a PackageDirectory,
    name: String,
}

#[derive(Clone, PartialEq, Eq)]
struct SharedRoot {
    device: DecimalU64,
    local_kernel: bool,
}

#[derive(Clone, PartialEq, Eq)]
enum CandidateIdentity {
    Package(PathBuf, PackageIdentity),
    Standalone(String, EntryIdentity),
}

struct CapturedMarker {
    path: PathBuf,
    revision: FileMetadata,
}

impl CapturedMarker {
    fn verify(&self, source: &PackageDirectory, name: &std::ffi::OsStr) -> io::Result<()> {
        let actual = source
            .entry_metadata(Path::new(name))
            .map_err(SkillMarkerChanged::if_missing)?;
        if !actual.is_file {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "User Skill marker must be a regular file",
            ));
        }
        if actual != self.revision {
            return Err(SkillMarkerChanged::io_error());
        }
        Ok(())
    }
}

#[derive(Clone)]
pub(crate) struct UserSkillSync {
    pub(crate) collection: PathBuf,
    pub(crate) paths: BTreeMap<PathBuf, PathBuf>,
    pub(crate) capture: crate::skills::package::UserSkillCapture,
    pub(crate) lease: Option<std::sync::Arc<UserSkillLease>>,
}

#[derive(Default)]
pub(super) struct SyncFlights {
    active: std::sync::Arc<std::sync::Mutex<BTreeMap<PathBuf, std::sync::Arc<SyncFlight>>>>,
}

struct SyncFlight {
    deadline: Instant,
    signal: crate::runtime::CancellationSignal,
    state: std::sync::Mutex<FlightState>,
    ready: std::sync::Condvar,
    #[cfg(test)]
    waiters: std::sync::atomic::AtomicUsize,
}

#[derive(Clone)]
struct FlightPair {
    endpoint: std::sync::Weak<LocalExecutionEndpoint>,
    connection: rustx_execution_protocol::ConnectionId,
}

impl FlightPair {
    fn disconnect(&self) {
        if let Some(endpoint) = self.endpoint.upgrade()
            && let super::EndpointAuthority::Reserved(reserved) = &endpoint.authority
        {
            // Exact identity arbitration and seized shutdown handles never
            // take the endpoint data mutex or touch a replacement pair.
            reserved.binding.disconnect(&self.connection);
        }
    }
}

struct FlightState {
    result: Option<Result<UserSkillSync, FlightError>>,
    sync_unresolved: bool,
    pair: Option<FlightPair>,
    transfer_remaining: u64,
    #[cfg(test)]
    after_transfer: Option<(u64, Box<dyn FnOnce() + Send>)>,
    #[cfg(test)]
    on_chunk: Option<super::SkillChunkHook>,
    #[cfg(test)]
    on_transfer_ack: Option<super::SkillTransferAckHook>,
}

impl SyncFlight {
    fn new(signal: crate::runtime::CancellationSignal, deadline: Instant) -> Self {
        Self {
            deadline,
            signal,
            state: std::sync::Mutex::new(FlightState {
                result: None,
                sync_unresolved: false,
                pair: None,
                transfer_remaining: MAX_SYNC_BYTES,
                #[cfg(test)]
                after_transfer: None,
                #[cfg(test)]
                on_chunk: None,
                #[cfg(test)]
                on_transfer_ack: None,
            }),
            ready: std::sync::Condvar::new(),
            #[cfg(test)]
            waiters: std::sync::atomic::AtomicUsize::new(0),
        }
    }
}

impl SyncFlight {
    fn begin_mutation(&self) -> io::Result<()> {
        let mut state = self.state.lock().expect("User Skill flight state");
        if let Some(outcome) = &state.result {
            return Err(match outcome {
                Err(error) => error.clone().into_error(),
                Ok(_) => io::Error::new(
                    io::ErrorKind::InvalidInput,
                    "User Skill synchronization already finished",
                ),
            });
        }
        check_sync_budget(&self.signal, self.deadline)?;
        state.sync_unresolved = true;
        Ok(())
    }

    fn capture_pair(
        &self,
        endpoint: &std::sync::Arc<LocalExecutionEndpoint>,
        connection: &LocalConnection,
    ) -> io::Result<()> {
        let mut state = self.state.lock().expect("User Skill flight state");
        if let Some(outcome) = &state.result {
            return Err(match outcome {
                Err(error) => error.clone().into_error(),
                Ok(_) => io::ErrorKind::InvalidInput.into(),
            });
        }
        check_sync_budget(&self.signal, self.deadline)?;
        state.pair = Some(FlightPair {
            endpoint: std::sync::Arc::downgrade(endpoint.machine_pair_owner()),
            connection: connection.connection_id().clone(),
        });
        Ok(())
    }

    fn disconnect_unresolved(&self) {
        let pair = {
            let state = self.state.lock().expect("User Skill flight state");
            state.sync_unresolved.then(|| state.pair.clone()).flatten()
        };
        if let Some(pair) = pair {
            pair.disconnect();
        }
    }

    fn begin_sync_exchange(
        &self,
        dispatch: impl FnOnce() -> io::Result<Reply>,
    ) -> io::Result<Reply> {
        self.begin_mutation()?;
        let outcome = dispatch();
        match &outcome {
            Ok(Reply::Busy) => self.resolve_sync(),
            Err(error)
                if !error.get_ref().is_some_and(
                    <dyn std::error::Error + Send + Sync>::is::<
                        rustx_execution_server::WriteOutcomeUnknown,
                    >,
                ) =>
            {
                self.resolve_sync();
            }
            // SyncStarted owns an admitted sync until EndSync is proved.
            // An unanswered exchange cannot establish no admission.
            _ => {}
        }
        outcome
    }

    fn resolve_sync(&self) {
        self.state
            .lock()
            .expect("User Skill flight state")
            .sync_unresolved = false;
    }

    // Reserve enough room to finish any legal package. Only a package
    // boundary may roll a batch. The flight, deadline and leases stay live.
    fn reserve_package(&self, total: &mut u64) {
        let mut state = self.state.lock().expect("User Skill flight state");
        if MAX_SYNC_BYTES - *total < MAX_SKILL_BYTES || state.transfer_remaining < MAX_SKILL_BYTES {
            *total = 0;
            state.transfer_remaining = MAX_SYNC_BYTES;
        }
    }

    fn transfer_remaining(&self) -> u64 {
        self.state
            .lock()
            .expect("User Skill flight state")
            .transfer_remaining
    }

    #[cfg(test)]
    fn transfer_acknowledged(&self, request: &Request) {
        let hook = self
            .state
            .lock()
            .expect("User Skill flight state")
            .on_transfer_ack
            .clone();
        if let Some(hook) = hook {
            hook.lock().unwrap()(request);
        }
    }

    fn transferred(&self, bytes: u64) {
        let mut state = self.state.lock().expect("User Skill flight state");
        state.transfer_remaining -= bytes;
        #[cfg(test)]
        let hook = state.on_chunk.clone();
        drop(state);
        #[cfg(test)]
        if let Some(hook) = hook {
            hook.lock().unwrap()(bytes);
        }
        self.ready.notify_all();
    }
}

fn wire_deadline() -> Instant {
    Instant::now() + std::time::Duration::from_secs(30)
}

#[derive(Clone)]
struct FlightError {
    kind: io::ErrorKind,
    message: String,
    outcome_unknown: bool,
    cancelled: bool,
    cold_copy_limit: Option<SkillColdCopyLimit>,
}

impl FlightError {
    fn from_error(error: &io::Error, signal: &crate::runtime::CancellationSignal) -> Self {
        Self {
            kind: error.kind(),
            cold_copy_limit: SkillColdCopyLimit::in_error(error).cloned(),
            cancelled: signal.is_cancelled() && error.kind() == io::ErrorKind::Interrupted,
            message: error.to_string(),
            outcome_unknown: error.get_ref().is_some_and(
                <dyn std::error::Error + Send + Sync>::is::<
                    rustx_execution_server::WriteOutcomeUnknown,
                >,
            ),
        }
    }

    fn into_error(self) -> io::Error {
        if self.outcome_unknown {
            io::Error::other(rustx_execution_server::WriteOutcomeUnknown)
        } else if let Some(limit) = self.cold_copy_limit {
            io::Error::new(self.kind, limit)
        } else {
            io::Error::new(self.kind, self.message)
        }
    }
}

impl SyncFlights {
    fn start(
        &self,
        key: &Path,
        flight: &std::sync::Arc<SyncFlight>,
        work: impl FnOnce(&SyncFlight) -> io::Result<UserSkillSync> + Send + 'static,
    ) {
        let registry = self.active.clone();
        let owned_key = key.to_owned();
        let owned_flight = flight.clone();
        let runtime = tokio::runtime::Handle::try_current().ok();
        let spawned = std::thread::Builder::new()
            .name("user-skill-sync".into())
            .spawn(move || {
                let _runtime = runtime.as_ref().map(tokio::runtime::Handle::enter);
                let outcome =
                    std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| work(&owned_flight)))
                        .unwrap_or_else(|_| {
                            Err(io::Error::other(
                                rustx_execution_server::WriteOutcomeUnknown,
                            ))
                        });
                let active = registry.lock().expect("User Skill flight registry");
                let mut state = owned_flight.state.lock().expect("User Skill flight state");
                if state.result.is_none() {
                    state.result = Some(if state.sync_unresolved {
                        Err(flight_timeout(true))
                    } else if Instant::now() >= owned_flight.deadline {
                        Err(flight_timeout(false))
                    } else {
                        outcome
                            .map_err(|error| FlightError::from_error(&error, &owned_flight.signal))
                    });
                }
                let pair = state.sync_unresolved.then(|| state.pair.clone()).flatten();
                drop(state);
                drop(active);
                if let Some(pair) = pair {
                    pair.disconnect();
                }
                registry
                    .lock()
                    .expect("User Skill flight registry")
                    .remove(&owned_key);
                owned_flight.ready.notify_all();
            });
        if let Err(error) = spawned {
            self.active
                .lock()
                .expect("User Skill flight registry")
                .remove(key);
            flight.state.lock().expect("User Skill flight state").result =
                Some(Err(FlightError::from_error(&error, &flight.signal)));
            flight.ready.notify_all();
        }
    }

    fn run(
        &self,
        key: &Path,
        signal: &crate::runtime::CancellationSignal,
        deadline: Instant,
        work: impl FnOnce(&SyncFlight) -> io::Result<UserSkillSync> + Send + 'static,
    ) -> io::Result<UserSkillSync> {
        let mut work = Some(work);
        loop {
            check_sync_budget(signal, deadline)?;
            let (flight, leader) = {
                let mut active = self.active.lock().expect("User Skill flight registry");
                if let Some(flight) = active.get(key) {
                    (flight.clone(), false)
                } else {
                    let flight = std::sync::Arc::new(SyncFlight::new(signal.child(), deadline));
                    active.insert(key.to_owned(), flight.clone());
                    (flight, true)
                }
            };
            if leader {
                self.start(key, &flight, work.take().expect("User Skill flight work"));
            } else {
                #[cfg(test)]
                flight
                    .waiters
                    .fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            }
            let cutoff = deadline.min(flight.deadline);
            let mut state = flight.state.lock().expect("User Skill flight state");
            loop {
                if signal.is_cancelled() {
                    let error = if state.sync_unresolved
                        && state.result.as_ref().is_none_or(
                            |outcome| matches!(outcome, Err(error) if error.outcome_unknown),
                        ) {
                        io::Error::other(rustx_execution_server::WriteOutcomeUnknown)
                    } else {
                        io::Error::new(
                            io::ErrorKind::Interrupted,
                            "User Skill synchronization cancelled",
                        )
                    };
                    let pair = (state.sync_unresolved && flight.signal.is_cancelled())
                        .then(|| state.pair.clone())
                        .flatten();
                    drop(state);
                    if let Some(pair) = pair {
                        pair.disconnect();
                    }
                    return Err(error);
                }
                if Instant::now() >= cutoff {
                    let error = flight_timeout(state.sync_unresolved);
                    let owned_cutoff = cutoff == flight.deadline;
                    let pair = (owned_cutoff && state.sync_unresolved)
                        .then(|| state.pair.clone())
                        .flatten();
                    if owned_cutoff {
                        // Preserve the physical owner, but unblock Client lane
                        // reset even when Host I/O still holds the data mutex.
                        state.result.get_or_insert_with(|| Err(error.clone()));
                    }
                    drop(state);
                    if owned_cutoff {
                        flight.signal.cancel();
                    }
                    if let Some(pair) = pair {
                        pair.disconnect();
                    }
                    flight.ready.notify_all();
                    return Err(error.into_error());
                }
                if let Some(outcome) = &state.result {
                    if matches!(outcome, Err(error) if error.cancelled && !error.outcome_unknown) {
                        break;
                    }
                    return outcome.clone().map_err(FlightError::into_error);
                }
                state = flight
                    .ready
                    .wait_timeout(
                        state,
                        cutoff
                            .saturating_duration_since(Instant::now())
                            .min(std::time::Duration::from_millis(25)),
                    )
                    .expect("User Skill flight wait")
                    .0;
            }
        }
    }
}

fn flight_timeout(sync_unresolved: bool) -> FlightError {
    let error = if sync_unresolved {
        io::Error::other(rustx_execution_server::WriteOutcomeUnknown)
    } else {
        io::Error::new(
            io::ErrorKind::TimedOut,
            "User Skill eager synchronization exceeded its absolute bind deadline",
        )
    };
    FlightError::from_error(&error, &crate::runtime::CancellationSignal::new())
}

fn check_sync_budget(
    signal: &crate::runtime::CancellationSignal,
    deadline: Instant,
) -> io::Result<()> {
    crate::package_io::check_cancelled(signal)?;
    if Instant::now() >= deadline {
        return Err(io::Error::new(
            io::ErrorKind::TimedOut,
            "User Skill eager synchronization exceeded its absolute bind deadline",
        ));
    }
    Ok(())
}

fn with_marker_refresh<T>(
    signal: &crate::runtime::CancellationSignal,
    deadline: Instant,
    mut capture: impl FnMut() -> io::Result<T>,
) -> io::Result<T> {
    let mut refreshes = 0;
    loop {
        crate::package_io::check_cancelled(signal)?;
        if Instant::now() >= deadline {
            return Err(io::ErrorKind::TimedOut.into());
        }
        match capture() {
            Err(error) if SkillMarkerChanged::matches(&error) && refreshes < 3 => refreshes += 1,
            result => return result,
        }
    }
}

impl Drop for ProbeFile<'_> {
    fn drop(&mut self) {
        // Remove only the fresh probe itself, relative to the retained Host
        // root. Client cleanup never owns the standing User root.
        let _ = rustix::fs::unlinkat(self.root.descriptor(), self.name.as_str(), AtFlags::empty());
    }
}

fn new_probe(root: &PackageDirectory) -> io::Result<Option<(ProbeFile<'_>, Probe)>> {
    let mut random = [0u8; 32];
    getrandom::fill(&mut random).map_err(io::Error::other)?;
    let name = format!(".rustx-skill-probe-{}", uuid::Uuid::new_v4().simple());
    let descriptor = match rustix::fs::openat(
        root.descriptor(),
        name.as_str(),
        OFlags::CREATE | OFlags::EXCL | OFlags::WRONLY | OFlags::NOFOLLOW | OFlags::CLOEXEC,
        Mode::from_raw_mode(0o600),
    ) {
        Ok(descriptor) => descriptor,
        Err(rustix::io::Errno::ACCESS | rustix::io::Errno::ROFS | rustix::io::Errno::PERM) => {
            return Ok(None);
        }
        Err(error) => return Err(error.into()),
    };
    let cleanup = ProbeFile { root, name };
    let mut file = File::from(descriptor);
    file.write_all(&random)?;
    let metadata = file.metadata()?;
    root.verify()?;
    Ok(Some((
        cleanup,
        Probe {
            device: DecimalU64::new(metadata.dev()),
            inode: DecimalU64::new(metadata.ino()),
            digest: Sha256Hex::from_digest(Sha256::digest(random).into()),
        },
    )))
}

fn directory_identity(directory: &PackageDirectory) -> io::Result<EntryIdentity> {
    directory.verify()?;
    let metadata = File::from(directory.descriptor().try_clone()?).metadata()?;
    Ok(EntryIdentity {
        device: DecimalU64::new(metadata.dev()),
        inode: DecimalU64::new(metadata.ino()),
    })
}

const COLLECTION_PROOF_LOCK: &str = ".rustx-sync-proof-lock";
const COLLECTION_PROOF_INTENT: &str = ".rustx-sync-proof-intent";

fn private_proof_entry(metadata: &std::fs::Metadata) -> bool {
    let group_or_other_has_access = metadata.mode() & 0o077 != 0;
    metadata.uid() == nix::unistd::geteuid().as_raw() && !group_or_other_has_access
}

fn proof_unavailable(error: &io::Error) -> bool {
    matches!(
        error.kind(),
        io::ErrorKind::NotFound | io::ErrorKind::NotADirectory | io::ErrorKind::PermissionDenied
    ) || error.raw_os_error() == Some(libc::ELOOP)
}

fn proof_file(directory: &PackageDirectory, path: &Path) -> io::Result<File> {
    if !directory.entry_metadata(path)?.is_file {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "collection proof entry must be a regular file",
        ));
    }
    directory.file(path)
}

fn verify_collection_proof(directory: PackageDirectory) -> io::Result<Option<PackageDirectory>> {
    if !private_proof_entry(&File::from(directory.descriptor().try_clone()?).metadata()?) {
        return Ok(None);
    }
    let marker = match proof_file(&directory, Path::new(COLLECTION_PROOF_MARKER)) {
        Ok(marker) => marker,
        Err(error) if proof_unavailable(&error) => return Ok(None),
        Err(error) => return Err(error),
    };
    if !private_proof_entry(&marker.metadata()?) {
        return Ok(None);
    }
    let mut content = Vec::new();
    marker.take(128).read_to_end(&mut content)?;
    directory.verify()?;
    Ok((content == COLLECTION_PROOF_MARKER_CONTENT).then_some(directory))
}

fn collection_proof_published(collection: &PackageDirectory) -> io::Result<bool> {
    match rustix::fs::statat(
        collection.descriptor(),
        COLLECTION_PROOF_PUBLICATION,
        AtFlags::SYMLINK_NOFOLLOW,
    ) {
        Ok(_) => Ok(true),
        Err(rustix::io::Errno::NOENT) => Ok(false),
        Err(error) => Err(error.into()),
    }
}

fn open_published_collection_proof(
    collection: &PackageDirectory,
) -> io::Result<Option<PackageDirectory>> {
    let path = Path::new(COLLECTION_PROOF_PUBLICATION);
    let published = match collection.entry_metadata(path) {
        Ok(metadata) if metadata.is_file => metadata,
        Ok(_) => return Ok(None),
        Err(error) if proof_unavailable(&error) => return Ok(None),
        Err(error) => return Err(error),
    };
    let publication = match proof_file(collection, path) {
        Ok(file) => file,
        Err(error) if proof_unavailable(&error) => return Ok(None),
        Err(error) => return Err(error),
    };
    let metadata = publication.metadata()?;
    if !private_proof_entry(&metadata)
        || metadata.len() != 0
        || FileMetadata::of(&publication)? != published
    {
        return Ok(None);
    }
    let directory = match collection.child(std::ffi::OsStr::new(COLLECTION_PROOF_DIRECTORY)) {
        Ok(directory) => directory,
        Err(error) if proof_unavailable(&error) => return Ok(None),
        Err(error) => return Err(error),
    };
    let proof = verify_collection_proof(directory)?;
    if collection.entry_metadata(path).ok() != Some(published) {
        return Ok(None);
    }
    Ok(proof)
}

// An empty, exclusively created intent precedes staging. Recovery owns only
// that reserved directory and its single private marker, even if the marker
// write was interrupted. It does not accept unexpected contents or links.
fn recover_collection_proof_stage(collection: &PackageDirectory) -> io::Result<bool> {
    let intent = match proof_file(collection, Path::new(COLLECTION_PROOF_INTENT)) {
        Ok(intent) => intent,
        Err(error) if error.kind() == io::ErrorKind::NotFound => {
            return match rustix::fs::statat(
                collection.descriptor(),
                COLLECTION_PROOF_DIRECTORY,
                AtFlags::SYMLINK_NOFOLLOW,
            ) {
                Ok(_) => Ok(false),
                Err(rustix::io::Errno::NOENT) => Ok(true),
                Err(error) => Err(error.into()),
            };
        }
        Err(error) if proof_unavailable(&error) => return Ok(false),
        Err(error) => return Err(error),
    };
    let metadata = intent.metadata()?;
    if !private_proof_entry(&metadata) || metadata.len() != 0 {
        return Ok(false);
    }
    match collection.child(std::ffi::OsStr::new(COLLECTION_PROOF_DIRECTORY)) {
        Ok(stage) => {
            if !private_proof_entry(&File::from(stage.descriptor().try_clone()?).metadata()?) {
                return Ok(false);
            }
            let children = match stage.names(1) {
                Ok(children) => children,
                Err(error) if error.kind() == io::ErrorKind::FileTooLarge => return Ok(false),
                Err(error) => return Err(error),
            };
            if let Some(child) = children.first() {
                if child != Path::new(COLLECTION_PROOF_MARKER) {
                    return Ok(false);
                }
                let marker = match proof_file(&stage, child) {
                    Ok(marker) => marker,
                    Err(error) if proof_unavailable(&error) => return Ok(false),
                    Err(error) => return Err(error),
                };
                if !private_proof_entry(&marker.metadata()?) {
                    return Ok(false);
                }
                stage.verify()?;
                rustix::fs::unlinkat(stage.descriptor(), child, AtFlags::empty())?;
            }
            stage.verify()?;
            rustix::fs::unlinkat(
                collection.descriptor(),
                COLLECTION_PROOF_DIRECTORY,
                AtFlags::REMOVEDIR,
            )?;
        }
        Err(error) if error.kind() == io::ErrorKind::NotFound => {}
        Err(error) if proof_unavailable(&error) => return Ok(false),
        Err(error) => return Err(error),
    }
    collection.verify()?;
    rustix::fs::unlinkat(
        collection.descriptor(),
        COLLECTION_PROOF_INTENT,
        AtFlags::empty(),
    )?;
    Ok(true)
}

fn lock_collection_proof(
    collection: &PackageDirectory,
    signal: &crate::runtime::CancellationSignal,
    deadline: Instant,
) -> io::Result<Option<File>> {
    collection.verify()?;
    match collection.entry_metadata(Path::new(COLLECTION_PROOF_LOCK)) {
        Ok(metadata) if !metadata.is_file => return Ok(None),
        Ok(_) => {}
        Err(error) if error.kind() == io::ErrorKind::NotFound => {}
        Err(error) => return Err(error),
    }
    let lock = match rustix::fs::openat(
        collection.descriptor(),
        COLLECTION_PROOF_LOCK,
        OFlags::CREATE | OFlags::RDWR | OFlags::NOFOLLOW | OFlags::NONBLOCK | OFlags::CLOEXEC,
        Mode::from_raw_mode(0o600),
    ) {
        Ok(lock) => File::from(lock),
        Err(rustix::io::Errno::ACCESS | rustix::io::Errno::ROFS | rustix::io::Errno::LOOP) => {
            return Ok(None);
        }
        Err(error) => return Err(error.into()),
    };
    let metadata = lock.metadata()?;
    if !metadata.is_file() || !private_proof_entry(&metadata) || metadata.len() != 0 {
        return Ok(None);
    }
    loop {
        crate::package_io::check_cancelled(signal)?;
        let remaining = deadline.saturating_duration_since(Instant::now());
        if remaining.is_zero() {
            return Err(io::ErrorKind::TimedOut.into());
        }
        match rustix::fs::flock(&lock, FlockOperation::NonBlockingLockExclusive) {
            Ok(()) => break,
            Err(rustix::io::Errno::AGAIN) => {
                std::thread::sleep(remaining.min(std::time::Duration::from_millis(10)));
            }
            Err(error) => return Err(error.into()),
        }
    }
    if collection.entry_metadata(Path::new(COLLECTION_PROOF_LOCK))? != FileMetadata::of(&lock)? {
        return Ok(None);
    }
    Ok(Some(lock))
}

/// Stage the marked probe directory out of sight of the Client. An exclusive
/// create of the empty publication file makes it usable without rename flags.
fn collection_proof_directory(
    collection: &PackageDirectory,
    signal: &crate::runtime::CancellationSignal,
    deadline: Instant,
) -> io::Result<Option<PackageDirectory>> {
    // This proof only skips a copy. Filesystem obstructions must leave the
    // normal synchronization and its ownership checks available.
    match initialize_collection_proof(collection, signal, deadline) {
        Ok(proof) => Ok(proof),
        Err(error)
            if matches!(
                error.kind(),
                io::ErrorKind::Interrupted | io::ErrorKind::TimedOut
            ) =>
        {
            Err(error)
        }
        Err(_) => Ok(None),
    }
}

fn initialize_collection_proof(
    collection: &PackageDirectory,
    signal: &crate::runtime::CancellationSignal,
    deadline: Instant,
) -> io::Result<Option<PackageDirectory>> {
    collection.verify()?;
    if collection_proof_published(collection)? {
        return open_published_collection_proof(collection);
    }
    let Some(_lock) = lock_collection_proof(collection, signal, deadline)? else {
        return Ok(None);
    };
    if collection_proof_published(collection)? {
        return open_published_collection_proof(collection);
    }
    collection.verify()?;
    if !recover_collection_proof_stage(collection)? {
        return Ok(None);
    }
    let exclusive =
        OFlags::CREATE | OFlags::EXCL | OFlags::WRONLY | OFlags::NOFOLLOW | OFlags::CLOEXEC;
    match rustix::fs::openat(
        collection.descriptor(),
        COLLECTION_PROOF_INTENT,
        exclusive,
        Mode::from_raw_mode(0o600),
    ) {
        Ok(_) => {}
        Err(rustix::io::Errno::EXIST | rustix::io::Errno::ACCESS | rustix::io::Errno::ROFS) => {
            return Ok(None);
        }
        Err(error) => return Err(error.into()),
    }
    if let Err(error) = rustix::fs::mkdirat(
        collection.descriptor(),
        COLLECTION_PROOF_DIRECTORY,
        Mode::from_raw_mode(0o700),
    ) {
        rustix::fs::unlinkat(
            collection.descriptor(),
            COLLECTION_PROOF_INTENT,
            AtFlags::empty(),
        )?;
        if matches!(
            error,
            rustix::io::Errno::EXIST | rustix::io::Errno::ACCESS | rustix::io::Errno::ROFS
        ) {
            return Ok(None);
        }
        return Err(error.into());
    }
    let stage = collection.child(std::ffi::OsStr::new(COLLECTION_PROOF_DIRECTORY))?;
    File::from(rustix::fs::openat(
        stage.descriptor(),
        COLLECTION_PROOF_MARKER,
        exclusive,
        Mode::from_raw_mode(0o600),
    )?)
    .write_all(COLLECTION_PROOF_MARKER_CONTENT)?;
    stage.verify()?;
    collection.verify()?;
    match rustix::fs::openat(
        collection.descriptor(),
        COLLECTION_PROOF_PUBLICATION,
        exclusive,
        Mode::from_raw_mode(0o600),
    ) {
        Ok(_) => {
            // The complete proof is already visible. An interrupted intent
            // cleanup cannot invalidate it.
            let _ = rustix::fs::unlinkat(
                collection.descriptor(),
                COLLECTION_PROOF_INTENT,
                AtFlags::empty(),
            );
        }
        Err(rustix::io::Errno::EXIST) => {
            return open_published_collection_proof(collection);
        }
        Err(rustix::io::Errno::ACCESS | rustix::io::Errno::ROFS) => return Ok(None),
        Err(error) => return Err(error.into()),
    }
    open_published_collection_proof(collection)
}

fn regular_file_identity(
    directory: &PackageDirectory,
    path: &Path,
) -> io::Result<Option<EntryIdentity>> {
    let named = match directory.entry_metadata(path) {
        Ok(metadata) if metadata.is_file => metadata,
        _ => return Ok(None),
    };
    let Ok(file) = directory.file(path) else {
        return Ok(None);
    };
    if rustx_confined_fs::FileMetadata::of(&file)? != named
        || directory.entry_metadata(path).ok() != Some(named)
    {
        return Ok(None);
    }
    let metadata = file.metadata()?;
    directory.verify()?;
    Ok(Some(EntryIdentity {
        device: DecimalU64::new(metadata.dev()),
        inode: DecimalU64::new(metadata.ino()),
    }))
}

fn host_candidate_identities(
    collection: &PackageDirectory,
    root: &Path,
    files: &[CapturedMarker],
    signal: &crate::runtime::CancellationSignal,
    deadline: Instant,
) -> io::Result<Vec<Option<CandidateIdentity>>> {
    let mut identities = Vec::with_capacity(files.len());
    let mounts = NestedMounts::inspect(root);
    for marker in files {
        crate::package_io::check_cancelled(signal)?;
        if Instant::now() >= deadline {
            return Err(io::ErrorKind::TimedOut.into());
        }
        let relative = marker
            .path
            .strip_prefix(root)
            .map_err(|_| io::ErrorKind::InvalidData)?;
        let identity = if relative.file_name().is_some_and(|name| name == "SKILL.md") {
            let package = relative.parent().unwrap_or(Path::new("")).to_owned();
            if !valid_identity_packages(std::slice::from_ref(&package))
                || !mounts
                    .as_ref()
                    .is_some_and(|mounts| mounts.has_no_mount_below(&root.join(&package)))
            {
                None
            } else if let Ok(directory) = collection.descend(&package) {
                regular_file_identity(&directory, Path::new("SKILL.md"))?
                    .map(|marker| {
                        directory_identity(&directory).map(|directory| {
                            CandidateIdentity::Package(
                                package,
                                PackageIdentity { directory, marker },
                            )
                        })
                    })
                    .transpose()?
            } else {
                None
            }
        } else if let Some(name) = relative.to_str().map(str::to_owned)
            && valid_standalone_names(std::slice::from_ref(&name))
        {
            regular_file_identity(collection, relative)?
                .map(|identity| CandidateIdentity::Standalone(name, identity))
        } else {
            None
        };
        identities.push(identity);
    }
    collection.verify()?;
    Ok(identities)
}

impl LocalExecutionEndpoint {
    #[cfg(all(test, target_os = "linux"))]
    pub(crate) fn verify_remote_skill_collection(&self) {
        self.test_hooks
            .lock()
            .unwrap()
            .verify_remote_skill_collection = true;
    }

    #[cfg(test)]
    pub(crate) fn on_user_skill_chunk(&self, hook: impl FnMut(u64) + Send + 'static) {
        let was_empty = self
            .test_hooks
            .lock()
            .unwrap()
            .on_user_skill_chunk
            .replace(std::sync::Arc::new(std::sync::Mutex::new(Box::new(hook))))
            .is_none();
        assert!(was_empty);
    }

    #[cfg(all(test, target_os = "linux"))]
    pub(crate) fn on_user_skill_transfer_ack(&self, hook: impl FnMut(&Request) + Send + 'static) {
        let was_empty = self
            .test_hooks
            .lock()
            .unwrap()
            .on_user_skill_transfer_ack
            .replace(std::sync::Arc::new(std::sync::Mutex::new(Box::new(hook))))
            .is_none();
        assert!(was_empty);
    }

    #[cfg(test)]
    pub(crate) fn after_user_skill_capture(&self, hook: impl FnOnce() + Send + 'static) {
        let was_empty = self
            .test_hooks
            .lock()
            .unwrap()
            .after_user_skill_capture
            .replace(Box::new(hook))
            .is_none();
        assert!(was_empty);
    }

    #[cfg(test)]
    pub(crate) fn after_user_skill_transfer(
        &self,
        expected_bytes: u64,
        hook: impl FnOnce() + Send + 'static,
    ) {
        assert!(expected_bytes <= MAX_SYNC_BYTES);
        let was_empty = self
            .test_hooks
            .lock()
            .unwrap()
            .after_user_skill_transfer
            .replace((expected_bytes, Box::new(hook)))
            .is_none();
        assert!(was_empty);
    }

    fn inspect_skill_collection(
        &self,
        probe: Option<String>,
        deadline: Instant,
    ) -> io::Result<(PathBuf, Option<EntryIdentity>, Option<Probe>)> {
        match self.user_skills_inquiry(&Request::Collection { probe }, deadline)? {
            Reply::Collection {
                path,
                identity,
                probe,
            } => Ok((path, identity, probe)),
            _ => Err(io::ErrorKind::InvalidData.into()),
        }
    }

    #[allow(
        clippy::too_many_arguments,
        reason = "one pair of fixed User roots and its bounded package proof"
    )]
    fn shared_skill_collection(
        &self,
        host_home: &Path,
        host_collection: &Path,
        client_root: &Path,
        client_collection: &Path,
        client_identity: Option<&EntryIdentity>,
        root_proof: &SharedRoot,
        files: &[CapturedMarker],
        signal: &crate::runtime::CancellationSignal,
        deadline: Instant,
    ) -> io::Result<Vec<bool>> {
        let unshared = || vec![false; files.len()];
        let collection = PackageDirectory::open(host_collection)?;
        let host_identity = directory_identity(&collection)?;
        if client_identity != Some(&host_identity) {
            return Ok(unshared());
        }
        // A proved remote root anchors identities on that same filesystem;
        // local Unix endpoints additionally share one kernel's device IDs.
        let anchored = root_proof.local_kernel || host_identity.device == root_proof.device;
        let proof_directory = if anchored {
            None
        } else {
            let Some(directory) = collection_proof_directory(&collection, signal, deadline)? else {
                return Ok(unshared());
            };
            Some(directory)
        };
        let probe = if let Some(directory) = &proof_directory {
            let Some((probe, expected)) = new_probe(directory)? else {
                return Ok(unshared());
            };
            if expected.device != host_identity.device {
                return Ok(unshared());
            }
            Some((probe, expected))
        } else {
            None
        };
        if let Some((probe, expected)) = &probe {
            let (path, identity, observed) =
                self.inspect_skill_collection(Some(probe.name.clone()), deadline)?;
            if path != client_collection
                || identity.as_ref() != Some(&host_identity)
                || observed.as_ref() != Some(expected)
            {
                return Ok(unshared());
            }
        }
        let host_before =
            host_candidate_identities(&collection, host_collection, files, signal, deadline)?;
        let mut shared = self.verify_candidate_identities(&host_before, signal, deadline)?;
        let host_after =
            host_candidate_identities(&collection, host_collection, files, signal, deadline)?;
        for ((matched, before), after) in shared.iter_mut().zip(&host_before).zip(&host_after) {
            *matched &= before == after;
            // A separate mount inside the collection needs its own positive
            // cross-kernel proof. Equal numeric device IDs alone are local to
            // each kernel, so such a candidate must be copied remotely.
            if !root_proof.local_kernel {
                *matched &= match before {
                    Some(CandidateIdentity::Package(_, identity)) => {
                        identity.directory.device == host_identity.device
                            && identity.marker.device == host_identity.device
                    }
                    Some(CandidateIdentity::Standalone(_, identity)) => {
                        identity.device == host_identity.device
                    }
                    None => false,
                };
            }
        }
        let (path, identity, observed) = self.inspect_skill_collection(
            probe.as_ref().map(|(probe, _)| probe.name.clone()),
            deadline,
        )?;
        let (root, root_after) = self.shared_user_skill_root(host_home, deadline)?;
        collection.verify()?;
        if let Some(directory) = &proof_directory {
            directory.verify()?;
        }
        let still_shared = path == client_collection
            && identity.as_ref() == Some(&host_identity)
            && observed.as_ref() == probe.as_ref().map(|(_, expected)| expected)
            && root == client_root
            && root_after.as_ref() == Some(root_proof)
            && host_home.join("rustx/.agents/skills").canonicalize()? == host_collection;
        Ok(if still_shared { shared } else { unshared() })
    }

    fn verify_candidate_identities(
        &self,
        identities: &[Option<CandidateIdentity>],
        signal: &crate::runtime::CancellationSignal,
        deadline: Instant,
    ) -> io::Result<Vec<bool>> {
        let mut shared = vec![false; identities.len()];
        let packages: Vec<_> = identities
            .iter()
            .enumerate()
            .filter_map(|(index, identity)| match identity {
                Some(CandidateIdentity::Package(path, identity)) => Some((index, path, identity)),
                _ => None,
            })
            .collect();
        for batch in packages.chunks(16) {
            crate::package_io::check_cancelled(signal)?;
            let Reply::Packages { packages: actual } = self.user_skills_inquiry(
                &Request::Packages {
                    packages: batch.iter().map(|(_, path, _)| (*path).clone()).collect(),
                },
                deadline,
            )?
            else {
                return Err(io::ErrorKind::InvalidData.into());
            };
            for ((index, _, expected), actual) in batch.iter().zip(actual) {
                shared[*index] = actual.as_ref() == Some(*expected);
            }
        }
        let standalone: Vec<_> = identities
            .iter()
            .enumerate()
            .filter_map(|(index, identity)| match identity {
                Some(CandidateIdentity::Standalone(name, identity)) => {
                    Some((index, name, identity))
                }
                _ => None,
            })
            .collect();
        for batch in standalone.chunks(16) {
            crate::package_io::check_cancelled(signal)?;
            let Reply::Standalone { identities: actual } = self.user_skills_inquiry(
                &Request::Standalone {
                    names: batch.iter().map(|(_, name, _)| (*name).clone()).collect(),
                },
                deadline,
            )?
            else {
                return Err(io::ErrorKind::InvalidData.into());
            };
            for ((index, _, expected), actual) in batch.iter().zip(actual) {
                shared[*index] = actual.as_ref() == Some(*expected);
            }
        }
        Ok(shared)
    }

    /// Return the Client's root and whether it is demonstrably the same
    /// physical standing root as the Host's. Remote roots require a fresh
    /// probe; local Unix peers can compare opened objects in the same kernel.
    fn shared_user_skill_root(
        &self,
        host_home: &Path,
        deadline: Instant,
    ) -> io::Result<(PathBuf, Option<SharedRoot>)> {
        let configured = host_home.join("rustx");
        let host_root = match configured.canonicalize() {
            Ok(path) => path,
            Err(error)
                if matches!(
                    error.kind(),
                    io::ErrorKind::NotFound
                        | io::ErrorKind::NotADirectory
                        | io::ErrorKind::PermissionDenied
                ) =>
            {
                let (path, _) = self.inspect_user_skill_root(None, deadline)?;
                return Ok((path, None));
            }
            Err(error) => return Err(error),
        };
        let root = match PackageDirectory::open(&host_root) {
            Ok(root) => root,
            Err(error)
                if matches!(
                    error.kind(),
                    io::ErrorKind::NotFound
                        | io::ErrorKind::NotADirectory
                        | io::ErrorKind::PermissionDenied
                ) =>
            {
                let (path, _) = self.inspect_user_skill_root(None, deadline)?;
                return Ok((path, None));
            }
            Err(error) => return Err(error),
        };
        let local_kernel = matches!(
            &self.authority,
            super::EndpointAuthority::Reserved(reserved)
                if matches!(&reserved.listener, super::ExecutionListener::Unix(_))
        );
        #[cfg(all(test, target_os = "linux"))]
        let local_kernel = local_kernel
            && !self
                .test_hooks
                .lock()
                .unwrap()
                .verify_remote_skill_collection;
        if local_kernel {
            let expected = directory_identity(&root)?;
            let Reply::RootIdentity { path, identity } =
                self.user_skills_inquiry(&Request::RootIdentity, deadline)?
            else {
                return Err(io::ErrorKind::InvalidData.into());
            };
            if self.user_root.get() != Some(&path) {
                return Err(io::ErrorKind::InvalidData.into());
            }
            let shared =
                identity.as_ref() == Some(&expected) && configured.canonicalize()? == host_root;
            root.verify()?;
            return Ok((
                path,
                shared.then_some(SharedRoot {
                    device: expected.device,
                    local_kernel,
                }),
            ));
        }
        let Some((probe, expected)) = new_probe(&root)? else {
            let (path, _) = self.inspect_user_skill_root(None, deadline)?;
            return Ok((path, None));
        };
        let (path, observed) = self.inspect_user_skill_root(Some(probe.name.clone()), deadline)?;
        let shared =
            observed.as_ref() == Some(&expected) && configured.canonicalize()? == host_root;
        root.verify()?;
        Ok((
            path,
            shared.then_some(SharedRoot {
                device: expected.device,
                local_kernel,
            }),
        ))
    }

    #[cfg(test)]
    pub(crate) fn user_skill_pair_timeout_for_test(&self, home: &Path) -> Option<impl Fn()> {
        let active = self.user_skill_flights.active.lock().unwrap();
        let pair = active.get(home)?.state.lock().unwrap().pair.clone()?;
        Some(move || pair.disconnect())
    }

    #[cfg(test)]
    pub(crate) fn user_skill_flight_unsettled_for_test(&self, home: &Path) -> bool {
        self.user_skill_flights
            .active
            .lock()
            .unwrap()
            .contains_key(home)
    }

    /// Eagerly synchronize every discoverable Host User Skill and return a
    /// mapping from collection-relative instruction paths to Client paths.
    /// A matching marker skips the entire package without visiting assets.
    pub(crate) fn sync_user_skills(
        self: &std::sync::Arc<Self>,
        host_home: &Path,
        signal: &crate::runtime::CancellationSignal,
        deadline: Instant,
    ) -> io::Result<UserSkillSync> {
        let endpoint = self.clone();
        let home = host_home.to_owned();
        self.user_skill_flights
            .run(host_home, signal, deadline, move |flight| {
                #[cfg(test)]
                {
                    let hooks = endpoint.test_hooks.lock().unwrap();
                    let mut state = flight.state.lock().unwrap();
                    state.on_chunk = hooks.on_user_skill_chunk.clone();
                    state.on_transfer_ack = hooks.on_user_skill_transfer_ack.clone();
                }
                #[cfg(test)]
                if let Some((expected_bytes, hook)) = endpoint
                    .test_hooks
                    .lock()
                    .unwrap()
                    .after_user_skill_transfer
                    .take()
                {
                    let mut state = flight.state.lock().unwrap();
                    state.after_transfer = Some((expected_bytes, hook));
                }
                with_marker_refresh(&flight.signal, deadline, || {
                    endpoint.sync_user_skills_owned(&home, &flight.signal, deadline, flight)
                })
            })
    }

    #[allow(
        clippy::too_many_lines,
        reason = "one bind owns discovery, proof, transfer and catalog publication"
    )]
    fn sync_user_skills_owned(
        self: &std::sync::Arc<Self>,
        host_home: &Path,
        signal: &crate::runtime::CancellationSignal,
        deadline: Instant,
        flight: &SyncFlight,
    ) -> io::Result<UserSkillSync> {
        let host_collection = host_home.join("rustx/.agents/skills");
        let capture = crate::skills::package::capture_user_skills(&host_collection, signal)?;
        #[cfg(test)]
        {
            let hook = self
                .test_hooks
                .lock()
                .unwrap()
                .after_user_skill_capture
                .take();
            if let Some(hook) = hook {
                hook();
            }
        }
        let client_root = self.user_root.get().cloned().ok_or_else(|| {
            io::Error::new(
                io::ErrorKind::NotConnected,
                "Client User root is unavailable",
            )
        })?;
        let inert_collection = client_root.join(".agents/skills");
        let found: Vec<_> = capture
            .candidates()
            .map(|(path, revision)| (path.to_path_buf(), revision.cloned()))
            .collect();
        if found.is_empty() {
            return Ok(UserSkillSync {
                collection: inert_collection,
                paths: BTreeMap::new(),
                capture,
                lease: None,
            });
        }
        let host_collection = match host_collection.canonicalize() {
            Ok(root) => root,
            Err(error) if error.kind() == io::ErrorKind::NotFound => {
                return Err(SkillMarkerChanged::io_error());
            }
            Err(error) => return Err(error),
        };
        let mut invalid_relative = Vec::new();
        let mut valid_files = Vec::new();
        for (marker, revision) in found {
            if let Some(revision) = revision {
                valid_files.push(CapturedMarker {
                    path: marker,
                    revision,
                });
            } else {
                let relative = marker
                    .strip_prefix(&host_collection)
                    .map_err(|_| io::ErrorKind::InvalidData)?;
                let diagnostic = PathBuf::from(relative.to_string_lossy().into_owned());
                invalid_relative.push(diagnostic);
            }
        }
        if valid_files.is_empty() {
            return Ok(UserSkillSync {
                paths: invalid_relative
                    .into_iter()
                    .map(|relative| {
                        let path = inert_collection.join(&relative);
                        (relative, path)
                    })
                    .collect(),
                collection: inert_collection,
                capture,
                lease: None,
            });
        }
        let (client_root, root_proof) = self.shared_user_skill_root(host_home, deadline)?;
        let (client_collection, client_identity, _) =
            self.inspect_skill_collection(None, deadline)?;
        let mut paths: BTreeMap<_, _> = invalid_relative
            .into_iter()
            .map(|relative| {
                let path = client_collection.join(&relative);
                (relative, path)
            })
            .collect();
        let shared = if let Some(proof) = &root_proof {
            self.shared_skill_collection(
                host_home,
                &host_collection,
                &client_root,
                &client_collection,
                client_identity.as_ref(),
                proof,
                &valid_files,
                signal,
                deadline,
            )?
        } else {
            vec![false; valid_files.len()]
        };
        let mut to_copy = Vec::new();
        for (marker, is_shared) in valid_files.into_iter().zip(shared) {
            if is_shared {
                let package = marker
                    .path
                    .file_name()
                    .is_some_and(|name| name == "SKILL.md");
                let (source, name) =
                    marker_source(&marker.path, package).map_err(SkillMarkerChanged::if_missing)?;
                marker.verify(&source, &name)?;
                let relative = marker
                    .path
                    .strip_prefix(&host_collection)
                    .map_err(|_| io::ErrorKind::InvalidData)?;
                paths.insert(relative.to_owned(), client_collection.join(relative));
            } else {
                to_copy.push(marker);
            }
        }
        if to_copy.is_empty() {
            return Ok(UserSkillSync {
                collection: client_collection,
                paths,
                capture,
                lease: None,
            });
        }
        let authority = authority_id(&host_home.join("rustx"), &host_collection)?;
        let lease = std::sync::Arc::new(UserSkillLease::new(self.clone()));
        let unproved_websocket = root_proof.is_none()
            && matches!(
                &self.machine_pair_owner().authority,
                super::EndpointAuthority::Reserved(reserved)
                    if matches!(&reserved.listener, super::ExecutionListener::WebSocket(_))
            );
        let copied = self.with_bounded_data_connection(deadline, |connection| {
            flight.capture_pair(self, connection)?;
            let result = sync_packages(
                connection,
                &authority,
                &host_collection,
                &client_collection,
                &to_copy,
                signal,
                deadline,
                flight,
                lease.id,
            );
            // `wait_for_connection` retries WouldBlock, which is only safe
            // before an exchange. Never replay a partially sent sync.
            result.map_err(|error| {
                if error.kind() == io::ErrorKind::WouldBlock {
                    io::Error::other(error)
                } else {
                    error
                }
            })
        }).map_err(|error| {
            if unproved_websocket
                && matches!(error.kind(), io::ErrorKind::PermissionDenied | io::ErrorKind::Other)
                && !error.get_ref().is_some_and(
                    <dyn std::error::Error + Send + Sync>::is::<rustx_execution_server::WriteOutcomeUnknown>)
            {
                io::Error::new(error.kind(), format!("WSS User Skill sharing could not be proved; synchronization requires a writable Client cache. A wholly read-only WSS User root is unsupported without a trusted strong sharing proof: {error}"))
            } else { error }
        })?;
        paths.extend(copied);
        Ok(UserSkillSync {
            collection: client_collection,
            paths,
            capture,
            lease: Some(lease),
        })
    }
}

fn authority_id(standing_root: &Path, collection: &Path) -> io::Result<String> {
    let metadata = collection.metadata()?;
    let mut hash = Sha256::new();
    hash.update(b"rustx user skill authority v1\0");
    hash.update(standing_root_authority(standing_root)?);
    hash.update(collection.as_os_str().as_bytes());
    hash.update(metadata.dev().to_be_bytes());
    hash.update(metadata.ino().to_be_bytes());
    // Machine identity, when present, adds another distinction between
    // otherwise similar Host installations. The random standing-root ID
    // remains sufficient for stable reuse when a platform has no machine ID.
    let machine = std::fs::OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NONBLOCK | libc::O_NOFOLLOW | libc::O_CLOEXEC)
        .open("/etc/machine-id")
        .ok()
        .and_then(|file| {
            if !file.metadata().ok()?.is_file() {
                return None;
            }
            let mut value = Vec::new();
            file.take(1025).read_to_end(&mut value).ok()?;
            (value.len() <= 1024 && !value.is_empty()).then_some(value)
        })
        .unwrap_or_default();
    hash.update(machine);
    Ok(String::from(Sha256Hex::from_digest(hash.finalize().into())))
}

const AUTHORITY_FILE: &str = ".rustx-skill-authority";

fn process_authority() -> [u8; 32] {
    static PROCESS_ID: std::sync::OnceLock<[u8; 32]> = std::sync::OnceLock::new();
    *PROCESS_ID.get_or_init(|| {
        let mut value = [0u8; 32];
        getrandom::fill(&mut value).expect("OS entropy for process Skill authority");
        value
    })
}

fn read_authority(root: &PackageDirectory) -> io::Result<[u8; 32]> {
    let mut file = root.file(Path::new(AUTHORITY_FILE))?;
    let metadata = file.metadata()?;
    let entry = rustx_confined_fs::FileMetadata::of(&file)?;
    if metadata.uid() != nix::unistd::geteuid().as_raw()
        || metadata.mode() & 0o077 != 0
        || metadata.len() != 32
    {
        return Err(io::Error::new(
            io::ErrorKind::PermissionDenied,
            "unsafe User Skill authority identity",
        ));
    }
    let mut value = [0u8; 32];
    file.read_exact(&mut value)?;
    let after = file.metadata()?;
    if file_stamp(&metadata) != file_stamp(&after)
        || after.mode() != metadata.mode()
        || root.entry_metadata(Path::new(AUTHORITY_FILE))? != entry
    {
        return Err(io::ErrorKind::InvalidData.into());
    }
    root.verify()?;
    Ok(value)
}

fn authority_unavailable(error: rustix::io::Errno) -> bool {
    error == rustix::io::Errno::OPNOTSUPP
        || matches!(
            error,
            rustix::io::Errno::NOSYS
                | rustix::io::Errno::INVAL
                | rustix::io::Errno::ROFS
                | rustix::io::Errno::NOTSUP
                | rustix::io::Errno::ACCESS
                | rustix::io::Errno::PERM
        )
}

pub(super) fn standing_root_authority(path: &Path) -> io::Result<[u8; 32]> {
    let root = PackageDirectory::open(&path.canonicalize()?)?;
    match read_authority(&root) {
        Ok(value) => return Ok(value),
        Err(error) if error.kind() == io::ErrorKind::NotFound => {}
        Err(error) => return Err(error),
    }
    let name = format!(".rustx-skill-authority-{}", uuid::Uuid::new_v4().simple());
    let fd = match rustix::fs::openat(
        root.descriptor(),
        name.as_str(),
        OFlags::CREATE | OFlags::EXCL | OFlags::WRONLY | OFlags::NOFOLLOW | OFlags::CLOEXEC,
        Mode::from_raw_mode(0o600),
    ) {
        Ok(fd) => fd,
        Err(error) if authority_unavailable(error) => return Ok(process_authority()),
        Err(error) => return Err(error.into()),
    };
    let _cleanup = ProbeFile {
        root: &root,
        name: name.clone(),
    };
    let mut value = [0u8; 32];
    getrandom::fill(&mut value).map_err(io::Error::other)?;
    let mut file = File::from(fd);
    file.write_all(&value)?;
    file.sync_all()?;
    root.verify()?;
    #[cfg(any(target_os = "linux", target_os = "macos"))]
    let published = rustix::fs::renameat_with(
        root.descriptor(),
        name.as_str(),
        root.descriptor(),
        AUTHORITY_FILE,
        rustix::fs::RenameFlags::NOREPLACE,
    );
    #[cfg(not(any(target_os = "linux", target_os = "macos")))]
    let published: rustix::io::Result<()> = Err(rustix::io::Errno::NOSYS);
    authority_publication(&root, published)
}

fn authority_publication(
    root: &PackageDirectory,
    published: rustix::io::Result<()>,
) -> io::Result<[u8; 32]> {
    match published {
        Ok(()) | Err(rustix::io::Errno::EXIST) => read_authority(root),
        Err(error) if authority_unavailable(error) => Ok(process_authority()),
        Err(error) => Err(error.into()),
    }
}

#[allow(
    clippy::too_many_arguments,
    reason = "one binding's sync context and cancellation authority"
)]
fn sync_packages(
    connection: &mut LocalConnection,
    authority: &str,
    host_collection: &Path,
    client_collection: &Path,
    files: &[CapturedMarker],
    signal: &crate::runtime::CancellationSignal,
    deadline: Instant,
    flight: &SyncFlight,
    lease: uuid::Uuid,
) -> io::Result<BTreeMap<PathBuf, PathBuf>> {
    loop {
        crate::package_io::check_cancelled(signal)?;
        if Instant::now() >= deadline {
            return Err(io::ErrorKind::TimedOut.into());
        }
        match flight.begin_sync_exchange(|| {
            connection.user_skill_transfer_until(
                &Request::BeginSync {
                    authority: authority.into(),
                },
                deadline.min(wire_deadline()),
            )
        })? {
            Reply::SyncStarted => {
                break;
            }
            Reply::Busy => std::thread::sleep(std::time::Duration::from_millis(25)),
            _ => return Err(io::ErrorKind::InvalidData.into()),
        }
    }
    let result = sync_locked(
        connection,
        authority,
        host_collection,
        client_collection,
        files,
        signal,
        flight,
    );
    if result.as_ref().err().is_some_and(|error| {
        error
            .get_ref()
            .is_some_and(<dyn std::error::Error + Send + Sync>::is::<rustx_execution_server::WriteOutcomeUnknown>)
    }) {
        return result;
    }
    if Instant::now() >= deadline {
        // The readiness caller has already expired. Retire the lane rather
        // than leaving a begun sync locked without time to acknowledge EndSync.
        flight.disconnect_unresolved();
        return Err(flight_timeout(true).into_error());
    }
    let ended = connection.user_skill_transfer_until(
        &Request::EndSync {
            lease: result.is_ok().then_some(lease),
        },
        deadline.min(wire_deadline()),
    );
    if matches!(&ended, Ok(Reply::SyncEnded)) {
        flight.resolve_sync();
    }
    match (result, ended) {
        (Ok(paths), Ok(Reply::SyncEnded)) => Ok(paths),
        (_, Err(error)) | (Err(error), _) => Err(error),
        _ => Err(io::ErrorKind::InvalidData.into()),
    }
}

#[allow(
    clippy::too_many_lines,
    reason = "each package's digest, retain, copy and publication form one sequence"
)]
fn sync_locked(
    connection: &mut LocalConnection,
    authority: &str,
    host_collection: &Path,
    client_collection: &Path,
    files: &[CapturedMarker],
    signal: &crate::runtime::CancellationSignal,
    flight: &SyncFlight,
) -> io::Result<BTreeMap<PathBuf, PathBuf>> {
    let deadline = flight.deadline;
    let mut mapped = BTreeMap::new();
    let mut total = 0u64;
    for marker in files {
        check_sync_budget(signal, deadline)?;
        let host_marker = &marker.path;
        let relative = host_marker
            .strip_prefix(host_collection)
            .map_err(|_| io::ErrorKind::InvalidData)?;
        let filename = host_marker.file_name().ok_or(io::ErrorKind::InvalidData)?;
        let package_dir = filename == "SKILL.md";
        let selected_marker = host_marker
            .canonicalize()
            .map_err(SkillMarkerChanged::if_missing)?;
        let (source, source_name) =
            marker_source(host_marker, package_dir).map_err(SkillMarkerChanged::if_missing)?;
        let source = std::sync::Arc::new(source);
        marker.verify(&source, &source_name)?;
        let digest = if package_dir {
            marker_digest(&source, &source_name, signal, deadline)
                .map_err(SkillMarkerChanged::if_missing)?
        } else {
            None
        };
        marker.verify(&source, &source_name)?;
        let instance = connection
            .admission()
            .ok_or(io::ErrorKind::NotConnected)?
            .instance
            .clone();
        let mut hash = Sha256::new();
        hash.update(b"rustx user skill version v1\0");
        hash.update(relative.as_os_str().as_bytes());
        if let Some(digest) = digest {
            hash.update(digest.bytes());
        } else {
            // No marker digest can establish a reusable cache hit. Keep the
            // same staged path for repeated captures in this one binding,
            // while every new Client bind copies it again.
            hash.update(instance.as_str().as_bytes());
            hash.update(marker.revision.revision.as_bytes());
        }
        let version = String::from(Sha256Hex::from_digest(hash.finalize().into()));
        let fallback = String::from(Sha256Hex::of(
            format!("{version}:{}", instance.as_str()).as_bytes(),
        ));
        if let Some(expected) = digest {
            let mut cached = None;
            for candidate in [&version, &fallback] {
                let path = cache_path(authority, candidate);
                if matches!(connection.user_skills_until(&Request::Digest { package: path.clone() }, deadline.min(wire_deadline()))?, Reply::Digest { digest: Some(actual) } if actual == expected)
                {
                    match connection.user_skill_transfer_until(
                        &Request::Retain {
                            version: candidate.clone(),
                        },
                        deadline.min(wire_deadline()),
                    )? {
                        Reply::Retained { package, bytes, .. } if package == path => {
                            flight.reserve_package(&mut total);
                            charge_retained(&mut total, bytes.get())?;
                            cached = Some(path);
                        }
                        _ => return Err(io::ErrorKind::InvalidData.into()),
                    }
                    break;
                }
            }
            if let Some(path) = cached {
                marker.verify(&source, &source_name)?;
                if marker_digest(&source, &source_name, signal, deadline)
                    .map_err(SkillMarkerChanged::if_missing)?
                    != Some(expected)
                    || host_marker
                        .canonicalize()
                        .map_err(SkillMarkerChanged::if_missing)?
                        != selected_marker
                {
                    return Err(SkillMarkerChanged::io_error());
                }
                mapped.insert(
                    relative.to_path_buf(),
                    client_collection.join(path).join("SKILL.md"),
                );
                continue;
            }
        } else {
            match connection.user_skill_transfer_until(
                &Request::Retain {
                    version: version.clone(),
                },
                deadline.min(wire_deadline()),
            ) {
                Ok(Reply::Retained { package, bytes, .. })
                    if package == cache_path(authority, &version) =>
                {
                    flight.reserve_package(&mut total);
                    charge_retained(&mut total, bytes.get())?;
                    marker.verify(&source, &source_name)?;
                    if host_marker
                        .canonicalize()
                        .map_err(SkillMarkerChanged::if_missing)?
                        != selected_marker
                    {
                        return Err(SkillMarkerChanged::io_error());
                    }
                    mapped.insert(
                        relative.to_path_buf(),
                        client_collection.join(package).join(filename),
                    );
                    continue;
                }
                Err(error) if error.kind() == io::ErrorKind::NotFound => {}
                Err(error) => return Err(error),
                _ => return Err(io::ErrorKind::InvalidData.into()),
            }
        }
        // A cached version with a different digest can still be leased by
        // another Session. Find a free key before spending the copy budget.
        let mut versions = [version, fallback]
            .into_iter()
            .chain(std::iter::once_with(|| {
                String::from(Sha256Hex::of(uuid::Uuid::new_v4().as_bytes()))
            }));
        let client_package = loop {
            check_sync_budget(signal, deadline)?;
            let version = versions.next().ok_or(io::ErrorKind::AlreadyExists)?;
            let client_path = cache_path(authority, &version);
            match connection.user_skill_transfer_until(
                &Request::BeginPackage { version },
                deadline.min(wire_deadline()),
            )? {
                Reply::Accepted => {}
                Reply::VersionExists => continue,
                _ => return Err(io::ErrorKind::InvalidData.into()),
            }
            flight.reserve_package(&mut total);
            let mut budget = CopyBudget {
                bytes: 0,
                entries: 0,
                total: &mut total,
                signal,
                deadline,
                flight,
                marker: Some(marker),
                collection: host_collection,
                batch: EntryBatch::default(),
            };
            if package_dir {
                copy_directory(
                    connection,
                    &source,
                    Path::new(""),
                    relative == Path::new("SKILL.md"),
                    &mut budget,
                )?;
            } else {
                copy_file(
                    connection,
                    &source,
                    Path::new(&source_name),
                    Path::new(filename),
                    &mut budget,
                )?;
            }
            budget.flush(connection)?;
            #[cfg(test)]
            {
                let mut state = flight.state.lock().unwrap();
                if let Some((expected, hook)) = state.after_transfer.take() {
                    assert_eq!(MAX_SYNC_BYTES - state.transfer_remaining, expected);
                    // Model a package that consumed the last bytes of its batch.
                    state.transfer_remaining = 0;
                    drop(state);
                    hook();
                }
            }
            marker.verify(&source, &source_name)?;
            if digest.is_some()
                && marker_digest(&source, &source_name, signal, deadline)
                    .map_err(SkillMarkerChanged::if_missing)?
                    != digest
            {
                return Err(SkillMarkerChanged::io_error());
            }
            source.verify()?;
            if host_marker
                .canonicalize()
                .map_err(SkillMarkerChanged::if_missing)?
                != selected_marker
            {
                return Err(SkillMarkerChanged::io_error());
            }
            match connection
                .user_skill_transfer_until(&Request::Publish, deadline.min(wire_deadline()))?
            {
                Reply::Published { package } if package == client_path => break package,
                Reply::VersionExists => {}
                _ => return Err(io::ErrorKind::InvalidData.into()),
            }
        };
        mapped.insert(
            relative.to_path_buf(),
            client_collection.join(client_package).join(filename),
        );
    }
    Ok(mapped)
}

fn cache_path(authority: &str, version: &str) -> PathBuf {
    PathBuf::from(CACHE_DIRECTORY)
        .join(authority)
        .join(version)
        .join("data")
}

fn marker_source(
    marker: &Path,
    package_dir: bool,
) -> io::Result<(PackageDirectory, std::ffi::OsString)> {
    // A link offered as the package directory is an explicit source choice.
    // Pin that resolved directory; links *inside* it are never followed.
    if package_dir {
        let root = marker
            .parent()
            .ok_or(io::ErrorKind::InvalidData)?
            .canonicalize()?;
        Ok((
            PackageDirectory::open(&root)?,
            marker
                .file_name()
                .ok_or(io::ErrorKind::InvalidData)?
                .to_owned(),
        ))
    } else {
        // A root-level Markdown entry names just this one file.
        let file = marker.canonicalize()?;
        let root = file.parent().ok_or(io::ErrorKind::InvalidData)?;
        Ok((
            PackageDirectory::open(root)?,
            file.file_name()
                .ok_or(io::ErrorKind::InvalidData)?
                .to_owned(),
        ))
    }
}

fn marker_digest(
    source: &PackageDirectory,
    name: &std::ffi::OsStr,
    signal: &crate::runtime::CancellationSignal,
    cutoff: Instant,
) -> io::Result<Option<Sha256Hex>> {
    let mut file = source.file(Path::new(name))?;
    let entry = source.entry_metadata(Path::new(name))?;
    if rustx_confined_fs::FileMetadata::of(&file)? != entry {
        return Err(SkillMarkerChanged::io_error());
    }
    let before = file.metadata()?;
    if !before.is_file() {
        return Err(io::ErrorKind::InvalidData.into());
    }
    if before.len() > MAX_DIGEST_BYTES {
        return Ok(None);
    }
    let mut digest = Sha256::new();
    let mut count = 0u64;
    let mut buffer = [0u8; 16 * 1024];
    let deadline = cutoff.min(wire_deadline());
    loop {
        crate::package_io::check_cancelled(signal)?;
        if Instant::now() >= deadline {
            return Err(io::ErrorKind::TimedOut.into());
        }
        let read = file.read(&mut buffer)?;
        if read == 0 {
            break;
        }
        count += u64::try_from(read).expect("bounded read");
        if count > MAX_DIGEST_BYTES {
            return Ok(None);
        }
        digest.update(&buffer[..read]);
    }
    let after = file.metadata()?;
    if count != after.len()
        || file_stamp(&before) != file_stamp(&after)
        || source.entry_metadata(Path::new(name))? != entry
    {
        return Err(SkillMarkerChanged::io_error());
    }
    Ok(Some(Sha256Hex::from_digest(digest.finalize().into())))
}

fn charge_retained(total: &mut u64, bytes: u64) -> io::Result<()> {
    if bytes > MAX_SKILL_BYTES || bytes > MAX_SYNC_BYTES.saturating_sub(*total) {
        return Err(io::Error::new(
            io::ErrorKind::FileTooLarge,
            "retained Skill exceeds its package or transfer batch budget",
        ));
    }
    *total += bytes;
    Ok(())
}

fn file_stamp(metadata: &std::fs::Metadata) -> (u64, u64, u64, i64, i64, i64, i64) {
    (
        metadata.dev(),
        metadata.ino(),
        metadata.len(),
        metadata.mtime(),
        metadata.mtime_nsec(),
        metadata.ctime(),
        metadata.ctime_nsec(),
    )
}

struct QueuedSource {
    parent: std::sync::Arc<PackageDirectory>,
    name: PathBuf,
    revision: FileMetadata,
    marker: bool,
}

impl QueuedSource {
    fn changed(&self) -> io::Error {
        if self.marker {
            SkillMarkerChanged::io_error()
        } else {
            io::Error::new(
                io::ErrorKind::InvalidData,
                "Skill source changed while entry batch was queued",
            )
        }
    }

    fn read_small_file(
        &self,
        file: &mut File,
        signal: &crate::runtime::CancellationSignal,
        deadline: Instant,
    ) -> io::Result<Vec<u8>> {
        let length = self.revision.size;
        let mut bytes = vec![0u8; usize::try_from(length + 1).expect("small file bound")];
        let count = read_skill_chunk(file, &mut bytes, signal, deadline)?;
        if count as u64 != length || FileMetadata::of(file)? != self.revision {
            return Err(self.changed());
        }
        self.verify()?;
        bytes.truncate(count);
        Ok(bytes)
    }

    fn verify(&self) -> io::Result<()> {
        let actual = self.parent.entry_metadata(&self.name).map_err(|error| {
            if self.marker {
                SkillMarkerChanged::if_missing(error)
            } else {
                error
            }
        })?;
        if actual != self.revision {
            return Err(self.changed());
        }
        Ok(())
    }
}

#[derive(Default)]
struct EntryBatch {
    entries: Vec<BatchEntry>,
    sources: Vec<QueuedSource>,
    bytes: u64,
    path_bytes: usize,
}

impl EntryBatch {
    fn fits(&self, path_bytes: usize, bytes: u64) -> bool {
        self.entries.len() < MAX_BATCH_ENTRIES
            && path_bytes <= MAX_BATCH_PATH_BYTES.saturating_sub(self.path_bytes)
            && bytes <= (MAX_BATCH_BYTES as u64).saturating_sub(self.bytes)
    }
}

struct CopyBudget<'a> {
    bytes: u64,
    entries: usize,
    total: &'a mut u64,
    signal: &'a crate::runtime::CancellationSignal,
    deadline: Instant,
    flight: &'a SyncFlight,
    marker: Option<&'a CapturedMarker>,
    collection: &'a Path,
    batch: EntryBatch,
}

impl<'a> CopyBudget<'a> {
    fn limit_error(&self, kind: io::ErrorKind, detail: impl std::fmt::Display) -> io::Error {
        self.marker.map_or_else(
            || {
                io::Error::new(
                    kind,
                    format!("Plugin package {} {detail}", self.collection.display()),
                )
            },
            |marker| {
                SkillColdCopyLimit::io_error(kind, marker.path.clone(), self.collection, &detail)
            },
        )
    }

    fn entry_limit_error(&self) -> io::Error {
        self.limit_error(io::ErrorKind::FileTooLarge, format_args!(
            "exceeds the active limit of {MAX_PACKAGE_ENTRIES} entries (including SKILL.md, files and directories)"))
    }

    fn entry_scan_error(&self, error: io::Error) -> io::Error {
        // names() marks its bounded-list failure without an OS errno.
        // Preserve real readdir/stat failures, including filesystem EFBIG.
        if error.kind() == io::ErrorKind::FileTooLarge && error.raw_os_error().is_none() {
            self.entry_limit_error()
        } else {
            error
        }
    }

    fn path_depth_error(&self, path: &Path) -> io::Error {
        self.limit_error(io::ErrorKind::InvalidInput, format_args!("package-relative path {} exceeds the active depth limit of {MAX_PACKAGE_DEPTH} components", path.display()))
    }

    fn path_bytes(&self, path: &Path) -> io::Result<usize> {
        let text = path.to_str().ok_or(io::ErrorKind::InvalidInput)?;
        if !path
            .components()
            .all(|part| matches!(part, std::path::Component::Normal(_)))
        {
            return Err(io::ErrorKind::InvalidInput.into());
        }
        if path.components().count() > MAX_PACKAGE_DEPTH {
            return Err(self.path_depth_error(path));
        }
        if text.len() > MAX_PACKAGE_PATH_BYTES {
            return Err(self.limit_error(io::ErrorKind::InvalidInput, format_args!(
                "package-relative path {} exceeds the active UTF-8 byte limit of {MAX_PACKAGE_PATH_BYTES} bytes", path.display())));
        }
        if !valid_package_path(path) {
            return Err(io::ErrorKind::InvalidInput.into());
        }
        Ok(text.len())
    }

    fn accepted(&self, connection: &mut LocalConnection, request: &Request) -> io::Result<()> {
        let collection = if self.marker.is_some() {
            PackageCollection::Skill
        } else {
            PackageCollection::Plugin
        };
        if connection.package_transfer_until(
            collection,
            request,
            self.deadline.min(wire_deadline()),
        )? != Reply::Accepted
        {
            return Err(io::ErrorKind::InvalidData.into());
        }
        #[cfg(test)]
        self.flight.transfer_acknowledged(request);
        Ok(())
    }

    fn flush(&mut self, connection: &mut LocalConnection) -> io::Result<()> {
        if self.batch.entries.is_empty() {
            return Ok(());
        }
        check_sync_budget(self.signal, self.deadline)?;
        let batch = std::mem::take(&mut self.batch);
        for source in &batch.sources {
            source.verify()?;
        }
        if !valid_entry_batch(&batch.entries) {
            return Err(io::ErrorKind::InvalidInput.into());
        }
        self.accepted(
            connection,
            &Request::Entries {
                entries: batch.entries,
            },
        )?;
        // One callback per acknowledged record, including metadata-only batches.
        self.flight.transferred(batch.bytes);
        for source in &batch.sources {
            source.verify()?;
        }
        Ok(())
    }

    fn queue(
        &mut self,
        connection: &mut LocalConnection,
        entry: BatchEntry,
        source: QueuedSource,
        bytes: u64,
    ) -> io::Result<()> {
        let path_bytes = self.path_bytes(entry.path())?;
        if !self.batch.fits(path_bytes, bytes) {
            self.flush(connection)?;
        }
        if !self.batch.fits(path_bytes, bytes) {
            return Err(io::ErrorKind::InvalidInput.into());
        }
        self.batch.path_bytes += path_bytes;
        self.batch.bytes += bytes;
        self.batch.entries.push(entry);
        self.batch.sources.push(source);
        if self.batch.entries.len() == MAX_BATCH_ENTRIES
            || self.batch.path_bytes == MAX_BATCH_PATH_BYTES
            || self.batch.bytes == MAX_BATCH_BYTES as u64
        {
            self.flush(connection)?;
        }
        Ok(())
    }

    fn charge_file(&mut self, length: u64) -> io::Result<()> {
        let limit = if length > MAX_SKILL_BYTES.saturating_sub(self.bytes) {
            Some(format!(
                "exceeds the active per-package payload limit of {MAX_SKILL_BYTES} bytes"
            ))
        } else if length > MAX_SYNC_BYTES.saturating_sub(*self.total) {
            Some(format!(
                "exceeds the active batch payload limit of {MAX_SYNC_BYTES} bytes"
            ))
        } else if length
            > self
                .flight
                .transfer_remaining()
                .saturating_sub(self.batch.bytes)
        {
            Some(format!(
                "exceeds the active batch transfer limit of {MAX_SYNC_BYTES} bytes, including retries"
            ))
        } else {
            None
        };
        if let Some(detail) = limit {
            return Err(self.limit_error(io::ErrorKind::FileTooLarge, detail));
        }
        self.bytes += length;
        *self.total += length;
        Ok(())
    }

    fn marker_at(&self, relative: &Path) -> Option<&'a CapturedMarker> {
        self.marker
            .filter(|marker| Some(relative.as_os_str()) == marker.path.file_name())
    }

    fn entry(&mut self) -> io::Result<()> {
        check_sync_budget(self.signal, self.deadline)?;
        self.entries += 1;
        if self.entries > MAX_PACKAGE_ENTRIES {
            return Err(self.entry_limit_error());
        }
        Ok(())
    }
}

pub(super) fn copy_plugin_package(
    connection: &mut LocalConnection,
    path: &Path,
    signal: &crate::runtime::CancellationSignal,
    deadline: Instant,
    #[cfg(test)] plugin_io: &super::package_sync::PluginIo,
) -> io::Result<Vec<PathBuf>> {
    let parent = path
        .parent()
        .ok_or(io::ErrorKind::InvalidInput)?
        .canonicalize()?;
    let name = path.file_name().ok_or(io::ErrorKind::InvalidInput)?;
    let source = PackageDirectory::open(&parent)?.child(name)?;
    let path = parent.join(name);
    let flight = SyncFlight::new(signal.clone(), deadline);
    let mut total = 0;
    let mut budget = CopyBudget {
        bytes: 0,
        entries: 0,
        total: &mut total,
        signal,
        deadline,
        flight: &flight,
        marker: None,
        collection: &path,
        batch: EntryBatch::default(),
    };
    let mut denied_paths = Vec::new();
    let result = copy_plugin_directory(
        connection,
        &source,
        &path,
        Path::new(""),
        &mut budget,
        &mut denied_paths,
        #[cfg(test)]
        plugin_io,
    )
    .and_then(|()| budget.flush(connection));
    #[cfg(test)]
    plugin_io.transferred_bytes.fetch_add(
        MAX_SYNC_BYTES - flight.transfer_remaining(),
        std::sync::atomic::Ordering::Relaxed,
    );
    result?;
    source.verify()?;
    Ok(denied_paths)
}

fn copy_plugin_directory(
    connection: &mut LocalConnection,
    root: &PackageDirectory,
    path: &Path,
    relative: &Path,
    budget: &mut CopyBudget<'_>,
    denied_paths: &mut Vec<PathBuf>,
    #[cfg(test)] plugin_io: &super::package_sync::PluginIo,
) -> io::Result<()> {
    let resolve = |relative: &Path| {
        root.resolve_resource(path, relative)?.entry.ok_or_else(|| {
            io::Error::new(
                io::ErrorKind::PermissionDenied,
                format!(
                    "Plugin package entry {} escapes its source or has a broken link",
                    relative.display()
                ),
            )
        })
    };
    let resolved = resolve(relative)?;
    let directory = root.descend(&resolved.relative_path)?;
    for name in directory.names(MAX_PACKAGE_ENTRIES.saturating_sub(budget.entries))? {
        check_sync_budget(budget.signal, budget.deadline)?;
        budget.entry()?;
        let child = relative.join(name);
        if child == Path::new(rustx_execution_protocol::skills::PLUGIN_IMPORT_DENIALS) {
            continue;
        }
        budget.path_bytes(&child)?;
        let resolution = root.resolve_resource(path, &child)?;
        let Some(entry) = resolution.entry else {
            if resolution.link_paths.is_empty() {
                return Err(io::ErrorKind::AlreadyExists.into());
            }
            if denied_paths.len() < rustx_execution_protocol::skills::MAX_PLUGIN_DENIALS {
                denied_paths.push(child);
            }
            continue;
        };
        let parent = std::sync::Arc::new(
            root.descend(
                entry
                    .relative_path
                    .parent()
                    .ok_or(io::ErrorKind::InvalidInput)?,
            )?,
        );
        let name = PathBuf::from(
            entry
                .relative_path
                .file_name()
                .ok_or(io::ErrorKind::InvalidInput)?,
        );
        if entry.metadata.is_directory {
            budget.queue(
                connection,
                BatchEntry::Directory {
                    path: child.clone(),
                },
                QueuedSource {
                    parent,
                    name,
                    revision: entry.metadata.clone(),
                    marker: false,
                },
                0,
            )?;
            copy_plugin_directory(
                connection,
                root,
                path,
                &child,
                budget,
                denied_paths,
                #[cfg(test)]
                plugin_io,
            )?;
        } else if entry.metadata.is_file {
            #[cfg(test)]
            if !(matches!(child.to_str(), Some("plugin.json" | "mcp.json"))
                || child.starts_with("skills") && child.ends_with("SKILL.md"))
            {
                plugin_io
                    .asset_opens
                    .fetch_add(1, std::sync::atomic::Ordering::Relaxed);
            }
            copy_file(connection, &parent, &name, &child, budget)?;
        } else {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                format!("Plugin package entry {} is a special file", child.display()),
            ));
        }
        let after = resolve(&child)?;
        if (after.relative_path, after.metadata) != (entry.relative_path, entry.metadata) {
            return Err(io::ErrorKind::AlreadyExists.into());
        }
    }
    let after = resolve(relative)?;
    if (after.relative_path, after.metadata) != (resolved.relative_path, resolved.metadata) {
        return Err(io::ErrorKind::AlreadyExists.into());
    }
    directory.verify()
}

fn copy_directory(
    connection: &mut LocalConnection,
    source: &std::sync::Arc<PackageDirectory>,
    relative: &Path,
    collection_root: bool,
    budget: &mut CopyBudget<'_>,
) -> io::Result<()> {
    const COLLECTION_STATE: [&str; 6] = [
        CACHE_DIRECTORY,
        CACHE_LOCK,
        COLLECTION_PROOF_DIRECTORY,
        COLLECTION_PROOF_LOCK,
        COLLECTION_PROOF_PUBLICATION,
        COLLECTION_PROOF_INTENT,
    ];
    let limit = MAX_PACKAGE_ENTRIES.saturating_sub(budget.entries)
        + usize::from(collection_root) * COLLECTION_STATE.len();
    for child in source
        .names(limit)
        .map_err(|error| budget.entry_scan_error(error))?
    {
        if collection_root
            && child
                .to_str()
                .is_some_and(|name| COLLECTION_STATE.contains(&name))
        {
            continue;
        }
        budget.entry()?;
        let child_relative = relative.join(&child);
        budget.path_bytes(&child_relative)?;
        if let Some(marker) = budget.marker_at(&child_relative) {
            marker.verify(source, child.as_os_str())?;
        }
        let metadata = source_entry(source, &child).map_err(|error| {
            if error.kind() == io::ErrorKind::InvalidData {
                io::Error::new(error.kind(), format!("User Skill {} attachment {} is a link or special file; cold synchronization accepts regular files and directories only; replace the attachment or exclude this package with .ignore", budget.marker.expect("native Skill marker").path.display(), child_relative.display()))
            } else { error }
        })?;
        if metadata.is_directory {
            let child_dir = std::sync::Arc::new(source.child(child.as_os_str())?);
            if child_dir.entry_metadata(Path::new(""))? != metadata {
                return Err(io::ErrorKind::InvalidData.into());
            }
            budget.queue(
                connection,
                BatchEntry::Directory {
                    path: child_relative.clone(),
                },
                QueuedSource {
                    parent: source.clone(),
                    name: child.clone(),
                    revision: metadata,
                    marker: false,
                },
                0,
            )?;
            copy_directory(connection, &child_dir, &child_relative, false, budget)?;
        } else if metadata.is_file {
            copy_file(connection, source, &child, &child_relative, budget)?;
        } else {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "Skill package contains a link or special file",
            ));
        }
    }
    source.verify()?;
    Ok(())
}

fn source_entry(
    source: &PackageDirectory,
    child: &Path,
) -> io::Result<rustx_confined_fs::FileMetadata> {
    let metadata = source.entry_metadata(child)?;
    if !metadata.is_directory && !metadata.is_file {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "Skill package contains a link or special file",
        ));
    }
    Ok(metadata)
}

fn copy_file(
    connection: &mut LocalConnection,
    source: &std::sync::Arc<PackageDirectory>,
    name: &Path,
    relative: &Path,
    budget: &mut CopyBudget<'_>,
) -> io::Result<()> {
    budget.path_bytes(relative)?;
    let marker = budget.marker_at(relative);
    let stale = || {
        if marker.is_some() {
            SkillMarkerChanged::io_error()
        } else {
            io::Error::new(io::ErrorKind::InvalidData, "Skill file changed during copy")
        }
    };
    let changed_if_missing = |error| {
        if marker.is_some() {
            SkillMarkerChanged::if_missing(error)
        } else {
            error
        }
    };
    let entry = source.entry_metadata(name).map_err(changed_if_missing)?;
    if !entry.is_file || marker.is_some_and(|marker| marker.revision != entry) {
        return Err(stale());
    }
    let mut file = source.file(name).map_err(changed_if_missing)?;
    if rustx_confined_fs::FileMetadata::of(&file)? != entry {
        return Err(stale());
    }
    let before = file.metadata()?;
    if !before.is_file() || before.len() != entry.size {
        return Err(stale());
    }
    let small = before.len() <= MAX_BATCH_BYTES as u64;
    if !small {
        budget.flush(connection)?;
    }
    budget.charge_file(before.len())?;
    if small {
        return queue_small_file(
            connection,
            &mut file,
            QueuedSource {
                parent: source.clone(),
                name: name.to_owned(),
                revision: entry,
                marker: marker.is_some(),
            },
            relative,
            before.mode() & 0o111 != 0,
            budget,
        );
    }
    budget.accepted(
        connection,
        &Request::BeginFile {
            path: relative.to_owned(),
            length: DecimalU64::new(before.len()),
            executable: before.mode() & 0o111 != 0,
        },
    )?;
    let mut offset = 0;
    let window = before
        .len()
        .saturating_add(1)
        .min(MAX_SKILL_CHUNK_BYTES as u64);
    let mut buffer = vec![0u8; usize::try_from(window).expect("Skill chunk fits usize")];
    loop {
        let count = read_skill_chunk(&mut file, &mut buffer, budget.signal, budget.deadline)?;
        if count == 0 {
            break;
        }
        if count as u64 > before.len().saturating_sub(offset) {
            return Err(stale());
        }
        budget.accepted(
            connection,
            &Request::Chunk {
                offset: DecimalU64::new(offset),
                data_base64: base64::engine::general_purpose::STANDARD.encode(&buffer[..count]),
            },
        )?;
        budget.flight.transferred(count as u64);
        offset += count as u64;
    }
    if offset != before.len()
        || file_stamp(&before) != file_stamp(&file.metadata()?)
        || source.entry_metadata(name).map_err(changed_if_missing)? != entry
    {
        return Err(stale());
    }
    budget.accepted(connection, &Request::EndFile)
}

fn queue_small_file(
    connection: &mut LocalConnection,
    file: &mut File,
    source: QueuedSource,
    relative: &Path,
    executable: bool,
    budget: &mut CopyBudget<'_>,
) -> io::Result<()> {
    let length = source.revision.size;
    let bytes = source.read_small_file(file, budget.signal, budget.deadline)?;
    budget.queue(
        connection,
        BatchEntry::File {
            path: relative.to_owned(),
            executable,
            data_base64: base64::engine::general_purpose::STANDARD.encode(&bytes),
        },
        source,
        length,
    )
}

fn read_skill_chunk(
    reader: &mut impl Read,
    buffer: &mut [u8],
    signal: &crate::runtime::CancellationSignal,
    deadline: Instant,
) -> io::Result<usize> {
    let mut filled = 0;
    while filled < buffer.len() {
        check_sync_budget(signal, deadline)?;
        match reader.read(&mut buffer[filled..]) {
            Ok(0) => break,
            Ok(count) => filled += count,
            Err(error) if error.kind() == io::ErrorKind::Interrupted => {}
            Err(error) => return Err(error),
        }
    }
    check_sync_budget(signal, deadline)?;
    Ok(filled)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::symlink;

    #[test]
    fn entry_count_diagnostics_agree_and_preserve_unrelated_errors() {
        let temporary = tempfile::tempdir().unwrap();
        let package = temporary.path().join("guide");
        std::fs::create_dir(&package).unwrap();
        for name in ["SKILL.md", "one", "two"] {
            std::fs::write(package.join(name), b"data").unwrap();
        }
        let directory = PackageDirectory::open(&package).unwrap();
        let marker = CapturedMarker {
            path: package.join("SKILL.md"),
            revision: directory.entry_metadata(Path::new("SKILL.md")).unwrap(),
        };
        let signal = crate::runtime::CancellationSignal::new();
        let flight = SyncFlight::new(signal.clone(), wire_deadline());
        let mut total = 0;
        let mut budget = CopyBudget {
            bytes: 0,
            entries: MAX_PACKAGE_ENTRIES - 2,
            total: &mut total,
            signal: &signal,
            deadline: wire_deadline(),
            flight: &flight,
            marker: Some(&marker),
            collection: temporary.path(),
            batch: EntryBatch::default(),
        };
        let scan = budget.entry_scan_error(directory.names(2).unwrap_err());
        budget.entries = MAX_PACKAGE_ENTRIES;
        let cumulative = budget.entry().unwrap_err();
        assert_eq!(scan.kind(), io::ErrorKind::FileTooLarge);
        assert_eq!(scan.to_string(), cumulative.to_string());
        let shared = FlightError::from_error(&scan, &signal).clone().into_error();
        assert_eq!(shared.kind(), scan.kind());
        assert_eq!(shared.to_string(), scan.to_string());
        assert_eq!(
            SkillColdCopyLimit::in_error(&shared).unwrap().marker(),
            marker.path
        );
        let message = scan.to_string();
        assert!(message.contains(marker.path.to_str().unwrap()));
        assert!(message.contains(&format!("{MAX_PACKAGE_ENTRIES} entries")));
        assert!(message.contains("including SKILL.md, files and directories"));
        assert!(message.contains("Host User Skills collection .ignore"));
        assert!(message.contains(temporary.path().join(".ignore").to_str().unwrap()));
        let filesystem = budget.entry_scan_error(io::Error::from_raw_os_error(libc::EFBIG));
        assert_eq!(filesystem.raw_os_error(), Some(libc::EFBIG));
        let denied = budget.entry_scan_error(io::Error::new(
            io::ErrorKind::PermissionDenied,
            "source denied",
        ));
        assert_eq!(denied.kind(), io::ErrorKind::PermissionDenied);
        assert_eq!(denied.to_string(), "source denied");
        assert!(SkillMarkerChanged::matches(
            &budget.entry_scan_error(SkillMarkerChanged::io_error())
        ));
        let unknown = budget.entry_scan_error(io::Error::other(
            rustx_execution_server::WriteOutcomeUnknown,
        ));
        assert!(
            unknown
                .get_ref()
                .unwrap()
                .is::<rustx_execution_server::WriteOutcomeUnknown>()
        );
    }

    #[test]
    fn root_package_correction_survives_shared_flight_error_cloning() {
        let collection = Path::new("/host/rustx/.agents/skills");
        let marker = collection.join("SKILL.md");
        let error = SkillColdCopyLimit::io_error(
            io::ErrorKind::FileTooLarge,
            marker.clone(),
            collection,
            "exceeds the active limit of 16384 entries",
        );
        let signal = crate::runtime::CancellationSignal::new();
        let restored = FlightError::from_error(&error, &signal)
            .clone()
            .into_error();
        assert_eq!(restored.to_string(), error.to_string());
        let limit = SkillColdCopyLimit::in_error(&restored).unwrap();
        assert_eq!(limit.marker(), marker);
        assert!(
            limit
                .correction()
                .starts_with("Move SKILL.md and its attachments")
        );
        assert!(
            limit
                .correction()
                .contains("or remove the oversized package from the collection")
        );
    }

    #[test]
    fn structural_path_diagnostics_measure_actual_depth_and_utf8_bytes() {
        use std::os::unix::ffi::OsStringExt as _;
        let temporary = tempfile::tempdir().unwrap();
        let directory = PackageDirectory::open(temporary.path()).unwrap();
        std::fs::write(temporary.path().join("SKILL.md"), b"marker").unwrap();
        let marker = CapturedMarker {
            path: temporary.path().join("SKILL.md"),
            revision: directory.entry_metadata(Path::new("SKILL.md")).unwrap(),
        };
        let signal = crate::runtime::CancellationSignal::new();
        let flight = SyncFlight::new(signal.clone(), wire_deadline());
        let mut total = 0;
        let budget = CopyBudget {
            bytes: 0,
            entries: 0,
            total: &mut total,
            signal: &signal,
            deadline: wire_deadline(),
            flight: &flight,
            marker: Some(&marker),
            collection: temporary.path(),
            batch: EntryBatch::default(),
        };
        let accepted = vec!["a"; MAX_PACKAGE_DEPTH].join("/");
        budget.path_bytes(Path::new(&accepted)).unwrap();
        let rejected = format!("{accepted}/leaf");
        let depth = budget.path_bytes(Path::new(&rejected)).unwrap_err();
        assert_eq!(depth.kind(), io::ErrorKind::InvalidInput);
        assert!(
            depth
                .to_string()
                .contains(&format!("{MAX_PACKAGE_DEPTH} components"))
        );
        assert!(depth.to_string().contains(&rejected));
        let component = format!("{}a", "é".repeat(63));
        let mut utf8 = vec![component; 32].join("/");
        utf8.push('a');
        assert_eq!(
            budget.path_bytes(Path::new(&utf8)).unwrap(),
            MAX_PACKAGE_PATH_BYTES
        );
        utf8.push('é');
        let length = budget.path_bytes(Path::new(&utf8)).unwrap_err();
        assert_eq!(length.kind(), io::ErrorKind::InvalidInput);
        assert!(
            length
                .to_string()
                .contains(&format!("{MAX_PACKAGE_PATH_BYTES} bytes"))
        );
        assert!(length.to_string().contains("UTF-8"));
        for error in [depth, length] {
            assert!(SkillColdCopyLimit::in_error(&error).is_some());
            let message = error.to_string();
            assert!(message.contains(marker.path.to_str().unwrap()));
            assert!(message.contains("Host User Skills collection .ignore"));
        }
        for invalid in [
            PathBuf::from("../outside"),
            PathBuf::from(std::ffi::OsString::from_vec(vec![0xff])),
        ] {
            let error = budget.path_bytes(&invalid).unwrap_err();
            assert_eq!(error.kind(), io::ErrorKind::InvalidInput);
            assert!(!error.to_string().contains(".ignore"));
        }
    }

    #[test]
    fn inclusive_batch_snapshot_preserves_full_limit_growth_and_truncation_checks() {
        use std::io::Seek as _;
        for marker in [false, true] {
            let temporary = tempfile::tempdir().unwrap();
            let name = PathBuf::from(if marker { "SKILL.md" } else { "asset" });
            let path = temporary.path().join(&name);
            let content = vec![b'x'; MAX_BATCH_BYTES];
            std::fs::write(&path, &content).unwrap();
            let parent = std::sync::Arc::new(PackageDirectory::open(temporary.path()).unwrap());
            let source = QueuedSource {
                revision: parent.entry_metadata(&name).unwrap(),
                parent,
                name,
                marker,
            };
            let mut file = File::open(&path).unwrap();
            let signal = crate::runtime::CancellationSignal::new();
            assert_eq!(
                source
                    .read_small_file(&mut file, &signal, wire_deadline())
                    .unwrap(),
                content
            );
            // The inclusive limit still allocates/reads its sentinel byte.
            std::fs::OpenOptions::new()
                .append(true)
                .open(&path)
                .unwrap()
                .write_all(b"y")
                .unwrap();
            file.rewind().unwrap();
            let grown = source
                .read_small_file(&mut file, &signal, wire_deadline())
                .unwrap_err();
            assert_eq!(grown.kind(), io::ErrorKind::InvalidData);
            assert_eq!(SkillMarkerChanged::matches(&grown), marker);
            std::fs::write(&path, &content[..MAX_BATCH_BYTES - 1]).unwrap();
            file.rewind().unwrap();
            let truncated = source
                .read_small_file(&mut file, &signal, wire_deadline())
                .unwrap_err();
            assert_eq!(truncated.kind(), io::ErrorKind::InvalidData);
            assert_eq!(SkillMarkerChanged::matches(&truncated), marker);
        }
    }

    #[test]
    fn queued_source_revision_checks_preserve_marker_and_attachment_drift_outcomes() {
        for marker in [false, true] {
            let temporary = tempfile::tempdir().unwrap();
            let parent = std::sync::Arc::new(PackageDirectory::open(temporary.path()).unwrap());
            let name = PathBuf::from(if marker { "SKILL.md" } else { "asset" });
            std::fs::write(temporary.path().join(&name), b"before").unwrap();
            let queued = QueuedSource {
                revision: parent.entry_metadata(&name).unwrap(),
                parent,
                name: name.clone(),
                marker,
            };
            queued.verify().unwrap();
            std::fs::write(temporary.path().join(name), b"changed after queueing").unwrap();
            let error = queued.verify().unwrap_err();
            assert_eq!(error.kind(), io::ErrorKind::InvalidData);
            assert_eq!(SkillMarkerChanged::matches(&error), marker);
        }
    }

    #[test]
    fn pending_batch_checks_each_shared_limit_before_accepting_the_next_entry() {
        let mut batch = EntryBatch::default();
        assert!(batch.fits(MAX_BATCH_PATH_BYTES, MAX_BATCH_BYTES as u64));
        batch.path_bytes = MAX_BATCH_PATH_BYTES - 1;
        batch.bytes = MAX_BATCH_BYTES as u64 - 1;
        assert!(batch.fits(1, 1));
        assert!(!batch.fits(2, 0));
        assert!(!batch.fits(0, 2));
        batch.entries = vec![
            BatchEntry::Directory {
                path: "assets".into()
            };
            MAX_BATCH_ENTRIES
        ];
        assert!(!batch.fits(0, 0));
    }

    #[test]
    fn queued_bytes_cannot_overbook_the_remaining_transfer_window() {
        let temporary = tempfile::tempdir().unwrap();
        let path = temporary.path().join("SKILL.md");
        std::fs::write(&path, b"marker").unwrap();
        let directory = PackageDirectory::open(temporary.path()).unwrap();
        let marker = CapturedMarker {
            path,
            revision: directory.entry_metadata(Path::new("SKILL.md")).unwrap(),
        };
        let signal = crate::runtime::CancellationSignal::new();
        let flight = SyncFlight::new(signal.clone(), wire_deadline());
        flight.state.lock().unwrap().transfer_remaining = 10;
        let mut total = 7;
        let mut budget = CopyBudget {
            bytes: 7,
            entries: 0,
            total: &mut total,
            signal: &signal,
            deadline: wire_deadline(),
            flight: &flight,
            marker: Some(&marker),
            collection: temporary.path(),
            batch: EntryBatch {
                bytes: 7,
                ..EntryBatch::default()
            },
        };
        let transfer_error = budget.charge_file(4).unwrap_err();
        assert_eq!(transfer_error.kind(), io::ErrorKind::FileTooLarge);
        assert!(transfer_error.to_string().contains("batch transfer limit"));
        assert!(SkillColdCopyLimit::in_error(&transfer_error).is_some());
        assert_eq!(budget.bytes, 7);
        assert_eq!(*budget.total, 7);
        budget.charge_file(3).unwrap();
        assert_eq!(budget.bytes, 10);
        assert_eq!(*budget.total, 10);
        assert_eq!(flight.transfer_remaining(), 10);

        let package_error = budget.charge_file(MAX_SKILL_BYTES).unwrap_err();
        assert!(
            package_error
                .to_string()
                .contains(&MAX_SKILL_BYTES.to_string())
        );
        assert!(
            package_error
                .to_string()
                .contains("per-package payload limit")
        );
        assert!(SkillColdCopyLimit::in_error(&package_error).is_some());
        budget.bytes = 0;
        *budget.total = MAX_SYNC_BYTES;
        let bind_error = budget.charge_file(1).unwrap_err();
        assert!(bind_error.to_string().contains(&MAX_SYNC_BYTES.to_string()));
        assert!(bind_error.to_string().contains("batch payload limit"));
        assert!(SkillColdCopyLimit::in_error(&bind_error).is_some());
    }

    #[test]
    fn skill_chunk_fills_short_reads_and_preserves_the_eof_tail() {
        struct ShortReads {
            content: io::Cursor<Vec<u8>>,
            calls: usize,
        }
        impl Read for ShortReads {
            fn read(&mut self, buffer: &mut [u8]) -> io::Result<usize> {
                self.calls += 1;
                if self.calls == 2 {
                    return Err(io::ErrorKind::Interrupted.into());
                }
                let count = buffer.len().min(8191);
                self.content.read(&mut buffer[..count])
            }
        }
        let mut source = ShortReads {
            content: io::Cursor::new(vec![b'x'; MAX_SKILL_CHUNK_BYTES + 37]),
            calls: 0,
        };
        let mut buffer = vec![0u8; MAX_SKILL_CHUNK_BYTES];
        let signal = crate::runtime::CancellationSignal::new();
        assert_eq!(
            read_skill_chunk(&mut source, &mut buffer, &signal, wire_deadline()).unwrap(),
            MAX_SKILL_CHUNK_BYTES
        );
        assert!(buffer.iter().all(|&byte| byte == b'x'));
        // The next bounded read retains any extra bytes beyond an initially
        // advertised whole window so copy_file can still detect growth.
        assert_eq!(
            read_skill_chunk(&mut source, &mut buffer, &signal, wire_deadline()).unwrap(),
            37
        );
        assert_eq!(
            read_skill_chunk(&mut source, &mut buffer, &signal, wire_deadline()).unwrap(),
            0
        );
        assert!(source.calls > 2);
        let calls = source.calls;
        assert_eq!(
            read_skill_chunk(&mut source, &mut buffer, &signal, Instant::now())
                .unwrap_err()
                .kind(),
            io::ErrorKind::TimedOut
        );
        signal.cancel();
        assert_eq!(
            read_skill_chunk(&mut source, &mut buffer, &signal, wire_deadline())
                .unwrap_err()
                .kind(),
            io::ErrorKind::Interrupted
        );
        assert_eq!(source.calls, calls);
    }

    #[test]
    fn held_capture_obeys_absolute_deadline_and_keeps_one_physical_owner() {
        for sync_unresolved in [false, true] {
            let flights = std::sync::Arc::new(SyncFlights::default());
            let owner_flights = flights.clone();
            let temp = tempfile::tempdir().unwrap();
            let capture = crate::skills::package::capture_user_skills(
                &temp.path().join("missing"),
                &crate::runtime::CancellationSignal::new(),
            )
            .unwrap();
            let (entered, started) = std::sync::mpsc::channel();
            let (release, released) = std::sync::mpsc::channel();
            let key = Path::new("/home/held-read");
            let cutoff = Instant::now() + std::time::Duration::from_millis(100);
            let owner = std::thread::spawn(move || {
                owner_flights.run(
                    key,
                    &crate::runtime::CancellationSignal::new(),
                    cutoff,
                    move |flight| {
                        flight.state.lock().unwrap().sync_unresolved = sync_unresolved;
                        entered.send(()).unwrap();
                        released.recv().unwrap();
                        // Simulate a filesystem read completing after the timeout,
                        // even if it could not observe cancellation while parked.
                        Ok(UserSkillSync {
                            collection: "/late".into(),
                            paths: BTreeMap::new(),
                            capture,
                            lease: None,
                        })
                    },
                )
            });
            started.recv().unwrap();
            let flight = flights.active.lock().unwrap().get(key).unwrap().clone();
            let error = owner.join().unwrap().err().unwrap();
            assert!(Instant::now() < cutoff + std::time::Duration::from_secs(2));
            assert_eq!(
                error.kind(),
                if sync_unresolved {
                    io::ErrorKind::Other
                } else {
                    io::ErrorKind::TimedOut
                }
            );
            assert_eq!(
                error.get_ref().is_some_and(
                    <dyn std::error::Error + Send + Sync>::is::<
                        rustx_execution_server::WriteOutcomeUnknown,
                    >
                ),
                sync_unresolved
            );
            assert_eq!(flights.active.lock().unwrap().len(), 1);
            let refused = flight.begin_mutation().unwrap_err();
            assert_eq!(
                refused.kind(),
                if sync_unresolved {
                    io::ErrorKind::Other
                } else {
                    io::ErrorKind::TimedOut
                }
            );
            assert_eq!(
                flight.state.lock().unwrap().sync_unresolved,
                sync_unresolved
            );
            let error = flights
                .run(
                    key,
                    &crate::runtime::CancellationSignal::new(),
                    wire_deadline(),
                    |_| panic!("an unsettled worker cannot be replaced"),
                )
                .err()
                .unwrap();
            assert_eq!(
                error.kind(),
                if sync_unresolved {
                    io::ErrorKind::Other
                } else {
                    io::ErrorKind::TimedOut
                }
            );
            release.send(()).unwrap();
            let done = wire_deadline();
            while !flights.active.lock().unwrap().is_empty() {
                assert!(Instant::now() < done);
                std::thread::yield_now();
            }
            assert!(
                flight
                    .state
                    .lock()
                    .unwrap()
                    .result
                    .as_ref()
                    .unwrap()
                    .is_err()
            );
        }
    }

    #[test]
    fn cancelled_caller_preserves_unknown_while_mutation_is_unsettled() {
        let flights = std::sync::Arc::new(SyncFlights::default());
        let worker_flights = flights.clone();
        let signal = crate::runtime::CancellationSignal::new();
        let owner_signal = signal.clone();
        let (entered, started) = std::sync::mpsc::channel();
        let (release, released) = std::sync::mpsc::channel();
        let key = Path::new("/home/held-mutation");
        let owner = std::thread::spawn(move || {
            worker_flights.run(key, &owner_signal, wire_deadline(), move |flight| {
                flight.begin_mutation()?;
                entered.send(()).unwrap();
                released.recv().unwrap();
                crate::package_io::check_cancelled(&flight.signal)?;
                panic!("cancelled physical operation must not publish readiness")
            })
        });
        started.recv().unwrap();
        signal.cancel();
        let error = owner.join().unwrap().err().unwrap();
        assert!(
            error
                .get_ref()
                .unwrap()
                .is::<rustx_execution_server::WriteOutcomeUnknown>()
        );
        assert_eq!(flights.active.lock().unwrap().len(), 1);
        release.send(()).unwrap();
        let done = wire_deadline();
        while !flights.active.lock().unwrap().is_empty() {
            assert!(Instant::now() < done);
            std::thread::yield_now();
        }
    }

    #[test]
    fn acknowledged_busy_refusal_and_end_sync_have_no_outstanding_mutation() {
        for acknowledged in ["busy", "refused", "ended"] {
            for cancel in [false, true] {
                let flights = std::sync::Arc::new(SyncFlights::default());
                let worker_flights = flights.clone();
                let signal = crate::runtime::CancellationSignal::new();
                let owner_signal = signal.clone();
                let (entered, backoff) = std::sync::mpsc::channel();
                let (release, released) = std::sync::mpsc::channel();
                let key = Path::new("/home/resolved-sync");
                let deadline = if cancel {
                    wire_deadline()
                } else {
                    Instant::now() + std::time::Duration::from_millis(500)
                };
                let owner = std::thread::spawn(move || {
                    worker_flights.run(key, &owner_signal, deadline, move |flight| {
                        match acknowledged {
                            "busy" => assert_eq!(
                                flight.begin_sync_exchange(|| Ok(Reply::Busy))?,
                                Reply::Busy
                            ),
                            "refused" => assert_eq!(
                                flight
                                    .begin_sync_exchange(|| Err(
                                        io::ErrorKind::PermissionDenied.into()
                                    ))
                                    .unwrap_err()
                                    .kind(),
                                io::ErrorKind::PermissionDenied
                            ),
                            "ended" => {
                                assert_eq!(
                                    flight.begin_sync_exchange(|| Ok(Reply::SyncStarted))?,
                                    Reply::SyncStarted
                                );
                                flight.resolve_sync();
                            }
                            _ => unreachable!(),
                        }
                        // Hold the acknowledged Busy retry backoff, or the final
                        // return after a known refusal/proven EndSync, unresolved.
                        entered.send(()).unwrap();
                        released.recv().unwrap();
                        check_sync_budget(&flight.signal, deadline)?;
                        panic!("cancelled or expired flight must refuse further work")
                    })
                });
                backoff
                    .recv_timeout(std::time::Duration::from_secs(2))
                    .unwrap();
                let flight = flights.active.lock().unwrap().get(key).unwrap().clone();
                assert!(!flight.state.lock().unwrap().sync_unresolved);
                if cancel {
                    signal.cancel();
                }
                let error = owner.join().unwrap().err().unwrap();
                assert_eq!(
                    error.kind(),
                    if cancel {
                        io::ErrorKind::Interrupted
                    } else {
                        io::ErrorKind::TimedOut
                    },
                    "{acknowledged}"
                );
                assert!(!error.get_ref().is_some_and(
                    <dyn std::error::Error + Send + Sync>::is::<
                        rustx_execution_server::WriteOutcomeUnknown,
                    >
                ));
                assert_eq!(flights.active.lock().unwrap().len(), 1);
                assert_eq!(
                    flight.begin_mutation().unwrap_err().kind(),
                    if cancel {
                        io::ErrorKind::Interrupted
                    } else {
                        io::ErrorKind::TimedOut
                    }
                );
                assert!(!flight.state.lock().unwrap().sync_unresolved);
                release.send(()).unwrap();
                let done = wire_deadline();
                while !flights.active.lock().unwrap().is_empty() {
                    assert!(Instant::now() < done);
                    std::thread::yield_now();
                }
            }
        }
    }

    #[test]
    fn withheld_begin_sync_reply_preserves_unknown_on_cutoff_and_cancellation() {
        for cancel in [false, true] {
            let flights = std::sync::Arc::new(SyncFlights::default());
            let worker_flights = flights.clone();
            let signal = crate::runtime::CancellationSignal::new();
            let owner_signal = signal.clone();
            let (entered, in_exchange) = std::sync::mpsc::channel();
            let (reply, withheld) = std::sync::mpsc::channel();
            let key = Path::new("/home/withheld-begin-sync");
            let deadline = if cancel {
                wire_deadline()
            } else {
                Instant::now() + std::time::Duration::from_millis(500)
            };
            let owner = std::thread::spawn(move || {
                worker_flights.run(key, &owner_signal, deadline, move |flight| {
                    flight.begin_sync_exchange(|| {
                        entered.send(()).unwrap();
                        withheld.recv().unwrap();
                        Ok(Reply::SyncStarted)
                    })?;
                    flight.resolve_sync();
                    check_sync_budget(&flight.signal, deadline)?;
                    panic!("late reply cannot publish readiness")
                })
            });
            in_exchange
                .recv_timeout(std::time::Duration::from_secs(2))
                .unwrap();
            assert!(
                flights
                    .active
                    .lock()
                    .unwrap()
                    .get(key)
                    .unwrap()
                    .state
                    .lock()
                    .unwrap()
                    .sync_unresolved
            );
            if cancel {
                signal.cancel();
            }
            let error = owner.join().unwrap().err().unwrap();
            assert!(
                error
                    .get_ref()
                    .unwrap()
                    .is::<rustx_execution_server::WriteOutcomeUnknown>()
            );
            assert_eq!(flights.active.lock().unwrap().len(), 1);
            reply.send(()).unwrap();
            let done = wire_deadline();
            while !flights.active.lock().unwrap().is_empty() {
                assert!(Instant::now() < done);
                std::thread::yield_now();
            }
        }
    }

    #[test]
    fn marker_refresh_is_bounded_and_retries_actual_revisions() {
        let signal = crate::runtime::CancellationSignal::new();
        let mut attempts = 0;
        let result: io::Result<()> = with_marker_refresh(&signal, wire_deadline(), || {
            attempts += 1;
            Err(SkillMarkerChanged::io_error())
        });
        assert!(SkillMarkerChanged::matches(&result.unwrap_err()));
        assert_eq!(attempts, 4);

        let mut attempts = 0;
        let value = with_marker_refresh(&signal, wire_deadline(), || {
            attempts += 1;
            if attempts == 1 {
                Err(SkillMarkerChanged::io_error())
            } else {
                Ok("new revision")
            }
        })
        .unwrap();
        assert_eq!(value, "new revision");
        assert_eq!(attempts, 2);
    }

    #[test]
    fn optional_collection_proof_obstructions_fall_back_without_removing_entries() {
        use std::os::unix::fs::DirBuilderExt as _;
        let signal = crate::runtime::CancellationSignal::new();
        for name in [
            COLLECTION_PROOF_LOCK,
            COLLECTION_PROOF_INTENT,
            COLLECTION_PROOF_MARKER,
        ] {
            for kind in ["directory", "fifo", "symlink"] {
                let temp = tempfile::tempdir().unwrap();
                let collection = PackageDirectory::open(temp.path()).unwrap();
                let parent = if name == COLLECTION_PROOF_MARKER {
                    let stage = temp.path().join(COLLECTION_PROOF_DIRECTORY);
                    std::fs::DirBuilder::new()
                        .mode(0o700)
                        .create(&stage)
                        .unwrap();
                    std::fs::OpenOptions::new()
                        .write(true)
                        .create_new(true)
                        .mode(0o600)
                        .open(temp.path().join(COLLECTION_PROOF_INTENT))
                        .unwrap();
                    stage
                } else {
                    temp.path().to_owned()
                };
                let obstruction = parent.join(name);
                match kind {
                    "directory" => std::fs::create_dir(&obstruction).unwrap(),
                    "fifo" => {
                        nix::unistd::mkfifo(&obstruction, nix::sys::stat::Mode::S_IRUSR).unwrap();
                    }
                    "symlink" => symlink(temp.path().join("missing"), &obstruction).unwrap(),
                    _ => unreachable!(),
                }
                assert!(
                    collection_proof_directory(&collection, &signal, wire_deadline())
                        .unwrap()
                        .is_none(),
                    "{name}: {kind}"
                );
                assert!(std::fs::symlink_metadata(&obstruction).is_ok());
            }
        }
    }

    #[test]
    fn unavailable_authority_publication_uses_process_identity_and_malformed_owner_fails_closed() {
        let temp = tempfile::tempdir().unwrap();
        let root = PackageDirectory::open(temp.path()).unwrap();
        for error in [
            rustix::io::Errno::NOSYS,
            rustix::io::Errno::INVAL,
            rustix::io::Errno::ROFS,
            rustix::io::Errno::NOTSUP,
            rustix::io::Errno::OPNOTSUPP,
            rustix::io::Errno::ACCESS,
            rustix::io::Errno::PERM,
        ] {
            assert_eq!(
                authority_publication(&root, Err(error)).unwrap(),
                process_authority()
            );
        }
        assert!(!temp.path().join(AUTHORITY_FILE).exists());
        std::fs::write(temp.path().join(AUTHORITY_FILE), b"invalid owner").unwrap();
        assert!(authority_publication(&root, Err(rustix::io::Errno::EXIST)).is_err());
    }

    #[test]
    fn uncancelled_follower_replaces_a_cancelled_leader() {
        let flights = SyncFlights::default();
        let key = Path::new("/home/cancelled-leader");
        let leader_signal = crate::runtime::CancellationSignal::new();
        let follower_signal = crate::runtime::CancellationSignal::new();
        let temp = tempfile::tempdir().unwrap();
        let capture = crate::skills::package::capture_user_skills(
            &temp.path().join("missing"),
            &follower_signal,
        )
        .unwrap();
        let (entered, started) = std::sync::mpsc::channel();
        let (release, released) = std::sync::mpsc::channel();
        let deadline = wire_deadline();
        std::thread::scope(|scope| {
            let leader_flights = &flights;
            let leader_cancellation = &leader_signal;
            let leader = scope.spawn(move || {
                leader_flights.run(key, leader_cancellation, deadline, move |flight| {
                    entered.send(()).unwrap();
                    released.recv().unwrap();
                    crate::package_io::check_cancelled(&flight.signal)?;
                    panic!("leader must observe its cancellation")
                })
            });
            started.recv().unwrap();
            let follower = scope.spawn(|| {
                flights.run(key, &follower_signal, deadline, move |_| {
                    Ok(UserSkillSync {
                        collection: "/client/refreshed".into(),
                        paths: BTreeMap::new(),
                        capture,
                        lease: None,
                    })
                })
            });
            while flights
                .active
                .lock()
                .unwrap()
                .get(key)
                .unwrap()
                .waiters
                .load(std::sync::atomic::Ordering::SeqCst)
                == 0
            {
                assert!(Instant::now() < deadline);
                std::thread::yield_now();
            }
            leader_signal.cancel();
            release.send(()).unwrap();
            assert_eq!(
                leader.join().unwrap().err().unwrap().kind(),
                io::ErrorKind::Interrupted
            );
            assert_eq!(
                follower.join().unwrap().unwrap().collection,
                Path::new("/client/refreshed")
            );
        });
        assert!(flights.active.lock().unwrap().is_empty());
    }

    #[test]
    fn extra_collection_proof_recovers_after_interrupted_initialization() {
        use std::os::unix::fs::DirBuilderExt as _;

        let signal = crate::runtime::CancellationSignal::new();
        for cut in 0..=4 {
            let temp = tempfile::tempdir().unwrap();
            let collection = PackageDirectory::open(temp.path()).unwrap();
            let intent = temp.path().join(COLLECTION_PROOF_INTENT);
            let stage = temp.path().join(COLLECTION_PROOF_DIRECTORY);
            let publication = temp.path().join(COLLECTION_PROOF_PUBLICATION);
            std::fs::OpenOptions::new()
                .write(true)
                .create_new(true)
                .mode(0o600)
                .open(&intent)
                .unwrap();
            if cut >= 1 {
                std::fs::DirBuilder::new()
                    .mode(0o700)
                    .create(&stage)
                    .unwrap();
            }
            if cut >= 2 {
                let mut marker = std::fs::OpenOptions::new()
                    .write(true)
                    .create_new(true)
                    .mode(0o600)
                    .open(stage.join(COLLECTION_PROOF_MARKER))
                    .unwrap();
                if cut == 2 {
                    marker.write_all(b"partial").unwrap();
                } else {
                    marker.write_all(COLLECTION_PROOF_MARKER_CONTENT).unwrap();
                }
            }
            if cut == 4 {
                std::fs::OpenOptions::new()
                    .write(true)
                    .create_new(true)
                    .mode(0o600)
                    .open(&publication)
                    .unwrap();
            }
            let directory = collection_proof_directory(&collection, &signal, wire_deadline())
                .unwrap()
                .unwrap();
            assert_eq!(
                std::fs::read(stage.join(COLLECTION_PROOF_MARKER)).unwrap(),
                COLLECTION_PROOF_MARKER_CONTENT
            );
            assert_eq!(std::fs::metadata(&publication).unwrap().len(), 0);
            // A reopened shared collection can issue the fresh probe used
            // when its device differs from the already-proved User root.
            let (probe, expected) = new_probe(&directory).unwrap().unwrap();
            let bytes = std::fs::read(stage.join(&probe.name)).unwrap();
            assert_eq!(
                expected.digest,
                Sha256Hex::from_digest(Sha256::digest(bytes).into())
            );
        }
    }

    #[test]
    fn collection_proof_does_not_adopt_unknown_final_or_stage_directories() {
        let signal = crate::runtime::CancellationSignal::new();
        for reserved_name in [COLLECTION_PROOF_PUBLICATION, COLLECTION_PROOF_DIRECTORY] {
            let temp = tempfile::tempdir().unwrap();
            let collection = PackageDirectory::open(temp.path()).unwrap();
            let reserved = temp.path().join(reserved_name);
            std::fs::create_dir(&reserved).unwrap();
            std::fs::write(reserved.join("personal.txt"), b"keep").unwrap();
            assert!(
                collection_proof_directory(&collection, &signal, wire_deadline())
                    .unwrap()
                    .is_none()
            );
            assert_eq!(
                std::fs::read(reserved.join("personal.txt")).unwrap(),
                b"keep"
            );
            assert!(!reserved.join(COLLECTION_PROOF_MARKER).exists());
        }
    }

    #[test]
    fn standing_authorities_are_distinct_stable_and_malformed_files_fail_closed() {
        use std::os::unix::fs::PermissionsExt as _;
        let temp = tempfile::tempdir().unwrap();
        let first = temp.path().join("first");
        let second = temp.path().join("second");
        std::fs::create_dir(&first).unwrap();
        std::fs::create_dir(&second).unwrap();
        let one = standing_root_authority(&first).unwrap();
        let two = standing_root_authority(&second).unwrap();
        assert_ne!(one, two);
        assert_eq!(one, standing_root_authority(&first).unwrap());
        assert_eq!(
            std::fs::metadata(first.join(AUTHORITY_FILE))
                .unwrap()
                .permissions()
                .mode()
                & 0o777,
            0o600
        );
        std::fs::write(first.join(AUTHORITY_FILE), b"malformed").unwrap();
        assert!(standing_root_authority(&first).is_err());
    }

    #[test]
    fn concurrent_authority_initialization_publishes_one_complete_identity() {
        let temp = tempfile::tempdir().unwrap();
        let barrier = std::sync::Barrier::new(3);
        std::thread::scope(|scope| {
            let first = scope.spawn(|| {
                barrier.wait();
                standing_root_authority(temp.path()).unwrap()
            });
            let second = scope.spawn(|| {
                barrier.wait();
                standing_root_authority(temp.path()).unwrap()
            });
            barrier.wait();
            assert_eq!(first.join().unwrap(), second.join().unwrap());
        });
    }

    #[test]
    fn read_only_standing_root_uses_process_identity_without_creating_a_file() {
        use std::os::unix::fs::PermissionsExt as _;
        if nix::unistd::geteuid().is_root() {
            return;
        }
        let temp = tempfile::tempdir().unwrap();
        std::fs::set_permissions(temp.path(), std::fs::Permissions::from_mode(0o500)).unwrap();
        assert_eq!(
            standing_root_authority(temp.path()).unwrap(),
            process_authority()
        );
        assert!(!temp.path().join(AUTHORITY_FILE).exists());
        std::fs::set_permissions(temp.path(), std::fs::Permissions::from_mode(0o700)).unwrap();
    }

    #[test]
    fn concurrent_same_target_joins_one_capture_and_later_refresh_runs_again() {
        use std::sync::atomic::{AtomicUsize, Ordering};
        let flights = std::sync::Arc::new(SyncFlights::default());
        let captures = std::sync::Arc::new(AtomicUsize::new(0));
        let directory = tempfile::tempdir().unwrap();
        let capture = crate::skills::package::capture_user_skills(
            &directory.path().join("missing"),
            &crate::runtime::CancellationSignal::new(),
        )
        .unwrap();
        let key = PathBuf::from("/home/example");
        let (entered, started) = std::sync::mpsc::channel();
        let (release, released) = std::sync::mpsc::channel();
        let deadline = Instant::now() + std::time::Duration::from_secs(5);
        std::thread::scope(|scope| {
            let owner_flights = flights.clone();
            let owner_key = key.clone();
            let owner_captures = captures.clone();
            let owner_capture = capture.clone();
            let owner = scope.spawn(move || {
                owner_flights.run(
                    &owner_key,
                    &crate::runtime::CancellationSignal::new(),
                    deadline,
                    move |_| {
                        owner_captures.fetch_add(1, Ordering::SeqCst);
                        entered.send(()).unwrap();
                        released.recv().unwrap();
                        Ok(UserSkillSync {
                            collection: "/client/rustx/.agents/skills".into(),
                            paths: BTreeMap::new(),
                            capture: owner_capture,
                            lease: None,
                        })
                    },
                )
            });
            started.recv().unwrap();
            let waiter = scope.spawn(|| {
                flights.run(
                    &key,
                    &crate::runtime::CancellationSignal::new(),
                    deadline,
                    |_| panic!("concurrent caller must join"),
                )
            });
            let cancel_signal = crate::runtime::CancellationSignal::new();
            let wait_signal = cancel_signal.clone();
            let cancelled_flights = flights.clone();
            let cancelled_key = key.clone();
            let cancelled = scope.spawn(move || {
                cancelled_flights.run(&cancelled_key, &wait_signal, deadline, |_| {
                    panic!("cancelled caller must join")
                })
            });
            loop {
                let joined = flights
                    .active
                    .lock()
                    .unwrap()
                    .get(&key)
                    .unwrap()
                    .waiters
                    .load(Ordering::SeqCst)
                    >= 2;
                if joined {
                    break;
                }
                assert!(Instant::now() < deadline);
                std::thread::yield_now();
            }
            cancel_signal.cancel();
            assert!(cancelled.join().unwrap().is_err());
            release.send(()).unwrap();
            assert_eq!(
                owner.join().unwrap().unwrap().collection,
                waiter.join().unwrap().unwrap().collection
            );
        });
        assert_eq!(captures.load(Ordering::SeqCst), 1);
        let next_captures = captures.clone();
        flights
            .run(
                &key,
                &crate::runtime::CancellationSignal::new(),
                deadline,
                move |_| {
                    next_captures.fetch_add(1, Ordering::SeqCst);
                    Ok(UserSkillSync {
                        collection: "/next".into(),
                        paths: BTreeMap::new(),
                        capture,
                        lease: None,
                    })
                },
            )
            .unwrap();
        assert_eq!(captures.load(Ordering::SeqCst), 2);
    }

    #[test]
    fn source_tree_rejects_links_and_fifos_but_accepts_collection_package_links() {
        let temporary = tempfile::tempdir().unwrap();
        let package = temporary.path().join("actual");
        std::fs::create_dir(&package).unwrap();
        std::fs::write(package.join("SKILL.md"), b"instructions").unwrap();
        let collection_link = temporary.path().join("offered");
        symlink(&package, &collection_link).unwrap();
        let marker = collection_link.join("SKILL.md");
        let (root, name) = marker_source(&marker, true).unwrap();
        let captured = CapturedMarker {
            path: marker.clone(),
            revision: root.entry_metadata(Path::new(&name)).unwrap(),
        };
        assert_eq!(
            marker_digest(
                &root,
                &name,
                &crate::runtime::CancellationSignal::new(),
                wire_deadline()
            )
            .unwrap(),
            Some(Sha256Hex::of(b"instructions"))
        );
        let cancelled = crate::runtime::CancellationSignal::new();
        cancelled.cancel();
        assert!(marker_digest(&root, &name, &cancelled, wire_deadline()).is_err());
        symlink(temporary.path(), package.join("outside-link")).unwrap();
        assert!(source_entry(&root, Path::new("outside-link")).is_err());
        nix::unistd::mkfifo(&package.join("pipe"), nix::sys::stat::Mode::S_IRUSR).unwrap();
        assert!(source_entry(&root, Path::new("pipe")).is_err());
        std::fs::remove_file(package.join("SKILL.md")).unwrap();
        symlink(temporary.path().join("outside"), package.join("SKILL.md")).unwrap();
        assert!(
            marker_digest(
                &root,
                &name,
                &crate::runtime::CancellationSignal::new(),
                wire_deadline()
            )
            .is_err()
        );
        let rejected = captured.verify(&root, &name).unwrap_err();
        assert_eq!(rejected.kind(), io::ErrorKind::InvalidData);
        assert!(!SkillMarkerChanged::matches(&rejected));
    }

    #[test]
    fn package_boundaries_roll_full_transfer_batches_without_resetting_the_flight() {
        let signal = crate::runtime::CancellationSignal::new();
        let flight = SyncFlight::new(signal, wire_deadline());
        let mut total = 0;
        for _ in 0..2 {
            flight.reserve_package(&mut total);
            charge_retained(&mut total, MAX_SKILL_BYTES).unwrap();
            flight.transferred(MAX_SKILL_BYTES);
        }
        assert_eq!(total, MAX_SYNC_BYTES);
        assert_eq!(flight.transfer_remaining(), 0);
        flight.reserve_package(&mut total);
        assert_eq!(flight.transfer_remaining(), MAX_SYNC_BYTES);
        charge_retained(&mut total, 1).unwrap();
        assert_eq!(total, 1);
        assert!(charge_retained(&mut total, MAX_SKILL_BYTES + 1).is_err());
    }
}
