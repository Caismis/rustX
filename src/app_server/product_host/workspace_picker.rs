//! Management RPCs on the authenticated Product Host transport.

use crate::app_server::{RequestLane, host::AppServerHost, transport::MAX_MESSAGE_BYTES};
use crate::local_runtime::{
    configuration::settings::SourceMutation, environment::workspaces::WorkspaceRegistration,
};
use futures_util::{SinkExt, StreamExt};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::{io, path::PathBuf};
use tokio_tungstenite::{WebSocketStream, tungstenite::Message};
use tokio_util::sync::CancellationToken;
use uuid::Uuid;

pub(crate) const PATH: &str = "/product-host/workspace-picker";
pub(crate) const SUBPROTOCOL: &str = "rustx.product-host.workspace-picker.v1";

#[derive(Deserialize)]
#[serde(tag = "operation", rename_all = "kebab-case", deny_unknown_fields)]
enum Request {
    BrowseInfo,
    ListDirectory {
        path: PathBuf,
        filter: Option<String>,
    },
    CreateDirectory {
        parent: PathBuf,
        name: String,
    },
    ListWorkspaces,
    Register {
        path: PathBuf,
        display_name: Option<String>,
    },
    Remove {
        workspace_id: Uuid,
    },
    ReadSettings {
        workspace_id: Uuid,
    },
    WriteSettings {
        workspace_id: Uuid,
        expected_revision: String,
        mutation: Box<SourceMutation>,
    },
}

#[derive(Serialize)]
struct Workspace {
    id: Uuid,
    path: PathBuf,
    display_name: String,
}

impl From<WorkspaceRegistration> for Workspace {
    fn from(row: WorkspaceRegistration) -> Self {
        Self {
            id: row.id,
            path: row.path,
            display_name: row.display_name,
        }
    }
}

#[derive(Serialize)]
struct Failure {
    code: &'static str,
    message: String,
}

impl From<io::Error> for Failure {
    fn from(error: io::Error) -> Self {
        let code = match error.kind() {
            io::ErrorKind::InvalidInput | io::ErrorKind::InvalidData => "invalid",
            io::ErrorKind::NotFound => "not-found",
            io::ErrorKind::NotADirectory => "not-a-directory",
            io::ErrorKind::AlreadyExists => "already-exists",
            io::ErrorKind::PermissionDenied => "permission-denied",
            io::ErrorKind::WouldBlock => "busy",
            io::ErrorKind::Interrupted => "cancelled",
            _ => "unavailable",
        };
        Self {
            code,
            message: error.to_string(),
        }
    }
}

impl From<serde_json::Error> for Failure {
    fn from(error: serde_json::Error) -> Self {
        io::Error::other(error).into()
    }
}

async fn manage(
    host: &AppServerHost,
    request: Request,
    cancelled: CancellationToken,
) -> Result<Value, Failure> {
    let _operation = host
        .admit_request(RequestLane::Ordinary, |owner| owner)
        .map_err(|_| {
            io::Error::new(
                io::ErrorKind::WouldBlock,
                "workspace management unavailable",
            )
        })?;
    if cancelled.is_cancelled() {
        return Err(io::Error::from(io::ErrorKind::Interrupted).into());
    }
    let manager = host.manager();
    Ok(match request {
        Request::BrowseInfo => serde_json::to_value(manager.workspace_browse_info().await?)?,
        Request::ListDirectory { path, filter } => {
            serde_json::to_value(manager.browse_workspace_directory(path, filter).await?)?
        }
        Request::CreateDirectory { parent, name } => {
            serde_json::to_value(manager.create_workspace_directory(parent, name).await?)?
        }
        Request::ListWorkspaces => serde_json::to_value(
            manager
                .list_workspaces()?
                .into_iter()
                .map(Workspace::from)
                .collect::<Vec<_>>(),
        )?,
        Request::Register { path, display_name } => serde_json::to_value(Workspace::from(
            manager.register_workspace(path, display_name).await?,
        ))?,
        Request::Remove { workspace_id } => {
            manager.remove_workspace(workspace_id).await?;
            Value::Null
        }
        Request::ReadSettings { workspace_id } => {
            let settings = manager
                .read_registered_workspace_settings(workspace_id)
                .await
                .map_err(settings_error)?;
            serde_json::to_value(settings)?
        }
        Request::WriteSettings {
            workspace_id,
            expected_revision,
            mutation,
        } => {
            let receipt = manager
                .write_registered_workspace_settings(workspace_id, expected_revision, *mutation)
                .await
                .map_err(settings_error)?;
            serde_json::json!({"revision": receipt.revision, "configuration_revision": receipt.configuration_revision})
        }
    })
}

fn settings_error(
    error: crate::local_runtime::session_runtime_manager::SourceSettingsError,
) -> Failure {
    use crate::local_runtime::configuration::settings::SettingsError;
    use crate::local_runtime::session_runtime_manager::SourceSettingsError;
    match error {
        SourceSettingsError::Source(SettingsError::Io(error)) => error.into(),
        SourceSettingsError::Source(SettingsError::Conflict { .. }) => Failure {
            code: "source_conflict",
            message: "workspace settings revision changed".into(),
        },
        SourceSettingsError::Source(SettingsError::Invalid) => Failure {
            code: "invalid",
            message: "invalid workspace edit".into(),
        },
        SourceSettingsError::Source(SettingsError::Committed) => Failure {
            code: "committed_durability_uncertain",
            message: "workspace edit commitment is unconfirmed".into(),
        },
        SourceSettingsError::Source(_) => Failure {
            code: "unavailable",
            message: "workspace settings are unavailable".into(),
        },
    }
}

pub(crate) async fn serve<S>(
    mut socket: WebSocketStream<S>,
    host: AppServerHost,
    authority: CancellationToken,
    shutdown: CancellationToken,
) -> io::Result<()>
where
    S: tokio::io::AsyncRead + tokio::io::AsyncWrite + Unpin + Send,
{
    use crate::app_server::transport::websocket::HANDSHAKE_TIMEOUT;
    let message = tokio::select! {
        () = shutdown.cancelled() => return Ok(()),
        () = authority.cancelled() => return Ok(()),
        message = tokio::time::timeout(HANDSHAKE_TIMEOUT, socket.next()) => message?,
    };
    let Some(Ok(Message::Text(text))) = message else {
        return Err(io::Error::other("Expected a workspace management request"));
    };
    let request = serde_json::from_str(&text).map_err(io::Error::other)?;
    let cancelled = CancellationToken::new();
    let work = manage(&host, request, cancelled.clone());
    tokio::pin!(work);
    let result = tokio::select! {
        biased;
        () = shutdown.cancelled() => None,
        () = authority.cancelled() => None,
        _ = socket.next() => None,
        result = &mut work => Some(result),
    };
    let Some(result) = result else {
        cancelled.cancel();
        // Finish a dispatched request exactly once. Closing the picker does
        // not close the environment or interrupt a committed operation.
        let _ = work.await;
        return Ok(());
    };
    let mut response = serde_json::to_string(&result).map_err(io::Error::other)?;
    if response.len() > MAX_MESSAGE_BYTES {
        response = r#"{"Err":{"code":"unavailable","message":"Workspace response exceeds the response limit"}}"#.into();
    }
    tokio::time::timeout(
        HANDSHAKE_TIMEOUT,
        socket.send(Message::Text(response.into())),
    )
    .await?
    .map_err(io::Error::other)
}
