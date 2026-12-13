//! Client-owned physical storage for bounded transfers of text and binary output.

use std::{
    collections::HashMap,
    io::{self, Read},
    path::Path,
    sync::{Arc, Mutex, TryLockError},
    time::{Duration, Instant},
};

use rusqlite::{Connection, OptionalExtension as _, params};
use rustx_confined_fs::PackageDirectory;
use rustx_execution_protocol::{
    Admission, MAX_RAW_CHUNK_BYTES,
    process::OperationId,
    save::{
        CandidateId, Cleanup, ConversationId, Locator, MAX_ACTIVE_SAVES, Readability,
        SAVE_DIRECTORY_PREFIX, SaveCapture, SaveCode, SaveKey, SaveOwner, SaveReply, SaveRequest,
        SaveStorage, SealRecord,
    },
};
use sha2::{Digest, Sha256};

use crate::bash_capture::{CaptureFile, Captures};

/// One small terminal fact per Save operation, retained for this binding.
/// The optional locator index supports cold reads without retaining a file
/// descriptor, the chunk machine, or its physical capture permit.
struct Retired(Connection);

impl Retired {
    fn new() -> rusqlite::Result<Self> {
        // A private, disk-backed temporary database, like the Process/MCP
        // identity index. Its owner spans reconnects within this generation.
        let db = Connection::open("")?;
        db.execute_batch("CREATE TABLE saves(id BLOB PRIMARY KEY, locator TEXT UNIQUE, receipt BLOB NOT NULL, identity TEXT) WITHOUT ROWID")?;
        Ok(Self(db))
    }

    fn insert(&self, reply: &SaveReply, identity: Option<&str>) -> io::Result<()> {
        let (key, locator) = match reply {
            SaveReply::Published { key, locator, .. } => (key, Some(locator.as_str())),
            SaveReply::Aborted { key, .. } => (key, None),
            _ => return Err(io::ErrorKind::InvalidInput.into()),
        };
        let bytes = serde_json::to_vec(reply).map_err(io::Error::other)?;
        self.0
            .execute(
                "INSERT INTO saves VALUES(?,?,?,?)",
                params![
                    key.owner.operation.as_u128().to_be_bytes(),
                    locator,
                    bytes,
                    identity
                ],
            )
            .map_err(io::Error::other)?;
        Ok(())
    }

    fn get(&self, operation: OperationId) -> io::Result<Option<SaveReply>> {
        let bytes: Option<Vec<u8>> = self
            .0
            .query_row(
                "SELECT receipt FROM saves WHERE id=?",
                [operation.as_u128().to_be_bytes()],
                |row| row.get(0),
            )
            .optional()
            .map_err(io::Error::other)?;
        bytes
            .map(|bytes| serde_json::from_slice(&bytes).map_err(io::Error::other))
            .transpose()
    }

    fn published(&self, locator: &Locator) -> io::Result<(SaveReply, String)> {
        let (bytes, identity): (Vec<u8>, String) = self
            .0
            .query_row(
                "SELECT receipt, identity FROM saves WHERE locator=?",
                [locator.as_str()],
                |row| Ok((row.get(0)?, row.get(1)?)),
            )
            .optional()
            .map_err(io::Error::other)?
            .ok_or(io::ErrorKind::NotFound)?;
        Ok((
            serde_json::from_slice(&bytes).map_err(io::Error::other)?,
            identity,
        ))
    }

    fn cleanup(&self, files: &Captures) -> io::Result<()> {
        use std::os::unix::fs::MetadataExt as _;
        // Revocation and final shutdown can both close the same registry.
        // Walk the locator index one row at a time so each verified unlink
        // can retire its own obligation, even when another file fails.
        let mut next = self
            .0
            .prepare(
                "SELECT locator, receipt, identity FROM saves
                 WHERE locator > ? ORDER BY locator LIMIT 1",
            )
            .map_err(io::Error::other)?;
        let mut forget = self
            .0
            .prepare("DELETE FROM saves WHERE locator = ?")
            .map_err(io::Error::other)?;
        let mut cursor = String::new();
        let mut clean = true;
        while let Some((locator, bytes, identity)) = next
            .query_row([&cursor], |row| {
                Ok((
                    row.get::<_, String>(0)?,
                    row.get::<_, Vec<u8>>(1)?,
                    row.get::<_, String>(2)?,
                ))
            })
            .optional()
            .map_err(io::Error::other)?
        {
            cursor = locator;
            let SaveReply::Published { key, locator, .. } =
                serde_json::from_slice(&bytes).map_err(io::Error::other)?
            else {
                return Err(io::ErrorKind::InvalidData.into());
            };
            if locator.as_str() != cursor || !locator.belongs_to(key.owner.operation) {
                return Err(io::ErrorKind::InvalidData.into());
            }
            let removed = files.with_retired(&locator, &identity, |root, name, file| {
                if file.metadata()?.nlink() != 1 {
                    return Err(io::ErrorKind::InvalidData.into());
                }
                rustix::fs::unlinkat(root.descriptor(), name, rustix::fs::AtFlags::empty())?;
                if file.metadata()?.nlink() != 0 {
                    return Err(io::ErrorKind::InvalidData.into());
                }
                Ok(())
            });
            if removed.is_err() || !matches!(forget.execute([&cursor]), Ok(1)) {
                clean = false;
            }
        }
        if clean {
            Ok(())
        } else {
            Err(io::Error::other("Save cleanup unconfirmed"))
        }
    }
}

