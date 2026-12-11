//! Live catalog validation belongs to one stable, conversation-owned connection.

use super::{McpConnection, McpConnectionGeneration};
use crate::tools::mcp::catalog_store::{CatalogPublication, McpCatalogSnapshot};
use crate::tools::mcp::{CanonicalMcpTool, McpDiscoveryOutcome, McpError};
use std::sync::{Arc, Mutex};

#[derive(Default)]
pub(super) struct ConnectionCatalog {
    pub(super) discovery: tokio::sync::Mutex<()>,
    completed: Mutex<Option<CatalogOutcome>>,
    #[cfg(test)]
    pub(super) validated_pause:
        Mutex<Option<Arc<crate::tools::mcp::test_sync::ConnectOwnershipPause>>>,
    #[cfg(test)]
    pub(super) before_validate_pause:
        Mutex<Option<Arc<crate::tools::mcp::test_sync::ConnectOwnershipPause>>>,
    #[cfg(test)]
    acquired_discovery_pause:
        Mutex<Option<Arc<crate::tools::mcp::test_sync::ConnectOwnershipPause>>>,
}

struct CatalogOutcome {
    generation: u64,
    epoch: u64,
    tools: Result<Arc<McpDiscoveryOutcome>, String>,
}

/// One full catalog and the exact transport authority that produced it.
/// Invocation validation must not acquire another transport after this cut.
pub(super) struct DiscoveredCatalog {
    transport: Arc<McpConnectionGeneration>,
    epoch: u64,
    tools: Arc<McpDiscoveryOutcome>,
}

impl McpConnection {
    pub(crate) fn catalog_epoch(&self) -> u64 {
        self.reconnect
            .as_ref()
            .map_or(0, |authority| authority.invalidation.epoch(&self.server_id))
    }
    /// A completed live observation, fenced by the current invalidation epoch.
    pub(crate) fn catalog_snapshot(
        &self,
    ) -> Option<(u64, Result<Arc<McpDiscoveryOutcome>, String>)> {
        let completed = self.catalog.completed.lock().expect("MCP catalog lock");
        let outcome = completed.as_ref()?;
        let current_epoch = self.catalog_epoch();
        match &outcome.tools {
            Ok(tools) if current_epoch == outcome.epoch => Some((outcome.epoch, Ok(tools.clone()))),
            Ok(_) => Some((
                current_epoch,
                Err("MCP tool catalog changed after discovery".into()),
            )),
            // An invalidation can revoke successful metadata, but cannot
            // turn a completed failure back into an in-flight initializer.
            Err(error) => Some((current_epoch, Err(error.clone()))),
        }
    }

    /// Coalesces concurrent discovery on this connection. A replacement
    /// transport or an observed invalidation must perform a real full list.
    #[cfg(all(test, feature = "mcp-fixture"))]
    pub(crate) async fn discover_catalog(&self) -> Result<Vec<CanonicalMcpTool>, McpError> {
        self.discover_catalog_owned(None)
            .await
            .map(|catalog| catalog.tools.tools.clone())
    }

    pub(crate) async fn discover_programmatic(
        &self,
        cancellation: &crate::runtime::cancellation::ExecutionCancellation,
    ) -> Result<Arc<McpDiscoveryOutcome>, McpError> {
        self.discover_owned(Some(cancellation), true)
            .await
            .map(|catalog| catalog.tools)
    }

    /// Initial preparation already owns an acquired transport. Discovery may
    /// use only that transport: replacing it here would create another physical
    /// connect owner inside the caller's cancellable listing future.
    pub(crate) async fn discover_acquired_catalog(
        &self,
        transport: Arc<McpConnectionGeneration>,
    ) -> Result<Arc<McpDiscoveryOutcome>, McpError> {
        #[cfg(test)]
        {
            let pause = self.catalog.acquired_discovery_pause.lock().unwrap().take();
            if let Some(pause) = pause {
                pause.park().await;
            }
        }
        let _discovery = self.catalog.discovery.lock().await;
        self.discover_transport_catalog(transport, None, false)
            .await
            .map(|catalog| catalog.tools)
    }

    #[cfg(all(test, feature = "mcp-fixture"))]
    pub(crate) fn pause_acquired_discovery(
        &self,
        pause: Arc<crate::tools::mcp::test_sync::ConnectOwnershipPause>,
    ) {
        *self.catalog.acquired_discovery_pause.lock().unwrap() = Some(pause);
    }

