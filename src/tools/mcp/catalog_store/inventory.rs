//! Resource and template observations use the same source authority, ticket
//! fence and retention policy as tools, with separate replacement domains.
use super::{CAPACITY, CatalogKey, CatalogTicket, McpCatalogStore, TTL, store};
use crate::tools::mcp::catalog::{CatalogKind, CatalogPage, ToolCatalogCursor};
use rusqlite::{Connection, OptionalExtension as _};
use std::{
    io,
    sync::{Arc, Mutex},
};
use tokio::time::Instant;

pub(super) struct Spill {
    version: u64,
    observed_at: Instant,
    db: Mutex<Connection>,
}

impl CatalogKey {
    pub(crate) fn inventory(self, kind: CatalogKind) -> Self {
        let namespace: &[u8] = match kind {
            CatalogKind::Resources | CatalogKind::ResourcesPage(_) => b"resources/list",
            CatalogKind::Templates | CatalogKind::TemplatesPage(_) => b"resources/templates/list",
            CatalogKind::Tools | CatalogKind::ToolsPage(_) => return self,
        };
        Self {
            inputs: self.cursor_digest(namespace),
            ..self
        }
    }
}

impl McpCatalogStore {
    pub(super) fn invalidate(&mut self, key: CatalogKey) {
        for key in [
            key,
            key.inventory(CatalogKind::Resources),
            key.inventory(CatalogKind::Templates),
        ] {
            self.remove(key);
            self.tickets.remove(&key);
        }
    }

    fn inventory(&mut self, key: CatalogKey, version: u64) -> Option<Arc<Spill>> {
        self.inventories
            .retain(|(_, spill)| spill.observed_at.elapsed() < TTL);
        self.inventories
            .iter()
            .find(|(stored, spill)| *stored == key && spill.version == version)
            .map(|(_, spill)| spill.clone())
    }
}

impl CatalogTicket {
    pub(crate) fn inventory_cursor(&self, scope: &[u8]) -> ToolCatalogCursor {
        ToolCatalogCursor {
            version: self.sequence,
            domain: self.key.cursor_digest(scope),
            offset: u32::MAX,
        }
    }

    pub(crate) fn publish_inventory(
        self,
        tail: Option<Connection>,
        cancelled: impl FnOnce() -> bool,
    ) -> bool {
        let mut store = store().lock().expect("MCP catalog store");
        if store.tickets.get(&self.key) != Some(&self.sequence) || cancelled() {
            return false;
        }
        store.remove(self.key);
        if let Some(db) = tail {
            store
                .inventories
                .retain(|(_, spill)| spill.observed_at.elapsed() < TTL);
            if store.inventories.len() >= CAPACITY {
                store.inventories.pop_front();
            }
            store.inventories.push_back((
                self.key,
                Arc::new(Spill {
                    version: self.sequence,
                    observed_at: Instant::now(),
                    db: Mutex::new(db),
                }),
            ));
        }
        true
    }
}

pub(crate) async fn inventory_continuation(
    key: CatalogKey,
    scope: &[u8],
    cursor: ToolCatalogCursor,
) -> io::Result<Option<CatalogPage>> {
    if cursor.offset == 0 || cursor.domain != key.cursor_digest(scope) {
        return Ok(None);
    }
    let lookup = || {
        store()
            .lock()
            .expect("MCP catalog store")
            .inventory(key, cursor.version)
    };
    let Some(spill) = lookup() else {
        return Ok(None);
    };
    let page = tokio::task::spawn_blocking(move || {
        let db = spill.db.lock().expect("MCP inventory index");
        let bytes: Option<Vec<u8>> = db
            .query_row(
                "SELECT page FROM pages WHERE offset = ?1",
                [cursor.offset],
                |row| row.get(0),
            )
            .optional()
            .map_err(io::Error::other)?;
        bytes
            .map(|bytes| serde_json::from_slice(&bytes).map_err(io::Error::other))
            .transpose()
    })
    .await
    .map_err(io::Error::other)??;
    // A source edit or newer scan may have won while the page was being read.
    Ok(lookup().and(page))
}
