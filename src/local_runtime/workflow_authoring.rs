//! Native file-backed Workflow authoring (Issue #491).
//!
//! One Workflow is one canonical YAML file physically owned by exactly one
//! source scope: `~/rustx/.agents/workflows/<id>.yaml` for the User scope
//! (presented as Global) and `<workspace>/.agents/workflows/<id>.yaml` for a
//! Workspace. This owner lists and reads exactly those files — never the
//! merged effective catalog — checks candidate documents offline, and builds
//! the canonical bytes of each Workflow source mutation. Every commit goes
//! through the one native source publication primitive
//! (`UserConfigManager::write_source_settings`), so a Workflow write has the
//! same revision fence, writer lock, staging, atomic replacement, durability
//! and uncertainty rules as every other authored source.
//!
//! Nothing here creates a Session, prepares a source, connects, contacts a
//! provider, reads a credential or runs a node.
use super::configuration::UserConfigManager;
use super::configuration::settings::{SettingsError, SourceTarget};
use super::settings::SourceDirectory;
use crate::runtime::resources::RuntimeResourceLoadError;
use crate::runtime::workflow::{MAX_WORKFLOW_DIAGNOSTIC_BYTES, WorkflowId};
use crate::workflow_file::WorkflowFileDocument;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::ffi::OsStr;
use std::path::{Path, PathBuf};

mod agents;
pub use agents::WorkflowAgentInspection;
mod analysis;
mod candidate;
pub use analysis::WorkflowAnalysisReport;
pub(super) use analysis::analyze_candidate;
mod check;
mod model_choices;
#[cfg(test)]
mod tests;

pub use candidate::WorkflowEdit;
pub(super) use candidate::{candidate, candidate_from_source};
pub use check::{WorkflowCheckReport, WorkflowDependencies, WorkflowStructure};
pub(super) use model_choices::captured_model_choices;
pub use model_choices::{WorkflowModelChoices, WorkflowModelChoicesQuery};

/// The byte bound of a description in the bounded library listing.
pub const MAX_LISTED_DESCRIPTION_BYTES: usize = 512;
/// The UTF-8 byte bound of a diagnostic's authored path.
pub const MAX_DIAGNOSTIC_PATH_BYTES: usize = 512;
/// The serialized byte budget for one Workflow library preview.
const MAX_LISTED_ENTRY_BYTES: usize = 7 * 1024;
/// The largest integer magnitude a browser JSON number preserves exactly.
const MAX_EXACT_BROWSER_INTEGER: u64 = (1 << 53) - 1;
/// The magnitude from which a browser prints an integral binary64 in
/// exponent form, which still reads back as a native float.
const MIN_EXPONENT_FORM: f64 = 1e21;

/// One bounded native diagnostic of a Workflow file or candidate.
///
/// `path` is the native authored field path (`block.nodes.<id>.…`, `$` for the
/// document) so a client can select the owning block, node and field. Reasons
/// and corrections are static native text; `detail` is the bounded compiler
/// rejection. Parser messages, unknown field names and authored values are
/// never copied here.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct WorkflowDiagnostic {
    pub path: String,
    pub category: String,
    pub reason: String,
    pub correction: Option<String>,
    pub detail: Option<String>,
    pub line: Option<usize>,
    pub column: Option<usize>,
}

impl WorkflowDiagnostic {
    fn new(path: impl Into<String>, category: &str, reason: &str) -> Self {
        Self {
            path: path.into(),
            category: category.into(),
            reason: reason.into(),
            correction: None,
            detail: None,
            line: None,
            column: None,
        }
    }

