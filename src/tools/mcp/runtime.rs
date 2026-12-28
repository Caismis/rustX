use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

use rmcp::model::ProtocolVersion;
use rmcp::service::{RoleClient, RunningService};

mod tool_catalog;
use crate::runtime::identity::McpServerId;
use rustx_process_supervisor::interactive_process::SupervisedInteractiveProcess;

use super::executor::CanonicalMcpTool;
use super::handler::McpClientHandler;
use super::invalidation::McpInvalidationState;
#[cfg(test)]
use super::test_sync;
use super::{McpError, bound_error, framing, streamable_http};

/// Capability facts captured by one successful server handshake.
#[derive(
    Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize, schemars::JsonSchema,
)]
pub struct McpNegotiatedCapabilities {
    /// The server accepts ordinary MCP tool operations.
    pub tools: bool,
    /// The server accepts the standard read-only Resource operations.
    pub resources: bool,
}

/// A validated discovery observation from one actual transport generation.
#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct McpDiscoveryOutcome {
    /// Descriptive namespace guidance from this catalog's handshake.
    pub instructions: Option<Arc<str>>,
    /// Negotiated server capabilities, never inferred from catalog contents.
    pub capabilities: McpNegotiatedCapabilities,
    /// Display metadata from the negotiated handshake.
    pub server: super::catalog::McpServerDisplay,
    /// Zero or more ordinary remote tools.
    pub tools: Vec<CanonicalMcpTool>,
}

/// One shared runtime for every tool exposed by a configured server.
pub struct McpServerRuntime {
    pub(super) revoked: Arc<std::sync::OnceLock<Arc<AtomicBool>>>,
    pub(super) credentials: crate::credentials::SourceCredentials,
    pub(super) server_id: McpServerId,
    pub(super) protocol_version: ProtocolVersion,
    pub(super) capabilities: McpNegotiatedCapabilities,
    pub(super) instructions: Option<Arc<str>>,
    pub(super) server_display: super::catalog::McpServerDisplay,
    pub(super) server_tasks: bool,
    pub(super) peer: rmcp::Peer<RoleClient>,
    pub(super) service:
        Arc<tokio::sync::Mutex<Option<RunningService<RoleClient, McpClientHandler>>>>,
    pub(super) handler: McpClientHandler,
    pub(super) process: Option<Arc<tokio::sync::Mutex<SupervisedInteractiveProcess>>>,
    pub(super) remote_stdio: Option<Arc<super::stdio::Session>>,
    pub(super) closed: Arc<AtomicBool>,
    pub(super) call_gate: Arc<tokio::sync::RwLock<()>>,
    pub(super) subscription: tokio::sync::Mutex<Option<tokio::task::JoinHandle<()>>>,
    pub(super) invalidation: Arc<McpInvalidationState>,
    pub(super) catalog_publication: Option<super::catalog_store::CatalogPublication>,
    pub(super) change_notify: Arc<tokio::sync::Notify>,
    pub(super) protocol_violation: Arc<framing::ProtocolViolationRecorder>,
    /// The rustX-owned local ownership of this generation's in-flight HTTP
    /// requests (Issue #205), for Streamable HTTP only.
    ///
    /// Over stdio an outbound write owns no local resource that outlives it,
    /// so there is nothing per-request to terminate and this is `None`. Over
    /// Streamable HTTP each dispatched request is a live HTTP request whose
    /// POST future and response body rustX must be able to terminate and
    /// prove released before it may report unconfirmed settlement — see
    /// [`streamable_http::McpHttpRequestOwnership`].
    pub(super) request_ownership: Option<Arc<streamable_http::McpHttpRequestOwnership>>,
    /// The first observed proof that this transport generation can no longer
    /// carry MCP traffic (Issue #205): a transport-class rmcp failure on a
    /// request, or a response channel that ended without a reply. Recording
    /// it is monotonic and idempotent — repeated loss signals never produce
    /// a second retirement — and the owning [`connection::McpConnection`]
    /// reads it to retire this generation before any later request is
    /// dispatched.
    pub(super) transport_failure: Mutex<Option<String>>,
    #[cfg(test)]
    pub(super) close_probe: std::sync::OnceLock<Arc<test_sync::CloseProbe>>,
}

impl std::fmt::Debug for McpServerRuntime {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("McpServerRuntime")
            .field("server_id", &self.server_id)
            .field("protocol_version", &self.protocol_version)
            .field("change_epoch", &self.change_epoch())
            .finish_non_exhaustive()
    }
}

impl McpServerRuntime {
    pub(super) fn activation_revoked(&self) -> bool {
        self.revoked
            .get()
            .is_some_and(|revoked| revoked.load(std::sync::atomic::Ordering::Acquire))
            || self
                .catalog_publication
                .as_ref()
                .is_some_and(|owner| !owner.eligible())
    }
    /// The server identity captured by each MCP executor.
    #[must_use]
    pub fn server_id(&self) -> &McpServerId {
        &self.server_id
    }

