//! The Session-owned artifact store.
//!
//! M5 implements the smallest conversation/runtime-owned artifact store
//! used by Tool-generated semantic artifacts and their bounded App Server read
//! presentation: opaque monotonic [`ArtifactId`] allocation and local filesystem
//! storage outside the model workspace. Managed text spill has its separate owner. The mapping from `ArtifactId` to physical path stays internal;
//! [`FileReference`](rustx_types::message::content::FileReference) remains the
//! model/runtime reference. Session-owned roots survive cold reopen and are
//! removed by Session deletion. Existing artifact files are never truncated.
//! Failed producers leave their ordinal reserved. Only checked integer exhaustion
//! or a real storage error can prevent a subsequent allocation.

#[cfg(test)]
mod integrity_tests;
pub mod seal;

#[cfg(test)]
thread_local! {
    pub(crate) static RANGE_BODY_BYTES: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

use nix::fcntl::{Flock, FlockArg};
use std::fs::File;
use std::io::{Read, Write};
use std::os::unix::fs::OpenOptionsExt;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use rustx_identity::{ArtifactId, ConversationId};

/// An artifact store failure.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ArtifactError {
    /// The artifact root cannot be created.
    RootUnavailable(String),
    /// No further ordinal is representable.
    IdentityExhausted,
    /// The artifact cannot be written.
    WriteFailed(String),
}

impl core::fmt::Display for ArtifactError {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        match self {
            Self::RootUnavailable(message) => write!(f, "artifact root unavailable: {message}"),
            Self::IdentityExhausted => f.write_str("artifact identity overflow"),
            Self::WriteFailed(message) => write!(f, "artifact write failed: {message}"),
        }
    }
}

impl std::error::Error for ArtifactError {}

/// The synchronized allocation state of one artifact store.
#[derive(Debug)]
struct ArtifactStoreState {
    next: u64,
}

/// A handle to the artifact store with a Conversation's write identity.
///
/// # Panics
///
/// Panics only if the allocation lock is poisoned, which would mean a
/// previous operation panicked while holding the lock.
///
/// All operations are synchronous and bounded: allocation happens under one
/// small mutex critical section, and writes append through an opened file
/// handle obtained from the store. The store is cheaply cloneable and shared
/// by foreground executors and detached background runners of one
/// conversation.
#[derive(Clone, Debug)]
pub struct ArtifactStore {
    lifecycle: Option<Arc<dyn crate::sqlite::OwnershipLock>>,
    conversation_id: ConversationId,
    root: PathBuf,
    state: Arc<Mutex<ArtifactStoreState>>,
}

impl ArtifactStore {
    #[must_use]
    pub fn with_lifecycle(mut self, access: Option<Arc<dyn crate::sqlite::OwnershipLock>>) -> Self {
        self.lifecycle = access;
        self
    }

