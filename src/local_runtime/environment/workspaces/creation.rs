use super::{
    Deserialize, EnvironmentId, Path, PathBuf, ResolvedDirectory, Serialize, Uuid, WorkspaceKind,
    WorkspaceRegistration, Workspaces, fs, io,
};

const FILE: &str = "workspace-creations.json";

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct CreationRequest {
    pub caller: String,
    pub parent: Option<ResolvedDirectory>,
    pub origin: Option<crate::local_runtime::fleet::SpawnOrigin>,
    pub operation_id: Uuid,
    pub environment_id: EnvironmentId,
    pub source_workspace_id: Option<Uuid>,
    pub display_name: String,
    pub revision: Option<String>,
}

#[derive(Clone, Serialize, Deserialize)]
pub(crate) struct Creation {
    pub request: CreationRequest,
    pub id: Uuid,
    pub destination: PathBuf,
    pub source_name: Option<String>,
    pub source: Option<ResolvedDirectory>,
    pub staged: Option<super::DirectoryIdentity>,
    retirement: Option<Retirement>,
}

#[derive(Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
enum Retirement {
    Unregistered,
    Deleted,
}

impl Workspaces {
    pub(super) fn read_creations(runtime: &Path) -> io::Result<Vec<Creation>> {
        match fs::read(runtime.join(FILE)) {
            Ok(bytes) => Ok(serde_json::from_slice(&bytes)?),
            Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(Vec::new()),
            Err(e) => Err(e),
        }
    }

    fn save(&mut self, creation: Creation) -> io::Result<()> {
        let mut changes = self.creations.clone();
        changes.retain(|c| c.id != creation.id);
        changes.push(creation);
        Self::persist(
            &self.path.with_file_name(FILE),
            &mut self.creations,
            changes,
        )
    }

    pub(super) fn check_registration(
        &self,
        environment: &EnvironmentId,
        directory: &ResolvedDirectory,
    ) -> io::Result<()> {
        for c in self
            .creations
            .iter()
            .filter(|c| &c.request.environment_id == environment)
        {
            if c.retirement.is_some() {
                continue;
            }
            let parent = c.destination.parent().ok_or(io::ErrorKind::InvalidData)?;
            if directory.path.starts_with(&c.destination)
                || directory
                    .path
                    .starts_with(parent.join(format!(".stage-{}", c.id)))
                || directory
                    .path
                    .starts_with(parent.join(format!(".delete-{}", c.id)))
                || c.staged == Some(directory.identity)
            {
                return Err(io::Error::new(
                    io::ErrorKind::AlreadyExists,
                    "reserved managed workspace",
                ));
            }
        }
        Ok(())
    }

    fn creation(&self, caller: &str, operation: Uuid) -> Option<&Creation> {
        self.creations
            .iter()
            .find(|c| c.request.caller == caller && c.request.operation_id == operation)
    }

    pub(crate) fn lookup(
        &self,
        environment: &EnvironmentId,
        caller: &str,
        operation: Uuid,
    ) -> io::Result<Option<WorkspaceRegistration>> {
        let Some(c) = self.creation(caller, operation) else {
            return Ok(None);
        };
        if &c.request.environment_id != environment
            || (c.retirement.is_some() && self.active(environment, c.id).is_none())
        {
            return Err(io::Error::new(
                io::ErrorKind::NotFound,
                "workspace no longer available",
            ));
        }
        self.active(environment, c.id)
            .cloned()
            .map(Some)
            .ok_or_else(|| io::Error::new(io::ErrorKind::WouldBlock, "workspace creation pending"))
    }

    pub(crate) fn reserve(
        &mut self,
        request: CreationRequest,
        root: &Path,
    ) -> io::Result<Creation> {
        if let Some(existing) = self.creation(&request.caller, request.operation_id) {
            if existing.request != request || existing.destination.parent() != Some(root) {
                return Err(io::Error::new(
                    io::ErrorKind::AlreadyExists,
                    "operation already reserved for another request",
                ));
            }
            if existing.retirement.is_some()
                && self.active(&request.environment_id, existing.id).is_none()
            {
                return Err(io::Error::new(
                    io::ErrorKind::NotFound,
                    "workspace was removed",
                ));
            }
            return Ok(existing.clone());
        }
        let source = request
            .source_workspace_id
            .map(|id| {
                self.template(&request.environment_id, id).map(|row| {
                    (
                        row.display_name.clone(),
                        ResolvedDirectory {
                            identity: row.identity,
                            path: row.path.clone(),
                        },
                    )
                })
            })
            .transpose()?;
        let (source_name, source) = source.unzip();
        let id = Uuid::now_v7();
        let creation = Creation {
            request,
            id,
            destination: root.join(id.to_string()),
            source_name,
            source,
            staged: None,
            retirement: None,
        };
        self.save(creation.clone())?;
        Ok(creation)
    }

