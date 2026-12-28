//! Native local user-session state (Issue #88).
//!
//! A product `Session` is deliberately above the conversation runtime. Its
//! graph contains nodes, and every node points at exactly one independent
//! durable [`ConversationId`]. Conversation tables therefore remain linear;
//! this module never adds branch columns or teaches `ConversationSurface`
//! about siblings.
//!
//! The catalog is Rust-owned durable product metadata. It is not a TUI cache,
//! and no client receives a storage path. Destination publication follows one
//! small commit protocol with an explicit visibility point:
//!
//! ```text
//! prepare private conversation database + validate seed
//!     -> write/fsync temporary catalog
//!     -> rename temporary catalog (visibility commit point)
//!     -> destination is visible to catalog readers
//!     -> fsync parent directory (durability barrier)
//!     -> publication success is reported
//! ```
//!
//! A pre-rename failure leaves the old document authoritative. A post-rename
//! durability failure reports that visibility committed but durability is
//! uncertain and keeps the in-memory document aligned with the visible file.
//! A failed preparation or catalog write cannot leave a visible catalog entry
//! pointing at an unusable conversation.
//!
//! A Session-local current node is graph state, never process-global focus.
//! All catalog operations address identities. The accepted-inbound watermark
//! remains a monotonic usage classifier; unused Sessions are still listed and
//! are never implicitly reused. See docs/durable-sessions.md for ownership.

use catalog_file::PublishedCatalog;
use std::collections::{BTreeMap, BTreeSet};
use std::fs::{self};

use std::path::{Path, PathBuf};
use std::sync::Arc;
#[cfg(test)]
use std::sync::Mutex;

use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};

use crate::conversation::SurfaceRevision;
use crate::durable::{ConversationStoreError, LineageSeed, SqliteConversationStore};
use crate::message::types::{MessageBlock, UserContentBlock, UserMessageBlock};
use crate::model::session::SessionModelConfig;
use crate::runtime::identity::{ConversationId, MessageId};

/// The largest display name a Session may carry.
pub const SESSION_NAME_LIMIT: usize = 120;

/// UTF-8 byte bound shared by generated-title acceptance, storage and rendering.
pub const SESSION_TITLE_BYTE_LIMIT: usize = 480;

/// Saved automatic display metadata, independent of a user's chosen name.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct SessionGeneratedTitle {
    pub text: String,
    pub provenance: SessionTitleProvenance,
}

/// A copied label never claims that generation ran in the destination.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(tag = "type", rename_all = "snake_case", deny_unknown_fields)]
pub enum SessionTitleProvenance {
    Local {
        conversation_id: ConversationId,
        message_id: MessageId,
        call_id: crate::runtime::identity::AuxiliaryCallId,
    },
    Inherited {
        source_session: SessionId,
    },
}

/// The largest page a native Session list request may return.
pub const SESSION_LIST_PAGE_LIMIT: usize = 32;

/// The largest page a native Session tree/history request may return.
pub const SESSION_TREE_PAGE_LIMIT: usize = 32;

pub mod observation;
pub use crate::runtime::identity::{SessionId, SessionNodeId};

/// Why one `SessionNode` was created.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
#[derive(schemars::JsonSchema)]
pub enum SessionNodeOrigin {
    /// A new empty conversation lineage.
    New,
    /// A fork at an explicit source projection activation.
    ProjectionFork {
        /// Source Session identity.
        source_session: SessionId,
        /// Source node identity.
        source_node: SessionNodeId,
        /// Selected structural source revision R, not an execution timestamp.
        source_surface_revision: SurfaceRevision,
    },
    /// A lineage structurally narrowed at one selected message boundary.
    /// Temporal provenance remains bounded to the captured native cut C.
    Fork {
        /// Source Session identity.
        source_session: SessionId,
        /// Source node identity.
        source_node: SessionNodeId,
        /// Selected structural source revision R, not an execution timestamp.
        source_surface_revision: SurfaceRevision,
        /// Inclusive Journal position in the immediate source Conversation.
        source_journal_through: u64,
        /// Last retained canonical position at a whole adoption boundary.
        source_retained: u64,
        /// Exact selected source message.
        source_message: MessageId,
        /// Exact immutable canonical location, captured by the Fork owner before publication.
        source_locator: crate::observation::content::CanonicalContentLocator,
        /// Explicit retained side of the selected message.
        side: LineageSide,
    },
}

/// Which history prefix a lineage operation retains.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum LineageSide {
    /// Exclude the ordinary User input and restore it to the editor (Retry).
    Before,
    /// Include the completed Assistant response; leave the editor empty.
    After,
}

/// One node in the native Session graph.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema)]
pub struct SessionNode {
    /// This newly-created root has a durable first-activation gate.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub(crate) start_hooks: bool,
    pub name: Option<String>,
    pub archived: bool,
    pub dynamic_tools: Vec<crate::tools::host::HostToolDefinition>,
    /// Explicit durable publication order, never inferred from UUID bytes.
    pub ordinal: u64,
    /// Node identity.
    pub id: SessionNodeId,
    /// Parent node within the same Session, when this is a tree branch.
    pub parent: Option<SessionNodeId>,
    /// The one independent linear `ConversationRuntime` lineage of this node.
    pub conversation_id: ConversationId,
    /// Immutable product-level origin metadata.
    pub origin: SessionNodeOrigin,
}

