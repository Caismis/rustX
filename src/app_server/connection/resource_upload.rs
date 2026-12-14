//! One anonymous `SessionResources` JSON file per connection. Only thread/start
//! and session/inputsWrite can consume it, through their usual validation.
use super::AppServerConnection;
use crate::app_server::protocol::{ErrorData, MethodResult, ResourceUpload, RpcError};
use crate::app_server::rpc_error::{domain, session_input_error};
use crate::local_runtime::session::SessionPersistentState;
use crate::local_runtime::session_inputs::{SessionInputReferences, SessionResources};
use sha2::{Digest, Sha256};
use std::io::{BufReader, Seek, Write};
use std::sync::Mutex;
use std::time::{Duration, Instant};

pub(super) struct Upload {
    id: String,
    file: std::fs::File,
    length: u64,
    written: u64,
    sha256: String,
    digest: Sha256,
    updated: Instant,
}

#[derive(Default)]
pub(super) enum Slot {
    #[default]
    Empty,
    Active(Box<Upload>),
    Closed,
}

fn invalid() -> RpcError {
    domain(ErrorData::SessionInputInvalid)
}

fn failed(_: impl std::fmt::Display) -> RpcError {
    domain(ErrorData::OperationFailed)
}

impl Slot {
    fn current(&mut self, id: &str) -> Result<&mut Upload, RpcError> {
        match self {
            Self::Active(upload) if upload.id == id => Ok(upload),
            _ => Err(invalid()),
        }
    }

    fn update(&mut self, action: ResourceUpload) -> Result<MethodResult, RpcError> {
        let upload_id = match action {
            ResourceUpload::Begin {
                byte_length,
                sha256,
            } => {
                if !matches!(self, Self::Empty)
                    || !(1..=9_007_199_254_740_991).contains(&byte_length)
                    || sha256.len() != 64
                    || !sha256
                        .bytes()
                        .all(|b| b.is_ascii_hexdigit() && !b.is_ascii_uppercase())
                {
                    return Err(invalid());
                }
                let id = uuid::Uuid::new_v4().to_string();
                *self = Self::Active(Box::new(Upload {
                    id: id.clone(),
                    file: tempfile::tempfile().map_err(failed)?,
                    length: byte_length,
                    written: 0,
                    sha256,
                    digest: Sha256::new(),
                    updated: Instant::now(),
                }));
                id
            }
            ResourceUpload::Chunk {
                upload_id,
                offset,
                data,
            } => {
                let upload = self.current(&upload_id)?;
                if offset != upload.written
                    || data.is_empty()
                    || data.len() > 65536
                    || data.len() as u64 > upload.length - offset
                {
                    return Err(invalid());
                }
                if let Err(error) = upload.file.write_all(data.as_bytes()) {
                    *self = Self::Empty;
                    return Err(failed(error));
                }
                upload.digest.update(data.as_bytes());
                upload.written += data.len() as u64;
                upload.updated = Instant::now();
                upload_id
            }
            ResourceUpload::Cancel { upload_id } => {
                self.current(&upload_id)?;
                *self = Self::Empty;
                upload_id
            }
        };
        Ok(MethodResult::ResourceUploadAccepted { upload_id })
    }
}

fn lock(slot: &Mutex<Slot>) -> std::sync::MutexGuard<'_, Slot> {
    let mut state = slot.lock().expect("resource upload");
    if matches!(&*state, Slot::Active(upload) if upload.updated.elapsed() >= Duration::from_secs(60))
    {
        *state = Slot::Empty;
    }
    state
}

impl AppServerConnection {
    pub(super) async fn resource_upload(
        &self,
        action: ResourceUpload,
    ) -> Result<MethodResult, RpcError> {
        let slot = self.resource_upload.clone();
        tokio::task::spawn_blocking(move || lock(&slot).update(action))
            .await
            .map_err(failed)?
    }

    pub(super) async fn take_resources(&self, id: String) -> Result<SessionResources, RpcError> {
        let slot = self.resource_upload.clone();
        tokio::task::spawn_blocking(move || {
            let mut upload = {
                let mut state = lock(&slot);
                state.current(&id)?;
                let Slot::Active(upload) = std::mem::take(&mut *state) else {
                    unreachable!()
                };
                upload
            };
            if upload.written != upload.length
                || format!("{:x}", upload.digest.finalize()) != upload.sha256
            {
                return Err(invalid());
            }
            upload.file.rewind().map_err(failed)?;
            serde_json::from_reader(BufReader::new(upload.file)).map_err(|_| invalid())
        })
        .await
        .map_err(failed)?
    }

    pub(super) async fn initial_settings(
        &self,
        mut settings: SessionPersistentState,
        mut references: Option<SessionInputReferences>,
    ) -> Result<SessionPersistentState, RpcError> {
        if let Some(inputs) = &mut references
            && let Some(id) = inputs.resource_upload.take()
        {
            if settings.session_resources.is_some() || inputs.session_resources.is_some() {
                return Err(invalid());
            }
            settings.session_resources = Some(self.take_resources(id).await?);
        }
        self.host
            .manager()
            .resolve_session_input_references(settings, references)
            .await
            .map_err(session_input_error)
    }
}
