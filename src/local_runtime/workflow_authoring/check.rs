//! Offline check and explanation of one candidate Workflow document.
//!
//! Structural validity (the native compiler) and dependency admission
//! (named Agents and Tools of one explicit Workspace composition) are
//! separate facts. A structurally valid candidate may have unresolved
//! dependencies, and dependencies are never checked against a context the
//! caller did not name: a User (Global) file has none unless one is given.
//! External sources stay `Unprepared`; nothing is prepared, connected,
//! executed or credentialed.
use super::{UserConfigManager, WorkflowDiagnostic, bounded, file_path};
use crate::local_runtime::configuration::SessionConfigInput;
use crate::local_runtime::configuration::settings::{SettingsError, SourceTarget};
use crate::runtime::workflow::inspection::WorkflowInspection;
use crate::runtime::workflow::{
    MAX_WORKFLOW_DIAGNOSTIC_BYTES, WorkflowAdmission, WorkflowAdmissionDiagnostic, WorkflowCatalog,
    WorkflowId, WorkflowProgram,
};
use crate::workflow_file::WorkflowFileDocument;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

/// Whether the native compiler admits the candidate's structure.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(tag = "status", rename_all = "snake_case", deny_unknown_fields)]
pub enum WorkflowStructure {
    /// Compiled. `outputs` are the compiled output contracts of every node
    /// by authored path, including derived Loop results.
    Valid { outputs: BTreeMap<String, Value> },
    /// The first native compiler rejection.
    Invalid { diagnostic: WorkflowDiagnostic },
}

/// Dependency admission of a structurally valid candidate in one explicit
/// Workspace composition.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(tag = "status", rename_all = "snake_case", deny_unknown_fields)]
pub enum WorkflowDependencies {
    /// No context was named, or the structure is invalid.
    NotChecked,
    /// Every named Agent and Tool admits in `context`.
    Admitted { context: PathBuf },
    /// Static dependencies admit, but Session-following Model nodes require
    /// the invoking Attempt's frozen model. No future provider availability is
    /// established by this offline check.
    RequiresAttempt {
        context: PathBuf,
        model_nodes: Vec<String>,
    },
    /// Native admission diagnostics in `context`.
    Blocked {
        context: PathBuf,
        diagnostics: Vec<WorkflowAdmissionDiagnostic>,
    },
    /// `context` cannot be composed offline; readiness stays unknown.
    Unavailable { context: PathBuf, reason: String },
}

/// One offline check of one exact candidate document.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct WorkflowCheckReport {
    /// The file revision a `replace` with this candidate commits: the native
    /// identity of its canonical serialization, so a client recognizes its
    /// own normalized commit on reread. Absent when the file cannot hold it.
    pub revision: Option<String>,
    pub structure: WorkflowStructure,
    pub agent_nodes: Vec<super::WorkflowAgentInspection>,
    pub dependencies: WorkflowDependencies,
    /// The redacted static explanation, when requested of a valid candidate.
    pub explanation: Option<Box<WorkflowInspection>>,
    /// Retained orphaned presentation references; executable validity is separate.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub presentation: Vec<crate::workflow_file::WorkflowPresentationDiagnostic>,
}

impl UserConfigManager {
    /// Check one candidate document for `id` in `target`, optionally in an
    /// explicit Workspace dependency context. A Workspace file's dependency
    /// context is always its own Workspace.
    /// # Errors
    /// Rejects a redirected target or context, and a Workspace file checked
    /// in a different Workspace.
    pub fn check_workflow(
        &self,
        target: &SourceTarget,
        id: &WorkflowId,
        document: WorkflowFileDocument,
        context: Option<&Path>,
        explain: bool,
    ) -> Result<WorkflowCheckReport, SettingsError> {
        self.check_workflow_at(target, id, document, context, explain, None)
    }

