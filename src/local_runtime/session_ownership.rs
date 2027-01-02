//! Native Session/Conversation ownership facts shared by inspection and deletion.
//! One global identity map, derived only under the product ownership freeze.
use std::collections::{BTreeMap, VecDeque};
use std::path::PathBuf;

use super::session::{SessionCatalog, SessionId, SessionNode};
use crate::runtime::identity::{AgentId, ConversationId};
use crate::runtime::local_storage::{OwnershipSnapshot, ProductRoot};
use rustx_session::SessionReader;
use rustx_session::sqlite::archive::SessionConversation;

/// A lineage and its exclusive private allocation, never a workspace allocation.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OwnedConversation {
    pub conversation_id: ConversationId,
    pub parent_conversation: Option<ConversationId>,
    pub private_root: PathBuf,
    pub database: PathBuf,
    pub inspection_socket: Option<PathBuf>,
}

#[derive(Debug)]
pub(crate) enum OwnershipInspectionError {
    Invalid,
    DeletedConversation,
    ConversationUnavailable { descendant: bool },
    Cancelled,
    UnknownSession,
}
impl std::fmt::Display for OwnershipInspectionError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            Self::Invalid => "invalid or ambiguous durable Conversation ownership",
            Self::DeletedConversation => {
                "live ownership references a deleted Conversation identity"
            }
            Self::ConversationUnavailable { descendant: true } => {
                "required descendant ownership history unavailable"
            }
            Self::ConversationUnavailable { descendant: false } => {
                "required Conversation ownership history unavailable"
            }
            Self::Cancelled => "ownership inspection cancelled",
            Self::UnknownSession => "unknown Session",
        })
    }
}
impl std::error::Error for OwnershipInspectionError {}
use OwnershipInspectionError as Error;

pub(crate) struct SelectedSessionOwnership {
    pub(crate) nodes: Vec<SessionNode>,
    pub(crate) conversations: Vec<OwnedConversation>,
}

pub(crate) struct SessionOwnership {
    nodes: BTreeMap<SessionId, Vec<SessionNode>>,
    conversations: BTreeMap<ConversationId, (SessionId, OwnedConversation)>,
}
struct SessionDirectory {
    parents: BTreeMap<ConversationId, Option<ConversationId>>,
    children: BTreeMap<ConversationId, Vec<(ConversationId, AgentId)>>,
}

impl SessionDirectory {
    fn from_rows(rows: Vec<SessionConversation>) -> Result<Self, Error> {
        let mut directory = Self {
            parents: BTreeMap::new(),
            children: BTreeMap::new(),
        };
        for row in rows {
            match (&row.parent, row.agent) {
                (Some(parent), Some(agent)) => directory
                    .children
                    .entry(parent.clone())
                    .or_default()
                    .push((row.id.clone(), agent)),
                (None, None) => {}
                _ => return Err(Error::Invalid),
            }
            directory.parents.insert(row.id, row.parent);
        }
        Ok(directory)
    }
}

impl SessionOwnership {
    pub(crate) fn inspect(
        root: &ProductRoot,
        freeze: &OwnershipSnapshot,
        catalog: &SessionCatalog,
        check: impl Fn() -> std::io::Result<()>,
    ) -> Result<Self, Error> {
        Self::inspect_with_directories(root, freeze, catalog, None, check)
    }

