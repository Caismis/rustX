//! Native Skills discovery and paginated instruction reads, without model work.
use super::configuration::observation::{digest, encode};
use super::configuration::settings::{SettingsError, SourceTarget};
use super::session_runtime_manager::{LocalExecutionEndpoint, SessionRuntimeManager};
use base64::Engine as _;
use serde::{Deserialize, Serialize};
use std::{path::Path, sync::Arc};
use {
    crate::skills::{SkillDiagnostic, SkillProvenance},
    rustx_transcript::context::code_mode::SkillCatalogEntry,
};

mod display;
mod operations;
mod pauses;
use display::{SkillDisplay, read_display};
pub use display::{SkillDisplayWrite, SkillIconUpload};
pub(super) use pauses::apply_skill_pauses;

const SKILL_DIAGNOSTICS_LIMIT: usize = 32;
const SKILL_PAGE_DATA_BYTES: usize = 131_072;
const SKILL_DESCRIPTION_PREVIEW_BYTES: usize = 4096;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct SkillDescriptor {
    pub catalog: SkillCatalogEntry,
    pub provenance: SkillProvenance,
    pub metadata_revision: String,
    pub disable_model_invocation: bool,
    pub enabled_by_default: bool,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub paused: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub pause_revision: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub operation_revision: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub display: Option<SkillDisplay>,
}
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct SkillPage {
    pub data: Vec<SkillDescriptor>,
    pub diagnostics: Vec<SkillDiagnostic>,
    pub diagnostics_truncated: bool,
    pub next_offset: Option<usize>,
    pub revision: String,
}
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct SkillContent {
    pub skill: SkillDescriptor,
    pub revision: String,
    pub kind: SkillContentKind,
    pub data_base64: String,
    pub next_offset: Option<u64>,
}
fn descriptor(
    package: &crate::skills::SkillPackage,
    provenance: &SkillProvenance,
    decision: Option<pauses::Decision>,
    authoring_collection: Option<&Path>,
    endpoint: Option<&LocalExecutionEndpoint>,
) -> Result<Option<SkillDescriptor>, SettingsError> {
    let authoring_collection = authoring_collection.filter(|_| provenance.plugin.is_none());
    let bound_workspace = endpoint.filter(|_| {
        provenance.plugin.is_none()
            && package.source() == rustx_packages::skills::source::SkillSource::Workspace
    });
    let operation_revision = if let Some(endpoint) = bound_workspace {
        operations::BoundOperation::capture(package, endpoint)
            .ok()
            .flatten()
            .and_then(|operation| operation.revision(package).ok())
    } else {
        authoring_collection
            .and_then(|collection| operations::operation_revision(package, collection))
    };
    let mut skill = SkillDescriptor {
        catalog: SkillCatalogEntry {
            name: package.name().into(),
            description: package.description().into(),
            location: package.location().into(),
        },
        provenance: provenance.clone(),
        disable_model_invocation: package.disable_model_invocation(),
        enabled_by_default: package.enabled_by_default(),
        paused: decision.as_ref().is_some_and(|decision| decision.paused),
        pause_revision: decision.and_then(|decision| decision.revision),
        operation_revision,
        metadata_revision: digest(&package.definition())
            .map_err(|error| SettingsError::Io(std::io::Error::other(error)))?,
        display: match (authoring_collection, endpoint) {
            (Some(collection), _) => read_display(package, collection),
            (None, Some(endpoint))
                if provenance.plugin.is_none()
                    && package.source()
                        == rustx_packages::skills::source::SkillSource::Workspace =>
            {
                display::read_bound_display(package, endpoint)
            }
            _ => None,
        },
    };
    let limit = SKILL_PAGE_DATA_BYTES - 2;
    if rustx_bounded_file::json_fits(&skill, limit) {
        return Ok(Some(skill));
    }
    let description = &mut skill.catalog.description;
    if description.len() > SKILL_DESCRIPTION_PREVIEW_BYTES {
        description.truncate(description.floor_char_boundary(SKILL_DESCRIPTION_PREVIEW_BYTES));
        description.push('…');
        if rustx_bounded_file::json_fits(&skill, limit) {
            return Ok(Some(skill));
        }
    }
    skill.provenance.shadowed.clear();
    if rustx_bounded_file::json_fits(&skill, limit) {
        return Ok(Some(skill));
    }
    skill.display = None;
    Ok(rustx_bounded_file::json_fits(&skill, limit).then_some(skill))
}
fn skill_collection(
    configuration: &super::configuration::UserConfigManager,
    target: &SourceTarget,
    source: rustx_packages::skills::source::SkillSource,
    bound: bool,
) -> Option<std::path::PathBuf> {
    let target = match source {
        rustx_packages::skills::source::SkillSource::User => &SourceTarget::User,
        rustx_packages::skills::source::SkillSource::Workspace if bound => return None,
        rustx_packages::skills::source::SkillSource::Workspace => target,
    };
    Some(
        configuration
            .resource_root(target)
            .join(rustx_packages::skills::source::SKILLS_ROOT),
    )
}

