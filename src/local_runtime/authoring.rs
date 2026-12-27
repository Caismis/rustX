//! Strict TOML layers and explicit native composition. No dynamic value merge.
use super::{
    config::{CurrentRuntimeConfig, McpServerDocument, McpTransportType},
    configuration::Origin,
};
use crate::model::catalog::{ModelProfileId, ModelRef};
use crate::model::session::{AuxiliaryModelPolicy, SessionModelConfig};
use crate::toml_authoring::AuthoredRequestParams;
use rustx_execution_protocol::Seconds;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::path::PathBuf;

pub(super) const REMOVED_CONTEXT_DIAGNOSTIC: &str = "remove the obsolete [context] table (reserve_tokens, keep_recent_tokens, and summary_output_cap); compaction is automatic, and primary and auxiliary models can be selected under agent.model";

pub(super) enum RuntimeLayerParseFailure {
    RemovedContext,
    RemovedPolicy(&'static str),
    ObsoleteTools,
    Invalid(crate::toml_authoring::ParseFailure),
}

impl RuntimeLayerParseFailure {
    pub(super) fn into_detail(self) -> String {
        match self {
            Self::ObsoleteTools => OBSOLETE_TOOLS_DIAGNOSTIC.to_owned(),
            Self::RemovedPolicy(key) => removed_policy_diagnostic(key),
            Self::RemovedContext => REMOVED_CONTEXT_DIAGNOSTIC.to_owned(),
            Self::Invalid(error) => error.into_detail(),
        }
    }
}

pub(super) const OBSOLETE_TOOLS_DIAGNOSTIC: &str = "replace agent.tools.codemode with agent.tools.mode (direct, hybrid or code_only). Move agent.tools.builtin and agent.plugins tool choices to agent.tools.native. Remove agent.tools.derived and configure time under agent.context.time";

pub(super) fn removed_policy(document: &toml_edit::DocumentMut) -> Option<&'static str> {
    let agent = document.get("agent")?.as_table_like()?;
    if agent.contains_key("skills") {
        Some("agent.skills")
    } else if agent.contains_key("agents_md") {
        Some("agent.agents_md.inherit")
    } else {
        None
    }
}

pub(super) fn removed_policy_diagnostic(key: &str) -> String {
    format!(
        "{key} was removed. Review discovered skills and both AGENTS.md files before manually removing the obsolete policy from rustx.toml."
    )
}

pub(super) fn has_obsolete_tools(document: &toml_edit::DocumentMut) -> bool {
    let Some(agent) = document
        .get("agent")
        .and_then(toml_edit::Item::as_table_like)
    else {
        return false;
    };
    agent.contains_key("plugins")
        || agent
            .get("tools")
            .and_then(toml_edit::Item::as_table_like)
            .is_some_and(|tools| {
                ["builtin", "derived", "codemode"]
                    .iter()
                    .any(|key| tools.contains_key(key))
            })
}

pub(super) fn has_removed_context(document: &toml_edit::DocumentMut) -> bool {
    document.as_table().contains_key("context")
}

pub(super) fn parse_runtime_layer(bytes: &[u8]) -> Result<RuntimeLayer, RuntimeLayerParseFailure> {
    if let Ok(text) = std::str::from_utf8(bytes)
        && let Ok(document) = text.parse::<toml_edit::DocumentMut>()
    {
        if let Some(key) = removed_policy(&document) {
            return Err(RuntimeLayerParseFailure::RemovedPolicy(key));
        }
        if has_removed_context(&document) {
            return Err(RuntimeLayerParseFailure::RemovedContext);
        }
        if has_obsolete_tools(&document) {
            return Err(RuntimeLayerParseFailure::ObsoleteTools);
        }
    }
    crate::toml_authoring::parse_detailed(bytes).map_err(RuntimeLayerParseFailure::Invalid)
}

type Origins = BTreeMap<String, Origin>;

