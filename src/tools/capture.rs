use std::{
    fs::File,
    io::{self, Read, Write},
    os::unix::fs::{FileExt as _, MetadataExt as _, OpenOptionsExt as _},
    path::Path,
};

use nix::fcntl::{Flock, FlockArg};
use rustx_execution_protocol::{MAX_RAW_CHUNK_BYTES, MAX_TEXT_BYTES, MAX_TEXT_LINES};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use super::artifacts::{ArtifactReadHandle, ArtifactStore, ArtifactWriter};
use {crate::runtime::ArtifactId, rustx_transcript::runtime::cancellation::ExecutionCancellation};

#[derive(Serialize, Deserialize)]
struct Receipt {
    artifact: ArtifactId,
    length: u64,
    sha256: [u8; 32],
    complete: bool,
}

#[derive(Serialize, Deserialize)]
struct BoundReceipt {
    receipt: Receipt,
    binding: [u8; 32],
}

fn receipt_name(store: &ArtifactStore, locator: &Path) -> String {
    let mut hash = Sha256::new();
    hash.update(store.conversation_id().as_str());
    hash.update([0]);
    hash.update(locator.as_os_str().as_encoded_bytes());
    format!("capture-{:x}.json", hash.finalize())
}

impl Receipt {
    fn binding(&self, name: &str, version: &str) -> [u8; 32] {
        let mut hash = Sha256::new();
        hash.update(name);
        hash.update(version);
        hash.update(self.length.to_le_bytes());
        hash.update(self.sha256);
        hash.update([u8::from(self.complete)]);
        hash.update(self.artifact.as_str());
        hash.finalize().into()
    }

    fn reader(&self, store: &ArtifactStore) -> io::Result<ArtifactReadHandle> {
        let reader =
            ArtifactStore::open_owned_reader(store.root(), store.conversation_id(), &self.artifact)
                .map_err(io::Error::other)?;
        if reader.len != self.length {
            return Err(io::Error::other("stored capture length mismatch"));
        }
        Ok(reader)
    }

    fn verify(&self, store: &ArtifactStore, version: &str) -> io::Result<()> {
        let reader = self.reader(store)?;
        if reader.version() != version {
            return Err(io::Error::other("stored capture version changed"));
        }
        reader.stream_verified(|_| Ok(()))
    }

    fn install(
        self,
        store: &ArtifactStore,
        locator: &Path,
        version: &str,
    ) -> io::Result<ArtifactId> {
        let name = receipt_name(store, locator);
        let path = store.root().join(&name);
        let directory = File::open(store.root())?;
        let bound = BoundReceipt {
            binding: self.binding(&name, version),
            receipt: self,
        };
        let bytes = serde_json::to_vec(&bound).map_err(io::Error::other)?;
        let (mut file, mut staged) = tempfile::NamedTempFile::new_in(store.root())?.into_parts();
        file.write_all(&bytes)?;
        file.sync_all()?;
        let receipt = bound.receipt;
        let candidate = Flock::lock(file, FlockArg::LockExclusive)
            .map_err(|(_, error)| io::Error::from(error))?;
        #[cfg(test)]
        tests::damage(store, &receipt.artifact, &staged, false);
        while let Err(error) = staged.persist_noclobber(&path) {
            if error.error.kind() != io::ErrorKind::AlreadyExists {
                return Err(error.error);
            }
            if let Some(winner) = read_existing(
                store,
                locator,
                receipt.length,
                receipt.sha256,
                receipt.complete,
                |_| Ok(()),
            )? {
                return Ok(winner);
            }
            staged = error.path;
        }
        let confirmed = (|| {
            directory.sync_all()?;
            #[cfg(test)]
            tests::damage(store, &receipt.artifact, &path, true);
            receipt.verify(store, version)?;
            if !owns(&candidate, &path)? || receipt_bytes(&candidate)? != bytes {
                return Err(io::Error::other("installed capture receipt changed"));
            }
            Ok(receipt.artifact)
        })();
        if confirmed.is_err() && owns(&candidate, &path)? {
            std::fs::remove_file(&path)?;
            directory.sync_all()?;
        }
        confirmed
    }
}

