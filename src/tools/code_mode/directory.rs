use std::borrow::Cow;
use std::collections::BTreeMap;
use std::sync::{Arc, OnceLock};

use rustx_code_mode_protocol::{Discovery, HostError};
use rustx_types::tools::invocation::{McpIcon, ProgrammaticToolDisplay};
use serde_json::Value;
use tokio::sync::Semaphore;

use crate::capabilities::ToolSourceId;
use crate::capabilities::selection::{SourceExposure, SourcePolicyDocument, SourceToolSelection};
use crate::durable::SqliteConversationStore;
use crate::runtime::cancellation::ExecutionCancellation;
use crate::tools::executor::{ToolRegistration, WORKFLOW_OUTPUT_TOOL_NAME};
use crate::tools::mcp::catalog_store::{self, CatalogPublication, McpCatalogSnapshot};
use crate::tools::mcp::{self, McpRuntimeBinding, McpServerBinding, source_server_id};
use crate::tools::types::ToolOrigin;

mod discovery;
mod guidance;
mod names;
mod ranking;
mod signatures;

#[cfg(test)]
mod tests;

use names::{Lookup, identifier};

pub(crate) struct Directory {
    prepared: Vec<Tool>,
    instructions: BTreeMap<String, Arc<str>>,
    sources: Vec<Source>,
    slots: Arc<Semaphore>,
    fleet: Option<Arc<crate::tools::native::fleet::FleetTools>>,
    agent_store: Option<Arc<SqliteConversationStore>>,
}

pub(crate) enum PlanTarget<'a> {
    Known(&'a ToolRegistration),
    PendingMcp(Option<crate::runtime::permission::ResourcePermissionSet>),
}

struct Source {
    namespace: String,
    grant: Arc<Grant>,
    binding_gate: Semaphore,
    bound: OnceLock<Bound>,
    prefetch_failed: OnceLock<()>,
}

struct Grant {
    id: ToolSourceId,
    policy: SourcePolicyDocument,
    binding: McpServerBinding,
    runtime: McpRuntimeBinding,
}

struct Bound {
    snapshot: Arc<McpCatalogSnapshot>,
    tools: Vec<Tool>,
}

struct Tool {
    namespace: String,
    name: String,
    id: String,
    target: Target,
}

enum Target {
    Prepared(Box<ToolRegistration>),
    Lazy {
        grant: Arc<Grant>,
        snapshot: Arc<McpCatalogSnapshot>,
        index: usize,
        registration: OnceLock<Box<ToolRegistration>>,
    },
}

struct Catalog<'a> {
    tools: Vec<&'a Tool>,
    namespaces: BTreeMap<&'a str, Namespace<'a>>,
}

#[derive(Default)]
struct Namespace<'a> {
    description: Option<&'a str>,
    instructions: Option<&'a str>,
    pending: Option<&'a Source>,
}

fn source_namespace(id: &ToolSourceId) -> String {
    match id {
        ToolSourceId::Mcp(server) => format!("mcp__{server}"),
        ToolSourceId::ManagedPython(package) => format!("python__{package}"),
    }
}

type SourceGrant = (
    ToolSourceId,
    SourcePolicyDocument,
    McpServerBinding,
    McpRuntimeBinding,
);

type GrantRef<'a> = (
    &'a ToolSourceId,
    &'a SourcePolicyDocument,
    &'a McpServerBinding,
    McpRuntimeBinding,
);

fn pending_grants(
    snapshot: &crate::capabilities::CapabilitySnapshot,
) -> impl Iterator<Item = GrantRef<'_>> + '_ {
    use crate::capabilities::selection::{RouteStatus, SourceDemand};
    snapshot
        .resolved_profile()
        .into_iter()
        .flat_map(move |profile| {
            profile
                .routes
                .sources
                .iter()
                .filter_map(move |(source, route)| {
                    if route.script != RouteStatus::Pending || route.demand != SourceDemand::Lazy {
                        return None;
                    }
                    let server = crate::tools::mcp::source_server_id(source);
                    Some((
                        source,
                        profile.tool_selection.sources.get(source)?,
                        snapshot.mcp_servers().get(&server)?,
                        snapshot.hook_mcp_binding(&server)?,
                    ))
                })
        })
        .filter(|(_, policy, _, _)| policy.demands(SourceExposure::CodeMode))
}

