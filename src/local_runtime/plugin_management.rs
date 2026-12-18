use super::authoring::RuntimeLayer;
use super::configuration::{
    Origin, UserConfigManager,
    application::{ApplicationIdentity, UnitApplication},
    capture::parse_layer,
    settings::{SettingsError, SourceTarget},
};
use super::plugin_resources::{
    PluginBinding, PluginBindingScope, PluginBindingSet, PluginBindingState, PluginCandidate,
    PluginCatalogs, PluginPackageLayer,
};
use super::session::SessionPersistentState;
use super::session_inputs::SessionPluginOverride;
use super::session_runtime_manager::LocalExecutionEndpoint;
use crate::capabilities::{
    CapabilitySourceState, ToolSourceId,
    selection::{SourceExposure, SourcePolicyDocument, SourceToolSelection},
};
use crate::plugins::{
    PluginBindingKey, PluginBoundary, PluginDescriptor, PluginDiagnostic, PluginMcpTransport,
    PluginProvenance, PluginRef,
};
use crate::runtime::{
    agent_profile::AgentSkillSelection,
    configuration_commit::ConfigurationCut,
    identity::{McpServerId, SessionId},
};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::{
    collections::{BTreeMap, BTreeSet},
    path::{Path, PathBuf},
};

pub(crate) const MAX_SETTINGS_REVISION: u64 = 9_007_199_254_740_991;
const PAGE_BYTES: usize = 128 * 1024;
const PAGE_LIMIT: u32 = 32;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum PluginListTarget {
    User,
    Workspace {
        directory: PathBuf,
        execution_session: Option<SessionId>,
    },
    Session {
        session_id: SessionId,
    },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct PluginList {
    pub target: PluginListTarget,
    pub cursor: Option<String>,
    #[schemars(range(min = 1_u32, max = 32_u32))]
    pub limit: u32,
    pub binding: Option<PluginBindingKey>,
    pub section: Option<PluginSection>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum PluginSection {
    References,
    Resources,
    Skills,
    Mcp,
    Diagnostics,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct PluginRefresh {
    pub target: PluginListTarget,
    pub binding: PluginBindingKey,
    pub expected_revision: String,
    pub force: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct PluginRefreshResult {
    pub revision: String,
    pub changed: bool,
    pub desired_application: Option<ApplicationIdentity>,
    pub capability_unit: Option<UnitApplication>,
    #[schemars(range(max = 9_007_199_254_740_991_u64))]
    pub settings_revision: Option<u64>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum PluginDirectoryOperation {
    Import {
        binding: PluginBindingKey,
        source: PluginDirectorySource,
    },
    Remove {
        binding: PluginBindingKey,
        expected_installation: String,
    },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum PluginDirectorySource {
    Server {
        directory: PathBuf,
    },
    Client {
        workspace: PathBuf,
        execution_session: Option<SessionId>,
        relative_directory: PathBuf,
    },
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct PluginInventoryPage {
    pub target: PluginListTarget,
    pub authority: PluginObservation,
    pub revision: String,
    pub document_revision: Option<String>,
    pub directory_revision: Option<String>,
    pub session: Option<PluginSessionApplication>,
    /// Merged root Agent Skill selector at this scope. Null means unavailable.
    pub skill_selection_mode: Option<PluginSelectionMode>,
    pub diagnostics: Vec<PluginDiagnostic>,
    pub data: Vec<PluginInventoryItem>,
    pub next_cursor: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "kind", content = "item", rename_all = "snake_case")]
pub enum PluginInventoryItem {
    Entry(Box<PluginInventoryEntry>),
    Reference(PluginRef),
    Component(PluginComponent),
    Diagnostic(PluginDiagnostic),
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct PluginInventoryEntry {
    pub binding: PluginBindingKey,
    pub metadata: Option<PluginMetadata>,
    pub installation: Option<PluginRef>,
    pub installation_revision: Option<String>,
    pub refresh_revision: Option<String>,
    pub owner: Option<PluginBindingScope>,
    pub relationship: PluginRelationship,
    pub shadowed_scopes: Vec<PluginBindingScope>,
    pub desired_enabled: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub root: Option<super::plugin_resources::PluginRootPolicy>,
    pub effective_ref: Option<PluginRef>,
    pub authored: Option<PluginPackageLayer>,
    pub local_override: Option<SessionPluginOverride>,
    pub global_binding: Option<PluginBindingKey>,
    #[serde(default, skip_serializing_if = "std::collections::BTreeSet::is_empty")]
    pub disabled_resources: std::collections::BTreeSet<String>,
    pub skill_count: usize,
    pub mcp_count: usize,
    pub diagnostics: Vec<PluginDiagnostic>,
    pub application: Option<PluginBindingApplication>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct PluginMetadata {
    pub category: Option<String>,
    pub icon: Option<String>,
    pub name: String,
    pub version: Option<String>,
    pub description: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum PluginRelationship {
    Unbound,
    Owned,
    Inherited,
    Override,
    Disabled,
    Unavailable,
    Invalid,
    Collision,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum PluginObservation {
    Server,
    Client,
    LastObserved,
    Unavailable,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct PluginSessionApplication {
    pub session_id: SessionId,
    #[schemars(range(max = 9_007_199_254_740_991_u64))]
    pub settings_revision: u64,
    pub desired_application: Option<ApplicationIdentity>,
    pub capability_unit: Option<UnitApplication>,
    pub adopted_binding_revision: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct PluginBindingApplication {
    pub adopted_ref: Option<PluginRef>,
    pub applied_to_session: Option<bool>,
    pub state: PluginApplicationState,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum PluginApplicationState {
    Saved,
    Pending,
    Applied,
    Unknown,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum PluginSelectionMode {
    Absent,
    Disabled,
    All,
    Exact,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum PluginComponent {
    Resource {
        resource: crate::plugins::PluginResourceKind,
        identity: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        hook_preview: Option<Box<crate::runtime::hooks::HookRule>>,
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        disabled_by_package: bool,
        name: String,
        description: String,
        provenance: PluginProvenance,
    },
    Skill {
        description: String,
        name: String,
        raw_name: String,
        selected: Option<bool>,
        provenance: PluginProvenance,
    },
    Mcp {
        id: McpServerId,
        raw_server: String,
        transport: PluginTransport,
        runs_on: PluginMachine,
        selection: Option<Box<SourcePolicyDocument>>,
        selection_mode: Option<PluginSelectionMode>,
        preparation: PluginPreparation,
        preparation_diagnostic: Option<String>,
        tool_count: usize,
        probe_revision: Option<String>,
        provenance: PluginProvenance,
    },
    Tool {
        id: McpServerId,
        raw_tool: String,
        exposed_name: String,
        selected: bool,
        provenance: PluginProvenance,
    },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum PluginTransport {
    ManagedPython,
    Stdio,
    StreamableHttp,
}
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum PluginMachine {
    Server,
    ExecutionClient,
}
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum PluginPreparation {
    Unprepared,
    Ready,
    Unavailable,
}

#[derive(Clone, Default, PartialEq)]
pub(crate) struct AdoptedPlugins(BTreeMap<PluginBindingKey, AdoptedPluginObservation>);

#[derive(Clone, PartialEq)]
struct AdoptedPluginObservation {
    binding: AdoptedPlugin,
    path_diagnostics: Vec<PluginDiagnostic>,
}

#[derive(Clone, PartialEq)]
enum AdoptedPlugin {
    Enabled(PluginRef, super::plugin_resources::PluginRootPolicy),
    Disabled,
}

impl AdoptedPlugins {
    pub(crate) fn from_bindings(bindings: &PluginBindingSet) -> Self {
        Self(
            bindings
                .bindings
                .iter()
                .filter_map(|(key, binding)| {
                    Some((
                        key.clone(),
                        AdoptedPluginObservation {
                            binding: adopted_plugin(binding)?,
                            path_diagnostics: binding
                                .diagnostics
                                .iter()
                                .filter(|diagnostic| {
                                    diagnostic.boundary == PluginBoundary::PackagePath
                                })
                                .cloned()
                                .collect(),
                        },
                    ))
                })
                .collect(),
        )
    }
}

fn adopted_plugin(binding: &PluginBinding) -> Option<AdoptedPlugin> {
    match &binding.state {
        PluginBindingState::Enabled(plugin) => Some(AdoptedPlugin::Enabled(
            plugin.provenance.reference.clone(),
            plugin.root,
        )),
        PluginBindingState::Disabled => Some(AdoptedPlugin::Disabled),
        _ => None,
    }
}

pub(crate) struct PluginSessionCut {
    pub view: PluginSessionApplication,
    pub settings: SessionPersistentState,
    pub adopted: Option<ConfigurationCut>,
    pub observed_catalogs: Option<PluginCatalogs>,
    pub observed_bindings: Option<PluginBindingSet>,
}

pub(crate) struct PluginDocument {
    pub content_revision: String,
    pub layer: RuntimeLayer,
    pub revision: String,
    pub wire_revision: Option<String>,
}

pub(crate) struct PluginInventory {
    pub catalogs: PluginCatalogs,
    pub bindings: PluginBindingSet,
    pub document: Option<PluginDocument>,
    authority: PluginObservation,
    scope: PluginBindingScope,
    agent: Option<super::authoring::AgentProfileLayer>,
    session: Option<PluginSessionCut>,
    local_authoring: BTreeMap<PluginBindingKey, PluginPackageLayer>,
    pub revision: String,
    pub(crate) refresh_revision: String,
    pub directory_revision: Option<String>,
    pub(crate) installation_revisions: BTreeMap<PluginBindingKey, String>,
}

pub(crate) fn evidence(value: &impl Serialize) -> String {
    format!(
        "{:x}",
        Sha256::digest(serde_json::to_vec(value).expect("plugin evidence is serializable"))
    )
}

impl UserConfigManager {
    pub(crate) fn plugin_document(
        &self,
        target: &SourceTarget,
        endpoint: Option<&LocalExecutionEndpoint>,
    ) -> Result<PluginDocument, SettingsError> {
        let path = self.config_path(target);
        let (document, root) = if let Some(endpoint) = endpoint {
            let snapshot = endpoint
                .workspace_document(Path::new("rustx.toml"))
                .map_err(|_| SettingsError::ExecutionUnavailable)?;
            let authority = directory::root_revision(target, self, Some(endpoint))
                .map_err(directory::source_io)?;
            (
                snapshot
                    .document
                    .map(|(bytes, stamp)| (bytes, stamp.revision)),
                Some(evidence(&(authority, snapshot.directory_identity))),
            )
        } else {
            target.validate()?;
            (
                super::settings::read_document(&path)
                    .map_err(|_| SettingsError::Invalid)?
                    .map(|bytes| (bytes, String::new())),
                None,
            )
        };
        let bytes = document.as_ref().map(|(bytes, _)| bytes.as_slice());
        let revision = super::settings::revision(bytes);
        let content_revision = revision;
        let revision = root.map_or(content_revision.clone(), |root| {
            evidence(&(root, &content_revision))
        });
        let layer = parse_layer(
            &path,
            bytes.unwrap_or_default(),
            target.workspace().is_some(),
        )
        .map_err(|_| SettingsError::Invalid)?;
        super::configuration::semantics::source_semantics(&layer)
            .map_err(|_| SettingsError::Invalid)?;
        Ok(PluginDocument {
            content_revision,
            layer,
            revision,
            wire_revision: document.map(|(_, stamp)| stamp),
        })
    }

    pub(crate) fn configured_plugin_components(
        &self,
        target: &SourceTarget,
        endpoint: Option<&LocalExecutionEndpoint>,
    ) -> Result<(PluginCatalogs, PluginBindingSet), SettingsError> {
        let user = self.plugin_document(&SourceTarget::User, None)?;
        let workspace = target
            .workspace()
            .map(|_| self.plugin_document(target, endpoint))
            .transpose()?;
        let catalogs = self.inspect_plugin_catalogs(target.workspace(), endpoint);
        let bindings = PluginBindingSet::resolve(
            &catalogs,
            &user.layer.plugin_packages.unwrap_or_default(),
            &workspace
                .and_then(|document| document.layer.plugin_packages)
                .unwrap_or_default(),
            None,
        );
        Ok((catalogs, bindings))
    }

    #[allow(clippy::too_many_lines)]
    pub(crate) fn plugin_inventory(
        &self,
        target: &SourceTarget,
        endpoint: Option<&LocalExecutionEndpoint>,
        mut session: Option<PluginSessionCut>,
        unavailable: bool,
    ) -> Result<PluginInventory, SettingsError> {
        let authority = if unavailable {
            if session
                .as_ref()
                .is_some_and(|session| session.observed_catalogs.is_some())
            {
                PluginObservation::LastObserved
            } else {
                PluginObservation::Unavailable
            }
        } else if endpoint.is_some() {
            PluginObservation::Client
        } else {
            PluginObservation::Server
        };
        let catalogs = if unavailable {
            session
                .as_mut()
                .and_then(|session| session.observed_catalogs.take())
                .unwrap_or_else(|| self.inspect_plugin_catalogs(None, None))
        } else {
            self.inspect_plugin_catalogs(target.workspace(), endpoint)
        };
        let user = self.plugin_document(&SourceTarget::User, None)?;
        let workspace = if unavailable || target.workspace().is_none() {
            None
        } else {
            Some(self.plugin_document(target, endpoint)?)
        };
        let scope = if session.is_some() {
            PluginBindingScope::Session
        } else if target.workspace().is_some() {
            PluginBindingScope::Workspace
        } else {
            PluginBindingScope::User
        };
        let overrides = session
            .as_ref()
            .and_then(|session| session.settings.session_resources.as_ref())
            .map(|resources| &resources.plugins);
        let user_packages = user.layer.plugin_packages.clone().unwrap_or_default();
        let workspace_packages = workspace
            .as_ref()
            .and_then(|doc| doc.layer.plugin_packages.clone())
            .unwrap_or_default();
        let local_authoring = match scope {
            PluginBindingScope::User => user_packages.clone(),
            PluginBindingScope::Workspace => workspace_packages.clone(),
            PluginBindingScope::Session => BTreeMap::new(),
        };
        let bindings = if unavailable {
            session
                .as_mut()
                .and_then(|session| session.observed_bindings.take())
                .unwrap_or_default()
        } else {
            PluginBindingSet::resolve(&catalogs, &user_packages, &workspace_packages, overrides)
        };
        let mut merged = user.layer.clone();
        if let Some(doc) = &workspace {
            let base = target
                .workspace()
                .expect("workspace document scope")
                .to_path_buf();
            merged.overlay(
                doc.layer.clone(),
                &Origin::Workspace {
                    document: base.join("rustx.toml"),
                    base,
                },
                &mut BTreeMap::new(),
            );
        }
        if let Some(session) = &session
            && let Some(config) = &session.settings.session_config
        {
            let document = PathBuf::from(super::session_inputs::CONFIG_DOCUMENT);
            if let Ok(layer) = parse_layer(&document, config.0.as_bytes(), true) {
                merged.overlay(
                    layer,
                    &Origin::Session {
                        document,
                        base: session.settings.cwd.clone(),
                    },
                    &mut BTreeMap::new(),
                );
            }
        }
        let user_revision = user.revision.clone();
        let workspace_revision = workspace.as_ref().map(|doc| doc.revision.clone());
        let document = match scope {
            PluginBindingScope::User => Some(user),
            PluginBindingScope::Workspace => workspace,
            PluginBindingScope::Session => None,
        };
        let owned = match scope {
            PluginBindingScope::User => Some(&catalogs.user),
            PluginBindingScope::Workspace => catalogs.workspace.as_ref(),
            PluginBindingScope::Session => None,
        };
        let mut installation_revisions = BTreeMap::new();
        let directory_revision = owned
            .filter(|catalog| !unavailable && catalog.diagnostics.is_empty())
            .map(|catalog| {
                for key in catalog.installations.keys() {
                    if let Ok(stamp) = super::plugin_management::directory::installation_revision(
                        &catalog.collection.join(key.as_str()),
                        endpoint,
                    ) {
                        installation_revisions.insert(key.clone(), stamp);
                    }
                }
                evidence(&(
                    &catalog.revision,
                    &installation_revisions,
                    super::plugin_management::directory::root_revision(target, self, endpoint).ok(),
                ))
            });
        let revision = evidence(&(
            target,
            authority,
            &user_revision,
            &workspace_revision,
            catalogs.revisions(),
            &directory_revision,
            session.as_ref().map(|session| &session.view),
        ));
        let refresh_revision = evidence(&(
            target,
            authority,
            &user_revision,
            &workspace_revision,
            session
                .as_ref()
                .map(|session| (&session.view.session_id, session.view.settings_revision)),
        ));
        Ok(PluginInventory {
            catalogs,
            bindings,
            document,
            authority,
            scope,
            agent: (!unavailable).then_some(merged.agent).flatten(),
            session,
            local_authoring,
            revision,
            directory_revision,
            installation_revisions,
            refresh_revision,
        })
    }
}

impl PluginInventory {
    pub(crate) fn refresh_source(
        &self,
        key: &PluginBindingKey,
    ) -> Option<(PluginRef, Option<&PluginPackageLayer>)> {
        if matches!(
            self.authority,
            PluginObservation::LastObserved | PluginObservation::Unavailable
        ) {
            return None;
        }
        let (scope, slot, authority) = match &self.bindings.bindings.get(key)?.candidate {
            PluginCandidate::Authored { scope, policy } if policy.enabled == Some(true) => policy
                .reference
                .as_ref()
                .map_or((*scope, key, None), |source| {
                    (source.scope, &source.binding, source.authority.as_ref())
                }),
            PluginCandidate::Session(SessionPluginOverride::Bind(pin)) => (
                pin.source.scope,
                &pin.source.binding,
                Some(&pin.source.authority),
            ),
            _ => return None,
        };
        let live = self
            .catalogs
            .get(scope)?
            .installations
            .get(slot)?
            .reference
            .clone()?;
        if authority.is_some_and(|authority| *authority != live.source.authority) {
            return None;
        }
        Some((live, self.local_authoring.get(key)))
    }

    pub(crate) fn refresh_generation(&self, reference: &PluginRef) -> Option<&str> {
        self.catalogs
            .get(reference.source.scope)?
            .installations
            .get(&reference.source.binding)?
            .refreshes
            .latest()
    }

    pub(crate) fn refresh_token(&self, key: &PluginBindingKey, reference: &PluginRef) -> String {
        format!(
            "{}:{}",
            evidence(&(
                &self.refresh_revision,
                key,
                &reference.source,
                self.refresh_generation(reference)
            )),
            evidence(&(&reference.name, &reference.release))
        )
    }

    pub(crate) fn session(&self) -> Option<&PluginSessionCut> {
        self.session.as_ref()
    }

    #[allow(clippy::too_many_lines)]
    pub(crate) fn into_page(
        self,
        request: PluginList,
    ) -> Result<PluginInventoryPage, SettingsError> {
        if !(1..=PAGE_LIMIT).contains(&request.limit)
            || (request.binding.is_some() != request.section.is_some())
        {
            return Err(SettingsError::Invalid);
        }
        let cursor_revision = evidence(&(
            &self.revision,
            &request.target,
            &request.binding,
            request.section,
        ));
        let offset = if let Some(cursor) = request.cursor {
            let (revision, offset) = cursor.split_once(':').ok_or(SettingsError::Invalid)?;
            if revision != cursor_revision {
                return Err(SettingsError::Conflict {
                    scope: self.source_scope(),
                    expected: revision.into(),
                    actual: cursor_revision,
                });
            }
            offset
                .parse::<usize>()
                .map_err(|_| SettingsError::Invalid)?
        } else {
            0
        };
        let choices = self
            .session
            .as_ref()
            .and_then(|session| session.settings.session_resources.as_ref());
        let rows = self
            .bindings
            .bindings
            .keys()
            .chain(self.catalogs.user.installations.keys())
            .chain(
                self.catalogs
                    .workspace
                    .iter()
                    .flat_map(|catalog| catalog.installations.keys()),
            )
            .chain(
                choices
                    .into_iter()
                    .flat_map(|resources| resources.plugins.keys()),
            )
            .collect::<BTreeSet<_>>();
        let mut data = Vec::new();
        let mut next_cursor = None;
        let mut bytes = 0;
        let items: Box<dyn Iterator<Item = PluginInventoryItem> + '_> =
            if let Some((binding, section)) = request.binding.as_ref().zip(request.section) {
                if !rows.contains(binding) {
                    return Err(SettingsError::Invalid);
                }
                Box::new(self.details(binding, section).into_iter())
            } else {
                Box::new(
                    rows.into_iter()
                        .map(|key| PluginInventoryItem::Entry(Box::new(self.row(key)))),
                )
            };
        for (index, item) in items.enumerate().skip(offset) {
            let size = serde_json::to_vec(&item)
                .map_err(|_| SettingsError::Invalid)?
                .len()
                + 1;
            if data.len() == request.limit as usize
                || (bytes + size > PAGE_BYTES && !data.is_empty())
            {
                next_cursor = Some(format!("{cursor_revision}:{index}"));
                break;
            }
            if size > PAGE_BYTES {
                return Err(SettingsError::Invalid);
            }
            data.push(item);
            bytes += size;
        }
        let skill_selection_mode = self.selection_observed().then(|| {
            match self.agent.as_ref().and_then(|agent| agent.skills.as_ref()) {
                None => PluginSelectionMode::Absent,
                Some(AgentSkillSelection::All) => PluginSelectionMode::All,
                Some(AgentSkillSelection::Exact(_)) => PluginSelectionMode::Exact,
            }
        });
        Ok(PluginInventoryPage {
            target: request.target,
            authority: self.authority,
            revision: self.revision,
            document_revision: self.document.map(|doc| doc.revision),
            directory_revision: self.directory_revision,
            session: self.session.map(|session| session.view),
            skill_selection_mode,
            diagnostics: self
                .catalogs
                .user
                .diagnostics
                .into_iter()
                .chain(
                    self.catalogs
                        .workspace
                        .into_iter()
                        .flat_map(|catalog| catalog.diagnostics),
                )
                .collect(),
            data,
            next_cursor,
        })
    }

    fn source_scope(&self) -> crate::runtime::resources::SourceScope {
        if self.scope == PluginBindingScope::User {
            crate::runtime::resources::SourceScope::User
        } else {
            crate::runtime::resources::SourceScope::Workspace
        }
    }

    fn installations(
        &self,
        key: &PluginBindingKey,
    ) -> impl Iterator<Item = &crate::plugins::PluginInstallation> {
        self.catalogs
            .workspace
            .iter()
            .chain(std::iter::once(&self.catalogs.user))
            .filter_map(move |catalog| catalog.installations.get(key))
    }

    fn descriptor(&self, key: &PluginBindingKey) -> Option<(&PluginDescriptor, &PluginRef)> {
        if let Some(PluginBindingState::Enabled(plugin)) =
            self.bindings.bindings.get(key).map(|entry| &entry.state)
        {
            return Some((&plugin.descriptor, &plugin.provenance.reference));
        }
        self.installations(key).find_map(|installation| {
            installation
                .descriptor
                .as_deref()
                .zip(installation.reference.as_ref())
        })
    }

    fn diagnostics(&self, key: &PluginBindingKey) -> Vec<PluginDiagnostic> {
        let binding = self.bindings.bindings.get(key);
        let mut diagnostics = binding.map_or_else(Vec::new, |binding| binding.diagnostics.clone());
        let adopted = self
            .session
            .as_ref()
            .and_then(|session| session.adopted.as_ref())
            .and_then(|cut| adopted_plugin_observation(cut, key))
            .filter(|adopted| {
                matches!(adopted.binding, AdoptedPlugin::Enabled(..))
                    && binding.and_then(adopted_plugin).as_ref() == Some(&adopted.binding)
            });
        for diagnostic in self
            .installations(key)
            .flat_map(|entry| &entry.diagnostics)
            .chain(
                adopted
                    .into_iter()
                    .flat_map(|adopted| &adopted.path_diagnostics),
            )
        {
            if !diagnostics.contains(diagnostic) {
                diagnostics.push(diagnostic.clone());
            }
        }
        diagnostics
    }

    fn row(&self, key: &PluginBindingKey) -> PluginInventoryEntry {
        let binding = self.bindings.bindings.get(key);
        let local_override = self
            .session
            .as_ref()
            .and_then(|session| session.settings.session_resources.as_ref())
            .and_then(|resources| resources.plugins.get(key))
            .cloned();
        let owner = local_override
            .as_ref()
            .map(|_| PluginBindingScope::Session)
            .or_else(|| binding.map(|binding| binding.candidate.scope()));
        let effective_ref = binding.and_then(|binding| match adopted_plugin(binding) {
            Some(AdoptedPlugin::Enabled(reference, _)) => Some(reference),
            _ => None,
        });
        let relationship = match binding.map(|binding| &binding.state) {
            _ if matches!(local_override, Some(SessionPluginOverride::Disabled)) => {
                PluginRelationship::Disabled
            }
            Some(PluginBindingState::Disabled) => PluginRelationship::Disabled,
            Some(PluginBindingState::Unavailable) => PluginRelationship::Unavailable,
            Some(PluginBindingState::Invalid) => PluginRelationship::Invalid,
            Some(PluginBindingState::Collision { .. }) => PluginRelationship::Collision,
            Some(PluginBindingState::Enabled(_)) if owner != Some(self.scope) => {
                PluginRelationship::Inherited
            }
            Some(PluginBindingState::Enabled(_))
                if binding.is_some_and(|binding| !binding.shadowed.is_empty()) =>
            {
                PluginRelationship::Override
            }
            Some(PluginBindingState::Enabled(_)) => PluginRelationship::Owned,
            None if local_override.is_some() => PluginRelationship::Unavailable,
            None => PluginRelationship::Unbound,
        };
        let locally_owned = match self.scope {
            PluginBindingScope::User => Some(&self.catalogs.user),
            PluginBindingScope::Workspace => self.catalogs.workspace.as_ref(),
            PluginBindingScope::Session => None,
        };
        let descriptor = self.descriptor(key).map(|(descriptor, _)| descriptor);
        let desired_enabled = local_override.as_ref().map_or_else(
            || {
                binding.is_some_and(|binding| match &binding.candidate {
                    PluginCandidate::Authored { policy, .. } => policy.enabled == Some(true),
                    PluginCandidate::Session(choice) => {
                        matches!(choice, SessionPluginOverride::Bind(_))
                    }
                })
            },
            |choice| matches!(choice, SessionPluginOverride::Bind(_)),
        );
        let root = binding.and_then(|b| match &b.state {
            PluginBindingState::Enabled(p) => Some(p.root),
            _ => None,
        });
        PluginInventoryEntry {
            root,
            binding: key.clone(),
            owner,
            relationship,
            desired_enabled: desired_enabled && root.is_none_or(|policy| policy.enabled),
            effective_ref,
            local_override,
            authored: self.local_authoring.get(key).cloned(),
            installation: locally_owned
                .and_then(|catalog| catalog.installations.get(key))
                .and_then(|entry| entry.reference.clone()),
            installation_revision: self.installation_revisions.get(key).cloned(),
            refresh_revision: self
                .refresh_source(key)
                .map(|(reference, _)| self.refresh_token(key, &reference)),
            shadowed_scopes: binding
                .into_iter()
                .flat_map(|binding| binding.shadowed.iter().map(PluginCandidate::scope))
                .collect(),
            metadata: descriptor.map(PluginMetadata::from),
            global_binding: self
                .catalogs
                .user
                .installations
                .get(key)
                .and_then(|i| i.reference.as_ref())
                .map(|r| r.source.binding.clone()),
            disabled_resources: binding
                .and_then(|b| match &b.state {
                    PluginBindingState::Enabled(p) => Some(p.disabled_resources.clone()),
                    _ => None,
                })
                .unwrap_or_default(),
            skill_count: descriptor.map_or(0, |descriptor| descriptor.skills.len()),
            mcp_count: descriptor.map_or(0, |descriptor| descriptor.servers.len()),
            diagnostics: self.diagnostics(key).into_iter().take(3).collect(),
            application: self
                .session
                .as_ref()
                .map(|session| application(session, key, binding)),
        }
    }

    fn details(&self, key: &PluginBindingKey, section: PluginSection) -> Vec<PluginInventoryItem> {
        match section {
            PluginSection::References => self
                .installations(key)
                .filter_map(|entry| entry.reference.clone())
                .map(PluginInventoryItem::Reference)
                .collect(),
            PluginSection::Diagnostics => self
                .diagnostics(key)
                .into_iter()
                .map(PluginInventoryItem::Diagnostic)
                .collect(),
            PluginSection::Resources => self
                .descriptor(key)
                .into_iter()
                .flat_map(|(descriptor, reference)| {
                    descriptor.resources.iter().map(move |r| {
                        PluginInventoryItem::Component(PluginComponent::Resource {
                            resource: r.kind,
                            identity: r.identity.clone(),
                            hook_preview: r.hook_preview(),
                            disabled_by_package: r.disabled_by_package,
                            name: r.name.clone(),
                            description: preview(&r.description),
                            provenance: PluginProvenance {
                                binding: key.clone(),
                                reference: reference.clone(),
                            },
                        })
                    })
                })
                .collect(),
            PluginSection::Skills | PluginSection::Mcp => self
                .components(key, section == PluginSection::Skills)
                .into_iter()
                .map(PluginInventoryItem::Component)
                .collect(),
        }
    }

    fn selection_observed(&self) -> bool {
        matches!(
            self.authority,
            PluginObservation::Server | PluginObservation::Client
        )
    }

    #[allow(clippy::too_many_lines)]
    fn components(&self, key: &PluginBindingKey, skills: bool) -> Vec<PluginComponent> {
        let Some((descriptor, reference)) = self.descriptor(key) else {
            return Vec::new();
        };
        let provenance = PluginProvenance {
            binding: key.clone(),
            reference: reference.clone(),
        };
        let adopted = self
            .session
            .as_ref()
            .and_then(|session| session.adopted.as_ref());
        let authored = self.agent.as_ref();
        if skills {
            return descriptor
                .skills
                .iter()
                .map(|skill| {
                    let name = format!("{}:{}", reference.name, skill.frontmatter.name);
                    let selected = if let Some(adopted) =
                        adopted.filter(|cut| adopted_reference(cut, key) == Some(reference))
                    {
                        Some(
                            adopted
                                .resources
                                .capability()
                                .model_skill_entries()
                                .iter()
                                .any(|entry| entry.name == name),
                        )
                    } else if !self.selection_observed() {
                        None
                    } else {
                        Some(match authored.and_then(|agent| agent.skills.as_ref()) {
                            None | Some(AgentSkillSelection::All) => true,
                            Some(AgentSkillSelection::Exact(names)) => names.contains(&name),
                        })
                    };
                    PluginComponent::Skill {
                        description: preview(&skill.frontmatter.description),
                        name,
                        raw_name: skill.frontmatter.name.clone(),
                        selected,
                        provenance: provenance.clone(),
                    }
                })
                .collect();
        }
        descriptor
            .servers
            .iter()
            .flat_map(|server| {
                let id =
                    crate::tools::mcp::plugin_registration(&reference.name, &server.raw_server);
                let source = ToolSourceId::Mcp(id.clone());
                let adopted = adopted.filter(|cut| adopted_reference(cut, key) == Some(reference));
                let (preparation, preparation_diagnostic) = match adopted
                    .and_then(|cut| cut.resources.capability_availability().get(&source))
                {
                    Some(CapabilitySourceState::Ready) => (PluginPreparation::Ready, None),
                    Some(CapabilitySourceState::Unavailable { reason }) => {
                        (PluginPreparation::Unavailable, Some(reason.clone()))
                    }
                    _ => (PluginPreparation::Unprepared, None),
                };
                let (transport, runs_on) = match server.transport {
                    PluginMcpTransport::ManagedPython => (
                        PluginTransport::ManagedPython,
                        PluginMachine::ExecutionClient,
                    ),
                    PluginMcpTransport::Stdio { .. } => {
                        (PluginTransport::Stdio, PluginMachine::ExecutionClient)
                    }
                    PluginMcpTransport::StreamableHttp { .. } => {
                        (PluginTransport::StreamableHttp, PluginMachine::Server)
                    }
                };
                let tools = adopted
                    .into_iter()
                    .flat_map(|cut| {
                        cut.resources
                            .capability()
                            .available_tools()
                            .tools()
                            .iter()
                            .filter_map(|tool| {
                                let crate::tools::types::ToolOrigin::Mcp {
                                    plugin: Some(origin),
                                    ..
                                } = &tool.definition.origin
                                else {
                                    return None;
                                };
                                if origin.provenance != provenance
                                    || origin.raw_server != server.raw_server
                                {
                                    return None;
                                }
                                let selected =
                                    cut.resources.capability().resolved_profile().is_some_and(
                                        |profile| {
                                            crate::capabilities::selection::definition_route(
                                                &profile.routes,
                                                &tool.definition,
                                            )
                                            .is_some_and(|route| route.reachable())
                                        },
                                    );
                                Some(PluginComponent::Tool {
                                    id: id.clone(),
                                    raw_tool: origin.raw_tool.clone(),
                                    exposed_name: tool.definition.name.clone(),
                                    selected,
                                    provenance: provenance.clone(),
                                })
                            })
                    })
                    .collect::<Vec<_>>();
                let selection = authored
                    .and_then(|agent| agent.tools.as_ref())
                    .and_then(|tools| tools.sources.as_ref()?.get(&source));
                let selection_mode = self.selection_observed().then_some(match selection {
                    None => PluginSelectionMode::Absent,
                    Some(SourcePolicyDocument {
                        exposure: SourceExposure::Disabled,
                        ..
                    }) => PluginSelectionMode::Disabled,
                    Some(SourcePolicyDocument {
                        selection: SourceToolSelection::All,
                        ..
                    }) => PluginSelectionMode::All,
                    Some(SourcePolicyDocument {
                        selection: SourceToolSelection::Exact(_),
                        ..
                    }) => PluginSelectionMode::Exact,
                });
                std::iter::once(PluginComponent::Mcp {
                    id,
                    raw_server: server.raw_server.clone(),
                    transport,
                    runs_on,
                    selection: selection.cloned().map(Box::new),
                    selection_mode,
                    preparation,
                    preparation_diagnostic,
                    tool_count: tools.len(),
                    probe_revision: self
                        .bindings
                        .bindings
                        .get(key)
                        .and_then(adopted_plugin)
                        .and_then(|state| {
                            matches!(state, AdoptedPlugin::Enabled(..))
                                .then(|| plugin_probe_revision(&provenance, &server.raw_server))
                        }),
                    provenance: provenance.clone(),
                })
                .chain(tools)
            })
            .collect()
    }
}

fn adopted_plugin_observation<'a>(
    cut: &'a ConfigurationCut,
    key: &PluginBindingKey,
) -> Option<&'a AdoptedPluginObservation> {
    cut.resources.configuration()?.authored.plugins.0.get(key)
}

fn adopted_reference<'a>(
    cut: &'a ConfigurationCut,
    key: &PluginBindingKey,
) -> Option<&'a PluginRef> {
    match &adopted_plugin_observation(cut, key)?.binding {
        AdoptedPlugin::Enabled(reference, _) => Some(reference),
        AdoptedPlugin::Disabled => None,
    }
}

fn application(
    session: &PluginSessionCut,
    key: &PluginBindingKey,
    binding: Option<&PluginBinding>,
) -> PluginBindingApplication {
    let desired = binding.and_then(adopted_plugin);
    let adopted = session
        .adopted
        .as_ref()
        .and_then(|cut| cut.resources.configuration());
    let adopted_ref = session
        .adopted
        .as_ref()
        .and_then(|cut| adopted_reference(cut, key))
        .cloned();
    let applied_to_session = match (&desired, adopted) {
        (Some(desired), Some(adopted)) => Some(
            adopted
                .authored
                .plugins
                .0
                .get(key)
                .map(|entry| &entry.binding)
                == Some(desired),
        ),
        _ => None,
    };
    let state = match applied_to_session {
        Some(true) => PluginApplicationState::Applied,
        Some(false)
            if matches!(
                session.view.capability_unit,
                Some(UnitApplication::Preparing | UnitApplication::Ready)
            ) =>
        {
            PluginApplicationState::Pending
        }
        Some(false) => PluginApplicationState::Saved,
        None => PluginApplicationState::Unknown,
    };
    PluginBindingApplication {
        adopted_ref,
        applied_to_session,
        state,
    }
}

fn preview(text: &str) -> String {
    let end = text.floor_char_boundary(text.len().min(2048));
    text[..end].to_owned()
}

pub(crate) fn mcp_definitions(
    catalogs: &PluginCatalogs,
    bindings: &PluginBindingSet,
) -> impl Iterator<Item = crate::runtime::capability_inspection::ResourceDefinition> {
    use crate::runtime::{
        capability_inspection::{ResourceDefinition, ResourceFamily},
        resources::{ResourceLocation, SourceScope},
    };
    bindings.enabled().flat_map(move |plugin| {
        let source = &plugin.provenance.reference.source;
        let path = catalogs.get(source.scope).map(|catalog| {
            catalog
                .collection
                .join(source.binding.as_str())
                .join("mcp.json")
        });
        plugin.active_servers().filter_map(move |server| {
            Some(ResourceDefinition {
                family: ResourceFamily::Mcp,
                name: crate::tools::mcp::plugin_registration(
                    &plugin.provenance.reference.name,
                    &server.raw_server,
                )
                .to_string(),
                location: ResourceLocation {
                    scope: match source.scope {
                        crate::plugins::PluginSourceScope::User => SourceScope::User,
                        crate::plugins::PluginSourceScope::Workspace => SourceScope::Workspace,
                    },
                    path: path.clone()?,
                    shadowed: None,
                },
                plugin: Some(plugin.provenance.clone()),
                valid: true,
            })
        })
    })
}

pub(crate) fn plugin_probe_revision(provenance: &PluginProvenance, raw_server: &str) -> String {
    evidence(&(provenance, raw_server))
}

pub(crate) mod directory;

impl From<&PluginDescriptor> for PluginMetadata {
    fn from(descriptor: &PluginDescriptor) -> Self {
        Self {
            category: descriptor
                .manifest
                .rustx
                .category
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty() && s.len() <= 96)
                .map(str::to_owned),
            icon: descriptor
                .manifest
                .rustx
                .icon
                .clone()
                .filter(|s| s.starts_with("lucide:") && s.len() <= 128),
            name: descriptor.manifest.name.clone(),
            version: descriptor.manifest.version.clone(),
            description: descriptor.manifest.description.as_deref().map(preview),
        }
    }
}
