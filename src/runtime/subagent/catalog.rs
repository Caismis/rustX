//! The immutable named subagent definitions admitted into one runtime
//! resource generation (Issue #144).
//!
//! # Ownership
//!
//! ```text
//! AgentCatalog (this module)
//!   owns: the canonical SubagentName keyspace of one generation, the
//!         immutable NamedAgentDefinition of each name, and the deterministic
//!         NamedAgentDefinitionDigest of each definition
//!   never owns: capability resolution, model resolution, live child
//!               lifecycle, capacity, or any mutable runtime-current state
//! ```
//!
//! A catalog is **configuration/resource-generation state**, not live
//! execution state: it is built off-side while a resource generation is
//! prepared, validated against that generation's capability authority, and
//! frozen into [`RuntimeResourceSnapshot`] at the same atomic commit that
//! publishes the generation's capabilities, project instructions, and
//! Skills. A definition therefore never changes underneath an attempt that
//! already owns a generation.
//!
//! [`RuntimeResourceSnapshot`]: crate::runtime::resources::RuntimeResourceSnapshot

use crate::capabilities::selection::{SourceToolSelection, ToolSelectionDocument};
use std::collections::{BTreeMap, BTreeSet};
use std::path::PathBuf;
use std::sync::Arc;

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use crate::model::session::SessionModelConfig;

/// The maximum byte length of one agent routing description.
pub const MAX_SUBAGENT_DESCRIPTION_BYTES: usize = 512;

/// The maximum byte length of one agent instruction document.
pub const MAX_SUBAGENT_INSTRUCTIONS_BYTES: usize = 64 * 1024;

/// The maximum whole-lifecycle wall-clock execution deadline one named
/// subagent may hold.
///
/// Twenty-four hours is deliberately a rustX-owned bound: it is long enough
/// for a legitimate repository task, while bounding how long one child can
/// retain a process, a conversation capacity slot, and any workspace lease.
/// This is one domain field, not a generic timeout policy framework.
pub const MAX_SUBAGENT_EXECUTION_DEADLINE_MS: u64 = 24 * 60 * 60 * 1000;

pub use rustx_types::runtime::subagent::{
    AgentTaskName, AgentTaskNameError, SubagentName, SubagentNameError,
};

/// The deterministic semantic identity of one named subagent definition.
///
/// The digest covers exactly the normalized semantics that change child
/// behavior. It is computed over a rustX-owned versioned canonical framing —
/// never over raw TOML bytes — so comments, whitespace, and JSON object
/// insertion order cannot change it, while every semantic change does.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(transparent)]
pub struct NamedAgentDefinitionDigest(String);

/// The canonical framing version of [`NamedAgentDefinitionDigest`].
///
/// It is part of the hashed preimage: a later milestone that admits a new
/// behavior-affecting field bumps this constant, so two framings can never
/// collide into the same digest.
///
/// v8 includes the complete typed tool policy and its exact exposure overrides.
pub const SUBAGENT_DEFINITION_DIGEST_VERSION: &str = "rustx-agent-definition-v8";

impl NamedAgentDefinitionDigest {
    /// The stable textual form `sha256:<64 lowercase hex characters>`.
    #[must_use]
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl core::fmt::Display for NamedAgentDefinitionDigest {
    fn fmt(&self, formatter: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        formatter.write_str(&self.0)
    }
}

/// A validated definition-level whole-lifecycle execution deadline.
///
/// Configuration uses milliseconds at the TOML boundary, but runtime code
/// receives this typed value only after positivity and the rustX-owned maximum
/// have been checked. Absolute firing time is derived from the runtime's
/// monotonic clock only after ownership commits.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct SubagentExecutionDeadline(u64);

impl SubagentExecutionDeadline {
    /// Builds a deadline from a positive, bounded millisecond value.
    ///
    /// # Errors
    ///
    /// Returns an explicit validation error for zero or a value above the
    /// rustX-owned maximum.
    pub fn from_millis(millis: u64) -> Result<Self, SubagentExecutionDeadlineError> {
        if millis == 0 {
            return Err(SubagentExecutionDeadlineError::Zero);
        }
        if millis > MAX_SUBAGENT_EXECUTION_DEADLINE_MS {
            return Err(SubagentExecutionDeadlineError::ExceedsMaximum { millis });
        }
        Ok(Self(millis))
    }

    /// The validated duration in milliseconds.
    #[must_use]
    pub const fn as_millis(self) -> u64 {
        self.0
    }
}

impl TryFrom<u64> for SubagentExecutionDeadline {
    type Error = SubagentExecutionDeadlineError;

    fn try_from(millis: u64) -> Result<Self, Self::Error> {
        Self::from_millis(millis)
    }
}

impl Serialize for SubagentExecutionDeadline {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_u64(self.0)
    }
}