    pub(super) fn from_resource(error: &RuntimeResourceLoadError) -> Self {
        let path = error
            .field_path
            .as_deref()
            .filter(|path| !path.starts_with("workflows") && !path.starts_with("resources"))
            .unwrap_or("$");
        Self {
            path: bounded_path(path),
            category: error.inspection.category.unwrap_or("resource").into(),
            reason: error
                .diagnostic_reason
                .unwrap_or("Workflow file cannot be read as one bounded regular YAML file")
                .into(),
            correction: error.inspection.correction.map(Into::into),
            detail: error
                .inspection
                .detail
                .as_deref()
                .map(|detail| bounded(detail, MAX_WORKFLOW_DIAGNOSTIC_BYTES)),
            line: error.inspection.line,
            column: error.inspection.column,
        }
    }
}

/// An authored path within `MAX_DIAGNOSTIC_PATH_BYTES`. A longer one (an
/// oversized invalid identity, say) keeps its longest whole-component
/// prefix, so it still locates the owning block; `$` when none fits.
fn bounded_path(path: &str) -> String {
    if path.len() <= MAX_DIAGNOSTIC_PATH_BYTES {
        return path.into();
    }
    let mut end = 0;
    for (index, _) in path.match_indices('.') {
        if index > MAX_DIAGNOSTIC_PATH_BYTES {
            break;
        }
        end = index;
    }
    if end == 0 {
        "$".into()
    } else {
        path[..end].into()
    }
}

/// One file physically owned by the listed scope.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct WorkflowFileSummary {
    /// The file's basename, lossily decoded for presentation.
    pub file_name: String,
    /// The native identity; absent when the filename is not a Workflow id.
    pub id: Option<WorkflowId>,
    /// The location relative to the scope's owning directory, e.g.
    /// `.agents/workflows/<id>.yaml`.
    pub relative_path: String,
    /// Exact byte revision, the CAS token of edits, copies and deletion.
    pub revision: String,
    pub byte_length: u64,
    /// Last modification in milliseconds since the Unix epoch, when known.
    pub modified_ms: Option<i64>,
    /// The bounded authored description of a parseable document.
    pub description: Option<String>,
    /// How people see a parseable document, its description bounded.
    pub display: Option<crate::workflow_file::WorkflowDisplay>,
    /// Root-block node count of a parseable document.
    pub nodes: Option<usize>,
    /// Why this file is not a valid Workflow program.
    pub diagnostic: Option<WorkflowDiagnostic>,
    /// Informational: a Workspace file whose id also names a User (Global)
    /// file, which it shadows in this Workspace. Edits never redirect.
    pub shadows_global: bool,
    /// Enabled for this scope's Sessions: named by the scope's own
    /// `agent.workflows`. A file that fails its check is never admitted.
    pub enabled: bool,
}

/// The Workflow files physically owned by one source scope.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct WorkflowLibrary {
    pub target: SourceTarget,
    /// The canonical directory owning this scope's Workflow files.
    pub directory: PathBuf,
    /// The CAS token of an absent file: the expected revision of a create or
    /// copy destination.
    pub absent_revision: String,
    /// Files in deterministic byte order of their basenames.
    pub files: Vec<WorkflowFileSummary>,
    /// A directory-level failure; `files` is then empty, never partial.
    pub diagnostic: Option<WorkflowDiagnostic>,
    /// The revision of the scope's `rustx.toml`, the CAS token of enabling
    /// or disabling a file; absent while that document does not parse.
    pub configuration_revision: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct WorkflowAgentChoices {
    pub main: Option<crate::capabilities::selection::ToolSelectionDocument>,
    pub agents: std::collections::BTreeMap<
        crate::runtime::subagent::SubagentName,
        crate::capabilities::selection::ToolSelectionDocument,
    >,
    pub sources: Vec<crate::capabilities::ToolSourceId>,
    pub skills: Vec<String>,
}

/// The native names an author can choose from in this scope: discovered
/// named Agent profiles and the builtin Tools a Tool node can select.
/// Choices, never admission: the native check decides.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct WorkflowVocabulary {
    pub resources: Option<Box<WorkflowAgentChoices>>,
    pub agent_nodes: Vec<WorkflowAgentInspection>,
    pub profiles: Vec<crate::runtime::subagent::SubagentName>,
    pub builtin_tools: Vec<crate::runtime::workflow::WorkflowToolChoice>,
}