fn bound_discovery(
    configuration: &super::configuration::UserConfigManager,
    endpoint: &LocalExecutionEndpoint,
) -> crate::skills::SkillDiscovery {
    crate::skills::SkillDiscovery::with_config(crate::skills::SkillDiscoveryConfig {
        automatic: rustx_packages::skills::source::automatic_skill_roots(
            Some(&configuration.sources.home_directory),
            endpoint.workspace(),
        ),
    })
    .with_cancellation(configuration.resource_io.clone())
}

pub(super) fn write_bound_display(
    configuration: &super::configuration::UserConfigManager,
    endpoint: &LocalExecutionEndpoint,
    name: &str,
    expected: &str,
    authored: SkillDisplayWrite,
    upload: Option<&SkillIconUpload>,
) -> Result<String, SettingsError> {
    let discovery = bound_discovery(configuration, endpoint)
        .verify_bound(endpoint)
        .map_err(|_| SettingsError::ExecutionUnavailable)?;
    let package = discovery
        .packages
        .iter()
        .find(|package| {
            package.name() == name
                && package.source() == rustx_packages::skills::source::SkillSource::Workspace
        })
        .ok_or(SettingsError::Invalid)?;
    display::write_bound_display(package, endpoint, expected, authored, upload)
}

pub(super) fn delete_bound_skill(
    configuration: &super::configuration::UserConfigManager,
    endpoint: &LocalExecutionEndpoint,
    name: &str,
    expected: &str,
) -> Result<String, SettingsError> {
    let discovery = bound_discovery(configuration, endpoint)
        .verify_bound(endpoint)
        .map_err(|_| SettingsError::ExecutionUnavailable)?;
    let package = discovery.packages.iter().find(|package| {
        package.name() == name
            && package.source() == rustx_packages::skills::source::SkillSource::Workspace
    });
    let scope = crate::runtime::resources::SourceScope::Workspace;
    let conflict = |actual: String| SettingsError::Conflict {
        scope,
        expected: expected.into(),
        actual,
    };
    if expected.starts_with("restore:") {
        let restore =
            operations::Restore::capture(endpoint.workspace(), Some(endpoint), &discovery, name)
                .ok_or_else(|| conflict("missing".into()))?;
        if restore.revision != expected {
            return Err(conflict(restore.revision));
        }
        restore
            .bound
            .ok_or(SettingsError::Invalid)?
            .retire(endpoint)
            .map_err(super::plugin_management::directory::source_io)?;
        return Ok("missing".into());
    }
    let package = package.ok_or_else(|| conflict("missing".into()))?;
    let operation = operations::BoundOperation::capture(package, endpoint)
        .map_err(super::plugin_management::directory::source_io)?
        .ok_or(SettingsError::Invalid)?;
    let actual = operation.revision(package)?;
    if actual != expected {
        return Err(conflict(actual));
    }
    operation.retire(endpoint).map_err(|error| {
        if matches!(
            error.kind(),
            std::io::ErrorKind::NotFound | std::io::ErrorKind::AlreadyExists
        ) {
            let actual = operations::BoundOperation::capture(package, endpoint)
                .ok()
                .flatten()
                .and_then(|operation| operation.revision(package).ok())
                .unwrap_or_else(|| "missing".into());
            conflict(actual)
        } else {
            super::plugin_management::directory::source_io(error)
        }
    })?;
    Ok("missing".into())
}

