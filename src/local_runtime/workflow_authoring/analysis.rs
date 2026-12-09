//! Exact-target inert analysis of the current complete authoring document.
use super::{UserConfigManager, WorkflowDiagnostic, presentation_diagnostic};
use crate::local_runtime::configuration::settings::{SettingsError, SourceTarget};
use crate::runtime::workflow::{
    WorkflowId,
    authoring::{WorkflowAnalysisQuery, WorkflowCandidateAnalysis},
};
use crate::workflow_file::{WorkflowFileDocument, WorkflowPresentationDiagnostic};
use serde::{Deserialize, Serialize};

/// Complete response, including correlation and presentation diagnostics.
pub const MAX_WORKFLOW_ANALYSIS_RESPONSE_BYTES: usize = 512 * 1024;

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct WorkflowAnalysisReport {
    pub target: SourceTarget,
    pub id: WorkflowId,
    /// Identity of complete canonical candidate bytes, including presentation.
    pub candidate_revision: String,
    /// Opaque browser edit generation; independent of file and connection identity.
    pub generation: String,
    pub query: Option<WorkflowAnalysisQuery>,
    pub analysis: WorkflowCandidateAnalysis,
    pub presentation: Vec<WorkflowPresentationDiagnostic>,
}

impl UserConfigManager {
    /// Analyze without discovering dependencies or constructing a `WorkflowProgram`.
    /// # Errors
    /// Rejects redirected targets, invalid file metadata and capacity violations.
    pub fn analyze_workflow(
        &self,
        target: &SourceTarget,
        id: &WorkflowId,
        document: &WorkflowFileDocument,
        generation: String,
        query: Option<WorkflowAnalysisQuery>,
    ) -> Result<WorkflowAnalysisReport, SettingsError> {
        target.validate()?;
        analyze_candidate(target, id, document, generation, query)
    }
}

pub(in crate::local_runtime) fn analyze_candidate(
    target: &SourceTarget,
    id: &WorkflowId,
    document: &WorkflowFileDocument,
    generation: String,
    query: Option<WorkflowAnalysisQuery>,
) -> Result<WorkflowAnalysisReport, SettingsError> {
    let invalid = |diagnostic| SettingsError::InvalidWorkflow(Box::new(diagnostic));
    if generation.is_empty() || generation.len() > 64 {
        return Err(SettingsError::Invalid);
    }
    if let Some(diagnostic) = super::unrepresentable_number(document) {
        return Err(invalid(diagnostic));
    }
    let bytes = document
        .canonical_bytes()
        .map_err(|error| invalid(presentation_diagnostic(&error)))?;
    let search = query.as_ref().map(|query| query.search.to_lowercase());
    let title_matches = document
        .editor
        .iter()
        .flat_map(|editor| &editor.nodes)
        .filter(|node| {
            search.as_ref().is_some_and(|search| {
                node.title
                    .as_ref()
                    .is_some_and(|title| title.to_lowercase().contains(search))
            })
        })
        .map(|node| node.address.clone())
        .collect();
    let analysis = crate::runtime::workflow::authoring::analyze(
        &document.definition,
        query.as_ref(),
        &title_matches,
    )
    .map_err(|reason| invalid(WorkflowDiagnostic::new("$", "analysis_capacity", reason)))?;
    let report = WorkflowAnalysisReport {
        target: target.clone(),
        id: id.clone(),
        generation,
        query,
        analysis,
        candidate_revision: crate::local_runtime::settings::revision(Some(&bytes)),
        presentation: document
            .presentation_diagnostics(&crate::runtime::workflow::authoring::declared_output),
    };
    if serde_json::to_vec(&report).map_or(true, |bytes| {
        bytes.len() > MAX_WORKFLOW_ANALYSIS_RESPONSE_BYTES
    }) {
        return Err(invalid(WorkflowDiagnostic::new(
            "$",
            "analysis_capacity",
            "complete analysis response exceeds 512 KiB",
        )));
    }
    Ok(report)
}
