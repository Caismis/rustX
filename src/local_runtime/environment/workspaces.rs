use std::{
    fs, io,
    path::{Path, PathBuf},
};

use rustx_execution_protocol::{
    EnvironmentId,
    machine::{DirectoryIdentity, ResolvedDirectory},
};
use serde::{Deserialize, Serialize};
use uuid::Uuid;

mod creation;
pub(crate) use creation::{Creation, CreationRequest};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum WorkspaceKind {
    #[default]
    User,
    Managed,
}

fn eligible_by_default() -> bool {
    true
}

pub(crate) const LOCAL_RECOVERY_KEY: &str = "ses_00000000-0000-7000-8000-000000000000";
pub(crate) const REMOTE_RECOVERY_KEY: &str = "ses_00000000-0000-7000-8000-000000000001";

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct WorkspaceRegistration {
    #[serde(default)]
    pub(crate) kind: WorkspaceKind,
    #[serde(default = "eligible_by_default")]
    pub(crate) template_eligible: bool,
    pub(crate) operation_id: Option<Uuid>,
    pub(crate) source_workspace_id: Option<Uuid>,
    pub(crate) source_name: Option<String>,
    pub(crate) origin: Option<crate::local_runtime::fleet::SpawnOrigin>,
    pub(crate) id: Uuid,
    pub(crate) environment_id: EnvironmentId,
    pub(crate) path: PathBuf,
    pub(crate) display_name: String,
    pub(crate) identity: DirectoryIdentity,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub(crate) removing: bool,
}

#[derive(Debug, thiserror::Error)]
#[error(
    "This folder is already registered at {0}. Remove that workspace and add the folder again."
)]
pub(crate) struct WorkspaceRegisteredElsewhere(pub(crate) PathBuf);

pub(crate) struct Workspaces {
    path: PathBuf,
    records: Vec<WorkspaceRegistration>,
    creations: Vec<Creation>,
}

impl Workspaces {
    pub(crate) fn open(runtime: &Path) -> io::Result<Self> {
        let path = runtime.join("workspaces.json");
        let (records, discarded_legacy) = match fs::read(&path) {
            Ok(bytes) => {
                let mut values: Vec<serde_json::Value> = serde_json::from_slice(&bytes)?;
                let count = values.len();
                values.retain(|row| {
                    row.get("root").is_none() && row.pointer("/folder/root").is_none()
                });
                let discarded_legacy = count - values.len();
                let records = values
                    .into_iter()
                    .map(serde_json::from_value)
                    .collect::<Result<_, _>>()?;
                (records, discarded_legacy)
            }
            Err(error) if error.kind() == io::ErrorKind::NotFound => (Vec::new(), 0),
            Err(error) => return Err(error),
        };
        let mut registry = Self {
            path,
            records,
            creations: Self::read_creations(runtime)?,
        };
        if discarded_legacy > 0 {
            tracing::info!(
                discarded_legacy,
                "Discarding obsolete Workspace registrations"
            );
            if registry.records.is_empty() {
                fs::remove_file(&registry.path)?;
                fs::File::open(runtime)?.sync_all()?;
            } else {
                let retained = std::mem::take(&mut registry.records);
                registry.publish(retained)?;
            }
        }
        Ok(registry)
    }

    pub(crate) fn list(&self, environment: &EnvironmentId) -> Vec<WorkspaceRegistration> {
        self.records
            .iter()
            .filter(|row| &row.environment_id == environment)
            .cloned()
            .collect()
    }

    pub(crate) fn by_path(
        &self,
        environment: &EnvironmentId,
        path: &Path,
    ) -> Option<&WorkspaceRegistration> {
        self.records
            .iter()
            .find(|row| &row.environment_id == environment && row.path == path)
    }