    /// The MCP protocol revision this connection actually negotiated.
    #[must_use]
    pub const fn protocol_version(&self) -> &ProtocolVersion {
        &self.protocol_version
    }

    /// Capabilities advertised by this exact transport generation.
    #[must_use]
    pub const fn negotiated_capabilities(&self) -> McpNegotiatedCapabilities {
        self.capabilities
    }

    /// Discovers ordinary tools together with this generation's capability facts.
    ///
    /// # Errors
    /// Returns a discovery error if a supported catalog cannot be validated.
    pub async fn discover(&self) -> Result<McpDiscoveryOutcome, McpError> {
        Ok(McpDiscoveryOutcome {
            instructions: self.instructions.clone(),
            capabilities: self.capabilities,
            server: self.server_display.clone(),
            tools: self.list_tools().await?,
        })
    }

    /// The proven reason this transport generation can no longer serve MCP
    /// traffic, when one exists (Issue #205).
    ///
    /// This is the connection owner's health arbitration input, and it is
    /// deliberately made of proofs only:
    ///
    /// - the runtime was closed (drain, generation retirement, or the
    ///   fail-closed protocol poison);
    /// - a confirmed structurally invalid MCP/JSON-RPC peer message was
    ///   observed by the framing seam;
    /// - an earlier operation observed a transport-class failure on this
    ///   generation.
    ///
    /// A tool call that merely *failed* (a remote error result, an
    /// unsupported response shape) proves nothing about the transport and
    /// never appears here.
    pub(crate) fn unusable_reason(&self) -> Option<String> {
        let reason = if let Some(violation) = self.protocol_violation.violation() {
            protocol_violation_call_diagnostic(&self.server_id, &violation)
        } else if let Some(failure) = self
            .transport_failure
            .lock()
            .expect("MCP transport failure lock poisoned")
            .clone()
        {
            failure
        } else if self.closed.load(Ordering::Acquire) {
            format!("the MCP server runtime of '{}' is closed", self.server_id)
        } else {
            return None;
        };
        Some(bound_error(&reason))
    }

    pub(super) async fn reject_unusable_transport(&self) -> Option<String> {
        let reason = self.unusable_reason()?;
        Some(self.poisoned_protocol_violation().await.unwrap_or(reason))
    }

    pub(super) fn peer_diagnostic(&self, message: &str) -> String {
        bound_error(&self.credentials.redact(message))
    }

    /// Records the first proof that this transport generation is unusable.
    ///
    /// Monotonic and idempotent: the first proof wins, and every later loss
    /// signal for the same generation is absorbed. Repeated transport-loss
    /// observations therefore cannot produce a second retirement, a second
    /// replacement, or a second canonical settlement.
    /// Callers sanitize external fragments before composing this native fact.
    pub(super) fn note_transport_loss(&self, reason: &str) {
        let mut failure = self
            .transport_failure
            .lock()
            .expect("MCP transport failure lock poisoned");
        if failure.is_none() {
            *failure = Some(bound_error(reason));
        }
    }

    /// The invalidation epoch at the current observation point.
    #[must_use]
    pub fn change_epoch(&self) -> u64 {
        self.invalidation.epoch(&self.server_id)
    }

    /// Waits for a newer tools/list invalidation epoch without polling.
    pub async fn wait_for_change(&self, observed_epoch: u64) {
        loop {
            // Registered before the epoch is read, for the reason above: an
            // unenabled `Notified` is not yet a waiter, and the invalidation
            // notify stores no permit.
            let notified = self.change_notify.notified();
            tokio::pin!(notified);
            notified.as_mut().enable();
            if self.change_epoch() != observed_epoch {
                return;
            }
            notified.await;
        }
    }