impl Directory {
    // Children own their directory across attempts. Use the same binding gate
    // and durable first-catalog rule as a named lookup, including on resume.
    pub(crate) fn prefetch_child(self: &Arc<Self>) {
        for (index, source) in self.sources.iter().enumerate() {
            let Some((lease, cancellation)) = source.grant.runtime.begin_prefetch() else {
                continue;
            };
            let directory = Arc::clone(self);
            tokio::spawn(async move {
                let _lease = lease;
                let source = &directory.sources[index];
                if let Err(error) = directory.bind(source, &cancellation).await
                    && !cancellation.is_cancelled()
                {
                    source.prefetch_failed.get_or_init(|| ());
                    tracing::debug!(source = %source.grant.id, code = %error.code, "Background child MCP discovery failed");
                }
            });
        }
    }

    pub(crate) fn prefetch(
        snapshot: &crate::capabilities::CapabilitySnapshot,
        slots: &Arc<Semaphore>,
    ) {
        for (id, _, _, runtime) in pending_grants(snapshot) {
            let Some((lease, cancellation)) = runtime.begin_prefetch() else {
                continue;
            };
            let slots = slots.clone();
            let id = id.clone();
            tokio::spawn(async move {
                let _lease = lease;
                if let Err(error) = Self::acquire_catalog(&slots, &runtime, &cancellation).await
                    && !cancellation.is_cancelled()
                {
                    tracing::debug!(source = %id, code = %error.code, "Background MCP discovery failed");
                }
            });
        }
    }

    pub(crate) fn from_snapshot(
        snapshot: &crate::capabilities::CapabilitySnapshot,
        slots: Arc<Semaphore>,
    ) -> Self {
        Self::new(
            snapshot.script_registrations(),
            pending_grants(snapshot).map(|(id, policy, binding, runtime)| {
                (id.clone(), policy.clone(), binding.clone(), runtime)
            }),
            slots,
        )
        .with_instructions(snapshot)
    }

    fn new(
        registrations: impl IntoIterator<Item = ToolRegistration>,
        grants: impl IntoIterator<Item = SourceGrant>,
        slots: Arc<Semaphore>,
    ) -> Self {
        let prepared = registrations
            .into_iter()
            .filter_map(Tool::prepared)
            .collect();
        let sources = grants
            .into_iter()
            .map(|(id, policy, binding, runtime)| Source {
                namespace: source_namespace(&id),
                grant: Arc::new(Grant {
                    id,
                    policy,
                    binding,
                    runtime,
                }),
                binding_gate: Semaphore::new(1),
                bound: OnceLock::new(),
                prefetch_failed: OnceLock::new(),
            })
            .collect();
        Self {
            prepared,
            instructions: BTreeMap::new(),
            sources,
            slots,
            fleet: None,
            agent_store: None,
        }
    }

    fn with_instructions(mut self, snapshot: &crate::capabilities::CapabilitySnapshot) -> Self {
        self.fleet.clone_from(&snapshot.fleet);
        for tool in &self.prepared {
            if self.instructions.contains_key(&tool.namespace) {
                continue;
            }
            if let Some(source) = tool.registration().definition.origin.source()
                && let Some(binding) = snapshot.hook_mcp_binding(&source_server_id(&source))
                && let Some(instructions) = binding.instructions
            {
                self.instructions
                    .insert(tool.namespace.clone(), instructions);
            }
        }
        self
    }

    pub(crate) fn retain_agent_catalogs(&mut self, store: Arc<SqliteConversationStore>) {
        self.agent_store = Some(store);
    }

    fn visible_tools(&self) -> impl Iterator<Item = &Tool> {
        let expired = self.fleet.as_ref().is_some_and(|grant| !grant.current());
        self.prepared
            .iter()
            .filter(move |tool| !expired || tool.namespace != "fleet")
    }

