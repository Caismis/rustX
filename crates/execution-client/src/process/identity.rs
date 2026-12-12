//! A private temporary SQLite database per binding generation. The binding
//! gate supplies the rest of the key. Only the UUID and small replay facts
//! go to disk, never a spec, environment, command or output journal.

use std::sync::{
    Mutex, MutexGuard,
    atomic::{AtomicBool, Ordering},
};

use rusqlite::{Connection, OptionalExtension, params};
use rustx_execution_protocol::process::OperationId;

use super::Minimal;
use crate::mcp::Retired;

pub(super) struct Index {
    db: Mutex<Connection>,
    failed: AtomicBool,
    #[cfg(test)]
    pub(super) reservation_hold: Mutex<Option<super::CaptureHold>>,
}

impl Index {
    pub(super) fn new() -> std::io::Result<Self> {
        // SQLite's empty filename creates a private auto-deleted temporary
        // database with a bounded page cache. Reattachment keeps this handle.
        let db = Connection::open("").map_err(std::io::Error::other)?;
        db.execute_batch(
            "CREATE TABLE process (id BLOB PRIMARY KEY, terminal BLOB) WITHOUT ROWID;
             CREATE TABLE mcp (id BLOB PRIMARY KEY, terminal BLOB) WITHOUT ROWID;",
        )
        .map_err(std::io::Error::other)?;
        Ok(Self {
            db: Mutex::new(db),
            failed: AtomicBool::new(false),
            #[cfg(test)]
            reservation_hold: Mutex::default(),
        })
    }

    pub(super) fn failed(&self) -> bool {
        self.failed.load(Ordering::Acquire)
    }

    pub(super) fn fence(&self) {
        self.failed.store(true, Ordering::Release);
    }

    // Acquire before the live registry, never from inside it. Control can
    // always signal a live operation, even while a disk write is stalled.
    pub(super) fn lock(&self) -> Access<'_> {
        Access {
            index: self,
            db: self.db.lock().expect("execution identity index"),
        }
    }
}

pub(crate) struct Access<'a> {
    index: &'a Index,
    db: MutexGuard<'a, Connection>,
}

impl Access<'_> {
    fn check<T, E: std::fmt::Display>(&self, result: Result<T, E>) -> Result<T, ()> {
        result.map_err(|error| {
            self.index.fence();
            tracing::error!(%error, "execution identity storage unavailable");
        })
    }

    fn read<T: serde::de::DeserializeOwned>(
        &self,
        sql: &str,
        id: OperationId,
    ) -> Result<Option<T>, ()> {
        let bytes: Option<Vec<u8>> = self.check(
            self.db
                .query_row(sql, [id.as_u128().to_be_bytes()], |row| row.get(0))
                .optional(),
        )?;
        bytes
            .map(|bytes| self.check(serde_json::from_slice(&bytes)))
            .transpose()
    }

    fn write(
        &self,
        sql: &str,
        id: OperationId,
        value: Option<&impl serde::Serialize>,
    ) -> Result<(), ()> {
        let bytes = self.check(value.map(serde_json::to_vec).transpose())?;
        self.check(
            self.db
                .execute(sql, params![id.as_u128().to_be_bytes(), bytes]),
        )?;
        Ok(())
    }

    pub(super) fn process(&self, id: OperationId) -> Result<Option<Minimal>, ()> {
        self.read(
            "SELECT terminal FROM process WHERE id=? AND terminal IS NOT NULL",
            id,
        )
    }

    // A NULL terminal reserves storage before START. An abandoned preparation
    // with no physical effect may reuse that reservation. Never erase a fact.
    pub(super) fn reserve_process(&self, id: OperationId) -> Result<(), ()> {
        self.write(
            "INSERT OR IGNORE INTO process VALUES (?,?)",
            id,
            None::<&Minimal>,
        )?;
        #[cfg(test)]
        if let Some((entered, resume)) = self.index.reservation_hold.lock().unwrap().take() {
            entered.send(()).unwrap();
            resume.recv().unwrap();
        }
        Ok(())
    }

    pub(super) fn retire_process(&self, id: OperationId, record: &Minimal) -> Result<(), ()> {
        debug_assert!(record.snapshot.physical_settlement_proven);
        self.write(
            "INSERT OR REPLACE INTO process VALUES (?,?)",
            id,
            Some(record),
        )
    }

    pub(crate) fn mcp(&self, id: OperationId) -> Result<Option<Retired>, ()> {
        self.read(
            "SELECT terminal FROM mcp WHERE id=? AND terminal IS NOT NULL",
            id,
        )
    }

    pub(crate) fn reserve_mcp(&self, id: OperationId) -> Result<(), ()> {
        if self.index.failed() {
            return Err(());
        }
        self.write(
            "INSERT OR IGNORE INTO mcp VALUES (?,?)",
            id,
            None::<&Retired>,
        )
    }

    pub(crate) fn retire_mcp(&self, id: OperationId, record: &Retired) -> Result<(), ()> {
        self.write("INSERT OR REPLACE INTO mcp VALUES (?,?)", id, Some(record))
    }

    #[cfg(test)]
    pub(crate) fn refuse_writes(&self) {
        self.db.execute_batch("PRAGMA query_only = ON").unwrap();
    }
}
