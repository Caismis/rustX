use super::{SessionRuntimeManager, Uuid, WorkspaceRegistration, io};
use crate::local_runtime::{configuration::capture, environment::workspaces::CreationRequest};
use rustx_execution_protocol::machine::{ResolvedDirectory, WorkspaceOperation, WorkspaceResult};
use std::path::Path;

fn directory(row: &WorkspaceRegistration) -> ResolvedDirectory {
    ResolvedDirectory {
        path: row.path.clone(),
        identity: row.identity,
    }
}

impl SessionRuntimeManager {
    pub(super) async fn workspace_operation(
        &self,
        operation: WorkspaceOperation,
    ) -> io::Result<WorkspaceResult> {
        let result = self
            .machine_file(move |connection| connection.workspace(operation))
            .await?;
        if let Some(config) = &result.config {
            let layer = capture::parse_layer(Path::new("rustx.toml"), config.as_bytes(), true)
                .map_err(|_| {
                    io::Error::new(
                        io::ErrorKind::InvalidInput,
                        "invalid workspace template configuration",
                    )
                })?;
            if layer
                .providers
                .iter()
                .flat_map(std::collections::BTreeMap::values)
                .any(|provider| {
                    matches!(provider.api_key, crate::model::CredentialSource::Literal(_))
                })
                || layer.environment.is_some_and(|entries| !entries.is_empty())
            {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidInput,
                    "workspace templates cannot contain literal credentials",
                ));
            }
        }
        Ok(result)
    }

    pub(crate) async fn inspect_workspace_template(&self, id: Uuid) -> io::Result<WorkspaceResult> {
        let source = directory(&self.workspace_by_id(id)?);
        self.workspace_operation(WorkspaceOperation::Inspect { source })
            .await
    }

    pub(crate) async fn set_workspace_eligibility(
        &self,
        id: Uuid,
        eligible: bool,
        revision: Option<String>,
    ) -> io::Result<WorkspaceRegistration> {
        let environment = &self.execution.machine;
        let _mutation = environment.mutation.lock().await;
        if eligible && Some(self.inspect_workspace_template(id).await?.digest) != revision {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "review the current workspace template before publication",
            ));
        }
        environment.with_workspaces(self.configuration.runtime_root(), |records| {
            records.set_eligibility(&environment.id(), id, eligible)
        })
    }

    pub(crate) fn lookup_workspace_creation(
        &self,
        caller: &str,
        operation_id: Uuid,
    ) -> io::Result<Option<WorkspaceRegistration>> {
        let environment = &self.execution.machine;
        environment.with_workspaces(self.configuration.runtime_root(), |records| {
            records.lookup(&environment.id(), caller, operation_id)
        })
    }

    async fn creation_root(
        &self,
        parent: Option<&ResolvedDirectory>,
    ) -> io::Result<(std::path::PathBuf, Option<ResolvedDirectory>)> {
        Ok(if let Some(parent) = parent {
            let path = parent.path.clone();
            let actual = self
                .machine_file(move |connection| connection.resolve_directory(&path))
                .await?;
            if actual.identity != parent.identity {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidInput,
                    "Destination changed. Choose the folder again.",
                ));
            }
            (actual.path.clone(), Some(actual))
        } else {
            (
                self.workspace_browse_info(self.execution.machine.stop.child_token())
                    .await?
                    .paths
                    .user_root
                    .join("workspaces"),
                None,
            )
        })
    }

    #[allow(clippy::too_many_arguments)]
    pub(crate) async fn create_managed_workspace(
        &self,
        parent: Option<ResolvedDirectory>,
        caller: String,
        operation_id: Uuid,
        source_workspace_id: Option<Uuid>,
        display_name: String,
        revision: Option<String>,
        origin: Option<crate::local_runtime::fleet::SpawnOrigin>,
    ) -> io::Result<WorkspaceRegistration> {
        if caller.is_empty()
            || operation_id.is_nil()
            || display_name.trim().is_empty()
            || source_workspace_id.is_some() != revision.is_some()
            || revision.as_deref() == Some("")
        {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "invalid workspace creation request",
            ));
        }
        let environment = &self.execution.machine;
        let _mutation = environment.mutation.lock().await;
        let runtime = self.configuration.runtime_root();
        let (root, parent) = self.creation_root(parent.as_ref()).await?;
        let request = CreationRequest {
            parent: parent.clone(),
            origin,
            caller,
            operation_id,
            source_workspace_id,
            display_name,
            revision,
            environment_id: environment.id(),
        };
        let mut creation =
            environment.with_workspaces(runtime, |records| records.reserve(request, &root))?;
        #[cfg(test)]
        interrupt_creation("reserved");
        if let Ok(row) = self.workspace_by_id(creation.id) {
            return Ok(row);
        }
        let digest = creation.request.revision.clone().unwrap_or_default();
        let id = creation.id.to_string();
        let identity = if let Some(identity) = creation.staged {
            identity
        } else {
            let source = source_workspace_id
                .map(|source_id| {
                    environment.with_workspaces(runtime, |records| {
                        records
                            .template(&environment.id(), source_id)
                            .map(directory)
                    })
                })
                .transpose()?;
            if let Some(source_id) = source_workspace_id
                && self.inspect_workspace_template(source_id).await?.digest != digest
            {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidInput,
                    "workspace template changed after review",
                ));
            }
            let staged = self
                .workspace_operation(WorkspaceOperation::Stage {
                    parent: parent.clone(),
                    id: id.clone(),
                    source,
                    digest: digest.clone(),
                })
                .await?;
            let identity = staged.directory.ok_or(io::ErrorKind::InvalidData)?.identity;
            environment
                .with_workspaces(runtime, |records| records.staged(&mut creation, identity))?;
            identity
        };
        #[cfg(test)]
        interrupt_creation("staged");
        let result = self
            .workspace_operation(WorkspaceOperation::Publish {
                parent,
                source: creation.source.clone(),
                id,
                identity,
                digest,
            })
            .await?;
        #[cfg(test)]
        interrupt_creation("published");
        let published = result.directory.ok_or(io::ErrorKind::InvalidData)?;
        let row = environment
            .with_workspaces(runtime, |records| records.complete(creation, published))?;
        #[cfg(test)]
        interrupt_creation("registered");
        Ok(row)
    }
}

#[cfg(test)]
fn interrupt_creation(phase: &str) {
    if std::env::var("RUSTX_TEST_EXIT_WORKSPACE_PHASE").as_deref() == Ok(phase) {
        std::process::exit(79);
    }
}
