//! Portable identities for Agent Plugins authoring and provenance.
use serde::{Deserialize, Serialize};

/// A host binding slot or immediate installation directory name.
#[derive(
    Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize, schemars::JsonSchema,
)]
#[serde(try_from = "String", into = "String")]
#[schemars(with = "String")]
pub struct PluginBindingKey(String);

impl PluginBindingKey {
    #[must_use]
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl TryFrom<String> for PluginBindingKey {
    type Error = &'static str;

    fn try_from(value: String) -> Result<Self, Self::Error> {
        if value.is_empty()
            || value.len() > 255
            || matches!(value.as_str(), "." | "..")
            || value.to_ascii_lowercase().starts_with(".rustx-")
            || value.contains(['/', '\\'])
            || value.chars().any(char::is_control)
        {
            return Err("plugin binding must be one non-reserved filename component");
        }
        Ok(Self(value))
    }
}

impl std::fmt::Display for PluginBindingKey {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str(self.as_str())
    }
}

impl From<PluginBindingKey> for String {
    fn from(key: PluginBindingKey) -> Self {
        key.0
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
    Hash,
    Serialize,
    Deserialize,
    schemars::JsonSchema,
)]
#[serde(rename_all = "snake_case")]
pub enum PluginSourceScope {
    User,
    Workspace,
}

/// Stable physical source identity, independent of manifest metadata and Sessions.
#[derive(
    Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize, schemars::JsonSchema,
)]
#[serde(deny_unknown_fields)]
pub struct PluginSourceId {
    pub scope: PluginSourceScope,
    pub authority: String,
    pub binding: PluginBindingKey,
}

#[derive(
    Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize, schemars::JsonSchema,
)]
#[serde(
    tag = "kind",
    content = "version",
    rename_all = "snake_case",
    deny_unknown_fields
)]
pub enum PluginRelease {
    Version(String),
    Unversioned,
}

impl From<Option<String>> for PluginRelease {
    fn from(version: Option<String>) -> Self {
        version.map_or(Self::Unversioned, Self::Version)
    }
}

/// Exact release selection at an authorized source.
#[derive(
    Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize, schemars::JsonSchema,
)]
#[serde(deny_unknown_fields)]
pub struct PluginRef {
    pub source: PluginSourceId,
    pub name: String,
    pub release: PluginRelease,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub refresh: Option<String>,
}

#[derive(
    Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize, schemars::JsonSchema,
)]
#[serde(deny_unknown_fields)]
pub struct PluginProvenance {
    pub binding: PluginBindingKey,
    pub reference: PluginRef,
}

#[must_use]
pub fn valid_plugin_name(name: &str) -> bool {
    let alphanumeric = |byte: &u8| byte.is_ascii_lowercase() || byte.is_ascii_digit();
    let bytes = name.as_bytes();
    bytes.len() <= 64
        && bytes.first().is_some_and(alphanumeric)
        && bytes.last().is_some_and(alphanumeric)
        && bytes
            .iter()
            .all(|byte| alphanumeric(byte) || matches!(byte, b'-' | b'.'))
        && !name.contains("--")
        && !name.contains("..")
}
