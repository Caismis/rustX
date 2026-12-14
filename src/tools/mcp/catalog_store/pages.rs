//! Management continuations for complete observations too large for the hot
//! declaration cache. Only the publication ticket can install a spill. The
//! unlinked file closes on expiry, replacement or revocation, and readers
//! never have to decode the entire catalog to serve the next page.
use super::{BYTE_BUDGET, CAPACITY, CatalogKey, CatalogTicket, McpCatalogSnapshot, TTL, store};
use crate::tools::mcp::{
    CanonicalMcpTool, McpNegotiatedCapabilities,
    catalog::{McpServerDisplay, TOOL_PAGE_BYTES},
};
use crate::tools::mcp::{McpDiscoveryOutcome, McpError, tool_index::ToolIndex};
use std::fs::File;
use std::io::{self, BufWriter, Seek, SeekFrom, Write};
use std::os::unix::fs::FileExt;
use std::sync::Arc;
use tokio::time::Instant;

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

#[derive(Clone)]
pub(crate) enum ManagementCatalog {
    Hot(Arc<McpCatalogSnapshot>),
    Disk(Arc<Spill>),
}

impl ManagementCatalog {
    pub(in crate::tools::mcp) fn build(
        index: &ToolIndex,
        server: McpServerDisplay,
        capabilities: McpNegotiatedCapabilities,
        instructions: Option<Arc<str>>,
        cancelled: impl Fn() -> bool,
    ) -> Result<Self, McpError> {
        if index.bytes <= BYTE_BUDGET {
            let snapshot = McpCatalogSnapshot::new(Arc::new(McpDiscoveryOutcome {
                instructions: instructions.clone(),
                server: server.clone(),
                capabilities,
                tools: index.declarations(&cancelled)?,
            }));
            if snapshot.encoded_bytes <= BYTE_BUDGET {
                return Ok(Self::Hot(snapshot));
            }
        }
        Self::spill(index, server, capabilities, instructions, cancelled)
            .map_err(|_| McpError::Discovery("cannot store MCP tool catalog".into()))
    }
    pub(super) fn spill(
        index: &ToolIndex,
        server: McpServerDisplay,
        capabilities: McpNegotiatedCapabilities,
        instructions: Option<Arc<str>>,
        cancelled: impl Fn() -> bool,
    ) -> io::Result<Self> {
        // Write the offset table and payload through independent file positions.
        let file = tempfile::tempfile()?;
        let mut position = (index.total as u64 + 1) * 8;
        let mut data = BufWriter::new(&file);
        data.seek(SeekFrom::Start(position))?;
        file.write_all_at(&position.to_le_bytes(), 0)?;
        let mut offset = 0;
        index.visit(|bytes| {
            if cancelled() {
                return Err(io::ErrorKind::Interrupted.into());
            }
            data.write_all(bytes)?;
            position += bytes.len() as u64;
            offset += 8;
            file.write_all_at(&position.to_le_bytes(), offset)
        })?;
        data.flush()?;
        drop(data);
        Ok(Self::Disk(Arc::new(Spill {
            file,
            instructions,
            total: index.total,
            capabilities,
            server,
            observed_at: Instant::now(),
            version: super::NEXT_VERSION.fetch_add(1, std::sync::atomic::Ordering::Relaxed),
        })))
    }
    // Only consumers explicitly requesting the complete native declaration set
    // materialize it. Connection retention and invocation use the indexed view.
    pub(in crate::tools::mcp) fn discovery(&self) -> Result<Arc<McpDiscoveryOutcome>, McpError> {
        match self {
            Self::Hot(snapshot) => Ok(snapshot.discovery.clone()),
            Self::Disk(spill) => {
                let mut tools = Vec::with_capacity(spill.total);
                while tools.len() < spill.total {
                    tools.extend(
                        spill
                            .window(tools.len(), TOOL_PAGE_BYTES)
                            .map_err(read_error)?
                            .tools,
                    );
                }
                Ok(Arc::new(McpDiscoveryOutcome {
                    tools,
                    instructions: spill.instructions.clone(),
                    server: spill.server.clone(),
                    capabilities: spill.capabilities,
                }))
            }
        }
    }
    pub(in crate::tools::mcp) fn validates(
        &self,
        expected: &CanonicalMcpTool,
    ) -> Result<bool, McpError> {
        let matches = |tool: &CanonicalMcpTool| {
            tool.input_schema == expected.input_schema
                && tool.output_schema == expected.output_schema
        };
        match self {
            Self::Hot(snapshot) => {
                let tools = &snapshot.discovery.tools;
                Ok(tools
                    .binary_search_by(|tool| tool.name.cmp(&expected.name))
                    .is_ok_and(|index| matches(&tools[index])))
            }
            Self::Disk(spill) => {
                let (mut start, mut end) = (0, spill.total);
                while start < end {
                    let mid = start + (end - start) / 2;
                    let row = spill.window(mid, 0).map_err(read_error)?;
                    let tool = &row.tools[0];
                    match tool.name.cmp(&expected.name) {
                        std::cmp::Ordering::Equal => return Ok(matches(tool)),
                        std::cmp::Ordering::Less => start = mid + 1,
                        std::cmp::Ordering::Greater => end = mid,
                    }
                }
                Ok(false)
            }
        }
    }
    pub(crate) fn version(&self) -> u64 {
        match self {
            Self::Hot(snapshot) => snapshot.version,
            Self::Disk(spill) => spill.version,
        }
    }
    pub(crate) fn window(&self, budget: usize) -> io::Result<ToolWindow> {
        match self {
            Self::Hot(snapshot) => Ok(snapshot.window(0, budget)),
            Self::Disk(spill) => spill.window(0, budget),
        }
    }
}

fn read_error(_: io::Error) -> McpError {
    McpError::Discovery("cannot read MCP catalog".into())
}

pub(crate) struct Spill {
    version: u64,
    observed_at: Instant,
    capabilities: McpNegotiatedCapabilities,
    server: McpServerDisplay,
    instructions: Option<Arc<str>>,
    total: usize,
    file: File,
}

impl Spill {
    fn window(&self, offset: usize, budget: usize) -> io::Result<ToolWindow> {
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
            if index > offset && bytes + size > budget {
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
    pub(crate) fn publish_management(
        self,
        snapshot: ManagementCatalog,
        cancelled: impl Fn() -> bool,
    ) {
        let spill = match snapshot {
            ManagementCatalog::Hot(snapshot) => {
                self.publish(snapshot, cancelled);
                return;
            }
            ManagementCatalog::Disk(spill) => spill,
        };
        let mut store = store().lock().expect("MCP catalog store");
        if store.tickets.get(&self.key) == Some(&self.sequence) && !cancelled() {
            store.remove(self.key);
            store
                .spills
                .retain(|(_, spill)| spill.observed_at.elapsed() < TTL);
            if store.spills.len() >= CAPACITY {
                store.spills.pop_front();
            }
            store.spills.push_back((self.key, spill));
        }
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
    let window = tokio::task::spawn_blocking(move || spill.window(offset, TOOL_PAGE_BYTES))
        .await
        .map_err(io::Error::other)??;
    Ok(retained(key, window.version).then_some(window))
}
