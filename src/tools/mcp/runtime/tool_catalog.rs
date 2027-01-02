//! One private scan per transport and epoch. Only a terminal scan can supply
//! declarations. Remote cursors never leave this owner or become UI cursors.
use super::{CanonicalMcpTool, McpError, McpServerRuntime, protocol_violation_error};
use crate::credentials::SourceCredentials;
use crate::tools::mcp::{catalog_store::ManagementCatalog, tool_index::ToolIndex};
use crate::tools::mcp::{
    dispatch,
    invocation::McpProtocolContext,
    outcome::{McpPhysicalOutcome, McpResponseOutcome},
    request::McpRequestOwnership,
};
use rmcp::model::{
    ClientRequest, ListToolsRequest, ListToolsResult, PaginatedRequestParams, ServerResult,
};
use rustx_transcript::runtime::cancellation::ExecutionCancellation;
use rustx_transcript::tools::deadline::{
    DEFAULT_TOOL_HARD_DEADLINE, ToolCancellationCause, ToolDeadlineKind,
};
use sha2::{Digest, Sha256};
use std::sync::atomic::Ordering;
use std::time::Duration;
use tokio::time::Instant;

const CURSOR_BYTES: usize = 4096;
const SLICE_PAGES: usize = 16;
const SLICE_TIME: Duration = Duration::from_millis(20);
const PROBE_TOOLS: usize = 512;
const PROBE_BYTES: usize = 1024 * 1024;

struct CatalogPages {
    tools: ToolIndex,
    cursor: Option<String>,
    terminal: bool,
    pending: std::vec::IntoIter<rmcp::model::Tool>,
    bytes: usize,
}

struct Slice {
    started: Instant,
    initial_bytes: usize,
    pages: usize,
}

impl Slice {
    fn new(catalog: &CatalogPages) -> Self {
        Self {
            started: Instant::now(),
            initial_bytes: catalog.bytes,
            pages: 0,
        }
    }
}

enum Step {
    Request(PaginatedRequestParams),
    Incomplete,
    ProbeLimit,
    Complete,
}

impl CatalogPages {
    fn new() -> Result<Self, McpError> {
        Ok(Self {
            tools: ToolIndex::new()?,
            cursor: None,
            terminal: false,
            pending: std::vec::IntoIter::default(),
            bytes: 0,
        })
    }
    fn accept(&mut self, page: ListToolsResult) -> Result<(), McpError> {
        debug_assert_eq!(self.pending.len(), 0);
        if let Some(next) = &page.next_cursor {
            if next.len() > CURSOR_BYTES {
                return Err(McpError::Discovery(
                    "MCP tool catalog cursor exceeds 4096 bytes".into(),
                ));
            }
            if !self.tools.remember(&Sha256::digest(next.as_bytes()))? {
                return Err(McpError::Discovery(
                    "MCP tool catalog repeated a cursor".into(),
                ));
            }
            self.bytes += next.len();
        }
        self.terminal = page.next_cursor.is_none();
        self.cursor = page.next_cursor;
        self.pending = page.tools.into_iter();
        Ok(())
    }

    fn step(
        &mut self,
        slice: &Slice,
        probe: bool,
        credentials: &SourceCredentials,
    ) -> Result<Step, McpError> {
        loop {
            if self.pending.len() == 0 && self.terminal {
                return Ok(Step::Complete);
            }
            if probe
                && (self.tools.total >= PROBE_TOOLS
                    || self.bytes >= PROBE_BYTES
                    || (self.pending.len() == 0 && self.tools.cursors >= SLICE_PAGES))
            {
                return Ok(Step::ProbeLimit);
            }
            if self.bytes - slice.initial_bytes >= crate::tools::mcp::catalog::TOOL_PAGE_BYTES
                || slice.started.elapsed() >= SLICE_TIME
                || (self.pending.len() == 0 && slice.pages >= SLICE_PAGES)
            {
                return Ok(Step::Incomplete);
            }
            let Some(tool) = self.pending.next() else {
                let mut params = PaginatedRequestParams::default();
                params.cursor.clone_from(&self.cursor);
                return Ok(Step::Request(params));
            };
            if !super::super::apps::model_visible(tool.meta.as_ref()) {
                continue;
            }
            let mut canonical = CanonicalMcpTool::try_from(tool)?;
            canonical.app_uri = canonical
                .app_uri
                .filter(|uri| credentials.redact(uri) == *uri);
            crate::tools::mcp::catalog::omit_sensitive_display(
                &mut canonical.title,
                &mut canonical.icons,
                credentials,
            );
            if rustx_tool_schema::schema::validate_canonical_schema(&canonical.input_schema)
                .is_err()
            {
                return Err(McpError::Discovery(
                    "invalid or duplicate MCP catalog declarations".into(),
                ));
            }
            self.bytes += self.tools.insert(&canonical)?;
        }
    }
}

