use std::collections::{BTreeMap, BTreeSet};
use std::sync::{Arc, Mutex, OnceLock};

use rustx_code_mode_protocol::{HostError, ToolRef};
use rustx_types::tools::invocation::{McpIcon, ProgrammaticToolDisplay};
use serde::Serialize;
use serde_json::{Value, json};
use tokio::sync::Semaphore;

use crate::capabilities::ToolSourceId;
use crate::capabilities::selection::SourceToolSelection;
use crate::local_runtime::dispatcher::ChildControlHandle;
use crate::runtime::cancellation::ExecutionCancellation;
use crate::runtime::subagent::catalog_binding::BoundCatalog;
use crate::tools::executor::ToolRegistration;
use crate::tools::mcp::catalog_store::{self, CatalogKey, CatalogPublication, McpCatalogSnapshot};
use crate::tools::mcp::{McpRuntimeBinding, McpServerBinding, source_server_id};
use crate::tools::workspace::Workspace;

const PAGE_BYTES: usize = 256 * 1024;

pub(crate) struct Directory {
    sources: BTreeMap<String, Source>,
    slots: Arc<Semaphore>,
    version: u64,
    parent: OnceLock<ChildControlHandle>,
}

struct Source {
    id: ToolSourceId,
    selection: SourceToolSelection,
    binding: McpServerBinding,
    runtime: McpRuntimeBinding,
    publication: Option<CatalogPublication>,
    catalog_key: Option<CatalogKey>,
    binding_gate: Semaphore,
    bound: OnceLock<Arc<Bound>>,
}

struct Bound {
    snapshot: Arc<McpCatalogSnapshot>,
    cursor_version: String,
    allowed: Option<BTreeSet<String>>,
    registrations: Mutex<BTreeMap<String, ToolRegistration>>,
}

