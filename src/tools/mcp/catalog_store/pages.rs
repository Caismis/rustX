//! Management continuations for complete observations too large for the hot
//! declaration cache. Only the publication ticket can install a spill. The
//! unlinked file closes on expiry, replacement or revocation, and readers
//! never have to decode the entire catalog to serve the next page.
use super::{BYTE_BUDGET, CAPACITY, CatalogKey, CatalogTicket, McpCatalogSnapshot, TTL, store};
use crate::tools::mcp::{
    CanonicalMcpTool, McpNegotiatedCapabilities,
    catalog::{McpServerDisplay, TOOL_PAGE_BYTES},
};
use std::fs::File;
use std::io::{self, BufWriter, Write};
use std::os::unix::fs::FileExt;
use std::sync::Arc;
use tokio::time::Instant;

/// This type is deliberately distinct from a complete discovery.
pub(crate) struct ToolWindow {
    pub(crate) version: u64,
    pub(crate) offset: usize,
    pub(crate) total: usize,
    pub(crate) server: McpServerDisplay,
    pub(crate) capabilities: McpNegotiatedCapabilities,
    pub(crate) tools: Vec<CanonicalMcpTool>,
    pub(crate) tool_bytes: Vec<usize>,
}

impl McpCatalogSnapshot {
    pub(crate) fn window(&self, offset: usize, budget: usize) -> ToolWindow {
        let mut bytes = 0;
        let mut end = offset;
        for size in &self.tool_bytes[offset..] {
            if end != offset && bytes + size > budget {
                break;
            }
            bytes += size;
            end += 1;
        }
        ToolWindow {
            version: self.version,
            offset,
            total: self.discovery.tools.len(),
            server: self.discovery.server.clone(),
            capabilities: self.discovery.capabilities,
            tools: self.discovery.tools[offset..end].to_vec(),
            tool_bytes: self.tool_bytes[offset..end].to_vec(),
        }
    }
}

pub(super) struct Spill {
    version: u64,
    observed_at: Instant,
    capabilities: McpNegotiatedCapabilities,
    server: McpServerDisplay,
    total: usize,
    file: File,
}

impl Spill {
    fn write(
        snapshot: &McpCatalogSnapshot,
        cancelled: &impl Fn() -> bool,
    ) -> io::Result<Option<Self>> {
        // An on-disk offset table keeps even the index out of the hot cache.
        let mut file = BufWriter::new(tempfile::tempfile()?);
        let mut position = (snapshot.tool_bytes.len() as u64 + 1) * 8;
        file.write_all(&position.to_le_bytes())?;
        for &size in &snapshot.tool_bytes {
            if cancelled() {
                return Ok(None);
            }
            position += size as u64;
            file.write_all(&position.to_le_bytes())?;
        }
        for tool in &snapshot.discovery.tools {
            if cancelled() {
                return Ok(None);
            }
            serde_json::to_writer(&mut file, tool)?;
        }
        Ok(Some(Self {
            version: snapshot.version,
            observed_at: snapshot.observed_at,
            server: snapshot.discovery.server.clone(),
            capabilities: snapshot.discovery.capabilities,
            total: snapshot.discovery.tools.len(),
            file: file
                .into_inner()
                .map_err(std::io::IntoInnerError::into_error)?,
        }))
    }

    fn window(&self, offset: usize) -> io::Result<ToolWindow> {
        let mut window = ToolWindow {
            version: self.version,
            offset,
            total: self.total,
            server: self.server.clone(),
            capabilities: self.capabilities,
            tools: Vec::new(),
            tool_bytes: Vec::new(),
        };
        let mut bytes = 0;
        for index in offset..self.total {
            let mut bounds = [0; 16];
            self.file.read_exact_at(&mut bounds, index as u64 * 8)?;
            let start = u64::from_le_bytes(bounds[..8].try_into().unwrap());
            let end = u64::from_le_bytes(bounds[8..].try_into().unwrap());
            let size = end
                .checked_sub(start)
                .and_then(|n| usize::try_from(n).ok())
                .ok_or_else(|| io::Error::other("invalid MCP catalog index"))?;
            if index > offset && bytes + size > TOOL_PAGE_BYTES {
                break;
            }
            let mut data = vec![0; size];
            self.file.read_exact_at(&mut data, start)?;
            window.tools.push(serde_json::from_slice(&data)?);
            window.tool_bytes.push(size);
            bytes += size;
        }
        Ok(window)
    }
}

impl CatalogTicket {
    pub(crate) async fn publish_management(
        self,
        snapshot: Arc<McpCatalogSnapshot>,
        cancelled: impl Fn() -> bool + Send + 'static,
    ) -> io::Result<()> {
        if snapshot.encoded_bytes <= BYTE_BUDGET {
            self.publish(snapshot, cancelled);
            return Ok(());
        }
        let (spill, cancelled) =
            tokio::task::spawn_blocking(move || (Spill::write(&snapshot, &cancelled), cancelled))
                .await
                .map_err(io::Error::other)?;
        let Some(spill) = spill? else { return Ok(()) };
        let mut store = store().lock().expect("MCP catalog store");
        if store.tickets.get(&self.key) == Some(&self.sequence) && !cancelled() {
            store.remove(self.key);
            store
                .spills
                .retain(|(_, spill)| spill.observed_at.elapsed() < TTL);
            if store.spills.len() >= CAPACITY {
                store.spills.pop_front();
            }
            store.spills.push_back((self.key, Arc::new(spill)));
        }
        Ok(())
    }
}

pub(crate) fn retained(key: CatalogKey, version: u64) -> bool {
    let mut store = store().lock().expect("MCP catalog store");
    store
        .spills
        .retain(|(_, spill)| spill.observed_at.elapsed() < TTL);
    store
        .get(key, Instant::now())
        .is_some_and(|snapshot| snapshot.version == version)
        || store
            .spills
            .iter()
            .any(|(stored, spill)| *stored == key && spill.version == version)
}

pub(crate) async fn continuation(
    key: CatalogKey,
    version: u64,
    offset: usize,
) -> io::Result<Option<ToolWindow>> {
    if offset == 0 {
        return Ok(None);
    }
    window(key, Some(version), offset).await
}

pub(crate) async fn first(key: CatalogKey) -> io::Result<Option<ToolWindow>> {
    window(key, None, 0).await
}

async fn window(
    key: CatalogKey,
    version: Option<u64>,
    offset: usize,
) -> io::Result<Option<ToolWindow>> {
    let matches =
        |observed, total| version.is_none_or(|expected| expected == observed && offset < total);
    if let Some(snapshot) = super::get(key) {
        return Ok(matches(snapshot.version, snapshot.discovery.tools.len())
            .then(|| snapshot.window(offset, TOOL_PAGE_BYTES)));
    }
    let spill = {
        let mut store = store().lock().expect("MCP catalog store");
        store
            .spills
            .retain(|(_, spill)| spill.observed_at.elapsed() < TTL);
        store
            .spills
            .iter()
            .find(|(stored, spill)| *stored == key && matches(spill.version, spill.total))
            .map(|(_, spill)| spill.clone())
    };
    let Some(spill) = spill else { return Ok(None) };
    let window = tokio::task::spawn_blocking(move || spill.window(offset))
        .await
        .map_err(io::Error::other)??;
    Ok(retained(key, window.version).then_some(window))
}
