//! Correlated durable Session upload lifecycle and receipt content validation.

use super::{SessionController, SessionError, SessionId, SessionNodeId};
use crate::local_runtime::session_runtime_manager::LocalExecutionEndpoint;
use std::sync::Arc;

impl SessionController {
    pub(super) async fn upload_endpoint(
        &self,
        id: &SessionId,
    ) -> Result<Option<Arc<LocalExecutionEndpoint>>, SessionError> {
        if let Some(manager) = &self.execution {
            return manager
                .session_file_endpoint(id)
                .await
                .map(Some)
                .map_err(|error| SessionError::Catalog {
                    detail: error.to_string(),
                });
        }
        #[cfg(test)]
        return Ok(None);
        #[cfg(not(test))]
        Err(SessionError::Catalog {
            detail: "Session execution context is unavailable".into(),
        })
    }
    pub(super) async fn cleanup_upload_roots(
        &self,
        id: &SessionId,
        roots: &[std::path::PathBuf],
    ) -> std::io::Result<()> {
        use super::super::session::uploads::cleanup_on_client;
        for workspace in roots {
            if let Some(manager) = &self.execution {
                let registration = manager.require_registered_workspace(workspace)?;
                let scope = manager.workspace_observation(registration.id).await?;
                let endpoint = scope.endpoint()?;
                let id = id.clone();
                tokio::task::spawn_blocking(move || cleanup_on_client(&endpoint, &id))
                    .await
                    .map_err(std::io::Error::other)??;
            } else {
                #[cfg(test)]
                super::super::session::uploads::cleanup(workspace, id)?;
                #[cfg(not(test))]
                return Err(std::io::ErrorKind::NotConnected.into());
            }
        }
        Ok(())
    }

    /// Commit a transport-independent batch to the addressed Session workspace.
    /// # Errors
    /// Invalid names, stale Session authority and durability failures are explicit.
    /// # Panics
    /// Panics only if internal allocation invariants or test gates are corrupted.
    pub async fn upload(
        &self,
        id: &SessionId,
        node: Option<&SessionNodeId>,
        files: Vec<super::super::session::uploads::UploadFile>,
    ) -> Result<Vec<super::super::session::uploads::UploadedFile>, SessionError> {
        self.upload_correlated(id, node, uuid::Uuid::now_v7().simple().to_string(), files)
            .await
    }

    /// Read the exact native operation; a missing reply never allocates again.
    /// # Errors
    /// Unknown Sessions and malformed operation identities are rejected.
    pub async fn upload_status(
        &self,
        id: &SessionId,
        operation: &str,
    ) -> Result<super::super::session::uploads::UploadOutcome, SessionError> {
        self.catalog
            .lock()
            .await
            .upload_registry(id)?
            .outcome(id, operation)
            .map_err(|e| SessionError::Catalog {
                detail: e.to_string(),
            })
    }