fn expired() -> McpError {
    McpError::Discovery("MCP tool catalog discovery deadline expired".into())
}

impl McpServerRuntime {
    /// Returns a complete, validated remote catalog in raw name order.
    ///
    /// # Errors
    /// Fails on invalid declarations, cursor cycles, invalidation or timeout.
    ///
    /// # Panics
    /// Panics if a full discovery scan incorrectly stops at the probe limit.
    pub async fn list_tools(&self) -> Result<Vec<CanonicalMcpTool>, McpError> {
        let catalog = self
            .management_catalog(false)
            .await?
            .expect("full discovery has no probe limit");
        let discovery = catalog.discovery()?;
        drop(catalog);
        Ok(std::sync::Arc::unwrap_or_clone(discovery).tools)
    }

    async fn finish_catalog(
        &self,
        index: ToolIndex,
        cancellation: Option<&ExecutionCancellation>,
    ) -> Result<Option<ManagementCatalog>, McpError> {
        let server = self.server_display.clone();
        let instructions = self.instructions.clone();
        let capabilities = self.capabilities;
        let (sender, _receiver) = tokio::sync::oneshot::channel::<()>();
        let build = tokio::task::spawn_blocking(move || {
            ManagementCatalog::build(&index, server, capabilities, instructions, || {
                sender.is_closed()
            })
        });
        let stopped = async {
            if let Some(cancel) = cancellation {
                cancel.cancelled().await;
            } else {
                std::future::pending::<()>().await;
            }
        };
        tokio::select! {
            biased;
            () = stopped => Err(McpError::Discovery("MCP catalog validation cancelled".into())),
            result = build => result.map_err(|_|McpError::Discovery("cannot publish catalog".into()))?.map(Some),
        }
    }

    pub(crate) async fn management_catalog(
        &self,
        probe: bool,
    ) -> Result<Option<ManagementCatalog>, McpError> {
        let deadline = Instant::now() + DEFAULT_TOOL_HARD_DEADLINE;
        let epoch = self.change_epoch();
        let _gate = tokio::time::timeout_at(deadline, self.call_gate.read())
            .await
            .map_err(|_| expired())?;
        if let Some(violation) = self.protocol_violation.violation() {
            self.poison_after_protocol_violation().await;
            return Err(protocol_violation_error(&self.server_id, &violation));
        }
        if self.closed.load(Ordering::Acquire) {
            return Err(McpError::Execution(
                "the MCP server runtime is closed".into(),
            ));
        }
        tokio::select! {
            biased;
            () = tokio::time::sleep_until(deadline) => Err(expired()),
            () = self.wait_for_change(epoch) => Err(McpError::Discovery("MCP tool catalog changed during discovery".into())),
            result = self.scan_tools(epoch, deadline, probe, None) => result,
        }
    }

    pub(in crate::tools::mcp) async fn list_tools_for_invocation(
        &self,
        context: &dyn McpProtocolContext,
        generation: u64,
    ) -> Result<ManagementCatalog, McpError> {
        let parent = context.cancellation();
        let deadline = parent
            .hard_deadline()
            .unwrap_or_else(|| Instant::now() + DEFAULT_TOOL_HARD_DEADLINE);
        let (trigger, child) = parent.child_execution();
        let epoch = self.change_epoch();
        let scan = self.scan_tools(epoch, deadline, false, Some((&child, generation)));
        tokio::pin!(scan);
        let error = tokio::select! {
            biased;
            () = tokio::time::sleep_until(deadline) => {
                trigger.cancel(ToolCancellationCause::Deadline(ToolDeadlineKind::Hard));
                expired()
            },
            () = self.wait_for_change(epoch) => {
                child.signal().cancel();
                McpError::Discovery("MCP tool catalog changed during discovery".into())
            },
            result = &mut scan => return result.map(|tools| tools.expect("invocations require complete discovery")),
        };
        let _ = scan.await;
        Err(error)
    }