#[cfg(test)]
#[path = "authoring_cfg3_tests.rs"]
mod cfg3_tests;
fn replace_origin(origins: &mut Origins, path: &str, origin: &Origin) {
    origins.retain(|old, _| old != path && !old.starts_with(&format!("{path}.")));
    origins.insert(path.into(), origin.clone());
}
fn replace<T>(
    target: &mut Option<T>,
    layer: Option<T>,
    path: &str,
    origin: &Origin,
    origins: &mut Origins,
) {
    if let Some(value) = layer {
        *target = Some(value);
        replace_origin(origins, path, origin);
    }
}
fn named<K: Ord + std::fmt::Display, V>(
    target: &mut Option<BTreeMap<K, V>>,
    layer: Option<BTreeMap<K, V>>,
    path: &str,
    origin: &Origin,
    origins: &mut Origins,
) {
    if let Some(layer) = layer {
        let target = target.get_or_insert_default();
        for (name, entry) in layer {
            replace_origin(origins, &format!("{path}.{name}"), origin);
            target.insert(name, entry);
        }
    }
}
macro_rules! partial {
    ($name:ident { $($field:ident: $ty:ty),* $(,)? }) => {
        #[derive(Debug, Clone, Default, PartialEq, Deserialize, Serialize, schemars::JsonSchema)]
        #[serde(deny_unknown_fields)]
        pub struct $name { $(#[serde(default, skip_serializing_if = "Option::is_none")]
            pub $field: Option<$ty>),* }
    };
}
/// The authored environment map of one document: literal Tool environment
/// values keyed by identity. It exists only inside native authority.
pub type AuthoredEnvironment = BTreeMap<String, String>;
/// The redacted wire projection of the same map: the identities a document
/// authors, in native order, and never their literal values.
///
/// A literal Tool environment value is a secret-bearing authored payload on
/// exactly the same terms as a Provider literal credential and an MCP literal
/// `env`/`headers` entry. A presentation needs to know that an identity exists,
/// which document authors it and what its provenance is; it never needs the
/// lower-authority literal in order to author a new override. Projecting the
/// identities alone makes the leak structurally impossible rather than a rule
/// each surface has to remember.
pub type EnvironmentIdentities = Vec<String>;
#[derive(Debug, Clone, PartialEq, Deserialize, Serialize, schemars::JsonSchema)]
#[serde(
    deny_unknown_fields,
    bound(deserialize = "P: Deserialize<'de>, E: Deserialize<'de>")
)]
pub struct RuntimeLayer<P = crate::model::authoring::Provider, E = AuthoredEnvironment> {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub providers: Option<BTreeMap<String, P>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub plugin_packages: Option<super::plugin_resources::PluginPackageLayers>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub hooks: Option<Vec<crate::runtime::hooks::HookRule>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub hook_grants: Option<Vec<crate::runtime::hooks::WorkspaceHookGrant>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub phase_budget_seconds: Option<BTreeMap<rustx_types::hooks::HookPhase, Seconds>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub models: Option<BTreeMap<String, crate::model::authoring::Model>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub app_server: Option<super::app_server_policy::AppServerPolicy>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub agent_id: Option<crate::runtime::identity::AgentId>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub approval_mode: Option<crate::runtime::ApprovalMode>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub agent: Option<AgentProfileLayer>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model_timeout_policy: Option<TimeoutLayer>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tool_deadline_policy: Option<ToolDeadlineLayer>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mcp_startup_policy: Option<McpStartupPolicyLayer>,
    /// Tool environment entries. Native authoring holds the literal values
    /// ([`AuthoredEnvironment`]); every projection that leaves native authority
    /// holds the identities alone ([`EnvironmentIdentities`]), because a
    /// literal Tool environment value is a secret on the same terms as a
    /// Provider credential.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub environment: Option<E>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub subagents: Option<SubagentsLayer>,
}
impl<P, E> Default for RuntimeLayer<P, E> {
    fn default() -> Self {
        Self {
            providers: None,
            plugin_packages: None,
            hooks: None,
            hook_grants: None,
            phase_budget_seconds: None,
            models: None,
            app_server: None,
            agent_id: None,
            approval_mode: None,
            agent: None,
            model_timeout_policy: None,
            tool_deadline_policy: None,
            mcp_startup_policy: None,
            environment: None,
            subagents: None,
        }
    }
}
impl<P, E> RuntimeLayer<P, E> {
    /// Project this layer into another representation of its two secret-bearing
    /// members. Every wire projection goes through here, so the redaction of a
    /// Provider credential and of an environment literal is one decision made
    /// in one place rather than per call site.
    pub fn project<Q, F>(
        self,
        mut provider: impl FnMut(P) -> Q,
        environment: impl FnOnce(E) -> F,
    ) -> RuntimeLayer<Q, F> {
        RuntimeLayer {
            hooks: None,
            hook_grants: None,
            phase_budget_seconds: self.phase_budget_seconds,
            providers: self.providers.map(|values| {
                values
                    .into_iter()
                    .map(|(id, value)| (id, provider(value)))
                    .collect()
            }),
            models: self.models,
            plugin_packages: self.plugin_packages,
            app_server: self.app_server,
            agent_id: self.agent_id,
            approval_mode: self.approval_mode,
            agent: self.agent,
            model_timeout_policy: self.model_timeout_policy,
            tool_deadline_policy: self.tool_deadline_policy,
            mcp_startup_policy: self.mcp_startup_policy,
            environment: self.environment.map(environment),
            subagents: self.subagents,
        }
    }
}
#[derive(Debug, Clone, Default, PartialEq, Deserialize, Serialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct McpStartupPolicyLayer {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schemars(range(min = 0.001))]
    pub wait_timeout_seconds: Option<Seconds>,
}
partial!(AgentProfileLayer {
    description: String, model: ModelLayer,
    tools: ToolsLayer,
    context: ContextLayer,
    agents: Vec<crate::runtime::subagent::SubagentName>,
    workflows: Vec<crate::runtime::workflow::WorkflowId>
});
partial!(ToolsLayer {
    mode: crate::capabilities::selection::CodeMode,
    native: BTreeMap<String, crate::capabilities::selection::SourceExposure>,
    sources: BTreeMap<crate::capabilities::ToolSourceId, crate::capabilities::selection::SourcePolicyDocument>
});
partial!(ContextLayer {
    time: crate::extensions::TimePreference
});
impl ToolsLayer {
    #[must_use]
    pub fn resolve(self) -> crate::capabilities::selection::ToolSelectionDocument {
        crate::capabilities::selection::ToolSelectionDocument {
            mode: self.mode.unwrap_or_default(),
            native: self.native.unwrap_or_default(),
            sources: self.sources.unwrap_or_default(),
        }
    }
}
#[derive(Debug, Clone, Default, PartialEq, Deserialize, Serialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ModelLayer {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model: Option<ModelRef>,
    /// The selected Model Profile; the Model's `default_profile` when omitted.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub profile: Option<ModelProfileId>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub request_params: Option<AuthoredRequestParams>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_output_tokens: Option<ModelOutput>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub auxiliary: Option<AuxiliaryModelAuthoring>,
}
partial!(TimeoutLayer {
    response_start_timeout_seconds: Seconds,
    stream_idle_timeout_seconds: Seconds
});
partial!(ToolDeadlineLayer {
    hard_deadline_seconds: Seconds,
    idle_liveness_seconds: IdleLiveness
});
partial!(SubagentsLayer {
    max_concurrent: usize
});