impl<'de> Deserialize<'de> for SubagentExecutionDeadline {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let millis = u64::deserialize(deserializer)?;
        Self::from_millis(millis).map_err(serde::de::Error::custom)
    }
}

/// A definition-level execution deadline validation failure.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SubagentExecutionDeadlineError {
    /// A present deadline must be positive.
    Zero,
    /// The deadline is above [`MAX_SUBAGENT_EXECUTION_DEADLINE_MS`].
    ExceedsMaximum {
        /// The offending millisecond value.
        millis: u64,
    },
}

impl core::fmt::Display for SubagentExecutionDeadlineError {
    fn fmt(&self, formatter: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        match self {
            Self::Zero => formatter.write_str("must be positive when present"),
            Self::ExceedsMaximum { millis } => write!(
                formatter,
                "must not exceed {MAX_SUBAGENT_EXECUTION_DEADLINE_MS} milliseconds (found {millis})"
            ),
        }
    }
}

impl std::error::Error for SubagentExecutionDeadlineError {}

/// One immutable named subagent definition of a runtime resource generation.
///
/// Everything a child's behavior depends on is already resolved here except
/// the invoking generation's capability/Skill/model authority, which the
/// [`SubagentResolver`](super::resolver::SubagentResolver) applies at
/// invocation time.
#[derive(Debug, Clone, PartialEq)]
pub struct NamedAgentDefinition {
    name: SubagentName,
    profile: crate::runtime::agent_profile::AgentProfile,
    instructions_source: PathBuf,
    digest: NamedAgentDefinitionDigest,
}

impl NamedAgentDefinition {
    #[must_use]
    pub fn profile(&self) -> &crate::runtime::agent_profile::AgentProfile {
        &self.profile
    }

    /// Builds one immutable definition from already-loaded resources and
    /// computes its deterministic digest.
    ///
    /// Listing order of exact tool and Skill selections does not affect identity.
    ///
    /// Skill visibility retains the complete all/exact/none selection;
    /// it is resolved against the frozen catalog when this Agent is admitted.
    ///
    /// # Errors
    ///
    /// Returns the first bounded validation failure of the definition
    /// itself. Capability, Skill, and model *authority* validation belongs
    /// to catalog admission against a prepared generation, not here.
    #[allow(clippy::too_many_arguments)] // one definition, one construction boundary
    pub fn new(
        name: SubagentName,
        profile: crate::runtime::agent_profile::AgentProfile,
        instructions_source: PathBuf,
    ) -> Result<Self, NamedAgentDefinitionError> {
        let crate::runtime::agent_profile::AgentProfile {
            description,
            instructions,
            model,
            execution_deadline,
            tools,
            skills,
            inherit_project_instructions,
            extensions,
            workflows,
            permissions,
        } = profile;
        // AgentProfileDocument defaults omitted text to empty; bounds still apply.
        if description.len() > MAX_SUBAGENT_DESCRIPTION_BYTES {
            return Err(NamedAgentDefinitionError::DescriptionOversized {
                agent: name,
                bytes: description.len(),
            });
        }
        if instructions.len() > MAX_SUBAGENT_INSTRUCTIONS_BYTES {
            return Err(NamedAgentDefinitionError::InstructionsOversized {
                agent: name,
                bytes: instructions.len(),
            });
        }
        let invalid = |detail| NamedAgentDefinitionError::InvalidChildProfile {
            agent: name.clone(),
            detail,
        };
        tools.validate_child().map_err(invalid)?;
        if !workflows.is_empty() {
            return Err(invalid(
                "Workflow invocation requires the Root Agent".into(),
            ));
        }
        if let Some(unsupported) = crate::extensions::unsupported_child_scope(&extensions) {
            return Err(invalid(unsupported.reason.into()));
        }
        let mut skills = skills;
        if let Some(selectors) = skills.names_mut() {
            selectors.sort();
            selectors.dedup();
            if selectors.iter().any(|skill| skill.trim().is_empty()) {
                return Err(NamedAgentDefinitionError::EmptySkillSelector { agent: name });
            }
        }
        let digest = compute_digest(
            &name,
            &description,
            &instructions,
            model.as_ref(),
            execution_deadline,
            &tools,
            &skills,
            inherit_project_instructions,
            &extensions,
            &workflows,
            permissions,
        );
        Ok(Self {
            name,
            instructions_source,
            digest,
            profile: crate::runtime::agent_profile::AgentProfile {
                description,
                instructions,
                model,
                execution_deadline,
                tools,
                skills,
                extensions,
                workflows,
                inherit_project_instructions,
                permissions,
            },
        })
    }

    /// The canonical agent name.
    #[must_use]
    pub const fn name(&self) -> &SubagentName {
        &self.name
    }

