//! Correlated durable Session upload lifecycle and receipt content validation.

use super::super::session::uploads::UploadState;
use super::{SessionController, SessionError, SessionId, SessionNodeId};
use crate::local_runtime::session_runtime_manager::LocalExecutionEndpoint;
use std::sync::Arc;

impl SessionController {
    pub(super) async fn upload_endpoint(
        &self,
        id: &SessionId,
    ) -> Result<Arc<LocalExecutionEndpoint>, SessionError> {
        let manager = self
            .execution
            .as_ref()
            .ok_or_else(|| SessionError::Catalog {
                detail: "Session execution context is unavailable".into(),
            })?;
        manager
            .session_file_endpoint(id)
            .await
            .map_err(|error| SessionError::Catalog {
                detail: error.to_string(),
            })
    }

    pub(super) async fn cleanup_upload_batches(
        &self,
        batches: &[super::super::session::deletion::UploadBatch],
    ) -> std::io::Result<()> {
        for batch in batches {
            let manager = self
                .execution
                .as_ref()
                .ok_or(std::io::ErrorKind::NotConnected)?;
            manager
                .cleanup_upload_batch(&batch.batch_id, &batch.workspace)
                .await?;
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
        use super::super::session::uploads::{
            UploadMetadata, create_client_batch, validate_metadata,
        };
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
        let workspace = endpoint.upload_workspace().map_err(fail)?;
        if workspace.path != access.settings.cwd || workspace.path.to_str().is_none() {
            return Err(SessionError::Catalog {
                detail: "upload context must match the Session's UTF-8 Workspace".into(),
            });
        }
        let (mut registry, batch) = self
            .catalog
            .lock()
            .await
            .claim_upload(id, workspace, operation, &files)?;
        let client = endpoint.clone();
        let directory = batch.clone();
        if let Err(error) = Self::upload_io(move || create_client_batch(&client, &directory)).await
        {
            self.settle_upload_failed(id, registry, &batch).await?;
            return Err(fail(error));
        }
        registry
            .allocations
            .get_mut(&batch)
            .expect("claimed batch")
            .state = UploadState::Writing;
        let ownership = self
            .catalog
            .lock()
            .await
            .commit_uploads(id, registry.clone());
        if let Err(error) = ownership {
            self.settle_upload_failed(id, registry, &batch).await?;
            return Err(error);
        }
        let client = endpoint.clone();
        let directory = batch.clone();
        let claimed = registry.clone();
        let materialization =
            Self::upload_io(move || claimed.materialize_on_client(&client, &directory, files))
                .await;
        #[cfg(test)]
        {
            let gate = self.upload_verify_gate.lock().unwrap().clone();
            if let Some(gate) = gate {
                tokio::task::spawn_blocking(move || gate.enter())
                    .await
                    .unwrap();
            }
        }
        let materialization = match materialization {
            Ok(stamps) => {
                let endpoint = endpoint.clone();
                tokio::task::spawn_blocking(move || {
                    super::super::session::uploads::verify_stamps(&endpoint, stamps)
                })
                .await
                .unwrap_or_else(|error| Err(std::io::Error::other(error)))
            }
            Err(error) => Err(error),
        };
        if let Err(error) = materialization {
            self.settle_upload_failed(id, registry, &batch).await?;
            return Err(fail(error));
        }

        #[cfg(test)]
        {
            let gate = self.upload_commit_gate.lock().unwrap().clone();
            if let Some(gate) = gate {
                tokio::task::spawn_blocking(move || gate.enter())
                    .await
                    .unwrap();
            }
        }
        registry
            .allocations
            .get_mut(&batch)
            .expect("claimed batch")
            .state = UploadState::Ready;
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
    async fn upload_io<T: Send + 'static>(
        action: impl FnOnce() -> std::io::Result<T> + Send + 'static,
    ) -> std::io::Result<T> {
        #[cfg(test)]
        let checkpoint = super::super::session::uploads::tests::capture_checkpoint();
        tokio::task::spawn_blocking(move || {
            #[cfg(test)]
            return super::super::session::uploads::tests::with_checkpoint(checkpoint, action);
            #[cfg(not(test))]
            action()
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
        allocation.state = UploadState::Failed {
            owns_directory: allocation.state.owns_directory(),
        };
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