/// Bounded authoritative metadata for one Session.
///
/// The graph is deliberately not embedded here. Callers that need the graph
/// use the bounded tree page seam below, so `/session`, switch results, and
/// restart metadata never materialize every historical node.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema)]
pub struct SessionSnapshot {
    /// Session identity.
    pub id: SessionId,
    /// The user-defined display name, when this Session has one.
    ///
    /// A Session is born unnamed. The name is display metadata a user
    /// chooses, never an identity: nothing resolves a Session by it, and an
    /// unnamed Session is a complete, ordinary Session.
    pub name: Option<String>,
    /// Automatic label, with local or inherited generation provenance.
    pub generated_title: Option<SessionGeneratedTitle>,
    /// Creation instant.
    pub created_at: DateTime<Utc>,
    /// Last metadata/active-node publication instant.
    pub updated_at: DateTime<Utc>,
    /// The active node selected in this Session.
    pub active_node: SessionNodeId,
    /// The conversation owned by the active node.
    pub active_conversation_id: ConversationId,
    /// Number of persisted nodes, useful metadata for a bounded tree view.
    pub node_count: usize,
}

/// A bounded page of resume-visible Session summaries.
///
/// The page includes every durable Session, including untouched ones. Usage and
/// client focus do not determine catalog visibility. Every row is projected
/// from catalog metadata alone; no conversation store is opened to build it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SessionListPage {
    /// Rows newest human-message first, with Session identity breaking ties.
    pub sessions: Vec<SessionSummary>,
    /// Offset for the next page, when more matching rows exist.
    pub next_offset: Option<usize>,
}

/// A bounded page of nodes in one Session graph.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SessionNodePage {
    /// Nodes in explicit node publication-ordinal order.
    pub nodes: Vec<SessionNode>,
    /// Offset for the next page, when more nodes exist.
    pub next_offset: Option<usize>,
}

/// A bounded page of historical branchable user-message boundaries.
#[derive(Debug, Clone, PartialEq)]
pub struct SessionUserMessageBoundaryPage {
    /// Boundaries in their first-appearance order.
    pub boundaries: Vec<SessionUserMessageBoundary>,
    /// Offset for the next page, when more boundaries exist.
    pub next_offset: Option<usize>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum DisplayPreviewSubject {
    Derived(String),
    NoBoundary,
    Unrenderable,
}

/// Native display metadata, shared by exact identity reads and catalog rows.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema)]
pub struct SessionSummary {
    /// Native execution ownership generation, encoded as an exact decimal integer.
    /// Changes only when active-node ownership is replaced; never a display timestamp.
    pub ownership_generation: String,
    /// Canonical durable Session cwd, projected without loading a runtime.
    pub cwd: PathBuf,
    /// Session identity.
    pub id: SessionId,
    /// The user-defined display name, when this Session has one.
    pub name: Option<String>,
    /// Automatic label; manual name takes precedence when both are present.
    pub generated_title: Option<SessionGeneratedTitle>,
    /// The first ordinary user message of this Session's root lineage,
    /// bounded to one line. It labels a row without a saved name/title, and
    /// it is the client-facing projection of the persisted
    /// `display_preview`: the catalog stores the derived line so listing,
    /// pagination, and search never open a conversation store. `None` is
    /// legitimate — no ordinary user message exists yet, or the first one
    /// has no renderable text — and yields the client-side identity
    /// fallback.
    pub preview: Option<String>,
    /// Latest committed human-message time, or creation time for a new Session.
    pub updated_at: DateTime<Utc>,
    /// Active node in the session.
    pub active_node: SessionNodeId,
    /// A Session with multiple nodes can expose message versions.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub has_branches: bool,
}

/// One user-message boundary the native product exposes for `/fork` and
/// `/tree`. The revision fixes structural selection; temporal evidence is
/// captured separately at the copy operation's native read cut C.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, schemars::JsonSchema)]
pub struct SessionUserMessageBoundary {
    /// The exact retained Surface revision containing the message.
    pub surface_revision: SurfaceRevision,
    /// The canonical user message at that boundary.
    pub message: UserMessageBlock,
}

/// A source lineage captured at native authority (Surface revision R, read cut C).
///
/// Its structural selection needs three views, which are not the same set of facts:
///
/// ```text
/// messages         what the model sees there  -- the Surface at that revision
/// canonical        what the conversation is   -- the Ledger, retired facts included
/// surface_history  how it came to see that    -- the retained operations through it
/// ```
///
/// Compaction is the transition that separates them. It retires results from
/// the Surface and leaves them canonical, so conversation-owned state derived
/// from canonical history — the task list is the first, and will not be the
/// last — outlives its own model-visible record. A snapshot carrying only
/// `messages` would make a copy of a compacted conversation mean something
/// different from a copy of the same conversation one moment earlier, which
/// is a lineage semantics that changes behind the user's back.
///
/// `surface_history` is the third part for the reason one step further out.
/// `messages` and `canonical` together fix what the copy *is*; neither
/// records its append boundaries. `projections` independently preserves every
/// eligible historical activation, including distinct activations at one Ledger
/// frontier, so later fork/tree reads retain the source semantics — see `lineage_cut`.
///
/// Native `read_lineage_cut(R)` freezes authority (R, C): R selects structural
/// history/canonical closure, C selects temporal execution-derived meaning.
/// `prepare_*` may narrow the structural prefix at a boundary, but cannot widen
/// C. The same R read later at a newer C may retain newer terminal facts.
/// This is a lineage input, not a complete execution snapshot: it excludes
/// executable Attempt/request state, Event Journal facts, `RequestSnapshots`,
/// Pending Inbound, and execution-derived Todo reminder progress or heads.
pub use crate::durable::reading::LineageReadCut;

/// Deliberate Session-owned intent. Effective configuration is never persisted.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct SessionPersistentState {
    pub cwd: PathBuf,
    /// Session-authored configuration above the Workspace and User layers.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub session_config: Option<super::session_inputs::SessionConfigContent>,
    /// Complete definitions owned by this Session.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub session_resources: Option<super::session_inputs::SessionResources>,
    /// Explicit initial selection. Omission delegates to the native configuration
    /// owner at creation; clients must not copy a projected default into this field.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model: Option<SessionModelConfig>,
}
impl SessionPersistentState {
    #[must_use]
    pub fn from_input(input: &super::configuration::SessionConfigInput) -> Self {
        Self {
            session_config: input.authoring.session_config.clone(),
            session_resources: input.authoring.session_resources.clone(),
            cwd: input.cwd.clone(),
            model: input.model.clone(),
        }
    }
    #[must_use]
    pub fn input(&self) -> super::configuration::SessionConfigInput {
        super::configuration::SessionConfigInput {
            cwd: self.cwd.clone(),
            model: self.model.clone(),
            authoring: super::session_inputs::SessionAuthoredInputs {
                session_config: self.session_config.clone(),
                session_resources: self.session_resources.clone(),
            },
        }
    }
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct RetiredIdentities {
    sessions: BTreeSet<SessionId>,
    nodes: BTreeSet<SessionNodeId>,
    conversations: BTreeSet<ConversationId>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "snake_case", deny_unknown_fields)]
