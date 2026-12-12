//! Child-local authorization and cleanup evidence. Only this relay can
//! translate its logical MCP keys to the parent's physical keys.

use super::{ChildMcpOperation, ChildOperation, OperationId};
use rusqlite::{Connection, OptionalExtension, params};
use std::io;

pub(super) struct Identities(Connection);

impl Identities {
    pub(super) fn new() -> io::Result<Self> {
        let db = Connection::open("").map_err(io::Error::other)?;
        db.execute_batch(
            "CREATE TABLE process (id BLOB PRIMARY KEY, record BLOB NOT NULL, pending INTEGER NOT NULL) WITHOUT ROWID;
             CREATE INDEX process_cleanup ON process(pending) WHERE pending=1;
             CREATE TABLE mcp (id BLOB PRIMARY KEY, record BLOB NOT NULL, pending INTEGER NOT NULL) WITHOUT ROWID;
             CREATE INDEX mcp_cleanup ON mcp(pending) WHERE pending=1;",
        ).map_err(io::Error::other)?;
        Ok(Self(db))
    }

    fn get<T: serde::de::DeserializeOwned>(
        &self,
        sql: &str,
        id: OperationId,
    ) -> io::Result<Option<T>> {
        let bytes: Option<Vec<u8>> = self
            .0
            .query_row(sql, [id.as_u128().to_be_bytes()], |row| row.get(0))
            .optional()
            .map_err(io::Error::other)?;
        bytes
            .map(|bytes| serde_json::from_slice(&bytes).map_err(io::Error::other))
            .transpose()
    }

    pub(super) fn process(&self, id: OperationId) -> io::Result<Option<ChildOperation>> {
        self.get("SELECT record FROM process WHERE id=?", id)
    }

    pub(super) fn save_process(&self, operation: &ChildOperation) -> io::Result<()> {
        let pending = !(operation.physically_settled
            && operation.journal_released
            && operation.capture_disposed);
        self.0
            .execute(
                "INSERT OR REPLACE INTO process VALUES (?,?,?)",
                params![
                    operation.key.operation.as_u128().to_be_bytes(),
                    serde_json::to_vec(operation)?,
                    pending
                ],
            )
            .map_err(io::Error::other)?;
        Ok(())
    }

    pub(super) fn mcp(&self, id: OperationId) -> io::Result<Option<ChildMcpOperation>> {
        self.get("SELECT record FROM mcp WHERE id=?", id)
    }

    pub(super) fn save_mcp(&self, operation: &ChildMcpOperation) -> io::Result<()> {
        self.0
            .execute(
                "INSERT OR REPLACE INTO mcp VALUES (?,?,?)",
                params![
                    operation.key.operation.as_u128().to_be_bytes(),
                    serde_json::to_vec(operation)?,
                    operation.retained
                ],
            )
            .map_err(io::Error::other)?;
        Ok(())
    }

    pub(super) fn forget_unsent_mcp(&self, id: OperationId) -> io::Result<()> {
        self.0
            .execute(
                "DELETE FROM mcp WHERE id=? AND pending=0",
                [id.as_u128().to_be_bytes()],
            )
            .map_err(io::Error::other)?;
        Ok(())
    }

    // Stream outstanding duties only. Keep the index through physical cleanup.
    pub(super) fn release(
        &self,
        process: impl Fn(ChildOperation) -> io::Result<()>,
        mcp: impl Fn(ChildMcpOperation) -> io::Result<()>,
    ) -> io::Result<()> {
        self.pending("SELECT record FROM process WHERE pending=1", process)?;
        self.pending("SELECT record FROM mcp WHERE pending=1", mcp)
    }

    fn pending<T: serde::de::DeserializeOwned>(
        &self,
        sql: &str,
        release: impl Fn(T) -> io::Result<()>,
    ) -> io::Result<()> {
        let mut statement = self.0.prepare(sql).map_err(io::Error::other)?;
        let mut rows = statement.query([]).map_err(io::Error::other)?;
        while let Some(row) = rows.next().map_err(io::Error::other)? {
            let bytes: Vec<u8> = row.get(0).map_err(io::Error::other)?;
            release(serde_json::from_slice(&bytes)?)?;
        }
        Ok(())
    }
}