pub(crate) struct Saves {
    admission: Admission,
    files: Captures,
    entries: HashMap<OperationId, Entry>,
    retired: Option<Retired>,
    closed: bool,
}

struct Entry {
    key: SaveKey,
    capture: SaveCapture,
    storage: Storage,
}

struct Storage {
    file: Option<Arc<CaptureFile>>,
    published: Option<(Locator, SealRecord)>,
}

impl Saves {
    pub(crate) fn new(admission: Admission) -> Self {
        Self {
            admission,
            files: Captures::with_capacity(SAVE_DIRECTORY_PREFIX, MAX_ACTIVE_SAVES),
            entries: HashMap::new(),
            retired: Retired::new()
                .map_err(|error| tracing::error!(%error, "Save identity index unavailable"))
                .ok(),
            closed: false,
        }
    }

    pub(super) fn reap_expired(&mut self, now: Instant) {
        if self.closed {
            return;
        }
        let Some(retired) = &self.retired else { return };
        self.entries.retain(|_, entry| {
            // Only an indexed receipt commits the publication. On a failed
            // index write the staged file is still ours to reap after idle.
            if !entry.capture.deadline_passed(now) {
                return true;
            }
            let key = entry.key.clone();
            let cleanup = entry.storage.remove();
            !matches!(cleanup, Cleanup::Removed | Cleanup::AlreadyRemoved)
                || retired
                    .insert(&SaveReply::Aborted { key, cleanup }, None)
                    .is_err()
        });
    }

    pub(crate) fn dispatch(&mut self, request: &SaveRequest, now: Instant) -> SaveReply {
        if self.closed {
            return refused(SaveCode::StaleOwner);
        }
        match request {
            SaveRequest::Begin { owner, .. } => self.begin(owner, request, now),
            SaveRequest::Chunk { key, .. }
            | SaveRequest::Seal { key, .. }
            | SaveRequest::Publish { key, .. }
            | SaveRequest::Probe { key }
            | SaveRequest::Abort { key } => {
                let Some(retired) = &self.retired else {
                    return refused(SaveCode::StorageUnavailable);
                };
                let Some(entry) = self.entries.get_mut(&key.owner.operation) else {
                    return match retired.get(key.owner.operation) {
                        Ok(Some(receipt)) => self.replay(request, key, receipt),
                        Ok(None) => refused(SaveCode::StaleOwner),
                        Err(_) => refused(SaveCode::StorageUnavailable),
                    };
                };
                if matches!(request, SaveRequest::Publish { .. })
                    && let Err(code) = entry.capture.approve(&key.owner)
                {
                    return refused(code);
                }
                // A receipt write may have failed after storage sealed the file.
                // Retrying that same Publish must finish indexing it, without
                // publishing another file or replacing its locator.
                let reply = if let (
                    SaveRequest::Publish {
                        length,
                        sha256,
                        extent,
                        ..
                    },
                    Some((locator, seal)),
                ) = (request, &entry.storage.published)
                {
                    if key != &entry.key {
                        return refused(SaveCode::StaleOwner);
                    }
                    if (length.get(), *sha256, *extent) != (seal.length, seal.sha256, seal.extent) {
                        return refused(SaveCode::DigestMismatch);
                    }
                    if entry.capture.deadline_passed(now) {
                        return refused(SaveCode::Deadline);
                    }
                    let Some(file) = &entry.storage.file else {
                        return refused(SaveCode::StorageUnavailable);
                    };
                    if !matches!(
                        file.read_verified(|_, _, file| matches_seal(file, seal)),
                        Ok(Ok(true))
                    ) {
                        return refused(SaveCode::StorageUnavailable);
                    }
                    SaveReply::Published {
                        key: key.clone(),
                        locator: locator.clone(),
                        length: *length,
                        sha256: *sha256,
                        extent: *extent,
                    }
                } else {
                    entry.capture.apply(request, now, &mut entry.storage)
                };
                let identity = match &reply {
                    SaveReply::Published { .. } => {
                        let Some(file) = &entry.storage.file else {
                            return refused(SaveCode::StorageUnavailable);
                        };
                        let Ok(Ok(identity)) = file.read_verified(|_, _, file| {
                            rustx_confined_fs::FileMetadata::of(&file).map(|stamp| stamp.identity)
                        }) else {
                            return refused(SaveCode::StorageUnavailable);
                        };
                        Some(identity)
                    }
                    SaveReply::Aborted {
                        cleanup: Cleanup::Removed | Cleanup::AlreadyRemoved,
                        ..
                    } => None,
                    _ => return reply,
                };
                // A failed write keeps ownership and blocks reallocation. A
                // successful one is the linearization point, before reply I/O.
                if retired.insert(&reply, identity.as_deref()).is_err() {
                    return refused(SaveCode::StorageUnavailable);
                }
                self.entries.remove(&key.owner.operation);
                reply
            }
        }
    }

