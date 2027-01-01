//! The rmcp client handler of one connection generation: client info,
//! inbound progress delivery, and the legacy `tools/list_changed` entry
//! point.

use std::sync::Arc;

use rmcp::ClientHandler;
use rmcp::model::{ClientConfig, Implementation, ProgressNotificationParam};
use rmcp::service::RoleClient;

use super::invalidation::ToolListChangedSink;
use super::legacy_handshake_version;
use super::progress::McpProgressRouter;

#[derive(Clone)]
pub(super) struct McpClientHandler {
    info: ClientConfig,
    pub(super) progress: Arc<McpProgressRouter>,
    tool_list_changed: Arc<std::sync::OnceLock<ToolListChangedSink>>,
    pub(super) resource_list_changed: rustx_transcript::runtime::cancellation::CancellationSignal,
}

impl McpClientHandler {
    pub(super) fn new() -> Self {
        Self {
            info: ClientConfig::new(
                super::apps::capabilities(),
                Implementation::new("rustx", env!("CARGO_PKG_VERSION")),
            )
            .with_protocol_version(legacy_handshake_version()),
            progress: Arc::new(McpProgressRouter::default()),
            tool_list_changed: Arc::new(std::sync::OnceLock::new()),
            resource_list_changed: rustx_transcript::runtime::cancellation::CancellationSignal::new(
            ),
        }
    }

    pub(super) fn install_tool_list_changed_sink(&self, sink: ToolListChangedSink) {
        assert!(
            self.tool_list_changed.set(sink).is_ok(),
            "an MCP connection installs its invalidation sink exactly once"
        );
    }
}

impl ClientHandler for McpClientHandler {
    async fn on_progress(
        &self,
        params: ProgressNotificationParam,
        _context: rmcp::service::NotificationContext<RoleClient>,
    ) {
        self.progress.deliver(params);
    }

    async fn on_tool_list_changed(&self, _context: rmcp::service::NotificationContext<RoleClient>) {
        let Some(sink) = self.tool_list_changed.get() else {
            return;
        };
        if let Some(admitted) = sink.admit().await {
            admitted.invalidate();
        }
    }

    async fn on_resource_list_changed(
        &self,
        _context: rmcp::service::NotificationContext<RoleClient>,
    ) {
        self.resource_list_changed.cancel();
    }

    fn get_info(&self) -> ClientConfig {
        self.info.clone()
    }
}
