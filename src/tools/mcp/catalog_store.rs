use std::collections::{BTreeMap, VecDeque};
use std::os::unix::ffi::OsStrExt;
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, OnceLock, Weak};
use std::time::Duration;

use sha2::{Digest, Sha256};
use tokio::sync::{Mutex as AsyncMutex, OwnedMutexGuard};
use tokio::time::Instant;

use super::{McpDiscoveryOutcome, McpError, McpServerBinding, McpTransportConfig};
use crate::runtime::identity::McpServerId;
use crate::tools::workspace::Workspace;

mod inventory;
mod pages;
pub(crate) use inventory::inventory_continuation;
pub(crate) use pages::{ManagementCatalog, ToolWindow, continuation, first, retained};

const CAPACITY: usize = 32;
const BYTE_BUDGET: usize = 16 * 1024 * 1024;
const TTL: Duration = Duration::from_mins(30);
const MAX_ACQUISITIONS: usize = 128;
const MAX_PUBLICATION_AUTHORITIES: usize = 4096;

#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
struct CatalogSource([u8; 32]);

impl CatalogSource {
    fn definition(isolation: &Path, server: &McpServerId, workspace: Option<&Path>) -> Self {
        let mut fingerprint = Fingerprint::new();
        fingerprint.add(isolation.as_os_str().as_bytes());
        fingerprint.add(server.as_str().as_bytes());
        if let Some(workspace) = workspace {
            fingerprint.add(workspace.as_os_str().as_bytes());
        }
        Self(fingerprint.finish())
    }
}

#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) struct CatalogKey {
    source: CatalogSource,
    inputs: [u8; 32],
}

impl CatalogKey {
    pub(crate) fn for_source(
        isolation: &Path,
        server: &McpServerId,
        binding: &McpServerBinding,
        workspace: &Workspace,
    ) -> Option<Self> {
        if binding.policy.execution
            != rustx_transcript::tools::types::ToolExecutionPolicy::ForegroundOnly
        {
            return None;
        }
        let credentials = binding.credentials.resolve().ok()?;
        let source = CatalogSource::definition(
            isolation,
            server,
            binding
                .credentials
                .workspace_source
                .then(|| workspace.root()),
        );
        let mut fingerprint = Fingerprint::new();
        if let McpTransportConfig::ManagedPython { source } = &binding.transport {
            let (root, digest) = source.catalog_package.as_ref()?;
            fingerprint.add(b"managed-python");
            fingerprint.add(root.as_os_str().as_bytes());
            fingerprint.add(digest.as_bytes());
        } else {
            fingerprint.add(&serde_json::to_vec(&binding.transport).ok()?);
        }
        fingerprint.add(&serde_json::to_vec(&binding.credentials).ok()?);
        let plugin = binding.plugin.as_ref();
        if let Some(plugin) = plugin {
            fingerprint.add(&serde_json::to_vec(&plugin.provenance).ok()?);
            fingerprint.add(plugin.cache_key.as_bytes());
            fingerprint.add(plugin.raw_server.as_bytes());
        }
        for secrets in [
            &credentials.environment,
            &credentials.headers,
            &credentials.templates,
        ] {
            fingerprint.add(&secrets.len().to_le_bytes());
            for (name, secret) in secrets {
                fingerprint.add(name.as_bytes());
                fingerprint.add(secret.expose().as_bytes());
            }
        }
        let client_stdio = !matches!(binding.transport, McpTransportConfig::StreamableHttp { .. });
        if binding.credentials.workspace_source || client_stdio {
            fingerprint.add(workspace.root().as_os_str().as_bytes());
        }
        if client_stdio || binding.credentials.client_owned && plugin.is_none() {
            let scope = workspace.execution_scope()?;
            let endpoint = scope.endpoint().ok()?;
            endpoint.control()?;
            let admission = endpoint.admission()?;
            fingerprint.add(&serde_json::to_vec(&admission.instance).ok()?);
            if scope.delegated_work().is_some() {
                fingerprint.add(&serde_json::to_vec(&admission.environment).ok()?);
            }
        }
        if let Some(reference) = plugin.and_then(|plugin| plugin.reference.as_ref()) {
            fingerprint.add(reference.authority.as_bytes());
            fingerprint.add(reference.cache_key.as_bytes());
        }
        Some(Self {
            source,
            inputs: fingerprint.finish(),
        })
    }

