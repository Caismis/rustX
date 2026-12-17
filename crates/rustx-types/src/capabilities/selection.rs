//! Agent source policy and exact executable tool identities.

use std::collections::{BTreeMap, BTreeSet};

use serde::de::{MapAccess, Visitor, value::MapAccessDeserializer};
use serde::{Deserialize, Deserializer, Serialize};

use super::source::ToolSourceId;

/// Global projection is applied after composing the principal's dependencies.
#[derive(
    Debug,
    Clone,
    Copy,
    Default,
    PartialEq,
    Eq,
    PartialOrd,
    Ord,
    Serialize,
    Deserialize,
    schemars::JsonSchema,
)]
#[serde(rename_all = "snake_case")]
pub enum CodeMode {
    Direct,
    #[default]
    Hybrid,
    CodeOnly,
}

/// A preference cannot enable or disable its owning group.
#[derive(
    Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize, schemars::JsonSchema,
)]
#[serde(rename_all = "snake_case")]
pub enum ToolExposure {
    Direct,
    CodeMode,
}

impl From<ToolExposure> for SourceExposure {
    fn from(value: ToolExposure) -> Self {
        match value {
            ToolExposure::Direct => Self::Direct,
            ToolExposure::CodeMode => Self::CodeMode,
        }
    }
}

#[derive(
    Debug,
    Clone,
    Copy,
    PartialEq,
    Eq,
    PartialOrd,
    Ord,
    Serialize,
    schemars::JsonSchema,
    strum::EnumString,
)]
#[serde(rename_all = "snake_case")]
#[strum(serialize_all = "snake_case")]
pub enum SourceExposure {
    Disabled,
    Direct,
    CodeMode,
}

impl<'de> Deserialize<'de> for SourceExposure {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let exposure = String::deserialize(deserializer)?;
        exposure.parse().map_err(|_| {
            serde::de::Error::unknown_variant(&exposure, &["disabled", "direct", "code_mode"])
        })
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(default, deny_unknown_fields)]
pub struct AgentContextDocument {
    pub time: TimePreference,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(default, deny_unknown_fields)]
pub struct TimePreference {
    pub enabled: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    #[schemars(with = "Option<String>")]
    pub timezone: Option<chrono_tz::Tz>,
}

pub const NATIVE_GROUPS: [&str; 3] = ["todo", "goal", "scheduler"];

/// Complete tool selection shared by Root, Named and Workflow Agents.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(default, deny_unknown_fields)]
pub struct ToolSelectionDocument {
    pub mode: CodeMode,
    pub native: BTreeMap<String, SourceExposure>,
    pub sources: BTreeMap<ToolSourceId, SourcePolicyDocument>,
}

/// The nine independently configurable tools. All other native names have a separate owner.
pub const BUILTIN_TOOL_NAMES: [&str; 9] = [
    "read",
    "write",
    "edit",
    "grep",
    "find",
    "ls",
    "bash",
    "ask_user_question",
    "present",
];

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum SourceDemand {
    None,
    Lazy,
    Prepare,
}

