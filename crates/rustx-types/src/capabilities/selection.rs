//! Agent source policy and exact executable tool identities.

use std::collections::BTreeSet;

use serde::de::{MapAccess, Visitor, value::MapAccessDeserializer};
use serde::{Deserialize, Deserializer, Serialize};

use super::source::ToolSourceId;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, schemars::JsonSchema, strum::EnumString)]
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

/// One authored Agent policy. A higher layer replaces this value as a unit.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct SourcePolicyDocument {
    pub exposure: SourceExposure,
    pub selection: SourceToolSelection,
}

impl<'de> Deserialize<'de> for SourcePolicyDocument {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        #[derive(Deserialize)]
        #[serde(deny_unknown_fields)]
        struct Fields {
            exposure: SourceExposure,
            selection: SourceToolSelection,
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
                } = Fields::deserialize(MapAccessDeserializer::new(map))?;
                Ok(SourcePolicyDocument {
                    exposure,
                    selection,
                })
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