    pub(in crate::local_runtime) fn check_workflow_at(
        &self,
        target: &SourceTarget,
        id: &WorkflowId,
        document: WorkflowFileDocument,
        context: Option<&Path>,
        explain: bool,
        endpoint: Option<
            &std::sync::Arc<crate::local_runtime::session_runtime_manager::LocalExecutionEndpoint>,
        >,
    ) -> Result<WorkflowCheckReport, SettingsError> {
        let context = match (target, context) {
            (SourceTarget::Workspace { directory }, None) => Some(directory.clone()),
            (SourceTarget::Workspace { directory }, Some(context)) if context == directory => {
                Some(directory.clone())
            }
            (SourceTarget::Workspace { .. }, Some(_)) => return Err(SettingsError::Invalid),
            (SourceTarget::User, context) => context.map(Path::to_path_buf),
        };
        match endpoint {
            Some(endpoint) if context.as_deref() == Some(endpoint.workspace()) => {}
            Some(_) => return Err(SettingsError::Invalid),
            None => {
                target.validate()?;
                if let Some(directory) = &context {
                    SourceTarget::Workspace {
                        directory: directory.clone(),
                    }
                    .validate()?;
                }
            }
        }
        let path = file_path(self, target, id);
        let presentation = document
            .presentation_diagnostics(&crate::runtime::workflow::authoring::declared_output);
        let invalid = |revision, diagnostic| WorkflowCheckReport {
            revision,
            structure: WorkflowStructure::Invalid { diagnostic },
            agent_nodes: Vec::new(),
            dependencies: WorkflowDependencies::NotChecked,
            explanation: None,
            presentation: presentation.clone(),
        };
        // The same number contract a `replace` of this candidate enforces.
        if let Some(diagnostic) = super::unrepresentable_number(&document) {
            return Ok(invalid(None, diagnostic));
        }
        let revision = match super::candidate::encode(&document) {
            Ok(bytes) => crate::local_runtime::settings::revision(Some(&bytes)),
            Err(SettingsError::InvalidWorkflow(diagnostic)) => {
                return Ok(invalid(None, *diagnostic));
            }
            Err(error) => return Err(error),
        };
        let program = match crate::local_runtime::workflow_resources::compile_definition(
            id,
            &path,
            document.definition,
        ) {
            Ok(program) => program,
            Err(error) => {
                return Ok(invalid(
                    Some(revision),
                    WorkflowDiagnostic::from_resource(&error),
                ));
            }
        };
        let mut agent_nodes = Vec::new();
        let structure = WorkflowStructure::Valid {
            outputs: program.node_outputs(),
        };
        let explanation = explain.then(|| Box::new(program.inspect()));
        let dependencies = if let Some(context) = context {
            self.candidate_dependencies(context, program, endpoint, &mut agent_nodes)
        } else {
            if let Some(metadata) = self.user_profile_metadata() {
                agent_nodes = metadata.workflow_agents(&program);
            }
            WorkflowDependencies::NotChecked
        };
        Ok(WorkflowCheckReport {
            revision: Some(revision),
            presentation,
            structure,
            agent_nodes,
            explanation,
            dependencies,
        })
    }

    /// Admit `program` in place of its identity in the offline composition
    /// of `workspace`, with exactly the metadata capture admits with.
    fn candidate_dependencies(
        &self,
        workspace: PathBuf,
        program: WorkflowProgram,
        endpoint: Option<
            &std::sync::Arc<crate::local_runtime::session_runtime_manager::LocalExecutionEndpoint>,
        >,
        agent_nodes: &mut Vec<super::WorkflowAgentInspection>,
    ) -> WorkflowDependencies {
        let unavailable = |workspace: PathBuf, reason: &str| WorkflowDependencies::Unavailable {
            context: workspace,
            reason: bounded(reason, MAX_WORKFLOW_DIAGNOSTIC_BYTES),
        };
        let input = SessionConfigInput::new(workspace.clone());
        let captured = match endpoint {
            Some(endpoint) => self.capture_workspace_application(&input, endpoint),
            None => self.capture_application(&input, None),
        };
        let prospective = match captured.and_then(|captured| captured.context) {
            Ok(prospective) => prospective,
            Err(reason) => return unavailable(workspace, &reason),
        };
        let id = program.id().clone();
        let diagnostic_limit = program.policy().compile.nodes;
        let mut model_diagnostics = Vec::new();
        let mut model_nodes = Vec::new();
        for node in program.model_policy_nodes() {
            let Some(selection) = node.policy.selection() else {
                model_nodes.push(node.path);
                continue;
            };
            let analyzed = prospective
                .models
                .model(&selection.model)
                .map_err(Into::into)
                .and_then(|model| {
                    crate::model::invocation::analyze_selection(
                        model,
                        &selection,
                        crate::model::invocation::RequestParamsLayer::SessionOverrides,
                    )
                });
            if let Err(error) = analyzed {
                model_diagnostics.push(WorkflowAdmissionDiagnostic {
                    path: node.path,
                    reason: crate::runtime::workflow::WorkflowDependencyFailure::Model {
                        reason: error.classification().1.into(),
                    },
                });
            }
        }
        let programs = prospective
            .workflows
            .entries()
            .iter()
            .filter(|(other, _)| **other != id)
            .map(|(_, entry)| (*entry.source).clone())
            .chain(std::iter::once(program));
        let mut catalog = match WorkflowCatalog::new(programs) {
            Ok(catalog) => catalog,
            Err(error) => return unavailable(workspace, &error.to_string()),
        };
        let metadata =
            crate::local_runtime::diagnostics::ProfileMetadata::from_capture(prospective);
        *agent_nodes = metadata.workflow_agents(&catalog.entries()[&id].source);
        let inputs = &metadata.inputs;
        catalog.admit_metadata(
            &inputs.catalog,
            &inputs.availability,
            &metadata.skills,
            metadata.agents(),
            &inputs.native_leaves,
        );
        if let WorkflowAdmission::Disabled(diagnostics) = &catalog.entries()[&id].admission {
            model_diagnostics.extend(
                diagnostics
                    .iter()
                    .map(WorkflowAdmissionDiagnostic::redacted),
            );
        }
        if !model_diagnostics.is_empty() {
            model_diagnostics.truncate(diagnostic_limit);
            return WorkflowDependencies::Blocked {
                context: workspace,
                diagnostics: model_diagnostics,
            };
        }
        if !model_nodes.is_empty() {
            return WorkflowDependencies::RequiresAttempt {
                context: workspace,
                model_nodes,
            };
        }
        WorkflowDependencies::Admitted { context: workspace }
    }
}
