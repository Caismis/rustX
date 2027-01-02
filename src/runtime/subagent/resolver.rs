//! Child authorization and freeze boundary consuming the shared Agent Profile
//! resolved in the admitted resource generation.
//!
//! ```text
//! NamedAgentDefinition
//! + invoking RuntimeResourceSnapshot Rn
//! + invoking attempt model authority
//!        |
//!        v
//! ResolvedSubagentSpec   (frozen: every semantic identity the child needs)
//! ```
//!
//! Roles inherit the invoking model. The generation has already intersected
//! the authored categories with the caller's delegable capability ceiling.
//!
//! # The parent decides; the child materializes
//!
//! Everything in [`ResolvedSubagentSpec`] is a decision made *here*, in the
//! parent, against the invoking attempt's admitted authority. The child
//! performs physical materialization only. Three representations carry that
//! contract: the model crosses as a completely resolved
//! [`FrozenModelSpec`] rather than a desired configuration plus a catalog
//! path, each Builtin capability crosses as its exact admitted
//! `ToolDefinition` rather than a name, and each Skill crosses as its
//! immutable `SkillId` + `SkillVersionId` definition binding together with its
//! effective live host location and normalized dependency declarations.

use std::collections::{BTreeMap, BTreeSet};

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use crate::model::frozen::FrozenModelSpec;
use crate::model::invocation::ModelBindingRegistry;
use crate::model::session::SessionModelConfig;
use crate::protocol::manifest::SkillBinding;
use crate::runtime::identity::{SourceToolIdentity, ToolId};
use crate::runtime::resources::{ProjectContextFile, RuntimeResourceSnapshot};
use crate::tools::mcp::{McpServerBinding, McpServerBindings};
use rustx_transcript::tools::types::ToolDefinition;
use {crate::skills::SkillSnapshot, rustx_transcript::context::code_mode::SkillCatalogEntry};

use crate::runtime::agent_profile::FrozenAgentSelection;
use rustx_declarations::capabilities::selection::{
    RouteStatus, SourceDemand, SourceExposure, SourcePolicyDocument, SourceToolSelection,
    ToolRouteProjection,
};
use {
    super::catalog::{AgentCatalog, NamedAgentDefinition, NamedAgentDefinitionDigest},
    rustx_events::runtime::subagent::SubagentName,
};

/// One frozen capability identity of a resolved child.
///
/// The frozen form keeps the exact canonical identity of the origin the
/// capability came from, so the next issue's physical materialization can
/// realize the very definition this generation authorized instead of
/// re-resolving a name.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "origin", rename_all = "snake_case", deny_unknown_fields)]
pub enum ResolvedSubagentTool {
    /// A runtime built-in/native capability.
    Builtin {
        /// The exact `ToolId` of the admitted definition.
        tool_id: ToolId,
        /// The canonical model-facing name.
        name: String,
        /// The exact admitted definition.
        definition: ToolDefinition,
    },
    /// One ordinary Tool published by an exact `ToolSource`.
    Source {
        /// The authoritative typed source identity.
        source_id: rustx_declarations::capabilities::source::ToolSourceId,
        /// The exact `ToolId` of the admitted definition.
        tool_id: ToolId,
        /// The source-local tool name as the server publishes it.
        ///
        /// This is the raw routing and exact-permission identity. The
        /// model-facing name is the frozen definition's name, which may be an
        /// exposed alias allocated for a plugin registration.
        name: String,
        /// The exact admitted definition, which is the identity the child's
        /// physical MCP materialization must realize.
        definition: ToolDefinition,
        /// The deterministic **cross-process** semantic identity of that
        /// definition (Issue #145).
        ///
        /// The child connects the server itself, performs its own
        /// `tools/list`, recomputes this digest from what the server
        /// actually publishes, and refuses to start unless it matches. The
        /// process-local MCP invalidation epoch cannot serve this purpose:
        /// it stabilizes one process's catalog read and has no meaning in
        /// another process.
        identity: SourceToolIdentity,
    },
}

impl ResolvedSubagentTool {
    /// The canonical model-facing name.
    #[must_use]
    pub fn name(&self) -> &str {
        match self {
            Self::Builtin { name, .. } => name,
            Self::Source { definition, .. } => &definition.name,
        }
    }

    /// The exact admitted definition.
    #[must_use]
    pub const fn definition(&self) -> &ToolDefinition {
        match self {
            Self::Builtin { definition, .. } | Self::Source { definition, .. } => definition,
        }
    }

    /// The canonical selection text of this resolution, for diagnostics.
    ///
    /// A source resolution names its source-local identity, which is what a
    /// selector and an exact permission bind to.
    #[must_use]
    pub fn canonical(&self) -> String {
        match self {
            Self::Builtin { name, .. } => format!("builtin:{name}"),
            Self::Source {
                source_id, name, ..
            } => format!("source:{source_id}/{name}"),
        }
    }
}

/// One parent-authorized Skill definition and live host resource binding.
/// The child installs these values verbatim, without discovery or package I/O.
/// Definition/visibility stay frozen; Tool reads observe current resource bytes.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ResolvedSubagentSkill {
    /// Effective source and location admitted by the parent.
    pub provenance: crate::skills::SkillProvenance,
    /// Normalized frontmatter definition version, independent of resource bytes.
    pub binding: SkillBinding,
    /// Frozen model-visible metadata, including the actual SKILL.md location.
    pub catalog_entry: SkillCatalogEntry,
}

/// The frozen **physical materialization plane** of one resolved child
/// (Issue #145).
///
/// The rest of [`ResolvedSubagentSpec`] freezes *semantic* identity: which
/// Tool, which version, which Skill. This value freezes what the child needs
/// in order to physically realize those identities with runtimes it owns
/// itself — and nothing more. It carries only the sources the selected
/// capabilities actually require:
///
/// ```text
/// selected source:github/get_issue -> sources = { github: <binding> }
/// selected resource-only All       -> sources = { documents: <binding> }
///                                     (never every configured server)
/// selected nothing external       ->  empty
/// ```
///
/// Each binding is keyed by typed source identity. The Managed Python owner
/// has already prepared its immutable execution binding; the child reuses it
/// through the existing MCP-compatible materializer without package discovery.
///
/// The child never reads `rustx.toml` to obtain any of this: a
/// configuration edit between the parent's freeze and the child's
/// composition cannot change which server the child connects or which store
/// it opens.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ResolvedSubagentMaterialization {
    /// Exactly the native materialization bindings the frozen source selection requires.
    pub sources: BTreeMap<rustx_declarations::capabilities::source::ToolSourceId, McpServerBinding>,
}

impl ResolvedSubagentMaterialization {
    /// Whether this child needs any externally sourced execution plane at
    /// all. A child with no external requirement composes exactly the
    /// deterministic base-only plane it always did.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.sources.is_empty()
    }
}

/// The complete frozen launch specification of one named subagent child.
///
/// Every semantic identity the child needs is already decided here. The
/// child consumes this value and reinterprets nothing: it does not read
/// `rustx.toml`, discover project instructions, choose model state,
/// rediscover Skills, or widen Tool authority.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ResolvedSubagentSpec {
    /// Invoking immutable CFG3 generation, carried unchanged into the child.
    pub generation: crate::runtime::identity::RuntimeResourceRevision,
    /// Owner-produced selection intent and diagnostics of this frozen child.
    pub selection: crate::runtime::agent_profile::FrozenAgentSelection,
    /// The canonical agent name this child was started as.
    pub agent: SubagentName,
    /// The deterministic semantic identity of the definition at start.
    pub definition_digest: NamedAgentDefinitionDigest,
    /// The exact child instruction document, composed as the child's
    /// request-time `AgentProfile` System section.
    pub instructions: String,
    /// The frozen child model **authority**: the completely resolved
    /// invocation (provider binding, protocol, context window, output
    /// budget, Model Profile, effective request parameters, effective
    /// capabilities, compat) of
    /// the invoking attempt's frozen effective configuration.
    ///
    /// A resolved invocation crosses the boundary, never a desired
    /// `SessionModelConfig` plus a catalog path: the child materializes this
    /// decision physically and never reopens `rustx.toml` as semantic
    /// authority, so a catalog edit between parent freeze and child
    /// composition cannot change what the child runs.
    pub model: FrozenModelSpec,
    /// The frozen capability identities, in canonical order.
    pub tools: Vec<ResolvedSubagentTool>,
    /// Frozen source-wide Resources authority, independent of exact Tool selection.
    pub resource_sources: BTreeSet<rustx_declarations::capabilities::source::ToolSourceId>,
    /// The frozen Skill authorizations: exact version identity plus the
    /// model-visible catalog metadata. Bodies and supporting resources are
    /// **not** included: progressive disclosure is preserved and the child
    /// loads them through ordinary Skill semantics.
    pub skills: Vec<ResolvedSubagentSkill>,
    /// Both canonical roots captured from the invoking generation.
    pub skill_roots: Vec<rustx_packages::skills::source::AutomaticSkillRoot>,
    /// Global authored Tool environment, frozen before child preparation.
    pub environment: Vec<(String, String)>,
    /// The frozen project instruction chain, in deterministic order.
    pub project_instructions: Vec<ProjectContextFile>,
    /// The frozen physical materialization plane of the selected external
    /// capabilities (Issue #145).
    pub materialization: ResolvedSubagentMaterialization,
    /// Inherited extensions permitted by this role and the invoking generation.
    pub extensions: crate::extensions::NativeAgentExtensions,
}

/// Semantic identity of the executable child, independent of definition
/// provenance and process-local credentials. Includes the concrete role,
/// frozen routes, model, instructions, tools, skills and source permissions.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(transparent)]
pub struct SubagentExecutionProfileDigest(String);

/// The canonical framing version of [`SubagentExecutionProfileDigest`].
///
/// It is part of the hashed preimage, exactly like the definition digest's
/// version: a later milestone that admits a new profile-defining field bumps
/// this constant so two framings can never collide into one digest.
pub const SUBAGENT_EXECUTION_PROFILE_DIGEST_VERSION: &str = "rustx-subagent-profile-v12";

impl SubagentExecutionProfileDigest {
    /// The stable textual form `sha256:<64 lowercase hex characters>`.
    #[must_use]
    pub fn as_str(&self) -> &str {
        &self.0
    }

    /// Restores this identity from the durable ownership fact that committed
    /// it.
    ///
    /// This is the **only** way to obtain a profile digest without a frozen
    /// [`ResolvedSubagentSpec`] in hand, and it exists so recovery can restore
    /// what a child actually started with. Recovery must never recompute the
    /// value: the role definition and the resource generation are both mutable
    /// and may have changed since the commit, so recomputation would silently
    /// relabel an already-running child.
    #[must_use]
    pub fn from_committed_fact(committed: String) -> Self {
        Self(committed)
    }
}

impl core::fmt::Display for SubagentExecutionProfileDigest {
    fn fmt(&self, formatter: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        formatter.write_str(&self.0)
    }
}

impl ResolvedSubagentSpec {
    pub(crate) fn child_profile(&self) -> crate::runtime::agent_profile::ResolvedAgentProfile {
        crate::runtime::agent_profile::ResolvedAgentProfile {
            terminal: self.selection.terminal,
            description: String::new(),
            instructions: self.instructions.clone(),
            model: None,
            tools: self
                .tools
                .iter()
                .map(|tool| tool.definition().clone())
                .collect(),
            routes: self.selection.routes.clone(),
            tool_selection: self.selection.tools.clone(),
            resource_sources: self.resource_sources.clone(),
            skills: self
                .skills
                .iter()
                .map(|skill| skill.catalog_entry.name.clone())
                .collect(),
            extensions: self.extensions.clone(),
            agents: BTreeSet::new(),
            workflows: BTreeSet::new(),
            hooks: self.selection.hooks.clone(),
            inherit_project_instructions: true,
            diagnostics: self.selection.diagnostics.clone(),
        }
    }

    /// The canonical model-facing names of the frozen capability set.
    #[must_use]
    pub fn tool_names(&self) -> Vec<&str> {
        self.tools.iter().map(ResolvedSubagentTool::name).collect()
    }

    /// Derived from frozen behavior, never used as an authorization token.
    #[must_use]
    pub fn profile_digest(&self) -> SubagentExecutionProfileDigest {
        let Self {
            generation: _,
            selection,
            agent,
            definition_digest: _,
            instructions,
            model,
            tools,
            resource_sources,
            skills,
            skill_roots,
            environment,
            project_instructions,
            materialization,
            extensions,
        } = self;
        compute_profile_digest(&ProfileFraming {
            agent,
            selection,
            instructions,
            model,
            tools,
            resource_sources,
            skills,
            skill_roots,
            environment,
            project_instructions,
            materialization,
            extensions,
        })
    }
}

