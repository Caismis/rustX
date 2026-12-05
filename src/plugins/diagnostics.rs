use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum PluginBoundary {
    Manifest,
    Skills,
    Mcp,
    Skill { directory: String },
    Server { raw_server: String },
    PackagePath,
    Binding,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum PluginDiagnosticCode {
    Invalid,
    UnknownField,
    IgnoredExtensions,
    UnsupportedTransport,
    Unavailable,
    Disabled,
    NamespaceCollision,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum PluginSeverity {
    Error,
    Warning,
    Notice,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema)]
pub struct PluginDiagnostic {
    pub boundary: PluginBoundary,
    pub code: PluginDiagnosticCode,
    pub severity: PluginSeverity,
    pub relative_location: String,
    pub field: Option<String>,
    pub message: String,
}

impl PluginDiagnostic {
    pub(crate) fn new(
        boundary: PluginBoundary,
        code: PluginDiagnosticCode,
        location: impl Into<String>,
        message: impl Into<String>,
    ) -> Self {
        let severity = match code {
            PluginDiagnosticCode::Invalid | PluginDiagnosticCode::Unavailable => {
                PluginSeverity::Error
            }
            PluginDiagnosticCode::UnknownField
            | PluginDiagnosticCode::IgnoredExtensions
            | PluginDiagnosticCode::NamespaceCollision => PluginSeverity::Warning,
            PluginDiagnosticCode::Disabled | PluginDiagnosticCode::UnsupportedTransport => {
                PluginSeverity::Notice
            }
        };
        Self {
            boundary,
            code,
            severity,
            relative_location: location.into(),
            field: None,
            message: message.into(),
        }
    }

    pub(crate) fn skipped_link(path: &std::path::Path) -> Self {
        let path = path.to_string_lossy();
        let location = match path.char_indices().nth(512) {
            Some((at, _)) => format!("{}…", &path[..at]),
            None => path.into_owned(),
        };
        Self::new(
            PluginBoundary::PackagePath,
            PluginDiagnosticCode::Invalid,
            location,
            "Skipped a broken link or a link outside the plugin package",
        )
    }

    pub(crate) fn at_field(mut self, field: &str) -> Self {
        self.field = Some(field.chars().take(128).collect());
        self
    }
}
