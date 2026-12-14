//! One unpublished Hosted catalog per connection. Only thread/start consumes it.
use super::AppServerConnection;
use crate::app_server::protocol::{DynamicTools, ErrorData, HostCatalog, MethodResult, RpcError};
use crate::app_server::rpc_error::domain;
use crate::tools::host::{HostToolDefinition, validate_definitions};
use sha2::{Digest, Sha256};
use std::io::{BufReader, Seek, Write};

pub(super) struct Staging {
    expected: usize,
    count: usize,
    digest: Sha256,
    records: tempfile::SpooledTempFile,
}

fn invalid() -> RpcError {
    domain(ErrorData::InvalidParams)
}

impl HostCatalog {
    fn snapshot(count: usize, digest: Sha256) -> Self {
        Self {
            count,
            revision: format!("{:x}", digest.finalize()),
        }
    }

    pub(crate) fn identify(tools: &[HostToolDefinition]) -> Self {
        let mut digest = Sha256::new();
        for tool in tools {
            serde_json::to_writer(&mut digest, tool).expect("serializable Hosted declaration");
            digest.update(b"\n");
        }
        Self::snapshot(tools.len(), digest)
    }
}

impl Staging {
    fn catalog(&self) -> HostCatalog {
        HostCatalog::snapshot(self.count, self.digest.clone())
    }
}

impl AppServerConnection {
    pub(super) fn stage_tools(
        &self,
        previous: Option<&HostCatalog>,
        expected: usize,
        definitions: &[HostToolDefinition],
    ) -> Result<MethodResult, RpcError> {
        if definitions.is_empty() {
            return Err(invalid());
        }
        validate_definitions(definitions).map_err(|_| invalid())?;
        let mut bytes = Vec::new();
        for tool in definitions {
            serde_json::to_writer(&mut bytes, tool).map_err(|_| invalid())?;
            bytes.push(b'\n');
        }
        let mut slot = self.hosted.lock().expect("Hosted staging lock");
        if self.service_events.closed.is_cancelled()
            || slot.as_ref().map(Staging::catalog).as_ref() != previous
            || slot.as_ref().is_some_and(|s| s.expected != expected)
        {
            return Err(invalid());
        }
        let count = slot
            .as_ref()
            .map_or(0, |s| s.count)
            .checked_add(definitions.len())
            .filter(|&n| n <= expected)
            .ok_or_else(invalid)?;
        let mut staging = slot.take().unwrap_or_else(|| Staging {
            expected,
            count: 0,
            digest: Sha256::new(),
            records: tempfile::spooled_tempfile(64 * 1024),
        });
        staging
            .records
            .write_all(&bytes)
            .map_err(|_| domain(ErrorData::OperationFailed))?;
        staging.digest.update(bytes);
        staging.count = count;
        let catalog = staging.catalog();
        *slot = Some(staging);
        Ok(MethodResult::ThreadToolsStaged { catalog })
    }

    pub(super) fn abort_tools(&self, catalog: &HostCatalog) -> Result<MethodResult, RpcError> {
        let mut slot = self.hosted.lock().expect("Hosted staging lock");
        slot.take_if(|s| s.catalog() == *catalog)
            .ok_or_else(invalid)?;
        Ok(MethodResult::ThreadToolsAborted {})
    }

    pub(super) async fn resolve_tools(
        &self,
        tools: DynamicTools,
    ) -> Result<Vec<HostToolDefinition>, RpcError> {
        let catalog = match tools {
            DynamicTools::Inline(tools) => return Ok(tools),
            DynamicTools::Staged(catalog) => catalog,
        };
        let mut staging = self
            .hosted
            .lock()
            .expect("Hosted staging lock")
            .take_if(|s| s.count == s.expected && s.catalog() == catalog)
            .ok_or_else(invalid)?;
        tokio::task::spawn_blocking(move || {
            staging
                .records
                .rewind()
                .map_err(|_| domain(ErrorData::OperationFailed))?;
            let definitions =
                serde_json::Deserializer::from_reader(BufReader::new(staging.records))
                    .into_iter::<HostToolDefinition>()
                    .collect::<Result<Vec<_>, _>>()
                    .map_err(|_| invalid())?;
            if HostCatalog::identify(&definitions) != catalog {
                return Err(invalid());
            }
            validate_definitions(&definitions).map_err(|_| invalid())?;
            Ok(definitions)
        })
        .await
        .map_err(|_| domain(ErrorData::OperationFailed))?
    }
}

pub(super) fn page(
    tools: Vec<HostToolDefinition>,
    catalog: HostCatalog,
    offset: usize,
) -> Result<MethodResult, RpcError> {
    if offset > tools.len() || HostCatalog::identify(&tools) != catalog {
        return Err(invalid());
    }
    let mut remaining = 512 * 1024usize;
    let mut definitions = Vec::new();
    for tool in tools.into_iter().skip(offset) {
        let size = serde_json::to_vec(&tool).map_err(|_| invalid())?.len() + 1;
        let Some(rest) = remaining.checked_sub(size) else {
            break;
        };
        remaining = rest;
        definitions.push(tool);
    }
    if definitions.is_empty() && offset < catalog.count {
        return Err(invalid());
    }
    Ok(MethodResult::ThreadToolsPage {
        catalog,
        definitions,
    })
}
