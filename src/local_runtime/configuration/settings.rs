//! Typed semantic-unit authoring. Native writers canonicalize rustX-owned documents.
//! Typed CAS persistence transfers application responsibility to the native coordinator.
use super::super::authoring::{
    AgentProfileLayer, McpAuthoring, ModelLayer, RuntimeLayer, SubagentsLayer, TimeoutLayer,
    ToolDeadlineLayer,
};
use super::super::settings::{AdmittedSource, SourceDirectory, SourceReread};
use super::{LaunchFailure, UserConfigManager};
use crate::capabilities::{ToolSourceId, selection::SourceToolSelection};
use crate::model::authoring::{Model, Provider};
use crate::model::catalog::{CredentialSource, CredentialSourceView};
use crate::runtime::agent_profile::AgentSkillSelection;
use crate::runtime::identity::McpServerId;
use crate::runtime::resources::SourceScope;
use serde::{Deserialize, Serialize};
use std::{
    collections::BTreeMap,
    path::{Path, PathBuf},
};

mod transfer;
pub use transfer::{ResourceTransfer, TransferOperation, TransferRejection};

/// Native source authority. A Session is never an authoring target.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum SourceTarget {
    User,
    Workspace { directory: PathBuf },
}

impl SourceTarget {
    #[must_use]
    pub const fn scope(&self) -> SourceScope {
        match self {
            Self::User => SourceScope::User,
            Self::Workspace { .. } => SourceScope::Workspace,
        }
    }

    /// Revalidate the target on every operation; do not follow a replaced
    /// directory to a different source owner. A source transaction then holds
    /// the physical directory it admits (see `publish_locked`).
    /// # Errors
    /// Rejects relative, removed, redirected, or noncanonical Workspace paths.
    pub fn validate(&self) -> Result<(), SettingsError> {
        if let Self::Workspace { directory } = self
            && (!rustx_execution_protocol::is_normalized_absolute_path(directory)
                || super::capture::canonical_directory(directory)
                    .map_err(|_| SettingsError::Invalid)?
                    != *directory)
        {
            return Err(SettingsError::Invalid);
        }
        Ok(())
    }

    #[must_use]
    pub fn workspace(&self) -> Option<&Path> {
        match self {
            Self::User => None,
            Self::Workspace { directory } => Some(directory),
        }
    }

    #[must_use]
    pub fn application_scope(&self) -> String {
        match self {
            Self::User => "source:user".into(),
            Self::Workspace { directory } => format!("source:workspace:{}", directory.display()),
        }
    }
}
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, schemars::JsonSchema)]
pub struct ProviderView {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schemars(length(min = 1, max = 100))]
    pub display_name: Option<String>,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub hidden: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub icon: Option<String>,
    pub protocol: crate::model::ModelProtocol,
    pub base_url: String,
    pub credential: CredentialSourceView,
}
impl From<Provider> for ProviderView {
    fn from(provider: Provider) -> Self {
        Self {
            display_name: provider.display_name,
            icon: provider.icon,
            hidden: provider.hidden,
            protocol: provider.protocol,
            base_url: provider.base_url,
            credential: provider.api_key.view(),
        }
    }
}

/// The one redacted projection of an authored or resolved configuration
/// document that ever leaves native authority.
///
/// Both secret-bearing members are replaced by identity-only facts: a Provider
/// becomes its [`ProviderView`], and the environment map becomes the list of
/// identities the document authors. Nothing outside this module may construct
/// the projection from the authoring type except through [`redact`], so an
/// added secret-bearing member has exactly one place to be redacted.
pub type SourceDocumentView =
    RuntimeLayer<ProviderView, crate::local_runtime::authoring::EnvironmentIdentities>;
/// Project one authored document into its redacted wire view.
pub fn redact<P: Into<ProviderView>>(
    document: RuntimeLayer<P, crate::local_runtime::authoring::AuthoredEnvironment>,
) -> SourceDocumentView {
    document.project(Into::into, |environment| environment.into_keys().collect())
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum CredentialEdit {
    Retain,
    Environment { variable: String },
    Literal { value: String },
}
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ProviderWrite {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schemars(length(min = 1, max = 100))]
    pub display_name: Option<String>,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub hidden: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub icon: Option<String>,
    pub protocol: crate::model::ModelProtocol,
    pub base_url: String,
    pub credential: CredentialEdit,
}
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, schemars::JsonSchema)]
pub struct SourceView<T> {
    pub path: PathBuf,
    pub revision: String,
    pub authored: Option<T>,
    pub diagnostic: Option<String>,
}
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, schemars::JsonSchema)]
pub struct AgentSourceView {
    pub scope: SourceScope,
    pub name: crate::runtime::subagent::SubagentName,
    pub source: SourceView<super::super::config::NamedAgentProfileDocument>,
}
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, schemars::JsonSchema)]
pub struct McpView {
    pub definition: McpAuthoring,
    pub retained_env: Vec<String>,
    pub retained_headers: Vec<String>,
}
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct McpWrite {
    pub definition: McpAuthoring,
    #[serde(default)]
    pub retained_env: Vec<String>,
    #[serde(default)]
    pub retained_headers: Vec<String>,
}
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, schemars::JsonSchema)]
pub struct SourceSettings {
    pub target: SourceTarget,
    pub process_policy_impacts: BTreeMap<String, ProcessPolicyImpact>,
    pub process_bindings: Option<super::super::app_server_policy::AppServerPolicy>,
    pub application: Option<super::application::ConfigurationApplication>,
    /// Native current-file approval resolution. None when prospective configuration is invalid.
    pub prospective_approval_mode: Option<crate::runtime::ApprovalMode>,
    /// Current-file analysis, separate from the published runtime. Never prepares sources.
    pub prospective_resources: Option<crate::runtime::capability_inspection::CapabilityInspection>,
    pub prospective_diagnostic: Option<String>,
    /// Exact CAS token for a currently absent resource identity.
    pub absent_resource_revision: String,
    pub resource_revisions: BTreeMap<PathBuf, String>,
    /// Read-only native source resolution; never a Session adopted binding.
    pub resolved: Option<SourceDocumentView>,
    /// The catalog a Session created in this Workspace binds, exactly as its
    /// `session/models` then serves it. Absent for the User target. Clients
    /// select pre-Session models only from here, never from `resolved`.
    pub session_models: Option<SessionModelsView>,
    pub provenance: BTreeMap<String, super::Origin>,
    pub user: SourceView<SourceDocumentView>,
    pub workspace: Option<SourceView<SourceDocumentView>>,
    /// The latest automatic repair observation of the User source in this
    /// process. Absent when the finite ledger retains none — never needed,
    /// withdrawn, or forgotten — which never proves the source valid; the
    /// views' diagnostics report that.
    pub user_repair: Option<super::repair::ConfigRepairReceipt>,
    /// The latest automatic repair observation of the target Workspace source.
    pub workspace_repair: Option<super::repair::ConfigRepairReceipt>,
    /// The native repair-ledger sequence `user_repair` and `workspace_repair`
    /// are current at, read with them under one lock. It orders this read
    /// against the `sequence` of each `configuration/sourceRepairChanged`
    /// for the same source: the higher one is the newer observation.
    pub repair_sequence: u64,
    pub user_resource_root: PathBuf,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub global_guidance: Option<SourceView<String>>,
    pub workspace_resource_root: Option<PathBuf>,
    pub runtime_root: PathBuf,
    pub user_mcp: SourceView<BTreeMap<crate::runtime::identity::McpServerId, McpView>>,
    pub workspace_mcp: Option<SourceView<BTreeMap<crate::runtime::identity::McpServerId, McpView>>>,
    pub agents: Vec<AgentSourceView>,
}

/// Whether native can bind a Session in a Workspace, and its model catalog.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum SessionModelsView {
    /// The validated credential-free catalog of the Session creation binding.
    Available {
        catalog: crate::model::catalog::ModelCatalogView,
        default_model: Box<crate::model::session::SessionModelConfig>,
    },
    /// Session creation would fail here; no catalog exists to select from.
    Unavailable { diagnostic: String },
}

/// Redacted, immutable facts read at the runtime configuration publication lock.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, schemars::JsonSchema)]
pub struct EffectiveConfiguration {
    pub process_bindings: Option<super::super::app_server_policy::AppServerPolicy>,
    pub application: Option<super::application::ConfigurationApplication>,
    pub adopted_binding: u64,
    /// The source manifest the adopted context generation was resolved from.
    /// Independently published units — execution policy, shared capacity and
    /// the Model Catalog — may be newer; `document` and `provenance` carry
    /// their values, and `application` says which revision each applied.
    pub source_revisions: BTreeMap<PathBuf, String>,
    pub generation: crate::runtime::identity::RuntimeResourceRevision,
    pub document: SourceDocumentView,
    pub root_agent: super::super::config::AgentProfileDocument,
    pub model_timeout: super::super::config::ModelTimeoutPolicyDocument,
    pub tool_deadline: super::super::config::ToolDeadlinePolicyDocument,
    pub child_capacity: super::super::config::SubagentsDocument,
    pub approval_mode: crate::runtime::ApprovalMode,
    pub provenance: BTreeMap<String, super::Origin>,
    pub resources: crate::runtime::capability_inspection::CapabilityInspection,
    pub available_tools: Vec<crate::tools::types::ToolDefinition>,
    pub session_model: Option<crate::model::session::SessionModelConfig>,
    pub effective_model: crate::model::session::SessionModelView,
    pub admitted_attempt: Option<crate::runtime::configuration_commit::AdmittedConfiguration>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(tag = "unit", rename_all = "snake_case", deny_unknown_fields)]