/// Native ownership and route decisions are frozen together. An unavailable route
/// remains inspectable without authorizing discovery or invocation.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum ToolOwner {
    Builtin,
    Todo,
    Goal,
    Scheduler,
    Jobs,
    Agents,
    McpResources,
    Source,
    Hosted,
    Workflow,
    CodeMode,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum RouteStatus {
    Allowed,
    Disabled,
    OutOfScope,
    MissingDependency,
    CodeModeOff,
    HiddenByOnly,
    ScriptOnly,
    Unresolved,
    Pending,
    UnmatchedOverride,
    WrapperRecursion,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ToolRoute {
    pub owner: ToolOwner,
    /// None denotes an inherited or automatic value. Absent builtins are disabled.
    pub configured: Option<SourceExposure>,
    pub direct: RouteStatus,
    pub script: RouteStatus,
}

impl ToolRoute {
    #[must_use]
    pub fn blocked(
        owner: ToolOwner,
        configured: Option<SourceExposure>,
        reason: RouteStatus,
    ) -> Self {
        Self {
            owner,
            configured,
            direct: reason,
            script: reason,
        }
    }

    /// Apply the global mode only after scope, dependencies and selection.
    #[must_use]
    pub fn project(
        owner: ToolOwner,
        configured: Option<SourceExposure>,
        exposure: SourceExposure,
        mode: CodeMode,
    ) -> Self {
        use RouteStatus::{Allowed, CodeModeOff, Disabled, HiddenByOnly, ScriptOnly};
        if exposure == SourceExposure::Disabled {
            return Self::blocked(owner, configured, Disabled);
        }
        if owner == ToolOwner::CodeMode {
            return if mode == CodeMode::Direct {
                Self::blocked(owner, configured, CodeModeOff)
            } else {
                Self {
                    owner,
                    configured,
                    direct: Allowed,
                    script: RouteStatus::WrapperRecursion,
                }
            };
        }
        let direct = match (mode, exposure) {
            (CodeMode::CodeOnly, _) => HiddenByOnly,
            (CodeMode::Direct, SourceExposure::CodeMode) => CodeModeOff,
            (_, SourceExposure::CodeMode) => ScriptOnly,
            _ => Allowed,
        };
        Self {
            owner,
            configured,
            direct,
            script: if mode == CodeMode::Direct {
                CodeModeOff
            } else {
                Allowed
            },
        }
    }

    #[must_use]
    pub fn reachable(self) -> bool {
        self.direct == RouteStatus::Allowed || self.script == RouteStatus::Allowed
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct SourceRoutes {
    /// Inherited exposure for raw names without an exact override.
    pub exposure: SourceExposure,
    pub demand: SourceDemand,
    /// Pending represents an admitted namespace that has not bound a catalog yet.
    pub status: RouteStatus,
    /// Namespace admission is separate from direct preparation demand.
    pub script: RouteStatus,
    /// Keys are raw server tool names. Missing All overrides are inactive records.
    pub tools: BTreeMap<String, ToolRoute>,
    pub resources: ToolRoute,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ToolRouteProjection {
    pub native: BTreeMap<String, ToolRoute>,
    /// Hosted and Workflow tools retain their registration owner's identity.
    pub registered: BTreeMap<crate::runtime::identity::ToolId, ToolRoute>,
    pub sources: BTreeMap<ToolSourceId, SourceRoutes>,
}

impl ToolRouteProjection {
    pub fn resource_sources(&self, script: bool) -> impl Iterator<Item = &ToolSourceId> {
        self.sources.iter().filter_map(move |(id, source)| {
            let status = if script {
                source.resources.script
            } else {
                source.resources.direct
            };
            (status == RouteStatus::Allowed).then_some(id)
        })
    }

    pub fn script_sources(&self) -> impl Iterator<Item = &ToolSourceId> {
        self.sources.iter().filter_map(|(id, source)| {
            matches!(source.script, RouteStatus::Allowed | RouteStatus::Pending).then_some(id)
        })
    }

    pub fn admitted_sources(&self) -> impl Iterator<Item = &ToolSourceId> {
        self.sources.iter().filter_map(|(id, source)| {
            matches!(source.status, RouteStatus::Allowed | RouteStatus::Pending).then_some(id)
        })
    }
}

impl ToolSelectionDocument {
    /// Preparation precedes global hiding. Managed Python needs a prepared environment
    /// even when only the script directory uses the source.
    #[must_use]
    pub fn demand(&self, source: &ToolSourceId) -> SourceDemand {
        let Some(policy) = self.sources.get(source) else {
            return SourceDemand::None;
        };
        let resources = matches!(source, ToolSourceId::Mcp(_)) && policy.allows_resources();
        if policy.demands(SourceExposure::Direct)
            || (resources && policy.exposure == SourceExposure::Direct)
        {
            SourceDemand::Prepare
        } else if self.mode != CodeMode::Direct
            && (policy.demands(SourceExposure::CodeMode) || resources)
        {
            match source {
                ToolSourceId::Mcp(_) => SourceDemand::Lazy,
                ToolSourceId::ManagedPython(_) => SourceDemand::Prepare,
            }
        } else {
            SourceDemand::None
        }
    }

    pub fn preparation_sources(&self) -> impl Iterator<Item = &ToolSourceId> {
        self.sources
            .keys()
            .filter(|source| self.demand(source) == SourceDemand::Prepare)
    }

    #[must_use]
    pub fn native_route(&self, key: &str, owner: ToolOwner) -> ToolRoute {
        let configured = self.native.get(key).copied();
        ToolRoute::project(
            owner,
            configured,
            configured.unwrap_or(SourceExposure::Disabled),
            self.mode,
        )
    }

    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.native
            .values()
            .all(|value| *value == SourceExposure::Disabled)
            && self.sources.values().all(|policy| !policy.is_enabled())
    }

    /// # Errors
    /// Reject member names of atomic groups, automatic controls and runtime protocols.
    pub fn validate_spelling(&self) -> Result<(), String> {
        for name in self.native.keys() {
            if !BUILTIN_TOOL_NAMES.contains(&name.as_str())
                && !NATIVE_GROUPS.contains(&name.as_str())
            {
                return Err(format!(
                    "{name:?} is not a selectable native tool. Select todo, goal or scheduler by group in tools.native. Controls are composed automatically"
                ));
            }
        }
        for policy in self.sources.values() {
            policy.validate()?;
        }
        Ok(())
    }

    /// # Errors
    /// Delegation has no child owner, even as an exposure preference.
    pub fn validate_child(&self) -> Result<(), String> {
        self.validate_spelling()?;
        if self.native.contains_key("goal") || self.native.contains_key("scheduler") {
            return Err("Goal and Scheduler require the Root Agent".into());
        }
        Ok(())
    }
}

/// One authored Agent policy. A higher layer replaces this value as a unit.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Serialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct SourcePolicyDocument {
    pub exposure: SourceExposure,
    pub selection: SourceToolSelection,
    /// Explicit resource access remains independent of subsequent tool edits.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub resources: Option<bool>,
    /// A paused source remembers its script restriction across sessions.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub resume_code_mode: bool,
    #[serde(default, skip_serializing_if = "std::collections::BTreeSet::is_empty")]
    pub resume_code_tools: std::collections::BTreeSet<String>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub tool_exposure: BTreeMap<String, SourceExposure>,
}

impl<'de> Deserialize<'de> for SourcePolicyDocument {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        #[derive(Deserialize)]
        #[serde(deny_unknown_fields)]
        struct Fields {
            exposure: SourceExposure,
            selection: SourceToolSelection,
            resources: Option<bool>,
            #[serde(default)]
            resume_code_mode: bool,
            #[serde(default)]
            resume_code_tools: std::collections::BTreeSet<String>,
            #[serde(default)]
            tool_exposure: BTreeMap<String, SourceExposure>,
        }

        struct PolicyVisitor;

        impl<'de> Visitor<'de> for PolicyVisitor {
            type Value = SourcePolicyDocument;

            fn expecting(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
                formatter.write_str("a source policy object with exposure and selection")
            }

            fn visit_map<A: MapAccess<'de>>(self, map: A) -> Result<Self::Value, A::Error> {
                let Fields {
                    exposure,
                    selection,
                    resources,
                    resume_code_mode,
                    resume_code_tools,
                    tool_exposure,
                } = Fields::deserialize(MapAccessDeserializer::new(map))?;
                let policy = SourcePolicyDocument {
                    exposure,
                    selection,
                    resources,
                    resume_code_mode,
                    resume_code_tools,
                    tool_exposure,
                };
                policy.validate().map_err(serde::de::Error::custom)?;
                Ok(policy)
            }
        }

        deserializer.deserialize_map(PolicyVisitor)
    }
}