    pub(crate) fn inspect_with_directories(
        root: &ProductRoot,
        _freeze: &OwnershipSnapshot,
        catalog: &SessionCatalog,
        preloaded: Option<&BTreeMap<SessionId, Vec<SessionConversation>>>,
        check: impl Fn() -> std::io::Result<()>,
    ) -> Result<Self, Error> {
        let nodes = catalog.ownership_nodes().map_err(|_| Error::Invalid)?;
        let mut pending = VecDeque::new();
        let mut directories = BTreeMap::new();
        for (session, roots) in &nodes {
            for node in roots {
                pending.push_back((session.clone(), node.conversation_id.clone(), None));
            }
            if roots.is_empty() {
                continue;
            }
            check().map_err(|_| Error::Cancelled)?;
            if let Some(rows) = preloaded.and_then(|map| map.get(session)) {
                directories.insert(session.clone(), SessionDirectory::from_rows(rows.clone())?);
                continue;
            }
            let path = root
                .confined(&catalog.database_path(session))
                .map_err(|_| Error::Invalid)?;
            if let Ok(rows) = SessionReader::read_session_conversations(&path) {
                directories.insert(session.clone(), SessionDirectory::from_rows(rows)?);
            }
        }
        let mut conversations = BTreeMap::new();
        let mut agent_owners = BTreeMap::new();
        let mut unavailable = None;
        while let Some((owner, id, parent)) = pending.pop_front() {
            check().map_err(|_| Error::Cancelled)?;
            safe_identity(&id)?;
            if catalog.conversation_is_deleted(&id) {
                return Err(Error::DeletedConversation);
            }
            if conversations.contains_key(&id) {
                return Err(Error::Invalid);
            }
            let descendant = parent.is_some();
            let database = root
                .confined(&catalog.database_path(&owner))
                .map_err(|_| Error::Invalid)?;
            let private_root = root
                .confined(&catalog.allocation_path(&owner, &id))
                .map_err(|_| Error::Invalid)?;
            let inspection_socket = if descendant {
                Some(
                    root.confined(
                        &crate::runtime::subagent::child_conversation_inspection_socket_path(
                            root.root(),
                            &id,
                        ),
                    )
                    .map_err(|_| Error::Invalid)?,
                )
            } else {
                None
            };
            conversations.insert(
                id.clone(),
                (
                    owner.clone(),
                    OwnedConversation {
                        conversation_id: id.clone(),
                        parent_conversation: parent.clone(),
                        private_root: private_root.clone(),
                        database: database.clone(),
                        inspection_socket,
                    },
                ),
            );
            let Some(directory) = directories.get(&owner) else {
                unavailable.get_or_insert(Error::ConversationUnavailable { descendant });
                continue;
            };
            match directory.parents.get(&id) {
                Some(stored) if *stored != parent => return Err(Error::Invalid),
                Some(_) if private_root.is_dir() => {
                    crate::tools::managed_output::storage::ownership_revision(&private_root, &id)
                        .map_err(|_| Error::Invalid)?;
                }
                _ => {
                    unavailable.get_or_insert(Error::ConversationUnavailable { descendant });
                }
            }
            for (child, agent) in directory.children.get(&id).into_iter().flatten() {
                check().map_err(|_| Error::Cancelled)?;
                if agent_owners
                    .insert(agent.clone(), (id.clone(), child.clone()))
                    .is_some()
                {
                    return Err(Error::Invalid);
                }
                pending.push_back((owner.clone(), child.clone(), Some(id.clone())));
            }
        }
        if let Some(error) = unavailable {
            return Err(error);
        }
        Ok(Self {
            nodes,
            conversations,
        })
    }

    pub(crate) fn select(mut self, session: &SessionId) -> Result<SelectedSessionOwnership, Error> {
        Ok(SelectedSessionOwnership {
            nodes: self.nodes.remove(session).ok_or(Error::UnknownSession)?,
            conversations: self
                .conversations
                .into_values()
                .filter_map(|(owner, conversation)| (owner == *session).then_some(conversation))
                .collect(),
        })
    }
}

/// Resolve a Conversation's owning Session through the same global ownership
/// facts, never orphan files. Only the deletion regressions read it.
#[cfg(test)]
pub(crate) fn conversation_owner(
    root: &std::path::Path,
    target: &ConversationId,
) -> std::io::Result<SessionId> {
    let root = ProductRoot::existing(root)?;
    let freeze = root.freeze_ownership()?;
    let catalog = SessionCatalog::read_under_guard(&root)
        .map_err(std::io::Error::other)?
        .ok_or_else(|| std::io::Error::other("unknown Session catalog"))?;
    let ownership = SessionOwnership::inspect(&root, &freeze, &catalog, || Ok(()))
        .map_err(std::io::Error::other)?;
    ownership
        .conversations
        .get(target)
        .map(|(owner, _)| owner.clone())
        .ok_or_else(|| {
            std::io::Error::new(
                std::io::ErrorKind::NotFound,
                "Conversation has no durable Session owner",
            )
        })
}

fn safe_identity(id: &ConversationId) -> Result<(), Error> {
    let value = id.as_str();
    if value.is_empty()
        || value == "."
        || value == ".."
        || value.contains(['/', '\\'])
        || value.chars().any(char::is_control)
    {
        return Err(Error::Invalid);
    }
    Ok(())
}