#[allow(clippy::large_enum_variant)] // A bounded authored model owns its policies together at this mutation boundary.
pub enum ConfigMutation {
    Provider {
        id: String,
        authored: Option<ProviderWrite>,
    },
    RestoreProvider {
        id: String,
    },
    Model {
        id: String,
        authored: Option<Model>,
    },
    RootModel {
        authored: Option<ModelLayer>,
    },
    NativeTools {
        authored: Option<Vec<String>>,
    },
    SourceTools {
        id: crate::capabilities::ToolSourceId,
        authored: Option<crate::capabilities::selection::SourceToolSelection>,
    },
    PluginPackage {
        binding: crate::plugins::PluginBindingKey,
        authored: Option<super::super::plugin_resources::PluginPackageLayer>,
    },
    PluginSkillSelected {
        name: String,
        selected: bool,
    },
    PluginToolSelection {
        id: McpServerId,
        edit: PluginToolSelectionEdit,
    },
    PluginMcpPolicy {
        binding: crate::plugins::PluginBindingKey,
        raw_server: String,
        raw_tool: Option<String>,
        permissions: Option<crate::runtime::permission::ResourcePermissionSet>,
    },
    Skills {
        authored: Option<crate::runtime::agent_profile::AgentSkillSelection>,
    },
    Todo {
        authored: Option<crate::extensions::TodoExtensionDocument>,
    },
    Goal {
        authored: Option<crate::extensions::GoalExtensionDocument>,
    },
    AgentStatus {
        authored: Option<crate::extensions::AgentStatusExtensionDocument>,
    },
    Agents {
        authored: Option<Vec<crate::runtime::subagent::SubagentName>>,
    },
    /// Enable or disable one Workflow for this scope's Sessions: its
    /// membership in `agent.workflows`, every other identity untouched.
    WorkflowEnabled {
        id: crate::runtime::workflow::WorkflowId,
        enabled: bool,
    },
    AgentIdentity {
        authored: Option<crate::runtime::identity::AgentId>,
    },
    Description {
        authored: Option<String>,
    },
    ProjectGuidance {
        authored: Option<super::super::config::AgentProjectInstructionsDocument>,
    },
    ModelTimeout {
        authored: Option<TimeoutLayer>,
    },
    ToolDeadline {
        authored: Option<ToolDeadlineLayer>,
    },
    Capacity {
        authored: Option<SubagentsLayer>,
    },
    Approval {
        authored: Option<crate::runtime::ApprovalMode>,
    },
    Environment {
        name: String,
        authored: Option<String>,
    },
    AppServer {
        authored: Option<super::super::app_server_policy::AppServerPolicy>,
    },
}
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum PluginToolSelectionEdit {
    Tool { raw_tool: String, selected: bool },
    All,
    None,
    Inherit,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
#[allow(clippy::large_enum_variant)] // Finite wire command; parsed and consumed once per CAS operation.
#[schemars(rename = "SourceMutation")]
pub enum SourceMutation<D = Box<crate::workflow_file::WorkflowFileDocument>> {
    /// Replace the User's global AGENTS.md without changing rustx.toml.
    GlobalGuidance {
        document: String,
    },
    /// Explicit repair of a configuration document violating its source contract. Never used
    /// for ordinary semantic-unit editing and never accepts an invalid source.
    RepairConfig {
        document: String,
    },
    Mcp {
        id: crate::runtime::identity::McpServerId,
        authored: Option<McpWrite>,
    },
    Config {
        mutation: ConfigMutation,
    },
    Agent {
        name: crate::runtime::subagent::SubagentName,
        authored: Option<super::super::config::NamedAgentProfileDocument>,
    },
    /// Edit the named Skill's presentation sidecar in its owning source.
    SkillDisplay {
        name: String,
        authored: super::super::skill_management::SkillDisplayWrite,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        upload: Option<super::super::skill_management::SkillIconUpload>,
    },
    SkillDelete {
        name: String,
    },
    /// Copy or move a resource between User and the addressed Workspace.
    /// The expected revision belongs to the source resource document.
    ResourceTransfer {
        from: SourceScope,
        operation: TransferOperation,
        resource: ResourceTransfer,
    },
    PluginDirectory {
        operation: super::super::plugin_management::PluginDirectoryOperation,
    },
    /// One whole-file edit of exactly `<scope>/.agents/workflows/<id>.yaml`
    /// (Issue #491). The expected revision is that file's.
    Workflow {
        id: crate::runtime::workflow::WorkflowId,
        edit: super::super::workflow_authoring::WorkflowEdit<D>,
    },
}
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum ProcessPolicyImpact {
    Hot,
    Restart,
}
#[derive(Debug)]
pub enum SettingsError {
    Conflict {
        scope: SourceScope,
        expected: String,
        actual: String,
    },
    Invalid,
    InvalidHookSource {
        source_file: Option<PathBuf>,
        reason: String,
    },
    ExecutionUnavailable,
    /// A Workflow candidate the native parser or compiler rejected, with its
    /// bounded diagnostic. Nothing was staged.
    InvalidWorkflow(Box<super::super::workflow_authoring::WorkflowDiagnostic>),
    TransferRejected(TransferRejection),
    Io(std::io::Error),
    Committed,
}
fn invalid_hook_source(error: LaunchFailure) -> SettingsError {
    if error.diagnostic.category == "execution_unavailable" {
        return SettingsError::ExecutionUnavailable;
    }
    SettingsError::InvalidHookSource {
        source_file: error.diagnostic.file,
        reason: if error.diagnostic.reason.starts_with("duplicate hook id '") {
            error.diagnostic.reason
        } else {
            "Invalid hook source. Check the schema, rule ID, and handler fields.".into()
        },
    }
}

fn read(path: &Path) -> Result<Option<Vec<u8>>, SettingsError> {
    super::super::settings::read_document(path)
        .map_err(|error| SettingsError::Io(std::io::Error::other(format!("{error:?}"))))
}

/// A source pathname that cannot be admitted is `Invalid` when the target is
/// redirected, exactly as at entry; otherwise `Io`.
fn refused(target: &SourceTarget) -> SettingsError {
    target
        .validate()
        .err()
        .unwrap_or_else(|| SettingsError::Io(std::io::Error::other("source directory refused")))
}

/// Admit one `rustx.toml` of a capture round ([`AdmittedSource`]).
fn admit(path: &Path, target: &SourceTarget) -> Result<AdmittedSource, SettingsError> {
    AdmittedSource::admit(path).map_err(|_| refused(target))
}

/// A capture round's reread of `document` ([`AdmittedSource::reread`]): a
/// pathname that no longer names the admitted directory is `Invalid`.
fn reread(
    document: &AdmittedSource,
    target: &SourceTarget,
) -> Result<Option<Vec<u8>>, SettingsError> {
    document.reread().map_err(|failure| match failure {
        SourceReread::Redirected => SettingsError::Invalid,
        SourceReread::Unadmitted(_) => refused(target),
        SourceReread::Unreadable(error) => {
            SettingsError::Io(std::io::Error::other(format!("{error:?}")))
        }
    })
}
fn revision(bytes: Option<&[u8]>) -> String {
    super::super::settings::revision(bytes)
}

/// Workflow ids authored in one admitted document. Absence is an empty
/// selection. An unreadable document is `Io`; a document that does not parse
/// is `Invalid`.
fn raw_workflow_selection(
    document: &super::super::settings::AdmittedSource,
    workspace: bool,
) -> Result<Vec<crate::runtime::workflow::WorkflowId>, SettingsError> {
    let Some(bytes) = document
        .read()
        .map_err(|error| SettingsError::Io(std::io::Error::other(format!("{error:?}"))))?
    else {
        return Ok(Vec::new());
    };
    let layer = super::capture::parse_layer(document.path(), &bytes, workspace)
        .map_err(|_| SettingsError::Invalid)?;
    Ok(layer
        .agent
        .and_then(|agent| agent.workflows)
        .unwrap_or_default())
}
/// The prospective composition's native semantics, as Session resolution and
/// automatic repair decide them; safe text only.
fn source_resolution_diagnostic(document: &RuntimeLayer) -> Option<String> {
    match super::semantics::composition_semantics(document) {
        // A saved Provider without a Model is valid configuration in progress.
        // Session creation owns model readiness; source editors must stay usable.
        Ok(_) => None,
        Err(failure) => Some(failure.summary()),
    }
}
pub(in crate::local_runtime) fn view(
    path: PathBuf,
    bytes: Option<&[u8]>,
    workspace: bool,
) -> SourceView<SourceDocumentView> {
    let (authored, diagnostic) =
        match super::super::authoring::parse_runtime_layer(bytes.unwrap_or(b"")) {
            // A document violating its source contract is not editable either:
            // ordinary writes refuse it and manual repair accepts it.
            Ok(document) => {
                match super::capture::source_restrictions(&path, &document, workspace).and_then(
                    |()| {
                        super::semantics::source_semantics(&document)
                            .map_err(|failure| failure.launch(Some(path.clone())))
                    },
                ) {
                    Ok(()) => (Some(redact(document)), None),
                    Err(failure) => (
                        None,
                        Some(format!(
                            "invalid rustx.toml; source was not loaded: {} at {}",
                            failure.diagnostic.reason, failure.diagnostic.path
                        )),
                    ),
                }
            }
            // A request_params failure names only its field path, category
            // and locations, so it can say why the source cannot be edited.
            // Other parser messages may quote authored text.
            Err(super::super::authoring::RuntimeLayerParseFailure::RemovedContext) => (
                None,
                Some(super::super::authoring::REMOVED_CONTEXT_DIAGNOSTIC.into()),
            ),
            Err(super::super::authoring::RuntimeLayerParseFailure::Invalid(failure))
                if failure.path.is_some() =>
            {
                (
                    None,
                    Some(format!(
                        "invalid rustx.toml; source was not loaded: {}",
                        failure.into_detail()
                    )),
                )
            }
            Err(_) => (
                None,
                Some("invalid rustx.toml; source was not loaded".into()),
            ),
        };
    SourceView {
        path,
        revision: revision(bytes),
        diagnostic,
        authored,
    }
}
fn mcp_view(
    path: PathBuf,
) -> Result<SourceView<BTreeMap<crate::runtime::identity::McpServerId, McpView>>, SettingsError> {
    let bytes = read(&path)?;
    Ok(mcp_document_view(path, bytes.as_deref()))
}

pub(crate) fn mcp_document_view(
    path: PathBuf,
    bytes: Option<&[u8]>,
) -> SourceView<BTreeMap<crate::runtime::identity::McpServerId, McpView>> {
    let parsed: Result<super::super::mcp_resources::McpDocument, _> =
        crate::toml_authoring::parse(bytes.unwrap_or(b""));
    let diagnostic = parsed.as_ref().err().map(|_| "invalid MCP document".into());
    let authored = parsed.ok().map(|document| {
        document
            .mcp_servers
            .into_iter()
            .map(|(id, mut definition)| {
                let retained_env = definition.env.keys().cloned().collect();
                let retained_headers = definition.headers.keys().cloned().collect();
                definition.env.clear();
                definition.headers.clear();
                (
                    id,
                    McpView {
                        definition,
                        retained_env,
                        retained_headers,
                    },
                )
            })
            .collect()
    });
    SourceView {
        path,
        revision: revision(bytes),
        authored,
        diagnostic,
    }
}
fn agent_view(path: PathBuf, scope: SourceScope, bytes: Option<&[u8]>) -> Option<AgentSourceView> {
    let name = crate::runtime::subagent::SubagentName::parse(path.file_stem()?.to_str()?).ok()?;
    let authored = bytes
        .and_then(|bytes| std::str::from_utf8(bytes).ok())
        .and_then(|text| super::super::agent_resources::parse(text).ok());
    let diagnostic = authored
        .is_none()
        .then(|| "invalid named Agent definition".into());
    Some(AgentSourceView {
        scope,
        name,
        source: SourceView {
            path,
            revision: revision(bytes),
            authored,
            diagnostic,
        },
    })
}

fn agent_views(root: &Path, scope: SourceScope) -> Result<Vec<AgentSourceView>, SettingsError> {
    let mut result = Vec::new();
    for path in super::super::resource_directory::files(root, &root.join("agents"), "toml")
        .map_err(|error| SettingsError::Io(std::io::Error::other(format!("{error:?}"))))?
    {
        let bytes = read(&path)?;
        result.extend(agent_view(path, scope, bytes.as_deref()));
    }
    Ok(result)
}

pub(in crate::local_runtime) fn bound_agent_views(
    endpoint: &crate::local_runtime::session_runtime_manager::LocalExecutionEndpoint,
) -> Result<Vec<AgentSourceView>, SettingsError> {
    use super::super::resource_directory::BoundDefinitions;
    let map = |error: crate::runtime::resources::RuntimeResourceLoadError| {
        SettingsError::Io(std::io::Error::other(error.to_string()))
    };
    let catalog = BoundDefinitions::capture_agents(endpoint).map_err(map)?;
    let mut views = Vec::new();
    for path in catalog
        .files(&endpoint.workspace().join(".agents/agents"))
        .map_err(map)?
    {
        let bytes = catalog
            .read(&path, rustx_bounded_file::MAX_RESOURCE_BYTES)
            .ok();
        views.extend(agent_view(path, SourceScope::Workspace, bytes.as_deref()));
    }
    catalog.verify().map_err(map)?;
    Ok(views)
}

pub(in crate::local_runtime) fn agent_candidate(
    name: crate::runtime::subagent::SubagentName,
    path: &Path,
    profile: &super::super::config::NamedAgentProfileDocument,
) -> Result<Vec<u8>, SettingsError> {
    profile
        .validate_presentation()
        .map_err(|_| SettingsError::Invalid)?;
    let resolved = profile.lower().map_err(|_| SettingsError::Invalid)?;
    crate::runtime::subagent::NamedAgentDefinition::new(name, resolved, path.to_path_buf())
        .map_err(|_| SettingsError::Invalid)?;
    crate::toml_authoring::write(profile)
        .map(String::into_bytes)
        .map_err(|_| SettingsError::Invalid)
}
pub(in crate::local_runtime) fn repair_candidate(
    path: &Path,
    original: Option<&[u8]>,
    document: &str,
    workspace: bool,
) -> Result<Vec<u8>, SettingsError> {
    // Manual repair only replaces a source that fails its own source contract.
    if super::capture::parse_layer(path, original.unwrap_or_default(), workspace)
        .is_ok_and(|layer| super::semantics::source_semantics(&layer).is_ok())
    {
        return Err(SettingsError::Invalid);
    }
    let repaired = super::capture::parse_layer(path, document.as_bytes(), workspace)
        .map_err(|_| SettingsError::Invalid)?;
    encode(repaired)
}

pub(in crate::local_runtime) fn mcp_candidate(
    original: Option<&[u8]>,
    id: crate::runtime::identity::McpServerId,
    authored: Option<McpWrite>,
) -> Result<Vec<u8>, SettingsError> {
    let mut document: super::super::mcp_resources::McpDocument =
        crate::toml_authoring::parse(original.unwrap_or(b""))
            .map_err(|_| SettingsError::Invalid)?;
    if let Some(mut authored) = authored {
        // Ordinary configuration authoring has no credential-write authority.
        // Existing literals can only be retained from this exact CAS source.
        if !authored.definition.env.is_empty() || !authored.definition.headers.is_empty() {
            return Err(SettingsError::Invalid);
        }
        let old = document.mcp_servers.get(&id);
        for (keys, target, previous) in [
            (
                authored.retained_env,
                &mut authored.definition.env,
                old.map(|d| &d.env),
            ),
            (
                authored.retained_headers,
                &mut authored.definition.headers,
                old.map(|d| &d.headers),
            ),
        ] {
            for key in keys {
                let value = previous
                    .and_then(|map| map.get(&key))
                    .ok_or(SettingsError::Invalid)?;
                if target.insert(key, value.clone()).is_some() {
                    return Err(SettingsError::Invalid);
                }
            }
        }
        super::super::config::resolve_mcp_entry(&id, &authored.definition.clone().resolve())
            .map_err(|_| SettingsError::Invalid)?;
        document.mcp_servers.insert(id, authored.definition);
    } else {
        document.mcp_servers.remove(&id);
    }
    crate::toml_authoring::write(&document)
        .map(String::into_bytes)
        .map_err(|_| SettingsError::Invalid)
}
fn identity_unit<K: Ord, V>(map: &mut Option<BTreeMap<K, V>>, key: K, value: Option<V>) {
    if let Some(value) = value {
        map.get_or_insert_default().insert(key, value);
    } else if let Some(map) = map {
        map.remove(&key);
    }
}
/// `None` for `exact` denotes `all`, which cannot represent one exclusion.
fn edit_member(
    exact: Option<&[String]>,
    name: String,
    selected: bool,
) -> Result<Option<Vec<String>>, SettingsError> {
    if name.is_empty() {
        return Err(SettingsError::Invalid);
    }
    let Some(exact) = exact else {
        return if selected {
            Ok(None)
        } else {
            Err(SettingsError::Invalid)
        };
    };
    if exact.contains(&name) == selected {
        return Ok(None);
    }
    let mut names = exact.to_vec();
    if selected {
        names.push(name);
    } else {
        names.retain(|item| item != &name);
    }
    Ok(Some(names))
}

fn source_tools(agent: &AgentProfileLayer) -> Option<&BTreeMap<ToolSourceId, SourceToolSelection>> {
    agent.tools.as_ref()?.sources.as_ref()
}

fn apply_plugin_tool_selection(
    document: &mut RuntimeLayer,
    inherited: Option<&AgentProfileLayer>,
    id: McpServerId,
    edit: PluginToolSelectionEdit,
) -> Result<bool, SettingsError> {
    if !crate::tools::mcp::names::is_plugin_registration(&id) {
        return Err(SettingsError::Invalid);
    }
    let id = ToolSourceId::Mcp(id);
    let local = document
        .agent
        .as_ref()
        .and_then(source_tools)
        .and_then(|sources| sources.get(&id));
    let authored = match edit {
        PluginToolSelectionEdit::Tool { raw_tool, selected } => {
            let effective = local.or_else(|| inherited.and_then(source_tools)?.get(&id));
            let exact: Option<&[String]> = match effective {
                Some(SourceToolSelection::All) => None,
                Some(SourceToolSelection::Exact(names)) => Some(names.as_slice()),
                None => Some(&[]),
            };
            let Some(names) = edit_member(exact, raw_tool, selected)? else {
                return Ok(false);
            };
            Some(SourceToolSelection::Exact(names))
        }
        PluginToolSelectionEdit::All => Some(SourceToolSelection::All),
        PluginToolSelectionEdit::None => Some(SourceToolSelection::Exact(Vec::new())),
        PluginToolSelectionEdit::Inherit => None,
    };
    if local == authored.as_ref() {
        return Ok(false);
    }
    identity_unit(
        &mut document
            .agent
            .get_or_insert_default()
            .tools
            .get_or_insert_default()
            .sources,
        id,
        authored,
    );
    Ok(true)
}

/// Returns whether the document needs to be written.
#[allow(clippy::too_many_lines)] // Exhaustive semantic-unit writer, with no recursive merge.
pub(in crate::local_runtime) fn apply(
    document: &mut RuntimeLayer,
    mutation: ConfigMutation,
    inherited: Option<&AgentProfileLayer>,
) -> Result<bool, SettingsError> {
    use ConfigMutation as M;
    match mutation {
        M::Provider { id, authored } => {
            let identity = crate::model::catalog::ProviderId::parse(&id)
                .map_err(|_| SettingsError::Invalid)?;
            let provider = authored
                .map(|authored| {
                    let credential = match authored.credential {
                        CredentialEdit::Retain => document
                            .providers
                            .as_ref()
                            .and_then(|map| map.get(&id))
                            .map(|provider| provider.api_key.clone())
                            .ok_or(SettingsError::Invalid)?,
                        CredentialEdit::Environment { variable } => {
                            CredentialSource::parse(&format!("${variable}"), &identity)
                                .map_err(|_| SettingsError::Invalid)?
                        }
                        CredentialEdit::Literal { value } => {
                            // The authored string syntax reserves a leading `$` for
                            // environment references. Never reinterpret a literal edit.
                            if value.is_empty() || value.starts_with('$') {
                                return Err(SettingsError::Invalid);
                            }
                            CredentialSource::Literal(value)
                        }
                    };
                    let endpoint =
                        url::Url::parse(&authored.base_url).map_err(|_| SettingsError::Invalid)?;
                    if !matches!(endpoint.scheme(), "http" | "https")
                        || endpoint.host().is_none()
                        || !endpoint.username().is_empty()
                        || endpoint.password().is_some()
                        || endpoint.query().is_some()
                        || endpoint.fragment().is_some()
                    {
                        return Err(SettingsError::Invalid);
                    }
                    Ok(Provider {
                        display_name: authored.display_name,
                        icon: authored.icon,
                        hidden: authored.hidden,
                        protocol: authored.protocol,
                        base_url: authored.base_url,
                        api_key: credential,
                    })
                })
                .transpose()?;
            if provider.is_none()
                && document
                    .providers
                    .as_ref()
                    .is_some_and(|providers| providers.contains_key(&id))
                && let Some(models) = &mut document.models
            {
                models.retain(|_, model| model.provider != id);
            }
            identity_unit(&mut document.providers, id, provider);
        }
        M::RestoreProvider { id } => {
            crate::model::catalog::ProviderId::parse(&id).map_err(|_| SettingsError::Invalid)?;
            identity_unit(&mut document.providers, id, None);
        }
        M::Model { id, authored } => {
            crate::model::catalog::ModelRef::parse(&id).map_err(|_| SettingsError::Invalid)?;
            identity_unit(&mut document.models, id, authored);
        }
        M::RootModel { authored } => {
            if let Some(value) = &authored {
                value
                    .clone()
                    .resolve()
                    .map_err(|_| SettingsError::Invalid)?;
            }
            document.agent.get_or_insert_default().model = authored;
        }
        M::NativeTools { authored } => {
            document
                .agent
                .get_or_insert_default()
                .tools
                .get_or_insert_default()
                .builtin = authored;
        }
        M::SourceTools { id, authored } => {
            if matches!(&id, ToolSourceId::Mcp(id) if id.as_ref().starts_with(crate::tools::mcp::PLUGIN_MCP_NAMESPACE))
            {
                return Err(SettingsError::Invalid);
            }
            identity_unit(
                &mut document
                    .agent
                    .get_or_insert_default()
                    .tools
                    .get_or_insert_default()
                    .sources,
                id,
                authored,
            );
        }
        M::PluginPackage { binding, authored } => {
            let bindings = document
                .plugin_packages
                .get_or_insert_with(Default::default);
            if let Some(authored) = authored {
                bindings.insert(binding, authored);
            } else {
                bindings.remove(&binding);
                if bindings.is_empty() {
                    document.plugin_packages = None;
                }
            }
        }
        M::PluginMcpPolicy {
            binding,
            raw_server,
            raw_tool,
            permissions,
        } => {
            let package = document
                .plugin_packages
                .as_mut()
                .and_then(|bindings| bindings.get_mut(&binding))
                .ok_or(SettingsError::Invalid)?;
            let policy = package.mcp.entry(raw_server.clone()).or_default();
            if let Some(tool) = raw_tool {
                if let Some(permissions) = permissions {
                    policy.tools.insert(
                        tool,
                        super::super::plugin_resources::PluginToolPolicy { permissions },
                    );
                } else {
                    policy.tools.remove(&tool);
                }
            } else {
                policy.permissions = permissions;
            }
            if policy.permissions.is_none() && policy.tools.is_empty() {
                package.mcp.remove(&raw_server);
            }
        }
        M::PluginSkillSelected { name, selected } => {
            if !name.split_once(':').is_some_and(|(plugin, skill)| {
                !plugin.is_empty() && !skill.is_empty() && !skill.contains(':')
            }) {
                return Err(SettingsError::Invalid);
            }
            let effective = document
                .agent
                .as_ref()
                .and_then(|agent| agent.skills.as_ref())
                .or_else(|| inherited.and_then(|agent| agent.skills.as_ref()));
            let exact = match effective {
                Some(AgentSkillSelection::Exact(names)) => Some(names.as_slice()),
                Some(AgentSkillSelection::All) | None => None,
            };
            let Some(names) = edit_member(exact, name, selected)? else {
                return Ok(false);
            };
            document.agent.get_or_insert_default().skills = Some(AgentSkillSelection::Exact(names));
        }
        M::PluginToolSelection { id, edit } => {
            return apply_plugin_tool_selection(document, inherited, id, edit);
        }
        M::Skills { authored } => {
            document.agent.get_or_insert_default().skills = authored;
        }
        M::Todo { authored } => {
            document
                .agent
                .get_or_insert_default()
                .plugins
                .get_or_insert_default()
                .todo = authored;
        }
        M::Goal { authored } => {
            document
                .agent
                .get_or_insert_default()
                .plugins
                .get_or_insert_default()
                .goal = authored;
        }
        M::AgentStatus { authored } => {
            document
                .agent
                .get_or_insert_default()
                .plugins
                .get_or_insert_default()
                .agent_status = authored;
        }
        M::Agents { authored } => document.agent.get_or_insert_default().agents = authored,
        M::WorkflowEnabled { id, enabled } => {
            let agent = document.agent.get_or_insert_default();
            let mut ids = agent.workflows.take().unwrap_or_default();
            ids.retain(|item| *item != id);
            if enabled {
                ids.push(id);
            }
            agent.workflows = (!ids.is_empty()).then_some(ids);
        }
        M::AgentIdentity { authored } => document.agent_id = authored,
        M::Description { authored } => {
            document.agent.get_or_insert_default().description = authored;
        }
        M::ProjectGuidance { authored } => {
            document.agent.get_or_insert_default().agents_md = authored;
        }
        M::ModelTimeout { authored } => document.model_timeout_policy = authored,
        M::ToolDeadline { authored } => document.tool_deadline_policy = authored,
        M::Capacity { authored } => document.subagents = authored,
        M::Approval { authored } => document.approval_mode = authored,
        M::Environment { name, authored } => {
            if !crate::credentials::valid_environment_name(&name) {
                return Err(SettingsError::Invalid);
            }
            identity_unit(&mut document.environment, name, authored);
        }
        M::AppServer { authored } => {
            if let Some(value) = &authored {
                value.validate().map_err(|_| SettingsError::Invalid)?;
            }
            document.app_server = authored;
        }
    }
    Ok(true)
}
/// Private serialization is the only place authored literal credentials are emitted.
pub(in crate::local_runtime) fn encode(
    mut document: RuntimeLayer,
) -> Result<Vec<u8>, SettingsError> {
    #[derive(Serialize)]
    struct PrivateProvider {
        #[serde(skip_serializing_if = "Option::is_none")]
        display_name: Option<String>,
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        hidden: bool,
        #[serde(skip_serializing_if = "Option::is_none")]
        icon: Option<String>,
        protocol: crate::model::ModelProtocol,
        base_url: String,
        api_key: String,
    }
    // Every managed configuration candidate, including manual source repair,
    // satisfies the same source-intrinsic constraints used for source health.
    // References and defaults supplied by another scope are not required here.
    super::semantics::source_semantics(&document).map_err(|_| SettingsError::Invalid)?;
    // Encoding stays inside native authority, so the authored environment keeps
    // its literal values here; only the wire projection redacts them.
    let hooks = document.hooks.take();
    let grants = document.hook_grants.take();
    let mut document = document.project(
        |provider| PrivateProvider {
            display_name: provider.display_name,
            icon: provider.icon,
            hidden: provider.hidden,
            protocol: provider.protocol,
            base_url: provider.base_url,
            api_key: match provider.api_key {
                CredentialSource::Literal(value) => value,
                CredentialSource::Environment(name) => format!("${name}"),
            },
        },
        |environment| environment,
    );
    document.hooks = hooks;
    document.hook_grants = grants;
    crate::toml_authoring::write(&document)
        .map(String::into_bytes)
        .map_err(|_| SettingsError::Invalid)
}
impl UserConfigManager {
    #[allow(clippy::too_many_lines)] // Finite inert resource-family projections; no preparation or scheduling.
    fn authoring_inventory(
        &self,
        target: &SourceTarget,
        mut skills: Option<crate::skills::SkillDiscoveryOutcome>,
        plugin_catalogs: &crate::local_runtime::plugin_resources::PluginCatalogs,
        plugin_bindings: &crate::local_runtime::plugin_resources::PluginBindingSet,
    ) -> crate::runtime::capability_inspection::CapabilityInspection {
        use crate::runtime::capability_inspection::{
            CapabilityInspection, ResourceDefinition, ResourceDiagnostic, ResourceFamily,
        };
        use crate::runtime::resources::ResourceLocation;
        let user = self.resource_root(&SourceTarget::User);
        let workspace = target.workspace();
        let mut inventory = CapabilityInspection::default();
        let mcp = super::super::mcp_resources::load(&user, workspace);
        inventory
            .definitions
            .extend(
                mcp.locations
                    .iter()
                    .map(|(id, location)| ResourceDefinition {
                        plugin: None,
                        family: ResourceFamily::Mcp,
                        name: id.to_string(),
                        location: location.clone(),
                        valid: mcp.definitions.get(id).is_some_and(Result::is_ok),
                    }),
            );
        inventory.definitions.extend(
            super::super::plugin_management::mcp_definitions(plugin_catalogs, plugin_bindings)
                .into_iter()
                .filter(|definition| {
                    !mcp.definitions
                        .keys()
                        .any(|id| id.as_str() == definition.name)
                }),
        );
        // A failed MCP document belongs to the document; a failed definition
        // belongs to exactly its own identity, never to its siblings in the
        // same document.
        inventory.resource_diagnostics.extend(
            mcp.invalid_scopes
                .iter()
                .map(|error| ResourceDiagnostic::collection(ResourceFamily::Mcp, error))
                .chain(mcp.definitions.iter().filter_map(|(id, definition)| {
                    definition
                        .as_ref()
                        .err()
                        .map(|error| ResourceDiagnostic::resource(ResourceFamily::Mcp, id, error))
                })),
        );
        match super::super::agent_resources::load_authorized(workspace, &user.join("agents")) {
            Ok((catalog, sources)) => {
                inventory
                    .definitions
                    .extend(sources.iter().map(|(name, source)| ResourceDefinition {
                        plugin: None,
                        family: ResourceFamily::Agent,
                        name: name.to_string(),
                        location: ResourceLocation {
                            scope: if source.layer == "user" {
                                SourceScope::User
                            } else {
                                SourceScope::Workspace
                            },
                            path: source.selected.clone(),
                            shadowed: source.overridden.clone(),
                        },
                        valid: !catalog.invalid().contains_key(name),
                    }));
                inventory
                    .resource_diagnostics
                    .extend(ResourceDiagnostic::of_agents(&catalog));
            }
            Err(error) => inventory
                .resource_diagnostics
                .push(ResourceDiagnostic::collection(
                    ResourceFamily::Agent,
                    &error,
                )),
        }
        match super::super::workflow_resources::load(workspace, &user) {
            Ok(catalog) => {
                inventory
                    .definitions
                    .extend(
                        catalog
                            .locations
                            .iter()
                            .map(|(id, location)| ResourceDefinition {
                                plugin: None,
                                family: ResourceFamily::Workflow,
                                name: id.to_string(),
                                location: location.clone(),
                                valid: !catalog.invalid().contains_key(id),
                            }),
                    );
                inventory
                    .resource_diagnostics
                    .extend(ResourceDiagnostic::of_workflows(&catalog));
            }
            Err(error) => inventory
                .resource_diagnostics
                .push(ResourceDiagnostic::collection(
                    ResourceFamily::Workflow,
                    &error,
                )),
        }
        match super::super::managed_python_resources::discover_controlled(
            workspace,
            &user,
            &self.resource_io,
        ) {
            Ok(catalog) => {
                inventory
                    .definitions
                    .extend(
                        catalog
                            .locations
                            .iter()
                            .map(|(id, location)| ResourceDefinition {
                                plugin: None,
                                family: ResourceFamily::ManagedPython,
                                name: id.managed_python().expect("Python catalog identity").into(),
                                location: location.clone(),
                                valid: catalog.packages().get(id).is_some_and(Result::is_ok),
                            }),
                    );
                inventory
                    .resource_diagnostics
                    .extend(ResourceDiagnostic::of_managed_python(&catalog));
            }
            Err(error) => inventory
                .resource_diagnostics
                .push(ResourceDiagnostic::collection(
                    ResourceFamily::ManagedPython,
                    &error,
                )),
        }
        if let Some(skills) = &mut skills {
            skills.admit_plugin_packages(super::capture::plugin_skill_packages(
                plugin_catalogs,
                plugin_bindings,
            ));
        }
        if let Some(skills) = skills {
            inventory.definitions.extend(
                skills
                    .provenance
                    .iter()
                    .map(|skill| (skill, true))
                    .chain(skills.invalid.iter().map(|skill| (skill, false)))
                    .map(|(skill, valid)| ResourceDefinition {
                        plugin: skill.plugin.clone(),
                        family: ResourceFamily::Skill,
                        name: skill.name.clone(),
                        valid,
                        location: ResourceLocation {
                            scope: match skill.source {
                                crate::skills::SkillSource::User => SourceScope::User,
                                crate::skills::SkillSource::Workspace => SourceScope::Workspace,
                            },
                            path: skill.location.clone().into(),
                            shadowed: skill
                                .shadowed
                                .first()
                                .map(|lower| lower.location.clone().into()),
                        },
                    }),
            );
            inventory.skills = skills.provenance;
            inventory.skill_diagnostics = skills.diagnostics;
        }
        inventory
            .definitions
            .sort_by(|a, b| (&a.family, &a.name).cmp(&(&b.family, &b.name)));
        inventory
    }

    #[must_use]
    pub(crate) fn discover_skills(
        &self,
        workspace: Option<&Path>,
    ) -> Option<crate::skills::SkillDiscoveryOutcome> {
        if let Some(workspace) = workspace {
            crate::tools::workspace::Workspace::new(workspace)
                .ok()
                .map(|workspace| {
                    crate::skills::SkillDiscovery::with_config(
                        crate::skills::SkillDiscoveryConfig {
                            automatic: crate::skills::automatic_skill_roots(
                                Some(&self.sources.home_directory),
                                workspace.root(),
                            ),
                        },
                    )
                    .with_cancellation(self.resource_io.clone())
                    .discover()
                })
        } else {
            Some(
                crate::skills::SkillDiscovery::user(&self.sources.home_directory)
                    .with_cancellation(self.resource_io.clone())
                    .discover(),
            )
        }
    }

    /// The native resource root of one source scope.
    #[must_use]
    pub fn resource_root(&self, target: &SourceTarget) -> PathBuf {
        match target {
            SourceTarget::User => self.sources.home_directory.join("rustx/.agents"),
            SourceTarget::Workspace { directory } => directory.join(".agents"),
        }
    }
    fn global_guidance_path(&self) -> PathBuf {
        self.resource_root(&SourceTarget::User).join("AGENTS.md")
    }

    fn global_guidance(&self) -> SourceView<String> {
        let path = self.global_guidance_path();
        let (revision, authored, diagnostic) = match super::super::settings::read_source(&path) {
            Ok(Some(bytes)) => {
                let version = revision(Some(&bytes));
                match String::from_utf8(bytes) {
                    Ok(document) => (version, Some(document), None),
                    Err(_) => (version, None, Some("AGENTS.md is not valid UTF-8.".into())),
                }
            }
            Ok(None) => (revision(None), None, None),
            Err(_) => (revision(None), None, Some("Cannot read AGENTS.md.".into())),
        };
        SourceView {
            path,
            revision,
            authored,
            diagnostic,
        }
    }
    pub(in crate::local_runtime) fn config_path(&self, target: &SourceTarget) -> PathBuf {
        match target {
            SourceTarget::User => self.sources.config_path.clone(),
            SourceTarget::Workspace { directory } => directory.join("rustx.toml"),
        }
    }
    /// Read redacted authored documents and exact byte revisions.
    /// # Errors
    /// Reports malformed documents, read failures, and resources changed during capture.
    pub fn read_source_settings(
        &self,
        target: &SourceTarget,
    ) -> Result<SourceSettings, SettingsError> {
        self.capture_source_settings(target)
            .map(|(settings, _)| settings)
    }

    /// Capture source facts and their native identity in the same revision fence.
    /// Presentation, redaction, and protocol fields never participate in identity.
    ///
    /// Read-only: capture creates, locks into existence and writes nothing.
    /// It excludes rustX writers through the documents' persistent writer
    /// locks held shared, but only through locks that already exist. A
    /// document without one has never had a rustX writer, and the capture is
    /// accepted only if it still has none afterwards, so no rustX writer ran
    /// during it either: each lock that appears — lock inodes are never
    /// unlinked — sends the capture round once more, now holding that lock,
    /// so there are at most one more rounds than documents. Within a round,
    /// every document and resource revision is reread after the facts are
    /// derived; a change by a writer outside rustX, which no advisory lock
    /// excludes, is an explicit conflict.
    pub(crate) fn capture_source_settings(
        &self,
        target: &SourceTarget,
    ) -> Result<(SourceSettings, String), SettingsError> {
        self.with_source_documents(target, |user, workspace| {
            self.capture_round(target, user, workspace)
        })
    }

    /// Raw Workflow selections of the admitted User and Workspace documents.
    /// These are not the merged list: each scope enables only files it owns.
    pub(super) fn scoped_workflow_selections(
        &self,
        workspace: &SourceTarget,
    ) -> Result<
        (
            Vec<crate::runtime::workflow::WorkflowId>,
            Vec<crate::runtime::workflow::WorkflowId>,
        ),
        SettingsError,
    > {
        self.with_source_documents(workspace, |user, workspace_document| {
            Ok((
                raw_workflow_selection(user, false)?,
                workspace_document
                    .map(|document| raw_workflow_selection(document, true))
                    .transpose()?
                    .unwrap_or_default(),
            ))
        })
    }

    /// Registered Model choices depend only on authored configuration documents.
    /// Keep their source fence without scanning unrelated package assets.
    pub(in crate::local_runtime) fn capture_authored_settings(
        &self,
        target: &SourceTarget,
        expected: Option<&crate::local_runtime::model_probe::ModelProbeSource>,
    ) -> Result<(Option<RuntimeLayer>, String), SettingsError> {
        self.with_source_documents(target, |user, workspace| {
            let user_bytes = user
                .read()
                .map_err(|error| SettingsError::Io(std::io::Error::other(format!("{error:?}"))))?;
            let workspace_bytes = workspace
                .map(AdmittedSource::read)
                .transpose()
                .map_err(|error| SettingsError::Io(std::io::Error::other(format!("{error:?}"))))?
                .flatten();
            if let Some(expected) = expected
                && (revision(user_bytes.as_deref()) != expected.user_revision
                    || workspace.map(|_| revision(workspace_bytes.as_deref()))
                        != expected.workspace_revision)
            {
                return Err(SettingsError::Invalid);
            }
            let resolved = compose_authored_layers(
                user.path(),
                workspace.map(AdmittedSource::path),
                user_bytes.as_deref(),
                workspace_bytes.as_deref(),
                &mut BTreeMap::new(),
                None,
            );
            let mut manifest =
                BTreeMap::from([(user.path().to_path_buf(), revision(user_bytes.as_deref()))]);
            if let Some(document) = workspace {
                manifest.insert(
                    document.path().to_path_buf(),
                    revision(workspace_bytes.as_deref()),
                );
            }
            verify_authored_documents(
                target,
                user,
                workspace,
                user_bytes.as_deref(),
                workspace_bytes.as_deref(),
            )?;
            Ok((
                resolved.ok(),
                super::capture::source_manifest_revision(&manifest),
            ))
        })
    }

    pub(in crate::local_runtime) fn capture_bound_authored_settings(
        &self,
        endpoint: &crate::local_runtime::session_runtime_manager::LocalExecutionEndpoint,
        expected: Option<&crate::local_runtime::model_probe::ModelProbeSource>,
    ) -> Result<(Option<RuntimeLayer>, String), SettingsError> {
        let relative = Path::new("rustx.toml");
        let path = endpoint.workspace().join(relative);
        let workspace = endpoint
            .workspace_document(relative)
            .map_err(SettingsError::Io)?;
        let workspace_bytes = workspace
            .document
            .as_ref()
            .map(|(bytes, _)| bytes.as_slice());
        let project_revision = revision(workspace_bytes);
        self.with_source_documents(&SourceTarget::User, |user, _| {
            let user_bytes = user
                .read()
                .map_err(|error| SettingsError::Io(std::io::Error::other(format!("{error:?}"))))?;
            let user_revision = revision(user_bytes.as_deref());
            if let Some(expected) = expected
                && (user_revision != expected.user_revision
                    || Some(&project_revision) != expected.workspace_revision.as_ref())
            {
                return Err(SettingsError::Invalid);
            }
            let resolved = compose_authored_layers(
                user.path(),
                Some(&path),
                user_bytes.as_deref(),
                workspace_bytes,
                &mut BTreeMap::new(),
                None,
            );
            verify_authored_documents(
                &SourceTarget::User,
                user,
                None,
                user_bytes.as_deref(),
                None,
            )?;
            if endpoint
                .workspace_document(relative)
                .map_err(SettingsError::Io)?
                != workspace
            {
                return Err(SettingsError::ExecutionUnavailable);
            }
            let manifest = BTreeMap::from([
                (user.path().to_path_buf(), user_revision),
                (path.clone(), project_revision.clone()),
            ]);
            Ok((
                resolved.ok(),
                super::capture::source_manifest_revision(&manifest),
            ))
        })
    }

    /// Read only the authored hook declarations and the User grant catalog.
    /// Bound Workspace bytes are obtained from the selected Session Client.
    pub(crate) fn hook_catalog(
        &self,
        target: &SourceTarget,
        bound: Option<&crate::local_runtime::session_runtime_manager::LocalExecutionEndpoint>,
    ) -> Result<(Vec<crate::runtime::hooks::CatalogRule>, String), SettingsError> {
        if bound.is_some_and(|endpoint| target.workspace() != Some(endpoint.workspace())) {
            return Err(SettingsError::Invalid);
        }
        let hooks = super::hook_sources::HookSources::capture(
            &self.resource_root(&SourceTarget::User),
            target.workspace(),
            bound,
        )
        .map_err(invalid_hook_source)?;
        hooks.ensure_available().map_err(invalid_hook_source)?;
        let project = |user: &AdmittedSource, workspace_bytes: Option<&[u8]>| {
            let user_bytes = user.read().map_err(|_| SettingsError::Invalid)?;
            let workspace_path = target.workspace().map(|_| self.config_path(target));
            let config = compose_authored_layers(
                user.path(),
                workspace_path.as_deref(),
                user_bytes.as_deref(),
                workspace_bytes,
                &mut BTreeMap::new(),
                Some(&hooks),
            )?
            .resolve()
            .map_err(|reason| invalid_hook_source(LaunchFailure::from(reason)))?;
            let rules = config
                .hooks
                .iter()
                .filter(|rule| rule.workspace == workspace_path.is_some())
                .collect::<Vec<_>>();
            let grants = &config.hook_grants;
            let user_mcp = (workspace_path.is_none()
                && rules.iter().any(|rule| {
                    matches!(
                        rule.handler,
                        crate::runtime::hooks::HookHandler::McpTool { .. }
                    )
                }))
            .then(|| {
                super::super::mcp_resources::load(&self.resource_root(&SourceTarget::User), None)
            });
            let rows = rules
                .iter()
                .map(|rule| {
                    let mut row = rule.catalog(target, grants);
                    if let (
                        Some(catalog),
                        crate::runtime::hooks::HookHandler::McpTool { server, .. },
                    ) = (&user_mcp, &rule.handler)
                        && !catalog.definitions.get(server).is_some_and(Result::is_ok)
                    {
                        row.status = crate::runtime::hooks::CatalogStatus::HandlerUnavailable;
                    }
                    row
                })
                .collect();
            hooks.verify().map_err(invalid_hook_source)?;
            Ok((rows, crate::runtime::hooks::lifecycle::fingerprint(grants)))
        };
        if let Some(endpoint) = bound {
            let workspace = endpoint
                .workspace_document(Path::new("rustx.toml"))
                .map_err(|_| SettingsError::ExecutionUnavailable)?;
            return self.with_source_documents(&SourceTarget::User, |user, _| {
                project(
                    user,
                    workspace
                        .document
                        .as_ref()
                        .map(|(bytes, _)| bytes.as_slice()),
                )
            });
        }
        self.with_source_documents(target, |user, workspace| {
            let workspace = workspace
                .map(AdmittedSource::read)
                .transpose()
                .map_err(|_| SettingsError::Invalid)?
                .flatten();
            project(user, workspace.as_deref())
        })
    }

    fn with_source_documents<T>(
        &self,
        target: &SourceTarget,
        capture: impl Fn(&AdmittedSource, Option<&AdmittedSource>) -> Result<T, SettingsError>,
    ) -> Result<T, SettingsError> {
        target.validate()?;
        let user = self.config_path(&SourceTarget::User);
        let workspace = target
            .workspace()
            .map(|directory| directory.join("rustx.toml"));
        let distinct = 1 + usize::from(workspace.as_ref().is_some_and(|path| *path != user));
        for _ in 0..=distinct {
            #[cfg(test)]
            self.test_hooks.reach("before_documents");
            // Each round admits every document's physical directory once;
            // its lock, bytes and lock appearance are all relative to it.
            let user = admit(&user, target)?;
            let workspace = workspace
                .as_ref()
                .map(|path| admit(path, target))
                .transpose()?;
            let documents: Vec<_> = std::iter::once(&user)
                .chain(
                    workspace
                        .as_ref()
                        .filter(|document| document.path() != user.path()),
                )
                .collect();
            let mut locks = Vec::new();
            let mut unlocked = Vec::new();
            for document in documents {
                match document.share_lock().map_err(SettingsError::Io)? {
                    Some(lock) => locks.push(lock),
                    None => unlocked.push(document),
                }
            }
            let captured = capture(&user, workspace.as_ref()).map_err(|error| {
                // Whatever failed, a round whose pathname no longer names
                // an admitted directory is refused as redirected.
                if user.redirected() || workspace.as_ref().is_some_and(AdmittedSource::redirected) {
                    SettingsError::Invalid
                } else {
                    error
                }
            });
            let mut appeared = false;
            for document in unlocked {
                match document.lock_exists().map_err(|_| refused(target)) {
                    Ok(exists) => appeared |= exists,
                    // A round that failed reports its own failure.
                    Err(error) => return captured.and(Err(error)),
                }
            }
            if !appeared {
                return captured;
            }
        }
        // Only an actor outside rustX unlinking writer locks gets here.
        Err(SettingsError::Io(std::io::Error::other(
            "writer lock unlinked externally",
        )))
    }

    /// One capture round, revision-fenced by rereading every input.
    #[allow(clippy::too_many_lines)] // One revision-fenced source capture.
    fn capture_round(
        &self,
        target: &SourceTarget,
        user_document: &AdmittedSource,
        workspace_document: Option<&AdmittedSource>,
    ) -> Result<(SourceSettings, String), SettingsError> {
        let user = user_document.path().to_path_buf();
        let workspace = workspace_document.map(|document| document.path().to_path_buf());
        let read = |document: &AdmittedSource| {
            document
                .read()
                .map_err(|error| SettingsError::Io(std::io::Error::other(format!("{error:?}"))))
        };
        let user_bytes = read(user_document)?;
        let workspace_bytes = workspace_document.map(read).transpose()?.flatten();
        let roots: Vec<_> =
            std::iter::once((SourceScope::User, self.resource_root(&SourceTarget::User)))
                .chain(
                    target
                        .workspace()
                        .map(|directory| (SourceScope::Workspace, directory.join(".agents"))),
                )
                .collect();
        let resource_revisions: BTreeMap<_, _> = roots
            .iter()
            .map(|(scope, root)| {
                let revision = super::super::resource_directory::revision_with_cancellation(
                    root,
                    *scope,
                    &self.resource_io,
                );
                (root.clone(), revision)
            })
            .collect();
        // Documents (including absent/malformed bytes) and authored resource
        // trees are the inputs of this source transaction. Bound process roots
        // and derived/presentation fields are not mutable source inputs.
        let mut manifest = resource_revisions.clone();
        let plugin_catalogs = self.inspect_plugin_catalogs(target.workspace(), None);
        let plugin_revisions = plugin_catalogs.revisions();
        manifest.extend(plugin_revisions.clone());
        manifest.insert(user.clone(), revision(user_bytes.as_deref()));
        if let Some(path) = &workspace {
            manifest.insert(path.clone(), revision(workspace_bytes.as_deref()));
        }
        let skills = self.discover_skills(target.workspace());
        let skill_revision = skills
            .as_ref()
            .map(crate::skills::SkillDiscoveryOutcome::revision);
        if let Some(revision) = &skill_revision {
            let root = self.resource_root(target).join(crate::skills::SKILLS_ROOT);
            manifest.insert(root, revision.clone());
        }
        let input_revision = super::capture::source_manifest_revision(&manifest);
        let mut provenance = BTreeMap::new();
        let hooks = super::hook_sources::HookSources::capture(
            &self.resource_root(&SourceTarget::User),
            target.workspace(),
            None,
        );
        let resolved = hooks
            .as_ref()
            .map_err(|_| SettingsError::Invalid)
            .and_then(|hooks| {
                compose_authored_layers(
                    &user,
                    workspace.as_deref(),
                    user_bytes.as_deref(),
                    workspace_bytes.as_deref(),
                    &mut provenance,
                    Some(hooks),
                )
            });
        let prospective_approval_mode = resolved
            .as_ref()
            .ok()
            .and_then(|document| document.clone().resolve().ok())
            .map(|config| config.approval_mode);
        let prospective_diagnostic = match &resolved {
            Err(_) => {
                Some("Source cannot be resolved; repair the diagnosed authored document.".into())
            }
            Ok(document) => source_resolution_diagnostic(document).or_else(|| {
                prospective_approval_mode
                    .is_none()
                    .then(|| "Source cannot be resolved. Check the authored runtime policy.".into())
            }),
        };
        let authored_plugins = |path: &Path, bytes: Option<&[u8]>, workspace| {
            super::capture::parse_layer(path, bytes.unwrap_or_default(), workspace)
                .ok()
                .and_then(|layer| layer.plugin_packages)
                .unwrap_or_default()
        };
        let plugin_bindings = crate::local_runtime::plugin_resources::PluginBindingSet::resolve(
            &plugin_catalogs,
            &authored_plugins(&user, user_bytes.as_deref(), false),
            &workspace
                .as_deref()
                .map_or_default(|path| authored_plugins(path, workspace_bytes.as_deref(), true)),
            None,
        );
        let prospective_resources =
            Some(self.authoring_inventory(target, skills, &plugin_catalogs, &plugin_bindings));
        let (repair_sequence, user_repair, workspace_repair) = self.repairs().snapshot(target);
        let result = SourceSettings {
            target: target.clone(),
            process_policy_impacts: [
                ("environment_roots", ProcessPolicyImpact::Hot),
                ("max_resident_runtimes", ProcessPolicyImpact::Hot),
                ("max_connections", ProcessPolicyImpact::Hot),
                ("max_external_attachments", ProcessPolicyImpact::Hot),
                ("idle_grace_ms", ProcessPolicyImpact::Hot),
                ("shutdown_deadline_ms", ProcessPolicyImpact::Restart),
            ]
            .into_iter()
            .map(|(key, impact)| (key.into(), impact))
            .collect(),
            process_bindings: None,
            application: None,
            prospective_approval_mode,
            prospective_resources,
            prospective_diagnostic,
            absent_resource_revision: revision(None),
            resource_revisions,
            resolved: resolved
                .ok()
                .filter(|_| prospective_approval_mode.is_some())
                .map(redact),
            session_models: None,
            provenance,
            user_mcp: mcp_view(self.resource_root(&SourceTarget::User).join("mcp.toml"))?,
            workspace_mcp: target
                .workspace()
                .map(|directory| mcp_view(directory.join(".agents/mcp.toml")))
                .transpose()?,
            agents: agent_views(&self.resource_root(&SourceTarget::User), SourceScope::User)?
                .into_iter()
                .chain(
                    target
                        .workspace()
                        .map(|directory| {
                            agent_views(&directory.join(".agents"), SourceScope::Workspace)
                        })
                        .transpose()?
                        .unwrap_or_default(),
                )
                .collect(),
            user: view(user.clone(), user_bytes.as_deref(), false),
            workspace: workspace
                .as_ref()
                .map(|path| view(path.clone(), workspace_bytes.as_deref(), true)),
            user_repair,
            workspace_repair,
            repair_sequence,
            user_resource_root: self.resource_root(&SourceTarget::User),
            global_guidance: matches!(target, SourceTarget::User).then(|| self.global_guidance()),
            workspace_resource_root: target
                .workspace()
                .map(|directory| directory.join(".agents")),
            runtime_root: self.sources.runtime_root.clone(),
        };
        #[cfg(test)]
        self.test_hooks.reach("before_capture_verification");
        verify_authored_documents(
            target,
            user_document,
            workspace_document,
            user_bytes.as_deref(),
            workspace_bytes.as_deref(),
        )?;
        if let Ok(hooks) = hooks {
            hooks.verify().map_err(invalid_hook_source)?;
        }
        for (scope, root) in roots {
            let expected = &result.resource_revisions[&root];
            let actual = super::super::resource_directory::revision_with_cancellation(
                &root,
                scope,
                &self.resource_io,
            );
            if !super::super::resource_directory::same_capture(expected, &actual) {
                return Err(SettingsError::Conflict {
                    scope,
                    expected: expected.clone(),
                    actual,
                });
            }
        }
        let actual_plugins = self
            .capture_plugins(target.workspace(), None, None)
            .revisions();
        if plugin_revisions != actual_plugins {
            return Err(SettingsError::Conflict {
                scope: target.scope(),
                expected: super::capture::source_manifest_revision(&plugin_revisions),
                actual: super::capture::source_manifest_revision(&actual_plugins),
            });
        }
        let actual = self
            .discover_skills(target.workspace())
            .as_ref()
            .map(crate::skills::SkillDiscoveryOutcome::revision);
        if skill_revision != actual {
            return Err(SettingsError::Conflict {
                scope: target.scope(),
                expected: skill_revision.unwrap_or_default(),
                actual: actual.unwrap_or_default(),
            });
        }
        Ok((result, input_revision))
    }
    /// Commit one typed semantic-unit edit under the source revision fence.
    /// # Errors
    /// Reports stale revisions, invalid edits, I/O failure, or uncertain committed state.
    #[allow(clippy::too_many_lines)] // One revision-fenced source commit transaction.
    pub fn write_source_settings(
        &self,
        target: &SourceTarget,
        expected: &str,
        mutation: SourceMutation,
    ) -> Result<String, SettingsError> {
        target.validate()?;
        let scope = target.scope();
        let authors_config = matches!(
            &mutation,
            SourceMutation::Config { .. } | SourceMutation::RepairConfig { .. }
        );
        let path = match &mutation {
            SourceMutation::GlobalGuidance { .. } => {
                if scope != SourceScope::User {
                    return Err(SettingsError::Invalid);
                }
                self.global_guidance_path()
            }
            SourceMutation::Mcp { id, .. }
                if id
                    .as_ref()
                    .starts_with(crate::tools::mcp::names::PLUGIN_MCP_NAMESPACE) =>
            {
                return Err(SettingsError::Invalid);
            }
            SourceMutation::Mcp { .. } => self.resource_root(target).join("mcp.toml"),
            SourceMutation::PluginDirectory { .. } => return Err(SettingsError::Invalid),
            SourceMutation::Config { .. } | SourceMutation::RepairConfig { .. } => {
                self.config_path(target)
            }
            SourceMutation::Agent { name, .. } => self
                .resource_root(target)
                .join("agents")
                .join(format!("{name}.toml")),
            SourceMutation::Workflow { id, .. } => {
                super::super::workflow_authoring::file_path(self, target, id)
            }
            SourceMutation::SkillDisplay {
                name,
                authored,
                upload,
            } => {
                return self.write_skill_display(
                    target,
                    name,
                    expected,
                    authored.clone(),
                    upload.as_ref(),
                );
            }
            SourceMutation::SkillDelete { name } => {
                return self.delete_skill(target, name, expected);
            }
            SourceMutation::ResourceTransfer {
                from,
                operation,
                resource,
            } => {
                return self.transfer_resource(target, *from, *operation, resource, expected);
            }
        };
        // The physical source of this transaction, created when missing and
        // confirmed durable by `publish_locked`. A target redirected since
        // entry is invalid, as at entry.
        let source = SourceDirectory::create(&path).map_err(|error| {
            super::super::settings::report_io_failure("admit_writer_directory", &error);
            target.validate().err().unwrap_or(SettingsError::Io(error))
        })?;
        let name = path.file_name().ok_or(SettingsError::Invalid)?;
        #[cfg(test)]
        self.test_hooks.reach("write_before_lock");
        // A Workflow addition is admitted against the discovery bounds of its
        // scopes under their capacity locks, taken before the writer lock.
        let capacity = match &mutation {
            SourceMutation::Workflow {
                edit:
                    super::super::workflow_authoring::WorkflowEdit::Create { .. }
                    | super::super::workflow_authoring::WorkflowEdit::Copy { .. },
                ..
            } => Some(super::super::workflow_authoring::Capacity::lock(
                self, target,
            )?),
            _ => None,
        };
        #[cfg(test)]
        if capacity.is_some() {
            self.test_hooks.reach("workflow_capacity_locked");
        }
        let source = if matches!(&mutation, SourceMutation::Workflow { .. }) {
            source.with_byte_limit(crate::workflow_file::MAX_WORKFLOW_FILE_BYTES as u64)
        } else {
            source
        };
        let committed_revision;
        {
            let _lock = source.lock(name).map_err(|error| {
                super::super::settings::report_io_failure("acquire_writer_lock", &error);
                SettingsError::Io(error)
            })?;
            let original = source
                .read(name)
                .map_err(|error| SettingsError::Io(std::io::Error::other(format!("{error:?}"))))?;
            let actual = revision(original.as_deref());
            if actual != expected {
                return Err(SettingsError::Conflict {
                    scope,
                    expected: expected.into(),
                    actual,
                });
            }
            if let (Some(capacity), SourceMutation::Workflow { id, .. }) = (&capacity, &mutation) {
                capacity.admit(id)?;
            }
            let candidate = match mutation {
                SourceMutation::GlobalGuidance { document } => Some(document.into_bytes()),
                SourceMutation::RepairConfig { document } => Some(repair_candidate(
                    &path,
                    original.as_deref(),
                    &document,
                    scope == SourceScope::Workspace,
                )?),
                SourceMutation::Mcp { id, authored, .. } => {
                    Some(mcp_candidate(original.as_deref(), id, authored)?)
                }
                SourceMutation::Config { mutation, .. } => {
                    if (scope == SourceScope::Workspace
                        && matches!(mutation, ConfigMutation::AppServer { .. }))
                        || (scope == SourceScope::User
                            && matches!(mutation, ConfigMutation::RestoreProvider { .. }))
                    {
                        return Err(SettingsError::Invalid);
                    }
                    // Ordinary editing requires a source satisfying its own
                    // source contract; anything else is manual repair's.
                    let mut document = super::capture::parse_layer(
                        &path,
                        original.as_deref().unwrap_or(b""),
                        scope == SourceScope::Workspace,
                    )
                    .map_err(|_| SettingsError::Invalid)?;
                    super::semantics::source_semantics(&document)
                        .map_err(|_| SettingsError::Invalid)?;
                    if !apply(&mut document, mutation, None)? {
                        return Ok(actual);
                    }
                    Some(encode(document)?)
                }
                SourceMutation::Agent { name, authored, .. } => authored
                    .map(|profile| agent_candidate(name, &path, &profile))
                    .transpose()?,
                SourceMutation::Workflow { id, edit } => {
                    super::super::workflow_authoring::candidate(
                        &id,
                        edit,
                        original.as_deref(),
                        &source,
                        &path,
                        scope,
                    )?
                }
                SourceMutation::PluginDirectory { .. }
                | SourceMutation::ResourceTransfer { .. }
                | SourceMutation::SkillDisplay { .. }
                | SourceMutation::SkillDelete { .. } => {
                    unreachable!()
                }
            };
            committed_revision = revision(candidate.as_deref());
            self.publish_locked(
                &source,
                name,
                scope,
                expected,
                candidate.as_deref(),
                original.is_some(),
            )?;
        }
        if authors_config {
            // A committed edit may have resolved an unresolved repair.
            self.refresh_repair_observation(target);
        }
        #[cfg(test)]
        self.test_hooks.reach("after_source_commit");
        Ok(committed_revision)
    }

    /// The one native source publication primitive. Ordinary authoring and
    /// automatic repair both publish through it, so every source commit has
    /// the same physical authority, revision fence, staging, durability and
    /// uncertainty rules.
    ///
    /// The caller opened `source` (the document's physical directory) when
    /// its transaction began — observed, or created for a write; neither
    /// claims durability — holds the writer lock of `name` in it and has
    /// verified `expected`. `candidate` replaces the document; `None` removes
    /// a present document. A candidate larger than the authored file bound
    /// its readers enforce is `Invalid` before anything is staged: nothing is
    /// ever published that its own reader would refuse. Everything goes
    /// through the admitted directory handle: the candidate is staged in it
    /// and synced; immediately before the atomic replacement the directory's
    /// path is confirmed ([`SourceDirectory::confirm`]: every name leading to
    /// it synced in its parent by this transaction, whoever created it, and
    /// the pathname proven to still name that directory) and the document
    /// must still have exactly `expected` bytes; the replacement is a
    /// `renameat` inside it — the linearization point — and the directory is
    /// synced afterwards. A success therefore means the published entry and
    /// every name needed to reach it are durable.
    ///
    /// A pathname that no longer names the admitted directory before the
    /// replacement is `Invalid`, exactly as [`SourceTarget::validate`] rejects
    /// a redirected target; changed bytes are a `Conflict`; a confirmation
    /// sync that fails while the pathname still names the directory is `Io`.
    /// All leave every source unchanged, as does any other failure before
    /// replacement (`Io`).
    /// A failed replacement is classified by rereading the admitted document.
    /// After replacement the bytes are in the admitted physical directory —
    /// never in a directory the pathname was redirected to — but the outcome
    /// is `Committed` (published, unconfirmed) when the directory sync fails
    /// or the pathname no longer names that directory. Nothing here retries or
    /// replays.
    #[cfg_attr(
        not(test),
        allow(
            clippy::unused_self,
            reason = "the owner carries the test I/O fault hooks"
        )
    )]
    pub(in crate::local_runtime) fn publish_locked(
        &self,
        source: &SourceDirectory,
        name: &std::ffi::OsStr,
        scope: SourceScope,
        expected: &str,
        candidate: Option<&[u8]>,
        present: bool,
    ) -> Result<(), SettingsError> {
        let verify = || {
            // Durable reachability of the admitted directory, confirmed by
            // this transaction, and proof that the pathname still names it.
            source.confirm().map_err(|error| {
                if source.holds() {
                    SettingsError::Io(error)
                } else {
                    SettingsError::Invalid
                }
            })?;
            let actual = revision(
                source
                    .read(name)
                    .map_err(|error| {
                        SettingsError::Io(std::io::Error::other(format!("{error:?}")))
                    })?
                    .as_deref(),
            );
            if actual == expected {
                Ok(())
            } else {
                Err(SettingsError::Conflict {
                    scope,
                    expected: expected.into(),
                    actual,
                })
            }
        };
        if let Some(bytes) = candidate {
            if bytes.len() as u64 > source.byte_limit() {
                return Err(SettingsError::Invalid);
            }
            #[cfg(test)]
            if self.test_hooks.fault("stage_write") {
                return Err(SettingsError::Io(std::io::Error::other(
                    "injected fault: stage_write",
                )));
            }
            #[cfg(test)]
            if self.test_hooks.fault("stage_sync") {
                return Err(SettingsError::Io(std::io::Error::other(
                    "injected fault: stage_sync",
                )));
            }
            let staged = source.stage(bytes).map_err(SettingsError::Io)?;
            #[cfg(test)]
            self.test_hooks.reach("before_publication");
            verify()?;
            // Injected replacement failures: refused before the rename, or
            // reported after it already happened.
            #[cfg(test)]
            if self.test_hooks.fault("replace_refused") {
                return Err(Self::classify_failed_replacement(source, name, expected));
            }
            #[cfg(test)]
            if self.test_hooks.fault("replace") {
                source.replace(staged, name).map_err(SettingsError::Io)?;
                return Err(Self::classify_failed_replacement(source, name, expected));
            }
            source
                .replace(staged, name)
                .map_err(|_| Self::classify_failed_replacement(source, name, expected))?;
        } else if present {
            #[cfg(test)]
            self.test_hooks.reach("before_publication");
            verify()?;
            source.remove(name).map_err(SettingsError::Io)?;
        }
        #[cfg(test)]
        self.test_hooks.reach("after_publication");
        #[cfg(test)]
        if self.test_hooks.fault("directory_sync") {
            return Err(SettingsError::Committed);
        }
        source.sync().map_err(|_| SettingsError::Committed)?;
        if source.holds() {
            Ok(())
        } else {
            Err(SettingsError::Committed)
        }
    }

    /// A replacement that reported failure is unchanged only while the
    /// admitted document still has exactly the expected bytes; otherwise its
    /// outcome is unknown.
    fn classify_failed_replacement(
        source: &SourceDirectory,
        name: &std::ffi::OsStr,
        expected: &str,
    ) -> SettingsError {
        match source.read(name) {
            Ok(bytes) if revision(bytes.as_deref()) == expected => SettingsError::Io(
                std::io::Error::other("replacement left the original revision"),
            ),
            _ => SettingsError::Committed,
        }
    }
}

