use super::{PluginBoundary, PluginDiagnostic, PluginDiagnosticCode};
use rustx_declarations::plugins::valid_plugin_name;
use serde::{Deserialize, Serialize, de::DeserializeOwned};
use serde_json::{Map, Value};

pub(crate) const MANIFEST_PATH: &str = "plugin.json";
pub(crate) const MANIFEST_SCHEMA: &str =
    "https://agent-plugins.org/schemas/1.0.0/plugin.schema.json";

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PluginManifest {
    pub schema: String,
    pub(crate) rustx: super::extensions::Declarations,
    pub name: String,
    pub version: Option<String>,
    pub description: Option<String>,
    pub author: Option<PluginAuthor>,
    pub homepage: Option<String>,
    pub repository: Option<String>,
    pub license: Option<String>,
    pub keywords: Option<Vec<String>>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PluginAuthor {
    #[serde(
        default,
        deserialize_with = "present",
        skip_serializing_if = "Option::is_none"
    )]
    pub name: Option<String>,
    #[serde(
        default,
        deserialize_with = "present",
        skip_serializing_if = "Option::is_none"
    )]
    pub email: Option<String>,
    #[serde(
        default,
        deserialize_with = "present",
        skip_serializing_if = "Option::is_none"
    )]
    pub url: Option<String>,
}

pub(super) fn present<'de, D: serde::Deserializer<'de>, T: Deserialize<'de>>(
    deserializer: D,
) -> Result<Option<T>, D::Error> {
    T::deserialize(deserializer).map(Some)
}

pub(super) fn manifest_diagnostic(code: PluginDiagnosticCode, message: &str) -> PluginDiagnostic {
    PluginDiagnostic::new(PluginBoundary::Manifest, code, MANIFEST_PATH, message)
}

fn optional<T: DeserializeOwned>(
    fields: &mut Map<String, Value>,
    field: &str,
) -> Result<Option<T>, PluginDiagnostic> {
    fields
        .remove(field)
        .map(serde_json::from_value)
        .transpose()
        .map_err(|_| {
            manifest_diagnostic(
                PluginDiagnosticCode::Invalid,
                "Manifest field has an invalid type or shape",
            )
            .at_field(field)
        })
}

pub(crate) fn parse_manifest(
    bytes: &[u8],
    diagnostics: &mut Vec<PluginDiagnostic>,
) -> Result<PluginManifest, PluginDiagnostic> {
    let mut fields: Map<String, Value> = serde_json::from_slice(bytes).map_err(|_| {
        manifest_diagnostic(
            PluginDiagnosticCode::Invalid,
            "Manifest must be a JSON object",
        )
    })?;
    let extensions = fields.remove("extensions");
    let rustx = extensions
        .as_ref()
        .and_then(|v| v.get("rustx"))
        .map(|v| serde_json::from_value(v.clone()))
        .transpose();
    if rustx.is_err() || extensions.is_some_and(|value| !value.is_object()) {
        diagnostics.push(
            manifest_diagnostic(
                PluginDiagnosticCode::IgnoredExtensions,
                "Invalid plugin extensions were ignored",
            )
            .at_field("extensions"),
        );
    }
    let schema = optional::<String>(&mut fields, "$schema")?
        .filter(|schema| schema == MANIFEST_SCHEMA)
        .ok_or_else(|| {
            manifest_diagnostic(
                PluginDiagnosticCode::Invalid,
                "Missing or unsupported plugin schema",
            )
            .at_field("$schema")
        })?;
    let name = optional::<String>(&mut fields, "name")?
        .filter(|name| valid_plugin_name(name))
        .ok_or_else(|| {
            manifest_diagnostic(
                PluginDiagnosticCode::Invalid,
                "Missing or invalid plugin name",
            )
            .at_field("name")
        })?;
    let manifest = PluginManifest {
        rustx: rustx.unwrap_or_default().unwrap_or_default(),
        schema,
        name,
        version: optional(&mut fields, "version")?,
        description: optional(&mut fields, "description")?,
        author: optional(&mut fields, "author")?,
        homepage: optional(&mut fields, "homepage")?,
        repository: optional(&mut fields, "repository")?,
        license: optional(&mut fields, "license")?,
        keywords: optional(&mut fields, "keywords")?,
    };
    for field in fields.keys() {
        diagnostics.push(
            manifest_diagnostic(
                PluginDiagnosticCode::UnknownField,
                "Unknown manifest field was ignored",
            )
            .at_field(field),
        );
    }
    Ok(manifest)
}
