//! Management pages over a completed tool snapshot and native resource inventories.
//! This is discovery only: no tools/call or resource-content shortcut exists.
use super::{McpError, catalog_store::ToolWindow};

mod inventory;
pub(crate) use inventory::InventoryError;

pub(crate) const TOOL_PAGE_BYTES: usize = 64 * 1024;
use serde::{Deserialize, Serialize};

pub use rustx_types::tools::invocation::{McpIcon, McpIconTheme};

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
    /// Continue a completed local snapshot without replaying a remote cursor.
    ToolsPage(ToolCatalogCursor),
    Resources,
    ResourcesPage(ToolCatalogCursor),
    Templates,
    TemplatesPage(ToolCatalogCursor),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ToolCatalogCursor {
    pub version: u64,
    pub offset: u32,
    pub domain: [u8; 32],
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
    /// Continue with `tools_page`, `resources_page` or `templates_page` matching `kind`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub next: Option<ToolCatalogCursor>,
}

/// Project only the requested range. Reserve the exact encoded envelope,
/// including the largest possible continuation, before cloning any tools.
pub(crate) fn tools_inventory(
    window: ToolWindow,
    domain: Option<[u8; 32]>,
) -> Result<CatalogPage, McpError> {
    if !window.capabilities.tools {
        return Err(McpError::Unsupported(
            "MCP catalog capability unavailable".into(),
        ));
    }
    let mut page = CatalogPage {
        capabilities: window.capabilities,
        kind: CatalogKind::Tools,
        server: Some(window.server),
        tools: Vec::new(),
        resources: Vec::new(),
        templates: Vec::new(),
        next: domain.map(|domain| ToolCatalogCursor {
            version: window.version,
            domain,
            offset: u32::MAX,
        }),
    };
    let mut bytes = serde_json::to_vec(&page)
        .expect("catalog envelope encodes")
        .len();
    // An individual declaration is indivisible. It may occupy a frame on
    // its own, just as on tools/catalog, but must never be truncated.
    let frame = crate::app_server::transport::MAX_MESSAGE_BYTES - 1024;
    let limit = if domain.is_some() {
        TOOL_PAGE_BYTES
    } else {
        frame
    };
    let offset = window.offset;
    let mut end = offset;
    for size in &window.tool_bytes {
        let next = bytes + size + usize::from(end != offset);
        if end > offset && next > limit {
            break;
        }
        if next > frame {
            return Err(McpError::Discovery(
                "MCP tool exceeds the catalog response frame".into(),
            ));
        }
        bytes = next;
        end += 1;
    }
    if end == window.total {
        page.next = None;
    } else {
        let next = page
            .next
            .as_mut()
            .ok_or_else(|| McpError::Discovery("MCP catalog continuation unavailable".into()))?;
        next.offset = u32::try_from(end)
            .map_err(|_| McpError::Discovery("MCP tool cursor offset overflow".into()))?;
    }
    page.tools = window.tools;
    page.tools.truncate(end - offset);
    Ok(page)
}

#[cfg(test)]
mod tests {
    #[test]
    fn tools_inventory_preserves_the_exact_decoded_contract() {
        use crate::tools::mcp::{CanonicalMcpTool, McpDiscoveryOutcome, McpNegotiatedCapabilities};
        use serde_json::json;

        let tool = CanonicalMcpTool {
            name: "inventory-object".into(),
            description: "List objects with type and 10 in the contract".into(),
            title: None,
            icons: Vec::new(),
            input_schema: json!({
                "$schema": "http://json-schema.org/draft-07/schema#",
                "type": "object",
                "maxProperties": 10,
                "properties": {"type": {"const": "object", "default": "object"}},
                "dependencies": {"type": ["other"]},
                "x-object": {"type": "object", "const": 10}
            }),
            output_schema: Some(json!({
                "$schema": "https://json-schema.org/draft/2020-12/schema",
                "type": "object",
                "properties": {"type": {"type": "array", "prefixItems": [{"const": "object"}]}}
            })),
        };
        let snapshot = crate::tools::mcp::catalog_store::McpCatalogSnapshot::new(
            std::sync::Arc::new(McpDiscoveryOutcome {
                instructions: None,
                capabilities: McpNegotiatedCapabilities {
                    tools: true,
                    resources: false,
                },
                server: super::McpServerDisplay::default(),
                tools: vec![tool.clone()],
            }),
        );
        let page =
            super::tools_inventory(snapshot.window(0, super::TOOL_PAGE_BYTES), None).unwrap();
        assert_eq!(page.tools, [tool]);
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