    fn replay(&self, request: &SaveRequest, key: &SaveKey, receipt: SaveReply) -> SaveReply {
        match &receipt {
            SaveReply::Published {
                key: owner,
                locator,
                length,
                sha256,
                extent,
            } if key == owner => match request {
                SaveRequest::Publish {
                    length: len,
                    sha256: hash,
                    extent: kind,
                    ..
                } => {
                    if (len, hash, kind) != (length, sha256, extent) {
                        return refused(SaveCode::DigestMismatch);
                    }
                    // Reconcile an ambiguous reply only while the indexed file is
                    // still the same sealed output. Never recreate missing bytes.
                    if self
                        .with_published(locator, &key.owner.conversation, |_, _| ())
                        .is_err()
                    {
                        return refused(SaveCode::StorageUnavailable);
                    }
                    receipt
                }
                SaveRequest::Probe { .. } => {
                    let outcome =
                        match self.with_published(locator, &key.owner.conversation, |_, _| ()) {
                            Ok(()) => Readability::Readable,
                            Err(error) if error.kind() == io::ErrorKind::NotFound => {
                                Readability::Missing
                            }
                            Err(error) if error.kind() == io::ErrorKind::InvalidData => {
                                Readability::Changed
                            }
                            Err(_) => Readability::Unknown,
                        };
                    SaveReply::Readability {
                        key: key.clone(),
                        outcome,
                    }
                }
                _ => refused(SaveCode::AlreadyTerminal),
            },
            SaveReply::Aborted { key: owner, .. } if key == owner => {
                if matches!(request, SaveRequest::Abort { .. }) {
                    SaveReply::Aborted {
                        key: key.clone(),
                        cleanup: Cleanup::AlreadyRemoved,
                    }
                } else {
                    refused(SaveCode::AlreadyTerminal)
                }
            }
            _ => refused(SaveCode::StaleOwner),
        }
    }

    fn begin(&mut self, owner: &SaveOwner, request: &SaveRequest, now: Instant) -> SaveReply {
        if owner.session != self.admission.session
            || owner.instance != self.admission.instance
            || owner.generation != self.admission.generation
            || owner.incarnation != self.admission.server_incarnation
        {
            return refused(SaveCode::StaleOwner);
        }
        if let Some(entry) = self.entries.get_mut(&owner.operation) {
            return entry.capture.apply(request, now, &mut entry.storage);
        }
        let Some(retired) = &self.retired else {
            return refused(SaveCode::StorageUnavailable);
        };
        match retired.get(owner.operation) {
            Ok(Some(SaveReply::Published { key, .. } | SaveReply::Aborted { key, .. }))
                if key.owner != *owner =>
            {
                return refused(SaveCode::StaleOwner);
            }
            Ok(Some(_)) => return refused(SaveCode::AlreadyTerminal),
            Ok(None) => {}
            Err(_) => return refused(SaveCode::StorageUnavailable),
        }
        self.reap_expired(now);
        if self.entries.len() >= MAX_ACTIVE_SAVES {
            return refused(SaveCode::Capacity);
        }
        let SaveRequest::Begin { content_format, .. } = request else {
            return refused(SaveCode::Conflict);
        };
        let file = match self.files.allocate_save(owner.operation, *content_format) {
            Ok(file) => file,
            Err(error) if error.kind() == io::ErrorKind::WouldBlock => {
                return refused(SaveCode::Capacity);
            }
            Err(_) => return refused(SaveCode::StorageUnavailable),
        };
        let candidate = CandidateId::generate();
        let mut entry = Entry {
            key: SaveKey {
                owner: owner.clone(),
                candidate,
            },
            capture: SaveCapture::admitted(owner.clone(), candidate, now),
            storage: Storage {
                file: Some(file),
                published: None,
            },
        };
        let reply = entry.capture.apply(request, now, &mut entry.storage);
        self.entries.insert(owner.operation, entry);
        reply
    }