struct CatalogDocument {
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    spawns: BTreeMap<uuid::Uuid, spawn::SpawnReceipt>,
    retired: RetiredIdentities,
    private_sessions: BTreeSet<SessionId>,
    generation: u64,
    deletions: BTreeMap<SessionId, deletion::DeletionRecord>,
    next_session_ordinal: u64,
    next_node_ordinal: u64,
    sessions: imbl::OrdMap<SessionId, PersistedSession>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "snake_case", deny_unknown_fields)]
struct PersistedSession {
    ownership_generation: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    workspace_id: Option<uuid::Uuid>,
    ordinal: u64,
    uploads: uploads::UploadRegistry,
    id: SessionId,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    name: Option<String>,
    #[serde(deserialize_with = "Option::deserialize")]
    generated_title: Option<SessionGeneratedTitle>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    display_preview: Option<String>,
    created_at: DateTime<Utc>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    last_prompt_at: Option<DateTime<Utc>>,
    updated_at: DateTime<Utc>,
    active_node: SessionNodeId,
    nodes: BTreeMap<SessionNodeId, SessionNode>,
    state: SessionPersistentState,
    settings_revision: u64,
}

mod artifacts;
mod catalog_commit;
mod creation;
pub use rustx_types::local_runtime::session::invalidations;
mod lineage;
mod metadata;
mod projection;
mod spawn;
pub(crate) use spawn::SpawnSettings;

#[derive(Debug, Serialize)]
pub(crate) struct SpawnEnvironment {
    pub mode: crate::runtime::ApprovalMode,
    pub fingerprint: String,
}
pub mod threads;
mod title;
pub use catalog_commit::CatalogCommitError;
#[cfg(test)]
use catalog_commit::CatalogWriteFault;
pub(crate) use catalog_commit::PlannedCatalog;
use catalog_commit::{validate_document, validate_id};
#[cfg(test)]
pub(crate) use creation::fail_next_database_initializations;
pub(crate) use invalidations::SessionSummaryInvalidations;
pub(crate) use lineage::PreparedLineage;
#[cfg(test)]
pub(crate) use lineage::{lineage_cut, remap_seed};
pub(crate) mod deletion;
pub mod uploads;

/// Metadata-only liveness and active-lineage snapshot mirrored from committed catalog state.
#[derive(Debug, Clone)]
struct LiveSessionEntry {
    database_path: PathBuf,
    active_node: SessionNodeId,
    active_conversation_id: ConversationId,
    conversation_to_node: BTreeMap<ConversationId, SessionNodeId>,
}