    /// The synchronized allocation state.
    fn state(&self) -> std::sync::MutexGuard<'_, ArtifactStoreState> {
        self.state
            .lock()
            .expect("artifact store allocation lock poisoned")
    }

    /// Creates the conversation artifact store rooted at `root`.
    ///
    /// The root directory is created when missing. The caller is responsible
    /// for placing the artifact root outside the model workspace.
    ///
    /// # Errors
    ///
    /// Returns [`ArtifactError::RootUnavailable`] when the root cannot be
    /// created.
    pub fn new(
        conversation_id: ConversationId,
        root: impl AsRef<Path>,
    ) -> Result<Self, ArtifactError> {
        let root = root.as_ref().to_path_buf();
        std::fs::create_dir_all(&root).map_err(|error| {
            ArtifactError::RootUnavailable(format!("{}: {error}", root.display()))
        })?;
        let mut next = 0;
        for entry in std::fs::read_dir(&root)
            .map_err(|_| ArtifactError::RootUnavailable("cannot enumerate artifacts".into()))?
        {
            let entry = entry
                .map_err(|_| ArtifactError::RootUnavailable("cannot enumerate artifact".into()))?;
            if let Some(value) = entry
                .file_name()
                .to_str()
                .and_then(|name| name.strip_prefix("artifact_"))
                .and_then(|name| {
                    name.strip_suffix(".bin")
                        .or_else(|| name.strip_suffix(".reserved"))
                        .or_else(|| name.strip_suffix(".owner"))
                })
                .and_then(|name| name.parse::<u64>().ok())
            {
                next = next.max(value);
            }
        }
        Ok(Self {
            lifecycle: None,
            conversation_id,
            root,
            state: Arc::new(Mutex::new(ArtifactStoreState { next })),
        })
    }

    /// Location of the shared bytes for a Session database.
    #[must_use]
    pub fn session_root(database: &Path) -> PathBuf {
        database.with_file_name("artifacts")
    }

    /// Present objects are outside the ordinary artifact lookup. Only a
    /// committed delivery in the owning Conversation authorizes their bytes.
    #[must_use]
    pub fn delivery_root(artifacts: &Path) -> PathBuf {
        artifacts.join("deliveries")
    }

    /// Retain the Session allocation while a delivery writer is in flight.
    /// # Errors
    /// Fails when the private delivery directory is unavailable.
    pub fn delivery_store(&self) -> Result<Self, ArtifactError> {
        Self::new(
            self.conversation_id.clone(),
            Self::delivery_root(&self.root),
        )
        .map(|store| store.with_lifecycle(self.lifecycle.clone()))
    }

    /// The conversation this handle attributes new artifacts to.
    #[must_use]
    pub fn conversation_id(&self) -> &ConversationId {
        &self.conversation_id
    }

    /// The artifact root directory.
    #[must_use]
    pub fn root(&self) -> &Path {
        &self.root
    }

    /// Allocates one opaque monotonic artifact id.
    ///
    /// Reservations survive failed syncs, abandoned writers and cold reopen.
    /// # Errors
    /// Fails on ordinal overflow or when a reservation cannot be persisted.
    pub fn create_artifact(&self) -> Result<ArtifactId, ArtifactError> {
        let mut state = self.state();
        loop {
            let next = state
                .next
                .checked_add(1)
                .ok_or(ArtifactError::IdentityExhausted)?;
            let id = ArtifactId::new(format!("artifact_{next}"));
            let file = File::options()
                .create_new(true)
                .write(true)
                .open(self.root.join(format!("{id}.reserved")));
            match file {
                Ok(file) => {
                    // Consume the identity even if a later durability barrier fails.
                    state.next = next;
                    let persist = || -> std::io::Result<()> {
                        let mut owner = File::options()
                            .create_new(true)
                            .write(true)
                            .open(self.root.join(format!("{id}.owner")))?;
                        owner.write_all(self.conversation_id.as_str().as_bytes())?;
                        owner.sync_all()?;
                        file.sync_all()?;
                        File::open(&self.root)?.sync_all()
                    };
                    persist().map_err(|_| {
                        ArtifactError::WriteFailed("artifact reservation failed".into())
                    })?;
                    return Ok(id);
                }
                Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => {
                    // Another handle sharing the Session directory consumed this slot.
                    state.next = next;
                }
                Err(_) => {
                    return Err(ArtifactError::WriteFailed(
                        "artifact reservation failed".into(),
                    ));
                }
            }
        }
    }

    /// Opens a write handle for streaming bytes into an allocated artifact.
    ///
    /// The physical path mapping is internal to the store; executors only
    /// ever hold an [`ArtifactId`] and a writer.
    ///
    /// # Errors
    ///
    /// Returns [`ArtifactError::WriteFailed`] when the artifact file cannot
    /// be opened.
    ///
    /// # Panics
    ///
    /// Panics only if the store lock is poisoned, which would mean a
    /// previous operation panicked while holding the lock.
    pub fn open_writer(&self, id: &ArtifactId) -> Result<ArtifactWriter, ArtifactError> {
        self.open_writer_inner(
            id,
            #[cfg(test)]
            || {},
            #[cfg(test)]
            || {},
        )
    }

    fn open_writer_inner(
        &self,
        id: &ArtifactId,
        #[cfg(test)] before_ownership: impl FnOnce(),
        #[cfg(test)] after_publication: impl FnOnce(),
    ) -> Result<ArtifactWriter, ArtifactError> {
        validate_id(id)?;
        #[cfg(test)]
        before_ownership();
        // Writer admission precedes publication of bytes. Readers open .bin
        // BEFORE consulting this reservation, so they cannot lock a reservation
        // whose writer has not yet published bytes. No reader can defeat admission.
        let reservation = File::options()
            .read(true)
            .write(true)
            .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
            .open(self.root.join(format!("{}.reserved", id.as_str())))
            .map_err(|_| ArtifactError::WriteFailed("artifact reservation unavailable".into()))?;
        let reservation = Flock::lock(reservation, FlockArg::LockExclusiveNonblock)
            .map_err(|(_, error)| ArtifactError::WriteFailed(error.to_string()))?;
        let metadata = reservation
            .metadata()
            .map_err(|error| ArtifactError::WriteFailed(error.to_string()))?;
        if !metadata.is_file() || metadata.len() != 0 {
            return Err(ArtifactError::WriteFailed(
                "artifact reservation already contains settlement evidence".into(),
            ));
        }
        let path = self.path_of(id);
        let file = File::options()
            .create_new(true)
            .read(true)
            .write(true)
            .open(&path)
            .map_err(|error| ArtifactError::WriteFailed(format!("{}: {error}", path.display())))?;
        #[cfg(test)]
        after_publication();
        Ok(ArtifactWriter {
            root: self.root.clone(),
            file,
            reservation,
            _lifecycle: self.lifecycle.clone(),
        })
    }

    /// Visit one byte file at a time. Active or abandoned writers have no seal.
    pub fn visit_archive(
        root: &Path,
        check: impl Fn() -> std::io::Result<()>,
        mut visit: impl FnMut(&ArtifactId, Option<&seal::Seal>) -> std::io::Result<()>,
    ) -> std::io::Result<usize> {
        let mut count = 0usize;
        for entry in std::fs::read_dir(root)? {
            check()?;
            let entry = entry?;
            let name = entry.file_name();
            let Some(id) = name.to_str().and_then(|s| s.strip_suffix(".bin")) else {
                continue;
            };
            if !id.starts_with("artifact_") {
                continue;
            }
            let id = ArtifactId::new(id);
            validate_id(&id).map_err(std::io::Error::other)?;
            let reader = Self::open_archive_reader(root, &id).ok();
            visit(&id, reader.as_ref().map(|reader| &reader.seal))?;
            count = count
                .checked_add(1)
                .ok_or_else(|| std::io::Error::other("artifact count overflow"))?;
        }
        Ok(count)
    }

    /// Open existing durable bytes without a presentation-size limit.
    /// The caller reads bounded chunks and retains the Conversation allocation.
    /// Shared admission excludes native writers; it does not authenticate bytes
    /// against external filesystem writes. Frozen readers own that evidence.
    /// # Errors
    /// Invalid identities, symlinks, missing bytes and non-files fail explicitly.
    pub fn open_archive_reader(
        root: &Path,
        id: &ArtifactId,
    ) -> std::io::Result<ArtifactReadHandle> {
        validate_id(id).map_err(std::io::Error::other)?;
        let file = File::options()
            .read(true)
            .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
            .open(root.join(format!("{}.bin", id.as_str())))?;
        // Never acquire reservation ownership without an already-published byte
        // file. Its publication proves writer-exclusive ownership came first.
        let reservation = File::options()
            .read(true)
            .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
            .open(root.join(format!("{}.reserved", id.as_str())))?;
        let reservation = Flock::lock(reservation, FlockArg::LockSharedNonblock)
            .map_err(|(_, error)| std::io::Error::other(error.to_string()))?;
        let metadata = file.metadata()?;
        if !metadata.is_file() {
            return Err(std::io::Error::other("artifact is not a regular file"));
        }
        let seal = seal::Seal::read(&reservation, metadata.len())?;
        Ok(ArtifactReadHandle {
            file,
            len: seal.length,
            seal,
            reservation,
        })
    }

    /// Copy one immutable original into a fresh destination, one sealed chunk at a time.
    pub fn copy_from(&self, source: &Self, id: &ArtifactId) -> std::io::Result<ArtifactId> {
        let mut reader = Self::open_archive_reader(source.root(), id)?;
        #[cfg(test)]
        let source_id = id;
        let id = self.create_artifact().map_err(std::io::Error::other)?;
        let mut writer = self.open_writer(&id).map_err(std::io::Error::other)?;
        let expected = reader.len;
        let mut verification = reader.verification();
        let mut buffer = vec![0; seal::CHUNK];
        let mut offset = 0;
        while offset < expected {
            let length =
                usize::try_from((expected - offset).min(65_536)).map_err(std::io::Error::other)?;
            reader.read_exact(&mut buffer[..length])?;
            #[cfg(test)]
            integrity_tests::copy_read(source.root(), source_id.as_str(), offset);
            reader.verify_chunk(&mut verification, offset, &buffer[..length])?;
            #[cfg(test)]
            integrity_tests::copy_verified(source.root(), source_id.as_str(), offset);
            writer.write_all(&buffer[..length])?;
            offset += u64::try_from(length).map_err(std::io::Error::other)?;
        }
        reader.finish_verification(verification)?;
        writer
            .finish_copy(&reader.seal)
            .map_err(std::io::Error::other)?;
        Ok(id)
    }

    /// Assemble a small inline payload for bounded image/preview consumers.
    /// # Errors
    /// Missing, invalid, non-regular or oversized artifacts are refused.
    pub fn read_bounded(&self, id: &ArtifactId) -> Result<Vec<u8>, ArtifactError> {
        Self::read_bounded_from(&self.root, id)
    }

    /// Read bytes admitted for one agent through the agent-scoped endpoint.
    pub fn open_owned_reader(
        root: &Path,
        conversation: &ConversationId,
        id: &ArtifactId,
    ) -> Result<ArtifactReadHandle, ArtifactError> {
        validate_id(id)?;
        let owner = File::options()
            .read(true)
            .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
            .open(root.join(format!("{id}.owner")));
        let mut actual = Vec::new();
        let expected = conversation.as_str().as_bytes();
        owner
            .and_then(|file| {
                file.take(expected.len() as u64 + 1)
                    .read_to_end(&mut actual)
            })
            .ok()
            .filter(|_| actual == expected)
            .ok_or_else(|| ArtifactError::RootUnavailable("artifact owner unavailable".into()))?;
        Self::open_archive_reader(root, id)
            .map_err(|e| ArtifactError::RootUnavailable(e.to_string()))
    }

    fn read_bounded_from(root: &Path, id: &ArtifactId) -> Result<Vec<u8>, ArtifactError> {
        Self::open_archive_reader(root, id)
            .and_then(ArtifactReadHandle::read_inline)
            .map_err(|e| ArtifactError::RootUnavailable(e.to_string()))
    }

    /// Publish one bounded byte payload. Never replaces an existing artifact.
    /// # Errors
    /// Oversized content, allocation and durable write failures are returned.
    pub fn put_bounded(&self, bytes: &[u8]) -> Result<ArtifactId, ArtifactError> {
        if bytes.len() > ARTIFACT_INLINE_MAX {
            return Err(ArtifactError::WriteFailed(
                "artifact exceeds write limit".into(),
            ));
        }
        let id = self.create_artifact()?;
        let mut writer = self.open_writer(&id)?;
        writer
            .write_all(bytes)
            .map_err(|_| ArtifactError::WriteFailed("artifact write failed".into()))?;
        writer.finish()?;
        Ok(id)
    }

    /// The physical path of an allocated artifact.
    fn path_of(&self, id: &ArtifactId) -> PathBuf {
        self.root.join(format!("{}.bin", id.as_str()))
    }
}