    /// The bounded model-facing routing description.
    #[must_use]
    pub fn description(&self) -> &str {
        &self.profile.description
    }

    /// The exact child instruction document loaded for this generation.
    #[must_use]
    pub fn instructions(&self) -> &str {
        &self.profile.instructions
    }

    /// The canonical source identity of the instruction document.
    #[must_use]
    pub fn instructions_source(&self) -> &std::path::Path {
        &self.instructions_source
    }

    /// The explicit model selection, when the definition names one.
    #[must_use]
    pub const fn model(&self) -> Option<&SessionModelConfig> {
        self.profile.model.as_ref()
    }

    /// The optional whole-lifecycle execution deadline frozen in this
    /// definition.
    #[must_use]
    pub const fn execution_deadline(&self) -> Option<SubagentExecutionDeadline> {
        self.profile.execution_deadline
    }

    /// Complete independent Tool selection, including source policies.
    #[must_use]
    pub const fn tools(&self) -> &ToolSelectionDocument {
        &self.profile.tools
    }

    /// Exact Skill names. Consult the profile for All versus an empty list.
    #[must_use]
    pub fn skills(&self) -> &[String] {
        self.profile.skills.names()
    }

    /// Whether this child includes the invoking generation's AGENTS.md chain.
    #[must_use]
    pub const fn inherits_project_instructions(&self) -> bool {
        self.profile.inherit_project_instructions
    }

    /// The frozen native Agent Extension composition this role authored.
    ///
    /// Independently authored per role: the invoking root Agent's own
    /// extension configuration is not an input here and cannot widen it.
    #[must_use]
    pub const fn extensions(&self) -> &crate::extensions::NativeAgentExtensions {
        &self.profile.extensions
    }

    /// The deterministic semantic identity of this definition.
    #[must_use]
    pub const fn digest(&self) -> &NamedAgentDefinitionDigest {
        &self.digest
    }
}

/// A definition-level validation failure.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum NamedAgentDefinitionError {
    /// The routing description exceeds its bound.
    DescriptionOversized {
        /// The offending agent.
        agent: SubagentName,
        /// The offending byte length.
        bytes: usize,
    },
    /// The instruction document exceeds its bound.
    InstructionsOversized {
        /// The offending agent.
        agent: SubagentName,
        /// The offending byte length.
        bytes: usize,
    },
    /// A typed Profile selected an unsupported child capability.
    InvalidChildProfile { agent: SubagentName, detail: String },
    /// A Skill selector is empty.
    EmptySkillSelector {
        /// The offending agent.
        agent: SubagentName,
    },

    /// Two definitions use one canonical name.
    DuplicateDefinition {
        /// The repeated name.
        name: SubagentName,
    },
}

impl core::fmt::Display for NamedAgentDefinitionError {
    fn fmt(&self, formatter: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        match self {
            Self::DescriptionOversized { agent, bytes } => write!(
                formatter,
                "subagent {agent:?} description exceeds the \
                 {MAX_SUBAGENT_DESCRIPTION_BYTES}-byte bound ({bytes} bytes)"
            ),
            Self::InstructionsOversized { agent, bytes } => write!(
                formatter,
                "subagent {agent:?} instructions exceed the \
                 {MAX_SUBAGENT_INSTRUCTIONS_BYTES}-byte bound ({bytes} bytes)"
            ),
            Self::InvalidChildProfile { agent, detail } => {
                write!(formatter, "subagent {agent:?}: {detail}")
            }
            Self::EmptySkillSelector { agent } => {
                write!(formatter, "subagent {agent:?} names an empty Skill")
            }

            Self::DuplicateDefinition { name } => {
                write!(formatter, "duplicate subagent definition {name:?}")
            }
        }
    }
}

impl std::error::Error for NamedAgentDefinitionError {}

/// The immutable named-definition catalog of one runtime resource
/// generation.
///
/// The catalog is keyed by canonical [`SubagentName`], so a name is unique by
/// construction and iteration order is deterministic.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct AgentCatalog {
    pub(crate) discovery_diagnostics: Vec<crate::runtime::resources::RuntimeResourceLoadError>,
    agents: BTreeMap<SubagentName, Arc<NamedAgentDefinition>>,
    invalid: BTreeMap<SubagentName, crate::runtime::resources::RuntimeResourceLoadError>,
}

impl AgentCatalog {
    pub(crate) fn set_invalid(
        &mut self,
        invalid: BTreeMap<SubagentName, crate::runtime::resources::RuntimeResourceLoadError>,
    ) {
        self.invalid = invalid;
    }
    #[must_use]
    pub fn invalid(
        &self,
    ) -> &BTreeMap<SubagentName, crate::runtime::resources::RuntimeResourceLoadError> {
        &self.invalid
    }

