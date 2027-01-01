use super::{LocalExecutionEndpoint, SettingsError, SourceTarget, bound_discovery, digest};
use crate::local_runtime::{configuration::UserConfigManager, settings::SourceDirectory};
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};
use {
    crate::skills::{SkillDiagnostic, SkillDiscoveryOutcome, SkillPackage},
    rustx_packages::skills::source::SkillSource,
};

pub(super) struct Decision {
    pub(super) paused: bool,
    blocked: bool,
    pub(super) revision: Option<String>,
}

impl Decision {
    pub(super) fn diagnostic(&self, package: &SkillPackage) -> Option<SkillDiagnostic> {
        let source = package.source();
        let package = package.location().to_owned();
        if self.revision.is_none() {
            Some(SkillDiagnostic::DecisionUnavailable { source, package })
        } else if self.paused {
            Some(SkillDiagnostic::Paused { source, package })
        } else {
            None
        }
    }
}

fn decision_path(
    runtime: &Path,
    workspace: Option<&Path>,
    endpoint: Option<&LocalExecutionEndpoint>,
    package: &SkillPackage,
) -> Option<PathBuf> {
    let scope = match workspace {
        None => "user".to_owned(),
        Some(path) => {
            let (device, inode) = if let Some((_, id)) =
                endpoint.and_then(LocalExecutionEndpoint::mcp_workspace_identity)
            {
                (id.device.get(), id.inode.get())
            } else {
                let metadata = path.symlink_metadata().ok()?;
                if !metadata.is_dir() {
                    return None;
                }
                (metadata.dev(), metadata.ino())
            };
            digest(&(path, device, inode)).ok()?
        }
    };
    let key = digest(&(
        nix::unistd::geteuid().as_raw(),
        package.source(),
        package.name(),
        package.offered_source(),
    ))
    .ok()?;
    Some(runtime.join("skill-pauses").join(scope).join(key))
}

fn marker_revision(
    package: &SkillPackage,
    endpoint: Option<&LocalExecutionEndpoint>,
) -> Option<String> {
    let stamp = if endpoint.is_some() && package.source() == SkillSource::Workspace {
        package.client_revision.as_ref()?.revision.clone()
    } else {
        crate::skills::package::marker_stamp(package.instruction_source())?
    };
    digest(&(package.version_id(), stamp)).ok()
}

fn read(path: &Path) -> Result<Option<Vec<u8>>, SettingsError> {
    match SourceDirectory::open(path).map_err(SettingsError::Io)? {
        Some(directory) => directory
            .with_byte_limit(128)
            .read(path.file_name().ok_or(SettingsError::Invalid)?)
            .map_err(|_| SettingsError::Invalid),
        None => Ok(None),
    }
}

#[derive(PartialEq)]
enum HostChoice {
    Paused,
    Activated,
    Inherit,
}

struct CapturedDecision {
    path: PathBuf,
    marker: String,
    decision: Decision,
}

fn read_decision(
    runtime: &Path,
    workspace: Option<&Path>,
    endpoint: Option<&LocalExecutionEndpoint>,
    package: &SkillPackage,
) -> Option<CapturedDecision> {
    let path = decision_path(runtime, workspace, endpoint, package)?;
    let marker = marker_revision(package, endpoint)?;
    let local = read(&path).ok()?;
    let inherited = if workspace.is_some() && package.source() == SkillSource::User {
        read(&decision_path(runtime, None, None, package)?).ok()?
    } else {
        None
    };
    let decode = |record: Option<&[u8]>| match record {
        None => Some(HostChoice::Inherit),
        Some(b"paused") => Some(HostChoice::Paused),
        Some(bytes) if bytes.len() == 64 && bytes.iter().all(u8::is_ascii_hexdigit) => {
            Some(if bytes == marker.as_bytes() {
                HostChoice::Activated
            } else {
                HostChoice::Inherit
            })
        }
        Some(_) => None,
    };
    let record = match (decode(local.as_deref())?, decode(inherited.as_deref())?) {
        (HostChoice::Inherit, inherited) => inherited,
        (local, _) => local,
    };
    let paused = match record {
        HostChoice::Paused => true,
        HostChoice::Activated => false,
        HostChoice::Inherit => !package.enabled_by_default(),
    };
    let revision = digest(&(&path, &marker, &local, &inherited)).ok()?;
    Some(CapturedDecision {
        path,
        marker,
        decision: Decision {
            paused,
            blocked: record == HostChoice::Paused,
            revision: Some(revision),
        },
    })
}