/// The complete authorized source of one exact Workflow file.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
#[schemars(rename = "WorkflowSource")]
pub struct WorkflowSource<D = Box<WorkflowFileDocument>> {
    pub target: SourceTarget,
    pub id: WorkflowId,
    pub path: PathBuf,
    pub relative_path: String,
    /// The exact byte revision; the absent revision when the file is missing.
    pub revision: String,
    pub present: bool,
    pub modified_ms: Option<i64>,
    /// The parsed native definition. Absent for a missing, unparseable or
    /// browser-unrepresentable file, whose bytes stay untouched on disk.
    pub document: Option<D>,
    /// The first structural (parse or compile) or representability failure.
    pub diagnostic: Option<WorkflowDiagnostic>,
    pub vocabulary: WorkflowVocabulary,
}

/// The fixed native locations of one source scope.
struct Scope {
    /// The authorization boundary of resource reads.
    boundary: PathBuf,
    /// The directory owning the scope's Workflow files.
    directory: PathBuf,
    /// The base of scope-relative presentation paths.
    base: PathBuf,
}

impl Scope {
    fn of(manager: &UserConfigManager, target: &SourceTarget) -> Self {
        let resources = manager.resource_root(target);
        let base = match target {
            SourceTarget::User => resources
                .parent()
                .map_or_else(|| resources.clone(), Path::to_path_buf),
            SourceTarget::Workspace { directory } => directory.clone(),
        };
        let boundary = match target {
            SourceTarget::User => resources.clone(),
            SourceTarget::Workspace { directory } => directory.clone(),
        };
        Self {
            boundary,
            directory: resources.join("workflows"),
            base,
        }
    }

    fn relative(&self, path: &Path) -> String {
        path.strip_prefix(&self.base)
            .unwrap_or(path)
            .to_string_lossy()
            .into_owned()
    }
}

/// The canonical file of one Workflow identity in one source scope.
pub(super) fn file_path(
    manager: &UserConfigManager,
    target: &SourceTarget,
    id: &WorkflowId,
) -> PathBuf {
    Scope::of(manager, target).directory.join(file_name(id))
}

fn file_name(id: &WorkflowId) -> String {
    format!("{id}.yaml")
}

fn modified_ms(path: &Path) -> Option<i64> {
    let modified = std::fs::symlink_metadata(path).ok()?.modified().ok()?;
    let duration = modified.duration_since(std::time::UNIX_EPOCH).ok()?;
    i64::try_from(duration.as_millis()).ok()
}

fn bounded(text: &str, limit: usize) -> String {
    let mut end = text.len().min(limit);
    while !text.is_char_boundary(end) {
        end -= 1;
    }
    text[..end].to_owned()
}

