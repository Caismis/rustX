//! Two-phase Session deletion. Catalog rename is visibility; successful parent
//! fsync is durable authority. Only `CleanupWork` minted after that barrier can
//! remove private resources. Recovery republishes the SAME record before retry.
use super::catalog_commit::sync_directory;
use super::{
    CatalogCommitError, CatalogDocument, SessionCatalog, SessionError, SessionId, SessionNodeId,
    validate_id,
};
use crate::runtime::identity::ConversationId;
use crate::runtime::local_storage::{ConversationExclusion, ProductRoot};
use serde::{Deserialize, Serialize};
use std::collections::BTreeSet;
use std::fs::{self, File};
#[cfg(test)]
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::Arc;

/// Semantic allocation identity; paths are derived from the trusted product root.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub(crate) enum DeletionScope {
    /// One catalog node's private Conversation allocation.
    Node {
        node_id: SessionNodeId,
        conversation_id: ConversationId,
    },
    /// One durably owned descendant's private allocation.
    Child {
        conversation_id: ConversationId,
        parent_conversation: ConversationId,
    },
}
impl DeletionScope {
    pub(super) fn conversation(&self) -> &ConversationId {
        match self {
            Self::Node {
                conversation_id, ..
            }
            | Self::Child {
                conversation_id, ..
            } => conversation_id,
        }
    }
    fn path(&self, root: &ProductRoot, session: &SessionId) -> PathBuf {
        root.root()
            .join("sessions")
            .join(session.as_str())
            .join("conversations")
            .join(self.conversation().as_str())
    }
    fn allocation(&self, root: &ProductRoot, session: &SessionId) -> std::io::Result<PathBuf> {
        root.confined(&self.path(root, session))
    }
}
/// Finite presentation snapshot. Contains no guards or caller-authored paths.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct SessionDeletePreview {
    pub session_id: SessionId,
    pub name: Option<String>,
    pub target_revision: String,
    pub scopes: Vec<DeletionScope>,
}
/// Pre-commit safety rejection. No force path exists.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub(crate) enum DeletionBlocker {
    ResourceConflict,
    InvalidOwnership { detail: String },
}
/// Internal outcomes shared by catalog execution and recovery.
/// The frozen deletion workset is recovery authority, not public control-plane data.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "status", rename_all = "snake_case", deny_unknown_fields)]
pub(crate) enum SessionDeleteResult {
    Preview {
        preview: SessionDeletePreview,
    },
    Deleted {
        session_id: SessionId,
    },
    Stale {
        session_id: SessionId,
        actual_revision: String,
    },
    Blocked {
        session_id: SessionId,
        reason: DeletionBlocker,
    },
    CommittedCleanupPending {
        record: DeletionRecord,
        detail: Option<String>,
    },
    CommittedDurabilityUncertain {
        session_id: SessionId,
        detail: String,
    },
    NotFound {
        session_id: SessionId,
    },
}
/// Frozen authority exists only while cleanup is pending. Completion durably
/// removes this record; allocation high-water marks reserve native identities.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct DeletionRecord {
    pub session_id: SessionId,
    pub target_revision: String,
    pub scopes: Vec<DeletionScope>,
    pub upload_batches: Vec<UploadBatch>,
}

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct UploadBatch {
    pub workspace: super::uploads::UploadWorkspace,
    pub batch_id: String,
}