    /// Publish one already selected search through this binding's capture
    /// allocator, seal verification and receipt index. The local producer
    /// streams raw chunks without the hosted-import envelope's size limit.
    pub(crate) fn publish_search(
        &mut self,
        conversation: &ConversationId,
        source: std::fs::File,
        length: u64,
        partial: bool,
        arbitration: &crate::mutation::Arbitration,
    ) -> Result<std::path::PathBuf, SaveCode> {
        use rustx_execution_protocol::save::ContentFormat;
        let owner = SaveOwner {
            incarnation: self.admission.server_incarnation,
            session: self.admission.session.clone(),
            instance: self.admission.instance.clone(),
            generation: self.admission.generation,
            conversation: conversation.clone(),
            operation: OperationId::new(),
        };
        if arbitration.is_revoked() {
            return Err(SaveCode::StaleOwner);
        }
        let operation = owner.operation;
        let begin = SaveRequest::Begin {
            owner,
            content_format: ContentFormat::NormalizedUtf8V1,
        };
        let key = match self.dispatch(&begin, Instant::now()) {
            SaveReply::Begun { key } => key,
            SaveReply::Refused { code } => return Err(code),
            _ => return Err(SaveCode::Conflict),
        };
        let unavailable = SaveCode::StorageUnavailable;
        let storage = &mut self
            .entries
            .get_mut(&operation)
            .expect("begun search capture")
            .storage;
        let result = (|| {
            let file = storage.file.as_ref().ok_or(unavailable)?.clone();
            let seal = seal_search(&file, source, length, partial, arbitration)?;
            let locator = storage.publish(&key, &seal)?;
            let directory = self
                .files
                .path()
                .ok_or(unavailable)?
                .canonicalize()
                .map_err(|_| unavailable)?;
            let (path, identity) = file
                .read_verified(|_, name, file| {
                    rustx_confined_fs::FileMetadata::of(&file)
                        .map(|stamp| (directory.join(name), stamp.identity))
                })
                .map_err(|_| unavailable)?
                .map_err(|_| unavailable)?;
            if path.to_str().is_none()
                || path.as_os_str().len() > rustx_execution_protocol::MAX_RESOURCE_PATH_BYTES
            {
                return Err(unavailable);
            }
            if arbitration.is_revoked() {
                return Err(SaveCode::StaleOwner);
            }
            let receipt = SaveReply::Published {
                key,
                locator,
                length: length.into(),
                sha256: seal.sha256,
                extent: seal.extent,
            };
            let retired = self.retired.as_ref().ok_or(unavailable)?;
            arbitration
                .with_grant(|| retired.insert(&receipt, Some(&identity)))
                .map_err(|error| {
                    if error.kind() == io::ErrorKind::PermissionDenied {
                        SaveCode::StaleOwner
                    } else {
                        unavailable
                    }
                })?;
            Ok(path)
        })();
        // Keep a failed unlink owned so the normal reaper can retry it.
        if result.is_err() {
            storage.published = None;
        }
        if result.is_ok() || matches!(storage.remove(), Cleanup::Removed | Cleanup::AlreadyRemoved)
        {
            self.entries.remove(&operation);
        }
        result
    }

    pub(crate) fn with_published<T>(
        &self,
        locator: &Locator,
        conversation: &ConversationId,
        read: impl FnOnce(&PackageDirectory, &Path) -> T,
    ) -> io::Result<T> {
        if self.closed {
            return Err(io::ErrorKind::NotFound.into());
        }
        let (reply, identity) = self
            .retired
            .as_ref()
            .ok_or(io::ErrorKind::NotConnected)?
            .published(locator)?;
        let SaveReply::Published {
            key,
            length,
            sha256,
            extent,
            ..
        } = reply
        else {
            return Err(io::ErrorKind::InvalidData.into());
        };
        if key.owner.conversation != *conversation || !locator.belongs_to(key.owner.operation) {
            return Err(io::ErrorKind::NotFound.into());
        }
        self.files
            .with_retired(locator, &identity, |root, path, file| {
                let seal = SealRecord {
                    length: length.get(),
                    sha256,
                    extent,
                };
                if !matches_seal(file, &seal)? {
                    return Err(io::ErrorKind::InvalidData.into());
                }
                Ok(read(root, path))
            })
    }