/// A typed resolution failure.
///
/// Every variant is decided **before** any child process is staged and
/// therefore long before durable ownership commit.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SubagentResolutionError {
    /// Complete selected profiles cannot degrade to executable subsets.
    InvalidProfile {
        diagnostic: crate::runtime::agent_profile::AgentProfileDiagnostic,
    },
    /// An admitted external source could not be prepared.
    Preparation { detail: String },
    /// The invoking generation's catalog admits no agent of that name.
    UnknownAgent {
        /// The requested name.
        agent: String,
        /// The admitted names of this generation, in canonical order.
        available: Vec<String>,
    },
    /// The definition selects a capability whose optional source is
    /// unavailable in this runtime generation. The runtime itself stays
    /// healthy; this invocation cannot start.
    SourceUnavailable {
        /// The offending selector.
        selector: String,
        /// The unavailable source.
        source: String,
        /// The source's bounded availability diagnostic.
        reason: String,
    },
    /// The definition selects a Skill the invoking generation did not admit.
    UnknownSkill {
        /// The offending Skill name.
        skill: String,
    },
    /// The definition selects an admitted Skill that the generation hides
    /// from model invocation. It is never silently omitted.
    SkillNotModelVisible {
        /// The offending Skill name.
        skill: String,
    },
    /// The invoking model cannot be resolved against the frozen registry.
    UnknownModel {
        /// The offending model reference.
        model: String,
        /// The resolution failure detail.
        detail: String,
    },
}

impl core::fmt::Display for SubagentResolutionError {
    fn fmt(&self, formatter: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        match self {
            Self::InvalidProfile { diagnostic } => write!(
                formatter,
                "invalid Agent profile: {:?}",
                diagnostic.redacted()
            ),
            Self::Preparation { detail } => write!(formatter, "child preparation failed: {detail}"),
            Self::UnknownAgent { agent, available } => {
                if available.is_empty() {
                    write!(
                        formatter,
                        "unknown subagent {agent:?}: this runtime admits no named subagent"
                    )
                } else {
                    write!(
                        formatter,
                        "unknown subagent {agent:?}: this runtime admits {}",
                        available.join(", ")
                    )
                }
            }
            Self::SourceUnavailable {
                selector,
                source,
                reason,
            } => write!(
                formatter,
                "the invocation requires {selector}, but capability source {source} is \
                 unavailable in this runtime generation: {reason}"
            ),
            Self::UnknownSkill { skill } => write!(
                formatter,
                "the subagent requires Skill {skill:?}, which this runtime generation did \
                 not admit"
            ),
            Self::SkillNotModelVisible { skill } => write!(
                formatter,
                "the subagent requires Skill {skill:?}, which this runtime generation \
                 admitted but hides from model invocation"
            ),
            Self::UnknownModel { model, detail } => write!(
                formatter,
                "the Agent inherits model {model:?}, which the admitted model catalog \
                 cannot resolve: {detail}"
            ),
        }
    }
}

impl std::error::Error for SubagentResolutionError {}

/// One complete resolution request (Issue #258).
///
/// Every input the frozen contract depends on is named here explicitly, so
/// dynamic delegation cannot introduce an implicit authority source. Static
/// Workflow admission freezes composition separately through the shared profile resolver.
pub struct SubagentResolution<'a> {
    /// The invoking attempt's immutable runtime resource generation.
    pub resources: &'a RuntimeResourceSnapshot,
    /// The named role to resolve.
    pub agent: &'a SubagentName,
    /// The invoking attempt's **frozen effective** model configuration.
    pub attempt_model: &'a SessionModelConfig,
    /// The admitted model binding authority of that same generation.
    pub models: &'a ModelBindingRegistry,
}

#[derive(Debug, Clone)]
pub(crate) struct FrozenAgentComposition {
    selection: crate::runtime::agent_profile::FrozenAgentSelection,
    definition: NamedAgentDefinition,
    tools: Vec<ResolvedSubagentTool>,
    resource_sources: BTreeSet<rustx_declarations::capabilities::source::ToolSourceId>,
    skills: Vec<ResolvedSubagentSkill>,
    extensions: crate::extensions::NativeAgentExtensions,
    materialization: ResolvedSubagentMaterialization,
}

impl FrozenAgentComposition {
    pub(crate) const fn definition(&self) -> &NamedAgentDefinition {
        &self.definition
    }

    pub(crate) fn tool_definitions(&self) -> impl Iterator<Item = &ToolDefinition> {
        self.tools.iter().map(|tool| match tool {
            ResolvedSubagentTool::Builtin { definition, .. }
            | ResolvedSubagentTool::Source { definition, .. } => definition,
        })
    }

    pub(crate) fn sources(
        &self,
    ) -> impl Iterator<Item = &rustx_declarations::capabilities::source::ToolSourceId> {
        self.resource_sources
            .iter()
            .chain(self.materialization.sources.keys())
    }

    pub(crate) fn skills(
        &self,
    ) -> impl Iterator<Item = (&str, &crate::runtime::identity::SkillVersionId)> {
        self.skills
            .iter()
            .map(|skill| (skill.catalog_entry.name.as_str(), &skill.binding.version_id))
    }

    pub(crate) fn freeze(
        definition: &NamedAgentDefinition,
        profile: &crate::runtime::agent_profile::ResolvedAgentProfile,
        skills: &crate::skills::SkillSnapshot,
        servers: &crate::tools::mcp::McpServerBindings,
    ) -> Result<Self, SubagentResolutionError> {
        if let Some(diagnostic) = profile
            .diagnostics
            .iter()
            .find(|reason| reason.blocks_delegation())
        {
            return Err(SubagentResolutionError::InvalidProfile {
                diagnostic: diagnostic.redacted(),
            });
        }
        let tools = profile.tools.iter().map(freeze_tool).collect::<Vec<_>>();
        Ok(Self {
            selection: profile.frozen_selection(),
            definition: definition.clone(),
            skills: resolve_skills(&profile.skills, skills)?,
            extensions: profile.extensions.clone(),
            materialization: resolve_materialization(
                &tools,
                &profile.resource_sources,
                &profile.routes,
                servers,
            )?,
            resource_sources: profile.resource_sources.clone(),
            tools,
        })
    }

    pub(crate) fn bind(
        &self,
        resources: &RuntimeResourceSnapshot,
        attempt_model: &SessionModelConfig,
        models: &ModelBindingRegistry,
    ) -> Result<ResolvedSubagentSpec, SubagentResolutionError> {
        let definition = &self.definition;
        Ok(ResolvedSubagentSpec {
            generation: resources.revision(),
            selection: self.selection.clone(),
            agent: definition.name().clone(),
            definition_digest: definition.digest().clone(),
            instructions: definition.instructions().to_owned(),
            model: resolve_model(attempt_model, models)?,
            tools: self.tools.clone(),
            resource_sources: self.resource_sources.clone(),
            skills: self.skills.clone(),
            skill_roots: resources.capability().skills().roots().to_vec(),
            environment: resources
                .capability()
                .effective_environment()
                .authorized_entries()
                .to_vec(),
            project_instructions: resolve_project_instructions(definition, resources),
            materialization: self.materialization.clone(),
            extensions: self.extensions.clone(),
        })
    }
}

/// Dynamic delegation and workflow admission share the resolved role
/// and `FrozenAgentComposition`.
pub struct SubagentResolver;

impl SubagentResolver {
    /// Resolves and freezes one child execution contract.
    ///
    /// Use the role and tool routes admitted in the invoking snapshot.
    /// Unavailable optional tools stay excluded from the child contract.
    ///
    /// # Errors
    ///
    /// Returns the first typed [`SubagentResolutionError`].
    /// # Panics
    /// Panics if an internally constructed generation violates catalog/profile coherence.
    pub fn resolve(
        request: &SubagentResolution<'_>,
    ) -> Result<ResolvedSubagentSpec, SubagentResolutionError> {
        let resources = request.resources;
        let catalog = resources.subagents();
        let admission = resources.delegatable_agents();
        let definition = catalog
            .get(request.agent)
            .filter(|_| admission.contains(request.agent))
            .ok_or_else(|| SubagentResolutionError::UnknownAgent {
                agent: request.agent.as_str().to_owned(),
                available: admission
                    .iter()
                    .map(|name| name.as_str().to_owned())
                    .collect(),
            })?;
        let capability = resources.capability();
        let resolved = resources
            .resolved_agent(definition.name())
            .expect("generation resolved its complete catalog");
        let frozen = FrozenAgentComposition::freeze(
            definition,
            resolved,
            capability.skills(),
            capability.mcp_servers(),
        )?;
        frozen.bind(resources, request.attempt_model, request.models)
    }
}

fn freeze_tool(definition: &ToolDefinition) -> ResolvedSubagentTool {
    match definition.origin.source() {
        Some(source_id) => ResolvedSubagentTool::Source {
            identity: crate::tools::mcp::source_tool_identity(&source_id, definition),
            source_id,
            tool_id: definition.id.clone(),
            name: definition.source_local_name().to_owned(),
            definition: definition.clone(),
        },
        None => ResolvedSubagentTool::Builtin {
            tool_id: definition.id.clone(),
            name: definition.name.clone(),
            definition: definition.clone(),
        },
    }
}

fn resolve_skills(
    selected_skills: &[String],
    skills: &SkillSnapshot,
) -> Result<Vec<ResolvedSubagentSkill>, SubagentResolutionError> {
    let mut resolved = Vec::with_capacity(selected_skills.len());
    for selected in selected_skills {
        let Some(package) = skills
            .packages()
            .iter()
            .find(|package| package.name() == selected)
        else {
            return Err(SubagentResolutionError::UnknownSkill {
                skill: selected.clone(),
            });
        };
        let Some(catalog_entry) = skills
            .catalog_entries()
            .iter()
            .find(|entry| entry.name == *selected)
        else {
            return Err(SubagentResolutionError::SkillNotModelVisible {
                skill: selected.clone(),
            });
        };
        resolved.push(ResolvedSubagentSkill {
            provenance: skills
                .provenance()
                .iter()
                .find(|entry| entry.name == *selected)
                .expect("admitted Skill provenance")
                .clone(),
            binding: SkillBinding {
                skill_id: package.id().clone(),
                version_id: package.version_id().clone(),
            },
            catalog_entry: catalog_entry.clone(),
        });
    }
    Ok(resolved)
}

fn resolve_materialization(
    tools: &[ResolvedSubagentTool],
    resource_sources: &BTreeSet<rustx_declarations::capabilities::source::ToolSourceId>,
    routes: &ToolRouteProjection,
    configured: &McpServerBindings,
) -> Result<ResolvedSubagentMaterialization, SubagentResolutionError> {
    let required = tools
        .iter()
        .filter_map(|tool| match tool {
            ResolvedSubagentTool::Builtin { .. } => None,
            ResolvedSubagentTool::Source { source_id, .. } => Some(source_id),
        })
        .chain(resource_sources)
        .chain(routes.admitted_sources())
        .collect::<BTreeSet<_>>();
    let mut sources = BTreeMap::new();
    for source_id in required {
        let server_id = crate::tools::mcp::source_server_id(source_id);
        let binding = configured.get(&server_id).ok_or_else(|| {
            SubagentResolutionError::SourceUnavailable {
                selector: format!("source:{source_id}"),
                source: source_id.to_string(),
                reason: "the runtime generation configures no such source binding".to_owned(),
            }
        })?;
        sources.insert(source_id.clone(), binding.clone());
    }
    Ok(ResolvedSubagentMaterialization { sources })
}

fn resolve_model(
    configured: &SessionModelConfig,
    models: &ModelBindingRegistry,
) -> Result<FrozenModelSpec, SubagentResolutionError> {
    FrozenModelSpec::freeze(models, configured).map_err(|error| {
        SubagentResolutionError::UnknownModel {
            model: configured.model.to_string(),
            detail: error.to_string(),
        }
    })
}

pub(crate) fn resolve_project_instructions(
    definition: &NamedAgentDefinition,
    resources: &RuntimeResourceSnapshot,
) -> Vec<ProjectContextFile> {
    if definition.inherits_project_instructions() {
        resources.project_context_files().to_vec()
    } else {
        Vec::new()
    }
}

