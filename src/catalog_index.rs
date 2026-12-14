//! Private, disposable catalog indexes. SQLite owns the temporary file and removes it on close.
use rusqlite::{Connection, OptionalExtension, params};
use std::{
    ffi::OsString,
    io,
    os::unix::ffi::{OsStrExt, OsStringExt},
    path::{Path, PathBuf},
    sync::{Arc, Mutex},
};

pub(crate) fn open() -> io::Result<Connection> {
    let db = Connection::open("").map_err(io::Error::other)?;
    db.execute_batch("PRAGMA cache_size=-256; PRAGMA temp_store=FILE;")
        .map_err(io::Error::other)?;
    Ok(db)
}

/// Configured page cache budget and logical database bytes, including indexes.
#[cfg(test)]
pub(crate) fn storage_bytes(db: &Connection) -> (usize, usize) {
    let pragma = |sql| {
        usize::try_from(
            db.query_row(sql, [], |row| row.get::<_, i64>(0))
                .unwrap()
                .unsigned_abs(),
        )
        .unwrap()
    };
    (
        pragma("PRAGMA cache_size") * 1024,
        pragma("PRAGMA page_count") * pragma("PRAGMA page_size"),
    )
}

#[derive(Clone, Default)]
pub(crate) struct PathIndex {
    db: Option<Arc<Mutex<Connection>>>,
    len: usize,
}

/// Component separators sort before every valid filename byte, as in `Path::cmp`.
fn key(path: &Path) -> Vec<u8> {
    let mut bytes = Vec::new();
    for part in path.components() {
        bytes.extend_from_slice(part.as_os_str().as_bytes());
        bytes.push(0);
    }
    bytes
}

impl PathIndex {
    pub(crate) fn insert(&mut self, path: &Path, value: &[u8]) -> io::Result<bool> {
        if self.db.is_none() {
            let db = open()?;
            db.execute_batch(
                "CREATE TABLE paths(k BLOB PRIMARY KEY,path BLOB,value BLOB) WITHOUT ROWID; BEGIN",
            )
            .map_err(io::Error::other)?;
            self.db = Some(Arc::new(Mutex::new(db)));
        }
        let db = Arc::get_mut(self.db.as_mut().unwrap())
            .expect("only unpublished captures accept entries")
            .get_mut()
            .unwrap();
        let added = db
            .prepare_cached("INSERT OR IGNORE INTO paths VALUES(?,?,?)")
            .map_err(io::Error::other)?
            .execute(params![key(path), path.as_os_str().as_bytes(), value])
            .map_err(io::Error::other)?;
        self.len += added;
        Ok(added != 0)
    }
    pub(crate) fn get(&self, path: &Path) -> io::Result<Option<Vec<u8>>> {
        let Some(db) = &self.db else { return Ok(None) };
        db.lock()
            .unwrap()
            .query_row("SELECT value FROM paths WHERE k=?", [key(path)], |row| {
                row.get(0)
            })
            .optional()
            .map_err(io::Error::other)
    }
    pub(crate) fn same_paths(&self, other: &Self) -> io::Result<bool> {
        if self.len != other.len {
            return Ok(false);
        }
        for (left, right) in self.iter().zip(other.iter()) {
            if left? != right? {
                return Ok(false);
            }
        }
        Ok(true)
    }
    #[cfg(test)]
    pub(crate) fn storage_bytes(&self) -> (usize, usize) {
        storage_bytes(&self.db.as_ref().unwrap().lock().unwrap())
    }
    pub(crate) fn is_empty(&self) -> bool {
        self.len == 0
    }
    #[cfg(test)]
    pub(crate) fn len(&self) -> usize {
        self.len
    }
    pub(crate) fn iter(&self) -> impl Iterator<Item = io::Result<PathBuf>> + '_ {
        let mut after = Vec::<u8>::new();
        (0..self.len).map(move |_| {
            let db = self.db.as_ref().unwrap().lock().unwrap();
            let mut query = db
                .prepare_cached("SELECT k,path FROM paths WHERE k>? ORDER BY k LIMIT 1")
                .map_err(io::Error::other)?;
            let (next, bytes) = query
                .query_row([&after], |row| Ok((row.get(0)?, row.get(1)?)))
                .map_err(io::Error::other)?;
            after = next;
            Ok(PathBuf::from(OsString::from_vec(bytes)))
        })
    }
}