impl UploadBatch {
    fn has_owner(&self, document: &CatalogDocument) -> bool {
        document.sessions.values().any(|session| {
            session
                .uploads
                .allocations
                .get(&self.batch_id)
                .is_some_and(|allocation| allocation.workspace == self.workspace)
        })
    }
}
/// An owned cleanup capability. It never borrows a catalog or root snapshot.
#[derive(Debug)]
pub(crate) struct CleanupWork {
    root: ProductRoot,
    #[cfg(test)]
    pub(crate) cleanup_gate: Option<Arc<crate::runtime::conversation_runtime::Gate>>,
    pub(crate) record: DeletionRecord,
    _controller: Option<Arc<crate::runtime::local_storage::ProductController>>,
}
impl CleanupWork {
    /// Remove the frozen private allocations. The committed catalog record
    /// fences all new access; existing access must physically release each
    /// Conversation first. The shared Session workspace is never removed.
    pub(crate) async fn settle(self) -> std::io::Result<()> {
        #[cfg(test)]
        if let Some(gate) = self.cleanup_gate.clone() {
            tokio::task::spawn_blocking(move || gate.enter())
                .await
                .map_err(std::io::Error::other)?;
        }
        tokio::task::spawn_blocking(move || self.run_private_allocations())
            .await
            .map_err(std::io::Error::other)?
    }

    /// Synchronous private-allocation leaf used by the existing deletion tests.
    #[cfg(test)]
    pub(crate) fn run(&self) -> std::io::Result<()> {
        #[cfg(test)]
        if let Some(gate) = &self.cleanup_gate {
            gate.enter();
        }
        if !self.record.upload_batches.is_empty() {
            return Err(std::io::Error::other(
                "upload cleanup requires the machine Client",
            ));
        }
        self.run_private_allocations()
    }

    fn run_private_allocations(&self) -> std::io::Result<()> {
        let session = rustx_execution_protocol::SessionId::new(self.record.session_id.as_str());
        rustx_execution_server::RecoveryFence::require_session_settled(self.root.root(), &session)?;
        // Admission consults the catalog while holding ConversationAccess. Since
        // the record is durably authoritative, new normal access cannot enter.
        // Existing holders still exclude cleanup. Lock only one private unit at
        // a time; no root/catalog guard spans recursive filesystem operations.
        for scope in &self.record.scopes {
            let path = scope.allocation(&self.root, &self.record.session_id)?;
            let guard = match ConversationExclusion::acquire(&self.root, &path) {
                Ok(guard) => Some(guard),
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => None,
                Err(e) => return Err(e),
            };
            if let DeletionScope::Child {
                conversation_id, ..
            } = scope
            {
                // The short Unix socket is intentionally outside the private
                // allocation. Its native identity is frozen by the child scope.
                let socket = self.root.confined(
                    &crate::runtime::subagent::child_conversation_inspection_socket_path(
                        self.root.root(),
                        conversation_id,
                    ),
                )?;
                match fs::remove_file(socket) {
                    Ok(()) => {}
                    Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
                    Err(e) => return Err(e),
                }
                File::open(self.root.root())?.sync_all()?;
            }
            crate::tools::managed_output::storage::cleanup(
                self.root.root(),
                &path,
                scope.conversation(),
            )?;
            match fs::remove_dir_all(&path) {
                Ok(()) => {}
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
                Err(e) => return Err(e),
            }
            // Missing residue on retry still needs a barrier: an earlier unlink
            // may have been visible without surviving a machine crash.
            let mut parent = path.parent().expect("allocation parent");
            while !parent.exists() {
                parent = parent.parent().expect("product root exists");
            }
            File::open(parent)?.sync_all()?;
            drop(guard);
            #[cfg(test)]
            process_gate("cleanup_item");
        }
        let session = self.root.confined(
            &self
                .root
                .root()
                .join("sessions")
                .join(self.record.session_id.as_str()),
        )?;
        for name in ["store.sqlite-wal", "store.sqlite-shm", "store.sqlite"] {
            match fs::remove_file(self.root.confined(&session.join(name))?) {
                Ok(()) => {}
                Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
                Err(error) => return Err(error),
            }
        }
        let artifacts = self.root.confined(&session.join("artifacts"))?;
        match fs::remove_dir_all(artifacts) {
            Ok(()) => {}
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
            Err(error) => return Err(error),
        }
        if session.exists() {
            File::open(session)?.sync_all()?;
        }
        Ok(())
    }
}

