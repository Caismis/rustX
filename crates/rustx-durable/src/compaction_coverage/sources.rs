//! Private, file-backed ordering index for a single Summary operation.
use rusqlite::{Connection, params};
use rustx_types::model::projected::{
    CanonicalMessageRef, CheckpointSourceRef, DerivedModelMessage, SourceRefs, SourceWriter,
};
use std::io;

pub struct SummarySources(Connection);

impl SummarySources {
    pub fn new() -> io::Result<Self> {
        // An empty SQLite filename creates a private, automatically deleted database.
        let db = Connection::open("").map_err(io::Error::other)?;
        db.execute_batch(
            "PRAGMA cache_size=-256; PRAGMA journal_mode=OFF;
            CREATE TABLE sources(kind INTEGER, id TEXT, body BLOB NOT NULL,
                PRIMARY KEY(kind,id)) WITHOUT ROWID; BEGIN",
        )
        .map_err(io::Error::other)?;
        Ok(Self(db))
    }

    fn insert(&self, kind: i32, id: &str, source: &impl serde::Serialize) -> io::Result<bool> {
        let body = serde_json::to_vec(source)?;
        let inserted = self
            .0
            .prepare_cached("INSERT INTO sources VALUES(?,?,?) ON CONFLICT(kind,id) DO NOTHING")
            .map_err(io::Error::other)?
            .execute(params![kind, id, body])
            .map_err(io::Error::other)?;
        if inserted == 1 {
            return Ok(true);
        }
        let matches: bool = self
            .0
            .prepare_cached("SELECT body=? FROM sources WHERE kind=? AND id=?")
            .map_err(io::Error::other)?
            .query_row(params![body, kind, id], |row| row.get(0))
            .map_err(io::Error::other)?;
        if !matches {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "conflicting summary source",
            ));
        }
        Ok(false)
    }
    pub fn original(&self, source: &CanonicalMessageRef) -> io::Result<bool> {
        self.insert(0, source.message_id.as_str(), source)
    }
    pub fn parent(&self, source: &CheckpointSourceRef) -> io::Result<bool> {
        self.insert(1, source.checkpoint_id.as_str(), source)
    }
    pub(crate) fn observe_path(&self, path: &str, modified: bool) -> io::Result<bool> {
        self.insert(if modified { 3 } else { 2 }, path, &())
    }
    // Compare in index order, including multiplicity, without writing a second proof.
    pub(super) fn matches(&self, summary: &DerivedModelMessage) -> io::Result<bool> {
        let mut statement = self
            .0
            .prepare("SELECT body FROM sources ORDER BY kind,id")
            .map_err(io::Error::other)?;
        let mut rows = statement.query([]).map_err(io::Error::other)?;
        let originals = summary
            .sources
            .try_iter()
            .map(|r| serde_json::to_vec(&r?).map_err(io::Error::from));
        let parents = summary
            .checkpoint_sources
            .try_iter()
            .map(|r| serde_json::to_vec(&r?).map_err(io::Error::from));
        for entry in originals.chain(parents) {
            let Some(row) = rows.next().map_err(io::Error::other)? else {
                return Ok(false);
            };
            if row.get::<_, Vec<u8>>(0).map_err(io::Error::other)? != entry? {
                return Ok(false);
            }
        }
        Ok(rows.next().map_err(io::Error::other)?.is_none())
    }
    fn ordered<T: serde::Serialize + serde::de::DeserializeOwned>(
        &self,
        kind: i32,
    ) -> io::Result<SourceRefs<T>> {
        let mut statement = self
            .0
            .prepare("SELECT body FROM sources WHERE kind=? ORDER BY id")
            .map_err(io::Error::other)?;
        let mut rows = statement.query([kind]).map_err(io::Error::other)?;
        let mut writer = SourceWriter::default();
        while let Some(row) = rows.next().map_err(io::Error::other)? {
            let body: Vec<u8> = row.get(0).map_err(io::Error::other)?;
            writer.push(serde_json::from_slice(&body)?)?;
        }
        writer.finish()
    }
    pub fn originals(&self) -> io::Result<SourceRefs<CanonicalMessageRef>> {
        self.ordered(0)
    }
    pub fn parents(&self) -> io::Result<SourceRefs<CheckpointSourceRef>> {
        self.ordered(1)
    }
}