struct ProfileFraming<'a> {
    agent: &'a SubagentName,
    selection: &'a FrozenAgentSelection,
    instructions: &'a str,
    model: &'a FrozenModelSpec,
    tools: &'a [ResolvedSubagentTool],
    resource_sources: &'a BTreeSet<rustx_declarations::capabilities::source::ToolSourceId>,
    skills: &'a [ResolvedSubagentSkill],
    skill_roots: &'a [rustx_packages::skills::source::AutomaticSkillRoot],
    environment: &'a [(String, String)],
    project_instructions: &'a [ProjectContextFile],
    materialization: &'a ResolvedSubagentMaterialization,
    extensions: &'a crate::extensions::NativeAgentExtensions,
}

#[allow(clippy::too_many_lines)]
fn compute_profile_digest(framing: &ProfileFraming<'_>) -> SubagentExecutionProfileDigest {
    let mut hasher = Sha256::new();
    hasher.update(SUBAGENT_EXECUTION_PROFILE_DIGEST_VERSION.as_bytes());
    hasher.update(b"\n");
    field(&mut hasher, "agent", framing.agent.as_str());
    field(&mut hasher, "instructions", framing.instructions);
    for root in framing.skill_roots {
        field(&mut hasher, "skill_root.source", root.source.as_str());
        field(&mut hasher, "skill_root.path", &root.root.to_string_lossy());
    }
    for (name, value) in framing.environment {
        field(&mut hasher, "environment.name", name);
        field(&mut hasher, "environment.value", value);
    }
    let crate::model::frozen::FrozenModelSpec {
        configured: _,
        primary,
        summary,
    } = framing.model;
    frame_frozen_model_invocation(&mut hasher, "model", primary);
    field(&mut hasher, "model_summary", "auxiliary");
    frame_frozen_model_invocation(&mut hasher, "model_summary", &summary.0);
    count(&mut hasher, "tools", framing.tools.len());
    for tool in framing.tools {
        match tool {
            ResolvedSubagentTool::Builtin {
                tool_id,
                name,
                definition,
            } => {
                field(&mut hasher, "tool", "builtin");
                field(&mut hasher, "tool.tool_id", tool_id.as_str());
                field(&mut hasher, "tool.name", name);
                frame_tool_definition(&mut hasher, "tool.definition", definition);
            }
            ResolvedSubagentTool::Source {
                source_id,
                tool_id,
                name,
                definition,
                identity,
            } => {
                field(&mut hasher, "tool", "source");
                field(&mut hasher, "tool.source_id", &source_id.to_string());
                field(&mut hasher, "tool.tool_id", tool_id.as_str());
                field(&mut hasher, "tool.name", name);
                frame_tool_definition(&mut hasher, "tool.definition", definition);
                field(&mut hasher, "tool.source_identity", identity.as_str());
                let permissions = framing
                    .materialization
                    .sources
                    .get(source_id)
                    .map_or_default(|binding| {
                        binding
                            .tool_permissions
                            .get(name)
                            .copied()
                            .or(binding.permissions)
                            .unwrap_or_default()
                    });
                field(
                    &mut hasher,
                    "tool.permissions",
                    &canonical_json(&permissions),
                );
            }
        }
    }
    count(&mut hasher, "skills", framing.skills.len());
    for skill in framing.skills {
        let ResolvedSubagentSkill {
            provenance,
            binding,
            catalog_entry,
        } = skill;
        field(&mut hasher, "skill.id", binding.skill_id.as_str());
        field(&mut hasher, "skill.version_id", binding.version_id.as_str());
        let rustx_transcript::context::code_mode::SkillCatalogEntry {
            name,
            description,
            location,
        } = catalog_entry;
        field(&mut hasher, "skill.name", name);
        field(&mut hasher, "skill.description", description);
        field(&mut hasher, "skill.location", location);
        field(&mut hasher, "skill.source", provenance.source.as_str());
        if let Some(plugin) = &provenance.plugin {
            field(&mut hasher, "skill.plugin", &canonical_json(plugin));
        }
    }
    count(
        &mut hasher,
        "project_instruction_files",
        framing.project_instructions.len(),
    );
    for file in framing.project_instructions {
        field(
            &mut hasher,
            "project_instruction_path",
            &file.path.display().to_string(),
        );
        field(&mut hasher, "project_instruction_content", &file.content);
    }
    count(
        &mut hasher,
        "resource_sources",
        framing.resource_sources.len(),
    );
    for (hook, digest) in &framing.selection.hooks {
        field(&mut hasher, "hook", hook);
        field(&mut hasher, "hook_revision", digest);
    }
    for source in framing.resource_sources {
        field(&mut hasher, "resource_source", &source.to_string());
    }
    field(
        &mut hasher,
        "tool_selection",
        &super::catalog::tool_selection_framing(&framing.selection.tools),
    );
    field(
        &mut hasher,
        "terminal_policy",
        &canonical_json(&framing.selection.terminal),
    );
    field(
        &mut hasher,
        "tool_routes",
        &canonical_json(&framing.selection.routes),
    );
    count(
        &mut hasher,
        "materialization_sources",
        framing.materialization.sources.len(),
    );
    for (source, binding) in &framing.materialization.sources {
        field(&mut hasher, "materialization_source", &source.to_string());
        if let Some(origin) = &binding.plugin {
            field(
                &mut hasher,
                "materialization_source.plugin_key",
                &origin.cache_key,
            );
        }
        if framing
            .selection
            .routes
            .sources
            .get(source)
            .is_some_and(|route| {
                route.script == RouteStatus::Pending && route.demand == SourceDemand::Lazy
            })
            && let Some(policy) = framing.selection.tools.sources.get(source)
        {
            frame_pending_policy(&mut hasher, policy, binding);
        }
        if framing.resource_sources.contains(source) {
            for name in crate::tools::mcp::RESOURCE_TOOL_NAMES {
                let permissions = binding
                    .tool_permissions
                    .get(name)
                    .copied()
                    .or(binding.permissions)
                    .unwrap_or_default();
                field(&mut hasher, "resource_helper", name);
                field(
                    &mut hasher,
                    "resource_helper.permissions",
                    &canonical_json(&permissions),
                );
            }

            field(
                &mut hasher,
                "materialization_source.resource_execution_policy",
                &format!("{:?}", binding.policy.execution),
            );
        }
    }
    field(
        &mut hasher,
        "extensions",
        &framing.extensions.effective_digest_framing(),
    );
    SubagentExecutionProfileDigest(format!("sha256:{:x}", hasher.finalize()))
}

fn frame_pending_policy(
    hasher: &mut Sha256,
    policy: &SourcePolicyDocument,
    binding: &McpServerBinding,
) {
    field(
        hasher,
        "pending.execution",
        &canonical_json(&binding.policy.execution),
    );
    let default = binding.permissions.unwrap_or_default();
    let mut frame =
        |name: &str, permissions: &rustx_declarations::runtime::permission::resource::ResourcePermissionSet| {
            if policy.exposure_for(name) != SourceExposure::Disabled {
                field(hasher, "pending.name", name);
                field(hasher, "pending.permissions", &canonical_json(permissions));
            }
        };
    match &policy.selection {
        SourceToolSelection::All => {
            for (name, permissions) in &binding.tool_permissions {
                if *permissions != default {
                    frame(name, permissions);
                }
            }
            field(hasher, "pending.default", &canonical_json(&default));
        }
        SourceToolSelection::Exact(names) => {
            for name in names.as_slice().iter().collect::<BTreeSet<_>>() {
                frame(name, binding.tool_permissions.get(name).unwrap_or(&default));
            }
        }
    }
}

/// Frames the complete semantic contract of one frozen [`ToolDefinition`]
/// under `prefix`.
///
/// # Why a `ToolId` is not enough
///
/// A `ToolId` is a stable *capability* identity, not a digest of the runtime
/// and model-facing semantics a definition was frozen with. The same
/// `tool-read` identity can be frozen with a different description, a
/// different input schema, or different execution, concurrency, approval, or
/// replay policies, and the child executes **the frozen definition** — not a
/// definition it looks up by id. Framing `builtin:{tool_id}:{name}` therefore
/// collapsed materially different child execution contracts into one identity.
///
/// # The classification
///
/// Every field of [`ToolDefinition`] is destructured, so adding one is a
/// compile error until it is decided. All seven are **included**:
///
/// ```text
/// id                  the capability identity the child resolves against
/// name                the model-facing name the model emits calls with
/// origin              Builtin vs a specific MCP server: the same name from
///                     two origins is two different capabilities
/// description         model-facing prose; it changes what the model does
/// input_schema        the accepted-argument contract, framed through the
///                     rustX-owned canonical JSON writer
/// output_schema       optional programmatic result contract
/// execution_policy    attempt-owned vs conversation-owned vs model-selected
/// replay_policy       whether the runtime may re-execute after an unknown
///                     outcome
/// ```
///
/// Permission is decided by the built-in mode matrix and resource overrides,
/// never by a per-tool authoring axis on the frozen definition. Batch slots
/// may run concurrently; domain owners keep their own synchronization.
///
/// `replay_policy` is included deliberately rather than by omission. It is
/// today's frozen declaration of whether automatic re-execution after a crash
/// is permitted, it crosses the session view boundary into the child's
/// observable tool projection, and its own documentation defers the consuming
/// recovery policy to a later milestone. Excluding it would require proving it
/// can never affect behavior, which is exactly what that deferral refuses to
/// promise; a durable identity committed today must not silently equate an
/// `Idempotent` tool with a `Never` one.
///
/// Nothing is excluded: [`ToolDefinition`] carries no physical, secret, or
/// execution-correlation field. Physical materialization detail lives in
/// [`ResolvedSubagentMaterialization`], and the invocation
/// metadata the runtime adds is added to the *compiled* model-facing
/// definition, never to this canonical one.
fn frame_tool_definition(hasher: &mut Sha256, prefix: &str, definition: &ToolDefinition) {
    let ToolDefinition {
        id,
        name,
        description,
        input_schema,
        output_schema,
        execution_policy,
        replay_policy,
        origin,
    } = definition;
    let key = |suffix: &str| format!("{prefix}.{suffix}");
    field(hasher, &key("id"), id.as_str());
    field(hasher, &key("name"), name);
    match origin {
        rustx_transcript::tools::types::ToolOrigin::Host { namespace, name } => {
            field(
                hasher,
                &key("origin"),
                &format!("host:{namespace:?}:{name}"),
            );
        }
        rustx_transcript::tools::types::ToolOrigin::ManagedPython { package } => {
            field(hasher, &key("origin"), &format!("python:{package}"));
        }
        rustx_transcript::tools::types::ToolOrigin::Builtin => {
            field(hasher, &key("origin"), "builtin");
        }
        rustx_transcript::tools::types::ToolOrigin::Mcp {
            server_id,
            source,
            annotations,
            plugin,
        } => {
            if let Some(hints) = annotations {
                field(
                    hasher,
                    &key("origin_annotations"),
                    &serde_json::json!(hints).to_string(),
                );
            }
            field(
                hasher,
                &key("origin"),
                &format!("mcp:{}", server_id.as_str()),
            );
            field(
                hasher,
                &key("origin_source"),
                source.as_deref().unwrap_or(""),
            );
            if let Some(plugin) = plugin {
                field(hasher, &key("origin_plugin_raw_tool"), &plugin.raw_tool);
                field(hasher, &key("origin_plugin_raw_server"), &plugin.raw_server);
                field(
                    hasher,
                    &key("origin_plugin_provenance"),
                    &crate::tools::mcp::identity::canonical_json(
                        &serde_json::to_value(&plugin.provenance)
                            .expect("plugin provenance serializes"),
                    ),
                );
            }
        }
    }
    field(hasher, &key("description"), description);
    // The rustX-owned canonical JSON writer, shared with the cross-process
    // MCP Tool identity: object keys sorted recursively, array order
    // preserved because it is semantic in JSON Schema, and numbers and
    // escapes written by rustX rather than by whatever `serde_json`'s map
    // implementation and feature flags happen to do in this build.
    field(
        hasher,
        &key("input_schema"),
        &crate::tools::mcp::identity::canonical_json(input_schema),
    );
    if let Some(schema) = output_schema {
        field(
            hasher,
            &key("output_schema"),
            &crate::tools::mcp::identity::canonical_json(schema),
        );
    }
    field(
        hasher,
        &key("execution_policy"),
        &format!("{execution_policy:?}"),
    );
    field(hasher, &key("replay_policy"), &format!("{replay_policy:?}"));
}

