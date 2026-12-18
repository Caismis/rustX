use super::manifest::present;
use super::{PluginBoundary, PluginDiagnostic, PluginDiagnosticCode};
use serde::{Deserialize, Serialize};
use std::{collections::BTreeMap, fmt};

pub(super) const MCP_PATH: &str = "mcp.json";
const MCP_SCHEMA: &str = "https://agent-plugins.org/schemas/1.0.0/mcp.schema.json";

#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PluginMcp {
    pub raw_server: String,
    pub transport: PluginMcpTransport,
}

impl fmt::Debug for PluginMcp {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("PluginMcp")
            .field("raw_server", &self.raw_server)
            .finish_non_exhaustive()
    }
}

#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "kebab-case", deny_unknown_fields)]
pub enum PluginMcpTransport {
    ManagedPython,
    Stdio {
        command: String,
        #[serde(default)]
        args: Vec<String>,
        #[serde(default)]
        env: BTreeMap<String, String>,
        #[serde(
            default,
            deserialize_with = "present",
            skip_serializing_if = "Option::is_none"
        )]
        cwd: Option<String>,
    },
    StreamableHttp {
        url: String,
        #[serde(default)]
        headers: BTreeMap<String, String>,
    },
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct McpDocument {
    #[serde(rename = "$schema")]
    schema: String,
    mcp_servers: BTreeMap<String, Box<serde_json::value::RawValue>>,
}

pub(super) fn parse_servers(
    bytes: &[u8],
    diagnostics: &mut Vec<PluginDiagnostic>,
) -> Vec<PluginMcp> {
    let document = match serde_json::from_slice::<McpDocument>(bytes) {
        Ok(document) if document.schema == MCP_SCHEMA => document,
        _ => {
            diagnostics.push(PluginDiagnostic::new(
                PluginBoundary::Mcp,
                PluginDiagnosticCode::Invalid,
                MCP_PATH,
                "MCP configuration needs the matching 1.0.0 schema and a mcpServers object",
            ));
            return Vec::new();
        }
    };
    document
        .mcp_servers
        .into_iter()
        .filter_map(|(raw_server, value)| {
            #[derive(Deserialize)]
            struct TransportKind<'a> {
                #[serde(rename = "type")]
                kind: &'a str,
            }
            let (code, message) = if serde_json::from_str::<TransportKind<'_>>(value.get())
                .is_ok_and(|transport| transport.kind == "sse")
            {
                (
                    PluginDiagnosticCode::UnsupportedTransport,
                    "Legacy HTTP+SSE is unsupported",
                )
            } else {
                let result = serde_json::from_str::<PluginMcpTransport>(value.get())
                    .map_err(|_| "Invalid MCP server fields or transport")
                    .and_then(|transport| {
                        transport.validate()?;
                        Ok(transport)
                    });
                match result {
                    Ok(transport) => {
                        return Some(PluginMcp {
                            raw_server,
                            transport,
                        });
                    }
                    Err(message) => (PluginDiagnosticCode::Invalid, message),
                }
            };
            diagnostics.push(PluginDiagnostic::new(
                PluginBoundary::Server {
                    raw_server: raw_server.chars().take(128).collect(),
                },
                code,
                MCP_PATH,
                message,
            ));
            None
        })
        .collect()
}

impl PluginMcpTransport {
    fn validate(&self) -> Result<(), &'static str> {
        match self {
            Self::ManagedPython => Err("Declare Managed Python in extensions.rustx.python"),
            Self::Stdio {
                command, env, cwd, ..
            } => {
                let executable = !command.is_empty()
                    && !command.contains('\0')
                    && (command.starts_with("./") && command.len() > 2
                        || !matches!(command.as_str(), "." | "..")
                            && !command.contains(['/', '\\', ':'])
                            && !command.chars().any(char::is_whitespace));
                if !executable {
                    return Err("Command must be one executable name or a ./ package path");
                }
                if cwd.as_deref().is_some_and(|cwd| {
                    cwd.contains('\0')
                        || !["./", "${PLUGIN_ROOT}/", "${PLUGIN_DATA}/"]
                            .iter()
                            .any(|prefix| cwd.starts_with(prefix))
                            && !matches!(cwd, "${PLUGIN_ROOT}" | "${PLUGIN_DATA}")
                }) {
                    return Err("Working directory must be rooted at the package or PLUGIN_DATA");
                }
                if env.keys().any(|key| {
                    key.is_empty()
                        || key.contains(['=', '\0'])
                        || ["PLUGIN_ROOT", "PLUGIN_DATA"].iter().any(|reserved| {
                            key == reserved || cfg!(windows) && key.eq_ignore_ascii_case(reserved)
                        })
                }) {
                    return Err("Environment contains an invalid or reserved variable name");
                }
                Ok(())
            }
            Self::StreamableHttp { url, headers } => validate_http(url, headers),
        }
    }
}

fn validate_http(url: &str, headers: &BTreeMap<String, String>) -> Result<(), &'static str> {
    const INVALID_URL: &str = "URL must be absolute HTTP(S), without userinfo or a fragment, and use HTTPS outside loopback";
    let parsed = url::Url::parse(url).map_err(|_| INVALID_URL)?;
    let (_, endpoint) = url.split_once("://").ok_or(INVALID_URL)?;
    let authority = endpoint.split(['/', '?', '#']).next().ok_or(INVALID_URL)?;
    if authority.is_empty()
        || authority.contains(['@', '\\'])
        || url.chars().any(|ch| ch.is_control() || ch.is_whitespace())
        || parsed.host().is_none()
        || parsed.fragment().is_some()
        || !matches!(parsed.scheme(), "http" | "https")
    {
        return Err(INVALID_URL);
    }
    if parsed.scheme() == "http" {
        let authority = authority
            .parse::<http::uri::Authority>()
            .map_err(|_| INVALID_URL)?;
        let host = authority.host();
        if !host.eq_ignore_ascii_case("localhost")
            && !host
                .trim_matches(['[', ']'])
                .parse::<std::net::IpAddr>()
                .is_ok_and(|ip| ip.is_loopback())
        {
            return Err(INVALID_URL);
        }
    }
    let mut seen = std::collections::HashSet::new();
    for (name, value) in headers {
        let name = http::HeaderName::try_from(name).map_err(|_| "Invalid HTTP header name")?;
        http::HeaderValue::try_from(value).map_err(|_| "Invalid HTTP header value")?;
        if !seen.insert(name) {
            return Err("HTTP header names must be unique ignoring case");
        }
    }
    Ok(())
}