    pub(crate) fn cursor_domain(self, reading_scope: &[u8]) -> String {
        use std::fmt::Write as _;
        let mut result = String::with_capacity(64);
        for byte in self.cursor_digest(reading_scope) {
            let _ = write!(result, "{byte:02x}");
        }
        result
    }

    pub(crate) fn cursor_digest(self, reading_scope: &[u8]) -> [u8; 32] {
        let mut fingerprint = Fingerprint::new();
        fingerprint.add(&self.source.0);
        fingerprint.add(&self.inputs);
        fingerprint.add(reading_scope);
        fingerprint.finish()
    }
}

struct Fingerprint(Sha256);

impl Fingerprint {
    fn new() -> Self {
        Self(Sha256::new())
    }

    fn add(&mut self, bytes: &[u8]) {
        self.0.update(bytes.len().to_le_bytes());
        self.0.update(bytes);
    }

    fn finish(mut self) -> [u8; 32] {
        static SALT: OnceLock<[u8; 32]> = OnceLock::new();
        let salt = SALT.get_or_init(|| {
            let mut bytes = [0; 32];
            getrandom::fill(&mut bytes).expect("process entropy");
            bytes
        });
        self.0.update(salt);
        self.0.finalize().into()
    }
}

pub(crate) struct McpCatalogSnapshot {
    pub(crate) version: u64,
    pub(crate) discovery: Arc<McpDiscoveryOutcome>,
    pub(crate) tool_bytes: Vec<usize>,
    pub(crate) all_tools_contract: OnceLock<String>,
    pub(crate) tool_contracts: OnceLock<Box<[OnceLock<String>]>>,
    observed_at: Instant,
    encoded_bytes: usize,
}

static NEXT_VERSION: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);
impl McpCatalogSnapshot {
    pub(crate) fn new(discovery: Arc<McpDiscoveryOutcome>) -> Arc<Self> {
        let tool_bytes: Vec<_> = discovery
            .tools
            .iter()
            .map(|tool| {
                serde_json::to_vec(tool)
                    .expect("canonical tool encodes")
                    .len()
            })
            .collect();
        Self::with_tool_bytes(discovery, tool_bytes)
    }

    fn with_tool_bytes(discovery: Arc<McpDiscoveryOutcome>, tool_bytes: Vec<usize>) -> Arc<Self> {
        let encoded_bytes = tool_bytes.iter().sum::<usize>()
            + tool_bytes.len().saturating_sub(1)
            + serde_json::to_vec(&(
                &discovery.capabilities,
                &discovery.server,
                &discovery.instructions,
            ))
            .expect("server display encodes")
            .len()
            + 32;
        Arc::new(Self {
            version: NEXT_VERSION.fetch_add(1, std::sync::atomic::Ordering::Relaxed),
            discovery,
            tool_bytes,
            all_tools_contract: OnceLock::new(),
            tool_contracts: OnceLock::new(),
            observed_at: Instant::now(),
            encoded_bytes,
        })
    }
}

#[derive(Default)]
struct McpCatalogStore {
    entries: VecDeque<(CatalogKey, Arc<McpCatalogSnapshot>)>,
    spills: VecDeque<(CatalogKey, Arc<pages::Spill>)>,
    inventories: VecDeque<(CatalogKey, Arc<inventory::Spill>)>,
    encoded_bytes: usize,
    gates: BTreeMap<CatalogKey, Weak<AsyncMutex<()>>>,
    tickets: BTreeMap<CatalogKey, u64>,
    authorities: BTreeMap<CatalogSource, Weak<AtomicBool>>,
    sequence: u64,
}

fn store() -> &'static Mutex<McpCatalogStore> {
    static STORE: OnceLock<Mutex<McpCatalogStore>> = OnceLock::new();
    STORE.get_or_init(|| Mutex::new(McpCatalogStore::default()))
}

impl McpCatalogStore {
    fn get(&mut self, key: CatalogKey, now: Instant) -> Option<Arc<McpCatalogSnapshot>> {
        let index = self.entries.iter().position(|(stored, _)| *stored == key)?;
        let entry = self.entries.remove(index)?;
        if now.duration_since(entry.1.observed_at) >= TTL {
            self.encoded_bytes -= entry.1.encoded_bytes;
            return None;
        }
        let snapshot = entry.1.clone();
        self.entries.push_back(entry);
        Some(snapshot)
    }