fn owns(file: &File, path: &Path) -> io::Result<bool> {
    let held = file.metadata()?;
    let current = std::fs::symlink_metadata(path)?;
    Ok((held.dev(), held.ino()) == (current.dev(), current.ino()))
}

fn receipt_bytes(file: &File) -> io::Result<Vec<u8>> {
    let metadata = file.metadata()?;
    if !metadata.is_file() || metadata.len() > 1024 {
        return Err(io::ErrorKind::InvalidData.into());
    }
    let mut bytes = vec![0; usize::try_from(metadata.len()).map_err(io::Error::other)?];
    file.read_exact_at(&mut bytes, 0)?;
    Ok(bytes)
}

fn lookup(
    store: &ArtifactStore,
    locator: &Path,
) -> io::Result<Option<(Receipt, ArtifactReadHandle)>> {
    let name = receipt_name(store, locator);
    let file = match File::options()
        .read(true)
        .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
        .open(store.root().join(&name))
    {
        Ok(file) => file,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(error) => return Err(error),
    };
    let locked =
        Flock::lock(file, FlockArg::LockShared).map_err(|(_, error)| io::Error::from(error))?;
    if locked.metadata()?.nlink() == 0 {
        return Ok(None);
    }
    let BoundReceipt { receipt, binding } =
        serde_json::from_slice(&receipt_bytes(&locked)?).map_err(io::Error::other)?;
    let reader = receipt.reader(store)?;
    if receipt.binding(&name, &reader.version()) != binding {
        return Err(io::ErrorKind::InvalidData.into());
    }
    Ok(Some((receipt, reader)))
}

pub(crate) fn read_existing(
    store: &ArtifactStore,
    locator: &Path,
    length: u64,
    sha256: [u8; 32],
    complete: bool,
    emit: impl FnMut(&[u8]) -> io::Result<()>,
) -> io::Result<Option<ArtifactId>> {
    let Some((receipt, reader)) = lookup(store, locator)? else {
        return Ok(None);
    };
    if (receipt.length, receipt.sha256, receipt.complete) != (length, sha256, complete) {
        return Err(io::Error::other("conflicting capture settlement"));
    }
    reader.stream_verified(emit)?;
    Ok(Some(receipt.artifact))
}

pub(crate) fn copy_bash(
    source: &ArtifactStore,
    destination: &ArtifactStore,
    locator: &Path,
    complete: bool,
) -> io::Result<()> {
    let (receipt, reader) = lookup(source, locator)?.ok_or(io::ErrorKind::NotFound)?;
    if receipt.complete != complete {
        return Err(io::Error::other(
            "Bash continuation extent disagrees with receipt",
        ));
    }
    if read_existing(
        destination,
        locator,
        receipt.length,
        receipt.sha256,
        complete,
        |_| Ok(()),
    )?
    .is_none()
    {
        let mut copy = Publication::start(destination.clone())?;
        reader.stream_verified(|chunk| copy.append(chunk))?;
        copy.finish(receipt.length, receipt.sha256, Some((locator, complete)))?;
    }
    Ok(())
}

pub(crate) struct Publication {
    store: ArtifactStore,
    id: ArtifactId,
    writer: ArtifactWriter,
}

impl Publication {
    #[cfg(test)]
    pub(crate) fn id_for_test(&self) -> ArtifactId {
        self.id.clone()
    }

    pub(crate) fn start(store: ArtifactStore) -> io::Result<Self> {
        let id = store.create_artifact().map_err(io::Error::other)?;
        let writer = store.open_writer(&id).map_err(io::Error::other)?;
        Ok(Self { store, id, writer })
    }