    /// Gracefully retires the runtime and its owned stdio process, when any.
    ///
    /// # Errors
    ///
    /// Returns [`McpError::PhysicalSettlement`] when the owned stdio unit
    /// could not publish physical settlement: its owned process tree's
    /// terminal state is unproven. The MCP service is retired either way,
    /// but an unproven terminal state is never reported as success.
    pub async fn close(&self) -> Result<(), McpError> {
        #[cfg(test)]
        let probe = self.close_probe.get().cloned();
        #[cfg(test)]
        if let Some(probe) = &probe {
            probe.enter().await;
        }
        self.closed.store(true, Ordering::Release);
        // Drain owns the per-request local HTTP control primitives this
        // generation created (Issue #205): every request rustX still owns
        // locally is terminated here, before the service shutdown below
        // joins the transport worker that holds their futures. No such
        // primitive can outlive this close.
        if let Some(ownership) = &self.request_ownership {
            ownership.terminate_all();
        }
        // Request native shutdown before waiting for an in-flight call. A
        // remote tools/call may need the process/transport to close before
        // its response future can settle; waiting for the read gate first
        // would turn that normal ownership cycle into a deadlock.
        if let Some(process) = &self.process {
            let process = process.lock().await;
            process.request_shutdown();
        }
        let service_settlement = if let Some(mut service) = self.service.lock().await.take() {
            service
                .close()
                .await
                .map(|_| ())
                .map_err(|error| format!("MCP service shutdown failed: {error}"))
        } else {
            Ok(())
        };
        {
            let _call_gate = self.call_gate.write().await;
        }
        let process_settlement = match &self.process {
            Some(process) => process.lock().await.wait_for_settlement().await,
            None => Ok(()),
        };
        let process_settlement = match &self.remote_stdio {
            Some(owner) => owner.close().await.map_err(|error| error.to_string()),
            None => process_settlement,
        };
        let subscription = self.subscription.lock().await.take();
        let subscription_settlement = if let Some(subscription) = subscription {
            subscription
                .await
                .map_err(|error| format!("MCP notification task failed: {error}"))
        } else {
            Ok(())
        };
        #[cfg(test)]
        if let Some(injected) = probe.and_then(|probe| probe.injected_failure()) {
            return Err(McpError::PhysicalSettlement(injected));
        }
        match (
            process_settlement,
            service_settlement,
            subscription_settlement,
        ) {
            (Err(process), _, _) => Err(McpError::PhysicalSettlement(process)),
            (_, Err(service), _) => Err(McpError::PhysicalSettlement(service)),
            (_, _, Err(subscription)) => Err(McpError::PhysicalSettlement(subscription)),
            (Ok(()), Ok(()), Ok(())) => Ok(()),
        }
    }

    /// How many request lifecycle entries this generation's Streamable HTTP
    /// ownership registry currently holds.
    ///
    /// The memory bound of the local request ownership layer, exposed so a
    /// boundary regression can assert it directly rather than infer it.
    #[cfg(all(test, feature = "mcp-fixture"))]
    pub(crate) fn outstanding_http_requests(&self) -> usize {
        self.request_ownership
            .as_ref()
            .map_or(0, |ownership| ownership.outstanding_requests())
    }

    #[cfg(all(test, feature = "mcp-fixture"))]
    pub(crate) fn hold_http_release(
        &self,
        method: &'static str,
    ) -> Arc<streamable_http::HttpReleaseProbe> {
        self.request_ownership
            .as_ref()
            .expect("HTTP transport")
            .hold_http_release(method)
    }

    #[cfg(all(test, feature = "mcp-fixture"))]
    pub(crate) fn http_request_states(
        &self,
    ) -> Vec<(rmcp::model::RequestId, Option<String>, String, bool)> {
        self.request_ownership
            .as_ref()
            .expect("HTTP transport")
            .request_states()
    }

    #[cfg(all(test, feature = "mcp-fixture"))]
    pub(crate) fn tracked_progress_requests(&self) -> usize {
        self.handler.progress.tracked_requests()
    }

    #[cfg(test)]
    pub(crate) fn install_close_probe(&self, probe: Arc<test_sync::CloseProbe>) {
        assert!(
            self.close_probe.set(probe).is_ok(),
            "one close probe per MCP runtime"
        );
    }

    #[cfg(test)]
    pub(super) async fn wait_before_retirement_failure_publication(&self) {
        if let Some(probe) = self.close_probe.get() {
            probe.wait_before_failure_publication().await;
        }
    }

    async fn poison_after_protocol_violation(&self) {
        self.closed.store(true, Ordering::Release);
        if let Some(process) = &self.process {
            process.lock().await.request_shutdown();
        }
    }

    /// Poisons the generation after a confirmed peer protocol violation and
    /// returns the bounded call diagnostic, when the observation seam
    /// recorded one. Call sites choose the terminal status: a violation
    /// observed before dispatch is a known `Failed`; one observed after
    /// dispatch leaves the external outcome unknown.
    pub(super) async fn poisoned_protocol_violation(&self) -> Option<String> {
        let violation = self.protocol_violation.violation()?;
        self.poison_after_protocol_violation().await;
        Some(bound_error(&protocol_violation_call_diagnostic(
            &self.server_id,
            &violation,
        )))
    }

    pub(super) fn generation_tag(&self, generation: u64) -> String {
        format!(
            "MCP server '{}' connection generation {generation}",
            self.server_id
        )
    }
}

/// The discovery-time protocol-violation error: names the server identity
/// (for a managed Python package its synthesized `python:<folder>` id) and
/// carries the recorder's bounded diagnostic.
pub(super) fn protocol_violation_error(server_id: &McpServerId, violation: &str) -> McpError {
    McpError::ProtocolViolation(format!(
        "MCP server '{server_id}' emitted a structurally invalid stdio message: {violation}; \
         the connection generation is protocol-poisoned and is not treated as healthy"
    ))
}

fn protocol_violation_call_diagnostic(server_id: &McpServerId, violation: &str) -> String {
    format!(
        "MCP protocol violation: server '{server_id}' emitted a structurally invalid stdio \
         message ({violation}); this connection generation is poisoned and cannot serve calls"
    )
}