/// Lock-free-to-read snapshot of live and deleted/retired Session metadata.
#[derive(Debug, Clone, Default)]
pub(crate) struct CatalogLiveIndex {
    ordered_live_session_ids: Vec<SessionId>,
    live_sessions: BTreeMap<SessionId, LiveSessionEntry>,
    deleted_or_retired: BTreeSet<SessionId>,
}

impl CatalogLiveIndex {
    fn from_document(sessions_root: &Path, document: &CatalogDocument) -> Self {
        let mut deleted_or_retired: BTreeSet<SessionId> =
            document.deletions.keys().cloned().collect();
        deleted_or_retired.extend(document.retired.sessions.iter().cloned());

        let mut ordered = Vec::new();
        let mut live_sessions = BTreeMap::new();
        for (id, session) in &document.sessions {
            if deleted_or_retired.contains(id) {
                continue;
            }
            let Some(active) = session.nodes.get(&session.active_node) else {
                continue;
            };
            ordered.push((session.ordinal, id.clone()));
            let conversation_to_node = session
                .nodes
                .iter()
                .map(|(node_id, node)| (node.conversation_id.clone(), node_id.clone()))
                .collect();
            live_sessions.insert(
                id.clone(),
                LiveSessionEntry {
                    database_path: creation::session_database_path(sessions_root, id),
                    active_node: session.active_node.clone(),
                    active_conversation_id: active.conversation_id.clone(),
                    conversation_to_node,
                },
            );
        }
        ordered.sort_by_key(|(ordinal, _)| *ordinal);
        Self {
            ordered_live_session_ids: ordered.into_iter().map(|(_, id)| id).collect(),
            live_sessions,
            deleted_or_retired,
        }
    }

    pub(crate) fn is_session_live(&self, id: &SessionId) -> bool {
        self.live_sessions.contains_key(id) && !self.deleted_or_retired.contains(id)
    }

    pub(crate) fn ordered_live_session_ids(&self) -> &[SessionId] {
        &self.ordered_live_session_ids
    }

    pub(crate) fn session_database_path(&self, id: &SessionId) -> Option<&Path> {
        self.is_session_live(id)
            .then(|| {
                self.live_sessions
                    .get(id)
                    .map(|entry| entry.database_path.as_path())
            })
            .flatten()
    }

    pub(crate) fn session_active_lineage_info(
        &self,
        id: &SessionId,
    ) -> Option<(
        SessionNodeId,
        ConversationId,
        BTreeMap<ConversationId, SessionNodeId>,
    )> {
        if !self.is_session_live(id) {
            return None;
        }
        let entry = self.live_sessions.get(id)?;
        Some((
            entry.active_node.clone(),
            entry.active_conversation_id.clone(),
            entry.conversation_to_node.clone(),
        ))
    }
}

/// The native durable `SessionCatalog` and graph authority.
#[derive(Debug, Clone)]
pub struct SessionCatalog {
    identities: Arc<dyn crate::runtime::identity::UuidV7Generator>,
    pub(super) product: crate::runtime::local_storage::ProductRoot,
    root: PathBuf,
    path: PathBuf,
    document: CatalogDocument,
    node_observation_index: Arc<BTreeMap<SessionId, Vec<SessionNodeId>>>,
    live_index: Arc<std::sync::RwLock<Arc<CatalogLiveIndex>>>,
    published: Option<Arc<PublishedCatalog>>,
    lifecycle: Option<std::sync::Arc<crate::runtime::local_storage::ProductController>>,
    #[cfg(test)]
    write_fault: Arc<Mutex<Option<CatalogWriteFault>>>,
    #[cfg(test)]
    write_gate: Option<Arc<crate::runtime::conversation_runtime::Gate>>,
    #[cfg(test)]
    classification_gate: Option<Arc<crate::runtime::conversation_runtime::Gate>>,
    summary_invalidations: Arc<SessionSummaryInvalidations>,
}

impl SessionCatalog {
    pub(super) fn require_unbound(&self, id: &SessionId) -> Result<(), SessionError> {
        if super::fleet::binding(&self.product, id)
            .map_err(|detail| SessionError::Catalog { detail })?
            .is_some()
        {
            return Err(SessionError::Catalog {
                detail: "Remove the Session from its Fleet first".into(),
            });
        }
        Ok(())
    }

    pub(super) fn resource_sessions(&self) -> impl Iterator<Item = (&SessionId, &str)> {
        self.document.sessions.iter().map(|(id, session)| {
            let name = session
                .name
                .as_deref()
                .or_else(|| {
                    session
                        .generated_title
                        .as_ref()
                        .map(|title| title.text.as_str())
                })
                .unwrap_or(id.as_str());
            (id, name)
        })
    }

    pub(crate) fn uses_workspace(&self, id: uuid::Uuid, path: &std::path::Path) -> bool {
        self.document
            .sessions
            .values()
            .any(|session| session.workspace_id == Some(id) || session.state.cwd.starts_with(path))
    }

    pub(crate) fn workspace_id(&self, session: &SessionId) -> Option<uuid::Uuid> {
        self.document
            .sessions
            .get(session)
            .and_then(|session| session.workspace_id)
    }