/// In-memory budget for small image and preview consumers only.
pub const ARTIFACT_INLINE_MAX: usize = 256 * 1024;

fn validate_id(id: &ArtifactId) -> Result<(), ArtifactError> {
    if id
        .as_str()
        .strip_prefix("artifact_")
        .and_then(|value| value.parse::<u64>().ok())
        .is_none()
    {
        return Err(ArtifactError::WriteFailed(
            "invalid artifact identity".into(),
        ));
    }
    Ok(())
}

/// A streaming writer bound to one artifact file.
///
/// Writing appends bytes. Only [`Self::finish`] durably settles the bytes and
/// publishes their native integrity evidence; dropping a writer abandons it.
pub struct ArtifactWriter {
    root: PathBuf,
    _lifecycle: Option<Arc<dyn crate::sqlite::OwnershipLock>>,
    file: File,
    reservation: Flock<File>,
}

impl ArtifactWriter {
    /// Durably settle bytes and integrity evidence under the original reservation.
    /// # Errors
    /// Returns a write failure if any byte/evidence write or durability barrier fails.
    /// An error gives no successful settlement receipt. Dropping without calling
    /// finish abandons the writer and does not settle it.
    pub fn finish(mut self) -> Result<(), ArtifactError> {
        seal::settle(&mut self.file, &self.reservation, &self.root, None)
            .map_err(|error| ArtifactError::WriteFailed(error.to_string()))
    }