    pub(crate) fn selected_definitions(&self, names: &BTreeSet<SubagentName>) -> Self {
        Self {
            discovery_diagnostics: self.discovery_diagnostics.clone(),
            invalid: self
                .invalid
                .iter()
                .filter(|(name, _)| names.contains(*name))
                .map(|(name, error)| (name.clone(), error.clone()))
                .collect(),
            agents: self
                .agents
                .iter()
                .filter(|(name, _)| names.contains(*name))
                .map(|(name, definition)| (name.clone(), definition.clone()))
                .collect(),
        }
    }

    /// The empty catalog: a runtime generation that admits no named agent.
    #[must_use]
    pub fn empty() -> Self {
        Self::default()
    }

    /// Builds one catalog from complete definitions.
    ///
    /// # Errors
    ///
    /// Rejects duplicate canonical names.
    pub fn new(
        definitions: impl IntoIterator<Item = NamedAgentDefinition>,
    ) -> Result<Self, NamedAgentDefinitionError> {
        let mut agents = BTreeMap::new();
        for definition in definitions {
            let name = definition.name.clone();
            if agents.insert(name.clone(), Arc::new(definition)).is_some() {
                return Err(NamedAgentDefinitionError::DuplicateDefinition { name });
            }
        }

        Ok(Self {
            agents,
            invalid: BTreeMap::new(),
            discovery_diagnostics: Vec::new(),
        })
    }

    /// Whether the catalog admits no named agent.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.agents.is_empty()
    }

    /// The number of admitted definitions.
    #[must_use]
    pub fn len(&self) -> usize {
        self.agents.len()
    }

    /// Looks one admitted definition up by canonical name.
    #[must_use]
    pub fn get(&self, name: &SubagentName) -> Option<&Arc<NamedAgentDefinition>> {
        self.agents.get(name)
    }

    /// Every admitted definition in canonical name order.
    pub fn definitions(&self) -> impl Iterator<Item = &Arc<NamedAgentDefinition>> {
        self.agents.values()
    }

    /// The canonical admitted names, in order.
    #[must_use]
    pub fn names(&self) -> Vec<&SubagentName> {
        self.agents.keys().collect()
    }

    /// Builds the immutable catalog visible to one explicit admission domain.
    ///
    /// The source definitions remain in one catalog; this method creates only
    /// a read-only projection for a model-facing domain and rejects an
    /// admission id that is not defined.
    ///
    /// # Errors
    ///
    /// Returns [`SubagentAdmissionError::Unknown`] when an admission name is
    /// absent from the authoritative definitions catalog.
    pub fn admitted(&self, names: &BTreeSet<SubagentName>) -> Result<Self, SubagentAdmissionError> {
        let mut agents = BTreeMap::new();
        for name in names {
            let Some(definition) = self.agents.get(name) else {
                return Err(SubagentAdmissionError::Unknown(name.clone()));
            };
            agents.insert(name.clone(), Arc::clone(definition));
        }
        Ok(Self {
            agents,
            invalid: BTreeMap::new(),
            discovery_diagnostics: Vec::new(),
        })
    }
}

/// An admission set named a profile that is not present in the definitions
/// catalog.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SubagentAdmissionError {
    /// The undefined profile id.
    Unknown(SubagentName),
}

impl core::fmt::Display for SubagentAdmissionError {
    fn fmt(&self, formatter: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        match self {
            Self::Unknown(name) => write!(
                formatter,
                "subagent admission references undefined profile {name:?}"
            ),
        }
    }
}

impl std::error::Error for SubagentAdmissionError {}

