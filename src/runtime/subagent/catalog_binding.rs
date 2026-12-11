use std::sync::Arc;

use serde::{Deserialize, Serialize};

use crate::capabilities::ToolSourceId;
use crate::tools::mcp::McpDiscoveryOutcome;

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub(crate) struct BoundCatalog {
    pub(crate) version: uuid::Uuid,
    pub(crate) discovery: Arc<McpDiscoveryOutcome>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub(crate) struct CatalogRequest {
    pub(crate) request_id: u64,
    pub(crate) source: ToolSourceId,
    pub(crate) candidate: Option<BoundCatalog>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub(crate) struct CatalogReply {
    pub(crate) request_id: u64,
    pub(crate) catalog: Result<Option<BoundCatalog>, String>,
}