    // A copied Original must retain the source seal, not certify a changed
    // destination as new content during its final durability pass.
    fn finish_copy(mut self, original: &seal::Seal) -> Result<(), ArtifactError> {
        seal::settle(
            &mut self.file,
            &self.reservation,
            &self.root,
            Some(original),
        )
        .map_err(|error| ArtifactError::WriteFailed(error.to_string()))
    }
}

impl Write for ArtifactWriter {
    fn write(&mut self, buffer: &[u8]) -> std::io::Result<usize> {
        self.file.write(buffer)
    }

    fn flush(&mut self) -> std::io::Result<()> {
        self.file.flush()
    }
}

/// A settled, append-immutable artifact. An active native writer is refused.
/// Native writers are exclusive for their whole lifetime; `create_new` prevents
/// reopening a settled identity for mutation. Paths remain private to the store.
pub struct ArtifactReadHandle {
    pub file: File,
    pub reservation: Flock<File>,
    pub seal: seal::Seal,
    pub len: u64,
}
impl ArtifactReadHandle {
    /// Stable identity of the sealed length and ordered chunk digests.
    #[must_use]
    pub fn version(&self) -> String {
        use std::fmt::Write as _;
        self.seal
            .digest()
            .iter()
            .fold(String::with_capacity(64), |mut s, byte| {
                let _ = write!(s, "{byte:02x}");
                s
            })
    }

