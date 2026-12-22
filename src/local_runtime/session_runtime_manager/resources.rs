use super::{RuntimeManagerError, SessionRuntimeManager, error};
use crate::local_runtime::{
    environment::workspaces::WorkspaceKind,
    fleet::{self, SpawnOrigin},
    session::{SessionId, deletion::SessionDeleteResult},
};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

const PAGE_SIZE: usize = 50;

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct ResourcePage {
    pub items: Vec<ResourceRow>,
    pub next: Option<String>,
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct ResourceRow {
    pub kind: ResourceKind,
    pub id: String,
    pub name: String,
    pub workspace_id: Option<String>,
    pub origin: Option<SpawnOrigin>,
    pub current_fleet_id: Option<String>,
    pub blocked: Option<String>,
    pub revision: Option<String>,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum ResourceKind {
    Session,
    Workspace,
}

impl SessionRuntimeManager {
    pub(crate) async fn resource_page(
        &self,
        after: Option<String>,
    ) -> Result<ResourcePage, RuntimeManagerError> {
        let manager = self.clone();
        tokio::task::spawn_blocking(move || manager.read_resource_page(after.as_deref()))
            .await
            .map_err(error)?
    }

    fn read_resource_page(&self, after: Option<&str>) -> Result<ResourcePage, RuntimeManagerError> {
        let (session_after, workspace_after) = match after {
            None => (None, None),
            Some(cursor) => match cursor.split_once(':') {
                Some(("session", id)) => (Some(SessionId::parse(id).map_err(error)?), None),
                Some(("workspace", id)) => (None, Some(uuid::Uuid::parse_str(id).map_err(error)?)),
                _ => return Err(error("Invalid resource cursor")),
            },
        };
        let catalog = self.sessions.catalog.blocking_lock().clone();
        let mut items = Vec::new();
        if workspace_after.is_none() {
            let memberships = fleet::current_fleets(&catalog.product).map_err(error)?;
            for (id, name) in catalog
                .resource_sessions()
                .filter(|(id, _)| session_after.as_ref().is_none_or(|after| *id > after))
                .take(PAGE_SIZE + 1)
            {
                let current_fleet_id = memberships.get(id.as_str()).cloned();
                let busy = {
                    let state = self.registry.0.lock().expect("registry mutex");
                    Self::cleanup_busy(&state, id) || self.execution.session_execution_busy(id)
                };
                let (blocked, revision) = if current_fleet_id.is_some() {
                    (Some("Remove the Session from its Fleet first".into()), None)
                } else if busy {
                    (Some("Session is resident or busy".into()), None)
                } else {
                    match catalog.delete_preview(id) {
                        SessionDeleteResult::Preview { preview } => {
                            (None, Some(preview.target_revision))
                        }
                        _ => (Some("Session deletion is blocked".into()), None),
                    }
                };
                items.push(ResourceRow {
                    kind: ResourceKind::Session,
                    id: id.to_string(),
                    name: name.into(),
                    workspace_id: catalog.workspace_id(id).map(|id| id.to_string()),
                    origin: catalog.spawn_origin(id).cloned(),
                    current_fleet_id,
                    blocked,
                    revision,
                });
            }
        }
        if items.len() <= PAGE_SIZE {
            let mut workspaces = self.list_workspaces().map_err(error)?;
            workspaces.sort_by_key(|row| row.id);
            for row in workspaces
                .iter()
                .filter(|row| {
                    row.kind == WorkspaceKind::Managed
                        && workspace_after.is_none_or(|after| row.id > after)
                })
                .take(PAGE_SIZE + 1 - items.len())
            {
                let blocked = if row.removing {
                    Some("Workspace removal is in progress".into())
                } else if workspaces
                    .iter()
                    .any(|other| other.id != row.id && other.path.starts_with(&row.path))
                {
                    Some("Workspace contains a registration".into())
                } else {
                    self.require_unused_workspace(&catalog, row)
                        .err()
                        .map(|e| e.to_string())
                };
                items.push(ResourceRow {
                    kind: ResourceKind::Workspace,
                    id: row.id.to_string(),
                    name: row.display_name.clone(),
                    workspace_id: Some(row.id.to_string()),
                    origin: row.origin.clone(),
                    current_fleet_id: None,
                    blocked,
                    revision: None,
                });
            }
        }
        let next = (items.len() > PAGE_SIZE).then(|| {
            items.truncate(PAGE_SIZE);
            let last = &items[PAGE_SIZE - 1];
            match last.kind {
                ResourceKind::Session => format!("session:{}", last.id),
                ResourceKind::Workspace => format!("workspace:{}", last.id),
            }
        });
        Ok(ResourcePage { items, next })
    }
}