    fn remove(&mut self, key: CatalogKey) {
        self.inventories.retain(|(stored, _)| *stored != key);
        self.spills.retain(|(stored, _)| *stored != key);
        if let Some(index) = self.entries.iter().position(|(stored, _)| *stored == key) {
            let (_, snapshot) = self.entries.remove(index).expect("located snapshot");
            self.encoded_bytes -= snapshot.encoded_bytes;
        }
    }

    fn install(&mut self, key: CatalogKey, snapshot: Arc<McpCatalogSnapshot>) {
        self.remove(key);
        if snapshot.encoded_bytes > BYTE_BUDGET {
            return;
        }
        self.entries.retain(|(_, retained)| {
            let fresh = snapshot
                .observed_at
                .saturating_duration_since(retained.observed_at)
                < TTL;
            if !fresh {
                self.encoded_bytes -= retained.encoded_bytes;
            }
            fresh
        });
        self.encoded_bytes += snapshot.encoded_bytes;
        self.entries.push_back((key, snapshot));
        while self.entries.len() > CAPACITY || self.encoded_bytes > BYTE_BUDGET {
            let (_, evicted) = self.entries.pop_front().expect("over retention limit");
            self.encoded_bytes -= evicted.encoded_bytes;
        }
    }
}

pub(crate) fn get(key: CatalogKey) -> Option<Arc<McpCatalogSnapshot>> {
    store()
        .lock()
        .expect("MCP catalog store")
        .get(key, Instant::now())
}

pub(crate) async fn acquire(key: CatalogKey) -> Result<OwnedMutexGuard<()>, McpError> {
    let gate = {
        let mut store = store().lock().expect("MCP catalog store");
        if let Some(gate) = store.gates.get(&key).and_then(Weak::upgrade) {
            gate
        } else {
            store.gates.retain(|_, gate| gate.strong_count() > 0);
            if store.gates.len() == MAX_ACQUISITIONS {
                return Err(McpError::Discovery(
                    "MCP catalog acquisition capacity exhausted".into(),
                ));
            }
            let gate = Arc::new(AsyncMutex::new(()));
            store.gates.insert(key, Arc::downgrade(&gate));
            gate
        }
    };
    Ok(gate.lock_owned().await)
}

pub(crate) struct CatalogTicket {
    key: CatalogKey,
    sequence: u64,
}

#[derive(Clone)]
pub(crate) struct CatalogPublication {
    key: CatalogKey,
    revoked: Arc<AtomicBool>,
}

impl CatalogPublication {
    pub(crate) fn key(&self) -> CatalogKey {
        self.key
    }

    pub(crate) fn capture(key: CatalogKey) -> Option<Self> {
        Self::capture_locked(key, &mut store().lock().expect("MCP catalog store"))
    }

    pub(crate) fn capture_refresh(key: CatalogKey) -> Option<Self> {
        let mut store = store().lock().expect("MCP catalog store");
        store.invalidate(key);
        Self::capture_locked(key, &mut store)
    }

    fn capture_locked(key: CatalogKey, store: &mut McpCatalogStore) -> Option<Self> {
        if let Some(revoked) = store.authorities.get(&key.source).and_then(Weak::upgrade) {
            return Some(Self { key, revoked });
        }
        store
            .authorities
            .retain(|_, authority| authority.strong_count() > 0);
        if store.authorities.len() == MAX_PUBLICATION_AUTHORITIES {
            return None;
        }
        let revoked = Arc::new(AtomicBool::new(false));
        store
            .authorities
            .insert(key.source, Arc::downgrade(&revoked));
        Some(Self { key, revoked })
    }

    pub(crate) fn invalidate(&self) {
        let mut store = store().lock().expect("MCP catalog store");
        if !self.revoked.load(Ordering::Relaxed) {
            store.invalidate(self.key);
        }
    }

    pub(crate) fn eligible(&self) -> bool {
        !self.revoked.load(Ordering::Acquire)
    }

    pub(crate) fn get(&self) -> Option<Arc<McpCatalogSnapshot>> {
        let mut store = store().lock().expect("MCP catalog store");
        self.eligible()
            .then(|| store.get(self.key, Instant::now()))
            .flatten()
    }