impl SourcePolicyDocument {
    pub const DIRECT_ALL: Self = Self::direct(SourceToolSelection::All);

    #[must_use]
    pub const fn direct(selection: SourceToolSelection) -> Self {
        Self {
            exposure: SourceExposure::Direct,
            selection,
            resources: None,
            resume_code_mode: false,
            resume_code_tools: std::collections::BTreeSet::new(),
            tool_exposure: BTreeMap::new(),
        }
    }

    /// # Errors
    /// An override is an exact raw name inside this grant, never an additional grant.
    pub fn validate(&self) -> Result<(), String> {
        for name in self.tool_exposure.keys() {
            if name.is_empty() || !self.selection.contains(name) {
                return Err(format!(
                    "tool_exposure key {name:?} must name a selected Tool"
                ));
            }
        }
        Ok(())
    }

    pub fn restrict_to_code(&mut self) {
        if self.is_enabled() {
            self.exposure = SourceExposure::CodeMode;
            for value in self.tool_exposure.values_mut() {
                if *value == SourceExposure::Direct {
                    *value = SourceExposure::CodeMode;
                }
            }
        }
    }

    #[must_use]
    pub fn allows_resources(&self) -> bool {
        self.is_enabled()
            && self
                .resources
                .unwrap_or(self.selection == SourceToolSelection::All)
    }

    #[must_use]
    pub fn exposure_for(&self, raw_name: &str) -> SourceExposure {
        if !self.is_enabled() || !self.selection.contains(raw_name) {
            return SourceExposure::Disabled;
        }
        self.tool_exposure
            .get(raw_name)
            .copied()
            .unwrap_or(self.exposure)
    }