/// The number contract of Workflow authoring across the browser boundary.
///
/// Workflow documents cross the App Server as JSON, and the browser reads
/// every JSON number as one binary64 and writes it back as the shortest
/// decimal of that binary64. A native number is editable exactly when that
/// round trip returns the same native number:
///
/// - an integer survives within ±(2^53 − 1);
/// - a float survives unless it is integral below 1e21 (or −0.0): the
///   browser would write `1.0` back as the integer `1`, which native types
///   differently.
///
/// The first other number makes a file read-only in the editor, and a
/// candidate carrying one is rejected, so a browser can neither receive a
/// number it would change nor commit one it already changed.
pub(super) fn unrepresentable_number(
    definition: &WorkflowFileDocument,
) -> Option<WorkflowDiagnostic> {
    fn exact(number: &serde_json::Number) -> bool {
        if let Some(n) = number.as_u64() {
            return n <= MAX_EXACT_BROWSER_INTEGER;
        }
        if let Some(n) = number.as_i64() {
            return n.unsigned_abs() <= MAX_EXACT_BROWSER_INTEGER;
        }
        number.as_f64().is_some_and(|n| {
            n.is_finite()
                && (n.fract() != 0.0 || n.abs() >= MIN_EXPONENT_FORM)
                && !(n == 0.0 && n.is_sign_negative())
        })
    }
    fn find(value: &Value, path: &mut Vec<String>) -> bool {
        match value {
            Value::Number(number) => !exact(number),
            Value::Array(values) => values.iter().enumerate().any(|(index, value)| {
                path.push(index.to_string());
                let found = find(value, path);
                if !found {
                    path.pop();
                }
                found
            }),
            Value::Object(fields) => fields.iter().any(|(key, value)| {
                path.push(key.clone());
                let found = find(value, path);
                if !found {
                    path.pop();
                }
                found
            }),
            _ => false,
        }
    }
    let value = serde_json::to_value(&definition.definition).ok()?;
    let mut path = Vec::new();
    find(&value, &mut path).then(|| WorkflowDiagnostic {
        correction: Some(
            "use an integer within ±9007199254740991 or a non-integral number, or edit this file outside the browser editor"
                .into(),
        ),
        ..WorkflowDiagnostic::new(
            bounded_path(&path.join(".")),
            "unsupported_number",
            "the browser editor cannot preserve this number exactly",
        )
    })
}

fn read_diagnostic(error: &crate::runtime_client::types::RuntimeClientError) -> WorkflowDiagnostic {
    if matches!(error, crate::runtime_client::types::RuntimeClientError::InvalidRequest { message } if message.contains("authored source exceeds 16 MiB"))
    {
        let mut diagnostic = WorkflowDiagnostic::new(
            "$",
            "source_size",
            "Workflow serialized source exceeds 16 MiB (16777216 bytes)",
        );
        diagnostic.correction = Some(
            "reduce the serialized file with an external editor before loading it again".into(),
        );
        diagnostic
    } else {
        WorkflowDiagnostic::new(
            "$",
            "resource",
            "Workflow file cannot be read as one regular file",
        )
    }
}

/// Parse a present file into an editable document, or explain why not.
fn parse(
    id: &WorkflowId,
    path: &Path,
    bytes: &[u8],
) -> (
    Option<WorkflowFileDocument>,
    Option<WorkflowDiagnostic>,
    Option<crate::runtime::workflow::WorkflowProgram>,
) {
    let definition = match super::workflow_resources::parse_source(id, path, bytes) {
        Ok(definition) => definition,
        Err(error) => return (None, Some(WorkflowDiagnostic::from_resource(&error)), None),
    };
    if let Some(diagnostic) = unrepresentable_number(&definition) {
        return (None, Some(diagnostic), None);
    }
    let program =
        super::workflow_resources::compile_definition(id, path, definition.definition.clone());
    let diagnostic = program
        .as_ref()
        .err()
        .map(WorkflowDiagnostic::from_resource);
    let diagnostic = diagnostic.or_else(|| {
        definition
            .presentation_diagnostics(&crate::runtime::workflow::authoring::declared_output)
            .first()
            .map(presentation_diagnostic)
    });
    (Some(definition), diagnostic, program.ok())
}

/// The bounded facts of one listed file, derived from exactly the bytes its
/// revision names; `None` when it was removed after enumeration.
fn summarize(
    scope: &Scope,
    directory: &SourceDirectory,
    path: &Path,
    shadows_global: bool,
) -> Option<WorkflowFileSummary> {
    let name = path.file_name()?;
    let mut summary = summary_row(scope, path, shadows_global, modified_ms(path))?;
    let bytes = match directory.read(name) {
        Ok(Some(bytes)) => bytes,
        Ok(None) => return None,
        Err(error) => {
            summary.byte_length =
                std::fs::symlink_metadata(path).map_or(0, |metadata| metadata.len());
            summary.diagnostic = Some(read_diagnostic(&error));
            return Some(summary);
        }
    };
    Some(fill_summary(summary, path, &bytes))
}