#[derive(Debug, Clone, PartialEq, Deserialize, Serialize, schemars::JsonSchema)]
#[serde(tag = "mode", rename_all = "snake_case", deny_unknown_fields)]
pub enum ModelOutput {
    CatalogDefault {},
    Limit { tokens: u32 },
}
impl ModelOutput {
    fn resolve(self) -> Option<u32> {
        match self {
            Self::CatalogDefault {} => None,
            Self::Limit { tokens } => Some(tokens),
        }
    }
}
#[derive(Debug, Clone, PartialEq, Deserialize, Serialize, schemars::JsonSchema)]
#[serde(tag = "mode", rename_all = "snake_case", deny_unknown_fields)]
pub enum IdleLiveness {
    Disabled {},
    Window { seconds: Seconds },
}
impl IdleLiveness {
    fn resolve(self) -> Option<Seconds> {
        match self {
            Self::Disabled {} => None,
            Self::Window { seconds } => Some(seconds),
        }
    }
}
#[derive(Debug, Clone, PartialEq, Deserialize, Serialize, schemars::JsonSchema)]
#[serde(tag = "mode", rename_all = "snake_case", deny_unknown_fields)]
pub enum AuxiliaryProfileAuthoring {
    Lowest {},
    ModelDefault {},
    Explicit { id: ModelProfileId },
}
impl Default for AuxiliaryProfileAuthoring {
    fn default() -> Self {
        Self::Lowest {}
    }
}
impl AuxiliaryProfileAuthoring {
    fn resolve(self) -> crate::model::AuxiliaryProfileSelection {
        match self {
            Self::Lowest {} => crate::model::AuxiliaryProfileSelection::Lowest,
            Self::ModelDefault {} => crate::model::AuxiliaryProfileSelection::ModelDefault,
            Self::Explicit { id } => crate::model::AuxiliaryProfileSelection::Explicit { id },
        }
    }
    fn from_policy(policy: &crate::model::AuxiliaryProfileSelection) -> Self {
        match policy {
            crate::model::AuxiliaryProfileSelection::Lowest => Self::Lowest {},
            crate::model::AuxiliaryProfileSelection::ModelDefault => Self::ModelDefault {},
            crate::model::AuxiliaryProfileSelection::Explicit { id } => {
                Self::Explicit { id: id.clone() }
            }
        }
    }
}

#[derive(Debug, Clone, PartialEq, Deserialize, Serialize, schemars::JsonSchema)]
#[serde(tag = "mode", rename_all = "snake_case", deny_unknown_fields)]
pub enum AuxiliaryModelAuthoring {
    Session {
        #[serde(default)]
        profile: AuxiliaryProfileAuthoring,
        #[serde(default)]
        request_params: AuthoredRequestParams,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        max_output_tokens: Option<ModelOutput>,
    },
    Explicit {
        model: ModelRef,
        #[serde(default)]
        profile: AuxiliaryProfileAuthoring,
        #[serde(default)]
        request_params: AuthoredRequestParams,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        max_output_tokens: Option<ModelOutput>,
    },
}
impl AuxiliaryModelAuthoring {
    fn resolve(self) -> AuxiliaryModelPolicy {
        match self {
            Self::Session {
                profile,
                request_params,
                max_output_tokens,
            } => AuxiliaryModelPolicy::Session {
                profile: profile.resolve(),
                request_params: request_params.0,
                max_output_tokens: max_output_tokens.and_then(ModelOutput::resolve),
            },
            Self::Explicit {
                model,
                profile,
                request_params,
                max_output_tokens,
            } => AuxiliaryModelPolicy::Explicit {
                model,
                profile: profile.resolve(),
                request_params: request_params.0,
                max_output_tokens: max_output_tokens.and_then(ModelOutput::resolve),
            },
        }
    }
    fn from_policy(policy: &AuxiliaryModelPolicy) -> Self {
        match policy {
            AuxiliaryModelPolicy::Session {
                profile,
                request_params,
                max_output_tokens,
            } => Self::Session {
                profile: AuxiliaryProfileAuthoring::from_policy(profile),
                request_params: AuthoredRequestParams(request_params.clone()),
                max_output_tokens: max_output_tokens.map(|tokens| ModelOutput::Limit { tokens }),
            },
            AuxiliaryModelPolicy::Explicit {
                model,
                profile,
                request_params,
                max_output_tokens,
            } => Self::Explicit {
                model: model.clone(),
                profile: AuxiliaryProfileAuthoring::from_policy(profile),
                request_params: AuthoredRequestParams(request_params.clone()),
                max_output_tokens: max_output_tokens.map(|tokens| ModelOutput::Limit { tokens }),
            },
        }
    }
}