fn discover(
    configuration: &super::configuration::UserConfigManager,
    target: &SourceTarget,
    endpoint: Option<&Arc<LocalExecutionEndpoint>>,
) -> Result<crate::skills::SkillDiscoveryOutcome, SettingsError> {
    let mut skills = if let Some(endpoint) = endpoint {
        bound_discovery(configuration, endpoint)
            .discover_bound(endpoint)
            .map_err(|_| SettingsError::ExecutionUnavailable)?
    } else {
        target.validate()?;
        configuration
            .discover_skills(target.workspace())
            .ok_or(SettingsError::Invalid)?
    };
    skills.admit_plugin_packages(plugin_skills(configuration, target, endpoint));
    Ok(skills)
}

fn plugin_skills(
    configuration: &super::configuration::UserConfigManager,
    target: &SourceTarget,
    endpoint: Option<&Arc<LocalExecutionEndpoint>>,
) -> Vec<crate::skills::SkillPackage> {
    let Ok((catalogs, bindings)) =
        configuration.configured_plugin_components(target, endpoint.map(Arc::as_ref))
    else {
        return Vec::new();
    };
    super::configuration::capture::plugin_skill_packages(&catalogs, &bindings)
}

fn verify_selected_skill(
    configuration: &super::configuration::UserConfigManager,
    target: &SourceTarget,
    endpoint: Option<&Arc<LocalExecutionEndpoint>>,
    captured: &crate::skills::SkillDiscoveryOutcome,
    name: &str,
) -> Result<(), SettingsError> {
    let current = if let Some(endpoint) = endpoint {
        let mut current = bound_discovery(configuration, endpoint)
            .verify_bound(endpoint)
            .map_err(|_| SettingsError::ExecutionUnavailable)?;
        current.admit_plugin_packages(plugin_skills(configuration, target, Some(endpoint)));
        current
    } else {
        discover(configuration, target, None)?
    };
    let package = captured
        .packages
        .iter()
        .find(|package| package.name() == name)
        .ok_or(SettingsError::Invalid)?;
    let provenance = captured
        .provenance
        .iter()
        .find(|provenance| provenance.name == name)
        .ok_or(SettingsError::Invalid)?;
    if !current.packages.iter().any(|current| current == package)
        || !current
            .provenance
            .iter()
            .any(|current| current == provenance)
    {
        return Err(SettingsError::Invalid);
    }
    Ok(())
}

fn read_instructions(
    endpoint: Option<&LocalExecutionEndpoint>,
    path: &Path,
    offset: u64,
    max_bytes: usize,
) -> Result<(String, Option<u64>, String), SettingsError> {
    if let Some(endpoint) = endpoint {
        let deadline =
            std::time::Instant::now() + rustx_execution_protocol::transport::PAGE_REQUEST_TIMEOUT;
        let chunk = endpoint
            .read_workspace_source(path, deadline, |data, relative| {
                data.read_range_admitted(
                    relative,
                    offset,
                    u32::try_from(max_bytes).expect("bounded page"),
                    None,
                    deadline,
                    || Ok(()),
                    || (),
                )
            })
            .map_err(|_| SettingsError::ExecutionUnavailable)?;
        return Ok((
            base64::engine::general_purpose::STANDARD.encode(chunk.bytes),
            chunk.next_offset,
            chunk.metadata.revision,
        ));
    }
    let directory = rustx_packages::package_io::PackageDirectory::open(
        path.parent().ok_or(SettingsError::Invalid)?,
    )
    .map_err(|_| SettingsError::Invalid)?;
    let chunk = super::environment::files::read_range(
        &directory,
        Path::new(path.file_name().ok_or(SettingsError::Invalid)?),
        offset,
        max_bytes,
        None,
    )
    .map_err(SettingsError::Io)?;
    Ok((
        chunk.data_base64,
        chunk.next_offset,
        chunk.metadata.revision,
    ))
}

fn project_restore_revisions(
    target: &SourceTarget,
    endpoint: Option<&LocalExecutionEndpoint>,
    discovery: &mut crate::skills::SkillDiscoveryOutcome,
) {
    let Some(workspace) = target.workspace() else {
        return;
    };
    for fact in discovery
        .diagnostics
        .iter_mut()
        .take(SKILL_DIAGNOSTICS_LIMIT)
    {
        let SkillDiagnostic::PackageInvalid {
            source: rustx_packages::skills::source::SkillSource::Workspace,
            package,
            revision,
            ..
        } = fact
        else {
            continue;
        };
        *revision = discovery
            .invalid
            .iter()
            .find(|row| row.location == *package)
            .and_then(|row| {
                operations::Restore::from_marker(workspace, endpoint, row, revision.as_deref()?)
            })
            .map(|operation| operation.revision);
    }
}

