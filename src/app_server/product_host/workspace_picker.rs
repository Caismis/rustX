use crate::app_server::{RequestLane, host::AppServerHost, transport::MAX_MESSAGE_BYTES};
use crate::local_runtime::{
    configuration::settings::{SourceMutation, SourceSettings},
    environment::workspaces::{WorkspaceKind, WorkspaceRegistration},
};
use futures_util::{SinkExt, StreamExt, stream::FuturesUnordered};
use rustx_execution_protocol::machine::DirectoryError;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::{collections::HashMap, io, path::PathBuf};
use tokio_tungstenite::{WebSocketStream, tungstenite::Message};
use tokio_util::sync::CancellationToken;
use uuid::Uuid;

mod settings;

const MAX_PENDING: usize = 32;
pub(crate) const PATH: &str = "/product-host/workspace-picker";
pub(crate) const SUBPROTOCOL: &str = "rustx.product-host.workspace-picker.v4";

#[derive(Deserialize)]
#[serde(untagged, deny_unknown_fields)]
enum Frame {
    Call { id: u64, request: Operation },
    Cancel { cancel: u64 },
}

#[derive(Serialize)]
struct Response {
    id: u64,
    result: Result<Value, Failure>,
}

#[derive(Deserialize)]
#[serde(untagged)]
enum Operation {
    Picker(Request),
    Managed(ManagedRequest),
}

#[derive(Deserialize)]
#[serde(tag = "operation", rename_all = "kebab-case", deny_unknown_fields)]
enum ManagedRequest {
    InspectTemplate {
        workspace_id: Uuid,
    },
    SetTemplateEligibility {
        workspace_id: Uuid,
        eligible: bool,
        revision: Option<String>,
    },
    CreateManagedWorkspace {
        parent: Option<rustx_execution_protocol::machine::ResolvedDirectory>,
        caller: String,
        operation_id: Uuid,
        display_name: String,
        source_workspace_id: Option<Uuid>,
        revision: Option<String>,
    },
    LookupManagedWorkspace {
        caller: String,
        operation_id: Uuid,
    },
    DeleteManagedWorkspace {
        workspace_id: Uuid,
    },
}

#[derive(Deserialize)]
#[serde(tag = "operation", rename_all = "kebab-case", deny_unknown_fields)]
enum Request {
    BrowseInfo,
    ListDirectory {
        path: PathBuf,
        filter: Option<String>,
        cursor: Option<String>,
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
        approval_revision: Option<String>,
    },
    BeginSettings {
        workspace_id: Uuid,
        expected_revision: String,
        byte_length: usize,
        sha256: String,
    },
    WriteSettingsChunk {
        upload_id: Uuid,
        offset: usize,
        data: String,
    },
    AbortSettings {
        upload_id: Uuid,
    },
    CommitSettings {
        workspace_id: Uuid,
        upload_id: Uuid,
        resource_transfer: bool,
    },
}

#[derive(Serialize)]
struct Workspace {
    kind: WorkspaceKind,
    template_eligible: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    operation_id: Option<Uuid>,
    #[serde(skip_serializing_if = "Option::is_none")]
    source_workspace_id: Option<Uuid>,
    #[serde(skip_serializing_if = "Option::is_none")]
    source_name: Option<String>,
    id: Uuid,
    path: PathBuf,
    identity: rustx_execution_protocol::machine::DirectoryIdentity,
    display_name: String,
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    removing: bool,
}

impl From<WorkspaceRegistration> for Workspace {
    fn from(row: WorkspaceRegistration) -> Self {
        Self {
            kind: row.kind,
            template_eligible: row.template_eligible,
            operation_id: row.operation_id,
            source_workspace_id: row.source_workspace_id,
            source_name: row.source_name,
            id: row.id,
            path: row.path,
            identity: row.identity,
            display_name: row.display_name,
            removing: row.removing,
        }
    }
}