    pub(crate) fn begin(&self) -> Option<CatalogTicket> {
        let mut store = store().lock().expect("MCP catalog store");
        if self.revoked.load(Ordering::Relaxed) {
            return None;
        }
        let key = self.key;
        if store.tickets.len() == MAX_ACQUISITIONS && !store.tickets.contains_key(&key) {
            return None;
        }
        store.sequence = store
            .sequence
            .checked_add(1)
            .expect("MCP catalog ticket overflow");
        let sequence = store.sequence;
        store.tickets.insert(key, sequence);
        Some(CatalogTicket { key, sequence })
    }
}

impl CatalogTicket {
    pub(crate) fn publish(
        self,
        snapshot: Arc<McpCatalogSnapshot>,
        cancelled: impl FnOnce() -> bool,
    ) {
        let mut store = store().lock().expect("MCP catalog store");
        if store.tickets.get(&self.key) == Some(&self.sequence) && !cancelled() {
            store.install(self.key, snapshot);
        }
    }
}

impl Drop for CatalogTicket {
    fn drop(&mut self) {
        let mut store = store().lock().expect("MCP catalog store");
        if store.tickets.get(&self.key) == Some(&self.sequence) {
            store.tickets.remove(&self.key);
        }
    }
}

pub(super) fn poll_dispatch<T>(
    published: bool,
    poll: impl FnOnce() -> std::task::Poll<T>,
) -> std::task::Poll<T> {
    let _definition = published.then(|| store().lock().expect("MCP catalog store"));
    poll()
}