impl Directory {
    pub(crate) fn new(
        grants: impl IntoIterator<
            Item = (
                ToolSourceId,
                SourceToolSelection,
                McpServerBinding,
                McpRuntimeBinding,
            ),
        >,
        slots: Arc<Semaphore>,
        isolation: &std::path::Path,
        workspace: &Workspace,
    ) -> Self {
        static VERSION: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);
        Self {
            version: VERSION.fetch_add(1, std::sync::atomic::Ordering::Relaxed),
            slots,
            parent: OnceLock::new(),
            sources: grants
                .into_iter()
                .map(|(id, selection, binding, runtime)| {
                    let key = CatalogKey::for_source(
                        isolation,
                        &source_server_id(&id),
                        &binding,
                        workspace,
                    );
                    let publication = key.and_then(CatalogPublication::capture);
                    (
                        id.to_string(),
                        Source {
                            id,
                            selection,
                            binding,
                            runtime,
                            publication,
                            catalog_key: key,
                            binding_gate: Semaphore::new(1),
                            bound: OnceLock::new(),
                        },
                    )
                })
                .collect(),
        }
    }

    pub(crate) fn attach_parent(&self, parent: ChildControlHandle) {
        self.parent.get_or_init(|| parent);
    }

    pub(crate) fn sources(&self, cursor: Option<&str>) -> Result<Value, HostError> {
        page(&format!("sources:{}", self.version), cursor, self.sources.iter().map(|(id, source)| {
            let binding = source.binding_gate.available_permits() == 0;
            let catalog = source.bound.get();
            json!({
                "source": id,
                "description": catalog.and_then(|value| value.snapshot.discovery.server.title.as_deref()).unwrap_or(id),
                "state": match (catalog, binding) {
                    (Some(_), _) => "bound",
                    (None, true) => "binding",
                    (None, false) => "unbound",
                },
            })
        }))
    }

    fn source(&self, source: &str) -> Result<&Source, HostError> {
        self.sources
            .get(source)
            .ok_or_else(|| diagnostic("source_not_allowed", "source is not granted in Code Mode"))
    }

    pub(crate) async fn search(
        &self,
        source: &str,
        query: Option<&str>,
        cursor: Option<&str>,
        cancellation: &ExecutionCancellation,
    ) -> Result<Value, HostError> {
        let grant = self.source(source)?;
        let catalog = self.bind(grant, cancellation).await?;
        let query = query.unwrap_or_default().to_lowercase();
        let domain = format!("tools:{}:{source}:{query}", catalog.cursor_version);
        page(&domain, cursor, catalog.snapshot.discovery.tools.iter().filter(|tool| {
            catalog.allows(&tool.name) && (tool.name.to_lowercase().contains(&query) || tool.description.to_lowercase().contains(&query))
        }).map(|tool| {
            json!({"reference":{"source":source,"tool":tool.name},"name":tool.name,"description":tool.description})
        }))
    }

    pub(super) async fn describe(
        &self,
        reference: &ToolRef,
        cancellation: &ExecutionCancellation,
    ) -> Result<Value, HostError> {
        let grant = self.source(&reference.source)?;
        let catalog = self.bind(grant, cancellation).await?;
        let tool = catalog.tool(&reference.tool)?;
        let mut value = json!({"reference":reference,"name":tool.name,"description":tool.description,"inputSchema":tool.input_schema});
        if let Some(output) = &tool.output_schema {
            value["outputSchema"] = json!(output);
        }
        Ok(value)
    }

    pub(super) async fn resolve(
        &self,
        reference: &ToolRef,
        cancellation: &ExecutionCancellation,
    ) -> Result<(ToolRegistration, ProgrammaticToolDisplay), HostError> {
        let grant = self.source(&reference.source)?;
        let catalog = self.bind(grant, cancellation).await?;
        let tool = catalog.tool(&reference.tool)?;
        let mut registrations = catalog
            .registrations
            .lock()
            .expect("Code Mode invocation contracts");
        let registration = registrations.entry(tool.name.clone()).or_insert_with(|| {
            let (definition, executor) = crate::tools::mcp::definitions_owned_for_source(
                &grant.id,
                &source_server_id(&grant.id),
                grant.binding.policy,
                &grant.runtime,
                vec![tool.clone()],
                grant.binding.plugin.as_ref(),
                None,
            )
            .pop()
            .expect("one native MCP declaration");
            crate::tools::mcp::with_binding_permissions(definition, executor, &grant.binding)
        });
        let icons = |icons: &[McpIcon]| {
            icons
                .iter()
                .filter(|icon| icon.src.len() <= 384)
                .take(3)
                .map(|icon| McpIcon {
                    src: icon.src.clone(),
                    theme: icon.theme,
                    mime_type: None,
                    sizes: None,
                })
                .collect()
        };
        Ok((
            registration.clone(),
            ProgrammaticToolDisplay {
                source: reference.source.clone(),
                tool_icons: icons(&tool.icons),
                source_icons: icons(&catalog.snapshot.discovery.server.icons),
            },
        ))
    }

    async fn bind(
        &self,
        source: &Source,
        cancellation: &ExecutionCancellation,
    ) -> Result<Arc<Bound>, HostError> {
        let cancelled = || diagnostic("cancelled", "MCP catalog binding cancelled");
        let _binding = tokio::select! {
            biased;
            () = cancellation.cancelled() => return Err(cancelled()),
            guard = source.binding_gate.acquire() => guard.map_err(|_| cancelled())?,
        };
        if let Some(bound) = source.bound.get() {
            return Ok(bound.clone());
        }
        let parent = self.parent.get();
        let retained = match parent {
            Some(parent) => Self::parent_catalog(parent, source, None, cancellation).await?,
            None => None,
        };
        let (snapshot, cursor_version) = match retained {
            Some(retained) => (
                McpCatalogSnapshot::new(retained.discovery),
                retained.version.to_string(),
            ),
            None => {
                let snapshot = self.discover(source, cancellation).await?;
                if let Some(parent) = parent {
                    source.validate_selection(&snapshot)?;
                    let candidate = BoundCatalog {
                        version: uuid::Uuid::now_v7(),
                        discovery: snapshot.discovery.clone(),
                    };
                    let retained =
                        Self::parent_catalog(parent, source, Some(candidate.clone()), cancellation)
                            .await?
                            .ok_or_else(|| {
                                diagnostic(
                                    "catalog_unavailable",
                                    "parent did not retain the Named Agent catalog",
                                )
                            })?;
                    let snapshot = if retained.version == candidate.version {
                        snapshot
                    } else {
                        McpCatalogSnapshot::new(retained.discovery)
                    };
                    (snapshot, retained.version.to_string())
                } else {
                    let cursor_version = format!("{}:{}", self.version, snapshot.version);
                    (snapshot, cursor_version)
                }
            }
        };
        let allowed = source.validate_selection(&snapshot)?;
        let catalog = Arc::new(Bound {
            snapshot,
            cursor_version,
            allowed,
            registrations: Mutex::new(BTreeMap::new()),
        });
        cancellation
            .with_active(|| source.bound.get_or_init(|| catalog).clone())
            .ok_or_else(cancelled)
    }

    async fn parent_catalog(
        parent: &ChildControlHandle,
        source: &Source,
        candidate: Option<BoundCatalog>,
        cancellation: &ExecutionCancellation,
    ) -> Result<Option<BoundCatalog>, HostError> {
        parent
            .code_catalog(source.id.clone(), candidate, cancellation)
            .await
            .map_err(|error| {
                let code = if cancellation.is_cancelled() {
                    "cancelled"
                } else {
                    "catalog_unavailable"
                };
                diagnostic(code, error)
            })
    }

    async fn discover(
        &self,
        source: &Source,
        cancellation: &ExecutionCancellation,
    ) -> Result<Arc<McpCatalogSnapshot>, HostError> {
        let cancelled = || diagnostic("cancelled", "MCP catalog binding cancelled");
        let key = source.catalog_key;
        // A frozen instance whose source revision changed can still bind its
        // own transport. Shared metadata must still belong to its captured authority.
        let publication = source
            .publication
            .as_ref()
            .filter(|authority| authority.eligible());
        let shared_key = key.filter(|_| publication.is_some());
        let mut snapshot = publication.and_then(CatalogPublication::get);
        let mut acquisition = None;
        if snapshot.is_none()
            && let Some(key) = shared_key
        {
            acquisition = Some(tokio::select! {
                biased;
                () = cancellation.cancelled() => return Err(cancelled()),
                guard = catalog_store::acquire(key) => guard.map_err(|error| diagnostic("catalog_unavailable", error.to_string()))?,
            });
            snapshot = publication.and_then(CatalogPublication::get);
        }
        Ok(match snapshot {
            Some(snapshot) => snapshot,
            None => {
                let _acquisition = acquisition;
                let _permit = tokio::select! {
                    biased;
                    () = cancellation.cancelled() => return Err(cancelled()),
                    permit = self.slots.acquire() => permit.expect("Session metadata capacity stays open"),
                };
                let connection = source.runtime.connection();
                if let Some(authority) = publication {
                    connection.configure_catalog_store(authority.clone());
                }
                let discovery = connection
                    .discover_programmatic(cancellation)
                    .await
                    .map_err(|error| match error {
                        crate::tools::mcp::McpError::PhysicalSettlement(reason) => {
                            diagnostic("local_terminality_unproven", reason)
                        }
                        error => diagnostic("catalog_unavailable", error.to_string()),
                    })?;
                publication
                    .and_then(CatalogPublication::get)
                    .filter(|published| Arc::ptr_eq(&published.discovery, &discovery))
                    .unwrap_or_else(|| McpCatalogSnapshot::new(discovery))
            }
        })
    }
}