/// Computes the deterministic digest over the versioned canonical framing.
///
/// The preimage is a line-oriented, length-prefixed encoding of exactly the
/// semantics that change child behavior. Tool and Skill sets are canonicalized
/// before hashing. Length prefixes keep adjacent variable-length values
/// unambiguous.
#[allow(clippy::too_many_arguments)] // the digest framing is the semantic input boundary
fn compute_digest(
    name: &SubagentName,
    description: &str,
    instructions: &str,
    model: Option<&SessionModelConfig>,
    execution_deadline: Option<SubagentExecutionDeadline>,
    tools: &ToolSelectionDocument,
    skills: &crate::runtime::agent_profile::AgentSkillSelection,
    inherit_project_instructions: bool,
    extensions: &crate::extensions::NativeAgentExtensions,
    workflows: &BTreeSet<crate::runtime::workflow::WorkflowId>,
    permissions: Option<crate::runtime::permission::ResourcePermissionSet>,
) -> NamedAgentDefinitionDigest {
    let mut hasher = Sha256::new();
    hasher.update(SUBAGENT_DEFINITION_DIGEST_VERSION.as_bytes());
    hasher.update(b"\n");
    for workflow in workflows {
        field(&mut hasher, "workflow", workflow.as_str());
    }
    field(&mut hasher, "name", name.as_str());
    field(&mut hasher, "description", description);
    field(&mut hasher, "instructions", instructions);
    match model {
        // The two model semantics are distinct facts, not a present/absent
        // string: an agent that explicitly names the model the attempt
        // happens to use is not the same definition as one that inherits.
        None => field(&mut hasher, "model", "\u{0}inherit"),
        Some(model) => field(
            &mut hasher,
            "model",
            &serde_json::to_string(model).expect("typed model serializes"),
        ),
    }
    match execution_deadline {
        None => field(&mut hasher, "execution_deadline", "\u{0}absent"),
        Some(deadline) => field(
            &mut hasher,
            "execution_deadline",
            &format!("millis:{}", deadline.as_millis()),
        ),
    }
    field(&mut hasher, "tools", &tool_selection_framing(tools));
    // The selection polarity is part of the identity: "exactly these" and
    // "everything eligible except these" are different definitions even when
    // they name the same identities.
    field(&mut hasher, "skill_selection", skills.polarity());
    count(&mut hasher, "skills", skills.names().len());
    for skill in skills.names() {
        field(&mut hasher, "skill", skill);
    }
    field(
        &mut hasher,
        "project_instructions_inherit",
        if inherit_project_instructions {
            "true"
        } else {
            "false"
        },
    );
    match permissions {
        None => field(&mut hasher, "permissions", "\u{0}absent"),
        Some(set) => field(
            &mut hasher,
            "permissions",
            &serde_json::to_string(&set).expect("permission object serializes"),
        ),
    }
    // The role's native Agent Extension composition is part of its semantic
    // identity: two roles that differ only in Agent Status settings are
    // different definitions and must resolve to different frozen children.
    field(
        &mut hasher,
        "extensions",
        &extensions.authored_digest_framing(),
    );
    NamedAgentDefinitionDigest(format!("sha256:{:x}", hasher.finalize()))
}

/// Maps are ordered. Exact selections retain authored order for display,
/// but their order does not distinguish definition or execution identities.
pub(super) fn tool_selection_framing(tools: &ToolSelectionDocument) -> String {
    let mut tools = tools.clone();
    for policy in tools.sources.values_mut() {
        if let SourceToolSelection::Exact(names) = &policy.selection {
            let mut names = names.as_slice().to_vec();
            names.sort_unstable();
            policy.selection = SourceToolSelection::exact(names).expect("valid exact selection");
        }
    }
    serde_json::to_string(&tools).expect("typed tool selection serializes")
}

fn field(hasher: &mut Sha256, key: &str, value: &str) {
    hasher.update(format!("{key}={}\n", value.len()).as_bytes());
    hasher.update(value.as_bytes());
    hasher.update(b"\n");
}

fn count(hasher: &mut Sha256, key: &str, value: usize) {
    hasher.update(format!("{key}#{value}\n").as_bytes());
}

impl AsRef<str> for NamedAgentDefinitionDigest {
    fn as_ref(&self) -> &str {
        self.as_str()
    }
}

#[cfg(test)]
mod tests {
    use super::{
        AgentCatalog, MAX_SUBAGENT_EXECUTION_DEADLINE_MS, NamedAgentDefinition,
        NamedAgentDefinitionError, SubagentExecutionDeadline, SubagentExecutionDeadlineError,
        SubagentName, SubagentNameError,
    };
    use crate::capabilities::selection::{
        SourceExposure, SourcePolicyDocument, SourceToolSelection, ToolSelectionDocument,
    };

    fn tools(document: &str) -> ToolSelectionDocument {
        toml::from_str(document).expect("typed tool selection")
    }

    fn definition(
        name: &str,
        tools: ToolSelectionDocument,
        skills: Vec<String>,
    ) -> Result<NamedAgentDefinition, NamedAgentDefinitionError> {
        NamedAgentDefinition::new(
            SubagentName::parse(name).expect("canonical name"),
            crate::runtime::agent_profile::AgentProfile {
                description: "a description".to_owned(),
                instructions: "instructions".to_owned(),
                model: None,
                execution_deadline: None,
                tools,
                skills: crate::runtime::agent_profile::AgentSkillSelection::Exact(skills),
                inherit_project_instructions: true,
                permissions: None,
                extensions: crate::extensions::NativeAgentExtensionsDocument::default().resolve(),
                workflows: std::collections::BTreeSet::default(),
            },
            std::path::PathBuf::from("/w/.agents/agents/explore.toml"),
        )
    }