    async fn scan_tools(
        &self,
        epoch: u64,
        deadline: Instant,
        probe: bool,
        invocation: Option<(&ExecutionCancellation, u64)>,
    ) -> Result<Option<ManagementCatalog>, McpError> {
        let check = || {
            if Instant::now() >= deadline {
                return Err(expired());
            }
            if invocation.is_some_and(|(cancel, _)| cancel.is_cancelled()) {
                return Err(McpError::Discovery(
                    "MCP catalog validation cancelled".into(),
                ));
            }
            if self.change_epoch() != epoch {
                return Err(McpError::Discovery(
                    "MCP tool catalog changed during discovery".into(),
                ));
            }
            if let Some(reason) = self.unusable_reason() {
                return Err(McpError::Discovery(reason));
            }
            Ok(())
        };
        check()?;
        if !self.capabilities.tools {
            return self
                .finish_catalog(ToolIndex::new()?, invocation.map(|(cancel, _)| cancel))
                .await;
        }
        let mut catalog = CatalogPages::new()?;
        let mut slice = Slice::new(&catalog);
        loop {
            check()?;
            match catalog.step(&slice, probe, &self.credentials)? {
                Step::Complete => {
                    let catalog = self
                        .finish_catalog(catalog.tools, invocation.map(|(cancel, _)| cancel))
                        .await?;
                    check()?;
                    return Ok(catalog);
                }
                Step::ProbeLimit => return Ok(None),
                Step::Incomplete => {
                    tokio::task::yield_now().await;
                    slice = Slice::new(&catalog);
                }
                Step::Request(params) => {
                    check()?;
                    let page = match invocation {
                        Some((cancel, generation)) => {
                            self.invocation_page(params, cancel, generation).await?
                        }
                        None => self.remote_page(params).await?,
                    };
                    catalog.accept(page)?;
                    slice.pages += 1;
                }
            }
        }
    }

    async fn remote_page(
        &self,
        params: PaginatedRequestParams,
    ) -> Result<ListToolsResult, McpError> {
        let page = self.peer.list_tools(Some(params)).await;
        if let Some(violation) = self.protocol_violation.violation() {
            self.poison_after_protocol_violation().await;
            return Err(protocol_violation_error(&self.server_id, &violation));
        }
        page.map_err(|error| {
            let diagnostic =
                crate::tools::mcp::diagnostics::service_error(&error, &self.credentials);
            if matches!(
                error,
                rmcp::service::ServiceError::TransportClosed
                    | rmcp::service::ServiceError::TransportSend(_)
            ) {
                self.note_transport_loss(&diagnostic);
            }
            McpError::Discovery(diagnostic)
        })
    }

    async fn invocation_page(
        &self,
        params: PaginatedRequestParams,
        cancellation: &ExecutionCancellation,
        generation: u64,
    ) -> Result<ListToolsResult, McpError> {
        let mut extensions = rmcp::model::Extensions::default();
        extensions.insert(dispatch::InvocationCatalogRequest);
        let outcome = self
            .dispatch_owned_request(
                ClientRequest::ListToolsRequest(ListToolsRequest {
                    method: rmcp::model::ListToolsRequestMethod,
                    params: Some(params),
                    extensions,
                }),
                McpRequestOwnership::control(),
                cancellation,
                generation,
                std::time::Instant::now(),
            )
            .await;
        match outcome {
            McpPhysicalOutcome::Observed {
                response: McpResponseOutcome::Answered(answered),
                ..
            } => match *answered {
                Ok(ServerResult::ListToolsResult(page)) => Ok(page),
                Ok(_) => Err(McpError::Discovery("unexpected tools/list response".into())),
                Err(error) => Err(McpError::Discovery(
                    crate::tools::mcp::diagnostics::service_error(&error, &self.credentials),
                )),
            },
            McpPhysicalOutcome::Refused { detail, .. } => Err(McpError::Discovery(detail)),
            _ => Err(McpError::Discovery(
                "MCP catalog validation cancelled or disconnected before tools/call".into(),
            )),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::credentials::CredentialSnapshot;
    use serde_json::json;

    #[test]
    fn live_tool_catalog_preserves_contract_fields_matching_client_grants() {
        let mut credentials: SourceCredentials = serde_json::from_value(json!({
            "clientOwned": true,
            "headers": {"Authorization": "$HEADER_TOKEN"},
            "templates": {"NUMBER_TOKEN": "$NUMBER_TOKEN", "BOOL_TOKEN": "$BOOL_TOKEN"}
        }))
        .unwrap();
        credentials.capture(CredentialSnapshot::new([
            ("HEADER_TOKEN".into(), "bEaReR protected-marker".into()),
            ("NUMBER_TOKEN".into(), "10".into()),
            ("BOOL_TOKEN".into(), "true".into()),
        ]));
        credentials.resolve().unwrap();
        let declaration = json!({
            "name": "protected-marker",
            "title": "bEaReR protected-marker",
            "description": "Header: bEaReR protected-marker",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "protected-marker": {"type": ["object", "null"]},
                    "flag": {"const": true},
                    "items": {"maxItems": 10, "uniqueItems": true},
                },
                "x-data": {"maxItems": 10},
            },
            "outputSchema": {"type": "object", "properties": {"count": {"const": 10}}},
        });
        let page = serde_json::from_value(json!({"tools": [declaration]})).unwrap();
        let mut catalog = CatalogPages::new().unwrap();
        catalog.accept(page).unwrap();
        assert!(matches!(
            catalog
                .step(&Slice::new(&catalog), false, &credentials)
                .unwrap(),
            Step::Complete
        ));
        assert_eq!(catalog.tools.total, 1);
        let (tools, widths) = catalog.tools.declarations(|| false).unwrap();
        let tool = &tools[0];
        assert_eq!(widths, [serde_json::to_vec(tool).unwrap().len()]);
        assert_eq!(tool.name, declaration["name"]);
        assert_eq!(tool.description, declaration["description"]);
        assert_eq!(*tool.input_schema, declaration["inputSchema"]);
        assert_eq!(
            tool.output_schema.as_deref(),
            Some(&declaration["outputSchema"])
        );
        assert_eq!(tool.title, None);
    }