    pub(crate) fn close(&mut self) -> bool {
        self.closed = true;
        let mut clean = true;
        for entry in self.entries.values_mut() {
            clean &= matches!(
                entry.storage.remove(),
                Cleanup::Removed | Cleanup::AlreadyRemoved
            );
        }
        if let Some(retired) = &self.retired {
            clean &= retired.cleanup(&self.files).is_ok();
        }
        clean && self.files.close().is_ok()
    }

    pub(crate) fn close_by(registry: &Mutex<Self>, cutoff: Instant) -> bool {
        loop {
            match registry.try_lock() {
                Ok(mut saves) => return saves.close(),
                Err(TryLockError::Poisoned(_)) => return false,
                Err(TryLockError::WouldBlock) => {}
            }
            let remaining = cutoff.saturating_duration_since(Instant::now());
            if remaining.is_zero() {
                return false;
            }
            std::thread::sleep(remaining.min(Duration::from_millis(5)));
        }
    }
}

fn seal_search(
    file: &CaptureFile,
    source: std::fs::File,
    length: u64,
    partial: bool,
    arbitration: &crate::mutation::Arbitration,
) -> Result<SealRecord, SaveCode> {
    use rustx_execution_protocol::save::{SaveExtent, Sha256Hex};
    let unavailable = SaveCode::StorageUnavailable;
    let mut input = source.take(length);
    let mut digest = Sha256::new();
    let mut buffer = vec![0; MAX_RAW_CHUNK_BYTES];
    let mut offset = 0;
    while offset < length {
        if arbitration.is_revoked() {
            return Err(SaveCode::StaleOwner);
        }
        let count = input.read(&mut buffer).map_err(|_| unavailable)?;
        if count == 0 {
            return Err(SaveCode::DigestMismatch);
        }
        file.append_at(offset, &buffer[..count])
            .map_err(|_| unavailable)?;
        digest.update(&buffer[..count]);
        offset += count as u64;
    }
    Ok(SealRecord {
        length,
        sha256: Sha256Hex::from_digest(digest.finalize().into()),
        extent: if partial {
            SaveExtent::ContiguousPrefix
        } else {
            SaveExtent::Complete
        },
    })
}

impl Storage {
    fn remove(&mut self) -> Cleanup {
        let Some(file) = self.file.as_ref() else {
            return Cleanup::AlreadyRemoved;
        };
        if file.discard().is_err() {
            return Cleanup::Unknown;
        }
        self.file = None;
        Cleanup::Removed
    }
}

impl SaveStorage for Storage {
    fn append(&mut self, _key: &SaveKey, offset: u64, data: &[u8]) -> Result<(), SaveCode> {
        self.file
            .as_ref()
            .ok_or(SaveCode::StorageUnavailable)?
            .append_at(offset, data)
            .map_err(|_| SaveCode::StorageUnavailable)
    }

    fn publish(&mut self, _key: &SaveKey, seal: &SealRecord) -> Result<Locator, SaveCode> {
        let file = self.file.as_ref().ok_or(SaveCode::StorageUnavailable)?;
        file.sync_for_publication(seal.length)
            .map_err(|_| SaveCode::StorageUnavailable)?;
        if !matches!(
            file.read_verified(|_, _, file| matches_seal(file, seal)),
            Ok(Ok(true))
        ) {
            return Err(SaveCode::DigestMismatch);
        }
        let locator = file.save_locator().ok_or(SaveCode::StorageUnavailable)?;
        self.published = Some((locator.clone(), *seal));
        Ok(locator)
    }

    fn readability(&mut self, locator: &Locator) -> Readability {
        let Some((current, seal)) = &self.published else {
            return Readability::Missing;
        };
        let Some(file) = &self.file else {
            return Readability::Missing;
        };
        if current != locator {
            return Readability::Missing;
        }
        match file.read_verified(|_, _, file| matches_seal(file, seal)) {
            Ok(Ok(true)) => Readability::Readable,
            Ok(Ok(false)) => Readability::Changed,
            Err(error) if error.kind() == io::ErrorKind::NotFound => Readability::Missing,
            Err(error) if error.kind() == io::ErrorKind::InvalidData => Readability::Changed,
            _ => Readability::Unknown,
        }
    }