    pub(crate) fn schedule_settings(
        &self,
        id: &SessionId,
    ) -> Result<(SessionPersistentState, Option<uuid::Uuid>), SessionError> {
        let (_, settings) = self.lineage(id, None)?;
        Ok((settings, self.workspace_id(id)))
    }

    pub(crate) fn schedule_target_retired(&self, id: &SessionId) -> bool {
        self.is_session_deleted_or_retired(id)
    }

    pub(crate) fn runtime_root(&self) -> &Path {
        self.product.root()
    }

    pub(crate) fn live_index_handle(&self) -> Arc<std::sync::RwLock<Arc<CatalogLiveIndex>>> {
        Arc::clone(&self.live_index)
    }

    #[cfg_attr(
        not(test),
        expect(
            dead_code,
            reason = "metadata-only liveness contract mirrored by CatalogLiveIndex for lock-free search checks"
        )
    )]
    pub(crate) fn is_session_live(&self, id: &SessionId) -> bool {
        self.document.sessions.contains_key(id)
            && !self.document.deletions.contains_key(id)
            && !self.document.retired.sessions.contains(id)
    }

    pub(crate) fn is_session_deleted_or_retired(&self, id: &SessionId) -> bool {
        self.document.deletions.contains_key(id) || self.document.retired.sessions.contains(id)
    }

    #[cfg_attr(
        not(test),
        expect(
            dead_code,
            reason = "metadata-only path contract mirrored by CatalogLiveIndex for lock-free search checks"
        )
    )]
    pub(crate) fn session_database_path(&self, id: &SessionId) -> Option<PathBuf> {
        self.is_session_live(id).then(|| self.database_path(id))
    }

    #[cfg_attr(
        not(test),
        expect(
            dead_code,
            reason = "metadata-only lineage contract mirrored by CatalogLiveIndex for lock-free search checks"
        )
    )]
    pub(crate) fn session_active_lineage_info(
        &self,
        id: &SessionId,
    ) -> Option<(
        SessionNodeId,
        ConversationId,
        BTreeMap<ConversationId, SessionNodeId>,
    )> {
        if !self.is_session_live(id) {
            return None;
        }
        let session = self.document.sessions.get(id)?;
        let active_node = session.active_node.clone();
        let active_conversation_id = session.nodes.get(&active_node)?.conversation_id.clone();
        let conversation_to_node = session
            .nodes
            .iter()
            .map(|(node_id, node)| (node.conversation_id.clone(), node_id.clone()))
            .collect();
        Some((active_node, active_conversation_id, conversation_to_node))
    }

    pub(crate) fn scheduled_root_binding(
        &self,
        id: &SessionId,
    ) -> Result<Option<crate::scheduler::ScheduleBinding>, SessionError> {
        if self.schedule_target_retired(id) {
            return Err(SessionError::Catalog {
                detail: format!("scheduled Session {id} was deleted"),
            });
        }
        let Some(session) = self.document.sessions.get(id) else {
            return Ok(None);
        };
        let root = session
            .nodes
            .values()
            .find(|node| node.parent.is_none())
            .ok_or_else(|| SessionError::Catalog {
                detail: format!("Session {id} has no root node"),
            })?;
        self.confirm_catalog_durability().map_err(|error| {
            SessionError::from(CatalogCommitError::CommittedButDurabilityUncertain {
                path: self.path.clone(),
                detail: error.to_string(),
            })
        })?;
        Ok(Some(crate::scheduler::ScheduleBinding {
            session_id: id.clone(),
            node_id: root.id.clone(),
            conversation_id: root.conversation_id.clone(),
        }))
    }

    pub(crate) fn is_published(&self) -> bool {
        self.published.is_some()
    }
    pub(crate) fn empty(
        controller: &crate::runtime::local_storage::ProductController,
    ) -> Result<Self, SessionError> {
        let root = controller.root().join("sessions");
        fs::create_dir_all(&root).map_err(|e| SessionError::Catalog {
            detail: e.to_string(),
        })?;
        let mut catalog = Self {
            identities: Arc::new(crate::runtime::identity::SystemUuidV7Generator),
            product: (**controller).clone(),
            path: root.join("catalog.json"),
            root,
            node_observation_index: Arc::default(),
            live_index: Arc::new(std::sync::RwLock::new(Arc::default())),
            document: CatalogDocument {
                spawns: BTreeMap::new(),
                retired: RetiredIdentities::default(),
                generation: 0,
                deletions: BTreeMap::new(),
                private_sessions: BTreeSet::new(),
                next_session_ordinal: 1,
                next_node_ordinal: 1,
                sessions: imbl::OrdMap::new(),
            },
            published: None,
            lifecycle: None,
            #[cfg(test)]
            write_fault: Arc::new(Mutex::new(None)),
            #[cfg(test)]
            write_gate: None,
            #[cfg(test)]
            classification_gate: None,
            summary_invalidations: Arc::default(),
        };
        catalog.commit(catalog.document.clone())?;
        Ok(catalog)
    }
    pub(crate) fn controller(
        &self,
    ) -> Result<std::sync::Arc<crate::runtime::local_storage::ProductController>, SessionError>
    {
        self.lifecycle.clone().ok_or_else(|| SessionError::Catalog {
            detail: "storage recovery requires ProductController".into(),
        })
    }
    pub(crate) fn plan_schedule_read(
        &self,
        id: &SessionId,
        node: &SessionNodeId,
        catalog: Arc<tokio::sync::Mutex<Self>>,
    ) -> Result<super::session_controller::ScheduleReadPlan, SessionError> {
        if self.document.deletions.contains_key(id) {
            return Err(SessionError::DeletingSession {
                session_id: id.clone(),
            });
        }
        let node = self
            .document
            .sessions
            .get(id)
            .ok_or_else(|| SessionError::UnknownSession {
                session_id: id.clone(),
            })?
            .nodes
            .get(node)
            .ok_or_else(|| SessionError::UnknownNode {
                session_id: id.clone(),
                node_id: node.clone(),
            })?;
        Ok(super::session_controller::ScheduleReadPlan {
            catalog,
            session: id.clone(),
            node: node.id.clone(),
            conversation_id: node.conversation_id.clone(),
            database_path: self.database_path(id),
            allocation_path: self.allocation_path(id, &node.conversation_id),
            controller: self.controller()?,
        })
    }
    pub(crate) fn validate_schedule_read(
        &self,
        id: &SessionId,
        node: &SessionNodeId,
        conversation: &ConversationId,
    ) -> Result<(), SessionError> {
        if self.document.deletions.contains_key(id) {
            return Err(SessionError::DeletingSession {
                session_id: id.clone(),
            });
        }
        let bound = self
            .document
            .sessions
            .get(id)
            .ok_or_else(|| SessionError::UnknownSession {
                session_id: id.clone(),
            })?
            .nodes
            .get(node)
            .ok_or_else(|| SessionError::UnknownNode {
                session_id: id.clone(),
                node_id: node.clone(),
            })?;
        if &bound.conversation_id != conversation {
            return Err(SessionError::Catalog {
                detail: "scheduled read destination binding changed".into(),
            });
        }
        Ok(())
    }
    pub(crate) fn acquire_read(
        &self,
        id: &SessionId,
        selected: Option<&SessionNodeId>,
    ) -> Result<super::session_controller::SessionReadAccess, SessionError> {
        if self.document.deletions.contains_key(id) {
            return Err(SessionError::DeletingSession {
                session_id: id.clone(),
            });
        }
        let session =
            self.document
                .sessions
                .get(id)
                .ok_or_else(|| SessionError::UnknownSession {
                    session_id: id.clone(),
                })?;
        let node_id = selected.unwrap_or(&session.active_node);
        let node = session
            .nodes
            .get(node_id)
            .ok_or_else(|| SessionError::UnknownNode {
                session_id: id.clone(),
                node_id: node_id.clone(),
            })?;
        let path = self.database_path(id);
        let allocation_path = self.allocation_path(id, &node.conversation_id);
        let allocation =
            crate::runtime::local_storage::ConversationAccess::existing_for_controller(
                self.controller()?,
                &allocation_path,
            )
            .map_err(|error| SessionError::Catalog {
                detail: error.to_string(),
            })?;
        Ok(super::session_controller::SessionReadAccess {
            conversation_id: node.conversation_id.clone(),
            database_path: path,
            allocation: Arc::new(allocation),
        })
    }
    pub(crate) fn read_origin(
        &self,
        id: &SessionId,
        node_id: &SessionNodeId,
    ) -> Result<super::session_controller::SessionReadOrigin, SessionError> {
        if self.document.deletions.contains_key(id) {
            return Err(SessionError::DeletingSession {
                session_id: id.clone(),
            });
        }
        let node = self
            .document
            .sessions
            .get(id)
            .ok_or_else(|| SessionError::UnknownSession {
                session_id: id.clone(),
            })?
            .nodes
            .get(node_id)
            .ok_or_else(|| SessionError::UnknownNode {
                session_id: id.clone(),
                node_id: node_id.clone(),
            })?;
        let SessionNodeOrigin::Fork {
            source_session,
            source_node,
            source_surface_revision,
            source_locator,
            source_journal_through,
            source_retained,
            side,
            ..
        } = &node.origin
        else {
            return Err(SessionError::Catalog {
                detail: "Node has no immutable fork origin".into(),
            });
        };
        if !matches!(source_locator, crate::observation::content::CanonicalContentLocator::ByLedgerPosition { position } if *position > 0)
        {
            return Err(SessionError::Catalog {
                detail: "Fork origin requires a finite native ledger position".into(),
            });
        }
        Ok(super::session_controller::SessionReadOrigin {
            source_session: source_session.clone(),
            source_node: source_node.clone(),
            source_surface_revision: *source_surface_revision,
            source_locator: source_locator.clone(),
            source_journal_through: *source_journal_through,
            source_retained: *source_retained,
            side: *side,
        })
    }
    pub(crate) fn acquire_session(
        &self,
        id: &SessionId,
        node: Option<&SessionNodeId>,
    ) -> Result<super::session_controller::SessionAccess, SessionError> {
        let (node, settings) = self.lineage(id, node)?;
        let path = self.database_path(id);
        let allocation_path = self.allocation_path(id, &node.conversation_id);
        let controller = self
            .lifecycle
            .clone()
            .ok_or_else(|| SessionError::Catalog {
                detail: "allocation admission requires retained ProductController".into(),
            })?;
        let allocation =
            crate::runtime::local_storage::ConversationAccess::existing_for_controller(
                controller,
                &allocation_path,
            )
            .map_err(|e| SessionError::Catalog {
                detail: e.to_string(),
            })?;
        Ok(super::session_controller::SessionAccess {
            session: self.snapshot(id)?,
            settings_revision: self.settings_revision(id)?,
            database_path: path,
            allocation_path,
            node,
            settings,
            allocation: std::sync::Arc::new(allocation),
        })
    }
    pub(crate) fn inspect_deletion(
        &self,
        id: &SessionId,
    ) -> std::io::Result<super::session_deletion::DeletionTargetSnapshot> {
        super::session_deletion::DeletionTargetSnapshot::inspect(self.product.root(), id)
    }

    fn inspect_store(
        &self,
        session: &SessionId,
        id: ConversationId,
    ) -> Result<SqliteConversationStore, ConversationStoreError> {
        use crate::runtime::local_storage::ConversationAccess;
        let path = self
            .product
            .confined(&self.database_path(session))
            .map_err(|e| ConversationStoreError::Storage(e.to_string()))?;
        let access =
            ConversationAccess::existing(&self.product, &self.allocation_path(session, &id))
                .map_err(|e| ConversationStoreError::Storage(e.to_string()))?;
        SqliteConversationStore::open_existing(id, &path)
            .map(|store| store.with_lifecycle(std::sync::Arc::new(access)))
    }

    pub(crate) fn recover_session_storage(
        &self,
        session_id: &SessionId,
        guard: &std::sync::Arc<crate::runtime::local_storage::ProductController>,
    ) -> Result<(), SessionError> {
        let record =
            self.document
                .sessions
                .get(session_id)
                .ok_or_else(|| SessionError::UnknownSession {
                    session_id: session_id.clone(),
                })?;
        let database = self.database_path(session_id);
        let mut pending: Vec<_> = record
            .nodes
            .values()
            .map(|node| (node.conversation_id.clone(), None))
            .collect();
        let root = &pending
            .first()
            .ok_or_else(|| SessionError::Catalog {
                detail: "Session has no Conversation".into(),
            })?
            .0;
        let access = |id: &ConversationId| {
            crate::runtime::local_storage::ConversationAccess::existing_for_controller(
                guard.clone(),
                &self.allocation_path(session_id, id),
            )
            .map_err(|error| {
                SessionError::Store(ConversationStoreError::Storage(error.to_string()))
            })
        };
        let store = SqliteConversationStore::recover_existing(
            root.clone(),
            &database,
            std::sync::Arc::new(access(root)?),
        )
        .map_err(SessionError::Store)?;
        let mut parents = BTreeMap::new();
        let mut children = BTreeMap::<_, Vec<_>>::new();
        for row in store.session_conversations().map_err(SessionError::Store)? {
            if let Some(parent) = &row.parent {
                children
                    .entry(parent.clone())
                    .or_default()
                    .push(row.id.clone());
            }
            parents.insert(row.id, row.parent);
        }
        while let Some((id, parent)) = pending.pop() {
            validate_id(id.as_str(), "conversation")?;
            if parents.remove(&id) != Some(parent) {
                return Err(SessionError::Catalog {
                    detail: "missing, ambiguous or cyclic durable ownership".into(),
                });
            }
            drop(access(&id)?);
            if let Some(owned) = children.remove(&id) {
                pending.extend(owned.into_iter().map(|child| (child, Some(id.clone()))));
            }
        }
        Ok(())
    }
    pub(crate) fn ownership_nodes(&self) -> BTreeMap<SessionId, Vec<SessionNode>> {
        self.document
            .sessions
            .iter()
            .map(|(id, session)| (id.clone(), session.nodes.values().cloned().collect()))
            .collect()
    }

    pub(crate) fn retain_lifecycle(
        &mut self,
        guard: std::sync::Arc<crate::runtime::local_storage::ProductController>,
    ) {
        self.lifecycle = Some(guard);
    }

    /// Opens the native catalog when this product root already has one.
    ///
    /// This path never creates durable Session state. First-Session
    /// publication is an explicit operation performed only after the
    /// composition layer has validated the initial Session-local model.
    ///
    /// # Errors
    ///
    /// Returns [`SessionError`] when the catalog cannot be read or validated.
    pub fn open_existing(runtime_root: &Path) -> Result<Option<Self>, SessionError> {
        if !runtime_root.exists() {
            return Ok(None);
        }
        let root = crate::runtime::local_storage::ProductRoot::existing(runtime_root).map_err(
            |error| SessionError::Io {
                path: runtime_root.to_path_buf(),
                detail: error.to_string(),
            },
        )?;
        Self::read_under_guard(&root)
    }

    pub(crate) fn read_under_guard(
        guard: &crate::runtime::local_storage::ProductRoot,
    ) -> Result<Option<Self>, SessionError> {
        let root = guard.root().join("sessions");
        let path = guard
            .confined(&root.join("catalog.json"))
            .map_err(|error| SessionError::Io {
                path: root.clone(),
                detail: error.to_string(),
            })?;
        if !path.exists() {
            return Ok(None);
        }

        let bytes = fs::read(&path).map_err(|error| SessionError::Io {
            path: path.clone(),
            detail: error.to_string(),
        })?;
        let document = catalog_file::decode(&bytes, &path)?;
        let live_index = Arc::new(std::sync::RwLock::new(Arc::new(
            CatalogLiveIndex::from_document(&root, &document),
        )));
        Ok(Some(Self {
            identities: Arc::new(crate::runtime::identity::SystemUuidV7Generator),
            product: guard.clone(),
            root,
            path,
            node_observation_index: Arc::new(observation::node_index(&document)),
            live_index,
            published: Some(Arc::new(PublishedCatalog {
                generation: document.generation,
                bytes,
            })),
            document,
            lifecycle: None,
            #[cfg(test)]
            write_fault: Arc::new(Mutex::new(None)),
            #[cfg(test)]
            write_gate: None,
            #[cfg(test)]
            classification_gate: None,
            summary_invalidations: Arc::default(),
        }))
    }
}