    /// Read only the requested span, authenticating the containing native chunks.
    /// An exact EOF offset yields an empty page. No allocation follows total size.
    pub fn read_range(&self, offset: u64, limit: usize) -> std::io::Result<Vec<u8>> {
        use std::os::unix::fs::FileExt;
        if offset > self.len || !(1..=seal::CHUNK).contains(&limit) {
            return Err(std::io::Error::other("invalid artifact range"));
        }
        let size = usize::try_from((self.len - offset).min(limit as u64))
            .map_err(std::io::Error::other)?;
        let mut bytes = Vec::with_capacity(size);
        let mut buffer = vec![0; seal::CHUNK];
        let chunk = seal::CHUNK as u64;
        let mut start = offset - offset % chunk;
        while bytes.len() < size {
            let count =
                usize::try_from((self.len - start).min(chunk)).map_err(std::io::Error::other)?;
            self.file.read_exact_at(&mut buffer[..count], start)?;
            #[cfg(test)]
            RANGE_BODY_BYTES.with(|total| total.set(total.get() + count));
            self.seal
                .verify_range_chunk(&self.reservation, start, &buffer[..count])?;
            let from =
                usize::try_from(offset.saturating_sub(start)).map_err(std::io::Error::other)?;
            let take = (size - bytes.len()).min(count - from);
            bytes.extend_from_slice(&buffer[from..from + take]);
            start += count as u64;
        }
        if self.len == 0 {
            self.seal.check_complete(self.verification())?;
        }
        if self.file.metadata()?.len() != self.len {
            return Err(std::io::Error::other("settled artifact length changed"));
        }
        Ok(bytes)
    }

    /// Stream the exact authenticated buffers. Only a successful return proves completion.
    pub fn stream_verified(
        mut self,
        mut emit: impl FnMut(&[u8]) -> std::io::Result<()>,
    ) -> std::io::Result<()> {
        let mut verification = self.verification();
        let mut buffer = vec![0; seal::CHUNK];
        let mut offset = 0;
        while offset < self.len {
            let count = usize::try_from((self.len - offset).min(seal::CHUNK as u64))
                .map_err(std::io::Error::other)?;
            self.read_exact(&mut buffer[..count])?;
            self.verify_chunk(&mut verification, offset, &buffer[..count])?;
            emit(&buffer[..count])?;
            offset += count as u64;
        }
        self.finish_verification(verification)
    }

    pub fn read_inline(self) -> std::io::Result<Vec<u8>> {
        if self.len > ARTIFACT_INLINE_MAX as u64 {
            return Err(std::io::Error::other(
                "artifact exceeds inline preview budget",
            ));
        }
        let mut bytes =
            Vec::with_capacity(usize::try_from(self.len).map_err(std::io::Error::other)?);
        self.stream_verified(|chunk| {
            bytes.extend_from_slice(chunk);
            Ok(())
        })?;
        Ok(bytes)
    }

