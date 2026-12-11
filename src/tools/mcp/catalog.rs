//! A finite complete management inventory on one native connection owner.
//! This is discovery only: no tools/call or resource-content shortcut exists.
use super::{McpError, McpServerRuntime};
use serde::{Deserialize, Serialize};
use std::sync::atomic::Ordering;

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct McpIcon {
    pub src: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mime_type: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sizes: Option<Vec<String>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub theme: Option<McpIconTheme>,
}

#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(rename_all = "lowercase")]
pub enum McpIconTheme {
    Light,
    Dark,
}

#[derive(Debug, Default, Clone, PartialEq, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct McpServerDisplay {
    pub name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub icons: Vec<McpIcon>,
}

impl McpServerDisplay {
    pub(super) fn from_peer(
        info: &rmcp::model::Implementation,
        credentials: &crate::credentials::SourceCredentials,
    ) -> Self {
        let mut title = display_text(info.title.as_deref());
        let mut icons = display_icons(info.icons.as_deref());
        omit_sensitive_display(&mut title, &mut icons, credentials);
        let name = display_text(Some(&info.name))
            .filter(|name| credentials.redact(name) == *name)
            .unwrap_or_default();
        Self { name, title, icons }
    }
}

pub(super) fn display_text(text: Option<&str>) -> Option<String> {
    text.filter(|text| text.len() <= 1024).map(str::to_owned)
}

pub(super) fn display_icons(icons: Option<&[rmcp::model::Icon]>) -> Vec<McpIcon> {
    use rmcp::model::IconTheme;
    icons
        .unwrap_or_default()
        .iter()
        .filter(|icon| {
            icon.src.len() <= 4096
                && icon.mime_type.as_ref().is_none_or(|mime| mime.len() <= 128)
                && icon.sizes.as_ref().is_none_or(|sizes| {
                    sizes.len() <= 8 && sizes.iter().all(|size| size.len() <= 32)
                })
        })
        .take(4)
        .map(|icon| McpIcon {
            src: icon.src.clone(),
            mime_type: icon.mime_type.clone(),
            sizes: icon.sizes.clone(),
            theme: icon.theme.as_ref().and_then(|theme| match theme {
                IconTheme::Light => Some(McpIconTheme::Light),
                IconTheme::Dark => Some(McpIconTheme::Dark),
                _ => None,
            }),
        })
        .collect()
}

