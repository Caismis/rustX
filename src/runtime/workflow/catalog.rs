use std::collections::{BTreeMap, BTreeSet};
use std::fmt;
use std::sync::Arc;

use serde::{Deserialize, Serialize};

use {
    super::{WorkflowProgram, WorkflowRunError},
    rustx_transcript::runtime::workflow::WorkflowId,
};

/// A discovered source and its generation-owned admission decision.
#[derive(Debug, Clone)]
pub struct WorkflowEntry {
    pub source: Arc<WorkflowProgram>,
    pub admission: WorkflowAdmission,
}

impl WorkflowEntry {
    pub(crate) fn request(&self) -> Option<&Arc<WorkflowProgram>> {
        match &self.admission {
            WorkflowAdmission::Enabled(program) => Some(program),
            WorkflowAdmission::Unprepared(_) => Some(&self.source),
            WorkflowAdmission::Disabled(_) => None,
        }
    }
}

/// Only Enabled carries a frozen executable program. Discovery alone is inert.
#[derive(Debug, Clone)]
pub enum WorkflowAdmission {
    Enabled(Arc<WorkflowProgram>),
    Unprepared(Vec<WorkflowAdmissionDiagnostic>),
    Disabled(Vec<WorkflowAdmissionDiagnostic>),
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema)]
pub struct WorkflowAdmissionDiagnostic {
    pub path: String,
    pub reason: WorkflowDependencyFailure,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", content = "detail", rename_all = "snake_case")]
#[derive(schemars::JsonSchema)]
pub enum WorkflowDependencyFailure {
    NotAdmitted,
    SessionGrantRequired,
    /// Bounded static model error classification, without provider details.
    Model {
        reason: String,
    },
    Materialization {
        #[serde(skip)]
        detail: String,
    },
    Agent(crate::runtime::agent_profile::AgentProfileDiagnostic),
    Tool(crate::capabilities::selection::ToolSelectionError),
    IneligibleTool(rustx_declarations::capabilities::selection::ExactToolSelector),
}

impl WorkflowAdmissionDiagnostic {
    pub(crate) fn is_unprepared(&self) -> bool {
        use crate::capabilities::selection::{SourceResolutionFailure, ToolSelectionError};
        matches!(
            self.reason,
            WorkflowDependencyFailure::Tool(ToolSelectionError::SourceUnavailable {
                reason: SourceResolutionFailure::Unprepared,
                ..
            })
        )
    }

    pub(crate) fn redacted(&self) -> Self {
        let mut fact = self.clone();
        match &mut fact.reason {
            WorkflowDependencyFailure::Agent(reason) => *reason = reason.redacted(),
            WorkflowDependencyFailure::Tool(reason) => *reason = reason.redacted(),
            WorkflowDependencyFailure::Materialization { detail } => detail.clear(),
            _ => {}
        }
        fact
    }
}

/// One immutable catalog; enabled identities are derived, never separately authored.
#[derive(Debug, Clone, Default)]
pub struct WorkflowCatalog {
    pub(crate) plugins: BTreeMap<WorkflowId, rustx_declarations::plugins::PluginProvenance>,
    deployment_policy: rustx_transcript::runtime::workflow::WorkflowPolicy,
    pub(crate) locations: BTreeMap<WorkflowId, crate::runtime::resources::ResourceLocation>,
    pub(crate) discovery_diagnostics: Vec<crate::runtime::resources::RuntimeResourceLoadError>,
    pub(crate) presentation_diagnostics:
        BTreeMap<WorkflowId, Vec<crate::runtime::resources::RuntimeResourceLoadError>>,
    pub(super) entries: BTreeMap<WorkflowId, WorkflowEntry>,
    pub(super) session_grants: BTreeSet<WorkflowId>,
    pub(crate) invalid_revisions: BTreeMap<WorkflowId, String>,
    invalid: BTreeMap<WorkflowId, crate::runtime::resources::RuntimeResourceLoadError>,
}

impl WorkflowCatalog {
    pub(crate) fn insert_plugin(
        &mut self,
        program: WorkflowProgram,
        location: crate::runtime::resources::ResourceLocation,
        provenance: rustx_declarations::plugins::PluginProvenance,
    ) {
        self.plugins.insert(program.id.clone(), provenance);
        self.locations.insert(program.id.clone(), location);
        self.entries.insert(
            program.id.clone(),
            WorkflowEntry {
                source: Arc::new(program),
                admission: WorkflowAdmission::Disabled(vec![]),
            },
        );
    }
    pub(crate) fn set_invalid(
        &mut self,
        invalid: BTreeMap<WorkflowId, crate::runtime::resources::RuntimeResourceLoadError>,
    ) {
        self.invalid = invalid;
    }
    #[must_use]
    pub fn invalid(
        &self,
    ) -> &BTreeMap<WorkflowId, crate::runtime::resources::RuntimeResourceLoadError> {
        &self.invalid
    }