impl Source {
    fn validate_selection(
        &self,
        snapshot: &McpCatalogSnapshot,
    ) -> Result<Option<BTreeSet<String>>, HostError> {
        Ok(match &self.selection {
            SourceToolSelection::All => None,
            SourceToolSelection::Exact(names) => {
                for name in names.as_slice() {
                    if snapshot
                        .discovery
                        .tools
                        .binary_search_by(|tool| tool.name.cmp(name))
                        .is_err()
                    {
                        return Err(diagnostic(
                            "exact_tool_absent",
                            format!("source {} is missing selected tool {name:?}", self.id),
                        ));
                    }
                }
                Some(names.as_slice().iter().cloned().collect())
            }
        })
    }
}

impl Bound {
    fn allows(&self, tool: &str) -> bool {
        self.allowed
            .as_ref()
            .is_none_or(|names| names.contains(tool))
    }

    fn tool(&self, name: &str) -> Result<&crate::tools::mcp::CanonicalMcpTool, HostError> {
        if !self.allows(name) {
            return Err(diagnostic(
                "tool_not_allowed",
                "tool is outside the frozen selection",
            ));
        }
        self.snapshot
            .discovery
            .tools
            .binary_search_by(|tool| tool.name.as_str().cmp(name))
            .map(|index| &self.snapshot.discovery.tools[index])
            .map_err(|_| {
                diagnostic(
                    "tool_unavailable",
                    format!("tool {name:?} is absent from the bound catalog"),
                )
            })
    }
}

#[derive(Serialize)]
struct Page {
    items: Vec<Value>,
    #[serde(skip_serializing_if = "Option::is_none")]
    cursor: Option<String>,
}

fn page(
    domain: &str,
    cursor: Option<&str>,
    items: impl Iterator<Item = Value>,
) -> Result<Value, HostError> {
    use sha2::{Digest as _, Sha256};
    let domain = format!("{:x}", Sha256::digest(domain));
    let offset = match cursor {
        Some(cursor) => cursor
            .split_once(':')
            .filter(|(scope, _)| *scope == domain)
            .and_then(|(_, offset)| offset.parse::<usize>().ok())
            .ok_or_else(|| {
                diagnostic(
                    "catalog_expired",
                    "cursor does not belong to this catalog query",
                )
            })?,
        None => 0,
    };
    let mut result = Page {
        items: Vec::new(),
        cursor: None,
    };
    let mut remaining = PAGE_BYTES;
    for (index, item) in items.enumerate().skip(offset) {
        let size = rustx_bounded_json::encode_capped_bytes(
            &item,
            rustx_code_mode_protocol::MAX_RECORD_BYTES - 256,
        )
        .map_err(|_| {
            diagnostic(
                "item_too_large",
                "catalog item exceeds the bridge frame limit",
            )
        })?
        .len()
            + 1;
        if !result.items.is_empty() && size > remaining {
            result.cursor = Some(format!("{domain}:{index}"));
            break;
        }
        remaining = remaining.saturating_sub(size);
        result.items.push(item);
    }
    serde_json::to_value(result)
        .map_err(|error| diagnostic("catalog_unavailable", error.to_string()))
}

pub(super) fn diagnostic(code: &str, message: impl Into<String>) -> HostError {
    let mut message = message.into();
    message.truncate(message.floor_char_boundary(rustx_code_mode_protocol::MAX_DIAGNOSTIC_BYTES));
    HostError {
        code: code.into(),
        message,
    }
}
