use super::diagnostics::{Report, Validity};
use super::launch::{HostEnvironment, LaunchRequest};
use rustx_transcript::runtime::workflow::WorkflowId;
use serde::Serialize;
use std::path::PathBuf;

#[derive(Debug, Serialize)]
pub struct WorkflowProjection {
    pub id: WorkflowId,
    pub source: PathBuf,
    pub timeout_seconds: rustx_execution_protocol::Seconds,
    pub requestable: bool,
    pub admission: crate::runtime::capability_inspection::WorkflowInspection,
    pub program: Option<crate::runtime::workflow::inspection::WorkflowInspection>,
    pub presentation: Vec<super::diagnostics::Diagnostic>,
}

pub(super) fn inspect(
    id: &WorkflowId,
    explain: bool,
    request: &LaunchRequest,
    host: &HostEnvironment,
) -> Report {
    let operation = if explain {
        "workflow_explain"
    } else {
        "workflow_check"
    };
    let (mut report, launch) = super::diagnostics::inspect(operation, request, host);
    report.launch = None;
    report.capabilities = None;
    let Some(launch) = launch else {
        return report;
    };

    if let Some(error) = launch.workflows.invalid().get(id) {
        let failure = super::diagnostics::LaunchFailure::resource(error.clone());
        report.validity = Validity::Invalid;
        report.diagnostics.insert(0, *failure.diagnostic);
        return report;
    }

    let source = launch.workflows.locations.get(id).map_or_else(
        || {
            launch
                .locations
                .workspace
                .join(".agents/workflows")
                .join(format!("{id}.yaml"))
        },
        |location| location.path.clone(),
    );
    let Some(admission) = launch.inspection.workflows.get(id) else {
        return Report::failure(
            operation,
            Some(source),
            "workflows",
            "Workflow id is not discovered",
            "create its canonical .agents/workflows/<name>.yaml resource before inspection",
        );
    };
    let entry = &launch.workflows.entries()[id];
    let requestable = entry.request().is_some();
    if !matches!(
        admission,
        crate::runtime::capability_inspection::WorkflowInspection::Enabled
    ) {
        report.validity = Validity::Incomplete;
    }
    report.workflow = Some(WorkflowProjection {
        id: id.clone(),
        source,
        timeout_seconds: entry
            .source
            .run_snapshot()
            .document
            .definition
            .timeout_seconds,
        requestable,
        admission: admission.clone(),
        presentation: launch
            .workflows
            .presentation_diagnostics
            .get(id)
            .into_iter()
            .flatten()
            .map(|error| {
                let mut diagnostic =
                    *super::diagnostics::LaunchFailure::resource(error.clone()).diagnostic;
                diagnostic.classification = "warning";
                diagnostic
            })
            .collect(),
        program: explain.then(|| entry.source.inspect()),
    });
    report
}