    fn cleanup(&mut self, _key: &SaveKey) -> Cleanup {
        self.remove()
    }
}

fn matches_seal(file: std::fs::File, seal: &SealRecord) -> io::Result<bool> {
    let mut digest = Sha256::new();
    let Some(read_limit) = seal.length.checked_add(1) else {
        return Ok(false);
    };
    let mut bounded = file.take(read_limit);
    let mut buffer = vec![0; MAX_RAW_CHUNK_BYTES];
    let mut length = 0;
    loop {
        let count = bounded.read(&mut buffer)?;
        if count == 0 {
            break;
        }
        length += count as u64;
        digest.update(&buffer[..count]);
    }
    Ok(length == seal.length && digest.finalize().as_slice() == seal.sha256.bytes())
}

fn refused(code: SaveCode) -> SaveReply {
    SaveReply::Refused { code }
}

#[cfg(test)]
mod tests {
    use super::*;
    use rustx_execution_protocol::{
        ClientInstanceId, EnvironmentId, Generation, OPTIONAL_SAVE_DEADLINE, PROTOCOL_VERSION,
        SessionId, process::ServerIncarnation, save::ContentFormat,
    };

    fn fixture_admission() -> Admission {
        Admission {
            version: PROTOCOL_VERSION,
            server_incarnation: ServerIncarnation::generate(),
            session: SessionId::new("session-1"),
            environment: EnvironmentId::new("env-1"),
            instance: ClientInstanceId::new("instance-1"),
            generation: Generation::new(std::num::NonZeroU64::MIN),
            workspace: "/unused".into(),
        }
    }

    #[test]
    fn search_publication_requires_a_complete_verified_source_and_live_owner() {
        use std::io::{Seek, Write};
        let mut saves = Saves::new(fixture_admission());
        let conversation = ConversationId::parse("conv-1").unwrap();
        let grant = crate::mutation::Arbitration::new();
        let source = || {
            let mut file = tempfile::tempfile().unwrap();
            file.write_all(b"selected\nunverified").unwrap();
            file.rewind().unwrap();
            file
        };
        assert_eq!(
            saves.publish_search(&conversation, source(), 99, false, &grant),
            Err(SaveCode::DigestMismatch)
        );
        assert!(saves.entries.is_empty());
        let path = saves
            .publish_search(&conversation, source(), 8, true, &grant)
            .unwrap();
        assert_eq!(std::fs::read(&path).unwrap(), b"selected");
        grant.revoke();
        assert_eq!(
            saves.publish_search(&conversation, source(), 8, false, &grant),
            Err(SaveCode::StaleOwner)
        );
        assert!(saves.close());
        assert!(!path.exists());
    }

    fn begin(saves: &mut Saves, now: Instant) -> SaveKey {
        let admission = &saves.admission;
        let owner = SaveOwner {
            incarnation: admission.server_incarnation,
            session: admission.session.clone(),
            instance: admission.instance.clone(),
            generation: admission.generation,
            conversation: ConversationId::parse("conv-1").unwrap(),
            operation: OperationId::new(),
        };
        let SaveReply::Begun { key } = saves.dispatch(
            &SaveRequest::Begin {
                owner,
                content_format: ContentFormat::NormalizedUtf8V1,
            },
            now,
        ) else {
            panic!("candidate owns a file");
        };
        key
    }

    #[test]
    fn sixteen_active_saves_apply_backpressure_until_a_slot_is_reclaimed() {
        let mut saves = Saves::new(fixture_admission());
        let now = Instant::now();
        let mut keys = (0..16).map(|_| begin(&mut saves, now)).collect::<Vec<_>>();
        let mut owner = keys[0].owner.clone();
        owner.operation = OperationId::new();
        let request = SaveRequest::Begin {
            owner,
            content_format: ContentFormat::NormalizedUtf8V1,
        };
        assert_eq!(saves.dispatch(&request, now), refused(SaveCode::Capacity));
        let abort = SaveRequest::Abort {
            key: keys.pop().unwrap(),
        };
        assert!(matches!(
            saves.dispatch(&abort, now),
            SaveReply::Aborted {
                cleanup: Cleanup::Removed,
                ..
            }
        ));
        assert!(matches!(
            saves.dispatch(&request, now),
            SaveReply::Begun { .. }
        ));
        assert_eq!(saves.files.available(), 0);
        assert!(saves.close());
    }

