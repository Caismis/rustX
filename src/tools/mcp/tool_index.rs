use super::{CanonicalMcpTool, McpError};
use rusqlite::{Connection, params};
use std::io;

pub(super) struct ToolIndex {
    db: Connection,
    pub(super) total: usize,
    pub(super) bytes: usize,
    pub(super) cursors: usize,
}

fn failure(_: impl std::fmt::Display) -> McpError {
    McpError::Discovery("cannot index MCP catalog".into())
}

impl ToolIndex {
    pub(super) fn new() -> Result<Self, McpError> {
        let db = crate::catalog_index::open().map_err(failure)?;
        db.execute_batch(
            "CREATE TABLE tools(name TEXT PRIMARY KEY, declaration BLOB) WITHOUT ROWID;
            CREATE TABLE cursors(digest BLOB PRIMARY KEY) WITHOUT ROWID; BEGIN",
        )
        .map_err(failure)?;
        Ok(Self {
            db,
            total: 0,
            bytes: 0,
            cursors: 0,
        })
    }
    pub(super) fn remember(&mut self, digest: &[u8]) -> Result<bool, McpError> {
        let added = self
            .db
            .prepare_cached("INSERT OR IGNORE INTO cursors VALUES(?)")
            .map_err(failure)?
            .execute([digest])
            .map_err(failure)?;
        self.cursors += added;
        Ok(added != 0)
    }
    pub(super) fn insert(&mut self, tool: &CanonicalMcpTool) -> Result<usize, McpError> {
        let data = serde_json::to_vec(tool).map_err(failure)?;
        if self
            .db
            .prepare_cached("INSERT OR IGNORE INTO tools VALUES(?,?)")
            .map_err(failure)?
            .execute(params![tool.name, data])
            .map_err(failure)?
            == 0
        {
            return Err(McpError::Discovery(
                "invalid or duplicate MCP catalog declarations".into(),
            ));
        }
        self.total += 1;
        self.bytes += data.len();
        Ok(data.len())
    }
    pub(super) fn visit(&self, mut visit: impl FnMut(&[u8]) -> io::Result<()>) -> io::Result<()> {
        let mut statement = self
            .db
            .prepare("SELECT declaration FROM tools ORDER BY name")
            .map_err(io::Error::other)?;
        let mut rows = statement.query([]).map_err(io::Error::other)?;
        while let Some(row) = rows.next().map_err(io::Error::other)? {
            visit(
                row.get_ref(0)
                    .map_err(io::Error::other)?
                    .as_blob()
                    .map_err(io::Error::other)?,
            )?;
        }
        Ok(())
    }
    pub(super) fn declarations(
        &self,
        cancelled: impl Fn() -> bool,
    ) -> Result<(Vec<CanonicalMcpTool>, Vec<usize>), McpError> {
        let mut tools = Vec::with_capacity(self.total);
        let mut widths = Vec::with_capacity(self.total);
        self.visit(|bytes| {
            if cancelled() {
                return Err(io::ErrorKind::Interrupted.into());
            }
            tools.push(serde_json::from_slice(bytes)?);
            widths.push(bytes.len());
            Ok(())
        })
        .map_err(failure)?;
        Ok((tools, widths))
    }
    #[cfg(test)]
    pub(super) fn storage_bytes(&self) -> (usize, usize) {
        crate::catalog_index::storage_bytes(&self.db)
    }
}