    #[must_use]
    pub fn verification(&self) -> seal::Verification {
        self.seal.verification()
    }
    pub fn verify_chunk(
        &self,
        verification: &mut seal::Verification,
        offset: u64,
        bytes: &[u8],
    ) -> std::io::Result<[u8; 32]> {
        self.seal
            .verify(&self.reservation, verification, offset, bytes)
    }
    pub fn finish_verification(&mut self, verification: seal::Verification) -> std::io::Result<()> {
        let mut extra = [0];
        if self.file.read(&mut extra)? != 0 || self.file.metadata()?.len() != self.len {
            return Err(std::io::Error::other("settled artifact length changed"));
        }
        self.seal.check_complete(verification)
    }
}
impl Read for ArtifactReadHandle {
    fn read(&mut self, buffer: &mut [u8]) -> std::io::Result<usize> {
        self.file.read(buffer)
    }
}

impl std::io::Seek for ArtifactReadHandle {
    fn seek(&mut self, position: std::io::SeekFrom) -> std::io::Result<u64> {
        std::io::Seek::seek(&mut self.file, position)
    }
}

#[cfg(test)]
mod tests {
    use super::{ArtifactError, ArtifactStore};
    use rustx_identity::ConversationId;
    use std::io::Write;

    #[test]
    fn archive_reader_cannot_steal_writer_admission_at_publication() {
        let dir = tempfile::tempdir().unwrap();
        let store = ArtifactStore::new(ConversationId::generate(), dir.path()).unwrap();
        let id = store.create_artifact().unwrap();
        std::thread::scope(|scope| {
            let (reached, boundary) = std::sync::mpsc::sync_channel(0);
            let (release, proceed) = std::sync::mpsc::sync_channel(0);
            let writer_store = store.clone();
            let writer_id = id.clone();
            let writing = scope.spawn(move || {
                let mut writer = writer_store
                    .open_writer_inner(
                        &writer_id,
                        || {
                            reached.send(()).unwrap();
                            proceed.recv().unwrap();
                        },
                        || {
                            reached.send(()).unwrap();
                            proceed.recv().unwrap();
                        },
                    )
                    .unwrap();
                writer.write_all(b"legitimate execution succeeds").unwrap();
                writer.finish().unwrap();
            });
            // Identity is durable; writer is parked just before admission. A
            // reader must not acquire a reservation lock while bytes are absent.
            boundary.recv().unwrap();
            assert!(ArtifactStore::open_archive_reader(dir.path(), &id).is_err());
            assert_eq!(
                ArtifactStore::visit_archive(dir.path(), || Ok(()), |_, _| unreachable!()).unwrap(),
                0
            );
            release.send(()).unwrap();
            // Exactly the old dangerous boundary: .bin is now visible and
            // open_writer has not returned. The reservation is already exclusive.
            boundary.recv().unwrap();
            assert!(store.path_of(&id).is_file());
            assert!(ArtifactStore::open_archive_reader(dir.path(), &id).is_err());
            assert_eq!(
                ArtifactStore::visit_archive(
                    dir.path(),
                    || Ok(()),
                    |key, seal| {
                        assert_eq!(key, &id);
                        assert!(seal.is_none());
                        Ok(())
                    }
                )
                .unwrap(),
                1
            );
            release.send(()).unwrap();
            writing.join().unwrap();
        });
        let mut reader = ArtifactStore::open_archive_reader(dir.path(), &id).unwrap();
        let mut bytes = Vec::new();
        std::io::Read::read_to_end(&mut reader, &mut bytes).unwrap();
        assert_eq!(bytes, b"legitimate execution succeeds");
    }

    #[test]
    fn cold_reopen_preserves_bytes_and_never_overwrites() {
        let dir = tempfile::tempdir().unwrap();
        let store = ArtifactStore::new(
            ConversationId::new("conv_559aead0-8264-7579-8d39-09718cdd05ab"),
            &dir,
        )
        .unwrap();
        let id = store.put_bounded(b"canonical attachment").unwrap();
        let reserved = store.create_artifact().unwrap();
        drop(store);
        let reopened = ArtifactStore::new(
            ConversationId::new("conv_559aead0-8264-7579-8d39-09718cdd05ab"),
            &dir,
        )
        .unwrap();
        let next = reopened.put_bounded(b"new attachment").unwrap();
        assert_ne!(id, next);
        assert_ne!(reserved, next);
        assert_eq!(reopened.read_bounded(&id).unwrap(), b"canonical attachment");
        assert!(reopened.open_writer(&id).is_err());
        assert_eq!(reopened.read_bounded(&id).unwrap(), b"canonical attachment");
        let other = tempfile::tempdir().unwrap();
        let other = ArtifactStore::new(
            ConversationId::new("conv_df7e70e5-0215-74f4-834b-bee64a9e3789"),
            other.path(),
        )
        .unwrap();
        assert!(other.read_bounded(&id).is_err());
    }