    /// Fault injection for the already-owned transport, without another acquire.
    #[cfg(all(test, feature = "mcp-fixture"))]
    pub(crate) fn note_published_transport_loss_for_test(&self, reason: &str) {
        self.published_runtime()
            .expect("the acquired transport was published")
            .note_transport_loss(reason);
    }

    pub(super) async fn discover_catalog_owned(
        &self,
        context: Option<&dyn crate::tools::mcp::invocation::McpProtocolContext>,
    ) -> Result<DiscoveredCatalog, McpError> {
        self.discover_owned(context, false).await
    }

    async fn discover_owned(
        &self,
        context: Option<&dyn crate::tools::mcp::invocation::McpProtocolContext>,
        retry_incomplete: bool,
    ) -> Result<DiscoveredCatalog, McpError> {
        let _discovery = match context {
            Some(context) => tokio::select! {
                biased;
                () = context.cancellation().cancelled() => return Err(McpError::Discovery("MCP catalog validation cancelled".into())),
                guard = self.catalog.discovery.lock() => guard,
            },
            None => self.catalog.discovery.lock().await,
        };
        let transport = match self
            .acquire_owned(
                context.map(crate::tools::mcp::invocation::McpProtocolContext::cancellation),
            )
            .await
        {
            Ok(transport) => transport,
            Err(error) => {
                if !context.is_some_and(|context| context.cancellation().is_cancelled()) {
                    *self.catalog.completed.lock().expect("MCP catalog lock") =
                        Some(CatalogOutcome {
                            generation: 0,
                            epoch: self.catalog_epoch(),
                            tools: Err(error.to_string()),
                        });
                }
                return Err(error);
            }
        };
        self.discover_transport_catalog(transport, context, retry_incomplete)
            .await
    }

    /// Called with the connection's discovery guard held. This phase cannot
    /// acquire, replace or spawn a transport; cancellation therefore leaves
    /// every physical owner with the connection's retirement path.
    async fn discover_transport_catalog(
        &self,
        transport: Arc<McpConnectionGeneration>,
        context: Option<&dyn crate::tools::mcp::invocation::McpProtocolContext>,
        retry_incomplete: bool,
    ) -> Result<DiscoveredCatalog, McpError> {
        if let Some(reason) = transport.runtime().reject_unusable_transport().await {
            return Err(McpError::Discovery(format!(
                "MCP transport became unavailable before catalog discovery: {reason}"
            )));
        }
        let epoch = transport.runtime().change_epoch();
        if let Some(tools) = self
            .catalog
            .completed
            .lock()
            .expect("MCP catalog lock")
            .as_ref()
            .filter(|outcome| {
                outcome.generation == transport.generation()
                    && outcome.epoch == epoch
                    && (!retry_incomplete || outcome.tools.is_ok())
            })
            .map(|outcome| outcome.tools.clone())
        {
            return tools
                .map(|tools| DiscoveredCatalog {
                    transport: transport.clone(),
                    epoch,
                    tools,
                })
                .map_err(McpError::Discovery);
        }
        let observation = context
            .and(self.catalog_publication.get())
            .and_then(CatalogPublication::begin);
        let result = self.fetch_catalog(&transport, context).await;
        let unavailable = transport.runtime().reject_unusable_transport().await;
        let result = result.and_then(|tools| {
            Self::validate_catalog(&tools.tools)?;
            if let Some(reason) = unavailable {
                return Err(McpError::Discovery(format!(
                    "MCP transport became unavailable during catalog discovery: {reason}"
                )));
            }
            let invalidation = transport.runtime().invalidation.lock();
            if invalidation.epoch(&self.server_id) != epoch {
                return Err(McpError::Discovery(
                    "MCP tool catalog changed during discovery".into(),
                ));
            }
            Ok(Arc::new(tools))
        });
        if let (Some(ticket), Ok(catalog)) = (observation, &result) {
            ticket.publish(McpCatalogSnapshot::new(catalog.clone()), || {
                context.is_some_and(|context| context.cancellation().is_cancelled())
            });
        }
        // One invocation's cancellation is not a terminal directory outcome
        // for other callers. Server outcomes remain authoritative for this
        // epoch until invalidation, replacement, or an explicit fresh candidate.
        if !context.is_some_and(|context| context.cancellation().is_cancelled()) {
            *self.catalog.completed.lock().expect("MCP catalog lock") = Some(CatalogOutcome {
                generation: transport.generation(),
                epoch,
                tools: result.as_ref().cloned().map_err(ToString::to_string),
            });
            if result.is_ok()
                && let Some(authority) = &self.reconnect
            {
                authority.invalidation.successful_catalog_discovery();
            }
        }
        result.map(|tools| DiscoveredCatalog {
            transport,
            epoch,
            tools,
        })
    }

