use super::{SourceDirectory, WorkflowDiagnostic, file_name};
use crate::local_runtime::configuration::settings::SettingsError;
use crate::runtime::resources::SourceScope;
use crate::workflow_file::WorkflowFileDocument;
use rustx_transcript::runtime::workflow::WorkflowId;
use serde::{Deserialize, Serialize};
use std::ffi::OsStr;
use std::path::Path;

/// One whole-file Workflow mutation of the exact file the mutation names.
///
/// The surrounding source write carries the destination's expected
/// revision: the absent revision for `create` and `copy`, the exact current
/// revision for `replace` and `delete`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(tag = "operation", rename_all = "snake_case", deny_unknown_fields)]
#[schemars(rename = "WorkflowEdit")]
pub enum WorkflowEdit<D = Box<WorkflowFileDocument>> {
    /// Create the native minimal valid program: an entry Return of an empty
    /// object, with matching empty object input and output contracts.
    /// `description` is for models; `display` is how people see the file.
    Create {
        description: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        exposure: Option<rustx_declarations::capabilities::selection::ToolExposure>,
        #[serde(default)]
        display: Option<crate::workflow_file::WorkflowDisplay>,
    },
    /// Replace the whole file with one definition, finished or not.
    Replace { document: D },
    /// Copy another file of the same scope at exactly `source_revision`.
    Copy {
        source: WorkflowId,
        source_revision: String,
    },
    /// Remove exactly this file.
    Delete,
}

fn invalid(diagnostic: WorkflowDiagnostic) -> SettingsError {
    SettingsError::InvalidWorkflow(Box::new(diagnostic))
}

fn minimal(
    description: &str,
    display: Option<crate::workflow_file::WorkflowDisplay>,
) -> Result<WorkflowFileDocument, SettingsError> {
    let empty =
        serde_json::json!({"type": "object", "properties": {}, "additionalProperties": false});
    let mut document: WorkflowFileDocument = serde_json::from_value(serde_json::json!({
        "description": description,
        "block": {
            "input": empty,
            "nodes": {"start":{"type":"start"},"done": {"type": "return", "outputs": []}},
            "edges": [{"from":"start","to":"done"}],
        },
    }))
    .map_err(|_| SettingsError::Invalid)?;
    document.editor = display.map(|display| crate::workflow_file::WorkflowEditorMetadata {
        display: Some(display),
        ..Default::default()
    });
    Ok(document)
}

pub(in crate::local_runtime) fn encode(
    definition: &WorkflowFileDocument,
) -> Result<Vec<u8>, SettingsError> {
    definition
        .validate()
        .map_err(|error| invalid(super::presentation_diagnostic(&error)))?;
    definition
        .canonical_bytes()
        .map_err(|error| invalid(super::presentation_diagnostic(&error)))
}

pub(in crate::local_runtime) fn candidate(
    id: &WorkflowId,
    edit: WorkflowEdit,
    original: Option<&[u8]>,
    directory: &SourceDirectory,
    path: &Path,
    scope: SourceScope,
) -> Result<Option<Vec<u8>>, SettingsError> {
    candidate_from_source(id, edit, original, path, scope, |name| {
        directory
            .read(OsStr::new(name))
            .map_err(|error| SettingsError::Io(std::io::Error::other(format!("{error:?}"))))
    })
}

pub(in crate::local_runtime) fn candidate_from_source(
    id: &WorkflowId,
    edit: WorkflowEdit,
    original: Option<&[u8]>,
    path: &Path,
    scope: SourceScope,
    read: impl FnOnce(&str) -> Result<Option<Vec<u8>>, SettingsError>,
) -> Result<Option<Vec<u8>>, SettingsError> {
    match edit {
        WorkflowEdit::Create {
            description,
            exposure,
            display,
        } => {
            if original.is_some() {
                return Err(SettingsError::Invalid);
            }
            let mut document = minimal(&description, display)?;
            document.exposure = exposure;
            encode(&document).map(Some)
        }
        WorkflowEdit::Replace { document } => {
            if original.is_none() {
                return Err(SettingsError::Invalid);
            }
            if let Some(diagnostic) = super::unrepresentable_number(&document) {
                return Err(invalid(diagnostic));
            }
            encode(&document).map(Some)
        }
        WorkflowEdit::Copy {
            source,
            source_revision,
        } => {
            if original.is_some() || source == *id {
                return Err(SettingsError::Invalid);
            }
            let source_name = file_name(&source);
            let bytes = read(&source_name)?;
            let actual = crate::local_runtime::settings::revision(bytes.as_deref());
            if actual != source_revision {
                return Err(SettingsError::Conflict {
                    scope,
                    expected: source_revision,
                    actual,
                });
            }
            let source_path = path.with_file_name(&source_name);
            let definition = crate::local_runtime::workflow_resources::parse_source(
                &source,
                &source_path,
                bytes.as_deref().unwrap_or_default(),
            )
            .map_err(|error| invalid(WorkflowDiagnostic::from_resource(&error)))?;
            encode(&definition).map(Some)
        }
        WorkflowEdit::Delete => {
            if original.is_none() {
                return Err(SettingsError::Invalid);
            }
            Ok(None)
        }
    }
}