    fn catalog(&self) -> Catalog<'_> {
        let mut tools = self.visible_tools().collect::<Vec<_>>();
        let mut namespaces = BTreeMap::new();
        for tool in &tools {
            if !tool.namespace.is_empty() {
                namespaces
                    .entry(tool.namespace.as_str())
                    .or_insert_with(|| Namespace {
                        description: names::group_description(&tool.namespace),
                        instructions: self.instructions.get(&tool.namespace).map(AsRef::as_ref),
                        pending: None,
                    });
            }
        }
        for source in &self.sources {
            if self.agent_store.is_none()
                && source.bound.get().is_none()
                && let Some(Ok(snapshot)) = source.grant.runtime.connection().hot_catalog()
                && source.grant.validate_selection(&snapshot).is_ok()
            {
                source
                    .bound
                    .get_or_init(|| Self::bind_snapshot(source, snapshot));
            }
            let namespace = match source.bound.get() {
                Some(bound) => {
                    tools.extend(&bound.tools);
                    Namespace {
                        description: bound.snapshot.discovery.server.title.as_deref(),
                        instructions: bound.snapshot.discovery.instructions.as_deref(),
                        pending: None,
                    }
                }
                None => Namespace {
                    description: None,
                    instructions: None,
                    pending: Some(source),
                },
            };
            namespaces.insert(source.namespace.as_str(), namespace);
        }
        Catalog { tools, namespaces }
    }

    pub(crate) fn review_capabilities(&self) -> serde_json::Value {
        let catalog = self.catalog();
        let pending: BTreeMap<_, _> = catalog
            .namespaces
            .into_iter()
            .filter_map(|(namespace, entry)| {
                entry
                    .pending
                    .map(|source| (namespace, &source.grant.policy))
            })
            .collect();
        serde_json::json!({
            "tools": catalog.tools.into_iter().map(|tool| &tool.id).collect::<Vec<_>>(),
            "pending_mcp": pending,
        })
    }

    pub(crate) fn resolve_plan(
        &self,
        path: &[String],
    ) -> Result<Option<PlanTarget<'_>>, HostError> {
        Ok(self
            .catalog()
            .lookup(&path.join("__"))?
            .map(|found| match found {
                Lookup::Known(tool) => PlanTarget::Known(tool.registration()),
                Lookup::Pending(_, permissions) => PlanTarget::PendingMcp(permissions),
            }))
    }

    pub(crate) async fn resolve(
        &self,
        path: &[String],
        cancellation: &ExecutionCancellation,
    ) -> Result<(ToolRegistration, ProgrammaticToolDisplay), HostError> {
        let name = path.join("__");
        let mut found = self.catalog().lookup(&name)?;
        if let Some(Lookup::Pending(source, _)) = found {
            self.bind(source, cancellation).await?;
            found = self.catalog().lookup(&name)?;
        }
        let Some(Lookup::Known(tool)) = found else {
            return Err(self.catalog().missing_tool(&name));
        };
        if cancellation.is_cancelled() {
            return Err(cancelled());
        }
        Ok((tool.registration().clone(), tool.display()))
    }

    pub(crate) async fn discover(
        &self,
        method: Discovery,
        arguments: Vec<Value>,
        cancellation: &ExecutionCancellation,
    ) -> Result<Value, HostError> {
        let query = discovery::Query::parse(method, &arguments)?;
        let catalog = self.catalog();
        let pending = catalog.demand(&query)?;
        if cancellation.is_cancelled() {
            return Err(cancelled());
        }
        if pending.is_empty() {
            return catalog.answer(query);
        }
        for source in pending {
            self.bind(source, cancellation).await?;
        }
        self.catalog().answer(query)
    }

    async fn bind(
        &self,
        source: &Source,
        cancellation: &ExecutionCancellation,
    ) -> Result<(), HostError> {
        let _binding = tokio::select! {
            biased;
            () = cancellation.cancelled() => return Err(cancelled()),
            guard = source.binding_gate.acquire() => guard.map_err(|_| cancelled())?,
        };
        if source.bound.get().is_some() {
            return Ok(());
        }
        let grant = &source.grant;
        let snapshot = self.agent_catalog(grant, cancellation).await?;
        grant.validate_selection(&snapshot)?;
        let bound = Self::bind_snapshot(source, snapshot);
        cancellation
            .with_active(|| {
                source.bound.get_or_init(|| bound);
            })
            .ok_or_else(cancelled)
    }

    fn bind_snapshot(source: &Source, snapshot: Arc<McpCatalogSnapshot>) -> Bound {
        let grant = &source.grant;
        let tools = snapshot
            .discovery
            .tools
            .iter()
            .enumerate()
            .filter(|(_, tool)| grant.policy.exposure_for(&tool.name) != SourceExposure::Disabled)
            .map(|(index, tool)| {
                Tool::new(
                    source.namespace.clone(),
                    format!("{}__{}", source.namespace, tool.name),
                    Target::Lazy {
                        grant: grant.clone(),
                        snapshot: snapshot.clone(),
                        index,
                        registration: OnceLock::new(),
                    },
                )
            })
            .collect();
        Bound { snapshot, tools }
    }

    async fn agent_catalog(
        &self,
        grant: &Grant,
        cancellation: &ExecutionCancellation,
    ) -> Result<Arc<McpCatalogSnapshot>, HostError> {
        let Some(store) = &self.agent_store else {
            return Self::acquire_catalog(&self.slots, &grant.runtime, cancellation).await;
        };
        let source = grant.id.to_string();
        let unavailable = |error: crate::durable::ConversationStoreError| {
            diagnostic("catalog_unavailable", error.to_string())
        };
        if let Some(encoded) = store.agent_catalog(&source).map_err(unavailable)? {
            let discovery = serde_json::from_str(&encoded)
                .map_err(|error| diagnostic("catalog_unavailable", error.to_string()))?;
            return Ok(McpCatalogSnapshot::new(discovery));
        }
        let snapshot = Self::acquire_catalog(&self.slots, &grant.runtime, cancellation).await?;
        grant.validate_selection(&snapshot)?;
        let encoded = serde_json::to_string(&snapshot.discovery)
            .map_err(|error| diagnostic("catalog_unavailable", error.to_string()))?;
        cancellation
            .with_active(|| store.bind_agent_catalog(source, encoded))
            .ok_or_else(cancelled)?
            .map_err(unavailable)?;
        Ok(snapshot)
    }

    async fn acquire_catalog(
        slots: &Semaphore,
        runtime: &McpRuntimeBinding,
        cancellation: &ExecutionCancellation,
    ) -> Result<Arc<McpCatalogSnapshot>, HostError> {
        let connection = runtime.connection();
        let publication = connection
            .catalog_publication()
            .filter(|authority| authority.eligible());
        let mut snapshot = publication.and_then(CatalogPublication::get);
        let mut acquisition = None;
        if snapshot.is_none()
            && let Some(authority) = publication
        {
            acquisition = Some(tokio::select! {
                biased;
                () = cancellation.cancelled() => return Err(cancelled()),
                guard = catalog_store::acquire(authority.key()) => guard.map_err(|error| diagnostic("catalog_unavailable", error.to_string()))?,
            });
            snapshot = authority.get();
        }
        if let Some(snapshot) = snapshot {
            return Ok(snapshot);
        }
        let _acquisition = acquisition;
        let _permit = tokio::select! {
            biased;
            () = cancellation.cancelled() => return Err(cancelled()),
            permit = slots.acquire() => permit.expect("Session metadata capacity stays open"),
        };
        let discovery = connection
            .discover_programmatic(cancellation)
            .await
            .map_err(|error| match error {
                mcp::McpError::PhysicalSettlement(reason) => {
                    diagnostic("local_terminality_unproven", reason)
                }
                error => diagnostic("catalog_unavailable", error.to_string()),
            })?;
        Ok(publication
            .and_then(CatalogPublication::get)
            .filter(|published| Arc::ptr_eq(&published.discovery, &discovery))
            .unwrap_or_else(|| McpCatalogSnapshot::new(discovery)))
    }
}