/// Secret-field presence is retained even for empty tables, so project authority
/// cannot be widened by replacing an authored empty table with a default map.
#[derive(Debug, Clone, PartialEq, Deserialize, Serialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct McpAuthoring {
    /// HTTP authentication. Never contains a raw credential.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub auth: Option<crate::mcp_oauth::McpAuth>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sensitive_env: Option<BTreeMap<String, crate::credentials::EnvironmentReference>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sensitive_headers: Option<BTreeMap<String, crate::credentials::EnvironmentReference>>,
    #[serde(rename = "type", default)]
    pub transport_type: Option<McpTransportType>,
    #[serde(default)]
    pub url: Option<String>,
    #[serde(default)]
    pub headers: BTreeMap<String, String>,
    #[serde(default)]
    pub command: Option<String>,
    #[serde(default)]
    pub args: Vec<String>,
    #[serde(default)]
    pub env: BTreeMap<String, String>,
    #[serde(default)]
    pub cwd: Option<PathBuf>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub permissions: Option<crate::runtime::permission::ResourcePermissionSet>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub tools: BTreeMap<String, crate::local_runtime::config::McpToolPermissionDocument>,
}
impl McpAuthoring {
    pub(super) fn resolve(self) -> McpServerDocument {
        McpServerDocument {
            auth: self.auth,
            oauth_home: None,
            description: self.description,
            client_owned: false,
            workspace_source: false,
            sensitive_env: self.sensitive_env.unwrap_or_default(),
            sensitive_headers: self.sensitive_headers.unwrap_or_default(),
            transport_type: self.transport_type,
            url: self.url,
            headers: self.headers,
            command: self.command,
            args: self.args,
            env: self.env,
            cwd: self.cwd,
            permissions: self.permissions,
            tools: self.tools,
        }
    }
}

macro_rules! replace_units {
    ($target:ident, $layer:ident, $prefix:expr, $origin:ident, $origins:ident; $($field:ident),* $(,)?) => {
        $(replace(&mut $target.$field, $layer.$field,
            &format!("{}{}", $prefix, stringify!($field)), $origin, $origins);)*
    };
}

impl AgentProfileLayer {
    fn overlay(&mut self, layer: Self, origin: &Origin, origins: &mut Origins) {
        replace_units!(self, layer, "agent.", origin, origins;
            description, model, agents
        );
        if let Some(ids) = layer.workflows {
            let target = self.workflows.get_or_insert_default();
            if matches!(origin, Origin::Session { .. }) {
                target.clear();
            }
            let lower = target.len();
            for id in ids {
                if !target[..lower].contains(&id) {
                    target.push(id);
                }
            }
            origins.insert("agent.workflows".into(), origin.clone());
        }
        if let Some(mut tools) = layer.tools {
            let target = self.tools.get_or_insert_default();
            if matches!(origin, Origin::Workspace { .. }) {
                use crate::capabilities::selection::SourceExposure::Disabled;
                if let (Some(user), Some(project)) = (&target.native, &mut tools.native) {
                    project.retain(|id, _| user.get(id) != Some(&Disabled));
                }
                if let (Some(user), Some(project)) = (&target.sources, &mut tools.sources) {
                    project.retain(|id, _| {
                        user.get(id)
                            .is_none_or(|source| source.exposure != Disabled)
                    });
                }
            }
            replace_units!(target, tools, "agent.tools.", origin, origins; mode);
            named(
                &mut target.native,
                tools.native,
                "agent.tools.native",
                origin,
                origins,
            );
            named(
                &mut target.sources,
                tools.sources,
                "agent.tools.sources",
                origin,
                origins,
            );
        }
        if let Some(context) = layer.context {
            let target = self.context.get_or_insert_default();
            replace_units!(target, context, "agent.context.", origin, origins; time);
        }
    }
}
macro_rules! apply {
    ($layer:ident, $target:ident, $($field:ident),* $(,)?) => { $(if let Some(value) = $layer.$field { $target.$field = value; })* }
}
#[allow(
    clippy::ref_option,
    reason = "serde serialize_with requires a reference to the field type"
)]
pub(super) fn serialize_profile_model<S: serde::Serializer>(
    model: &Option<SessionModelConfig>,
    serializer: S,
) -> Result<S::Ok, S::Error> {
    model
        .as_ref()
        .map(|model| ModelLayer {
            model: Some(model.model.clone()),
            profile: model.profile.clone(),
            request_params: Some(AuthoredRequestParams(model.request_params.clone())),
            max_output_tokens: model
                .max_output_tokens
                .map(|tokens| ModelOutput::Limit { tokens }),
            auxiliary: Some(AuxiliaryModelAuthoring::from_policy(&model.auxiliary)),
        })
        .serialize(serializer)
}