fn summary_row(
    scope: &Scope,
    path: &Path,
    shadows_global: bool,
    modified_ms: Option<i64>,
) -> Option<WorkflowFileSummary> {
    Some(WorkflowFileSummary {
        relative_path: scope.relative(path),
        file_name: path.file_name()?.to_string_lossy().into_owned(),
        id: path
            .file_stem()
            .and_then(OsStr::to_str)
            .and_then(|stem| WorkflowId::parse(stem).ok()),
        revision: String::new(),
        byte_length: 0,
        modified_ms,
        description: None,
        display: None,
        nodes: None,
        diagnostic: None,
        shadows_global,
        enabled: false,
    })
}

fn fill_summary(
    mut summary: WorkflowFileSummary,
    path: &Path,
    bytes: &[u8],
) -> WorkflowFileSummary {
    let (definition, diagnostic, _) = match &summary.id {
        Some(id) => parse(id, path, bytes),
        None => (
            None,
            Some(WorkflowDiagnostic {
                correction: Some(
                    "rename the file to <id>.yaml with a lowercase [a-z0-9_-] id".into(),
                ),
                ..WorkflowDiagnostic::new(
                    "$",
                    "identity",
                    "the filename is not a valid Workflow identity",
                )
            }),
            None,
        ),
    };
    summary.revision = super::settings::revision(Some(bytes));
    summary.byte_length = bytes.len() as u64;
    summary.description = definition.as_ref().map(|definition| {
        bounded(
            &definition.definition.description,
            MAX_LISTED_DESCRIPTION_BYTES,
        )
    });
    summary.display = definition
        .as_ref()
        .and_then(|definition| definition.editor.as_ref()?.display.clone())
        .map(|mut display| {
            display.description = display
                .description
                .map(|text| bounded(&text, MAX_LISTED_DESCRIPTION_BYTES));
            display
        });
    summary.nodes = definition
        .as_ref()
        .map(|definition| definition.definition.block.nodes.len());
    summary.diagnostic = diagnostic;
    fit_listing_share(summary)
}

/// Keep one entry within its fixed listing share. Only an entry authored
/// to the extreme is reduced, from the least to the most locating fact: the
/// compiler detail, then the diagnostic path, then the descriptions. Its
/// identity, revision and diagnostic category always remain, so an invalid
/// file stays discoverable and never displaces another entry.
fn fit_listing_share(mut summary: WorkflowFileSummary) -> WorkflowFileSummary {
    let fits = |summary: &WorkflowFileSummary| {
        serde_json::to_vec(summary).is_ok_and(|json| json.len() <= MAX_LISTED_ENTRY_BYTES)
    };
    if fits(&summary) {
        return summary;
    }
    if let Some(diagnostic) = &mut summary.diagnostic {
        diagnostic.detail = None;
    }
    if fits(&summary) {
        return summary;
    }
    if let Some(diagnostic) = &mut summary.diagnostic {
        diagnostic.path = "$".into();
    }
    if fits(&summary) {
        return summary;
    }
    summary.description = None;
    if fits(&summary) {
        return summary;
    }
    if let Some(display) = &mut summary.display {
        display.description = None;
    }
    summary
}