    async fn fetch_catalog(
        &self,
        transport: &McpConnectionGeneration,
        context: Option<&dyn crate::tools::mcp::invocation::McpProtocolContext>,
    ) -> Result<McpDiscoveryOutcome, McpError> {
        let tools = match (context, &self.reconnect) {
            (Some(context), _) => {
                transport
                    .runtime()
                    .list_tools_for_invocation(context, transport.generation())
                    .await
            }
            (None, Some(authority)) => tokio::select! {
                biased;
                () = authority.cancellation.cancelled() => Err(McpError::Discovery("MCP discovery cancelled".into())),
                result = transport.runtime().list_tools() => result,
            },
            (None, None) => transport.runtime().list_tools().await,
        }?;
        Ok(McpDiscoveryOutcome {
            capabilities: transport.runtime().negotiated_capabilities(),
            server: transport.runtime().server_display.clone(),
            tools,
        })
    }

    fn validate_catalog(tools: &[CanonicalMcpTool]) -> Result<(), McpError> {
        if !valid_catalog(tools) {
            return Err(McpError::Discovery(
                "invalid or duplicate MCP catalog declarations".into(),
            ));
        }
        Ok(())
    }

    /// Reuses the one complete catalog observation to validate Resource
    /// support. A replacement's capabilities become visible through the
    /// existing candidate/adoption boundary, including capability removal.
    pub(in crate::tools::mcp) async fn validate_resources(
        &self,
        context: &dyn crate::tools::mcp::invocation::McpProtocolContext,
    ) -> Result<Arc<McpConnectionGeneration>, McpError> {
        let catalog = self.discover_catalog_owned(Some(context)).await?;
        if !catalog.tools.capabilities.resources {
            return Err(McpError::Unsupported(format!(
                "server '{}' did not advertise resources on connection generation {}",
                self.server_id,
                catalog.transport.generation()
            )));
        }
        Ok(catalog.transport)
    }

    /// Verifies the exact frozen declaration against the current live
    /// transport before a tools/call exists. The returned epoch is also
    /// checked at the request's enqueue frontier under the invalidation lock.
    pub(crate) async fn validate_tool(
        &self,
        expected: &CanonicalMcpTool,
        context: &dyn crate::tools::mcp::invocation::McpProtocolContext,
    ) -> Result<(Arc<McpConnectionGeneration>, u64), McpError> {
        let catalog = self.discover_catalog_owned(Some(context)).await?;
        #[cfg(test)]
        {
            let pause = self.catalog.before_validate_pause.lock().unwrap().take();
            if let Some(pause) = pause {
                pause.park().await;
            }
        }
        let DiscoveredCatalog {
            transport,
            epoch,
            tools,
        } = catalog;
        if let Some(reason) = transport.runtime().reject_unusable_transport().await {
            return Err(McpError::Discovery(format!(
                "MCP transport became unavailable after catalog discovery: {reason}"
            )));
        }
        let validated = transport.runtime().change_epoch() == epoch
            && tools
                .tools
                .binary_search_by(|tool| tool.name.cmp(&expected.name))
                .is_ok_and(|index| {
                    let tool = &tools.tools[index];
                    tool.input_schema == expected.input_schema
                        && tool.output_schema == expected.output_schema
                });
        if !validated {
            // The newly discovered catalog remains valid for native publication.
            // A mismatch revokes this frozen invocation, not the live observation.
            return Err(McpError::Discovery(format!(
                "MCP tool '{}' differs from the current live catalog; the frozen invocation cannot dispatch",
                transport.runtime().peer_diagnostic(&expected.name)
            )));
        }
        #[cfg(test)]
        {
            let pause = self.catalog.validated_pause.lock().unwrap().take();
            if let Some(pause) = pause {
                pause.park().await;
            }
        }
        Ok((transport, epoch))
    }
}

pub(crate) fn valid_catalog(tools: &[CanonicalMcpTool]) -> bool {
    let mut names = std::collections::BTreeSet::new();
    tools.iter().all(|tool| {
        names.insert(&tool.name)
            && !tool.name.is_empty()
            && crate::tools::schema::validate_canonical_schema(&tool.input_schema).is_ok()
    })
}