pub(super) fn deserialize_profile_model<'de, D: serde::Deserializer<'de>>(
    deserializer: D,
) -> Result<Option<SessionModelConfig>, D::Error> {
    ModelLayer::deserialize(deserializer)?
        .resolve()
        .map(Some)
        .map_err(serde::de::Error::custom)
}
impl ModelLayer {
    /// Resolve authored whole-state model fields.
    /// # Errors
    /// A primary model must be authored.
    pub fn resolve(self) -> Result<SessionModelConfig, String> {
        let mut model = SessionModelConfig::of(self.model.ok_or("missing model.model")?);
        model.profile = self.profile;
        model.max_output_tokens = self.max_output_tokens.and_then(ModelOutput::resolve);
        model.request_params = self.request_params.unwrap_or_default().0;
        if let Some(auxiliary) = self.auxiliary {
            model.auxiliary = auxiliary.resolve();
        }
        Ok(model)
    }
}
impl RuntimeLayer {
    /// Default provenance is native metadata, not a serialization/merge pass.
    pub fn record_default_origins(config: &CurrentRuntimeConfig, origins: &mut Origins) {
        fn map(
            origins: &mut Origins,
            prefix: &str,
            names: impl Iterator<Item = impl std::fmt::Display>,
        ) {
            let mut empty = true;
            for name in names {
                empty = false;
                origins
                    .entry(format!("{prefix}.{name}"))
                    .or_insert(Origin::Builtin);
            }
            if empty {
                origins.entry(prefix.into()).or_insert(Origin::Builtin);
            }
        }
        for path in [
            "agent_id",
            "approval_mode",
            "agent.tools",
            "agent.tools.native",
            "agent.tools.mode",
            "agent.model.model",
            "agent.model.profile",
            "agent.model.request_params",
            "agent.model.max_output_tokens",
            "agent.model.auxiliary",
            "model_timeout_policy.response_start_timeout_seconds",
            "model_timeout_policy.stream_idle_timeout_seconds",
            "tool_deadline_policy.hard_deadline_seconds",
            "tool_deadline_policy.idle_liveness_seconds",
            "mcp_startup_policy.wait_timeout_seconds",
            "agent.context.time",
            "subagents.max_concurrent",
            "agent.agents",
            "agent.workflows",
        ] {
            let mut parent = path;
            let mut owner = Origin::Builtin;
            while let Some((container, _)) = parent.rsplit_once('.') {
                if let Some(origin) = origins.get(container) {
                    owner = origin.clone();
                    break;
                }
                parent = container;
            }
            origins.entry(path.into()).or_insert(owner);
        }
        map(origins, "environment", config.environment.keys());
        map(origins, "plugin_packages", config.plugin_packages.keys());
        map(origins, "mcp_servers", config.mcp_servers.keys());
    }