pub(super) fn inspect(
    runtime: &Path,
    workspace: Option<&Path>,
    endpoint: Option<&LocalExecutionEndpoint>,
    package: &SkillPackage,
) -> Option<Decision> {
    package.plugin().is_none().then(|| {
        read_decision(runtime, workspace, endpoint, package).map_or(
            Decision {
                paused: true,
                blocked: true,
                revision: None,
            },
            |value| value.decision,
        )
    })
}

pub(in crate::local_runtime) fn apply_skill_pauses(
    runtime: &Path,
    workspace: Option<&Path>,
    endpoint: Option<&LocalExecutionEndpoint>,
    discovery: &mut SkillDiscoveryOutcome,
) -> Vec<Option<String>> {
    let mut decisions = Vec::with_capacity(discovery.packages.len());
    discovery.packages.retain_mut(|package| {
        let Some(decision) = inspect(runtime, workspace, endpoint, package) else {
            return true;
        };
        decisions.push(decision.revision.clone());
        if let Some(diagnostic) = decision.diagnostic(package) {
            discovery.diagnostics.push(diagnostic);
            return !decision.blocked;
        }
        if !package.enabled_by_default() {
            package.enable_for_snapshot();
        }
        true
    });
    discovery.diagnostics.sort();
    decisions
}

impl UserConfigManager {
    pub(in crate::local_runtime) fn set_skill_paused(
        &self,
        target: &SourceTarget,
        endpoint: Option<&LocalExecutionEndpoint>,
        name: &str,
        expected: &str,
        paused: bool,
    ) -> Result<String, SettingsError> {
        let conflict = |actual: String| SettingsError::Conflict {
            scope: target.scope(),
            expected: expected.into(),
            actual,
        };
        let workspace = target.workspace();
        let capture = || {
            let outcome = if let Some(endpoint) = endpoint {
                if Some(endpoint.workspace()) != workspace {
                    return Err(SettingsError::Invalid);
                }
                bound_discovery(self, endpoint)
                    .verify_bound(endpoint)
                    .map_err(|_| SettingsError::ExecutionUnavailable)?
            } else {
                target.validate()?;
                self.discover_skills(workspace)
                    .ok_or(SettingsError::Invalid)?
            };
            let package = outcome
                .packages
                .into_iter()
                .find(|p| p.name() == name)
                .ok_or_else(|| conflict("missing".into()))?;
            let captured = read_decision(self.runtime_root(), workspace, endpoint, &package)
                .ok_or(SettingsError::Invalid)?;
            let revision = captured.decision.revision.ok_or(SettingsError::Invalid)?;
            if revision != expected {
                return Err(conflict(revision));
            }
            Ok((captured.path, captured.marker, package))
        };
        let (path, _, _) = capture()?;
        let key = path.file_name().ok_or(SettingsError::Invalid)?;
        let directory = SourceDirectory::create(&path).map_err(SettingsError::Io)?;
        let _lock = directory.lock(key).map_err(SettingsError::Io)?;
        let (current, marker, package) = capture()?;
        if current != path {
            return Err(conflict("replaced".into()));
        }
        let record = if paused { "paused".to_owned() } else { marker };
        let stage = directory
            .stage(record.as_bytes())
            .map_err(SettingsError::Io)?;
        directory.confirm().map_err(SettingsError::Io)?;
        directory.replace(stage, key).map_err(SettingsError::Io)?;
        directory.sync().map_err(|_| SettingsError::Committed)?;
        read_decision(self.runtime_root(), workspace, endpoint, &package)
            .and_then(|captured| captured.decision.revision)
            .ok_or(SettingsError::Committed)
    }
}