    /// Builds a named definition directly from a selection, bypassing TOML
    /// authoring entirely, so the invariant is proved where runtime code can
    /// actually reach it.
    fn definition_with_selection(
        skills: crate::runtime::agent_profile::AgentSkillSelection,
    ) -> Result<NamedAgentDefinition, NamedAgentDefinitionError> {
        NamedAgentDefinition::new(
            SubagentName::parse("reviewer").expect("canonical name"),
            crate::runtime::agent_profile::AgentProfile {
                description: "a description".to_owned(),
                instructions: "instructions".to_owned(),
                model: None,
                execution_deadline: None,
                tools: ToolSelectionDocument::default(),
                skills,
                inherit_project_instructions: true,
                permissions: None,
                extensions: crate::extensions::NativeAgentExtensionsDocument::default().resolve(),
                workflows: std::collections::BTreeSet::default(),
            },
            std::path::PathBuf::from("/w/.agents/agents/reviewer.toml"),
        )
    }

    #[test]
    fn cfg332_named_definitions_admit_all_exact_and_empty_skill_visibility() {
        use crate::runtime::agent_profile::AgentSkillSelection;
        for selection in [
            AgentSkillSelection::All,
            AgentSkillSelection::Exact(vec![]),
            AgentSkillSelection::Exact(vec!["foo".into()]),
        ] {
            let definition = definition_with_selection(selection.clone()).unwrap();
            assert_eq!(definition.profile().skills, selection);
        }
    }

    #[test]
    fn source_selector_digest_preserves_identity_field_boundaries() {
        use crate::capabilities::ToolSourceId;
        use crate::runtime::identity::McpServerId;
        let selector = |source: &str, selection| ToolSelectionDocument {
            sources: [(
                ToolSourceId::Mcp(McpServerId::new(source)),
                SourcePolicyDocument::direct(selection),
            )]
            .into(),
            ..Default::default()
        };
        let exact = |name: &str| SourceToolSelection::exact(vec![name.into()]).unwrap();
        let a = definition("agent", selector("a/b", exact("c")), vec![]).unwrap();
        let b = definition("agent", selector("a", exact("b/c")), vec![]).unwrap();
        let all = definition("agent", selector("a/b/c", SourceToolSelection::All), vec![]).unwrap();
        assert_ne!(a.digest(), b.digest());
        assert_ne!(b.digest(), all.digest());
    }

    #[test]
    fn canonical_names_reject_invalid_spellings_deterministically() {
        assert!(SubagentName::parse("explore").is_ok());
        assert!(SubagentName::parse("deep-research_2").is_ok());
        assert_eq!(SubagentName::parse(""), Err(SubagentNameError::Empty));
        assert_eq!(
            SubagentName::parse("Explore"),
            Err(SubagentNameError::InvalidStart { found: 'E' })
        );
        assert_eq!(
            SubagentName::parse("2explore"),
            Err(SubagentNameError::InvalidStart { found: '2' })
        );
        assert_eq!(
            SubagentName::parse("explore/child"),
            Err(SubagentNameError::InvalidCharacter { found: '/' })
        );
        assert_eq!(
            SubagentName::parse(&"a".repeat(SubagentName::MAX_BYTES + 1)),
            Err(SubagentNameError::TooLong {
                bytes: SubagentName::MAX_BYTES + 1
            })
        );
    }

    #[test]
    fn selector_order_and_skill_repetition_do_not_change_the_digest() {
        let ordered = definition(
            "explore",
            tools("builtin = {find = 'direct', read = 'direct'}\nsources.github = {exposure = 'direct', selection = ['get_diff', 'get_issue']}"),
            vec!["b-skill".into(), "a-skill".into(), "a-skill".into()],
        ).unwrap();
        let shuffled = definition(
            "explore",
            tools("sources.github = {selection = ['get_issue', 'get_diff'], exposure = 'direct'}\nbuiltin = {read = 'direct', find = 'direct'}"),
            vec!["a-skill".into(), "b-skill".into()],
        ).unwrap();
        assert_eq!(ordered.digest(), shuffled.digest());
        assert_eq!(ordered.tools().builtin["find"], SourceExposure::Direct);
    }

    #[test]
    fn semantically_different_definitions_have_different_digests() {
        let read = tools("builtin.read = 'direct'");
        let mut digests = std::collections::BTreeSet::new();
        for selection in [
            read.clone(),
            tools("builtin = {read = 'direct', grep = 'direct'}"),
            tools("builtin.read = 'code_mode'"),
            tools("builtin.read = 'direct'\ncodemode = 'only'"),
            tools("builtin.read = 'direct'\nderived.jobs = 'direct'"),
            tools("builtin.read = 'direct'\nderived.mcp_resources = 'code_mode'"),
            tools("sources.github = {exposure = 'direct', selection = ['read']}"),
            tools(
                "sources.github = {exposure = 'direct', selection = ['read'], tool_exposure = {read = 'direct'}}",
            ),
            tools("sources.github = {exposure = 'code_mode', selection = ['read']}"),
        ] {
            let agent = definition("explore", selection, vec![]).unwrap();
            assert!(
                digests.insert(agent.digest().clone()),
                "{:?}",
                agent.tools()
            );
        }
        let other = definition("research", read.clone(), vec![]).unwrap();
        assert!(digests.insert(other.digest().clone()));
        let skilled = definition("explore", read, vec!["navigation".into()]).unwrap();
        assert!(digests.insert(skilled.digest().clone()));
    }