impl Grant {
    fn validate_selection(&self, snapshot: &McpCatalogSnapshot) -> Result<(), HostError> {
        validate_selection(&self.id, &self.policy, snapshot)
    }
}

fn validate_selection(
    id: &ToolSourceId,
    policy: &SourcePolicyDocument,
    snapshot: &McpCatalogSnapshot,
) -> Result<(), HostError> {
    if let SourceToolSelection::Exact(names) = &policy.selection {
        for name in names.as_slice() {
            if snapshot
                .discovery
                .tools
                .binary_search_by(|tool| tool.name.cmp(name))
                .is_err()
            {
                return Err(diagnostic(
                    "exact_tool_absent",
                    format!("source {id} is missing selected tool {name:?}"),
                ));
            }
        }
    }
    Ok(())
}

impl Tool {
    fn new(namespace: String, name: String, target: Target) -> Self {
        Self {
            namespace,
            id: identifier(&name),
            name,
            target,
        }
    }

    fn prepared(registration: ToolRegistration) -> Option<Self> {
        let (namespace, name) = Self::prepared_names(&registration.definition)?;
        Some(Self::new(
            namespace,
            name,
            Target::Prepared(Box::new(registration)),
        ))
    }

    fn prepared_names(
        definition: &crate::tools::types::ToolDefinition,
    ) -> Option<(String, String)> {
        if super::is_wrapper(definition) || definition.name == WORKFLOW_OUTPUT_TOOL_NAME {
            return None;
        }
        let local = definition.source_local_name();
        Some(match &definition.origin {
            ToolOrigin::Builtin => (names::group(definition).to_owned(), definition.name.clone()),
            ToolOrigin::Host {
                namespace: Some(namespace),
                name,
            } => (namespace.clone(), format!("{namespace}__{name}")),
            ToolOrigin::Host {
                namespace: None,
                name,
            } => (String::new(), name.clone()),
            ToolOrigin::Mcp { server_id, .. } => (
                format!("mcp__{server_id}"),
                format!("mcp__{server_id}__{local}"),
            ),
            ToolOrigin::ManagedPython { package } => (
                format!("python__{package}"),
                format!("python__{package}__{local}"),
            ),
        })
    }