    pub(crate) fn template(
        &self,
        environment: &EnvironmentId,
        id: Uuid,
    ) -> io::Result<&WorkspaceRegistration> {
        self.active(environment, id)
            .filter(|row| row.template_eligible)
            .ok_or_else(|| {
                io::Error::new(
                    io::ErrorKind::InvalidInput,
                    "workspace is not an eligible template in this environment",
                )
            })
    }

    pub(crate) fn staged(
        &mut self,
        creation: &mut Creation,
        identity: super::DirectoryIdentity,
    ) -> io::Result<()> {
        creation.staged = Some(identity);
        self.save(creation.clone())
    }

    pub(crate) fn complete(
        &mut self,
        c: Creation,
        directory: ResolvedDirectory,
    ) -> io::Result<WorkspaceRegistration> {
        if directory.path != c.destination
            || Some(directory.identity) != c.staged
            || self.records.iter().any(|r| {
                r.environment_id == c.request.environment_id
                    && (r.path == directory.path || r.identity == directory.identity)
            })
        {
            return Err(io::Error::other("managed workspace destination mismatch"));
        }
        let row = WorkspaceRegistration {
            id: c.id,
            path: directory.path,
            identity: directory.identity,
            environment_id: c.request.environment_id,
            display_name: c.request.display_name,
            kind: WorkspaceKind::Managed,
            template_eligible: false,
            operation_id: Some(c.request.operation_id),
            source_workspace_id: c.request.source_workspace_id,
            origin: c.request.origin,
            source_name: c.source_name,
            removing: false,
        };
        let mut records = self.records.clone();
        records.push(row.clone());
        self.publish(records)?;
        Ok(row)
    }

    pub(crate) fn set_eligibility(
        &mut self,
        environment: &EnvironmentId,
        id: Uuid,
        eligible: bool,
    ) -> io::Result<WorkspaceRegistration> {
        let mut records = self.records.clone();
        let row = records
            .iter_mut()
            .find(|r| r.id == id && &r.environment_id == environment && !r.removing)
            .ok_or(io::ErrorKind::NotFound)?;
        row.template_eligible = eligible;
        let result = row.clone();
        self.publish(records)?;
        Ok(result)
    }

    pub(crate) fn require_deletable(
        &self,
        environment: &EnvironmentId,
        id: Uuid,
    ) -> io::Result<&WorkspaceRegistration> {
        let row = self
            .records
            .iter()
            .find(|r| {
                r.id == id && &r.environment_id == environment && r.kind == WorkspaceKind::Managed
            })
            .ok_or_else(|| {
                io::Error::new(
                    io::ErrorKind::InvalidInput,
                    "only managed workspaces can be deleted",
                )
            })?;
        if self.records.iter().any(|r| {
            r.id != id && &r.environment_id == environment && r.path.starts_with(&row.path)
        }) {
            return Err(io::Error::new(
                io::ErrorKind::WouldBlock,
                "workspace contains a registration",
            ));
        }
        Ok(row)
    }

    pub(super) fn retire_creation(&mut self, id: Uuid, delete: bool) -> io::Result<()> {
        if let Some(mut c) = self.creations.iter().find(|c| c.id == id).cloned() {
            c.retirement = Some(if delete {
                Retirement::Deleted
            } else {
                Retirement::Unregistered
            });
            self.save(c)?;
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use rustx_execution_protocol::machine::DirectoryIdentity;

    #[test]
    fn managed_workspace_creation_never_crosses_environments() {
        let runtime = tempfile::tempdir().unwrap();
        let mut registry = Workspaces::open(runtime.path()).unwrap();
        let remote = EnvironmentId::new("bound");
        let source = registry
            .register(
                remote.clone(),
                ResolvedDirectory {
                    path: "/only/on/client".into(),
                    identity: DirectoryIdentity {
                        device: 3_u64.into(),
                        inode: 4_u64.into(),
                    },
                },
                None,
            )
            .unwrap();
        let root = Path::new("/client/workspaces");
        let mut request = CreationRequest {
            parent: None,
            environment_id: EnvironmentId::new("local"),
            caller: "owner".into(),
            origin: None,
            operation_id: Uuid::now_v7(),
            source_workspace_id: Some(source.id),
            revision: Some("reviewed".into()),
            display_name: "copy".into(),
        };
        assert!(registry.reserve(request.clone(), root).is_err());
        request.environment_id = remote.clone();
        let original = registry.reserve(request.clone(), root).unwrap();
        assert_eq!(
            registry
                .lookup(&remote, &request.caller, request.operation_id)
                .unwrap_err()
                .kind(),
            io::ErrorKind::WouldBlock
        );
        let mut reopened = Workspaces::open(runtime.path()).unwrap();
        assert_eq!(
            reopened.reserve(request.clone(), root).unwrap().id,
            original.id
        );
        assert!(
            reopened
                .reserve(request.clone(), Path::new("/different"))
                .is_err()
        );
        request.caller = "another".into();
        assert_ne!(
            reopened.reserve(request.clone(), root).unwrap().id,
            original.id
        );
        request.environment_id = EnvironmentId::new("local");
        assert!(reopened.reserve(request, root).is_err());
    }
}