    #[test]
    fn definition_identifies_entry_permissions_and_extension_exposure() {
        let mut digests = std::collections::BTreeSet::new();
        for document in [
            "",
            "[permissions]\nplan = 'default'\nautomatic = 'ask'\nfull_access = 'deny'",
            "[plugins.todo]\nenabled = true",
            "[plugins.todo]\nenabled = true\nexposure = 'direct'",
            "[plugins.todo]\nenabled = true\nexposure = 'code_mode'",
        ] {
            let profile = crate::local_runtime::agent_resources::parse(document)
                .unwrap()
                .lower()
                .unwrap();
            let agent = NamedAgentDefinition::new(
                SubagentName::parse("reviewer").unwrap(),
                profile,
                "reviewer.toml".into(),
            )
            .unwrap();
            assert!(digests.insert(agent.digest().clone()), "{document}");
        }
    }

    #[test]
    fn typed_definitions_reject_root_only_capabilities() {
        let agent = definition("reviewer", ToolSelectionDocument::default(), vec![]).unwrap();
        let mut recursive = agent.profile().clone();
        recursive.tools.derived.agents = Some(crate::capabilities::selection::ToolExposure::Direct);
        let mut workflow = agent.profile().clone();
        workflow
            .workflows
            .insert(crate::runtime::workflow::WorkflowId::parse("audit").unwrap());
        let mut goal = agent.profile().clone();
        goal.extensions = goal.extensions.and_goal();
        let mut scheduler = agent.profile().clone();
        scheduler.extensions = scheduler.extensions.and_scheduler();
        for profile in [recursive, workflow, goal, scheduler] {
            assert!(matches!(
                NamedAgentDefinition::new(agent.name().clone(), profile, "reviewer.toml".into()),
                Err(NamedAgentDefinitionError::InvalidChildProfile { .. })
            ));
        }
    }