    /// Correlation is durably claimed before any filesystem side effect.
    /// # Errors
    /// Repeated operations, invalid metadata and storage failures are rejected.
    /// # Panics
    /// Only if an internal claimed allocation or test gate invariant is broken.
    #[allow(clippy::too_many_lines)] // One correlated upload claim, dispatch, and ready commit.
    pub async fn upload_correlated(
        &self,
        id: &SessionId,
        node: Option<&SessionNodeId>,
        operation: String,
        files: Vec<super::super::session::uploads::UploadFile>,
    ) -> Result<Vec<super::super::session::uploads::UploadedFile>, SessionError> {
        use super::super::session::uploads::{UploadMetadata, UploadOutcome, validate_metadata};
        validate_metadata(
            &files
                .iter()
                .map(|f| UploadMetadata {
                    name: f.name.clone(),
                    size: f.data.size(),
                })
                .collect::<Vec<_>>(),
        )
        .map_err(|e| SessionError::Catalog {
            detail: e.to_string(),
        })?;
        let _preparation = self.preparation.lock().await;
        let access = self.acquire_session(id, node).await?;
        let fail = |e: std::io::Error| SessionError::Catalog {
            detail: e.to_string(),
        };
        let endpoint = self.upload_endpoint(id).await?;
        let workspace = if let Some(endpoint) = &endpoint {
            endpoint.workspace().to_path_buf()
        } else {
            #[cfg(test)]
            {
                access.settings.cwd.canonicalize().map_err(fail)?
            }
            #[cfg(not(test))]
            unreachable!("upload requires a Client")
        };
        if workspace != access.settings.cwd || workspace.to_str().is_none() {
            return Err(SessionError::Catalog {
                detail: "upload context must match the Session's UTF-8 Workspace".into(),
            });
        }
        let mut registry = self.catalog.lock().await.upload_registry(id)?;
        if registry.outcome(id, &operation).map_err(fail)? != UploadOutcome::Absent {
            return Err(SessionError::Catalog {
                detail: "upload operation already claimed; read its status".into(),
            });
        }
        let batch = registry.claim(workspace, &files).map_err(fail)?;
        registry
            .allocations
            .get_mut(&batch)
            .expect("claimed batch")
            .operation_id = Some(operation);
        // Durable ownership first. Even failed materialization is deletion work.
        self.catalog
            .lock()
            .await
            .commit_uploads(id, registry.clone())?;
        let materialization = Self::materialize_upload(
            endpoint.clone(),
            registry.clone(),
            id.clone(),
            batch.clone(),
            files,
        )
        .await;
        #[cfg(test)]
        {
            let gate = self.upload_commit_gate.lock().unwrap().clone();
            if let Some(gate) = gate {
                tokio::task::spawn_blocking(move || gate.enter())
                    .await
                    .unwrap();
            }
        }
        #[cfg(test)]
        let materialization = materialization.and_then(|()| {
            if endpoint.is_some() {
                Ok(())
            } else {
                registry.verify_materialized(id, &batch)
            }
        });
        if let Err(error) = materialization {
            self.settle_upload_failed(id, registry, &batch).await?;
            return Err(fail(error));
        }

        registry
            .allocations
            .get_mut(&batch)
            .expect("claimed batch")
            .ready = true;
        // Semantic commit point: synced complete files plus durable ready registry.
        let ready_commit = self
            .catalog
            .lock()
            .await
            .commit_uploads(id, registry.clone());
        if let Err(error) = ready_commit {
            if !error.committed() {
                self.settle_upload_failed(id, registry, &batch).await?;
            }
            return Err(error);
        }
        registry.receipts(id, &batch).map_err(fail)
    }
    async fn materialize_upload(
        endpoint: Option<Arc<LocalExecutionEndpoint>>,
        registry: super::super::session::uploads::UploadRegistry,
        id: SessionId,
        batch: String,
        files: Vec<super::super::session::uploads::UploadFile>,
    ) -> std::io::Result<()> {
        #[cfg(test)]
        let checkpoint = super::super::session::uploads::tests::capture_checkpoint();
        tokio::task::spawn_blocking(move || {
            if let Some(endpoint) = endpoint {
                return registry.materialize_on_client(&endpoint, &id, &batch, files);
            }
            #[cfg(test)]
            return super::super::session::uploads::tests::with_checkpoint(checkpoint, || {
                registry.materialize(&id, &batch, &files)
            });
            #[cfg(not(test))]
            unreachable!("upload requires a Client")
        })
        .await
        .map_err(std::io::Error::other)?
    }

    async fn settle_upload_failed(
        &self,
        id: &SessionId,
        mut registry: super::super::session::uploads::UploadRegistry,
        batch: &str,
    ) -> Result<(), SessionError> {
        let allocation = registry.allocations.get_mut(batch).expect("claimed batch");
        allocation.ready = false;
        allocation.failed = true;
        self.catalog.lock().await.commit_uploads(id, registry)
    }

    /// Validate server receipts and author typed canonical content.
    /// # Errors
    /// Unknown, incomplete, cross-Session and over-budget receipt collections are rejected.
    pub async fn uploaded_content(
        &self,
        id: &SessionId,
        receipts: &[super::super::session::uploads::UploadReceipt],
    ) -> Result<Vec<crate::message::types::UserContentBlock>, SessionError> {
        let registry = self.catalog.lock().await.upload_registry(id)?;
        registry
            .receipt_content(id, receipts)
            .map_err(|e| SessionError::Catalog {
                detail: e.to_string(),
            })
    }
}