    #[test]
    fn inline_reads_reject_paths_missing_symlinks_and_oversize() {
        use rustx_identity::ArtifactId;
        let dir = tempfile::tempdir().unwrap();
        let store = ArtifactStore::new(
            ConversationId::new("conv_559aead0-8264-7579-8d39-09718cdd05ab"),
            &dir,
        )
        .unwrap();
        assert!(store.read_bounded(&ArtifactId::new("../secret")).is_err());
        assert!(store.read_bounded(&ArtifactId::new("artifact_99")).is_err());
        assert!(
            store
                .put_bounded(&vec![0; super::ARTIFACT_INLINE_MAX + 1])
                .is_err()
        );
        let id = store
            .put_bounded(&vec![0; super::ARTIFACT_INLINE_MAX])
            .unwrap();
        assert_eq!(
            store.read_bounded(&id).unwrap().len(),
            super::ARTIFACT_INLINE_MAX
        );
        let oversized = store.create_artifact().unwrap();
        let mut writer = store.open_writer(&oversized).unwrap();
        writer
            .write_all(&vec![0; super::ARTIFACT_INLINE_MAX + 1])
            .unwrap();
        writer.finish().unwrap();
        assert!(store.read_bounded(&oversized).is_err());
        std::os::unix::fs::symlink(store.path_of(&id), dir.path().join("artifact_99.bin")).unwrap();
        assert!(store.read_bounded(&ArtifactId::new("artifact_99")).is_err());
    }

    #[test]
    fn allocation_is_monotonic_and_deterministic() {
        let dir = tempfile::tempdir().expect("temp dir");
        let store = ArtifactStore::new(
            ConversationId::new("conv_36524fd8-f674-7fc2-8125-06d01fee0e18"),
            &dir,
        )
        .expect("store");
        assert_eq!(
            store.create_artifact().expect("first").as_str(),
            "artifact_1"
        );
        assert_eq!(
            store.create_artifact().expect("second").as_str(),
            "artifact_2"
        );
        assert_eq!(
            store.create_artifact().expect("third").as_str(),
            "artifact_3"
        );
    }

    #[test]
    fn allocation_and_enumeration_survive_failed_reservations_and_cold_reopen() {
        let dir = tempfile::tempdir().unwrap();
        let conversation = ConversationId::generate();
        let store = ArtifactStore::new(conversation.clone(), &dir).unwrap();
        for ordinal in 1..=257u64 {
            let id = store.put_bounded(&ordinal.to_le_bytes()).unwrap();
            assert_eq!(id.as_str(), format!("artifact_{ordinal}"));
        }
        let abandoned = store.create_artifact().unwrap();
        std::fs::create_dir(store.path_of(&abandoned)).unwrap();
        assert!(store.open_writer(&abandoned).is_err());
        std::fs::remove_dir(store.path_of(&abandoned)).unwrap();
        drop(store);
        let store = ArtifactStore::new(conversation, &dir).unwrap();
        assert_eq!(store.put_bounded(b"next").unwrap().as_str(), "artifact_259");
        assert_eq!(
            ArtifactStore::visit_archive(
                store.root(),
                || Ok(()),
                |id, seal| {
                    assert!(seal.is_some());
                    let ordinal = id.as_str()[9..].parse::<u64>().unwrap();
                    if ordinal <= 257 {
                        assert_eq!(store.read_bounded(id).unwrap(), ordinal.to_le_bytes());
                    }
                    Ok(())
                }
            )
            .unwrap(),
            258
        );
        assert!(
            ArtifactStore::visit_archive(
                store.root(),
                || Ok(()),
                |_, _| Err(std::io::Error::other("cancelled"))
            )
            .is_err()
        );
    }