    pub(crate) fn append(&mut self, bytes: &[u8]) -> io::Result<()> {
        self.writer.write_all(bytes)
    }

    pub(crate) fn finish(
        self,
        length: u64,
        sha256: [u8; 32],
        continuation: Option<(&Path, bool)>,
    ) -> io::Result<ArtifactId> {
        let pending = self
            .writer
            .finish_capture(length, sha256)
            .map_err(io::Error::other)?;
        let receipt = Receipt {
            artifact: self.id.clone(),
            length,
            sha256,
            complete: continuation.is_none_or(|(_, complete)| complete),
        };
        let winner = if let Some((locator, _)) = continuation {
            receipt.install(&self.store, locator, &pending.version)?
        } else {
            receipt.verify(&self.store, &pending.version)?;
            receipt.artifact
        };
        if winner == self.id {
            pending.retain();
        }
        Ok(winner)
    }
}

pub(crate) fn bind(
    store: &ArtifactStore,
    id: ArtifactId,
    locator: Option<&Path>,
    length: u64,
    sha256_hex: &str,
    complete: bool,
) -> io::Result<()> {
    let digest = rustx_execution_protocol::save::Sha256Hex::try_from(sha256_hex.to_owned())
        .map_err(io::Error::other)?;
    let receipt = Receipt {
        artifact: id,
        length,
        sha256: *digest.bytes(),
        complete,
    };
    let reader = receipt.reader(store)?;
    let version = reader.version();
    let mut physical = Sha256::new();
    reader.stream_verified(|bytes| {
        physical.update(bytes);
        Ok(())
    })?;
    if <[u8; 32]>::from(physical.finalize()) != receipt.sha256 {
        return Err(io::Error::other("stored capture digest mismatch"));
    }
    if let Some(locator) = locator {
        receipt.install(store, locator, &version)?;
    }
    Ok(())
}

pub(crate) async fn open(
    store: &ArtifactStore,
    locator: &Path,
    cancellation: &ExecutionCancellation,
) -> io::Result<Option<Reader>> {
    let store = store.clone();
    let locator = locator.to_owned();
    let cancellation = cancellation.clone();
    tokio::task::spawn_blocking(move || {
        Ok(lookup(&store, &locator)?.map(|(receipt, file)| Reader {
            complete: receipt.complete,
            file,
            cancellation,
            offset: 0,
            buffer: io::Cursor::new(Vec::new()),
            _store: store,
        }))
    })
    .await
    .map_err(io::Error::other)?
}

pub(crate) struct Reader {
    pub(crate) complete: bool,
    _store: ArtifactStore,
    file: ArtifactReadHandle,
    cancellation: ExecutionCancellation,
    offset: u64,
    buffer: io::Cursor<Vec<u8>>,
}

impl Reader {
    pub(crate) fn lines(
        self,
        offset: u64,
        limit: Option<u64>,
    ) -> io::Result<rustx_confined_fs::TextPage> {
        rustx_confined_fs::PageLimits {
            max_bytes: MAX_TEXT_BYTES,
            max_lines: MAX_TEXT_LINES,
        }
        .scan_text(self, offset, limit)
    }
}

impl Read for Reader {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        if self.cancellation.is_cancelled() {
            return Err(io::Error::other("capture read cancelled"));
        }
        if self.buffer.position() == self.buffer.get_ref().len() as u64
            && self.offset < self.file.len
        {
            let bytes = self.file.read_range(self.offset, MAX_RAW_CHUNK_BYTES)?;
            self.offset += bytes.len() as u64;
            self.buffer = io::Cursor::new(bytes);
        }
        self.buffer.read(buf)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::runtime::ConversationId;

    #[derive(Clone, Copy)]
    enum Damage {
        Payload,
        Receipt,
    }

    thread_local! {
        static DAMAGE: std::cell::Cell<Option<(Damage,bool)>> = const { std::cell::Cell::new(None) };
    }