impl UserConfigManager {
    /// List exactly the Workflow files physically owned by `target`.
    ///
    /// A Workspace listing never includes User files; it only marks Workspace
    /// files whose identity also names a User file. Each entry's revision is
    /// the revision of exactly the bytes its facts were derived from.
    /// # Errors
    /// Rejects a relative, removed or redirected Workspace target.
    pub fn workflow_library(
        &self,
        target: &SourceTarget,
    ) -> Result<WorkflowLibrary, SettingsError> {
        target.validate()?;
        let scope = Scope::of(self, target);
        let mut library = WorkflowLibrary {
            target: target.clone(),
            directory: scope.directory.clone(),
            absent_revision: super::settings::revision(None),
            files: Vec::new(),
            diagnostic: None,
            configuration_revision: None,
        };
        let config = self.config_path(target);
        let bytes = match std::fs::read(&config) {
            Ok(bytes) => Ok(Some(bytes)),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(None),
            Err(error) => Err(error),
        };
        let layer = bytes.as_ref().ok().and_then(|bytes| {
            let layer = super::configuration::capture::parse_layer(
                &config,
                bytes.as_deref().unwrap_or_default(),
                matches!(target, SourceTarget::Workspace { .. }),
            )
            .ok()?;
            library.configuration_revision = Some(super::settings::revision(bytes.as_deref()));
            Some(layer)
        });
        let enabled = layer
            .and_then(|layer| layer.agent)
            .and_then(|agent| agent.workflows)
            .unwrap_or_default();
        let paths =
            match super::resource_directory::files(&scope.boundary, &scope.directory, "yaml") {
                Ok(paths) => paths,
                Err(error) => {
                    library.diagnostic = Some(WorkflowDiagnostic::from_resource(&error));
                    return Ok(library);
                }
            };
        if paths.is_empty() {
            return Ok(library);
        }
        // Reads are relative to the directory handle the listing admitted;
        // a redirected directory or symlinked file is never followed.
        let directory = match SourceDirectory::observe(&scope.directory) {
            Ok(Some(directory)) => {
                directory.with_byte_limit(crate::workflow_file::MAX_WORKFLOW_FILE_BYTES as u64)
            }
            Ok(None) => return Ok(library),
            Err(_) => {
                target.validate()?;
                library.diagnostic = Some(WorkflowDiagnostic::new(
                    "$",
                    "resource",
                    "the Workflow directory is not a canonical directory of this scope",
                ));
                return Ok(library);
            }
        };
        let user = Scope::of(self, &SourceTarget::User);
        let global = match target {
            SourceTarget::User => crate::catalog_index::PathIndex::default(),
            SourceTarget::Workspace { .. } => {
                super::resource_directory::files(&user.boundary, &user.directory, "yaml")
                    .unwrap_or_default()
            }
        };
        for path in paths.iter() {
            let path = path.map_err(SettingsError::Io)?;
            let shadows_global = global
                .get(&user.directory.join(path.file_name().ok_or_else(|| {
                    SettingsError::Io(std::io::Error::other("missing workflow filename"))
                })?))
                .map_err(SettingsError::Io)?
                .is_some();
            let Some(mut summary) = summarize(&scope, &directory, &path, shadows_global) else {
                continue;
            };
            summary.enabled = summary.id.as_ref().is_some_and(|id| enabled.contains(id));
            library.files.push(summary);
        }
        library
            .files
            .sort_by(|left, right| left.file_name.as_bytes().cmp(right.file_name.as_bytes()));
        Ok(library)
    }

    /// Read the complete authored source of one exact Workflow file.
    ///
    /// An unparseable file is reported with its diagnostic and never
    /// replaced by an empty program: its document is absent and its bytes
    /// keep their revision.
    /// # Errors
    /// Rejects a redirected target or directory, and an unreadable file.
    pub fn workflow_source(
        &self,
        target: &SourceTarget,
        id: &WorkflowId,
    ) -> Result<WorkflowSource, SettingsError> {
        target.validate()?;
        let scope = Scope::of(self, target);
        let path = scope.directory.join(file_name(id));
        crate::runtime::resources::validate_project_resource_path(
            &scope.boundary,
            &scope.directory,
        )
        .map_err(|_| target.validate().err().unwrap_or(SettingsError::Invalid))?;
        let bytes = match SourceDirectory::observe(&scope.directory) {
            Ok(Some(directory)) => directory
                .with_byte_limit(crate::workflow_file::MAX_WORKFLOW_FILE_BYTES as u64)
                .read(OsStr::new(&file_name(id)))
                .map_err(|error| {
                    SettingsError::InvalidWorkflow(Box::new(read_diagnostic(&error)))
                })?,
            Ok(None) => None,
            Err(_) => return Err(target.validate().err().unwrap_or(SettingsError::Invalid)),
        };
        let (document, diagnostic, program) = bytes
            .as_deref()
            .map_or((None, None, None), |bytes| parse(id, &path, bytes));
        Ok(WorkflowSource {
            target: target.clone(),
            id: id.clone(),
            relative_path: scope.relative(&path),
            revision: super::settings::revision(bytes.as_deref()),
            present: bytes.is_some(),
            modified_ms: bytes.as_ref().and_then(|_| modified_ms(&path)),
            document: document.map(Box::new),
            diagnostic,
            vocabulary: self.workflow_vocabulary(target, None, program.as_ref()),
            path,
        })
    }

