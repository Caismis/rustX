//! A private, file-backed index for one export. Never hold the directory,
//! reference set, or a collection of open artifact handles in memory.
use super::{
    ArtifactId, ArtifactManifest, ArtifactStore, ConversationId, SessionArchivePrepareError,
    check_cancel, error,
};
use rusqlite::{Connection, params};
use serde::ser::{Error as _, SerializeSeq as _};
use std::{io, path::PathBuf};
use tokio_util::sync::CancellationToken;

pub(super) struct ArtifactIndex {
    pub db: Connection,
    root: PathBuf,
}
impl ArtifactIndex {
    pub fn capture(root: PathBuf, cancel: &CancellationToken) -> io::Result<Self> {
        // SQLite's empty filename gives this connection a private temporary file.
        let db = Connection::open("").map_err(error)?;
        db.execute_batch("CREATE TABLE sealed (id TEXT PRIMARY KEY, bytes TEXT NOT NULL, digest BLOB NOT NULL) WITHOUT ROWID;
            CREATE TABLE refs (conversation TEXT, id TEXT, metadata TEXT NOT NULL, PRIMARY KEY(conversation, id)) WITHOUT ROWID;
            BEGIN").map_err(error)?;
        {
            let mut insert = db
                .prepare("INSERT INTO sealed VALUES (?1, ?2, ?3)")
                .map_err(error)?;
            ArtifactStore::visit_archive(
                &root,
                || check_cancel(cancel),
                |id, seal| {
                    if let Some(seal) = seal {
                        insert
                            .execute(params![
                                id.as_str(),
                                seal.length.to_string(),
                                &seal.digest()[..]
                            ])
                            .map_err(error)?;
                    }
                    Ok(())
                },
            )?;
        }
        Ok(Self { db, root })
    }

    pub fn freeze(&self, cancel: &CancellationToken) -> Result<(), SessionArchivePrepareError> {
        self.db.execute_batch("COMMIT").map_err(error)?;
        self.each(cancel, |manifest, digest| {
            self.open(&manifest, digest).map(drop)
        })
        .map_err(|e| {
            if e.kind() == io::ErrorKind::Interrupted {
                SessionArchivePrepareError::Cancelled
            } else {
                SessionArchivePrepareError::ArtifactUnavailable
            }
        })
    }

    pub fn open(
        &self,
        manifest: &ArtifactManifest,
        digest: &[u8],
    ) -> io::Result<rustx_durable::artifacts::ArtifactReadHandle> {
        let file = ArtifactStore::open_archive_reader(&self.root, &manifest.artifact_id)?;
        if file.len != manifest.bytes || file.seal.digest() != digest {
            return Err(error("artifact changed after capture"));
        }
        Ok(file)
    }

    pub fn each(
        &self,
        cancel: &CancellationToken,
        mut visit: impl FnMut(ArtifactManifest, &[u8]) -> io::Result<()>,
    ) -> io::Result<()> {
        // LEFT JOIN is essential. A missing or unsettled required ID is an
        // export failure, while unrelated active writers may be ignored.
        let mut query = self
            .db
            .prepare(
                "SELECT r.conversation, r.id, r.metadata, s.bytes, s.digest
            FROM refs r LEFT JOIN sealed s ON s.id = r.id ORDER BY r.conversation, r.id",
            )
            .map_err(error)?;
        let mut rows = query.query([]).map_err(error)?;
        while let Some(row) = rows.next().map_err(error)? {
            check_cancel(cancel)?;
            let conversation: String = row.get(0).map_err(error)?;
            let id: String = row.get(1).map_err(error)?;
            let metadata: String = row.get(2).map_err(error)?;
            let bytes: String = row.get(3).map_err(error)?;
            let digest: Vec<u8> = row.get(4).map_err(error)?;
            visit(
                ArtifactManifest {
                    entry: format!("artifacts/{conversation}/{id}/content"),
                    conversation_id: ConversationId::new(conversation),
                    artifact_id: ArtifactId::new(id),
                    metadata: serde_json::from_str(&metadata).map_err(error)?,
                    bytes: bytes.parse().map_err(error)?,
                },
                &digest,
            )?;
        }
        Ok(())
    }
}

pub(super) struct ManifestRows<'a>(pub &'a ArtifactIndex, pub &'a CancellationToken);
impl serde::Serialize for ManifestRows<'_> {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut seq = serializer.serialize_seq(None)?;
        self.0
            .each(self.1, |manifest, _| {
                seq.serialize_element(&manifest).map_err(error)
            })
            .map_err(S::Error::custom)?;
        seq.end()
    }
}