    #[test]
    fn owned_ranges_and_verified_stream_recover_large_original_or_fail_closed() {
        use std::os::unix::fs::FileExt as _;
        let dir = tempfile::tempdir().unwrap();
        let owner = ConversationId::generate();
        let store = ArtifactStore::new(owner.clone(), &dir).unwrap();
        let id = store.create_artifact().unwrap();
        let bytes: Vec<_> = (0..1_048_579usize)
            .map(|i| u8::try_from(i % 251).unwrap())
            .collect();
        let mut writer = store.open_writer(&id).unwrap();
        writer.write_all(&bytes).unwrap();
        let open = || ArtifactStore::open_owned_reader(dir.path(), &owner, &id);
        assert!(open().is_err());
        writer.finish().unwrap();
        assert!(
            ArtifactStore::open_owned_reader(dir.path(), &ConversationId::generate(), &id).is_err()
        );
        let file = open().unwrap();
        assert_eq!(file.read_range(65535, 3).unwrap(), bytes[65535..65538]);
        assert_eq!(file.read_range(file.len, 1).unwrap(), Vec::<u8>::new());
        assert!(file.read_range(file.len + 1, 1).is_err());
        assert!(file.read_range(0, 0).is_err());
        assert!(file.read_range(0, 65537).is_err());
        let mut offset = 0;
        file.stream_verified(|chunk| {
            assert!(chunk.len() <= 65536);
            assert_eq!(chunk, &bytes[offset..offset + chunk.len()]);
            offset += chunk.len();
            Ok(())
        })
        .unwrap();
        assert_eq!(offset, bytes.len());
        let mut calls = 0;
        assert!(
            open()
                .unwrap()
                .stream_verified(|_| {
                    calls += 1;
                    Err(std::io::Error::other("cancelled"))
                })
                .is_err()
        );
        assert_eq!(calls, 1);
        let file = open().unwrap();
        std::fs::OpenOptions::new()
            .write(true)
            .open(store.path_of(&id))
            .unwrap()
            .write_all_at(b"!", 65536)
            .unwrap();
        assert!(file.read_range(65535, 3).is_err());
        assert!(file.stream_verified(|_| Ok(())).is_err());
        let cached = open().unwrap();
        assert_eq!(cached.read_range(0, 1).unwrap(), &bytes[..1]);
        // Changing an unrelated digest invalidates proof even for the first page.
        std::fs::OpenOptions::new()
            .write(true)
            .open(dir.path().join(format!("{id}.reserved")))
            .unwrap()
            .write_all_at(&[0; 32], 64 + 32)
            .unwrap();
        assert!(cached.read_range(0, 1).is_err());
        assert!(open().unwrap().read_range(0, 1).is_err());
    }

    #[test]
    fn allocation_fails_without_wrap_at_ordinal_exhaustion() {
        for suffix in ["bin", "reserved", "owner"] {
            let dir = tempfile::tempdir().unwrap();
            std::fs::write(
                dir.path().join(format!("artifact_{}.{suffix}", u64::MAX)),
                b"",
            )
            .unwrap();
            let store = ArtifactStore::new(ConversationId::generate(), &dir).unwrap();
            assert_eq!(
                store.create_artifact(),
                Err(ArtifactError::IdentityExhausted)
            );
            assert_eq!(std::fs::read_dir(store.root()).unwrap().count(), 1);
        }
    }

    #[test]
    fn reservation_creation_failure_does_not_advance_but_existing_reservation_does() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("artifacts");
        let store = ArtifactStore::new(
            ConversationId::new("conv_559aead0-8264-7579-8d39-09718cdd05ab"),
            &root,
        )
        .unwrap();
        std::fs::remove_dir(&root).unwrap();
        assert!(store.create_artifact().is_err());
        assert_eq!(store.state().next, 0);
        std::fs::create_dir(&root).unwrap();
        std::fs::write(root.join("artifact_1.reserved"), b"").unwrap();
        assert_eq!(store.create_artifact().unwrap().as_str(), "artifact_2");
        assert_eq!(store.state().next, 2, "the existing slot stays reserved");
    }

    #[test]
    fn written_bytes_are_retained_verbatim() {
        let dir = tempfile::tempdir().expect("temp dir");
        let store = ArtifactStore::new(
            ConversationId::new("conv_36524fd8-f674-7fc2-8125-06d01fee0e18"),
            &dir,
        )
        .expect("store");
        let id = store.create_artifact().expect("allocate");
        let mut writer = store.open_writer(&id).expect("open");
        writer.write_all(b"hello\n").expect("write");
        writer.write_all(&[0xff, 0x00, b'x']).expect("write");
        writer.finish().unwrap();
        let path = store.path_of(&id);
        let bytes = std::fs::read(&path).expect("read artifact");
        assert_eq!(bytes, b"hello\n\xff\x00x");
    }
}