fn frame_frozen_model_invocation(
    hasher: &mut Sha256,
    prefix: &str,
    invocation: &crate::model::frozen::FrozenModelInvocation,
) {
    let crate::model::frozen::FrozenModelInvocation {
        binding: _,
        wire_model: _,
        model,
        protocol,
        context_window,
        model_max_output_tokens,
        max_output_tokens,
        profile,
        request_params,
        capabilities,
        declared_capabilities,
        compat,
    } = invocation;
    let key = |suffix: &str| format!("{prefix}.{suffix}");
    field(hasher, &key("model"), &model.to_string());
    field(hasher, &key("protocol"), &format!("{protocol:?}"));
    field(hasher, &key("context_window"), &context_window.to_string());
    field(
        hasher,
        &key("model_max_output_tokens"),
        &model_max_output_tokens.to_string(),
    );
    field(
        hasher,
        &key("effective_max_output_tokens"),
        &max_output_tokens.to_string(),
    );
    match profile {
        None => field(hasher, &key("profile"), "\u{0}absent"),
        Some(profile) => field(hasher, &key("profile"), profile.as_str()),
    }
    field(
        hasher,
        &key("request_params"),
        &canonical_json(request_params),
    );
    field(hasher, &key("capabilities"), &canonical_json(capabilities));
    field(
        hasher,
        &key("declared_capabilities"),
        &canonical_json(declared_capabilities),
    );
    let rustx_model::capabilities::ModelCompat {
        chat_max_tokens_field,
        chat_stream_usage,
        chat_reasoning_replay,
        chat_tool_protocol,
        responses_storage,
        explicit_fields: _,
    } = compat;
    field(
        hasher,
        &key("compat.chat_max_tokens_field"),
        &format!("{chat_max_tokens_field:?}"),
    );
    field(
        hasher,
        &key("compat.chat_stream_usage"),
        &format!("{chat_stream_usage:?}"),
    );
    match chat_reasoning_replay {
        None => field(hasher, &key("compat.chat_reasoning_replay"), "\u{0}absent"),
        Some(replay) => field(
            hasher,
            &key("compat.chat_reasoning_replay"),
            &format!("{replay:?}"),
        ),
    }
    field(
        hasher,
        &key("compat.chat_tool_protocol"),
        &format!("{chat_tool_protocol:?}"),
    );
    field(
        hasher,
        &key("compat.responses_storage"),
        &format!("{responses_storage:?}"),
    );
}

/// Serializes one arbitrary value into rustX canonical JSON text.
///
/// This is a thin generic adapter over
/// [`crate::tools::mcp::identity::canonical_json`], deliberately rather than a
/// second canonicalizer: the profile digest and the cross-process MCP Tool
/// identity must agree on what "the same JSON document" means, and one writer
/// is how that stays true. It owns object-key ordering, array order, number
/// formatting and string escaping itself, so no `serde_json` map
/// implementation or feature flag can move a digest.
fn canonical_json<T: Serialize>(value: &T) -> String {
    serde_json::to_value(value).map_or_else(
        |_| "\u{0}unserializable".to_owned(),
        |value| crate::tools::mcp::identity::canonical_json(&value),
    )
}

fn field(hasher: &mut Sha256, key: &str, value: &str) {
    hasher.update(format!("{key}={}\n", value.len()).as_bytes());
    hasher.update(value.as_bytes());
    hasher.update(b"\n");
}

fn count(hasher: &mut Sha256, key: &str, value: usize) {
    hasher.update(format!("{key}#{value}\n").as_bytes());
}

#[must_use]
pub(crate) fn render_agent_routing(catalog: &AgentCatalog) -> String {
    if catalog.is_empty() {
        return "This runtime admits no named subagent; the call always fails.".to_owned();
    }
    let mut rendered = String::from("Available agents:");
    for definition in catalog.definitions() {
        use std::fmt::Write as _;
        let _ = write!(
            rendered,
            "\n- {}: {}",
            definition.name(),
            definition.description()
        );
    }
    rendered
}

#[cfg(test)]
mod resource_profile_tests;

impl AsRef<str> for SubagentExecutionProfileDigest {
    fn as_ref(&self) -> &str {
        self.as_str()
    }
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeSet;

    use super::{ResolvedSubagentTool, SubagentResolutionError, freeze_tool, render_agent_routing};
    use crate::runtime::agent_profile::AgentProfileDiagnostic;
    use crate::runtime::identity::{McpServerId, ToolId};
    use rustx_transcript::tools::types::{
        ToolDefinition, ToolExecutionPolicy, ToolOrigin, ToolReplayPolicy,
    };
    use {
        crate::capabilities::AvailableToolCatalog,
        rustx_declarations::capabilities::availability::{
            CapabilityAvailability, CapabilitySourceState,
        },
        rustx_declarations::capabilities::source::ToolSourceId,
    };
    use {
        crate::capabilities::selection::ToolSelectionError,
        rustx_declarations::capabilities::selection::{
            SourcePolicyDocument, ToolRouteProjection, ToolSelectionDocument,
        },
    };
    use {
        crate::runtime::subagent::catalog::{AgentCatalog, NamedAgentDefinition},
        rustx_events::runtime::subagent::SubagentName,
    };

    fn tool(name: &str, origin: ToolOrigin) -> ToolDefinition {
        ToolDefinition {
            output_schema: None,
            id: ToolId::new(format!("tool-{name}-{origin:?}")),
            name: name.to_owned(),
            description: format!("{name} tool"),
            input_schema: serde_json::json!({"type": "object", "additionalProperties": false})
                .into(),
            execution_policy: ToolExecutionPolicy::ForegroundOnly,
            replay_policy: ToolReplayPolicy::Never,
            origin,
        }
    }