    fn registration(&self) -> &ToolRegistration {
        match &self.target {
            Target::Prepared(registration) => registration,
            Target::Lazy {
                grant,
                snapshot,
                index,
                registration,
            } => registration.get_or_init(|| {
                let (definition, executor) = mcp::definitions_owned_for_source(
                    &grant.id,
                    &source_server_id(&grant.id),
                    grant.binding.policy,
                    &grant.runtime,
                    vec![snapshot.discovery.tools[*index].clone()],
                    grant.binding.plugin.as_ref(),
                    None,
                )
                .pop()
                .expect("one native MCP declaration");
                Box::new(mcp::with_binding_permissions(
                    definition,
                    executor,
                    &grant.binding,
                ))
            }),
        }
    }

    fn metadata(&self) -> (Cow<'_, str>, &Value) {
        match &self.target {
            Target::Prepared(registration) => {
                let definition = &registration.definition;
                let guidance = match (&definition.origin, definition.name.as_str()) {
                    (ToolOrigin::Builtin, "read") => "Use read to examine files.",
                    (ToolOrigin::Builtin, "write") => {
                        "Use write only for new files or complete rewrites."
                    }
                    (ToolOrigin::Builtin, "edit") => {
                        "Use edit for targeted changes. Batch changes to one file in a single call.\n- Each edits[].oldText must exactly and uniquely match the original file. Keep matches short and non-overlapping."
                    }
                    _ => "",
                };
                let description = if guidance.is_empty() {
                    Cow::Borrowed(definition.description.as_str())
                } else {
                    Cow::Owned(format!("{}\n\n- {guidance}", definition.description.trim()))
                };
                (description, &definition.input_schema)
            }
            Target::Lazy {
                snapshot, index, ..
            } => {
                let tool = &snapshot.discovery.tools[*index];
                (Cow::Borrowed(&tool.description), &tool.input_schema)
            }
        }
    }

    fn display(&self) -> ProgrammaticToolDisplay {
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
        match &self.target {
            Target::Lazy {
                grant,
                snapshot,
                index,
                ..
            } => ProgrammaticToolDisplay {
                source: grant.id.to_string(),
                tool_icons: icons(&snapshot.discovery.tools[*index].icons),
                source_icons: icons(&snapshot.discovery.server.icons),
            },
            Target::Prepared(registration) => ProgrammaticToolDisplay {
                source: match &registration.definition.origin {
                    ToolOrigin::Builtin => "builtin".into(),
                    ToolOrigin::Host { namespace, .. } => {
                        namespace.as_deref().unwrap_or("host").into()
                    }
                    ToolOrigin::Mcp { server_id, .. } => server_id.to_string(),
                    ToolOrigin::ManagedPython { package } => format!("python:{package}"),
                },
                tool_icons: Vec::new(),
                source_icons: Vec::new(),
            },
        }
    }
}

fn cancelled() -> HostError {
    diagnostic("cancelled", "Code Mode lookup cancelled")
}

pub(super) fn diagnostic(code: &str, message: impl Into<String>) -> HostError {
    let mut message = message.into();
    message.truncate(message.floor_char_boundary(rustx_code_mode_protocol::MAX_DIAGNOSTIC_BYTES));
    HostError {
        code: code.into(),
        message,
    }
}