    pub(super) fn damage(store: &ArtifactStore, id: &ArtifactId, path: &Path, installed: bool) {
        if DAMAGE.get().is_none_or(|(_, late)| late != installed) {
            return;
        }
        if installed {
            assert!(matches!(
                File::open(path).unwrap().try_lock_shared(),
                Err(std::fs::TryLockError::WouldBlock)
            ));
        }
        match DAMAGE.take().map(|(fault, _)| fault) {
            Some(Damage::Payload) => {
                std::fs::write(store.root().join(format!("{id}.bin")), b"fail").unwrap();
            }
            Some(Damage::Receipt) => {
                let bytes = std::fs::read_to_string(path).unwrap();
                std::fs::write(path, bytes.replace("true", "null")).unwrap();
            }
            None => {}
        }
    }

    #[test]
    fn damage_between_sealing_and_publication_leaves_no_receipt_or_payload() {
        let dir = tempfile::tempdir().unwrap();
        let store = ArtifactStore::new(ConversationId::generate(), dir.path()).unwrap();
        let path = Path::new("/capture/output");
        for fault in [
            (Damage::Payload, false),
            (Damage::Receipt, false),
            (Damage::Payload, true),
            (Damage::Receipt, true),
        ] {
            let mut publication = Publication::start(store.clone()).unwrap();
            let id = publication.id.clone();
            publication.append(b"done").unwrap();
            DAMAGE.set(Some(fault));
            assert!(
                publication
                    .finish(4, Sha256::digest(b"done").into(), Some((path, true)))
                    .is_err()
            );
            assert!(DAMAGE.take().is_none());
            assert!(lookup(&store, path).unwrap().is_none());
            assert!(!dir.path().join(format!("{id}.bin")).exists());
        }
        publish(&store, path, b"done", true).unwrap();
    }

    #[test]
    fn lost_settlement_reply_recovers_the_original_artifact_and_rejects_conflicts() {
        let dir = tempfile::tempdir().unwrap();
        let owner = ConversationId::new("conv_c7da0704-c4fd-7999-891f-338b18be8bc1");
        let store = ArtifactStore::new(owner.clone(), dir.path()).unwrap();
        let path = Path::new("/.rustx-output/import/mcp-replay");
        let mut publication = Publication::start(store.clone()).unwrap();
        let original = publication.id.clone();
        let digest = Sha256::digest(b"done").into();
        publication.append(b"done").unwrap();
        publication.finish(4, digest, Some((path, true))).unwrap();
        drop(store);
        let reopened = ArtifactStore::new(owner, dir.path()).unwrap();
        let mut bytes = Vec::new();
        let recovered = read_existing(&reopened, path, 4, digest, true, |chunk| {
            bytes.extend_from_slice(chunk);
            Ok(())
        })
        .unwrap();
        assert_eq!(recovered.as_ref(), Some(&original));
        assert_eq!(bytes, b"done");
        assert!(read_existing(&reopened, path, 4, digest, false, |_| Ok(())).is_err());
        assert!(read_existing(&reopened, path, 5, digest, true, |_| Ok(())).is_err());
        assert!(read_existing(&reopened, path, 4, [0; 32], true, |_| Ok(())).is_err());
        let (receipt, reader) = lookup(&reopened, path).unwrap().unwrap();
        assert_eq!(receipt.artifact, original);
        assert_eq!(reader.read_range(0, 4).unwrap(), b"done");
        let other = ArtifactStore::new(
            ConversationId::new("conv_10ec3219-f54d-7999-891f-338b18be8bc1"),
            dir.path(),
        )
        .unwrap();
        assert!(lookup(&other, path).unwrap().is_none());
    }