    pub(crate) fn machine_owners<'a>(
        &'a self,
        path: &'a Path,
        current: Option<&'a EnvironmentId>,
    ) -> impl Iterator<Item = rustx_execution_protocol::SessionId> + 'a {
        self.records
            .iter()
            .filter(move |row| row.path == path && current != Some(&row.environment_id))
            .map(|row| {
                rustx_execution_protocol::SessionId::new(
                    if row.environment_id.as_str() == "local" {
                        LOCAL_RECOVERY_KEY
                    } else {
                        REMOTE_RECOVERY_KEY
                    },
                )
            })
    }

    pub(crate) fn active(
        &self,
        environment: &EnvironmentId,
        id: Uuid,
    ) -> Option<&WorkspaceRegistration> {
        self.records
            .iter()
            .find(|row| &row.environment_id == environment && row.id == id && !row.removing)
    }

    pub(crate) fn register(
        &mut self,
        environment_id: EnvironmentId,
        directory: ResolvedDirectory,
        display_name: Option<String>,
    ) -> io::Result<WorkspaceRegistration> {
        if let Some(existing) = self
            .records
            .iter()
            .find(|row| row.environment_id == environment_id && row.identity == directory.identity)
        {
            return if existing.removing {
                Err(io::Error::new(
                    io::ErrorKind::WouldBlock,
                    "workspace removal is still settling",
                ))
            } else if existing.path != directory.path {
                Err(io::Error::new(
                    io::ErrorKind::AlreadyExists,
                    WorkspaceRegisteredElsewhere(existing.path.clone()),
                ))
            } else {
                Ok(existing.clone())
            };
        }
        if self.by_path(&environment_id, &directory.path).is_some() {
            return Err(io::Error::new(
                io::ErrorKind::AlreadyExists,
                "registered directory was replaced",
            ));
        }
        self.check_registration(&environment_id, &directory)?;
        let display_name = display_name
            .filter(|name| !name.trim().is_empty())
            .unwrap_or_else(|| {
                directory
                    .path
                    .file_name()
                    .unwrap_or(directory.path.as_os_str())
                    .to_string_lossy()
                    .into_owned()
            });
        let registration = WorkspaceRegistration {
            id: Uuid::now_v7(),
            environment_id,
            path: directory.path,
            display_name,
            identity: directory.identity,
            kind: WorkspaceKind::User,
            template_eligible: true,
            operation_id: None,
            source_workspace_id: None,
            origin: None,
            source_name: None,
            removing: false,
        };
        let mut records = self.records.clone();
        records.push(registration.clone());
        self.publish(records)?;
        Ok(registration)
    }

    pub(crate) fn begin_remove(
        &mut self,
        environment: &EnvironmentId,
        id: Uuid,
    ) -> io::Result<WorkspaceRegistration> {
        let mut records = self.records.clone();
        let row = records
            .iter_mut()
            .find(|row| row.id == id && &row.environment_id == environment)
            .ok_or_else(|| io::Error::new(io::ErrorKind::NotFound, "unknown workspace"))?;
        row.removing = true;
        let registration = row.clone();
        self.publish(records)?;
        Ok(registration)
    }

    pub(crate) fn finish_remove(&mut self, id: Uuid, delete: bool) -> io::Result<()> {
        self.retire_creation(id, delete)?;
        let mut records = self.records.clone();
        records.retain(|row| row.id != id);
        self.publish(records)
    }

    fn publish(&mut self, records: Vec<WorkspaceRegistration>) -> io::Result<()> {
        Self::persist(&self.path, &mut self.records, records)
    }

    fn persist<T: Serialize>(path: &Path, current: &mut T, value: T) -> io::Result<()> {
        let directory = path.parent().expect("workspace registry has a parent");
        let mut file = tempfile::NamedTempFile::new_in(directory)?;
        serde_json::to_writer(file.as_file_mut(), &value)?;
        file.as_file().sync_all()?;
        file.persist(path)?;
        *current = value;
        fs::File::open(directory)?.sync_all()
    }
}