    #[test]
    fn empty_pages_cannot_cycle_or_reuse_a_cursor_across_slices() {
        let mut catalog = CatalogPages::new().unwrap();
        let credentials = SourceCredentials::default();
        let mut slice = Slice::new(&catalog);
        for index in 0..80 {
            if matches!(
                catalog.step(&slice, false, &credentials).unwrap(),
                Step::Incomplete
            ) {
                slice = Slice::new(&catalog);
            }
            let Step::Request(request) = catalog.step(&slice, false, &credentials).unwrap() else {
                panic!("expected next request")
            };
            assert_eq!(
                request.cursor,
                (index != 0).then(|| (index - 1).to_string())
            );
            catalog
                .accept(ListToolsResult {
                    next_cursor: Some(index.to_string()),
                    ..Default::default()
                })
                .unwrap();
            slice.pages += 1;
        }
        for invalid in ["0".into(), "79".into(), "x".repeat(CURSOR_BYTES + 1)] {
            assert!(
                catalog
                    .accept(ListToolsResult {
                        next_cursor: Some(invalid),
                        ..Default::default()
                    })
                    .is_err()
            );
        }
    }

    #[test]
    fn sorted_declarations_outgrow_the_fixed_page_cache() {
        for total in [256, 4096] {
            let mut index = ToolIndex::new().unwrap();
            for n in (0..total).rev() {
                index
                    .insert(&CanonicalMcpTool {
                        name: format!("t{n:04}"),
                        description: "a".repeat(2048),
                        title: None,
                        icons: vec![],
                        annotations: None,
                        app_uri: None,
                        input_schema: json!({"type":"object"}).into(),
                        output_schema: None,
                    })
                    .unwrap();
            }
            let (cache, disk) = index.storage_bytes();
            assert_eq!(cache, 256 * 1024);
            assert!(disk >= total * 2048);
            let mut n = 0;
            index
                .visit(|data| {
                    let tool: CanonicalMcpTool = serde_json::from_slice(data)?;
                    assert_eq!(tool.name, format!("t{n:04}"));
                    n += 1;
                    Ok(())
                })
                .unwrap();
            assert_eq!(n, total);
        }
    }

    #[test]
    fn large_terminal_page_resumes_in_place_and_never_restarts_listing() {
        let mut catalog = CatalogPages::new().unwrap();
        let credentials = SourceCredentials::default();
        let tools: Vec<_> = (0..1025)
            .map(|i| {
                json!({
                    "name": format!("t{i:04}"),
                    "description": "d".repeat(1100),
                    "inputSchema": {"type": "object"}
                })
            })
            .collect();
        catalog
            .accept(serde_json::from_value(json!({"tools":tools})).unwrap())
            .unwrap();
        let mut slices = 0;
        loop {
            let slice = Slice::new(&catalog);
            slices += 1;
            match catalog.step(&slice, false, &credentials).unwrap() {
                Step::Incomplete => assert!(catalog.pending.len() > 0),
                Step::Complete => break,
                _ => panic!("terminal page requested another page or stopped at probe budget"),
            }
        }
        assert!(slices > 16);
        assert_eq!(catalog.tools.total, 1025);
    }
}