    pub(super) fn bound_workflow_library(
        &self,
        target: &SourceTarget,
        endpoint: &super::session_runtime_manager::LocalExecutionEndpoint,
    ) -> Result<WorkflowLibrary, SettingsError> {
        use super::resource_directory::BoundDefinitions;
        let scope = Scope::of(self, target);
        let relative = Path::new("rustx.toml");
        let config = endpoint
            .workspace_document(relative)
            .map_err(SettingsError::Io)?;
        let config_bytes = config.document.as_ref().map(|(bytes, _)| bytes.as_slice());
        let layer = super::configuration::capture::parse_layer(
            &endpoint.workspace().join(relative),
            config_bytes.unwrap_or_default(),
            true,
        )
        .ok();
        let configuration_revision = layer
            .as_ref()
            .map(|_| super::settings::revision(config_bytes));
        let enabled = layer
            .and_then(|layer| layer.agent)
            .and_then(|agent| agent.workflows)
            .unwrap_or_default();
        let mut library = WorkflowLibrary {
            target: target.clone(),
            directory: scope.directory.clone(),
            absent_revision: super::settings::revision(None),
            files: Vec::new(),
            diagnostic: None,
            configuration_revision,
        };
        let collected = BoundDefinitions::capture_workflows(endpoint)
            .and_then(|catalog| Ok((catalog.files(&scope.directory)?, catalog)));
        let (paths, catalog) = match collected {
            Ok(collection) => collection,
            Err(error) => {
                library.diagnostic = Some(WorkflowDiagnostic::from_resource(&error));
                return Ok(library);
            }
        };
        let user = Scope::of(self, &SourceTarget::User);
        let global = super::resource_directory::files(&user.boundary, &user.directory, "yaml")
            .unwrap_or_default();
        for path in paths.iter() {
            let path = path.map_err(SettingsError::Io)?;
            let shadows = global
                .get(&user.directory.join(path.file_name().ok_or_else(|| {
                    SettingsError::Io(std::io::Error::other("missing workflow filename"))
                })?))
                .map_err(SettingsError::Io)?
                .is_some();
            let Some(mut summary) = summary_row(&scope, &path, shadows, None) else {
                continue;
            };
            let (bytes, stamp) = match catalog
                .read_stamped(&path, crate::workflow_file::MAX_WORKFLOW_FILE_BYTES as u64)
            {
                Ok(file) => file,
                Err(error) => {
                    summary.diagnostic = Some(WorkflowDiagnostic::from_resource(&error));
                    library.files.push(summary);
                    continue;
                }
            };
            summary.modified_ms = stamp.modified_at_ms;
            summary.enabled = summary.id.as_ref().is_some_and(|id| enabled.contains(id));
            library.files.push(fill_summary(summary, &path, &bytes));
        }
        catalog.verify().map_err(|error| {
            SettingsError::InvalidWorkflow(Box::new(WorkflowDiagnostic::from_resource(&error)))
        })?;
        Ok(library)
    }