    #[test]
    fn abort_retries_unlink_and_retains_the_slot_until_removal_is_proven() {
        let mut saves = Saves::new(fixture_admission());
        let now = Instant::now();
        let key = begin(&mut saves, now);
        let root = saves.files.path().unwrap();
        let file = saves.entries[&key.owner.operation]
            .storage
            .file
            .as_ref()
            .unwrap();
        file.fail_next_unlink
            .store(true, std::sync::atomic::Ordering::Release);
        assert_eq!(saves.files.available(), MAX_ACTIVE_SAVES - 1);
        let abort = SaveRequest::Abort { key: key.clone() };
        assert_eq!(
            saves.dispatch(&abort, now),
            SaveReply::Aborted {
                key: key.clone(),
                cleanup: Cleanup::Unknown
            }
        );
        assert_eq!(saves.files.available(), MAX_ACTIVE_SAVES - 1);
        assert_eq!(std::fs::read_dir(&root).unwrap().count(), 1);
        assert_eq!(
            saves.dispatch(&abort, now),
            SaveReply::Aborted {
                key,
                cleanup: Cleanup::Removed
            }
        );
        assert_eq!(saves.files.available(), MAX_ACTIVE_SAVES);
        assert_eq!(std::fs::read_dir(&root).unwrap().count(), 0);
        assert!(saves.close());
        assert!(!root.exists());
    }

    #[test]
    fn lost_publish_reply_replays_after_expiry_and_more_than_4096_retirements() {
        use rustx_execution_protocol::save::{SaveExtent, Sha256Hex};
        let mut saves = Saves::new(fixture_admission());
        let now = Instant::now();
        let mut delivered = Vec::new();
        for _ in 0..17 {
            let key = begin(&mut saves, now);
            let length = 4_u64.into();
            let sha256 = Sha256Hex::of(b"done");
            let extent = SaveExtent::Complete;
            assert!(matches!(
                saves.dispatch(
                    &SaveRequest::Chunk {
                        key: key.clone(),
                        sequence: 1_u64.into(),
                        offset: 0_u64.into(),
                        data_base64: "ZG9uZQ==".into(),
                        sha256,
                    },
                    now
                ),
                SaveReply::Chunked { .. }
            ));
            assert!(matches!(
                saves.dispatch(
                    &SaveRequest::Seal {
                        key: key.clone(),
                        length,
                        sha256,
                        extent,
                    },
                    now
                ),
                SaveReply::Sealed { .. }
            ));
            let publish = SaveRequest::Publish {
                key,
                length,
                sha256,
                extent,
            };
            let lost = saves.dispatch(&publish, now);
            assert!(matches!(lost, SaveReply::Published { .. }));
            delivered.push((publish, lost));
            assert_eq!(saves.files.available(), MAX_ACTIVE_SAVES);
        }
        for _ in 0..4097 {
            let key = begin(&mut saves, now);
            assert!(matches!(
                saves.dispatch(&SaveRequest::Abort { key }, now),
                SaveReply::Aborted {
                    cleanup: Cleanup::Removed,
                    ..
                }
            ));
        }
        let later = now + OPTIONAL_SAVE_DEADLINE + Duration::from_secs(1);
        saves.reap_expired(later);
        assert!(saves.entries.is_empty());
        for (mut request, lost) in delivered {
            assert_eq!(saves.dispatch(&request, later), lost);
            let SaveRequest::Publish { sha256, .. } = &mut request else {
                unreachable!()
            };
            *sha256 = Sha256Hex::of(b"fake");
            assert_eq!(
                saves.dispatch(&request, later),
                refused(SaveCode::DigestMismatch)
            );
            let SaveReply::Published { key, locator, .. } = lost else {
                unreachable!()
            };
            assert_eq!(
                saves
                    .with_published(&locator, &key.owner.conversation, |root, name| {
                        let mut bytes = Vec::new();
                        root.file(name).unwrap().read_to_end(&mut bytes).unwrap();
                        bytes
                    })
                    .unwrap(),
                b"done"
            );
            assert_eq!(
                saves.dispatch(
                    &SaveRequest::Begin {
                        owner: key.owner,
                        content_format: ContentFormat::NormalizedUtf8V1
                    },
                    later
                ),
                refused(SaveCode::AlreadyTerminal)
            );
        }
        assert_eq!(
            std::fs::read_dir(saves.files.path().unwrap())
                .unwrap()
                .count(),
            17
        );
        assert!(saves.close());
    }