    #[test]
    #[allow(
        clippy::too_many_lines,
        reason = "one complete deterministic fixture boundary"
    )]
    fn instruction_and_project_policy_changes_change_the_digest() {
        let inherit = definition("explore", ToolSelectionDocument::default(), Vec::new())
            .expect("definition");
        let without_guidance = NamedAgentDefinition::new(
            SubagentName::parse("explore").expect("name"),
            crate::runtime::agent_profile::AgentProfile {
                description: "a description".to_owned(),
                instructions: "instructions".to_owned(),
                model: None,
                execution_deadline: None,
                tools: ToolSelectionDocument::default(),
                skills: crate::runtime::agent_profile::AgentSkillSelection::default(),
                inherit_project_instructions: false,
                permissions: None,
                extensions: crate::extensions::NativeAgentExtensionsDocument::default().resolve(),
                workflows: std::collections::BTreeSet::default(),
            },
            std::path::PathBuf::from("/w/.agents/agents/explore.toml"),
        )
        .expect("definition");
        let changed_instructions = NamedAgentDefinition::new(
            SubagentName::parse("explore").expect("name"),
            crate::runtime::agent_profile::AgentProfile {
                description: "a description".to_owned(),
                instructions: "different instructions".to_owned(),
                model: None,
                execution_deadline: None,
                tools: ToolSelectionDocument::default(),
                skills: crate::runtime::agent_profile::AgentSkillSelection::default(),
                inherit_project_instructions: true,
                permissions: None,
                extensions: crate::extensions::NativeAgentExtensionsDocument::default().resolve(),
                workflows: std::collections::BTreeSet::default(),
            },
            std::path::PathBuf::from("/w/.agents/agents/explore.toml"),
        )
        .expect("definition");
        let mut digests = vec![
            inherit.digest().clone(),
            without_guidance.digest().clone(),
            changed_instructions.digest().clone(),
        ];
        digests.sort();
        digests.dedup();
        assert_eq!(digests.len(), 3);
    }

    #[test]
    fn the_instruction_source_path_is_not_a_semantic_digest_input() {
        let here = NamedAgentDefinition::new(
            SubagentName::parse("explore").expect("name"),
            crate::runtime::agent_profile::AgentProfile {
                description: "a description".to_owned(),
                instructions: "instructions".to_owned(),
                model: None,
                execution_deadline: None,
                tools: ToolSelectionDocument::default(),
                skills: crate::runtime::agent_profile::AgentSkillSelection::default(),
                inherit_project_instructions: true,
                permissions: None,
                extensions: crate::extensions::NativeAgentExtensionsDocument::default().resolve(),
                workflows: std::collections::BTreeSet::default(),
            },
            std::path::PathBuf::from("/w/a.md"),
        )
        .expect("definition");
        let there = NamedAgentDefinition::new(
            SubagentName::parse("explore").expect("name"),
            crate::runtime::agent_profile::AgentProfile {
                description: "a description".to_owned(),
                instructions: "instructions".to_owned(),
                model: None,
                execution_deadline: None,
                tools: ToolSelectionDocument::default(),
                skills: crate::runtime::agent_profile::AgentSkillSelection::default(),
                inherit_project_instructions: true,
                permissions: None,
                extensions: crate::extensions::NativeAgentExtensionsDocument::default().resolve(),
                workflows: std::collections::BTreeSet::default(),
            },
            std::path::PathBuf::from("/elsewhere/b.md"),
        )
        .expect("definition");
        assert_eq!(
            here.digest(),
            there.digest(),
            "the instruction content is the semantic identity; its host location is not"
        );
    }

    #[test]
    fn execution_deadline_is_typed_bounded_and_part_of_definition_semantics() {
        assert_eq!(
            SubagentExecutionDeadline::from_millis(0),
            Err(SubagentExecutionDeadlineError::Zero)
        );
        assert!(matches!(
            SubagentExecutionDeadline::from_millis(MAX_SUBAGENT_EXECUTION_DEADLINE_MS + 1),
            Err(SubagentExecutionDeadlineError::ExceedsMaximum { .. })
        ));
        let deadline = SubagentExecutionDeadline::from_millis(30_000).expect("valid deadline");
        assert_eq!(deadline.as_millis(), 30_000);
        assert_eq!(
            serde_json::to_value(deadline).expect("serialize deadline"),
            serde_json::json!(30_000)
        );
        assert!(serde_json::from_str::<SubagentExecutionDeadline>("0").is_err());
        assert!(serde_json::from_str::<SubagentExecutionDeadline>("\"30s\"").is_err());

        let without_deadline = definition("explore", ToolSelectionDocument::default(), Vec::new())
            .expect("definition");
        let with_deadline = NamedAgentDefinition::new(
            SubagentName::parse("explore").expect("name"),
            crate::runtime::agent_profile::AgentProfile {
                description: "a description".to_owned(),
                instructions: "instructions".to_owned(),
                model: None,
                execution_deadline: Some(deadline),
                tools: ToolSelectionDocument::default(),
                skills: crate::runtime::agent_profile::AgentSkillSelection::default(),
                inherit_project_instructions: true,
                permissions: None,
                extensions: crate::extensions::NativeAgentExtensionsDocument::default().resolve(),
                workflows: std::collections::BTreeSet::default(),
            },
            std::path::PathBuf::from("/w/.agents/agents/explore.toml"),
        )
        .expect("definition");
        assert_eq!(with_deadline.execution_deadline(), Some(deadline));
        assert_ne!(
            without_deadline.digest(),
            with_deadline.digest(),
            "the frozen deadline changes definition identity"
        );
    }

    #[test]
    fn the_catalog_rejects_duplicate_keys_and_accepts_large_sets() {
        let catalog = AgentCatalog::new([
            definition("research", ToolSelectionDocument::default(), Vec::new())
                .expect("definition"),
            definition("explore", ToolSelectionDocument::default(), Vec::new())
                .expect("definition"),
        ])
        .expect("catalog");
        assert_eq!(
            catalog
                .names()
                .into_iter()
                .map(SubagentName::as_str)
                .collect::<Vec<_>>(),
            vec!["explore", "research"],
            "iteration is canonical name order, not configuration order"
        );
        assert!(
            catalog
                .get(&SubagentName::parse("explore").expect("name"))
                .is_some()
        );
        assert!(
            catalog
                .get(&SubagentName::parse("missing").expect("name"))
                .is_none()
        );

        let duplicate =
            definition("research", ToolSelectionDocument::default(), Vec::new()).unwrap();
        assert!(matches!(
            AgentCatalog::new([duplicate.clone(), duplicate]),
            Err(NamedAgentDefinitionError::DuplicateDefinition { .. })
        ));
        let definitions = (0..33)
            .map(|index| {
                definition(
                    &format!("agent-{index}"),
                    ToolSelectionDocument::default(),
                    Vec::new(),
                )
            })
            .collect::<Result<Vec<_>, _>>()
            .expect("definitions");
        assert_eq!(AgentCatalog::new(definitions).unwrap().names().len(), 33);
    }
}