impl SessionCatalog {
    pub(crate) fn confirm_catalog_durability(&self) -> std::io::Result<()> {
        File::open(&self.path)?.sync_all()?;
        sync_directory(&self.root)
    }
    fn existing_deletion(&self, id: &SessionId) -> Option<SessionDeleteResult> {
        self.document.deletions.get(id).map(|record| {
            if let Err(error) = self.confirm_catalog_durability() {
                return SessionDeleteResult::CommittedDurabilityUncertain {
                    session_id: record.session_id.clone(),
                    detail: error.to_string(),
                };
            }
            SessionDeleteResult::CommittedCleanupPending {
                record: record.clone(),
                detail: None,
            }
        })
    }
    #[allow(clippy::result_large_err)] // Preserve the typed deletion boundary result.
    fn preview_preflight(
        &self,
        id: &SessionId,
    ) -> Result<super::super::session_deletion::DeletionTargetSnapshot, SessionDeleteResult> {
        let blocked = |reason| SessionDeleteResult::Blocked {
            session_id: id.clone(),
            reason,
        };
        if let Some(result) = self.existing_deletion(id) {
            return Err(result);
        }
        if !self.document.sessions.contains_key(id) {
            return Err(SessionDeleteResult::NotFound {
                session_id: id.clone(),
            });
        }
        let preflight = self.inspect_deletion(id).map_err(|e| {
            blocked(if e.kind() == std::io::ErrorKind::WouldBlock {
                DeletionBlocker::ResourceConflict
            } else {
                DeletionBlocker::InvalidOwnership {
                    detail: e.to_string(),
                }
            })
        })?;
        Ok(preflight)
    }
    fn snapshot_preflight(
        &self,
        preflight: &super::super::session_deletion::DeletionTargetSnapshot,
    ) -> SessionDeletePreview {
        let scopes = preflight
            .conversations()
            .iter()
            .map(|c| {
                if let Some(parent) = &c.parent_conversation {
                    DeletionScope::Child {
                        conversation_id: c.conversation_id.clone(),
                        parent_conversation: parent.clone(),
                    }
                } else {
                    let node = preflight
                        .nodes()
                        .iter()
                        .find(|n| n.conversation_id == c.conversation_id)
                        .expect("preflight node authority");
                    DeletionScope::Node {
                        node_id: node.id.clone(),
                        conversation_id: c.conversation_id.clone(),
                    }
                }
            })
            .collect();
        SessionDeletePreview {
            session_id: preflight.session_id().clone(),
            name: self.document.sessions[preflight.session_id()].name.clone(),
            target_revision: {
                use sha2::{Digest, Sha256};
                let mut hash = Sha256::new();
                hash.update(preflight.ownership_revision());
                hash.update(
                    serde_json::to_vec(&self.document.sessions[preflight.session_id()].uploads)
                        .expect("upload metadata serializes"),
                );
                hash.finalize()
            }
            .iter()
            .fold(String::with_capacity(64), |mut text, b| {
                use std::fmt::Write;
                write!(&mut text, "{b:02x}").expect("write string");
                text
            }),
            scopes,
        }
    }
    /// Return a finite snapshot and release all exclusion before confirmation.
    #[must_use]
    pub(crate) fn delete_preview(&self, id: &SessionId) -> SessionDeleteResult {
        match self.preview_preflight(id) {
            Ok(preflight) => SessionDeleteResult::Preview {
                preview: self.snapshot_preflight(&preflight),
            },
            Err(result) => result,
        }
    }
    /// Fresh preflight, semantic validation and one coherent durable mutation.
    /// An error is strictly pre-visibility; post-visibility uncertainty is typed.
    pub(crate) fn commit_delete(
        &mut self,
        id: &SessionId,
        revision: &str,
    ) -> Result<Result<CleanupWork, SessionDeleteResult>, SessionError> {
        let preflight = match self.preview_preflight(id) {
            Ok(p) => p,
            Err(r) => return Ok(Err(r)),
        };
        let exclusion = match super::super::session_deletion::DeletionExclusion::acquire(
            self.product.root(),
            &preflight,
        ) {
            Ok(exclusion) => exclusion,
            Err(error) => {
                return Ok(Err(SessionDeleteResult::Blocked {
                    session_id: id.clone(),
                    reason: if error.kind() == std::io::ErrorKind::WouldBlock {
                        DeletionBlocker::ResourceConflict
                    } else {
                        DeletionBlocker::InvalidOwnership {
                            detail: error.to_string(),
                        }
                    },
                }));
            }
        };
        let preview = self.snapshot_preflight(&preflight);
        if preview.target_revision != revision {
            return Ok(Err(SessionDeleteResult::Stale {
                session_id: id.clone(),
                actual_revision: preview.target_revision,
            }));
        }
        let mut next = self.document.clone();
        let target = next.sessions.remove(id).expect("preflight Session");
        let upload_batches = target
            .uploads
            .allocations
            .into_iter()
            .filter(|(_, allocation)| allocation.state.owns_directory())
            .map(|(batch_id, allocation)| UploadBatch {
                workspace: allocation.workspace,
                batch_id,
            })
            .filter(|batch| !batch.has_owner(&next))
            .collect();
        let record = DeletionRecord {
            session_id: id.clone(),
            target_revision: preview.target_revision,
            scopes: preview.scopes,
            upload_batches,
        };
        next.deletions.insert(id.clone(), record.clone());
        // Preflight already holds the exclusive root snapshot. Do not reacquire
        // a shared mutation lock or release the snapshot before publication.
        match self.commit_under_ownership(next) {
            Ok(()) => {}
            Err(SessionError::CatalogCommit {
                error: CatalogCommitError::CommittedButDurabilityUncertain { detail, .. },
            }) => {
                return Ok(Err(SessionDeleteResult::CommittedDurabilityUncertain {
                    session_id: record.session_id,
                    detail,
                }));
            }
            Err(e) => return Err(e),
        }
        drop(exclusion);
        drop(preflight);
        #[cfg(test)]
        process_gate("logical_commit");
        Ok(Ok(CleanupWork {
            #[cfg(test)]
            cleanup_gate: None,
            root: self.product.clone(),
            record,
            _controller: self.lifecycle.clone(),
        }))
    }
    /// Republish the existing frozen authority to establish durability, including
    /// after an uncertain rename. Never call preflight or inspect a Conversation.
    #[allow(clippy::result_large_err)] // Preserve the typed deletion boundary result.
    pub(crate) fn recover_delete(
        &mut self,
        id: &SessionId,
    ) -> Result<CleanupWork, SessionDeleteResult> {
        let Some(record) = self.document.deletions.get(id).cloned() else {
            // Absence may be an unconfirmed final rename. Confirm the current
            // metadata before reporting it; never reconstruct a cleanup workset.
            if let Err(e) = self.confirm_catalog_durability() {
                return Err(SessionDeleteResult::CommittedDurabilityUncertain {
                    session_id: id.clone(),
                    detail: e.to_string(),
                });
            }
            return Err(SessionDeleteResult::NotFound {
                session_id: id.clone(),
            });
        };
        // Republish the frozen record before granting cleanup authority.
        if let Err(e) = self.commit(self.document.clone()) {
            return Err(SessionDeleteResult::CommittedDurabilityUncertain {
                session_id: record.session_id,
                detail: e.to_string(),
            });
        }
        Ok(CleanupWork {
            #[cfg(test)]
            cleanup_gate: None,
            root: self.product.clone(),
            record,
            _controller: self.lifecycle.clone(),
        })
    }
    pub(crate) fn finish_delete(
        &mut self,
        frozen: &DeletionRecord,
        cleanup: std::io::Result<()>,
    ) -> SessionDeleteResult {
        if !self.document.deletions.contains_key(&frozen.session_id) {
            // A competing retry already removed the authority. Confirm visible
            // absence before returning an absent result after an uncertain finish.
            if let Err(e) = self.commit(self.document.clone()) {
                return SessionDeleteResult::CommittedDurabilityUncertain {
                    session_id: frozen.session_id.clone(),
                    detail: e.to_string(),
                };
            }
            return SessionDeleteResult::NotFound {
                session_id: frozen.session_id.clone(),
            };
        }
        if let Err(e) = cleanup {
            return SessionDeleteResult::CommittedCleanupPending {
                record: frozen.clone(),
                detail: Some(e.to_string()),
            };
        }
        let mut next = self.document.clone();
        next.deletions.remove(&frozen.session_id);
        next.retired.sessions.insert(frozen.session_id.clone());
        for scope in &frozen.scopes {
            next.retired
                .conversations
                .insert(scope.conversation().clone());
            if let DeletionScope::Node { node_id, .. } = scope {
                next.retired.nodes.insert(node_id.clone());
            }
        }
        match self.commit(next) {
            Ok(()) => SessionDeleteResult::Deleted {
                session_id: frozen.session_id.clone(),
            },
            Err(SessionError::CatalogCommit {
                error: CatalogCommitError::CommittedButDurabilityUncertain { detail, .. },
            }) => SessionDeleteResult::CommittedDurabilityUncertain {
                session_id: frozen.session_id.clone(),
                detail,
            },
            Err(e) => SessionDeleteResult::CommittedCleanupPending {
                record: frozen.clone(),
                detail: Some(e.to_string()),
            },
        }
    }
    #[cfg(test)]
    pub(crate) fn pending_deletion_ids(&self) -> Vec<SessionId> {
        self.document.deletions.keys().cloned().collect()
    }
    // Test driver of the same startup boundary; production runs owned work in
    // composition or the supervisor, never inside a catalog mutation method.
    #[cfg(test)]
    pub(crate) fn recover_deletions(&mut self) -> Vec<SessionDeleteResult> {
        let ids: Vec<_> = self.document.deletions.keys().cloned().collect();
        ids.into_iter()
            .map(|id| match self.recover_delete(&id) {
                Ok(work) => {
                    let result = work.run();
                    self.finish_delete(&work.record, result)
                }
                Err(result) => result,
            })
            .collect()
    }
    pub(super) fn reject_pending_identity(
        &self,
        session: &SessionId,
        node: &SessionNodeId,
        conversation: &ConversationId,
    ) -> Result<(), SessionError> {
        if self.document.deletions.contains_key(session)
            || self.document.deletions.values().any(|r| {
                r.scopes.iter().any(|s| {
                    s.conversation() == conversation
                        || matches!(s, DeletionScope::Node { node_id, .. } if node_id == node)
                })
            })
        {
            return Err(SessionError::Catalog {
                detail: "pending deletion identity cannot be reused".into(),
            });
        }
        Ok(())
    }
    pub(crate) fn conversation_is_deleted(&self, conversation: &ConversationId) -> bool {
        self.document.deletions.values().any(|record| {
            record
                .scopes
                .iter()
                .any(|scope| scope.conversation() == conversation)
        })
    }
    /// Storage admission uses the same catalog authority, under the existing
    /// allocation exclusion protocol. Residual files never grant normal access.
    pub(crate) fn check_allocation_live(
        root: &ProductRoot,
        allocation: &Path,
    ) -> std::io::Result<()> {
        let Some(catalog) = Self::read_under_guard(root).map_err(std::io::Error::other)? else {
            return Ok(());
        };
        // Recognize native placement only to reject reused identities, never
        // to discover ownership. Pending identities cannot evade exclusion by
        // moving from a node allocation to a child allocation (or vice versa).
        let components: Vec<_> = allocation
            .strip_prefix(root.root())
            .map_err(std::io::Error::other)?
            .iter()
            .collect();
        let (session, conversation) = match components.as_slice() {
            [kind, session, conversations, conversation, ..]
                if *kind == "sessions" && *conversations == "conversations" =>
            {
                (Some(*session), Some(*conversation))
            }
            _ => (None, None),
        };
        let retired_session = session
            .and_then(|value| value.to_str())
            .is_some_and(|value| {
                catalog
                    .document
                    .retired
                    .sessions
                    .iter()
                    .any(|id| id.as_str() == value)
            });
        let retired_conversation =
            conversation
                .and_then(|value| value.to_str())
                .is_some_and(|value| {
                    catalog
                        .document
                        .retired
                        .conversations
                        .iter()
                        .any(|id| id.as_str() == value)
                });
        if retired_session || retired_conversation {
            return Err(std::io::Error::new(
                std::io::ErrorKind::NotFound,
                "native allocation is no longer live",
            ));
        }
        for record in catalog.document.deletions.values() {
            for scope in &record.scopes {
                if session == Some(std::ffi::OsStr::new(record.session_id.as_str()))
                    || conversation == Some(std::ffi::OsStr::new(scope.conversation().as_str()))
                    || allocation.starts_with(scope.path(root, &record.session_id))
                {
                    return Err(std::io::Error::new(
                        std::io::ErrorKind::NotFound,
                        "Conversation identity is deleted",
                    ));
                }
            }
        }
        Ok(())
    }
}