    /// Direct All must inspect the catalog even if every known name is overridden.
    #[must_use]
    pub fn demands(&self, exposure: SourceExposure) -> bool {
        self.is_enabled()
            && match &self.selection {
                SourceToolSelection::All => {
                    self.exposure == exposure
                        || self.tool_exposure.values().any(|value| *value == exposure)
                }
                SourceToolSelection::Exact(names) => names
                    .as_slice()
                    .iter()
                    .any(|name| self.exposure_for(name) == exposure),
            }
    }

    #[must_use]
    pub const fn is_enabled(&self) -> bool {
        !matches!(self.exposure, SourceExposure::Disabled)
    }
}

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub struct ExactSourceToolNames(Vec<String>);

impl ExactSourceToolNames {
    #[must_use]
    pub fn as_slice(&self) -> &[String] {
        &self.0
    }
}

/// Source-wide authority or a nonempty set of original tool names.
#[derive(
    Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize, schemars::JsonSchema,
)]
#[serde(try_from = "AuthoredSourceSelection", into = "AuthoredSourceSelection")]
#[schemars(with = "AuthoredSourceSelection")]
pub enum SourceToolSelection {
    All,
    Exact(ExactSourceToolNames),
}

impl SourceToolSelection {
    #[must_use]
    pub fn contains(&self, raw_name: &str) -> bool {
        match self {
            Self::All => true,
            Self::Exact(names) => names.as_slice().iter().any(|name| name == raw_name),
        }
    }

    /// # Errors
    /// Rejects an empty selection, empty names, and duplicate names.
    pub fn exact(names: Vec<String>) -> Result<Self, String> {
        if names.is_empty() {
            return Err("source selection must be nonempty; use exposure = \"disabled\" to disable the source".into());
        }
        let mut seen = BTreeSet::new();
        for name in &names {
            if name.is_empty() {
                return Err("exact Tool names must be nonempty".into());
            }
            if !seen.insert(name) {
                return Err(format!("duplicate exact Tool name {name:?}"));
            }
        }
        Ok(Self::Exact(ExactSourceToolNames(names)))
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(untagged)]
enum AuthoredSourceSelection {
    All(AllTools),
    Exact(
        #[schemars(length(min = 1), inner(length(min = 1)), extend("uniqueItems" = true))]
        Vec<String>,
    ),
}

#[derive(Debug, Clone, Serialize, schemars::JsonSchema)]
#[serde(rename_all = "snake_case")]
enum AllTools {
    All,
}

impl<'de> Deserialize<'de> for AllTools {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        match String::deserialize(deserializer)?.as_str() {
            "all" => Ok(Self::All),
            _ => Err(serde::de::Error::custom("expected the literal \"all\"")),
        }
    }
}

impl TryFrom<AuthoredSourceSelection> for SourceToolSelection {
    type Error = String;

    fn try_from(selection: AuthoredSourceSelection) -> Result<Self, Self::Error> {
        match selection {
            AuthoredSourceSelection::All(AllTools::All) => Ok(Self::All),
            AuthoredSourceSelection::Exact(names) => Self::exact(names),
        }
    }
}

impl From<SourceToolSelection> for AuthoredSourceSelection {
    fn from(selection: SourceToolSelection) -> Self {
        match selection {
            SourceToolSelection::All => Self::All(AllTools::All),
            SourceToolSelection::Exact(names) => Self::Exact(names.0),
        }
    }
}

/// One exact executable identity, used by Workflow Tool leaves and allowlists.
/// Source-wide Agent capability selection cannot be authored in this type.
#[derive(
    Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize, schemars::JsonSchema,
)]
#[serde(tag = "origin", rename_all = "snake_case", deny_unknown_fields)]
pub enum ExactToolSelector {
    Builtin {
        name: String,
    },
    Source {
        source_id: ToolSourceId,
        name: String,
    },
}
impl ExactToolSelector {
    #[must_use]
    pub fn canonical(&self) -> String {
        match self {
            Self::Builtin { name } => format!("builtin:{name}"),
            Self::Source { source_id, name } => format!("source:{source_id}/{name}"),
        }
    }
    #[must_use]
    pub const fn source(&self) -> Option<&ToolSourceId> {
        match self {
            Self::Builtin { .. } => None,
            Self::Source { source_id, .. } => Some(source_id),
        }
    }
}
impl std::fmt::Display for ExactToolSelector {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.canonical())
    }
}