    fn publish(saves: &mut Saves, now: Instant) -> (SaveKey, Locator) {
        let completed = begin(saves, now);
        let length = 4_u64.into();
        let sha256 =
            rustx_execution_protocol::save::Sha256Hex::from_digest(Sha256::digest(b"done").into());
        let extent = rustx_execution_protocol::save::SaveExtent::Complete;
        assert!(matches!(
            saves.dispatch(
                &SaveRequest::Chunk {
                    key: completed.clone(),
                    sequence: 1_u64.into(),
                    offset: 0_u64.into(),
                    data_base64: "ZG9uZQ==".to_owned(),
                    sha256,
                },
                now
            ),
            SaveReply::Chunked { .. }
        ));
        assert!(matches!(
            saves.dispatch(
                &SaveRequest::Seal {
                    key: completed.clone(),
                    length,
                    sha256,
                    extent,
                },
                now
            ),
            SaveReply::Sealed { .. }
        ));
        let SaveReply::Published { locator, .. } = saves.dispatch(
            &SaveRequest::Publish {
                key: completed.clone(),
                length,
                sha256,
                extent,
            },
            now,
        ) else {
            panic!("completed output was not published");
        };
        (completed, locator)
    }

    #[test]
    fn a_lost_receipt_never_recreates_missing_or_modified_output() {
        use rustx_execution_protocol::save::{SaveExtent, Sha256Hex};
        let mut saves = Saves::new(fixture_admission());
        let now = Instant::now();
        let (key, locator) = publish(&mut saves, now);
        let retry = SaveRequest::Publish {
            key: key.clone(),
            length: 4_u64.into(),
            sha256: Sha256Hex::of(b"done"),
            extent: SaveExtent::Complete,
        };
        let path = std::path::Path::new(locator.as_str());
        let moved = path.with_extension("moved");
        std::fs::rename(path, &moved).unwrap();
        assert_eq!(
            saves.dispatch(&retry, now),
            refused(SaveCode::StorageUnavailable)
        );
        assert!(!path.exists());
        std::fs::rename(moved, path).unwrap();
        std::fs::write(path, b"fake").unwrap();
        assert_eq!(
            saves.dispatch(&retry, now),
            refused(SaveCode::StorageUnavailable)
        );
        assert_eq!(std::fs::read(path).unwrap(), b"fake");
        assert!(
            saves
                .with_published(&locator, &key.owner.conversation, |_, _| ())
                .is_err()
        );
        assert!(saves.close());
    }

    #[test]
    fn repeated_close_retries_only_unconfirmed_published_outputs() {
        let mut saves = Saves::new(fixture_admission());
        let now = Instant::now();
        let (first, _) = publish(&mut saves, now);
        let (second, _) = publish(&mut saves, now);
        let root = saves.files.path().unwrap();
        let path = |key: &SaveKey| root.join(format!("{:032x}.txt", key.owner.operation.as_u128()));
        let outside = tempfile::tempdir().unwrap();
        let moved = outside.path().join("moved");
        std::fs::rename(path(&first), &moved).unwrap();

        assert!(!saves.close());
        assert!(!path(&second).exists());
        assert!(!saves.close(), "a missing file is not proof of removal");
        std::fs::rename(moved, path(&first)).unwrap();
        assert!(saves.close());
        assert!(!root.exists());
        assert!(saves.close(), "shutdown after confirmed revocation");
    }

    #[test]
    fn expired_save_cleanup_retries_unlink_and_preserves_published_output() {
        let mut saves = Saves::new(fixture_admission());
        let now = Instant::now();
        let cutoff = now + OPTIONAL_SAVE_DEADLINE;
        let abandoned = begin(&mut saves, now);
        let (completed, locator) = publish(&mut saves, now);
        saves.entries[&abandoned.owner.operation]
            .storage
            .file
            .as_ref()
            .unwrap()
            .fail_next_unlink
            .store(true, std::sync::atomic::Ordering::Release);
        saves.reap_expired(cutoff);
        assert_eq!(saves.files.available(), MAX_ACTIVE_SAVES - 1);
        saves.reap_expired(cutoff + Duration::from_secs(1));
        assert_eq!(saves.files.available(), MAX_ACTIVE_SAVES);
        assert_eq!(
            saves
                .with_published(&locator, &completed.owner.conversation, |root, path| {
                    let mut output = Vec::new();
                    root.file(path).unwrap().read_to_end(&mut output).unwrap();
                    output
                })
                .unwrap(),
            b"done"
        );
        assert!(saves.close());
    }
}