fn compose_authored_layers(
    user: &Path,
    workspace: Option<&Path>,
    user_bytes: Option<&[u8]>,
    workspace_bytes: Option<&[u8]>,
    provenance: &mut BTreeMap<String, super::Origin>,
    hooks: Option<&super::hook_sources::HookSources<'_>>,
) -> Result<RuntimeLayer, SettingsError> {
    let mut merged = RuntimeLayer::default();
    let mut overlay = |layer, origin| {
        if let Some(hooks) = hooks {
            hooks
                .overlay_scope(layer, &origin, &mut merged, provenance)
                .map_err(invalid_hook_source)
        } else {
            merged.overlay(layer, &origin, provenance);
            Ok(())
        }
    };
    let layer = super::capture::parse_layer(user, user_bytes.unwrap_or(b""), false)
        .map_err(|_| SettingsError::Invalid)?;
    overlay(
        layer,
        super::Origin::User {
            document: user.to_path_buf(),
            base: user.parent().ok_or(SettingsError::Invalid)?.to_path_buf(),
        },
    )?;
    if let Some(path) = workspace {
        let layer = super::capture::parse_layer(path, workspace_bytes.unwrap_or(b""), true)
            .map_err(|_| SettingsError::Invalid)?;
        overlay(
            layer,
            super::Origin::Workspace {
                document: path.to_path_buf(),
                base: path.parent().ok_or(SettingsError::Invalid)?.to_path_buf(),
            },
        )?;
    }
    Ok(merged)
}