/// A native Session-domain failure.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SessionError {
    /// The Session was logically deleted and cleanup is still pending.
    DeletingSession { session_id: SessionId },
    /// A concurrent settings publication won the compare-and-swap.
    StaleSettings { expected: u64, actual: u64 },
    /// A storage operation failed.
    Io { path: PathBuf, detail: String },
    /// The catalog publication outcome is explicit: either visibility was not
    /// crossed, or it was crossed but the final durability barrier was not
    /// proven.
    CatalogCommit { error: CatalogCommitError },
    /// Private cleanup failed; retain both the operation and cleanup diagnostics.
    PreparationCleanupPending {
        operation: Box<SessionError>,
        cleanup: Box<SessionError>,
    },
    /// The catalog or its graph is malformed.
    Catalog { detail: String },
    /// Durable conversation storage rejected a seed or validation read.
    Store(ConversationStoreError),
    /// Historical materialization or identity remapping rejected the source.
    Seed { detail: String },
    /// A requested Session does not exist.
    UnknownSession { session_id: SessionId },
    /// A requested node does not exist.
    UnknownNode {
        session_id: SessionId,
        node_id: SessionNodeId,
    },
    /// A requested user boundary does not exist in the selected revision.
    UnknownBoundary { message_id: MessageId },
    /// Session names are bounded non-empty metadata.
    InvalidName,
}