    #[test]
    fn a_bad_source_seal_never_publishes_a_receipt() {
        let dir = tempfile::tempdir().unwrap();
        let store = ArtifactStore::new(
            ConversationId::new("conv_b1739762-61cc-7999-891f-338b18be8bc1"),
            dir.path(),
        )
        .unwrap();
        let path = Path::new("/.rustx-output/import/mcp-corrupt");
        for seal in [(3, Sha256::digest(b"done").into()), (4, [0; 32])] {
            let mut publication = Publication::start(store.clone()).unwrap();
            publication.append(b"done").unwrap();
            assert!(
                publication
                    .finish(seal.0, seal.1, Some((path, true)))
                    .is_err()
            );
            assert!(lookup(&store, path).unwrap().is_none());
        }
    }

    fn publish(
        store: &ArtifactStore,
        locator: &Path,
        bytes: &[u8],
        complete: bool,
    ) -> io::Result<ArtifactId> {
        let mut publication = Publication::start(store.clone())?;
        publication.append(bytes)?;
        publication.finish(
            bytes.len() as u64,
            Sha256::digest(bytes).into(),
            Some((locator, complete)),
        )
    }

    #[tokio::test]
    async fn complete_captures_preserve_lines_and_bytes_across_the_read_limits() {
        use rustx_confined_fs::PageEnd;

        let dir = tempfile::tempdir().unwrap();
        let store = ArtifactStore::new(ConversationId::generate(), dir.path()).unwrap();
        let cancellation = ExecutionCancellation::detached(
            rustx_transcript::runtime::cancellation::CancellationSignal::new(),
            rustx_transcript::runtime::types::CancellationReason::UserRequested,
        );
        for lines in [MAX_TEXT_LINES - 1, MAX_TEXT_LINES, MAX_TEXT_LINES + 1] {
            let text = format!("{}end", "🌊\n".repeat(lines - 1));
            let locator = std::path::PathBuf::from(format!("/capture/lines-{lines}"));
            publish(&store, &locator, text.as_bytes(), true).unwrap();
            let first = open(&store, &locator, &cancellation)
                .await
                .unwrap()
                .unwrap();
            assert!(first.complete);
            let page = first.lines(1, None).unwrap();
            assert_eq!(page.total_lines, lines as u64);
            if lines > MAX_TEXT_LINES {
                assert_eq!(page.end, PageEnd::LineLimit);
                let tail = open(&store, &locator, &cancellation)
                    .await
                    .unwrap()
                    .unwrap()
                    .lines(lines as u64, None)
                    .unwrap();
                assert_eq!(format!("{}\n{}", page.text, tail.text), text);
            } else {
                assert_eq!(page.end, PageEnd::Complete);
                assert_eq!(page.text, text);
            }
        }
        for bytes in [MAX_TEXT_BYTES - 1, MAX_TEXT_BYTES, MAX_TEXT_BYTES + 1] {
            let text = format!("{}🌊", "x".repeat(bytes - 4));
            let locator = std::path::PathBuf::from(format!("/capture/bytes-{bytes}"));
            publish(&store, &locator, text.as_bytes(), true).unwrap();
            let reader = open(&store, &locator, &cancellation)
                .await
                .unwrap()
                .unwrap();
            assert!(reader.complete);
            let page = reader.lines(1, None).unwrap();
            if bytes > MAX_TEXT_BYTES {
                assert_eq!(
                    page.end,
                    PageEnd::FirstLineTooLarge {
                        bytes: bytes as u64
                    }
                );
                assert_eq!(page.text, "");
            } else {
                assert_eq!(page.end, PageEnd::Complete);
                assert_eq!(page.text, text);
            }
        }
    }