    pub fn overlay(&mut self, mut layer: Self, origin: &Origin, origins: &mut Origins) {
        if matches!(origin, Origin::Workspace { .. }) {
            use crate::runtime::ApprovalMode::{Automatic, FullAccess, Plan};
            let ceiling = self.approval_mode.unwrap_or_default();
            if matches!(
                (ceiling, layer.approval_mode),
                (Plan, Some(Automatic | FullAccess)) | (Automatic, Some(FullAccess))
            ) {
                layer.approval_mode = None;
            }
        }
        replace_units!(self, layer, "", origin, origins;
            agent_id, approval_mode, hook_grants, phase_budget_seconds, mcp_startup_policy, subagents
        );
        if let Some(timeout) = layer.model_timeout_policy {
            let target = self.model_timeout_policy.get_or_insert_default();
            replace_units!(target, timeout, "model_timeout_policy.", origin, origins;
                response_start_timeout_seconds, stream_idle_timeout_seconds);
        }
        if let Some(deadline) = layer.tool_deadline_policy {
            let target = self.tool_deadline_policy.get_or_insert_default();
            replace_units!(target, deadline, "tool_deadline_policy.", origin, origins;
                hard_deadline_seconds, idle_liveness_seconds);
        }
        if let Some(rules) = layer.hooks {
            let destination = self.hooks.get_or_insert_default();
            for mut rule in rules {
                rule.workspace = !matches!(origin, Origin::User { .. });
                rule.document = match origin {
                    Origin::Workspace { document, .. } | Origin::User { document, .. } => {
                        Some(document.clone())
                    }
                    _ => None,
                };
                let scope = if rule.workspace { "workspace" } else { "user" };
                origins.insert(format!("hooks.{scope}.{}", rule.id), origin.clone());
                destination.push(rule);
            }
        }
        named(
            &mut self.providers,
            layer.providers,
            "providers",
            origin,
            origins,
        );
        named(&mut self.models, layer.models, "models", origin, origins);
        named(
            &mut self.plugin_packages,
            layer.plugin_packages,
            "plugin_packages",
            origin,
            origins,
        );
        if let Some(agent) = layer.agent {
            self.agent
                .get_or_insert_default()
                .overlay(agent, origin, origins);
        }
        named(
            &mut self.environment,
            layer.environment,
            "environment",
            origin,
            origins,
        );
    }
    /// Resolve the winning semantic units with their domain defaults.
    ///
    /// A root model is a composition fact: a partial document may leave it to
    /// another scope, so it may be absent here and
    /// [`CurrentRuntimeConfig::validate`] requires it.
    /// # Errors
    /// Rejects invalid runtime policy.
    pub fn resolve(self) -> Result<CurrentRuntimeConfig, String> {
        let mut config = CurrentRuntimeConfig::defaults(
            self.agent
                .as_ref()
                .and_then(|agent| agent.model.clone())
                .filter(|model| model.model.is_some())
                .map(ModelLayer::resolve)
                .transpose()?,
        );
        apply!(
            self,
            config,
            agent_id,
            approval_mode,
            environment,
            hooks,
            hook_grants,
            phase_budget_seconds,
            plugin_packages
        );
        let mut grants = std::collections::BTreeSet::new();
        for grant in &config.hook_grants {
            grant.validate()?;
            if !grants.insert((&grant.workspace, &grant.rule_id)) {
                return Err("duplicate Workspace hook grant".into());
            }
        }
        let mut ids = std::collections::BTreeSet::new();
        for rule in &config.hooks {
            rule.validate()?;
            if !ids.insert((rule.workspace, &rule.id)) {
                return Err("duplicate hook id in the same scope".into());
            }
        }
        if config
            .phase_budget_seconds
            .values()
            .any(|budget| budget.duration().is_zero() || budget.as_millis() > i64::MAX as u64)
        {
            return Err(
                "phase_budget_seconds must contain positive, finite hook phase wait budgets".into(),
            );
        }
        if let Some(layer) = self.agent {
            let mut profile = config.agent;
            apply!(layer, profile, description, agents, workflows);
            if let Some(tools) = layer.tools {
                profile.tools = tools.resolve();
            }
            if let Some(time) = layer.context.and_then(|context| context.time) {
                profile.extensions.time = time;
            }
            config.agent = profile;
        }
        if let Some(layer) = self.model_timeout_policy {
            let mut policy = config.model_timeout_policy;
            apply!(
                layer,
                policy,
                response_start_timeout_seconds,
                stream_idle_timeout_seconds
            );
            config.model_timeout_policy = policy;
        }
        if let Some(layer) = self.tool_deadline_policy {
            let mut policy = config.tool_deadline_policy;
            apply!(layer, policy, hard_deadline_seconds);
            if let Some(idle) = layer.idle_liveness_seconds {
                policy.idle_liveness_seconds = idle.resolve();
            }
            config.tool_deadline_policy = policy;
        }
        if let Some(layer) = self.mcp_startup_policy {
            let mut policy = config.mcp_startup_policy;
            apply!(layer, policy, wait_timeout_seconds);
            config.mcp_startup_policy = policy;
        }
        if let Some(layer) = self.subagents {
            let mut subagents = config.subagents;
            apply!(layer, subagents, max_concurrent);
            config.subagents = subagents;
        }
        Ok(config)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn layer(text: &str) -> RuntimeLayer {
        crate::toml_authoring::parse(text.as_bytes()).unwrap()
    }
    fn resolve(lower: &str, upper: &str) -> (CurrentRuntimeConfig, Origins) {
        let mut merged = layer(lower);
        let mut origins = Origins::new();
        merged.overlay(
            layer(upper),
            &Origin::Workspace {
                document: "rustx.toml".into(),
                base: "/workspace".into(),
            },
            &mut origins,
        );
        (merged.resolve().unwrap(), origins)
    }
    const LOWER: &str = r#"[tool_deadline_policy]
[tool_deadline_policy.idle_liveness_seconds]
mode = "window"
seconds = 0.1

[agent]
[agent.model]
model = "p/m"
profile = "custom"

[agent.model.max_output_tokens]
mode = "limit"
tokens = 512

[agent.context.time]
timezone = "Asia/Shanghai"
"#;
    #[test]
    fn omission_inherits_and_each_domain_can_explicitly_reset() {
        let (inherited, _) = resolve(LOWER, "");
        assert_eq!(
            inherited.initial_model().clone().profile.unwrap().as_str(),
            "custom"
        );
        assert_eq!(
            inherited.initial_model().clone().max_output_tokens,
            Some(512)
        );
        assert_eq!(
            inherited.tool_deadline_policy.idle_liveness_seconds,
            Some(Seconds::from_millis(100))
        );
        let (reset, origins) = resolve(
            LOWER,
            r#"[tool_deadline_policy]
[tool_deadline_policy.idle_liveness_seconds]
mode = "disabled"

[agent]
[agent.model]
model = "p/m"

[agent.model.max_output_tokens]
mode = "catalog_default"

[agent.context.time]
timezone = "UTC"
"#,
        );
        assert_eq!(reset.initial_model().clone().profile, None);
        assert_eq!(reset.initial_model().clone().max_output_tokens, None);
        assert_eq!(reset.tool_deadline_policy.idle_liveness_seconds, None);
        assert_eq!(
            reset.agent.extensions.time.timezone.unwrap(),
            chrono_tz::UTC
        );
        for field in [
            "agent.model",
            "tool_deadline_policy.idle_liveness_seconds",
            "agent.context.time",
        ] {
            assert!(matches!(origins[field], Origin::Workspace { .. }));
        }
    }
    #[test]
    fn concrete_replacements_and_profile_names_do_not_collide_with_reset_modes() {
        let (config, _) = resolve(
            LOWER,
            r#"[tool_deadline_policy]
[tool_deadline_policy.idle_liveness_seconds]
mode = "window"
seconds = 0.2

[agent]
[agent.model]
model = "p/m"
profile = "catalog_default"

[agent.model.max_output_tokens]
mode = "limit"
tokens = 1024
"#,
        );
        assert_eq!(
            config.initial_model().clone().profile.unwrap().as_str(),
            "catalog_default"
        );
        assert_eq!(config.initial_model().clone().max_output_tokens, Some(1024));
        assert_eq!(
            config.tool_deadline_policy.idle_liveness_seconds,
            Some(Seconds::from_millis(200))
        );
    }
    #[test]
    fn strict_unknown_and_malformed_layers_fail_completely() {
        for text in [
            "typo = true",
            "approvalMode = 'policy'",
            "[agent]\n[agent.model]\nmodel = \"p/m\"\nrequest_params_json = '{}'\n",
            "[agent]\n[agent.model]\nmodel = \"p/m\"\n\n[agent.model.reasoning_profile]\nmode = \"profile\"\nname = \"hidden\"\n",
            "[agent]\n[agent.model]\nmodel = \"p/m\"\nreasoning_profile = \"hidden\"\n",
            "[agent]\n[agent.model]\nmodel = \"p/m\"\nprofile = \"two words\"\n",
            "[agent]\n[agent.model]\nmodel = \"p/m\"\n[agent.model.request_params]\ntemperature = 0.7\n",
            "[agent.model]\nmodel = 'p/m'\n[unterminated",
            "[agent.model]\nmodel = 'p/m'\nmodel = 'p/other'",
        ] {
            assert!(
                crate::toml_authoring::parse::<RuntimeLayer>(text.as_bytes()).is_err(),
                "{text}"
            );
        }
    }
    #[test]
    fn both_scopes_author_runtime_policies_but_process_bindings_are_not_config() {
        for text in ["approval_mode = 'plan'"] {
            for workspace in [false, true] {
                super::super::configuration::capture::parse_layer(
                    std::path::Path::new("rustx.toml"),
                    text.as_bytes(),
                    workspace,
                )
                .unwrap();
            }
        }
        for text in [
            "native_tools = {}",
            "mcp_tool_policies = {}",
            "[native_tools.bash]\nexecution = 'background_only'",
            "[mcp_tool_policies.docs]\nexecution = 'foreground_only'",
        ] {
            for workspace in [false, true] {
                assert!(
                    super::super::configuration::capture::parse_layer(
                        std::path::Path::new("rustx.toml"),
                        text.as_bytes(),
                        workspace,
                    )
                    .is_err(),
                    "obsolete execution authoring must fail: {text}"
                );
            }
        }
        for text in [
            "models = 'models.toml'",
            "runtime_root = '/tmp/state'",
            "[mcp_servers.source]\nsensitive_env = {}",
        ] {
            for workspace in [false, true] {
                assert!(
                    super::super::configuration::capture::parse_layer(
                        std::path::Path::new("rustx.toml"),
                        text.as_bytes(),
                        workspace
                    )
                    .is_err(),
                    "{text}"
                );
            }
        }
    }

    const SELECTION: &str = r#"[agent.model]
model = "p/m"
profile = "fast"
request_params = '{"future":{"nested":[1,"text",{"new":true},null]},"text":"x","flag":false,"temperature":0.7}'
[agent.model.auxiliary]
mode = "explicit"
model = "p/s"
profile = { mode = "explicit", id = "summary" }
request_params = '''
{"vendor": ["text", [1, 2], {"arbitrary": "yes", "unset": null}]}
'''
[agent.model.auxiliary.max_output_tokens]
mode = "limit"
tokens = 256
"#;

    #[test]
    fn root_and_named_selections_write_json_strings_and_reread_exactly() {
        let config = layer(SELECTION).resolve().unwrap();
        let model = config.initial_model().clone();
        assert_eq!(model.profile.as_ref().unwrap().as_str(), "fast");
        assert_eq!(
            model.request_params["future"]["nested"][3],
            serde_json::Value::Null
        );
        let crate::model::session::AuxiliaryModelPolicy::Explicit {
            model: auxiliary_model,
            profile,
            request_params,
            max_output_tokens,
        } = &model.auxiliary
        else {
            panic!("expected explicit auxiliary");
        };
        assert_eq!(auxiliary_model.as_str(), "p/s");
        assert_eq!(
            profile,
            &crate::model::AuxiliaryProfileSelection::Explicit {
                id: crate::model::catalog::ModelProfileId::parse("summary").unwrap(),
            }
        );
        assert_eq!(*max_output_tokens, Some(256));
        assert_eq!(
            request_params["vendor"][2]["unset"],
            serde_json::Value::Null
        );
        let written = crate::toml_authoring::write(&config.agent).unwrap();
        let table = written.parse::<toml::Table>().unwrap();
        assert!(table["model"]["request_params"].is_str(), "{written}");
        assert!(
            table["model"]["auxiliary"]["request_params"].is_str(),
            "{written}"
        );
        assert_eq!(table["model"]["profile"].as_str(), Some("fast"));
        let again: super::super::config::AgentProfileDocument =
            crate::toml_authoring::parse(written.as_bytes()).unwrap();
        assert_eq!(config.agent, again);
        let document = layer(SELECTION);
        let written = crate::toml_authoring::write(&document).unwrap();
        assert_eq!(layer(&written), document);
        assert!(
            written.parse::<toml::Table>().unwrap()["agent"]["model"]["request_params"].is_str()
        );
        let json = serde_json::to_value(&config.agent).unwrap();
        assert_eq!(json["model"]["profile"], "fast");
        assert_eq!(
            json["model"]["auxiliary"]["request_params"]["vendor"][2]["unset"],
            serde_json::Value::Null
        );
        assert_eq!(
            serde_json::from_value::<super::super::config::AgentProfileDocument>(json).unwrap(),
            config.agent
        );
    }

    #[test]
    fn selection_json_formatting_does_not_change_semantics() {
        let reformatted = SELECTION.replace(
            r#"'{"future":{"nested":[1,"text",{"new":true},null]},"text":"x","flag":false,"temperature":0.7}'"#,
            "'''\n{ \"temperature\": 0.7, \"flag\": false,\n  \"text\": \"x\", \"future\": { \"nested\": [1, \"text\", {\"new\": true}, null] } }\n'''",
        );
        assert_ne!(reformatted, SELECTION);
        assert_eq!(
            layer(&reformatted).resolve().unwrap(),
            layer(SELECTION).resolve().unwrap()
        );
    }

    #[test]
    fn invalid_selection_params_report_their_field_without_values() {
        for (prefix, path) in [
            ("[agent.model]\nmodel = 'p/m'", "agent.model.request_params"),
            (
                "[agent.model]\nmodel = 'p/m'\n[agent.model.auxiliary]\nmode = 'explicit'\nmodel = 'p/s'",
                "agent.model.auxiliary.request_params",
            ),
            (
                "[agent.model]\nmodel = 'p/m'\n[agent.model.auxiliary]\nmode = 'explicit'\nmodel = 'p/t'",
                "agent.model.auxiliary.request_params",
            ),
        ] {
            for (json, reason) in [
                (
                    "{\"SECRET_VALUE\":1,\"SECRET_VALUE\":2}",
                    "repeats a JSON object key",
                ),
                ("{broken SECRET_VALUE", "is not valid JSON"),
                ("[\"SECRET_VALUE\"]", "must encode a JSON object"),
                ("null", "must encode a JSON object"),
                (
                    "{\"SECRET_VALUE\":9007199254740993}",
                    "has a JSON number that is not exactly representable",
                ),
            ] {
                let text = format!("{prefix}\nrequest_params = '{json}'\n");
                let error =
                    crate::toml_authoring::parse::<RuntimeLayer>(text.as_bytes()).unwrap_err();
                assert!(error.contains(&format!("{path} {reason}")), "{error}");
                assert!(!error.contains("SECRET_VALUE"), "{error}");
                assert!(!error.contains("9007199254740993"), "{error}");
                let named = text.replace("agent.model", "model");
                let error = crate::toml_authoring::parse::<
                    super::super::config::NamedAgentProfileDocument,
                >(named.as_bytes())
                .unwrap_err();
                assert!(
                    error.contains(path.strip_prefix("agent.").unwrap()),
                    "{error}"
                );
            }
            let text = format!("{prefix}\nrequest_params = {{temperature = 0.7}}\n");
            let error = crate::toml_authoring::parse::<RuntimeLayer>(text.as_bytes()).unwrap_err();
            assert!(
                error.contains(&format!("{path} must be a JSON-encoded string")),
                "{error}"
            );
        }
    }
}