    pub(super) fn bound_workflow_source(
        &self,
        target: &SourceTarget,
        endpoint: &std::sync::Arc<super::session_runtime_manager::LocalExecutionEndpoint>,
        id: &WorkflowId,
    ) -> Result<WorkflowSource, SettingsError> {
        let scope = Scope::of(self, target);
        let path = scope.directory.join(file_name(id));
        let relative = path
            .strip_prefix(endpoint.workspace())
            .map_err(|_| SettingsError::Invalid)?;
        let source = endpoint
            .workspace_document_with_limit(
                relative,
                crate::workflow_file::MAX_WORKFLOW_FILE_BYTES as u64,
            )
            .map_err(SettingsError::Io)?;
        let file = source.document.as_ref();
        let bytes = file.map(|(bytes, _)| bytes.as_slice());
        let (document, diagnostic, program) =
            bytes.map_or((None, None, None), |bytes| parse(id, &path, bytes));
        let mut vocabulary = self.workflow_vocabulary(target, Some(endpoint), program.as_ref());
        vocabulary.profiles.extend(
            super::configuration::settings::bound_agent_views(endpoint)?
                .into_iter()
                .filter(|row| row.source.authored.is_some())
                .map(|row| row.name),
        );
        vocabulary.profiles.sort();
        vocabulary.profiles.dedup();
        Ok(WorkflowSource {
            target: target.clone(),
            id: id.clone(),
            relative_path: scope.relative(&path),
            revision: super::settings::revision(bytes),
            present: file.is_some(),
            modified_ms: file.and_then(|(_, stamp)| stamp.modified_at_ms),
            document: document.map(Box::new),
            diagnostic,
            vocabulary,
            path,
        })
    }

    /// Valid named Agent profiles visible to a file of `target` (User files:
    /// User profiles; Workspace files: User and Workspace profiles).
    fn workflow_vocabulary(
        &self,
        target: &SourceTarget,
        endpoint: Option<&std::sync::Arc<super::session_runtime_manager::LocalExecutionEndpoint>>,
        program: Option<&crate::runtime::workflow::WorkflowProgram>,
    ) -> WorkflowVocabulary {
        let metadata = match target {
            SourceTarget::User => self.user_profile_metadata(),
            SourceTarget::Workspace { directory } => {
                let input = super::configuration::SessionConfigInput::new(directory.clone());
                match endpoint {
                    Some(endpoint) => self.capture_workspace_application(&input, endpoint),
                    None => self.capture_application(&input, None),
                }
                .and_then(|capture| capture.context)
                .ok()
                .map(super::diagnostics::ProfileMetadata::from_capture)
            }
        };
        let profiles = if let Some(metadata) = &metadata {
            metadata.agents().names().into_iter().cloned().collect()
        } else {
            // Keep the editor usable even if unrelated configuration is broken.
            // Never read a bound Workspace through Server-local paths.
            let user = self.resource_root(&SourceTarget::User).join("agents");
            let workspace = target.workspace().filter(|_| endpoint.is_none());
            super::agent_resources::load_authorized(workspace, &user)
                .map_or_default(|(catalog, _)| catalog.names().into_iter().cloned().collect())
        };
        let agent_nodes = metadata
            .as_ref()
            .zip(program)
            .map_or_default(|(metadata, program)| metadata.workflow_agents(program));
        WorkflowVocabulary {
            resources: metadata.map(|metadata| {
                let inspection = metadata.into_inspection();
                Box::new(WorkflowAgentChoices {
                    main: inspection.main.map(|agent| agent.tool_selection),
                    agents: inspection
                        .agents
                        .into_iter()
                        .map(|(name, agent)| (name, agent.tool_selection))
                        .collect(),
                    sources: inspection.sources.into_keys().collect(),
                    skills: inspection
                        .skills
                        .into_iter()
                        .map(|skill| skill.name)
                        .collect(),
                })
            }),
            agent_nodes,
            profiles,
            builtin_tools: crate::runtime::workflow::selectable_builtin_tools(),
        }
    }
}

/// Presentation errors have their own diagnostic category, never executable types.
fn presentation_diagnostic(
    error: &crate::workflow_file::WorkflowPresentationDiagnostic,
) -> WorkflowDiagnostic {
    WorkflowDiagnostic::new(&error.path, &error.category, &error.reason)
}