    #[test]
    fn a_receipt_cannot_be_moved_or_turn_partial_bytes_into_a_complete_result() {
        let dir = tempfile::tempdir().unwrap();
        let store = ArtifactStore::new(
            ConversationId::new("conv_b1739762-61cc-7999-891f-338b18be8bc1"),
            dir.path(),
        )
        .unwrap();
        let source = Path::new("/capture/partial");
        let other = Path::new("/capture/other");
        let id = publish(&store, source, b"head", false).unwrap();
        let path = dir.path().join(receipt_name(&store, source));
        let alternate = dir.path().join(receipt_name(&store, other));
        std::fs::copy(&path, &alternate).unwrap();
        assert!(lookup(&store, other).is_err());
        let original = std::fs::read(&path).unwrap();
        let mut receipt: BoundReceipt = serde_json::from_slice(&original).unwrap();
        receipt.receipt.complete = true;
        std::fs::write(&path, serde_json::to_vec(&receipt).unwrap()).unwrap();
        assert!(lookup(&store, source).is_err());
        std::fs::write(&path, original).unwrap();
        std::fs::write(
            dir.path().join(format!("{id}.owner")),
            b"another-conversation",
        )
        .unwrap();
        assert!(lookup(&store, source).is_err());
    }

    #[test]
    fn stored_bytes_must_match_the_source_at_publication_and_again_on_reuse() {
        let dir = tempfile::tempdir().unwrap();
        let store = ArtifactStore::new(
            ConversationId::new("conv_b1739762-61cc-7999-891f-338b18be8bc1"),
            dir.path(),
        )
        .unwrap();
        let path = Path::new("/capture/source");
        let original = vec![b'x'; 65_537];
        let digest = Sha256::digest(&original).into();
        let length = original.len() as u64;
        let damage = |id: &ArtifactId| {
            use std::os::unix::fs::FileExt as _;
            std::fs::File::options()
                .write(true)
                .open(dir.path().join(format!("{id}.bin")))
                .unwrap()
                .write_all_at(b"y", length - 1)
                .unwrap();
        };
        let mut publication = Publication::start(store.clone()).unwrap();
        let abandoned = publication.id.clone();
        publication.append(&original).unwrap();
        damage(&abandoned);
        assert!(
            publication
                .finish(length, digest, Some((path, true)))
                .is_err()
        );
        assert!(lookup(&store, path).unwrap().is_none());
        assert!(ArtifactStore::open_archive_reader(dir.path(), &abandoned).is_err());
        let id = publish(&store, path, &original, true).unwrap();
        damage(&id);
        assert!(read_existing(&store, path, length, digest, true, |_| Ok(())).is_err());
        let (_, reader) = lookup(&store, path).unwrap().unwrap();
        assert!(reader.read_range(65_536, 1).is_err());
        assert!(publish(&store, path, &original, true).is_err());
    }

    #[test]
    fn simultaneous_publishers_cannot_overwrite_the_first_extent() {
        let dir = tempfile::tempdir().unwrap();
        let store = ArtifactStore::new(
            ConversationId::new("conv_b1739762-61cc-7999-891f-338b18be8bc1"),
            dir.path(),
        )
        .unwrap();
        let path = Path::new("/capture/race");
        let ready = std::sync::Barrier::new(3);
        let results = std::thread::scope(|scope| {
            [false, true, true]
                .map(|complete| {
                    let ready = &ready;
                    let store = &store;
                    scope.spawn(move || {
                        ready.wait();
                        (complete, publish(store, path, b"bytes", complete))
                    })
                })
                .map(|worker| worker.join().unwrap())
        });
        let (winner, reader) = lookup(&store, path).unwrap().unwrap();
        assert_eq!(reader.read_range(0, 5).unwrap(), b"bytes");
        for (complete, result) in results {
            if winner.complete == complete {
                assert_eq!(result.unwrap(), winner.artifact);
            } else {
                assert!(result.is_err());
            }
        }
        assert!(publish(&store, path, b"other", winner.complete).is_err());
        assert_eq!(
            ArtifactStore::visit_archive(dir.path(), || Ok(()), |_, _| Ok(())).unwrap(),
            1
        );
        assert_eq!(
            lookup(&store, path).unwrap().unwrap().0.artifact,
            winner.artifact
        );
    }
}