#[allow(clippy::too_many_lines)] // Validate the complete frozen ownership record together.
pub(super) fn validate_records(document: &CatalogDocument) -> Result<(), SessionError> {
    let invalid = || SessionError::Catalog {
        detail: "invalid or reused deletion identity".into(),
    };
    let mut conversations = BTreeSet::new();
    let mut nodes = BTreeSet::new();
    let mut batches = BTreeSet::new();
    for (id, record) in &document.deletions {
        validate_id(id.as_str(), "deleted session")?;
        for batch in &record.upload_batches {
            if !rustx_execution_protocol::machine::valid_upload_batch_id(&batch.batch_id)
                || super::uploads::validate_workspace(&batch.workspace.path).is_err()
                || !batches.insert(batch)
                || batch.has_owner(document)
            {
                return Err(invalid());
            }
        }
        if *id != record.session_id
            || document.sessions.contains_key(id)
            || record.scopes.is_empty()
            || record.target_revision.len() != 64
            || !record
                .target_revision
                .bytes()
                .all(|b| b.is_ascii_hexdigit())
        {
            return Err(invalid());
        }
        let owned: BTreeSet<_> = record
            .scopes
            .iter()
            .map(DeletionScope::conversation)
            .collect();
        for scope in &record.scopes {
            // Every child chain must terminate at a frozen catalog node. The
            // persisted authority must not encode a detached cycle or root.
            let mut current = scope;
            let mut seen = BTreeSet::new();
            while let DeletionScope::Child {
                parent_conversation,
                ..
            } = current
            {
                if !seen.insert(current.conversation()) {
                    return Err(invalid());
                }
                current = record
                    .scopes
                    .iter()
                    .find(|candidate| candidate.conversation() == parent_conversation)
                    .ok_or_else(invalid)?;
            }
            validate_id(scope.conversation().as_str(), "deleted conversation")?;
            if !conversations.insert(scope.conversation()) {
                return Err(invalid());
            }
            match scope {
                DeletionScope::Node { node_id, .. } => {
                    validate_id(node_id.as_str(), "deleted node")?;
                    if !nodes.insert(node_id) {
                        return Err(invalid());
                    }
                }
                DeletionScope::Child {
                    parent_conversation,
                    ..
                } => {
                    if !owned.contains(parent_conversation) {
                        return Err(invalid());
                    }
                }
            }
        }
    }
    for session in document.sessions.values() {
        for node in session.nodes.values() {
            if nodes.contains(&node.id) || conversations.contains(&node.conversation_id) {
                return Err(invalid());
            }
        }
    }
    Ok(())
}

#[cfg(test)]
fn process_gate(boundary: &str) {
    use std::io::Read;
    if std::env::var("RUSTX_255_GATE").as_deref() == Ok(boundary) {
        println!("DELETE_GATE:{boundary}");
        std::io::stdout().flush().unwrap();
        std::io::stdin().read_exact(&mut [0]).unwrap();
    }
}