fn verify_authored_documents(
    target: &SourceTarget,
    user: &AdmittedSource,
    workspace: Option<&AdmittedSource>,
    user_bytes: Option<&[u8]>,
    workspace_bytes: Option<&[u8]>,
) -> Result<(), SettingsError> {
    for (scope, document, captured) in std::iter::once((SourceScope::User, user, user_bytes))
        .chain(workspace.map(|document| (SourceScope::Workspace, document, workspace_bytes)))
    {
        let expected = revision(captured);
        let actual = revision(reread(document, target)?.as_deref());
        if actual != expected {
            return Err(SettingsError::Conflict {
                scope,
                expected,
                actual,
            });
        }
    }
    Ok(())
}

#[cfg(test)]
mod mcp_write_tests {
    use super::*;

    #[test]
    fn removed_context_is_actionable_without_exposing_source_values() {
        let bytes =
            b"[context]\nreserve_tokens = 321\n[providers.local]\napi_key = 'SECRET_SENTINEL'\n";
        let source = view(PathBuf::from("rustx.toml"), Some(bytes), false);
        assert!(source.authored.is_none());
        let diagnostic = source.diagnostic.unwrap();
        assert!(diagnostic.contains("remove") && diagnostic.contains("agent.model"));
        assert!(!diagnostic.contains("SECRET_SENTINEL"));
        let failure = super::super::capture::parse_layer(Path::new("rustx.toml"), bytes, false)
            .expect_err("obsolete context is rejected");
        assert_eq!(failure.diagnostic.path, "context");
        assert!(failure.diagnostic.correction.contains("remove"));
    }