impl SessionRuntimeManager {
    #[allow(clippy::too_many_arguments)]
    pub(crate) async fn skill_page(
        &self,
        target: SourceTarget,
        endpoint: Option<Arc<LocalExecutionEndpoint>>,
        offset: usize,
        limit: usize,
        expected: Option<String>,
        owner: impl Send + 'static,
    ) -> Result<SkillPage, SettingsError> {
        if !(1..=32).contains(&limit) {
            return Err(SettingsError::Invalid);
        }
        let configuration = self.configuration.clone();
        tokio::task::spawn_blocking(move || {
            let _owner = owner;
            #[cfg(test)]
            native_gate(&configuration.sources.config_path);
            let mut discovered = discover(&configuration, &target, endpoint.as_ref())?;
            project_restore_revisions(&target, endpoint.as_deref(), &mut discovered);
            let mut descriptors = Vec::new();
            let mut all_diagnostics = discovered.diagnostics;
            for package in &discovered.packages {
                let provenance = discovered
                    .provenance
                    .iter()
                    .find(|entry| entry.name == package.name())
                    .ok_or(SettingsError::Invalid)?;
                let collection = skill_collection(
                    &configuration,
                    &target,
                    package.source(),
                    endpoint.is_some(),
                );
                let decision = pauses::inspect(
                    &configuration.sources.runtime_root,
                    target.workspace(),
                    endpoint.as_deref(),
                    package,
                );
                if let Some(fact) = decision
                    .as_ref()
                    .and_then(|decision| decision.diagnostic(package))
                {
                    all_diagnostics.push(fact);
                }
                match descriptor(
                    package,
                    provenance,
                    decision,
                    collection.as_deref(),
                    endpoint.as_deref(),
                )? {
                    Some(descriptor) => descriptors.push(descriptor),
                    None => all_diagnostics.push(SkillDiagnostic::PackageWarning {
                        source: provenance.source,
                        package: provenance.location.clone(),
                        detail: "Skill identity is too large to display".into(),
                    }),
                }
            }
            let revision = digest(&(&descriptors, &all_diagnostics))
                .map_err(|error| SettingsError::Io(std::io::Error::other(error)))?;
            if let Some(expected) = expected
                && expected != revision
            {
                return Err(SettingsError::Conflict {
                    scope: target.scope(),
                    expected,
                    actual: revision,
                });
            }
            let total = descriptors.len();
            if offset > total {
                return Err(SettingsError::Invalid);
            }
            let mut data = Vec::new();
            for descriptor in descriptors.into_iter().skip(offset).take(limit) {
                data.push(descriptor);
                if !rustx_bounded_file::json_fits(&data, SKILL_PAGE_DATA_BYTES) {
                    data.pop();
                    break;
                }
            }
            let next_offset = (offset + data.len() < total).then_some(offset + data.len());
            let mut diagnostics = Vec::new();
            let diagnostic_count = all_diagnostics.len();
            for diagnostic in all_diagnostics.into_iter().take(SKILL_DIAGNOSTICS_LIMIT) {
                diagnostics.push(diagnostic);
                if !rustx_bounded_file::json_fits(&diagnostics, 65_536) {
                    diagnostics.pop();
                    break;
                }
            }
            Ok(SkillPage {
                data,
                diagnostics_truncated: diagnostic_count > diagnostics.len(),
                diagnostics,
                next_offset,
                revision,
            })
        })
        .await
        .map_err(|error| SettingsError::Io(std::io::Error::other(error)))?
    }
    #[allow(clippy::too_many_arguments)]
    pub(crate) async fn skill_read(
        &self,
        target: SourceTarget,
        endpoint: Option<Arc<LocalExecutionEndpoint>>,
        name: String,
        kind: SkillContentKind,
        offset: u64,
        max_bytes: usize,
        expected: Option<String>,
        owner: impl Send + 'static,
    ) -> Result<SkillContent, SettingsError> {
        if !(1..=65_536).contains(&max_bytes) {
            return Err(SettingsError::Invalid);
        }
        let configuration = self.configuration.clone();
        tokio::task::spawn_blocking(move || {
            let _owner = owner;
            #[cfg(test)]
            native_gate(&configuration.sources.config_path);
            let (discovered, captured) = if let Some(endpoint) = endpoint.as_ref() {
                let (mut projected, mut captured) = bound_discovery(&configuration, endpoint)
                    .discover_bound_observed(endpoint, &mut None, Clone::clone)
                    .map_err(|_| SettingsError::ExecutionUnavailable)?;
                let plugins = plugin_skills(&configuration, &target, Some(endpoint));
                projected.admit_plugin_packages(plugins.clone());
                captured.admit_plugin_packages(plugins);
                (projected, Some(captured))
            } else {
                (discover(&configuration, &target, None)?, None)
            };
            let package = discovered
                .packages
                .iter()
                .find(|package| package.name() == name)
                .ok_or(SettingsError::Invalid)?;
            let provenance = discovered
                .provenance
                .iter()
                .find(|provenance| provenance.name == name)
                .ok_or(SettingsError::Invalid)?;
            let collection = skill_collection(
                &configuration,
                &target,
                package.source(),
                endpoint.is_some(),
            );
            let skill = descriptor(
                package,
                provenance,
                pauses::inspect(
                    &configuration.sources.runtime_root,
                    target.workspace(),
                    endpoint.as_deref(),
                    package,
                ),
                collection.as_deref(),
                endpoint.as_deref(),
            )?
            .ok_or(SettingsError::Invalid)?;
            let (data_base64, next_offset, revision) = match kind {
                SkillContentKind::Instructions => {
                    let workspace = endpoint.as_deref().filter(|_| {
                        package.source() == rustx_packages::skills::source::SkillSource::Workspace
                    });
                    read_instructions(workspace, package.instruction_source(), offset, max_bytes)?
                }
                SkillContentKind::Metadata => {
                    let (bytes, total) = encode(&package.definition(), offset, max_bytes)
                        .map_err(|error| SettingsError::Io(std::io::Error::other(error)))?;
                    if offset > total {
                        return Err(SettingsError::Invalid);
                    }
                    let end = offset + bytes.len() as u64;
                    (
                        base64::engine::general_purpose::STANDARD.encode(bytes),
                        (end < total).then_some(end),
                        skill.metadata_revision.clone(),
                    )
                }
            };
            #[cfg(test)]
            read_page_gate(&configuration.sources.config_path);
            verify_selected_skill(
                &configuration,
                &target,
                endpoint.as_ref(),
                captured.as_ref().unwrap_or(&discovered),
                &name,
            )?;
            if let Some(expected) = expected
                && expected != revision
            {
                return Err(SettingsError::Conflict {
                    scope: target.scope(),
                    expected,
                    actual: revision,
                });
            }
            Ok(SkillContent {
                skill,
                revision,
                kind,
                data_base64,
                next_offset,
            })
        })
        .await
        .map_err(|error| SettingsError::Io(std::io::Error::other(error)))?
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum SkillContentKind {
    Instructions,
    Metadata,
}

#[cfg(test)]
type NativeGate = (
    tokio::sync::oneshot::Sender<()>,
    std::sync::mpsc::Receiver<()>,
);
#[cfg(test)]
static NATIVE_GATES: std::sync::LazyLock<
    std::sync::Mutex<std::collections::BTreeMap<std::path::PathBuf, NativeGate>>,
> = std::sync::LazyLock::new(|| std::sync::Mutex::new(std::collections::BTreeMap::new()));
#[cfg(test)]
pub(crate) fn install_native_gate(path: std::path::PathBuf, gate: NativeGate) {
    assert!(NATIVE_GATES.lock().unwrap().insert(path, gate).is_none());
}
#[cfg(test)]
fn native_gate(path: &Path) {
    let gate = NATIVE_GATES.lock().unwrap().remove(path);
    if let Some((entered, release)) = gate {
        let _ = entered.send(());
        release.recv().unwrap();
    }
}

#[cfg(test)]
static READ_PAGE_GATES: std::sync::LazyLock<
    std::sync::Mutex<std::collections::BTreeMap<std::path::PathBuf, NativeGate>>,
> = std::sync::LazyLock::new(|| std::sync::Mutex::new(std::collections::BTreeMap::new()));
#[cfg(test)]
pub(crate) fn install_read_page_gate(path: std::path::PathBuf, gate: NativeGate) {
    assert!(READ_PAGE_GATES.lock().unwrap().insert(path, gate).is_none());
}
#[cfg(test)]
fn read_page_gate(path: &Path) {
    let gate = READ_PAGE_GATES.lock().unwrap().remove(path);
    if let Some((entered, release)) = gate {
        let _ = entered.send(());
        release.recv().unwrap();
    }
}