    /// Discovers structurally compiled sources. Admission is a separate candidate phase.
    ///
    /// # Errors
    /// Rejects duplicate identities or inconsistent deployment policies.
    pub fn new(
        programs: impl IntoIterator<Item = WorkflowProgram>,
    ) -> Result<Self, WorkflowCatalogError> {
        let mut programs = programs.into_iter().peekable();
        let policy = programs
            .peek()
            .map_or_else(Default::default, WorkflowProgram::policy);
        Self::with_policy(programs, policy)
    }

    pub(crate) fn with_policy(
        programs: impl IntoIterator<Item = WorkflowProgram>,
        deployment_policy: rustx_transcript::runtime::workflow::WorkflowPolicy,
    ) -> Result<Self, WorkflowCatalogError> {
        let mut entries = BTreeMap::new();
        for program in programs {
            if program.policy() != deployment_policy {
                return Err(WorkflowCatalogError::InconsistentPolicy);
            }
            if entries
                .insert(
                    program.id.clone(),
                    WorkflowEntry {
                        source: Arc::new(program),
                        admission: WorkflowAdmission::Disabled(vec![WorkflowAdmissionDiagnostic {
                            path: "block".into(),
                            reason: WorkflowDependencyFailure::NotAdmitted,
                        }]),
                    },
                )
                .is_some()
            {
                return Err(WorkflowCatalogError::DuplicateDefinition);
            }
        }
        Ok(Self {
            plugins: BTreeMap::new(),
            deployment_policy,
            entries,
            session_grants: BTreeSet::new(),
            locations: BTreeMap::new(),
            invalid: BTreeMap::new(),
            invalid_revisions: BTreeMap::new(),
            discovery_diagnostics: Vec::new(),
            presentation_diagnostics: BTreeMap::new(),
        })
    }

    pub(crate) fn deployment_policy(&self) -> rustx_transcript::runtime::workflow::WorkflowPolicy {
        self.deployment_policy
    }

    #[must_use]
    pub fn empty() -> Self {
        Self::default()
    }

    /// Discovered source, including disabled programs, for inert inspection.
    #[must_use]
    pub fn get(&self, id: &WorkflowId) -> Option<&Arc<WorkflowProgram>> {
        self.entries.get(id).map(|entry| &entry.source)
    }

    pub(crate) fn authorize_session_definitions<'a>(
        &mut self,
        selected: impl Iterator<Item = &'a WorkflowId>,
    ) {
        self.session_grants = selected
            .filter(|id| {
                self.locations.get(*id).is_some_and(|location| {
                    location.scope == crate::runtime::resources::SourceScope::Session
                })
            })
            .cloned()
            .collect();
    }

    #[must_use]
    pub fn entries(&self) -> &BTreeMap<WorkflowId, WorkflowEntry> {
        &self.entries
    }

    #[must_use]
    pub(crate) fn discovered_exposures(
        &self,
    ) -> BTreeMap<WorkflowId, rustx_declarations::capabilities::selection::ToolExposure> {
        self.entries
            .iter()
            .map(|(id, entry)| (id.clone(), entry.source.exposure))
            .collect()
    }

    pub(crate) fn requestable_exposures(
        &self,
    ) -> BTreeMap<WorkflowId, rustx_declarations::capabilities::selection::ToolExposure> {
        self.entries
            .iter()
            .filter_map(|(id, entry)| {
                entry
                    .request()
                    .map(|program| (id.clone(), program.exposure))
            })
            .collect()
    }

    #[must_use]
    pub fn enabled_exposures(
        &self,
    ) -> BTreeMap<WorkflowId, rustx_declarations::capabilities::selection::ToolExposure> {
        self.entries
            .iter()
            .filter_map(|(id, entry)| {
                matches!(entry.admission, WorkflowAdmission::Enabled(_))
                    .then_some((id.clone(), entry.source.exposure))
            })
            .collect()
    }

    /// Only returns the program after every explicit dependency has been bound.
    ///
    /// # Errors
    /// Returns the generation's retained disabled reason or an unknown identity.
    pub fn executable(&self, id: &WorkflowId) -> Result<&Arc<WorkflowProgram>, WorkflowRunError> {
        match self.entries.get(id) {
            Some(WorkflowEntry {
                admission: WorkflowAdmission::Enabled(program),
                ..
            }) => Ok(program),
            Some(WorkflowEntry {
                admission:
                    WorkflowAdmission::Disabled(diagnostics)
                    | WorkflowAdmission::Unprepared(diagnostics),
                ..
            }) => Err(WorkflowRunError::Disabled {
                workflow: id.clone(),
                diagnostics: diagnostics.clone(),
            }),
            None => Err(WorkflowRunError::InvalidProgram(format!(
                "Workflow {id} is not discovered"
            ))),
        }
    }

    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum WorkflowCatalogError {
    DuplicateDefinition,
    InconsistentPolicy,
}
impl fmt::Display for WorkflowCatalogError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::DuplicateDefinition => "duplicate workflow definition id",
            Self::InconsistentPolicy => "inconsistent Workflow deployment policies",
        })
    }
}
impl std::error::Error for WorkflowCatalogError {}