impl core::fmt::Display for SessionError {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        match self {
            Self::StaleSettings { expected, actual } => write!(
                f,
                "stale Session settings revision {expected}; current is {actual}"
            ),
            Self::Io { path, detail } => write!(f, "session storage {}: {detail}", path.display()),
            Self::CatalogCommit { error } => match error {
                CatalogCommitError::NotCommitted { path, detail } => write!(
                    f,
                    "session catalog publication did not commit at {}: {detail}",
                    path.display()
                ),
                CatalogCommitError::CommittedButDurabilityUncertain { path, detail } => write!(
                    f,
                    "session catalog visibility committed at {}, but durability is uncertain: {detail}",
                    path.display()
                ),
            },
            Self::PreparationCleanupPending { operation, cleanup } => write!(
                f,
                "{operation}; private preparation cleanup pending: {cleanup}"
            ),
            Self::Catalog { detail } => write!(f, "session catalog: {detail}"),
            Self::Store(error) => write!(f, "conversation seed: {error}"),
            Self::Seed { detail } => write!(f, "conversation seed: {detail}"),
            Self::DeletingSession { session_id } => {
                write!(f, "Session {session_id} is deleted with cleanup pending")
            }
            Self::UnknownSession { session_id } => write!(f, "unknown Session {session_id}"),
            Self::UnknownNode {
                session_id,
                node_id,
            } => {
                write!(f, "unknown node {node_id} in Session {session_id}")
            }
            Self::UnknownBoundary { message_id } => {
                write!(f, "unknown fork boundary user message {message_id}")
            }
            Self::InvalidName => {
                write!(
                    f,
                    "session name must be 1-{SESSION_NAME_LIMIT} characters after \
                     whitespace is collapsed"
                )
            }
        }
    }
}

impl std::error::Error for SessionError {}

impl From<CatalogCommitError> for SessionError {
    fn from(error: CatalogCommitError) -> Self {
        Self::CatalogCommit { error }
    }
}

impl SessionError {
    /// Whether this error crossed the catalog visibility commit point.
    #[must_use]
    pub fn committed(&self) -> bool {
        matches!(
            self,
            Self::CatalogCommit {
                error: CatalogCommitError::CommittedButDurabilityUncertain { .. }
            }
        )
    }
}

#[cfg(test)]
pub(crate) mod tests;

mod catalog_file;