    #[test]
    fn editing_existing_settings_preserves_the_authored_mcp_startup_policy() {
        let mut document: RuntimeLayer =
            crate::toml_authoring::parse(b"[mcp_startup_policy]\nwait_timeout_ms = 23500\n")
                .unwrap();
        apply(
            &mut document,
            ConfigMutation::Description {
                authored: Some("updated description".into()),
            },
            None,
        )
        .unwrap();
        let encoded = encode(document).unwrap();
        let reread: RuntimeLayer = crate::toml_authoring::parse(&encoded).unwrap();
        assert_eq!(
            reread.mcp_startup_policy.unwrap().wait_timeout_ms,
            Some(23_500)
        );
        assert_eq!(
            reread.agent.unwrap().description.as_deref(),
            Some("updated description")
        );
    }

    #[test]
    fn removed_settings_controls_are_not_protocol_methods() {
        for method in ["mcp/connect", "mcp/status", "mcp/disconnect"] {
            let mut params = serde_json::json!({"target":{"kind":"user"}});
            if method != "mcp/status" {
                params["id"] = serde_json::json!("docs");
            }
            if method == "mcp/connect" {
                params["expected_revision"] = serde_json::json!("revision");
                params["refresh"] = serde_json::json!(false);
            }
            let request = serde_json::json!({"method":method,"params":params});
            assert!(
                serde_json::from_value::<crate::app_server::protocol::Method>(request).is_err()
            );
        }
    }