#[derive(Debug, Serialize)]
struct Failure {
    #[serde(skip_serializing_if = "Option::is_none")]
    registered_path: Option<PathBuf>,
    code: &'static str,
    message: String,
}

impl From<io::Error> for Failure {
    fn from(error: io::Error) -> Self {
        use crate::local_runtime::environment::workspaces::WorkspaceRegisteredElsewhere;
        if let Some(conflict) = error
            .get_ref()
            .and_then(|source| source.downcast_ref::<WorkspaceRegisteredElsewhere>())
        {
            return Self {
                code: "registered-elsewhere",
                message: error.to_string(),
                registered_path: Some(conflict.0.clone()),
            };
        }
        let code = match error.kind() {
            io::ErrorKind::InvalidInput | io::ErrorKind::InvalidData => "invalid",
            io::ErrorKind::NotFound => "not-found",
            io::ErrorKind::NotADirectory => "not-a-directory",
            io::ErrorKind::AlreadyExists => "already-exists",
            io::ErrorKind::PermissionDenied => "permission-denied",
            io::ErrorKind::WouldBlock => "busy",
            io::ErrorKind::Interrupted => "cancelled",
            _ if error
                .get_ref()
                .and_then(|source| source.downcast_ref::<DirectoryError>())
                == Some(&DirectoryError::Changed) =>
            {
                "changed"
            }
            _ => "unavailable",
        };
        Self {
            registered_path: None,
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
    uploads: &settings::Uploads,
    request: Operation,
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
    let request = match request {
        Operation::Managed(input) => return manage_instance(manager, input).await,
        Operation::Picker(request) => request,
    };
    Ok(match request {
        Request::BrowseInfo => {
            serde_json::to_value(manager.workspace_browse_info(cancelled).await?)?
        }
        Request::ListDirectory {
            path,
            filter,
            cursor,
        } => serde_json::to_value(
            manager
                .browse_workspace_directory(path, filter, cursor, cancelled)
                .await?,
        )?,
        Request::CreateDirectory { parent, name } => serde_json::to_value(
            manager
                .create_workspace_directory(parent, name, cancelled)
                .await?,
        )?,
        Request::ListWorkspaces => serde_json::to_value(
            manager
                .list_workspaces()?
                .into_iter()
                .map(Workspace::from)
                .collect::<Vec<_>>(),
        )?,
        Request::Register { path, display_name } => serde_json::to_value(Workspace::from(
            manager
                .register_workspace(path, display_name, cancelled)
                .await?,
        ))?,
        Request::Remove { workspace_id } => {
            manager.remove_workspace(workspace_id).await?;
            Value::Null
        }
        Request::ReadSettings {
            workspace_id,
            approval_revision,
        } => {
            let settings = manager
                .read_registered_workspace_settings(workspace_id, approval_revision)
                .await
                .map_err(settings_error)?;
            encode_settings(settings)?
        }
        Request::BeginSettings {
            workspace_id,
            expected_revision,
            byte_length,
            sha256,
        } => {
            let upload_id = uploads.begin(workspace_id, expected_revision, byte_length, sha256)?;
            serde_json::json!({"upload_id": upload_id})
        }
        Request::WriteSettingsChunk {
            upload_id,
            offset,
            data,
        } => {
            uploads.write(upload_id, offset, &data)?;
            Value::Null
        }
        Request::AbortSettings { upload_id } => {
            uploads.abort(upload_id);
            Value::Null
        }
        Request::CommitSettings {
            workspace_id,
            upload_id,
            resource_transfer,
        } => {
            commit_settings(
                manager,
                uploads,
                workspace_id,
                upload_id,
                resource_transfer,
                &cancelled,
            )
            .await?
        }
    })
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct TemplatePreview {
    files: Vec<String>,
    revision: String,
    user_sources: Vec<String>,
    missing_setup: Vec<String>,
    python_omitted: bool,
    plugin_manifests: Vec<String>,
    review_mcp: bool,
    review_hooks: bool,
}

async fn manage_instance(
    manager: &crate::local_runtime::session_runtime_manager::SessionRuntimeManager,
    request: ManagedRequest,
) -> Result<Value, Failure> {
    Ok(match request {
        ManagedRequest::InspectTemplate { workspace_id } => {
            let preview = manager.inspect_workspace_template(workspace_id).await?;
            let missing_setup = manager
                .template_workflow_setup(workspace_id, &preview.files)
                .await;
            serde_json::to_value(TemplatePreview {
                missing_setup,
                review_mcp: preview.files.iter().any(|path| path == ".agents/mcp.toml"),
                review_hooks: preview
                    .files
                    .iter()
                    .any(|path| path.starts_with(".agents/hooks/")),
                plugin_manifests: preview
                    .files
                    .iter()
                    .filter(|path| path.starts_with(".agents/plugins/"))
                    .cloned()
                    .collect(),
                files: preview.files,
                revision: preview.digest,
                user_sources: preview.user_sources,
                python_omitted: preview.python_omitted,
            })?
        }
        ManagedRequest::SetTemplateEligibility {
            workspace_id,
            eligible,
            revision,
        } => {
            manager
                .set_workspace_eligibility(workspace_id, eligible, revision)
                .await?;
            Value::Null
        }
        ManagedRequest::CreateManagedWorkspace {
            parent,
            caller,
            operation_id,
            display_name,
            source_workspace_id,
            revision,
        } => {
            let registration = manager
                .create_managed_workspace(
                    parent,
                    caller,
                    operation_id,
                    source_workspace_id,
                    display_name,
                    revision,
                    None,
                )
                .await?;
            serde_json::to_value(Workspace::from(registration))?
        }
        ManagedRequest::LookupManagedWorkspace {
            caller,
            operation_id,
        } => match manager.lookup_workspace_creation(&caller, operation_id) {
            Ok(Some(row)) => serde_json::json!({"status": "created", "id": row.id}),
            Ok(None) => serde_json::json!({"status": "missing"}),
            Err(e) if e.kind() == io::ErrorKind::WouldBlock => {
                serde_json::json!({"status": "pending"})
            }
            Err(e) if e.kind() == io::ErrorKind::NotFound => {
                serde_json::json!({"status": "removed"})
            }
            Err(e) => return Err(e.into()),
        },
        ManagedRequest::DeleteManagedWorkspace { workspace_id } => {
            manager.delete_managed_workspace(workspace_id).await?;
            Value::Null
        }
    })
}

fn encode_settings(settings: SourceSettings) -> Result<Value, Failure> {
    let mut value = serde_json::to_value(settings)?;
    crate::observation::structural_json::codec::<SourceSettings>()
        .root()
        .convert_wire(&mut value, true)
        .map_err(io::Error::other)?;
    Ok(value)
}

async fn commit_settings(
    manager: &crate::local_runtime::session_runtime_manager::SessionRuntimeManager,
    uploads: &settings::Uploads,
    workspace_id: Uuid,
    upload_id: Uuid,
    resource_transfer: bool,
    cancelled: &CancellationToken,
) -> Result<Value, Failure> {
    use crate::local_runtime::configuration::settings::ConfigMutation;
    let upload = uploads.take(upload_id, workspace_id)?;
    let (expected_revision, mutation) =
        tokio::task::spawn_blocking(move || upload.decode(resource_transfer))
            .await
            .map_err(io::Error::other)??;
    if cancelled.is_cancelled() {
        return Err(io::Error::from(io::ErrorKind::Interrupted).into());
    }
    let approval = matches!(
        mutation,
        SourceMutation::Config {
            mutation: ConfigMutation::Approval { .. }
        }
    );
    let receipt = manager
        .write_registered_workspace_settings(workspace_id, expected_revision, mutation)
        .await
        .map_err(settings_error)?;
    let mut result = serde_json::json!({"revision": receipt.revision, "configuration_revision": receipt.configuration_revision});
    if approval {
        result["approval"] = Value::Bool(true);
    }
    Ok(result)
}

fn settings_error(
    error: crate::local_runtime::session_runtime_manager::SourceSettingsError,
) -> Failure {
    use crate::local_runtime::configuration::settings::SettingsError;
    use crate::local_runtime::session_runtime_manager::SourceSettingsError;
    match error {
        SourceSettingsError::Source(SettingsError::Io(error)) => error.into(),
        SourceSettingsError::Source(SettingsError::Conflict { .. }) => Failure {
            registered_path: None,
            code: "source_conflict",
            message: "workspace settings revision changed".into(),
        },
        SourceSettingsError::Source(SettingsError::Invalid) => Failure {
            registered_path: None,
            code: "invalid",
            message: "invalid workspace edit".into(),
        },
        SourceSettingsError::Source(SettingsError::Committed) => Failure {
            registered_path: None,
            code: "committed_durability_uncertain",
            message: "workspace edit commitment is unconfirmed".into(),
        },
        SourceSettingsError::Source(_) => Failure {
            registered_path: None,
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
    let uploads = settings::Uploads::default();
    let mut cleanup = tokio::time::interval(settings::IDLE);
    cleanup.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
    let mut pending = HashMap::<u64, CancellationToken>::new();
    let mut work = FuturesUnordered::new();
    let outcome = loop {
        let response = tokio::select! {
            () = shutdown.cancelled() => break Ok(()),
            () = authority.cancelled() => break Ok(()),
            _ = cleanup.tick() => { uploads.expire(); continue; }
            message = socket.next() => match message {
                Some(Ok(Message::Text(text))) => match serde_json::from_str(&text) {
                    Ok(Frame::Call { id, .. }) if pending.contains_key(&id) => {
                        break Err(io::Error::other("Duplicate workspace management request ID"));
                    }
                    Ok(Frame::Call { id, .. }) if pending.len() == MAX_PENDING => Response {
                        id,
                        result: Err(Failure { registered_path: None, code: "busy", message: "Workspace management is busy".into() }),
                    },
                    Ok(Frame::Call { id, request }) => {
                        let cancelled = CancellationToken::new();
                        pending.insert(id, cancelled.clone());
                        let host = &host;
                        let uploads = &uploads;
                        work.push(async move { Response { id, result: manage(host, uploads, request, cancelled).await } });
                        continue;
                    }
                    Ok(Frame::Cancel { cancel }) => {
                        if let Some(cancelled) = pending.get(&cancel) { cancelled.cancel(); }
                        continue;
                    }
                    _ => break Err(io::Error::other("Invalid workspace management request")),
                },
                Some(Ok(Message::Ping(_) | Message::Pong(_))) => continue,
                Some(Err(error)) => break Err(io::Error::other(error)),
                _ => break Ok(()),
            },
            Some(response) = work.next(), if !work.is_empty() => response,
        };
        if pending
            .remove(&response.id)
            .is_some_and(|cancelled| cancelled.is_cancelled())
        {
            continue;
        }
        let mut text = serde_json::to_string(&response).map_err(io::Error::other);
        if text
            .as_ref()
            .is_ok_and(|text| text.len() > MAX_MESSAGE_BYTES)
        {
            text = serde_json::to_string(&Response {
                id: response.id,
                result: Err(Failure {
                    registered_path: None,
                    code: "unavailable",
                    message: "Workspace response exceeds the response limit".into(),
                }),
            })
            .map_err(io::Error::other);
        }
        let text = match text {
            Ok(text) => text,
            Err(error) => break Err(error),
        };
        match tokio::time::timeout(HANDSHAKE_TIMEOUT, socket.send(Message::Text(text.into()))).await
        {
            Ok(Ok(())) => {}
            Ok(Err(error)) => break Err(io::Error::other(error)),
            Err(error) => break Err(error.into()),
        }
    };
    for cancelled in pending.values() {
        cancelled.cancel();
    }
    while work.next().await.is_some() {}
    outcome
}
