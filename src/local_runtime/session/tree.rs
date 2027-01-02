//! The directory names each Session by its original node. Selection, branches
//! and thread edits belong to that Session's SQLite transaction.
use super::{
    CatalogDocument, PersistedSession, SessionCatalog, SessionError, SessionId, SessionNode,
    SessionNodeId, creation,
};
use rustx_session::{
    Session,
    sqlite::tree::{TreeHead, TreeUpdate},
};
use serde::{Deserialize, Serialize};
use std::{path::Path, sync::Arc};

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(from = "SessionNodeId", into = "SessionNodeId")]
pub(super) struct SessionTree {
    pub root: SessionNodeId,
    pub active_node: SessionNodeId,
    pub revision: u64,
    pub unavailable: Option<rustx_session::StoreError>,
    pub nodes: imbl::OrdMap<SessionNodeId, SessionNode>,
}

impl From<SessionNodeId> for SessionTree {
    fn from(root: SessionNodeId) -> Self {
        Self {
            active_node: root.clone(),
            root,
            revision: 0,
            unavailable: None,
            nodes: imbl::OrdMap::new(),
        }
    }
}

impl From<SessionTree> for SessionNodeId {
    fn from(tree: SessionTree) -> Self {
        tree.root
    }
}

impl SessionTree {
    pub(super) fn require_loaded(&self) -> Result<(), SessionError> {
        if let Some(error) = &self.unavailable {
            return Err(SessionError::Store(error.clone()));
        }
        Ok(())
    }

    pub(super) fn new(node: SessionNode) -> Self {
        let mut tree = Self::from(node.id.clone());
        tree.nodes.insert(node.id.clone(), node);
        tree
    }
}

impl CatalogDocument {
    pub(super) fn load_trees(
        &mut self,
        root: &Path,
        guard: &crate::runtime::local_storage::ProductRoot,
        load: fn(
            &Path,
            &SessionId,
        ) -> Result<
            rustx_session::sqlite::tree::StoredTree<SessionNode>,
            rustx_session::StoreError,
        >,
    ) -> Result<
        std::collections::BTreeMap<SessionId, Vec<rustx_session::sqlite::archive::SessionConversation>>,
        SessionError,
    > {
        let mut directories = std::collections::BTreeMap::new();
        for id in self.sessions.keys().cloned().collect::<Vec<_>>() {
            let path = creation::session_database_path(root, &id);
            let path = guard.confined(&path).map_err(|e| SessionError::Io {
                path,
                detail: e.to_string(),
            })?;
            let session = self.sessions.get_mut(&id).expect("registered session");
            let tree = &mut session.tree;
            let stored = match load(&path, &id) {
                Ok(stored) => stored,
                Err(error @ rustx_session::StoreError::UnsupportedFormat(_)) => {
                    return Err(SessionError::Store(error));
                }
                Err(error) => {
                    tracing::warn!(%id,%error,"Session storage is unavailable");
                    tree.unavailable = Some(error);
                    continue;
                }
            };
            for node in stored.nodes {
                self.next_node_ordinal = self
                    .next_node_ordinal
                    .max(creation::next_ordinal(node.ordinal)?);
                if tree.nodes.insert(node.id.clone(), node).is_some() {
                    return Err(SessionError::Catalog {
                        detail: "duplicate session node".into(),
                    });
                }
            }
            if tree
                .nodes
                .get(&tree.root)
                .is_none_or(|node| node.parent.is_some())
            {
                return Err(SessionError::Catalog {
                    detail: "missing session root".into(),
                });
            }
            tree.active_node = stored.head.active;
            tree.revision = stored.head.revision;
            session.ownership_generation = stored.head.ownership_generation;
            session.updated_at = session.updated_at.max(stored.head.selected_at);
            session.last_prompt_at = stored.activity;
            directories.insert(id, stored.conversations);
        }
        Ok(directories)
    }
}

impl PersistedSession {
    fn head(&self) -> TreeHead {
        TreeHead {
            revision: self.tree.revision,
            ownership_generation: self.ownership_generation,
            active: self.tree.active_node.clone(),
            selected_at: self.updated_at,
        }
    }

    pub(super) fn install_tree(&self, path: &Path) -> Result<(), SessionError> {
        let store = Session::open_bound_existing(
            self.tree.nodes[&self.tree.root].conversation_id.clone(),
            path,
            rusqlite::OpenFlags::SQLITE_OPEN_READ_WRITE,
        )
        .map_err(SessionError::Store)?;
        let update = TreeUpdate::new(self.id.clone(), self.head(), &self.tree.nodes)
            .map_err(SessionError::Store)?;
        store
            .publish_tree(update, None)
            .map_err(SessionError::Store)?;
        Ok(())
    }
}

impl SessionCatalog {
    pub(super) fn save_selection(
        &mut self,
        id: &SessionId,
        next: CatalogDocument,
        edited: Option<&SessionNodeId>,
    ) -> Result<(), SessionError> {
        let session = &self.document.sessions[id];
        let active = &session.tree.nodes[&session.tree.active_node];
        let store = Session::open_bound_existing(
            active.conversation_id.clone(),
            &self.database_path(id),
            rusqlite::OpenFlags::SQLITE_OPEN_READ_WRITE,
        )
        .map_err(SessionError::Store)?;
        self.commit_tree(id, next, edited, |update| {
            store
                .publish_tree(update, None)
                .map(|_| ())
                .map_err(SessionError::Store)
        })
    }

    pub(super) fn commit_tree<T>(
        &mut self,
        id: &SessionId,
        mut next: CatalogDocument,
        changed: Option<&SessionNodeId>,
        save: impl FnOnce(TreeUpdate) -> Result<T, SessionError>,
    ) -> Result<T, SessionError> {
        let _ownership = self
            .product
            .ownership_mutation()
            .map_err(|e| SessionError::Catalog {
                detail: e.to_string(),
            })?;
        let mut committed_generation = self
            .publication
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        next.advance_generation(self.document.generation, *committed_generation)?;
        let current = &self.document.sessions[id];
        let session = next.sessions.get_mut(id).expect("admitted Session");
        let old = &current.tree.nodes[&current.tree.active_node];
        let active = &session.tree.nodes[&session.tree.active_node];
        let retired = old.id != active.id || old.archived != active.archived;
        if retired {
            session.ownership_generation = creation::next_ordinal(current.ownership_generation)?;
        }
        session.tree.revision = creation::next_ordinal(session.tree.revision)?;
        let update = TreeUpdate::new(
            id.clone(),
            session.head(),
            changed.map(|key| (key, &session.tree.nodes[key])),
        )
        .map_err(SessionError::Store)?;
        let result = save(update)?;
        *committed_generation = next.generation;
        let mut index = self
            .live_index
            .write()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let live = Arc::make_mut(&mut index)
            .live_sessions
            .get_mut(id)
            .expect("admitted Session");
        if let Some(key) = changed
            && !current.tree.nodes.contains_key(key)
        {
            live.conversation_to_node
                .insert(session.tree.nodes[key].conversation_id.clone(), key.clone());
            Arc::make_mut(&mut self.node_observation_index)
                .get_mut(id)
                .expect("session index")
                .push(key.clone());
        }
        live.active_node.clone_from(&active.id);
        live.active_conversation_id
            .clone_from(&active.conversation_id);
        live.active_archived = active.archived;
        live.ownership_generation = session.ownership_generation;
        if retired {
            self.summary_invalidations
                .retire_ownership(id, current.ownership_generation);
        }
        self.document = next;
        Ok(result)
    }
}