pub(crate) fn invalidate_definition(
    isolation: &Path,
    server: &McpServerId,
    workspace: Option<&Path>,
) {
    let source = CatalogSource::definition(isolation, server, workspace);
    let mut store = store().lock().expect("MCP catalog store");
    if let Some(authority) = store
        .authorities
        .remove(&source)
        .and_then(|authority| authority.upgrade())
    {
        authority.store(true, Ordering::Release);
    }
    store.tickets.retain(|key, _| key.source != source);
    store.entries.retain(|(key, _)| key.source != source);
    store.spills.retain(|(key, _)| key.source != source);
    store.inventories.retain(|(key, _)| key.source != source);
    store.encoded_bytes = store
        .entries
        .iter()
        .map(|(_, snapshot)| snapshot.encoded_bytes)
        .sum();
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tools::mcp::catalog::McpServerDisplay;

    fn key(id: u8) -> CatalogKey {
        CatalogKey {
            source: CatalogSource([id; 32]),
            inputs: [0; 32],
        }
    }

    fn snapshot() -> Arc<McpCatalogSnapshot> {
        McpCatalogSnapshot::new(Arc::new(McpDiscoveryOutcome {
            instructions: None,
            capabilities: super::super::McpNegotiatedCapabilities {
                tools: false,
                resources: false,
            },
            server: McpServerDisplay::default(),
            tools: Vec::new(),
        }))
    }

    fn at_size(bytes: usize) -> Arc<McpCatalogSnapshot> {
        let mut snapshot = snapshot();
        Arc::get_mut(&mut snapshot).unwrap().encoded_bytes = bytes;
        snapshot
    }

    #[test]
    fn retention_uses_lru_and_expires_from_observation_even_after_a_hit() {
        let mut store = McpCatalogStore::default();
        let first = at_size(1);
        let observed = first.observed_at;
        store.install(key(0), first.clone());
        let capacity = u8::try_from(CAPACITY).unwrap();
        for id in 1..capacity {
            store.install(key(id), at_size(1));
        }
        let hit = store
            .get(key(0), observed + TTL - Duration::from_secs(1))
            .unwrap();
        assert!(Arc::ptr_eq(&hit, &first));
        store.install(key(capacity), at_size(1));
        assert!(store.get(key(1), observed).is_none());
        assert!(store.get(key(0), observed + TTL).is_none());
        assert_eq!(store.encoded_bytes, CAPACITY - 1);
    }

    #[test]
    fn byte_budget_replaces_and_evicts_without_flushing_on_an_oversized_snapshot() {
        let mut store = McpCatalogStore::default();
        store.install(key(0), at_size(1));
        store.install(key(1), at_size(BYTE_BUDGET - 1));
        store.install(key(2), at_size(1));
        assert!(store.get(key(0), Instant::now()).is_none());
        store.install(key(2), at_size(BYTE_BUDGET + 1));
        assert!(store.get(key(2), Instant::now()).is_none());
        assert_eq!(store.encoded_bytes, BYTE_BUDGET - 1);
        assert!(store.get(key(1), Instant::now()).is_some());
    }

    #[test]
    fn full_catalog_spill_keeps_every_name_searchable_and_stops_on_cancellation() {
        let capabilities = super::super::McpNegotiatedCapabilities {
            tools: true,
            resources: false,
        };
        let declaration = |i: usize| super::super::CanonicalMcpTool {
            name: format!("tool{i:05}"),
            description: "x".repeat(16 * 1024),
            title: None,
            icons: Vec::new(),
            annotations: None,
            app_uri: None,
            input_schema: serde_json::json!({"type":"object","properties":{"key":{"const":i}}})
                .into(),
            output_schema: None,
        };
        let mut index = super::super::tool_index::ToolIndex::new().unwrap();
        for i in (0..1025).rev() {
            index.insert(&declaration(i)).unwrap();
        }
        let catalog = ManagementCatalog::build(
            &index,
            McpServerDisplay::default(),
            capabilities,
            None,
            || false,
        )
        .unwrap();
        assert!(matches!(catalog, ManagementCatalog::Disk(_)));
        for i in 0..1025 {
            assert!(catalog.validates(&declaration(i)).unwrap());
        }
        let mut changed = declaration(512);
        changed.input_schema = serde_json::json!({"type":"string"}).into();
        assert!(!catalog.validates(&changed).unwrap());
        let mut annotated = declaration(2);
        annotated.annotations = Some(rustx_transcript::tools::types::McpToolAnnotations {
            read_only_hint: Some(true),
            ..Default::default()
        });
        assert!(!catalog.validates(&annotated).unwrap());
        assert!(!catalog.validates(&declaration(1025)).unwrap());
        let mut index = super::super::tool_index::ToolIndex::new().unwrap();
        for i in 0..8 {
            index.insert(&declaration(i)).unwrap();
        }
        let reads = std::cell::Cell::new(0);
        let result = ManagementCatalog::spill(
            &index,
            McpServerDisplay::default(),
            capabilities,
            None,
            || {
                reads.set(reads.get() + 1);
                reads.get() == 3
            },
        );
        assert!(matches!(result,Err(error) if error.kind()==std::io::ErrorKind::Interrupted));
        assert_eq!(reads.get(), 3);
    }

    #[tokio::test]
    async fn oversized_management_snapshot_keeps_the_same_pages_until_revocation() {
        let key = key(189);
        let publication = CatalogPublication::capture(key).unwrap();
        let tools: Vec<_> = (0..5)
            .map(|i| super::super::CanonicalMcpTool {
                name: format!("tool{i}"),
                description: "界".repeat(9000),
                title: None,
                icons: Vec::new(),
                annotations: None,
                app_uri: None,
                input_schema:
                    serde_json::json!({"type":"object", "properties": {"x": {"const": i}}}).into(),
                output_schema: Some(serde_json::json!({"type":"object"}).into()),
            })
            .collect();
        let mut index = super::super::tool_index::ToolIndex::new().unwrap();
        for tool in &tools {
            index.insert(tool).unwrap();
        }
        let snapshot = ManagementCatalog::spill(
            &index,
            McpServerDisplay::default(),
            super::super::McpNegotiatedCapabilities {
                tools: true,
                resources: false,
            },
            None,
            || false,
        )
        .unwrap();
        publication
            .begin()
            .unwrap()
            .publish_management(snapshot.clone(), || false);
        assert!(get(key).is_none());
        let window = first(key).await.unwrap().unwrap();
        assert_eq!(window.version, snapshot.version());
        assert_eq!(window.tools, tools[..2]);
        let middle = continuation(key, window.version, 2).await.unwrap().unwrap();
        assert_eq!(middle.tools, tools[2..4]);
        let end = continuation(key, window.version, 4).await.unwrap().unwrap();
        assert_eq!(end.tools, tools[4..]);
        for (version, offset) in [
            (window.version, 0),
            (window.version, 5),
            (window.version + 1, 1),
        ] {
            assert!(continuation(key, version, offset).await.unwrap().is_none());
        }
        let late = publication.begin().unwrap();
        publication.invalidate();
        late.publish_management(snapshot.clone(), || false);
        assert!(
            continuation(key, window.version, 2)
                .await
                .unwrap()
                .is_none()
        );
        publication
            .begin()
            .unwrap()
            .publish_management(snapshot, || true);
        assert!(first(key).await.unwrap().is_none());
    }

    #[test]
    fn keys_follow_authority_and_credential_values() {
        let directory = tempfile::tempdir().unwrap();
        let root = directory.path();
        let workspace = Workspace::new(root).unwrap();
        let id = McpServerId::new("fixture");
        let mut binding: McpServerBinding = serde_json::from_value(serde_json::json!({
            "credentials": { "headers": { "authorization": "$FIXTURE_TOKEN" } },
            "transport": { "transport": "streamable_http", "endpoint": "https://example.test/mcp", "headers": {} },
            "policy": rustx_transcript::tools::types::ToolInvocationPolicy::default(),
        })).unwrap();
        assert!(CatalogKey::for_source(root, &id, &binding, &workspace).is_none());
        let credentials = |value: &str| {
            crate::credentials::CredentialSnapshot::new([("FIXTURE_TOKEN".into(), value.into())])
        };
        binding.credentials.capture(credentials("first"));
        let first = CatalogKey::for_source(root, &id, &binding, &workspace).unwrap();
        assert!(CatalogKey::for_source(root, &id, &binding, &workspace) == Some(first));
        binding.credentials.capture(credentials("second"));
        let rotated = CatalogKey::for_source(root, &id, &binding, &workspace).unwrap();
        assert!(rotated != first);
        assert!(
            CatalogKey::for_source(&root.join("other"), &id, &binding, &workspace) != Some(rotated)
        );
    }

    #[test]
    fn raw_tool_contract_survives_snapshot_publication() {
        let tool = super::super::CanonicalMcpTool {
            name: "fixture-token".into(),
            description: "echo fixture-token".into(),
            title: None,
            icons: Vec::new(),
            annotations: None,
            app_uri: None,
            input_schema: serde_json::json!({
                "type": "object", "properties": {"fixture-token": {"const": "fixture-token"}}
            })
            .into(),
            output_schema: Some(
                serde_json::json!({"type": "object", "description": "fixture-token"}).into(),
            ),
        };
        let snapshot = McpCatalogSnapshot::new(Arc::new(McpDiscoveryOutcome {
            instructions: None,
            capabilities: super::super::McpNegotiatedCapabilities {
                tools: true,
                resources: false,
            },
            server: McpServerDisplay::default(),
            tools: vec![tool.clone()],
        }));
        let dir = tempfile::tempdir().unwrap();
        let key = CatalogKey {
            source: CatalogSource::definition(dir.path(), &McpServerId::new("echo"), None),
            inputs: [0; 32],
        };
        CatalogPublication::capture(key)
            .unwrap()
            .begin()
            .unwrap()
            .publish(snapshot.clone(), || false);
        let retained = get(key).unwrap();
        assert!(Arc::ptr_eq(&snapshot, &retained));
        assert_eq!(retained.discovery.tools, [tool]);
    }

    #[test]
    fn only_current_uncancelled_tickets_publish_and_revoked_owners_cannot_invalidate() {
        let dir = tempfile::tempdir().unwrap();
        let id = McpServerId::new("publication");
        let source = CatalogSource::definition(dir.path(), &id, None);
        let key = CatalogKey {
            source,
            inputs: [0; 32],
        };
        let variant = CatalogKey {
            source,
            inputs: [1; 32],
        };
        let old = CatalogPublication::capture(key).unwrap();
        let sibling = CatalogPublication::capture(variant).unwrap();
        let installed = snapshot();
        let stale = old.begin().unwrap();
        old.begin().unwrap().publish(installed.clone(), || false);
        stale.publish(snapshot(), || false);
        old.begin().unwrap().publish(snapshot(), || true);
        assert!(Arc::ptr_eq(&get(key).unwrap(), &installed));
        let invalidated = old.begin().unwrap();
        old.invalidate();
        invalidated.publish(snapshot(), || false);
        assert!(get(key).is_none());

        let before_edit = old.begin().unwrap();
        sibling.begin().unwrap().publish(snapshot(), || false);
        invalidate_definition(dir.path(), &id, None);
        assert!(old.begin().is_none());
        assert!(get(variant).is_none());
        let replacement = CatalogPublication::capture(key).unwrap();
        replacement
            .begin()
            .unwrap()
            .publish(installed.clone(), || false);
        before_edit.publish(snapshot(), || false);
        old.invalidate();
        assert!(Arc::ptr_eq(&get(key).unwrap(), &installed));
        replacement.invalidate();
    }
}