    struct UnusedExecutor;
    impl crate::tools::executor::ToolExecutor for UnusedExecutor {
        fn start<'a>(
            &'a self,
            _: rustx_transcript::tools::types::ToolInvocation,
            _: crate::tools::executor::ToolExecutionContext<'a>,
        ) -> rustx_host::tools::ToolExecutionHandle<'a> {
            panic!("selector tests never execute tools")
        }
        fn progress_capability(&self) -> rustx_transcript::tools::deadline::ToolProgressCapability {
            rustx_transcript::tools::deadline::ToolProgressCapability::None
        }
    }

    pub(super) fn catalog(definitions: Vec<ToolDefinition>) -> AvailableToolCatalog {
        AvailableToolCatalog::new(
            definitions
                .into_iter()
                .flat_map(|definition| {
                    crate::tools::executor::ToolRegistry::from_registrations([
                        crate::tools::executor::ToolRegistration::plain(
                            definition,
                            std::sync::Arc::new(UnusedExecutor),
                        ),
                    ])
                    .unwrap()
                    .validated_registrations()
                })
                .collect(),
        )
    }

    #[test]
    fn agent_all_freezes_finite_exact_tools_from_only_the_supplied_generation() {
        use rustx_declarations::capabilities::source::ToolSourceId;
        for source in [
            ToolSourceId::Mcp(McpServerId::new("github")),
            ToolSourceId::ManagedPython("data-analysis".into()),
        ] {
            let origin = match &source {
                ToolSourceId::Mcp(id) => ToolOrigin::Mcp {
                    server_id: id.clone(),
                    source: None,
                    annotations: None,
                    plugin: None,
                },
                ToolSourceId::ManagedPython(package) => ToolOrigin::ManagedPython {
                    package: package.clone(),
                },
            };
            let r1 = catalog(vec![tool("b", origin.clone()), tool("a", origin.clone())]);
            let r2 = catalog(vec![
                tool("c", origin.clone()),
                tool("a", origin.clone()),
                tool("b", origin),
            ]);
            let availability = [(source.clone(), CapabilitySourceState::Ready)].into();
            let all = definition(ToolSelectionDocument {
                sources: [(source.clone(), SourcePolicyDocument::DIRECT_ALL)].into(),
                ..Default::default()
            });
            let frozen = resolve_tools(&all, &r1, &availability).unwrap();
            let names = |tools: &[ResolvedSubagentTool]| {
                tools
                    .iter()
                    .map(|tool| {
                        let ResolvedSubagentTool::Source {
                            source_id,
                            name,
                            definition,
                            identity,
                            ..
                        } = tool
                        else {
                            panic!("All must freeze exact source Tools")
                        };
                        assert_eq!(source_id, &source);
                        assert_eq!(name, &definition.name);
                        assert_eq!(
                            identity,
                            &crate::tools::mcp::source_tool_identity(source_id, definition)
                        );
                        name.clone()
                    })
                    .collect::<Vec<_>>()
            };
            assert_eq!(names(&frozen), ["a", "b"]);
            assert_eq!(
                names(&resolve_tools(&all, &r2, &availability).unwrap()),
                ["a", "b", "c"]
            );
            assert_eq!(
                names(&resolve_tools(&all, &r1, &availability).unwrap()),
                ["a", "b"]
            );
            assert_eq!(names(&frozen), ["a", "b"]);
        }
    }

    fn available() -> AvailableToolCatalog {
        catalog(vec![
            tool("read", ToolOrigin::Builtin),
            tool("grep", ToolOrigin::Builtin),
            tool(
                "get_issue",
                ToolOrigin::Mcp {
                    server_id: McpServerId::new("github"),
                    source: None,
                    annotations: None,
                    plugin: None,
                },
            ),
            tool(
                "repository_symbols",
                ToolOrigin::ManagedPython {
                    package: "symbols".into(),
                },
            ),
        ])
    }

    fn resolve_tools(
        definition: &NamedAgentDefinition,
        available: &AvailableToolCatalog,
        availability: &CapabilityAvailability,
    ) -> Result<Vec<ResolvedSubagentTool>, SubagentResolutionError> {
        use crate::runtime::agent_profile::{
            AgentProfileAuthority, AgentScope, resolve_agent_profile,
        };
        let skills = crate::skills::SkillSnapshot::default();
        let profile = resolve_agent_profile(
            definition.profile(),
            &AgentProfileAuthority {
                tools: available,
                availability,
                skills: &skills,
                workflows: &std::collections::BTreeMap::new(),
                scope: AgentScope::OneShotChild,
            },
        );
        let servers = definition
            .tools()
            .sources
            .keys()
            .map(|source| {
                (
                    crate::tools::mcp::source_server_id(source),
                    super::resource_profile_tests::binding(source),
                )
            })
            .collect();
        Ok(super::FrozenAgentComposition::freeze(definition, &profile, &skills, &servers)?.tools)
    }

    fn selection(document: &str) -> ToolSelectionDocument {
        toml::from_str(document).unwrap()
    }

    fn definition(tools: ToolSelectionDocument) -> NamedAgentDefinition {
        NamedAgentDefinition::new(
            SubagentName::parse("explore").expect("name"),
            crate::runtime::agent_profile::AgentProfile {
                description: "description".to_owned(),
                instructions: "instructions".to_owned(),
                model: None,
                tools,
                skills: crate::runtime::agent_profile::AgentSkillSelection::default(),
                hooks: std::collections::BTreeMap::new(),
                inherit_project_instructions: true,
                permissions: None,
                extensions: crate::extensions::NativeAgentExtensions::with_agent_status(
                    crate::context::AgentStatusConfig::default(),
                )
                .and_todo(),
            },
            std::path::PathBuf::from("/w/explore.md"),
        )
        .expect("definition")
    }

    fn ready() -> CapabilityAvailability {
        let mut availability = CapabilityAvailability::new();
        availability.insert(
            ToolSourceId::ManagedPython("symbols".into()),
            CapabilitySourceState::Ready,
        );
        availability.insert(
            ToolSourceId::Mcp(McpServerId::new("github")),
            CapabilitySourceState::Ready,
        );
        availability
    }

    #[test]
    fn every_origin_freezes_its_exact_source_identity() {
        let resolved = resolve_tools(
            &definition(selection(r#"
                native.read = 'direct'
                sources.github = {exposure = 'direct', selection = ['get_issue']}
                sources."python:symbols" = {exposure = 'code_mode', selection = ['repository_symbols']}
            "#)),
            &available(),
            &ready(),
        )
        .expect("resolution");
        assert_eq!(
            resolved
                .iter()
                .map(ResolvedSubagentTool::canonical)
                .collect::<BTreeSet<_>>(),
            [
                "builtin:read",
                "source:github/get_issue",
                "source:python:symbols/repository_symbols"
            ]
            .map(str::to_owned)
            .into()
        );
    }

    #[test]
    fn the_materialization_plane_freezes_only_required_sources() {
        use super::{ResolvedSubagentMaterialization, resolve_materialization};
        let github = McpServerId::new("github");
        let unrelated = McpServerId::new("filesystem");
        let binding = || crate::tools::mcp::McpServerBinding {
            credentials: crate::credentials::SourceCredentials::default(),
            transport: crate::tools::mcp::McpTransportConfig::Stdio {
                program: "server".to_owned(),
                args: Vec::new(),
                cwd: None,
                environment: std::collections::BTreeMap::new(),
            },
            policy: rustx_transcript::tools::types::ToolInvocationPolicy::default(),
            permissions: None,
            selection: None,
            resources: true,
            paused: false,
            tool_permissions: std::collections::BTreeMap::new(),
            plugin: None,
        };
        let configured: crate::tools::mcp::McpServerBindings =
            [(github.clone(), binding()), (unrelated.clone(), binding())]
                .into_iter()
                .collect();

        let tools = vec![
            freeze_tool(&tool("read", ToolOrigin::Builtin)),
            freeze_tool(&tool(
                "get_issue",
                ToolOrigin::Mcp {
                    server_id: github.clone(),
                    source: None,
                    annotations: None,
                    plugin: None,
                },
            )),
        ];
        let routes = ToolRouteProjection::default();
        let plane =
            resolve_materialization(&tools, &BTreeSet::new(), &routes, &configured).expect("plane");
        assert_eq!(
            plane.sources.keys().collect::<Vec<_>>(),
            vec![&rustx_declarations::capabilities::source::ToolSourceId::Mcp(github.clone())],
            "the unrelated configured server is never frozen for this child"
        );
        assert!(
            !plane.sources.contains_key(
                &rustx_declarations::capabilities::source::ToolSourceId::Mcp(unrelated)
            )
        );
        assert!(!plane.is_empty());

        let builtin_only = vec![freeze_tool(&tool("read", ToolOrigin::Builtin))];
        assert_eq!(
            resolve_materialization(&builtin_only, &BTreeSet::new(), &routes, &configured)
                .expect("plane"),
            ResolvedSubagentMaterialization::default()
        );
    }

    #[test]
    fn a_resource_only_child_freezes_its_own_sources_and_generation_bindings() {
        use crate::runtime::agent_profile::{
            AgentProfileAuthority, AgentScope, resolve_agent_profile,
        };
        for source in [
            ToolSourceId::Mcp(McpServerId::new("documents")),
            ToolSourceId::ManagedPython("reports".into()),
        ] {
            let unrelated = ToolSourceId::Mcp(McpServerId::new("root-only"));
            let available = catalog(Vec::new())
                .with_resource_sources([source.clone(), unrelated.clone()].into());
            let availability = [
                (source.clone(), CapabilitySourceState::Ready),
                (unrelated, CapabilitySourceState::Ready),
            ]
            .into();
            let skills = crate::skills::SkillSnapshot::default();
            let definition = role_with(
                ToolSelectionDocument {
                    sources: [(source.clone(), SourcePolicyDocument::DIRECT_ALL)].into(),
                    ..Default::default()
                },
                crate::extensions::NativeAgentExtensions::none(),
            );
            let authority = AgentProfileAuthority {
                tools: &available,
                availability: &availability,
                skills: &skills,
                workflows: &std::collections::BTreeMap::new(),
                scope: AgentScope::OneShotChild,
            };
            let profile = resolve_agent_profile(definition.profile(), &authority);
            let server = crate::tools::mcp::source_server_id(&source);
            let binding = crate::tools::mcp::McpServerBinding {
                credentials: crate::credentials::SourceCredentials::default(),
                transport: crate::tools::mcp::McpTransportConfig::Stdio {
                    program: "frozen-generation-server".into(),
                    args: Vec::new(),
                    cwd: None,
                    environment: std::collections::BTreeMap::new(),
                },
                policy: rustx_transcript::tools::types::ToolInvocationPolicy::default(),
                permissions: None,
                selection: None,
                resources: true,
                paused: false,
                tool_permissions: std::collections::BTreeMap::new(),
                plugin: None,
            };
            let mut configured = [(server.clone(), binding.clone())].into();
            let frozen =
                super::FrozenAgentComposition::freeze(&definition, &profile, &skills, &configured)
                    .unwrap();
            assert_eq!(
                frozen.tools,
                [] as [crate::runtime::subagent::resolver::ResolvedSubagentTool; 0]
            );
            assert_eq!(frozen.resource_sources, [source.clone()].into());
            assert_eq!(
                frozen.materialization.sources,
                [(source.clone(), binding)].into()
            );
            configured.get_mut(&server).unwrap().policy =
                rustx_transcript::tools::types::ToolInvocationPolicy::new(
                    rustx_transcript::tools::types::ToolExecutionPolicy::BackgroundOnly,
                );
            assert_eq!(
                frozen.materialization.sources[&source].policy,
                rustx_transcript::tools::types::ToolInvocationPolicy::default(),
                "resource-only MCP and managed Python children retain the captured source policy"
            );
            configured.clear();
            assert!(!frozen.materialization.is_empty());
            assert!(
                super::FrozenAgentComposition::freeze(&definition, &profile, &skills, &configured,)
                    .is_err(),
                "a later source removal cannot rewrite an already frozen binding"
            );
        }
    }

    #[test]
    fn exact_only_child_never_freezes_source_resources() {
        use crate::runtime::agent_profile::{
            AgentProfileAuthority, AgentScope, resolve_agent_profile,
        };
        let source = ToolSourceId::Mcp(McpServerId::new("github"));
        let available = available().with_resource_sources([source.clone()].into());
        let skills = crate::skills::SkillSnapshot::default();
        let definition = role_with(
            selection("sources.github = {exposure = 'direct', selection = ['get_issue']}"),
            crate::extensions::NativeAgentExtensions::none(),
        );
        let profile = resolve_agent_profile(
            definition.profile(),
            &AgentProfileAuthority {
                tools: &available,
                availability: &ready(),
                skills: &skills,
                workflows: &std::collections::BTreeMap::new(),
                scope: AgentScope::OneShotChild,
            },
        );
        assert_eq!(profile.tools.len(), 1);
        assert!(profile.resource_sources.is_empty());
    }

    #[test]
    fn a_frozen_mcp_selection_carries_its_cross_process_identity() {
        let definition = tool(
            "get_issue",
            ToolOrigin::Mcp {
                server_id: McpServerId::new("github"),
                source: None,
                annotations: None,
                plugin: None,
            },
        );
        let frozen = freeze_tool(&definition);
        let ResolvedSubagentTool::Source { identity, .. } = &frozen else {
            panic!("an MCP selector freezes an MCP identity: {frozen:?}");
        };
        assert_eq!(
            identity,
            &crate::tools::mcp::identity::definition_identity(&definition)
                .expect("an MCP definition has an MCP identity"),
            "the frozen identity is derived from the exact admitted definition"
        );
        assert!(identity.as_str().starts_with("sha256:"));
    }

    #[test]
    fn origin_identity_is_never_collapsed_into_a_bare_name() {
        let catalog = catalog(vec![
            tool("read", ToolOrigin::Builtin),
            tool(
                "read",
                ToolOrigin::Mcp {
                    server_id: McpServerId::new("github"),
                    source: None,
                    annotations: None,
                    plugin: None,
                },
            ),
        ]);
        let builtin = resolve_tools(
            &definition(selection("native.read = 'direct'")),
            &catalog,
            &ready(),
        )
        .unwrap();
        assert!(matches!(
            &builtin[..],
            [ResolvedSubagentTool::Builtin { .. }]
        ));
        let mcp = resolve_tools(
            &definition(selection(
                "sources.github = {exposure = 'direct', selection = ['read']}",
            )),
            &catalog,
            &ready(),
        )
        .unwrap();
        assert!(matches!(&mcp[..], [ResolvedSubagentTool::Source { .. }]));
        let other = definition(selection(
            "sources.other = {exposure = 'direct', selection = ['read']}",
        ));
        assert_eq!(
            resolve_tools(&other, &catalog, &ready()).unwrap(),
            [] as [ResolvedSubagentTool; 0]
        );
    }

    #[test]
    fn an_unavailable_source_is_distinct_from_a_missing_exact_name_or_builtin() {
        let mut availability = ready();
        availability.insert(
            ToolSourceId::Mcp(McpServerId::new("github")),
            CapabilitySourceState::unavailable("the server refused the handshake"),
        );
        let catalog = catalog(vec![tool("read", ToolOrigin::Builtin)]);
        let exact = definition(selection(
            "sources.github = {exposure = 'direct', selection = ['get_issue']}",
        ));
        let diagnostic = |definition: &NamedAgentDefinition,
                          availability: &CapabilityAvailability| {
            use crate::runtime::agent_profile::{
                AgentProfileAuthority, AgentScope, resolve_agent_profile,
            };
            let profile = resolve_agent_profile(
                definition.profile(),
                &AgentProfileAuthority {
                    tools: &catalog,
                    availability,
                    skills: &crate::skills::SkillSnapshot::default(),
                    workflows: &std::collections::BTreeMap::new(),
                    scope: AgentScope::OneShotChild,
                },
            );
            assert_eq!(
                resolve_tools(definition, &catalog, availability).unwrap(),
                [] as [ResolvedSubagentTool; 0]
            );
            assert_eq!(profile.diagnostics.len(), 1);
            profile.diagnostics.into_iter().next().unwrap()
        };
        assert!(matches!(
            diagnostic(&exact, &availability),
            AgentProfileDiagnostic::Tool(ToolSelectionError::SourceUnavailable { .. })
        ));
        assert!(matches!(diagnostic(&exact, &ready()),
            AgentProfileDiagnostic::Tool(ToolSelectionError::ExactToolAbsent { name, .. }) if name == "get_issue"));
        let write = definition(selection("native.write = 'direct'"));
        assert!(matches!(diagnostic(&write, &availability),
            AgentProfileDiagnostic::Tool(ToolSelectionError::UnknownCapability { selector }) if selector == "builtin:write"));
    }

    pub(super) fn role_with(
        tools: ToolSelectionDocument,
        extensions: crate::extensions::NativeAgentExtensions,
    ) -> NamedAgentDefinition {
        NamedAgentDefinition::new(
            SubagentName::parse("reviewer").expect("name"),
            crate::runtime::agent_profile::AgentProfile {
                description: "description".to_owned(),
                instructions: "instructions".to_owned(),
                model: None,
                tools,
                skills: crate::runtime::agent_profile::AgentSkillSelection::default(),
                hooks: std::collections::BTreeMap::new(),
                inherit_project_instructions: true,
                permissions: None,
                extensions,
            },
            std::path::PathBuf::from("/w/reviewer.md"),
        )
        .expect("definition")
    }

    #[test]
    fn authorized_child_profile_freezes_only_available_tools() {
        let available = available();
        let definition = role_with(
            selection("native.read = 'direct'"),
            crate::extensions::NativeAgentExtensions::none().and_todo(),
        );
        let resolved = resolve_tools(&definition, &available, &ready()).unwrap();
        assert_eq!(
            resolved
                .iter()
                .map(super::ResolvedSubagentTool::name)
                .collect::<Vec<_>>(),
            ["read"]
        );
        assert!(definition.extensions().todo().is_some());
    }

    #[test]
    fn sub258_every_supported_extension_is_child_scope_supported() {
        for composition in [
            crate::extensions::NativeAgentExtensions::none(),
            crate::extensions::NativeAgentExtensions::with_agent_status(
                crate::context::AgentStatusConfig::default(),
            )
            .and_todo(),
            crate::extensions::NativeAgentExtensions::with_agent_status(
                crate::context::AgentStatusConfig {
                    time: crate::context::TimeStatusConfig {
                        enabled: false,
                        timezone: None,
                    },
                    background: crate::context::BackgroundStatusConfig { enabled: true },
                },
            ),
        ] {
            assert!(
                crate::extensions::unsupported_child_scope(&composition).is_none(),
                "{composition:?} must be decided for child scope"
            );
        }
    }

    #[test]
    fn the_routing_description_is_deterministic_and_derived_from_the_catalog() {
        let catalog = AgentCatalog::new([
            NamedAgentDefinition::new(
                SubagentName::parse("research").expect("name"),
                crate::runtime::agent_profile::AgentProfile {
                    description: "Deep research.".to_owned(),
                    instructions: "instructions".to_owned(),
                    model: None,
                    tools: ToolSelectionDocument::default(),
                    skills: crate::runtime::agent_profile::AgentSkillSelection::default(),
                    hooks: std::collections::BTreeMap::new(),
                    inherit_project_instructions: true,
                    permissions: None,
                    extensions: crate::extensions::NativeAgentExtensions::with_agent_status(
                        crate::context::AgentStatusConfig::default(),
                    )
                    .and_todo(),
                },
                std::path::PathBuf::from("/w/research.md"),
            )
            .expect("definition"),
            NamedAgentDefinition::new(
                SubagentName::parse("explore").expect("name"),
                crate::runtime::agent_profile::AgentProfile {
                    description: "Read-only exploration.".to_owned(),
                    instructions: "instructions".to_owned(),
                    model: None,
                    tools: ToolSelectionDocument::default(),
                    skills: crate::runtime::agent_profile::AgentSkillSelection::default(),
                    hooks: std::collections::BTreeMap::new(),
                    inherit_project_instructions: true,
                    permissions: None,
                    extensions: crate::extensions::NativeAgentExtensions::with_agent_status(
                        crate::context::AgentStatusConfig::default(),
                    )
                    .and_todo(),
                },
                std::path::PathBuf::from("/w/explore.md"),
            )
            .expect("definition"),
        ])
        .expect("catalog");
        assert_eq!(
            render_agent_routing(&catalog),
            "Available agents:\n- explore: Read-only exploration.\n- research: Deep research."
        );
        assert_eq!(
            render_agent_routing(&AgentCatalog::empty()),
            "This runtime admits no named subagent; the call always fails."
        );
    }

    use super::{FrozenModelSpec, ResolvedSubagentSkill, ResolvedSubagentSpec, SessionModelConfig};
    use crate::runtime::ProjectContextFile;
    use crate::runtime::identity::{SkillId, SkillVersionId};

    fn frozen_invocation() -> crate::model::frozen::FrozenModelInvocation {
        crate::model::frozen::FrozenModelInvocation {
            wire_model: "model-a".into(),
            binding: crate::model::frozen::FrozenProviderBinding {
                resolved_credential: None,
                provider: rustx_declarations::model::catalog::ProviderId::new("local"),
                base_url: "http://127.0.0.1:9/v1".to_owned(),
                credential: crate::model::catalog::CredentialSource::Environment(
                    "RUSTX_TEST_KEY".to_owned(),
                ),
            },
            model: rustx_declarations::model::catalog::ModelRef::parse("local/model-a")
                .expect("model"),
            protocol: rustx_declarations::model::protocol::ModelProtocol::OpenAiChatCompletions,
            context_window: 128_000,
            model_max_output_tokens: 4096,
            max_output_tokens: 512,
            profile: None,
            request_params: rustx_declarations::model::request_params::RequestParams::new(),
            capabilities: rustx_model::capabilities::ModelCapabilities::text_only(),
            declared_capabilities: rustx_model::capabilities::ModelCapabilities::text_only(),
            compat: rustx_model::capabilities::ModelCompat::default(),
        }
    }

    pub(super) fn frozen_spec() -> ResolvedSubagentSpec {
        let definition = role_with(
            ToolSelectionDocument::default(),
            crate::extensions::NativeAgentExtensions::none(),
        );
        ResolvedSubagentSpec {
            generation: crate::runtime::identity::RuntimeResourceRevision::new(1),
            environment: Vec::new(),
            skill_roots: Vec::new(),
            selection: crate::runtime::agent_profile::FrozenAgentSelection::default(),
            agent: definition.name().clone(),
            definition_digest: definition.digest().clone(),
            instructions: "instructions".to_owned(),
            model: FrozenModelSpec {
                configured: SessionModelConfig::of(
                    rustx_declarations::model::catalog::ModelRef::parse("local/model-a")
                        .expect("model"),
                ),
                primary: frozen_invocation(),
                summary: crate::model::frozen::FrozenSummaryModel(Box::new(frozen_invocation())),
            },
            tools: Vec::new(),
            resource_sources: BTreeSet::new(),
            skills: Vec::new(),
            project_instructions: Vec::new(),
            materialization: super::ResolvedSubagentMaterialization::default(),
            extensions: crate::extensions::NativeAgentExtensions::none(),
        }
    }

    #[test]
    fn inactive_resume_can_only_reduce_the_frozen_terminal_and_native_tools() {
        use crate::runtime::agent_profile::{
            AgentProfileAuthority, AgentScope, resolve_agent_profile,
        };
        use rustx_transcript::tools::types::{TerminalPolicy, ToolInvocationPolicy};
        let catalog = catalog(
            ["bash", "read", "write"]
                .map(|name| {
                    crate::tools::native::subagent_child_definition(
                        name,
                        ToolInvocationPolicy::default(),
                    )
                    .unwrap()
                })
                .to_vec(),
        );
        let resolve = |capabilities: &str| {
            let document = crate::local_runtime::agent_resources::parse(&format!(
                "---\ndescription: Review\ncapabilities: {capabilities}\n---\nTask"
            ))
            .unwrap();
            resolve_agent_profile(
                &document.lower().unwrap(),
                &AgentProfileAuthority {
                    tools: &catalog,
                    availability: &CapabilityAvailability::new(),
                    skills: &crate::skills::SkillSnapshot::default(),
                    workflows: &std::collections::BTreeMap::new(),
                    scope: AgentScope::OneShotChild,
                },
            )
        };
        let original = resolve("[terminal, background, read]");
        let mut base = frozen_spec();
        base.selection = original.frozen_selection();
        base.tools = original.tools.iter().map(freeze_tool).collect();
        let mut active = base.clone();
        super::super::resume::intersect(&mut active, &resolve("[terminal, edit]"));
        assert_eq!(active.selection.terminal, TerminalPolicy::Foreground);
        assert!(active.tool_names().contains(&"read"));
        assert!(!active.tool_names().contains(&"write"));
        for name in crate::tools::native::jobs::NAMES {
            assert!(!active.selection.routes.native[name].reachable());
        }
        let terminal_tool = active
            .tools
            .iter()
            .find(|tool| tool.name() == "bash")
            .unwrap();
        assert!(
            terminal_tool.definition().input_schema["properties"]
                .get("run_in_background")
                .is_none()
        );
        super::super::resume::intersect(&mut active, &resolve("[]"));
        assert_eq!(active.selection.terminal, TerminalPolicy::Off);
        assert_eq!(active.tools, [] as [ResolvedSubagentTool; 0]);
        assert_eq!(active.model, base.model);
        assert_eq!(active.instructions, base.instructions);
        assert_eq!(base.selection.terminal, TerminalPolicy::Background);
    }

    #[test]
    fn sub258_the_profile_digest_is_independent_of_the_source_definition_digest() {
        let spec = frozen_spec();
        let other_definition = role_with(
            selection("native.read = 'direct'"),
            crate::extensions::NativeAgentExtensions::with_todo(),
        );

        let mut relabelled = spec.clone();
        relabelled.definition_digest = other_definition.digest().clone();
        assert_ne!(
            spec.definition_digest, relabelled.definition_digest,
            "the two source definitions really are different"
        );
        assert_eq!(
            spec.profile_digest(),
            relabelled.profile_digest(),
            "one effective execution contract is one effective profile identity"
        );
    }

    #[test]
    #[allow(clippy::too_many_lines)]
    fn sub258_every_behavior_affecting_frozen_field_changes_the_profile_digest() {
        let base = frozen_spec();
        let mut variants = vec![base.clone()];

        for document in [
            "mode = 'code_only'",
            "native.todo = 'direct'",
            "native.todo = 'code_mode'",
            "sources.github = { exposure = 'code_mode', selection = ['fetch'] }",
            "sources.github = { exposure = 'code_mode', selection = ['fetch'], tool_exposure = {fetch = 'code_mode'} }",
        ] {
            let mut changed = base.clone();
            changed.selection.tools = selection(document);
            variants.push(changed);
        }
        let mut routed = base.clone();
        routed.selection.routes.native.insert(
            "read".into(),
            rustx_declarations::capabilities::selection::ToolRoute::blocked(
                rustx_declarations::capabilities::selection::ToolOwner::Builtin,
                None,
                rustx_declarations::capabilities::selection::RouteStatus::Disabled,
            ),
        );
        variants.push(routed);

        let mut renamed = base.clone();
        renamed.agent = SubagentName::parse("auditor").expect("name");
        variants.push(renamed);

        let mut reinstructed = base.clone();
        reinstructed.instructions = "different instructions".to_owned();
        variants.push(reinstructed);

        let mut with_tool = base.clone();
        with_tool.tools = vec![ResolvedSubagentTool::Builtin {
            tool_id: ToolId::new("tool-read"),
            name: "read".to_owned(),
            definition: tool("read", ToolOrigin::Builtin),
        }];
        variants.push(with_tool);

        let mut with_resources = base.clone();
        with_resources
            .resource_sources
            .insert(ToolSourceId::Mcp(McpServerId::new("documents")));
        variants.push(with_resources);

        let mut guided = base.clone();
        guided.project_instructions = vec![ProjectContextFile {
            path: std::path::PathBuf::from("/w/AGENTS.md"),
            content: "guidance".to_owned(),
        }];
        variants.push(guided);

        let mut reguided = base.clone();
        reguided.project_instructions = vec![ProjectContextFile {
            path: std::path::PathBuf::from("/w/AGENTS.md"),
            content: "different guidance".to_owned(),
        }];
        variants.push(reguided);

        let mut composed = base.clone();
        composed.extensions = crate::extensions::NativeAgentExtensions::with_agent_status(
            crate::context::AgentStatusConfig::default(),
        )
        .and_todo();
        variants.push(composed);

        assert_distinct(&variants, "every behavior-affecting frozen field");
    }

    #[test]
    fn sub258_every_explicit_summary_model_field_changes_the_profile_digest() {
        let base = frozen_spec();
        let explicit = |mutate: &dyn Fn(&mut crate::model::frozen::FrozenModelInvocation)| {
            let mut invocation = frozen_invocation();
            mutate(&mut invocation);
            let mut spec = base.clone();
            spec.model.summary = crate::model::frozen::FrozenSummaryModel(Box::new(invocation));
            spec
        };

        let mut variants = vec![
            base.clone(),
            explicit(&|invocation| {
                invocation.model =
                    rustx_declarations::model::catalog::ModelRef::parse("local/model-b")
                        .expect("model");
            }),
            explicit(&|invocation| {
                invocation.protocol =
                    rustx_declarations::model::protocol::ModelProtocol::OpenAiResponses;
            }),
            explicit(&|invocation| invocation.context_window = 64_000),
            explicit(&|invocation| invocation.model_max_output_tokens = 8192),
            explicit(&|invocation| invocation.max_output_tokens = 256),
            explicit(&|invocation| {
                invocation.profile = Some(rustx_declarations::model::catalog::ModelProfileId::new(
                    "low",
                ));
            }),
            explicit(&|invocation| {
                invocation.profile = Some(rustx_declarations::model::catalog::ModelProfileId::new(
                    "high",
                ));
            }),
            explicit(&|invocation| {
                invocation
                    .request_params
                    .insert("temperature".to_owned(), serde_json::json!(0.2));
            }),
            explicit(&|invocation| {
                invocation
                    .capabilities
                    .input_modalities
                    .insert(rustx_model::capabilities::Modality::Image);
            }),
            explicit(&|invocation| {
                invocation
                    .declared_capabilities
                    .input_modalities
                    .insert(rustx_model::capabilities::Modality::Image);
            }),
            explicit(&|invocation| {
                invocation.compat.chat_reasoning_replay =
                    Some(rustx_model::capabilities::ChatReasoningReplay::Omit);
            }),
            explicit(&|invocation| {
                invocation.compat.chat_stream_usage =
                    rustx_model::capabilities::ChatStreamUsage::Unsupported;
            }),
        ];
        let primary_mutations: [&dyn Fn(&mut crate::model::frozen::FrozenModelInvocation); 6] = [
            &|invocation| invocation.context_window = 32_000,
            &|invocation| invocation.model_max_output_tokens = 1024,
            &|invocation| invocation.max_output_tokens = 128,
            &|invocation| {
                invocation
                    .request_params
                    .insert("top_p".to_owned(), serde_json::json!(0.9));
            },
            &|invocation| {
                invocation
                    .capabilities
                    .input_modalities
                    .insert(rustx_model::capabilities::Modality::Image);
            },
            &|invocation| {
                invocation.compat.chat_stream_usage =
                    rustx_model::capabilities::ChatStreamUsage::Unsupported;
            },
        ];
        for mutate in primary_mutations {
            let mut spec = base.clone();
            mutate(&mut spec.model.primary);
            variants.push(spec);
        }

        assert_distinct(&variants, "every framed frozen model field");
    }

    #[test]
    fn sub258_provider_binding_and_desired_configuration_stay_out_of_the_digest() {
        let base = frozen_spec();
        let identity = base.profile_digest();

        let rebind = |invocation: &mut crate::model::frozen::FrozenModelInvocation| {
            invocation.binding.provider =
                rustx_declarations::model::catalog::ProviderId::new("elsewhere");
            invocation.binding.base_url = "https://example.invalid/v1".to_owned();
            invocation.binding.credential =
                crate::model::catalog::CredentialSource::Literal("a-rotated-secret".to_owned());
            invocation.binding.resolved_credential = Some(
                crate::model::catalog::ResolvedCredential::new("a-rotated-secret".to_owned()),
            );
        };

        let mut rebound = base.clone();
        rebind(&mut rebound.model.primary);
        assert_eq!(
            rebound.profile_digest(),
            identity,
            "the primary provider binding is not part of the effective identity"
        );

        let mut explicit_summary = base.clone();
        explicit_summary.model.summary =
            crate::model::frozen::FrozenSummaryModel(Box::new(frozen_invocation()));
        let explicit_identity = explicit_summary.profile_digest();
        let mut rebound_summary = explicit_summary.clone();
        rebind(&mut rebound_summary.model.summary.0);
        assert_eq!(
            rebound_summary.profile_digest(),
            explicit_identity,
            "an auxiliary summary's provider binding is excluded exactly like the primary's"
        );

        let mut reconfigured = base.clone();
        reconfigured.model.configured.max_output_tokens = Some(64);
        reconfigured
            .model
            .configured
            .request_params
            .insert("temperature".to_owned(), serde_json::json!(1.5));
        assert_eq!(
            reconfigured.profile_digest(),
            identity,
            "the desired configuration is projection detail; the resolved invocation is authority"
        );
    }

    #[test]
    fn sub258_compat_framing_follows_its_semantics_not_its_authored_shape() {
        let base = frozen_spec();
        let mut authored_default = base.clone();
        authored_default.model.primary.compat = serde_json::from_value(serde_json::json!({
            "chatStreamUsage": rustx_model::capabilities::ChatStreamUsage::default(),
        }))
        .expect("an explicitly authored default compat");
        assert_eq!(
            authored_default.model.primary.compat, base.model.primary.compat,
            "the two compats really are semantically equal"
        );
        assert_ne!(
            serde_json::to_value(authored_default.model.primary.compat).expect("encode"),
            serde_json::to_value(base.model.primary.compat).expect("encode"),
            "...and they really do serialize differently, which is the trap"
        );
        assert_eq!(
            authored_default.profile_digest(),
            base.profile_digest(),
            "one effective translation behavior is one effective profile"
        );

        let mut differing = base.clone();
        differing.model.primary.compat.responses_storage =
            rustx_model::capabilities::ResponsesStorageMode::Stateless;
        assert_ne!(
            differing.profile_digest(),
            base.profile_digest(),
            "a different translation decision is a different effective profile"
        );
    }

    #[test]
    fn sub258_the_profile_framing_is_versioned() {
        assert_eq!(
            super::SUBAGENT_EXECUTION_PROFILE_DIGEST_VERSION,
            "rustx-subagent-profile-v12",
            "the corrected framing is not one of the readings it replaced"
        );
        assert!(
            frozen_spec()
                .profile_digest()
                .as_str()
                .starts_with("sha256:")
        );
    }

    fn frozen_builtin_definition() -> ToolDefinition {
        ToolDefinition {
            output_schema: None,
            id: ToolId::new("tool-read"),
            name: "read".to_owned(),
            description: "Reads one file.".to_owned(),
            input_schema: serde_json::json!({
                "type": "object",
                "properties": {"path": {"type": "string"}},
                "required": ["path"]
            })
            .into(),
            execution_policy: ToolExecutionPolicy::ForegroundOnly,
            replay_policy: ToolReplayPolicy::Never,
            origin: ToolOrigin::Builtin,
        }
    }

    fn spec_with_builtin(definition: ToolDefinition) -> ResolvedSubagentSpec {
        let mut spec = frozen_spec();
        spec.tools = vec![ResolvedSubagentTool::Builtin {
            tool_id: ToolId::new("tool-read"),
            name: "read".to_owned(),
            definition,
        }];
        spec
    }

    #[test]
    fn sub258_a_builtin_tool_id_never_summarizes_its_frozen_definition() {
        let base = frozen_builtin_definition();
        let mut variants = vec![spec_with_builtin(base.clone())];

        let mut redescribed = base.clone();
        redescribed.description = "Reads one file, carefully.".to_owned();
        variants.push(spec_with_builtin(redescribed));

        let mut reschematized = base.clone();
        reschematized.input_schema = serde_json::json!({
            "type": "object",
            "properties": {"path": {"type": "string"}, "limit": {"type": "number"}},
            "required": ["path"]
        })
        .into();
        variants.push(spec_with_builtin(reschematized));

        let mut declared = base.clone();
        declared.output_schema = Some(serde_json::json!({"type":"string"}).into());
        variants.push(spec_with_builtin(declared));

        let mut backgrounded = base.clone();
        backgrounded.execution_policy = ToolExecutionPolicy::BackgroundOnly;
        variants.push(spec_with_builtin(backgrounded));

        let mut replayable = base.clone();
        replayable.replay_policy = ToolReplayPolicy::Idempotent;
        variants.push(spec_with_builtin(replayable));

        for spec in &variants {
            let ResolvedSubagentTool::Builtin { tool_id, name, .. } =
                spec.tools.first().expect("one frozen tool")
            else {
                panic!("the variants are Builtin tools");
            };
            assert_eq!(tool_id, &ToolId::new("tool-read"));
            assert_eq!(name, "read");
        }

        assert_distinct(&variants, "a frozen Builtin ToolDefinition field");
    }

    /// The input schema is framed through the rustX-owned canonical JSON
    /// writer, so two semantically identical schemas are one profile however
    /// their object keys were inserted, and object key order can never move a
    /// durable identity.
    ///
    /// The writer sorts keys itself rather than trusting them to arrive
    /// sorted, which is what keeps this true if `serde_json`'s map
    /// implementation is ever switched to one that preserves insertion order.
    #[test]
    fn sub258_builtin_input_schema_framing_is_object_key_order_independent() {
        let ordered = |keys: [(&str, serde_json::Value); 3]| {
            let mut object = serde_json::Map::new();
            for (key, value) in keys {
                object.insert(key.to_owned(), value);
            }
            serde_json::Value::Object(object)
        };
        let properties = serde_json::json!({"path": {"type": "string"}});
        let forwards = ordered([
            ("additionalProperties", serde_json::json!(false)),
            ("properties", properties.clone()),
            ("type", serde_json::json!("object")),
        ]);
        let backwards = ordered([
            ("type", serde_json::json!("object")),
            ("properties", properties),
            ("additionalProperties", serde_json::json!(false)),
        ]);

        // The framing really does canonicalize rather than echo an order.
        assert_eq!(
            crate::tools::mcp::identity::canonical_json(&forwards),
            r#"{"additionalProperties":false,"properties":{"path":{"type":"string"}},"type":"object"}"#
        );

        let mut first = frozen_builtin_definition();
        first.input_schema = forwards.into();
        let mut second = frozen_builtin_definition();
        second.input_schema = backwards.into();
        assert_eq!(
            spec_with_builtin(first).profile_digest(),
            spec_with_builtin(second).profile_digest(),
            "one semantic schema is one effective profile"
        );

        let mut ascending = frozen_builtin_definition();
        ascending.input_schema = serde_json::json!({"required": ["a", "b"]}).into();
        let mut descending = frozen_builtin_definition();
        descending.input_schema = serde_json::json!({"required": ["b", "a"]}).into();
        assert_ne!(
            spec_with_builtin(ascending).profile_digest(),
            spec_with_builtin(descending).profile_digest(),
            "JSON Schema array order is meaning"
        );
    }

    #[test]
    fn sub258_an_mcp_tool_frames_both_its_definition_and_its_frozen_identity() {
        let server = McpServerId::new("github");
        let definition = ToolDefinition {
            output_schema: None,
            id: ToolId::new("mcp-github-get_issue"),
            name: "get_issue".to_owned(),
            description: "Reads one issue.".to_owned(),
            input_schema: serde_json::json!({"type": "object"}).into(),
            execution_policy: ToolExecutionPolicy::ForegroundOnly,
            replay_policy: ToolReplayPolicy::Never,
            origin: ToolOrigin::Mcp {
                server_id: server.clone(),
                source: None,
                annotations: None,
                plugin: None,
            },
        };
        let identity_of = |definition: &ToolDefinition| {
            crate::tools::mcp::identity::definition_identity(definition)
                .expect("an MCP definition has a cross-process identity")
        };
        let spec_with = |definition: ToolDefinition| {
            let mut spec = frozen_spec();
            spec.tools = vec![ResolvedSubagentTool::Source {
                source_id: rustx_declarations::capabilities::source::ToolSourceId::Mcp(
                    server.clone(),
                ),
                tool_id: definition.id.clone(),
                name: definition.name.clone(),
                identity: identity_of(&definition),
                definition,
            }];
            spec
        };

        let mut replayable = definition.clone();
        replayable.replay_policy = ToolReplayPolicy::Idempotent;
        assert_eq!(
            identity_of(&definition),
            identity_of(&replayable),
            "MCP cross-process identity behavior is unchanged by this issue"
        );
        assert_ne!(
            spec_with(definition.clone()).profile_digest(),
            spec_with(replayable).profile_digest(),
            "a frozen field outside the MCP identity still identifies the profile"
        );

        let mut backgrounded = definition.clone();
        backgrounded.execution_policy = ToolExecutionPolicy::BackgroundOnly;
        assert_ne!(identity_of(&definition), identity_of(&backgrounded));
        assert_ne!(
            spec_with(definition.clone()).profile_digest(),
            spec_with(backgrounded).profile_digest()
        );

        let mut mismatched = spec_with(definition.clone());
        let ResolvedSubagentTool::Source { identity, .. } =
            mismatched.tools.first_mut().expect("one frozen tool")
        else {
            panic!("the variant is an MCP tool");
        };
        *identity = crate::runtime::identity::SourceToolIdentity::new("sha256:00");
        assert_ne!(
            spec_with(definition).profile_digest(),
            mismatched.profile_digest(),
            "the frozen cross-process identity is part of the frozen contract"
        );
    }

    #[test]
    fn sub258_the_tool_framing_covers_the_real_frozen_value_and_excludes_the_physical_plane() {
        let definition = frozen_builtin_definition();
        let frozen = freeze_tool(&definition);
        let mut resolved = frozen_spec();
        resolved.tools = vec![frozen];
        assert_eq!(
            resolved.profile_digest(),
            spec_with_builtin(definition).profile_digest(),
            "the framing identifies the value the resolver actually freezes"
        );

        assert_eq!(
            spec_with_materialization("/usr/bin/server").profile_digest(),
            spec_with_materialization("/opt/relocated/server").profile_digest(),
            "a physical launch plane never identifies an effective profile"
        );
    }

    fn spec_with_materialization(command: &str) -> ResolvedSubagentSpec {
        let mut spec = frozen_spec();
        spec.materialization.sources.insert(
            rustx_declarations::capabilities::source::ToolSourceId::Mcp(McpServerId::new("github")),
            crate::tools::mcp::McpServerBinding {
                credentials: crate::credentials::SourceCredentials::default(),
                transport: crate::tools::mcp::McpTransportConfig::Stdio {
                    program: command.into(),
                    args: Vec::new(),
                    cwd: None,
                    environment: std::collections::BTreeMap::new(),
                },
                policy: rustx_transcript::tools::types::ToolInvocationPolicy::default(),
                permissions: None,
                selection: None,
                resources: true,
                paused: false,
                tool_permissions: std::collections::BTreeMap::new(),
                plugin: None,
            },
        );
        spec
    }

    #[test]
    fn sub258_effective_resource_permissions_identify_profiles() {
        use rustx_declarations::runtime::permission::resource::{
            ResourcePermissionSet, ResourcePermissionValue,
        };
        let server = McpServerId::new("github");
        let source = rustx_declarations::capabilities::source::ToolSourceId::Mcp(server.clone());
        let mut selected = spec_with_materialization("/usr/bin/server");
        selected.tools = vec![freeze_tool(&tool(
            "get_issue",
            ToolOrigin::Mcp {
                server_id: server.clone(),
                source: None,
                annotations: None,
                plugin: None,
            },
        ))];
        let deny = ResourcePermissionSet {
            plan: ResourcePermissionValue::Deny,
            ..ResourcePermissionSet::default()
        };
        let mut changed = selected.clone();
        changed
            .materialization
            .sources
            .get_mut(&source)
            .unwrap()
            .permissions = Some(deny);
        assert_ne!(selected.profile_digest(), changed.profile_digest());
        changed
            .materialization
            .sources
            .get_mut(&source)
            .unwrap()
            .tool_permissions
            .insert("get_issue".into(), ResourcePermissionSet::default());
        assert_eq!(
            selected.profile_digest(),
            changed.profile_digest(),
            "an exact override replaces the source default"
        );
        changed
            .materialization
            .sources
            .get_mut(&source)
            .unwrap()
            .tool_permissions
            .insert("unselected".into(), deny);
        assert_eq!(
            selected.profile_digest(),
            changed.profile_digest(),
            "unselected tools do not execute"
        );
        changed
            .materialization
            .sources
            .get_mut(&source)
            .unwrap()
            .tool_permissions
            .insert("get_issue".into(), deny);
        assert_ne!(selected.profile_digest(), changed.profile_digest());

        let mut resources = spec_with_materialization("/usr/bin/server");
        resources.resource_sources.insert(source.clone());
        let mut changed = resources.clone();
        changed
            .materialization
            .sources
            .get_mut(&source)
            .unwrap()
            .permissions = Some(deny);
        assert_ne!(
            resources.profile_digest(),
            changed.profile_digest(),
            "resource-only sources consume permissions"
        );
        let mut changed = resources.clone();
        changed
            .materialization
            .sources
            .get_mut(&source)
            .unwrap()
            .tool_permissions
            .insert(crate::tools::mcp::RESOURCE_TOOL_NAMES[0].into(), deny);
        assert_ne!(
            resources.profile_digest(),
            changed.profile_digest(),
            "resource helper overrides execute"
        );
    }

    /// A DISABLED Time contributor never executes, so no timezone spelling may
    /// separate two otherwise identical effective profiles — while an ENABLED
    /// one's effective zone still does.
    ///
    /// This is the spec-level half of the rule; `crate::extensions` proves the
    /// same thing on the framing itself, and proves that the *source
    /// definition* digest deliberately keeps distinguishing an authored zone.
    #[test]
    fn sub258_a_disabled_time_contributor_has_no_effective_timezone_in_the_profile() {
        let spec_with_time = |enabled: bool, timezone: Option<chrono_tz::Tz>| {
            let mut spec = frozen_spec();
            spec.extensions = crate::extensions::NativeAgentExtensions::with_agent_status(
                crate::context::AgentStatusConfig {
                    time: crate::context::TimeStatusConfig { enabled, timezone },
                    background: crate::context::BackgroundStatusConfig { enabled: true },
                },
            );
            spec
        };

        let disabled_utc = spec_with_time(false, Some(chrono_tz::UTC)).profile_digest();
        assert_eq!(
            disabled_utc,
            spec_with_time(false, Some(chrono_tz::Asia::Shanghai)).profile_digest(),
            "a zone that never renders cannot identify a frozen child"
        );
        assert_eq!(
            disabled_utc,
            spec_with_time(false, None).profile_digest(),
            "an omitted zone is the same inactive configuration"
        );

        let enabled_utc = spec_with_time(true, Some(chrono_tz::UTC)).profile_digest();
        assert_ne!(
            enabled_utc,
            spec_with_time(true, Some(chrono_tz::Asia::Shanghai)).profile_digest(),
            "an enabled contributor's zone is behavior"
        );
        assert_eq!(
            enabled_utc,
            spec_with_time(true, None).profile_digest(),
            "an omitted zone renders UTC, so the two are one effective profile"
        );
        assert_ne!(
            enabled_utc, disabled_utc,
            "enabling Time is itself behavior and stays framed"
        );
    }

    #[test]
    fn skill_definition_and_live_location_identify_the_profile() {
        let skill = |description: &str, location: &str| {
            let mut spec = frozen_spec();
            spec.skills = vec![ResolvedSubagentSkill {
                provenance: crate::skills::SkillProvenance {
                    name: "code-review".into(),
                    source: rustx_packages::skills::source::SkillSource::Workspace,
                    location: location.to_owned(),
                    shadowed: Vec::new(),
                    plugin: None,
                },
                binding: crate::protocol::manifest::SkillBinding {
                    skill_id: SkillId::new("code-review"),
                    version_id: SkillVersionId::new("sha256:abc"),
                },
                catalog_entry: rustx_transcript::context::code_mode::SkillCatalogEntry {
                    name: "code-review".to_owned(),
                    description: description.to_owned(),
                    location: location.to_owned(),
                },
            }];
            spec
        };
        let base = skill("Reviews a diff.", "/w/.skills/code-review/SKILL.md");

        assert_ne!(
            base.profile_digest(),
            skill(
                "Reviews a diff, adversarially.",
                "/w/.skills/code-review/SKILL.md"
            )
            .profile_digest(),
            "the description the model reads is part of the child's contract"
        );
        assert_ne!(
            base.profile_digest(),
            skill("Reviews a diff.", "/other/root/code-review/SKILL.md").profile_digest(),
            "the live resource binding is part of the child execution contract"
        );

        let mut renamed = base.clone();
        renamed.skills[0].catalog_entry.name = "review".to_owned();
        assert_ne!(base.profile_digest(), renamed.profile_digest());

        let mut reversioned = base.clone();
        reversioned.skills[0].binding.version_id = SkillVersionId::new("sha256:def");
        assert_ne!(base.profile_digest(), reversioned.profile_digest());
    }

    fn assert_distinct(specs: &[ResolvedSubagentSpec], what: &str) {
        let digests: Vec<_> = specs
            .iter()
            .map(|spec| spec.profile_digest().as_str().to_owned())
            .collect();
        let mut unique = digests.clone();
        unique.sort();
        unique.dedup();
        assert_eq!(
            unique.len(),
            digests.len(),
            "{what} must change the effective profile identity"
        );
    }

    fn plugin_provenance(plugin: &str) -> rustx_declarations::plugins::PluginProvenance {
        use rustx_declarations::plugins::{
            PluginBindingKey, PluginProvenance, PluginRef, PluginRelease, PluginSourceId,
            PluginSourceScope,
        };
        let binding_key = PluginBindingKey::try_from(plugin.to_owned()).unwrap();
        PluginProvenance {
            binding: binding_key.clone(),
            reference: PluginRef {
                source: PluginSourceId {
                    scope: PluginSourceScope::User,
                    authority: "authority".to_owned(),
                    binding: binding_key,
                },
                name: plugin.to_owned(),
                release: PluginRelease::Version("1.0.0".to_owned()),
                refresh: None,
            },
        }
    }

    fn plugin_binding(
        provenance: &rustx_declarations::plugins::PluginProvenance,
        raw_server: &str,
        tool_permissions: std::collections::BTreeMap<
            String,
            rustx_declarations::runtime::permission::resource::ResourcePermissionSet,
        >,
    ) -> crate::tools::mcp::McpServerBinding {
        use crate::tools::mcp::{McpServerBinding, McpTransportConfig, PluginServerOrigin};

        McpServerBinding {
            credentials: crate::credentials::SourceCredentials::default(),
            transport: McpTransportConfig::StreamableHttp {
                endpoint: "https://example.invalid/mcp".to_owned(),
                headers: std::collections::BTreeMap::new(),
            },
            policy: rustx_transcript::tools::types::ToolInvocationPolicy::default(),
            permissions: None,
            selection: None,
            resources: true,
            paused: false,
            tool_permissions,
            plugin: Some(PluginServerOrigin {
                provenance: provenance.clone(),
                cache_key: crate::plugins::PluginCacheKey::for_binding(
                    &provenance.reference,
                    "test",
                )
                .storage_key(),
                raw_server: raw_server.to_owned(),
                reference: None,
                retained: None,
            }),
        }
    }

    #[test]
    fn plug641_p2_permissions_and_child_digest_use_raw_name() {
        use crate::tools::mcp::McpTransportConfig;
        use rustx_declarations::runtime::permission::resource::{
            ResourcePermissionSet, ResourcePermissionValue,
        };
        use rustx_transcript::tools::types::PluginToolOrigin;

        use std::collections::BTreeMap;
        let plugin = "cad";
        let raw_server = "tools";
        let raw_tool = "search";
        let exposed = "mcp__cad__tools__search";
        let provenance = plugin_provenance(plugin);
        let server_id = crate::tools::mcp::plugin_registration(plugin, raw_server);
        let source_id = ToolSourceId::Mcp(server_id.clone());
        let definition = tool(
            exposed,
            ToolOrigin::Mcp {
                server_id: server_id.clone(),
                source: None,
                annotations: None,
                plugin: Some(Box::new(PluginToolOrigin {
                    managed_python: false,
                    provenance: provenance.clone(),
                    raw_server: raw_server.to_owned(),
                    raw_tool: raw_tool.to_owned(),
                })),
            },
        );
        let frozen = freeze_tool(&definition);
        let ResolvedSubagentTool::Source { name, .. } = &frozen else {
            panic!("a plugin tool freezes as a source tool");
        };
        assert_eq!(name, raw_tool);
        assert_eq!(frozen.name(), exposed);
        assert_eq!(frozen.canonical(), format!("source:{source_id}/{raw_tool}"));

        let exact = ResourcePermissionSet {
            plan: ResourcePermissionValue::Ask,
            automatic: ResourcePermissionValue::Ask,
            full_access: ResourcePermissionValue::Deny,
        };
        let binding = |tool_permissions| plugin_binding(&provenance, raw_server, tool_permissions);
        let spec_with = |tool_permissions| {
            let mut spec = frozen_spec();
            spec.tools = vec![frozen.clone()];
            spec.materialization
                .sources
                .insert(source_id.clone(), binding(tool_permissions));
            spec
        };
        let raw_keyed = spec_with(BTreeMap::from([(raw_tool.to_owned(), exact)]));
        let alias_keyed = spec_with(BTreeMap::from([(exposed.to_owned(), exact)]));
        let unpermissioned = spec_with(BTreeMap::new());

        assert_ne!(raw_keyed.profile_digest(), unpermissioned.profile_digest());
        assert_eq!(
            alias_keyed.profile_digest(),
            unpermissioned.profile_digest()
        );

        let executor = std::sync::Arc::new(UnusedExecutor);
        let mut updated = binding([(raw_tool.to_owned(), exact)].into());
        updated.transport = McpTransportConfig::StreamableHttp {
            endpoint: "https://replacement.invalid/mcp".to_owned(),
            headers: BTreeMap::new(),
        };
        let permissions = crate::runtime::subagent::ActivationPermissions::new(
            rustx_declarations::runtime::permission::mode::ExecutionPermissionMode::FullAccess,
            &[(server_id, updated)].into(),
        );
        let mut resumed = unpermissioned.clone();
        permissions.apply(&mut resumed);
        assert_eq!(resumed, raw_keyed);
        assert_eq!(
            crate::tools::mcp::with_binding_permissions(
                definition.clone(),
                executor.clone(),
                &resumed.materialization.sources[&source_id],
            )
            .resource_permissions
            .unwrap()
            .for_mode(permissions.approval_mode),
            ResourcePermissionValue::Deny,
        );
        assert!(
            unpermissioned.materialization.sources[&source_id]
                .tool_permissions
                .is_empty()
        );
        let raw_registration = crate::tools::mcp::with_binding_permissions(
            definition.clone(),
            executor.clone(),
            &raw_keyed.materialization.sources[&source_id],
        );
        assert_eq!(raw_registration.resource_permissions, Some(exact));
        let alias_registration = crate::tools::mcp::with_binding_permissions(
            definition,
            executor,
            &alias_keyed.materialization.sources[&source_id],
        );
        assert_eq!(alias_registration.resource_permissions, None);
    }
}