pub(super) fn omit_sensitive_display(
    title: &mut Option<String>,
    icons: &mut Vec<McpIcon>,
    credentials: &crate::credentials::SourceCredentials,
) {
    if title
        .as_ref()
        .is_some_and(|title| credentials.redact(title) != *title)
    {
        *title = None;
    }
    let safe = |text: &str| credentials.redact(text) == text;
    icons.retain(|icon| {
        safe(&icon.src)
            && icon.mime_type.as_deref().is_none_or(safe)
            && icon
                .sizes
                .as_ref()
                .is_none_or(|sizes| sizes.iter().all(|size| safe(size)))
    });
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum CatalogKind {
    Tools,
    Resources,
    Templates,
}
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ResourceDescriptor {
    pub uri: String,
    pub name: String,
    pub description: Option<String>,
    pub mime_type: Option<String>,
}
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct TemplateDescriptor {
    pub uri_template: String,
    pub name: String,
    pub description: Option<String>,
    pub mime_type: Option<String>,
}
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct CatalogPage {
    pub capabilities: super::McpNegotiatedCapabilities,
    pub kind: CatalogKind,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub server: Option<McpServerDisplay>,
    pub tools: Vec<super::CanonicalMcpTool>,
    pub resources: Vec<ResourceDescriptor>,
    pub templates: Vec<TemplateDescriptor>,
}
impl McpServerRuntime {
    #[allow(clippy::too_many_lines)] // Each native inventory kind has one explicit projection and shared bounds.
    pub(crate) async fn catalog_inventory(
        &self,
        kind: CatalogKind,
    ) -> Result<CatalogPage, McpError> {
        if kind == CatalogKind::Tools {
            return tools_inventory(self.discover().await?, &self.credentials);
        }
        let _gate = self.call_gate.read().await;
        if self.closed.load(Ordering::Acquire) || self.unusable_reason().is_some() {
            return Err(McpError::Discovery("MCP connection unavailable".into()));
        }
        let mut page = CatalogPage {
            capabilities: self.capabilities,
            kind,
            server: Some(self.server_display.clone()),
            tools: Vec::new(),
            resources: Vec::new(),
            templates: Vec::new(),
        };
        let mut cursor = None;
        let mut seen = std::collections::BTreeSet::new();
        loop {
            let mut parameters = rmcp::model::PaginatedRequestParams::default();
            parameters.cursor = cursor;
            let params = Some(parameters);
            let next;
            match kind {
                CatalogKind::Resources if self.capabilities.resources => {
                    let result = self.peer.list_resources(params).await.map_err(|_| {
                        McpError::Discovery("MCP resource catalog unavailable".into())
                    })?;
                    next = result.next_cursor;
                    page.resources
                        .extend(
                            result
                                .resources
                                .into_iter()
                                .map(|resource| ResourceDescriptor {
                                    uri: resource.uri,
                                    name: resource.name,
                                    description: resource.description,
                                    mime_type: resource.mime_type,
                                }),
                        );
                }
                CatalogKind::Templates if self.capabilities.resources => {
                    let result = self
                        .peer
                        .list_resource_templates(params)
                        .await
                        .map_err(|_| {
                            McpError::Discovery("MCP template catalog unavailable".into())
                        })?;
                    next = result.next_cursor;
                    page.templates
                        .extend(result.resource_templates.into_iter().map(|resource| {
                            TemplateDescriptor {
                                uri_template: resource.uri_template,
                                name: resource.name,
                                description: resource.description,
                                mime_type: resource.mime_type,
                            }
                        }));
                }
                _ => {
                    return Err(McpError::Unsupported(
                        "MCP catalog capability unavailable".into(),
                    ));
                }
            }
            if page.tools.len() + page.resources.len() + page.templates.len() > 128
                || !rustx_bounded_file::json_fits(&page, 65_536)
                || self.unusable_reason().is_some()
            {
                return Err(McpError::Discovery(
                    "MCP inventory exceeds bounds or connection unavailable".into(),
                ));
            }
            let Some(next) = next else { break };
            if next.len() > 4096 || seen.len() >= 32 || !seen.insert(next.clone()) {
                return Err(McpError::Discovery(
                    "MCP inventory pagination exceeds bounds or does not advance".into(),
                ));
            }
            cursor = Some(next);
        }
        project_catalog(&mut page, &self.credentials)?;
        if !rustx_bounded_file::json_fits(&page, 65_536) {
            return Err(McpError::Discovery(
                "redacted MCP inventory exceeds bounds".into(),
            ));
        }
        Ok(page)
    }
}
pub(crate) fn tools_inventory(
    discovery: super::McpDiscoveryOutcome,
    credentials: &crate::credentials::SourceCredentials,
) -> Result<CatalogPage, McpError> {
    if !discovery.capabilities.tools {
        return Err(McpError::Unsupported(
            "MCP catalog capability unavailable".into(),
        ));
    }
    let mut page = CatalogPage {
        capabilities: discovery.capabilities,
        kind: CatalogKind::Tools,
        server: Some(discovery.server),
        tools: discovery.tools,
        resources: Vec::new(),
        templates: Vec::new(),
    };
    project_catalog(&mut page, credentials)?;
    if !rustx_bounded_file::json_fits(&page, 65_536) {
        return Err(McpError::Discovery("MCP inventory exceeds bounds".into()));
    }
    Ok(page)
}

// Preserve the diagnostic surface's credential projection.
fn project_catalog(
    page: &mut CatalogPage,
    credentials: &crate::credentials::SourceCredentials,
) -> Result<(), McpError> {
    for tool in &mut page.tools {
        tool.name = credentials.redact(&tool.name);
        tool.description = credentials.redact(&tool.description);
        super::diagnostics::redact_schema(&mut tool.input_schema, credentials);
        if let Some(schema) = &mut tool.output_schema {
            super::diagnostics::redact_schema(schema, credentials);
        }
        super::diagnostics::check_tool_client_grants(tool, credentials)?;
    }
    for resource in &mut page.resources {
        resource.uri = credentials.redact(&resource.uri);
        resource.name = credentials.redact(&resource.name);
        redact_optional(&mut resource.description, credentials);
        redact_optional(&mut resource.mime_type, credentials);
    }
    for template in &mut page.templates {
        template.uri_template = credentials.redact(&template.uri_template);
        template.name = credentials.redact(&template.name);
        redact_optional(&mut template.description, credentials);
        redact_optional(&mut template.mime_type, credentials);
    }
    Ok(())
}
fn redact_optional(
    value: &mut Option<String>,
    credentials: &crate::credentials::SourceCredentials,
) {
    if let Some(value) = value {
        *value = credentials.redact(value);
    }
}
#[cfg(test)]
mod tests {
    #[test]
    fn catalog_inventory_projection_preserves_schema_grammar_and_redacts_peer_data() {
        use crate::credentials::{CredentialSnapshot, EnvironmentReference, SourceCredentials};
        use crate::tools::mcp::{CanonicalMcpTool, McpNegotiatedCapabilities};
        use serde_json::json;

        let mut credentials = SourceCredentials {
            client_owned: true,
            templates: std::collections::BTreeMap::from([
                (
                    "TOKEN".into(),
                    EnvironmentReference::from_name("TOKEN".into()),
                ),
                (
                    "NUMBER".into(),
                    EnvironmentReference::from_name("NUMBER".into()),
                ),
            ]),
            ..Default::default()
        };
        credentials.capture(CredentialSnapshot::new([
            ("TOKEN".into(), "object".into()),
            ("NUMBER".into(), "10".into()),
        ]));
        credentials.resolve().unwrap();
        let schema = json!({
            "type": "object", "maxItems": 10,
            "properties": {
                "object-key": {
                    "type": ["object", "null"],
                    "description": "object", "const": "object",
                    "default": {"type": "object"},
                    "x-extension": {"type": "object"}
                },
                "malformed": {"type": ["object", "object"]}
            }
        });
        let tool = CanonicalMcpTool {
            name: "inventory".into(),
            description: "object".into(),
            title: None,
            icons: Vec::new(),
            input_schema: schema,
            output_schema: Some(json!({"type": ["object", "null"]})),
        };
        let mut page = super::CatalogPage {
            capabilities: McpNegotiatedCapabilities {
                tools: true,
                resources: false,
            },
            kind: super::CatalogKind::Tools,
            server: None,
            tools: vec![tool],
            resources: vec![],
            templates: vec![],
        };
        super::project_catalog(&mut page, &credentials).unwrap();
        let tool = &page.tools[0];
        assert_eq!(tool.name, "inventory");
        assert_eq!(tool.description, "<redacted>");
        assert_eq!(tool.input_schema["type"], json!("object"));
        assert_eq!(tool.input_schema["maxItems"], json!(10));
        let property = &tool.input_schema["properties"]["<redacted>-key"];
        assert_eq!(property["type"], json!(["object", "null"]));
        assert_eq!(property["description"], json!("<redacted>"));
        assert_eq!(property["const"], json!("<redacted>"));
        assert_eq!(property["default"]["type"], json!("<redacted>"));
        assert_eq!(property["x-extension"]["type"], json!("<redacted>"));
        assert_eq!(
            tool.input_schema["properties"]["malformed"]["type"],
            json!(["<redacted>", "<redacted>"])
        );
        assert_eq!(
            tool.output_schema.as_ref().unwrap()["type"],
            json!(["object", "null"])
        );

        // Numeric peer data is not rewritten, so Client grants still block it.
        page.tools[0].input_schema = json!({"type": "object", "const": 10});
        assert!(matches!(
            super::project_catalog(&mut page, &credentials),
            Err(super::McpError::Configuration(_))
        ));

        // Host literal credentials use the same peer-data redaction without
        // applying the Client-only declaration refusal.
        let host = SourceCredentials {
            literal_redactions: vec![crate::model::catalog::ResolvedCredential::new("object")],
            ..Default::default()
        };
        page.tools[0].input_schema = json!({"type": "object", "const": "object"});
        super::project_catalog(&mut page, &host).unwrap();
        assert_eq!(
            page.tools[0].input_schema,
            json!({"type": "object", "const": "<redacted>"})
        );
    }

    #[test]
    fn catalog_inventory_projection_preserves_public_keywords_but_redacts_names_and_data() {
        use crate::credentials::{CredentialSnapshot, EnvironmentReference, SourceCredentials};
        use crate::tools::mcp::{CanonicalMcpTool, McpNegotiatedCapabilities};
        use serde_json::json;

        let mut credentials = SourceCredentials {
            client_owned: true,
            templates: std::collections::BTreeMap::from([(
                "TOKEN".into(),
                EnvironmentReference::from_name("TOKEN".into()),
            )]),
            ..Default::default()
        };
        credentials.capture(CredentialSnapshot::new([("TOKEN".into(), "type".into())]));
        credentials.resolve().unwrap();
        let mut page = super::CatalogPage {
            capabilities: McpNegotiatedCapabilities {
                tools: true,
                resources: false,
            },
            kind: super::CatalogKind::Tools,
            server: None,
            tools: vec![CanonicalMcpTool {
                name: "inventory".into(),
                description: String::new(),
                title: None,
                icons: Vec::new(),
                input_schema: json!({
                    "type": "object",
                    "properties": {"type": {"type": "string", "const": "type", "default": {"type": "type"}}},
                    "x-type": {"type": "type"}
                }),
                output_schema: Some(json!({"type": ["object", "null"]})),
            }],
            resources: vec![],
            templates: vec![],
        };
        super::project_catalog(&mut page, &credentials).unwrap();
        assert_eq!(
            page.tools[0].input_schema,
            json!({
                "type": "object",
                "properties": {"<redacted>": {"type": "string", "const": "<redacted>", "default": {"<redacted>": "<redacted>"}}},
                "x-<redacted>": {"<redacted>": "<redacted>"}
            })
        );
        assert_eq!(
            page.tools[0].output_schema.as_ref().unwrap()["type"],
            json!(["object", "null"])
        );
    }

    #[test]
    fn catalog_inventory_projection_respects_schema_dialect_and_scope() {
        use crate::credentials::{CredentialSnapshot, EnvironmentReference, SourceCredentials};
        use crate::tools::mcp::{CanonicalMcpTool, McpNegotiatedCapabilities};
        use serde_json::json;

        let mut credentials = SourceCredentials {
            client_owned: true,
            templates: std::collections::BTreeMap::from([
                (
                    "TOKEN".into(),
                    EnvironmentReference::from_name("TOKEN".into()),
                ),
                (
                    "DRAFT".into(),
                    EnvironmentReference::from_name("DRAFT".into()),
                ),
            ]),
            ..Default::default()
        };
        credentials.capture(CredentialSnapshot::new([
            ("TOKEN".into(), "object".into()),
            ("DRAFT".into(), "2020".into()),
        ]));
        credentials.resolve().unwrap();
        let mut page = super::CatalogPage {
            capabilities: McpNegotiatedCapabilities {
                tools: true,
                resources: false,
            },
            kind: super::CatalogKind::Tools,
            server: None,
            tools: vec![CanonicalMcpTool {
                name: "inventory".into(),
                description: String::new(),
                title: None,
                icons: Vec::new(),
                input_schema: json!({"$schema": "http://json-schema.org/draft-07/schema#", "prefixItems": [{"type": "object"}]}),
                output_schema: Some(
                    json!({"$schema": "https://json-schema.org/draft/2020-12/schema", "prefixItems": [{"type": "object"}]}),
                ),
            }],
            resources: vec![],
            templates: vec![],
        };
        super::project_catalog(&mut page, &credentials).unwrap();
        assert_eq!(
            page.tools[0].input_schema["prefixItems"][0]["type"],
            json!("<redacted>")
        );
        assert_eq!(
            page.tools[0].output_schema.as_ref().unwrap()["$schema"],
            json!("https://json-schema.org/draft/2020-12/schema")
        );
        assert_eq!(
            page.tools[0].output_schema.as_ref().unwrap()["prefixItems"][0]["type"],
            json!("object")
        );
        page.tools[0].input_schema = json!({"properties": {"child": {"$schema": "https://unknown.test/schema", "type": "object"}}, "then": {"type": "object"}});
        super::project_catalog(&mut page, &credentials).unwrap();
        assert_eq!(
            page.tools[0].input_schema["properties"]["child"]["type"],
            json!("<redacted>")
        );
        assert_eq!(
            page.tools[0].input_schema["then"]["type"],
            json!("<redacted>")
        );
    }

    #[test]
    fn catalog_inventory_preserves_legacy_resources_and_redacts_instance_data() {
        use crate::credentials::{CredentialSnapshot, EnvironmentReference, SourceCredentials};
        use crate::tools::mcp::{CanonicalMcpTool, McpNegotiatedCapabilities};
        use serde_json::json;
        let mut credentials = SourceCredentials {
            client_owned: true,
            templates: ["OBJECT", "DRAFT", "FALSE", "EXAMPLES"]
                .into_iter()
                .map(|name| (name.into(), EnvironmentReference::from_name(name.into())))
                .collect(),
            ..Default::default()
        };
        credentials.capture(CredentialSnapshot::new([
            ("OBJECT".into(), "object".into()),
            ("DRAFT".into(), "draft-07".into()),
            ("FALSE".into(), "false".into()),
            ("EXAMPLES".into(), "examples".into()),
        ]));
        credentials.resolve().unwrap();
        let draft7 = "http://json-schema.org/draft-07/schema#";
        let mut page = super::CatalogPage {
            capabilities: McpNegotiatedCapabilities {
                tools: true,
                resources: false,
            },
            kind: super::CatalogKind::Tools,
            server: None,
            tools: vec![CanonicalMcpTool {
                name: "inventory".into(),
                description: String::new(),
                title: None,
                icons: Vec::new(),
                input_schema: json!({"$schema": draft7, "$ref": "#/definitions/result",
                    "definitions": {"result": {"type": "object", "const": "object"}},
                    "type": "object"}),
                output_schema: Some(json!({"$schema": draft7,
                    "dependencies": {"start": ["end", "object"], "label": {"type": "object", "const": "object"}, "flag": false}})),
            }],
            resources: vec![],
            templates: vec![],
        };
        super::project_catalog(&mut page, &credentials).unwrap();
        let input = &page.tools[0].input_schema;
        assert_eq!(input["$schema"], json!(draft7));
        assert_eq!(input["type"], json!("<redacted>"));
        assert_eq!(input["definitions"]["result"]["type"], json!("object"));
        assert_eq!(input["definitions"]["result"]["const"], json!("<redacted>"));
        let output = page.tools[0].output_schema.as_ref().unwrap();
        assert_eq!(
            output["dependencies"]["start"],
            json!(["end", "<redacted>"])
        );
        assert_eq!(output["dependencies"]["flag"], json!(false));
        assert_eq!(output["dependencies"]["label"]["type"], json!("object"));
        assert_eq!(
            output["dependencies"]["label"]["const"],
            json!("<redacted>")
        );
        let draft4 = "http://json-schema.org/draft-04/schema#";
        page.tools[0].input_schema = json!({"$schema": draft4, "additionalProperties": false,
            "items": [{"type": "object"}], "additionalItems": false});
        super::project_catalog(&mut page, &credentials).unwrap();
        assert_eq!(
            page.tools[0].input_schema["additionalProperties"],
            json!(false)
        );
        assert_eq!(page.tools[0].input_schema["additionalItems"], json!(false));
        page.tools[0].input_schema = json!({"$schema": draft4, "additionalItems": false});
        assert!(matches!(
            super::project_catalog(&mut page, &credentials),
            Err(super::McpError::Configuration(_))
        ));
        page.tools[0].input_schema = json!({"$schema": "http://json-schema.org/draft-06/schema#", "examples": ["examples", "safe"]});
        super::project_catalog(&mut page, &credentials).unwrap();
        assert_eq!(
            page.tools[0].input_schema["examples"],
            json!(["<redacted>", "safe"])
        );
    }

    #[test]
    fn native_catalog_projection_redacts_credential_values_and_keys() {
        let mut credentials: crate::credentials::SourceCredentials =
            serde_json::from_value(serde_json::json!({"headers":{"Authorization":"$KEY"}}))
                .unwrap();
        credentials.capture(crate::credentials::CredentialSnapshot::new([(
            "KEY".into(),
            "source-secret-sentinel".into(),
        )]));
        credentials.resolve().unwrap();
        let mut value = serde_json::json!({"source-secret-sentinel":{"description":"echo source-secret-sentinel","schema":["source-secret-sentinel"]}});
        super::super::diagnostics::peer_json(&mut value, &credentials);
        assert!(!value.to_string().contains("source-secret-sentinel"));
        assert!(value.to_string().contains("redacted"));
    }
}