    #[test]
    fn mcp_literals_are_retained_or_removed_but_never_written_by_generic_authoring() {
        let original = br#"[mcp_servers.docs]
url = "https://example.invalid/mcp"
headers = { Authorization = "private-original" }
"#;
        let id = crate::runtime::identity::McpServerId::new("docs");
        let retained: McpWrite = serde_json::from_value(serde_json::json!({
            "definition":{"type":"http","url":"https://example.invalid/mcp"},
            "retained_headers":["Authorization"]
        }))
        .unwrap();
        let kept = mcp_candidate(Some(original), id.clone(), Some(retained.clone())).unwrap();
        assert!(
            String::from_utf8(kept)
                .unwrap()
                .contains("private-original")
        );
        let mut removed = retained.clone();
        removed.retained_headers.clear();
        let bytes = mcp_candidate(Some(original), id.clone(), Some(removed)).unwrap();
        assert!(
            !String::from_utf8(bytes)
                .unwrap()
                .contains("private-original")
        );
        let mut duplicate = retained.clone();
        duplicate.retained_headers.push("Authorization".into());
        assert!(matches!(
            mcp_candidate(Some(original), id.clone(), Some(duplicate)),
            Err(SettingsError::Invalid)
        ));
        for retain in [true, false] {
            let mut replaced = retained.clone();
            if !retain {
                replaced.retained_headers.clear();
            }
            replaced
                .definition
                .headers
                .insert("Authorization".into(), "private-new".into());
            let error = mcp_candidate(Some(original), id.clone(), Some(replaced)).unwrap_err();
            assert!(matches!(error, SettingsError::Invalid));
            assert!(!format!("{error:?}").contains("private"));
        }
        // Retention never copies a credential out of another source.
        assert!(matches!(
            mcp_candidate(None, id, Some(retained)),
            Err(SettingsError::Invalid)
        ));
    }
    #[test]
    fn hook_documents_survive_private_settings_writes_and_stay_out_of_the_wire_view() {
        let layer: RuntimeLayer = serde_json::from_value(serde_json::json!({
            "hooks":[{"id":"gate","phase":"pre_tool_use","deadline_ms":1000,"handler":{
                "type":"command","argv":["check"],"env":{"CHECK":"private-test-value"}
            }}],
            "hook_grants":[{"workspace":"/fixture","rule_id":"gate","execution_digest":"e".repeat(64)}]
        })).unwrap();
        let encoded = encode(layer.clone()).unwrap();
        let stored: RuntimeLayer = crate::toml_authoring::parse(&encoded).unwrap();
        assert_eq!(stored.hooks, layer.hooks);
        assert_eq!(stored.hook_grants, layer.hook_grants);
        let public = serde_json::to_value(redact(layer)).unwrap();
        assert!(public.get("hooks").is_none());
        assert!(public.get("hook_grants").is_none());
    }
}
