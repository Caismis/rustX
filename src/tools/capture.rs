//! Conversation-owned continuations. A locator becomes visible only after an
//! authenticated artifact and its immutable receipt have both been synced.
use std::{
    io::{self, Read, Write},
    os::unix::fs::OpenOptionsExt as _,
    path::{Path, PathBuf},
};

use rustx_execution_protocol::{MAX_RAW_CHUNK_BYTES, MAX_TEXT_BYTES, MAX_TEXT_LINES};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use super::artifacts::{ArtifactReadHandle, ArtifactStore, ArtifactWriter};
use crate::runtime::{ArtifactId, cancellation::ExecutionCancellation};

#[derive(Serialize, Deserialize)]
struct Receipt {
    artifact: ArtifactId,
    version: String,
    length: u64,
    sha256: [u8; 32],
    complete: bool,
}

fn receipt_path(store: &ArtifactStore, locator: &Path) -> PathBuf {
    let mut hash = Sha256::new();
    hash.update(store.conversation_id().as_str());
    hash.update([0]);
    hash.update(locator.as_os_str().as_encoded_bytes());
    store
        .root()
        .join(format!("capture-{:x}.json", hash.finalize()))
}

fn lookup(
    store: &ArtifactStore,
    locator: &Path,
) -> io::Result<Option<(Receipt, ArtifactReadHandle)>> {
    let file = match std::fs::File::options()
        .read(true)
        .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
        .open(receipt_path(store, locator))
    {
        Ok(file) => file,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(error) => return Err(error),
    };
    let metadata = file.metadata()?;
    if !metadata.is_file() || metadata.len() > 1024 {
        return Err(io::ErrorKind::InvalidData.into());
    }
    let receipt: Receipt = serde_json::from_reader(file.take(1025)).map_err(io::Error::other)?;
    let reader =
        ArtifactStore::open_owned_reader(store.root(), store.conversation_id(), &receipt.artifact)
            .map_err(io::Error::other)?;
    if reader.len != receipt.length || reader.version() != receipt.version {
        return Err(io::ErrorKind::InvalidData.into());
    }
    Ok(Some((receipt, reader)))
}

pub(crate) fn settled(
    store: &ArtifactStore,
    locator: &Path,
    length: u64,
    sha256: [u8; 32],
    complete: bool,
) -> io::Result<bool> {
    let Some((receipt, _)) = lookup(store, locator)? else {
        return Ok(false);
    };
    if (receipt.length, receipt.sha256, receipt.complete) != (length, sha256, complete) {
        return Err(io::Error::other("conflicting capture settlement"));
    }
    Ok(true)
}

/// A fork keeps the advertised locator but resolves it in its own Conversation.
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
    if !settled(
        destination,
        locator,
        receipt.length,
        receipt.sha256,
        complete,
    )? {
        let mut copy = Publication::start(destination.clone())?;
        reader.stream_verified(|chunk| copy.append(chunk))?;
        copy.finish(locator, Some((receipt.length, receipt.sha256)), complete)?;
    }
    Ok(())
}

pub(crate) struct Publication {
    store: ArtifactStore,
    id: ArtifactId,
    writer: ArtifactWriter,
    hash: Sha256,
    length: u64,
}

impl Publication {
    pub(crate) fn start(store: ArtifactStore) -> io::Result<Self> {
        let id = store.create_artifact().map_err(io::Error::other)?;
        let writer = store.open_writer(&id).map_err(io::Error::other)?;
        Ok(Self {
            store,
            id,
            writer,
            hash: Sha256::new(),
            length: 0,
        })
    }

    pub(crate) fn append(&mut self, bytes: &[u8]) -> io::Result<()> {
        self.writer.write_all(bytes)?;
        self.hash.update(bytes);
        self.length += bytes.len() as u64;
        Ok(())
    }

    pub(crate) fn finish(
        self,
        locator: &Path,
        expected: Option<(u64, [u8; 32])>,
        complete: bool,
    ) -> io::Result<()> {
        let digest = self.hash.finalize();
        if expected.is_some_and(|seal| seal != (self.length, digest.into())) {
            return Err(io::Error::other("capture does not match its seal"));
        }
        self.writer.finish().map_err(io::Error::other)?;
        bind(
            &self.store,
            self.id,
            Some(locator),
            self.length,
            &format!("{digest:x}"),
            complete,
        )
    }
}

/// Verify the destination bytes before making a continuation readable.
pub(crate) fn bind(
    store: &ArtifactStore,
    id: ArtifactId,
    locator: Option<&Path>,
    length: u64,
    sha256_hex: &str,
    complete: bool,
) -> io::Result<()> {
    let reader = ArtifactStore::open_owned_reader(store.root(), store.conversation_id(), &id)
        .map_err(io::Error::other)?;
    if reader.len != length {
        return Err(io::Error::other("stored capture length mismatch"));
    }
    let version = reader.version();
    let mut physical = Sha256::new();
    reader.stream_verified(|bytes| {
        physical.update(bytes);
        Ok(())
    })?;
    let digest = physical.finalize();
    let sha256 = digest.into();
    if format!("{digest:x}") != sha256_hex {
        return Err(io::Error::other("stored capture digest mismatch"));
    }
    let Some(locator) = locator else {
        return Ok(());
    };
    let receipt = Receipt {
        artifact: id,
        version,
        length,
        sha256,
        complete,
    };
    let mut pending = tempfile::NamedTempFile::new_in(store.root())?;
    serde_json::to_writer(&mut pending, &receipt).map_err(io::Error::other)?;
    pending.as_file().sync_all()?;
    if let Err(error) = pending.persist_noclobber(receipt_path(store, locator))
        && error.error.kind() != io::ErrorKind::AlreadyExists
    {
        return Err(error.error);
    }
    std::fs::File::open(store.root())?.sync_all()?;
    // Reconcile a lost reply or a concurrent identical settlement by the
    // original operation locator. A different seal can never replace it.
    if !settled(store, locator, length, sha256, complete)? {
        return Err(io::ErrorKind::NotFound.into());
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
    // Keep the Session lifecycle protected through the last authenticated page.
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
        publication.finish(path, Some((4, digest)), true).unwrap();
        drop(store);
        let reopened = ArtifactStore::new(owner, dir.path()).unwrap();
        assert!(settled(&reopened, path, 4, digest, true).unwrap());
        assert!(settled(&reopened, path, 4, digest, false).is_err());
        assert!(settled(&reopened, path, 5, digest, true).is_err());
        assert!(settled(&reopened, path, 4, [0; 32], true).is_err());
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
            assert!(publication.finish(path, Some(seal), true).is_err());
            assert!(lookup(&store, path).unwrap().is_none());
        }
    }
}
