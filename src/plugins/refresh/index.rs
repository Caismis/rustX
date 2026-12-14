use super::{
    CancellationSignal, CollectionAccess, Digest, EntryKind, LocalExecutionEndpoint,
    MAX_RESOURCE_BYTES, Path, PluginBindingKey, PluginRef, PluginRefreshState, PluginRelease,
    ReadBudget, Sha256, io, release_key,
};
use rusqlite::{Connection, OptionalExtension, params};
use std::sync::{Arc, Mutex};

#[derive(Debug)]
pub(in crate::plugins) struct RefreshIndex(Arc<Mutex<Connection>>);

#[derive(Debug, Default, Clone)]
pub(crate) struct PluginRefreshHistory {
    index: Option<(Arc<Mutex<Connection>>, PluginBindingKey)>,
    latest: Option<String>,
}

impl PluginRefreshHistory {
    pub(crate) fn latest(&self) -> Option<&str> {
        self.latest.as_deref()
    }

    pub(crate) fn lookup(&self, name: &str, release: &PluginRelease) -> io::Result<Option<String>> {
        let Some((db, binding)) = &self.index else {
            return Ok(None);
        };
        db.lock()
            .unwrap()
            .query_row(
                "SELECT revision FROM history WHERE binding=? AND release=?",
                params![binding.as_str(), release_key(name, release)],
                |row| row.get(0),
            )
            .optional()
            .map_err(io::Error::other)
    }
}

impl RefreshIndex {
    pub(super) fn new() -> io::Result<Self> {
        let db = crate::catalog_index::open()?;
        db.execute_batch("
            CREATE TABLE history(seq INTEGER PRIMARY KEY, binding TEXT, release TEXT, revision TEXT, UNIQUE(binding,release));
            CREATE INDEX publication ON history(binding,seq DESC);
            CREATE TABLE live(binding TEXT PRIMARY KEY) WITHOUT ROWID;
            CREATE TABLE pages(digest TEXT PRIMARY KEY) WITHOUT ROWID;
            BEGIN").map_err(io::Error::other)?;
        Ok(Self(Arc::new(Mutex::new(db))))
    }

    pub(super) fn append(
        &self,
        page: PluginRefreshState,
        budget: &ReadBudget<'_>,
    ) -> io::Result<()> {
        let db = self.0.lock().unwrap();
        if let Some(previous) = page.previous
            && db
                .execute("INSERT OR IGNORE INTO pages VALUES(?)", [previous])
                .map_err(io::Error::other)?
                == 0
        {
            return Err(io::ErrorKind::InvalidData.into());
        }
        let mut insert = db
            .prepare("INSERT OR IGNORE INTO history(binding,release,revision) VALUES(?,?,?)")
            .map_err(io::Error::other)?;
        for (binding, history) in page.revisions {
            for (key, revision) in history.into_iter().rev() {
                budget.check()?;
                if insert
                    .execute(params![binding.as_str(), key, revision])
                    .map_err(io::Error::other)?
                    == 0
                {
                    return Err(io::ErrorKind::InvalidData.into());
                }
            }
        }
        Ok(())
    }

    pub(in crate::plugins) fn history(
        &self,
        binding: &PluginBindingKey,
    ) -> io::Result<PluginRefreshHistory> {
        let latest = self
            .0
            .lock()
            .unwrap()
            .query_row(
                "SELECT revision FROM history WHERE binding=? ORDER BY seq LIMIT 1",
                [binding.as_str()],
                |row| row.get(0),
            )
            .optional()
            .map_err(io::Error::other)?;
        Ok(PluginRefreshHistory {
            index: Some((self.0.clone(), binding.clone())),
            latest,
        })
    }

    pub(super) fn advance(
        &self,
        reference: &PluginRef,
        expected: Option<&str>,
        collection: &Path,
        endpoint: Option<&LocalExecutionEndpoint>,
    ) -> io::Result<String> {
        let binding = &reference.source.binding;
        if self.history(binding)?.latest() != expected {
            return Err(io::ErrorKind::AlreadyExists.into());
        }
        let signal = CancellationSignal::default();
        let access = endpoint.map_or(CollectionAccess::Local, CollectionAccess::Workspace);
        let db = self.0.lock().unwrap();
        let mut found = false;
        access.visit_installations(collection, &ReadBudget::new(&signal), |slot, kind| {
            if kind == EntryKind::Directory {
                found |= &slot == binding;
                db.execute("INSERT INTO live VALUES(?)", [slot.as_str()])
                    .map_err(io::Error::other)?;
            }
            Ok(())
        })?;
        if !found {
            return Err(io::ErrorKind::AlreadyExists.into());
        }
        db.execute("DELETE FROM history WHERE binding NOT IN live", [])
            .map_err(io::Error::other)?;
        let revision = uuid::Uuid::new_v4().simple().to_string();
        db.execute(
            "INSERT OR REPLACE INTO history VALUES(0,?,?,?)",
            params![
                binding.as_str(),
                release_key(&reference.name, &reference.release),
                revision
            ],
        )
        .map_err(io::Error::other)?;
        Ok(revision)
    }

    #[cfg(test)]
    pub(super) fn storage_bytes(&self) -> (usize, usize) {
        let db = self.0.lock().unwrap();
        crate::catalog_index::storage_bytes(&db)
    }

    pub(super) fn encode(
        self,
        mut store: impl FnMut(&str, &[u8]) -> io::Result<()>,
    ) -> io::Result<Vec<u8>> {
        let limit = usize::try_from(MAX_RESOURCE_BYTES).map_err(io::Error::other)?;
        let mut page = PluginRefreshState::default();
        let mut weight = 128;
        let db = self.0.lock().unwrap();
        let mut statement = db
            .prepare("SELECT binding,release,revision FROM history ORDER BY binding,seq DESC")
            .map_err(io::Error::other)?;
        let rows = statement
            .query_map([], |row| {
                Ok((
                    row.get::<_, String>(0)?,
                    row.get::<_, String>(1)?,
                    row.get::<_, String>(2)?,
                ))
            })
            .map_err(io::Error::other)?;
        for row in rows {
            let (binding, key, revision) = row.map_err(io::Error::other)?;
            let binding = PluginBindingKey::try_from(binding).map_err(io::Error::other)?;
            let binding_bytes = serde_json::to_vec(&binding)
                .map_err(io::Error::other)?
                .len()
                + 4;
            let pair_bytes = key.len() + revision.len() + 8;
            let key_bytes = if page.revisions.contains_key(&binding) {
                0
            } else {
                binding_bytes
            };
            if weight + key_bytes + pair_bytes > limit {
                let bytes = rustx_bounded_json::encode_capped_bytes(&page, limit)
                    .map_err(io::Error::other)?;
                let digest = format!("{:x}", Sha256::digest(&bytes));
                store(&digest, &bytes)?;
                page = PluginRefreshState {
                    previous: Some(digest),
                    ..Default::default()
                };
                weight = 128 + binding_bytes;
            } else {
                weight += key_bytes;
            }
            weight += pair_bytes;
            page.revisions
                .entry(binding)
                .or_default()
                .push((key, revision));
        }
        rustx_bounded_json::encode_capped_bytes(&page, limit).map_err(io::Error::other)
    }
}
