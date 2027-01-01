use super::manifest::{MANIFEST_PATH, manifest_diagnostic, parse_manifest};
use super::mcp::{MCP_PATH, parse_servers};
use super::{PluginBoundary, PluginDiagnostic, PluginDiagnosticCode, PluginManifest, PluginMcp};
use serde::{Deserialize, Serialize};
use std::{collections::BTreeMap, io, path::Path};

const SKILLS_PATH: &str = "skills";
const SKILL_MARKER: &str = "SKILL.md";

pub(super) trait PluginReader {
    fn has_file(&self, relative: &Path) -> io::Result<bool>;
    fn file(&self, relative: &Path) -> io::Result<Option<Vec<u8>>>;
    fn directories(&self, relative: &Path) -> io::Result<Option<Vec<String>>>;
    fn frontmatter(&self, relative: &Path) -> io::Result<Option<Vec<u8>>>;
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PluginDescriptor {
    pub manifest: PluginManifest,
    pub resources: Vec<super::PluginResource>,
    pub skills: Vec<PluginSkill>,
    pub servers: Vec<PluginMcp>,
    pub diagnostics: Vec<PluginDiagnostic>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PluginSkill {
    pub directory: String,
    pub marker_relative: String,
    pub frontmatter: PluginSkillFrontmatter,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PluginSkillFrontmatter {
    pub name: String,
    pub description: String,
    #[serde(
        default,
        deserialize_with = "super::manifest::present",
        skip_serializing_if = "Option::is_none"
    )]
    pub license: Option<String>,
    #[serde(
        default,
        deserialize_with = "super::manifest::present",
        skip_serializing_if = "Option::is_none"
    )]
    pub compatibility: Option<String>,
    #[serde(
        default,
        deserialize_with = "super::manifest::present",
        skip_serializing_if = "Option::is_none"
    )]
    pub metadata: Option<BTreeMap<String, String>>,
    #[serde(
        default,
        rename = "allowed-tools",
        deserialize_with = "super::manifest::present",
        skip_serializing_if = "Option::is_none"
    )]
    pub allowed_tools: Option<String>,
}

pub(super) fn read_manifest(
    reader: &impl PluginReader,
) -> (Option<PluginManifest>, Vec<PluginDiagnostic>) {
    let mut diagnostics = Vec::new();
    let manifest = match reader.file(Path::new(MANIFEST_PATH)) {
        Ok(Some(bytes)) => parse_manifest(&bytes, &mut diagnostics),
        Ok(None) => Err(manifest_diagnostic(
            PluginDiagnosticCode::Invalid,
            "Missing root plugin.json",
        )),
        Err(error) => Err(manifest_diagnostic(
            io_code(&error),
            "Cannot read a bounded, contained plugin.json file",
        )),
    };
    match manifest {
        Ok(manifest) => (Some(manifest), diagnostics),
        Err(error) => {
            diagnostics.push(error);
            (None, diagnostics)
        }
    }
}

pub(super) fn load_descriptor(
    reader: &impl PluginReader,
    manifest: PluginManifest,
    mut diagnostics: Vec<PluginDiagnostic>,
) -> PluginDescriptor {
    let skills = read_skills(reader, &mut diagnostics);
    let mut servers = match reader.file(Path::new(MCP_PATH)) {
        Ok(Some(bytes)) => parse_servers(&bytes, &mut diagnostics),
        Ok(None) => Vec::new(),
        Err(error) => {
            diagnostics.push(PluginDiagnostic::new(
                PluginBoundary::Mcp,
                io_code(&error),
                MCP_PATH,
                "Cannot read a bounded, contained mcp.json file",
            ));
            Vec::new()
        }
    };
    for name in &manifest.rustx.python {
        if rustx_declarations::tools::python::validate_identifier(name).is_err()
            || servers.iter().any(|server| server.raw_server == *name)
            || !["server.py", "requirements.txt"].iter().all(|file| {
                matches!(
                    reader.has_file(&Path::new("tools").join(name).join(file)),
                    Ok(true)
                )
            })
        {
            diagnostics.push(PluginDiagnostic::new(
                PluginBoundary::Server { raw_server: name.chars().take(128).collect() },
                PluginDiagnosticCode::Invalid,
                MANIFEST_PATH,
                "Expected a unique Python package name and tools/<name>/{server.py,requirements.txt}",
            ).at_field("extensions.rustx.python"));
            continue;
        }
        let permissions = Path::new("tools").join(name).join("permissions.toml");
        if matches!(reader.has_file(&permissions), Ok(true)) {
            diagnostics.push(PluginDiagnostic::new(
                PluginBoundary::Server {
                    raw_server: name.clone(),
                },
                PluginDiagnosticCode::Invalid,
                permissions.display().to_string(),
                "Remove permissions.toml and configure approval rules in Plugins",
            ));
            continue;
        }
        servers.push(PluginMcp {
            raw_server: name.clone(),
            transport: super::PluginMcpTransport::ManagedPython,
        });
    }
    PluginDescriptor {
        resources: super::extensions::read(reader, &manifest, &mut diagnostics),
        manifest,
        skills,
        servers,
        diagnostics,
    }
}

fn read_skills(
    reader: &impl PluginReader,
    diagnostics: &mut Vec<PluginDiagnostic>,
) -> Vec<PluginSkill> {
    let catalog = Path::new(SKILLS_PATH);
    let directories = match reader.directories(catalog) {
        Ok(Some(directories)) => directories,
        Ok(None) => return Vec::new(),
        Err(error) => {
            diagnostics.push(PluginDiagnostic::new(
                PluginBoundary::Skills,
                io_code(&error),
                SKILLS_PATH,
                "Cannot read the bounded, contained skills directory",
            ));
            return Vec::new();
        }
    };
    directories
        .into_iter()
        .filter_map(|directory| {
            let marker_relative = format!("{SKILLS_PATH}/{directory}/{SKILL_MARKER}");
            let result = match reader.frontmatter(Path::new(&marker_relative)) {
                Ok(Some(bytes)) => parse_skill(&bytes, &directory)
                    .map_err(|message| (PluginDiagnosticCode::Invalid, message)),
                Ok(None) => return None,
                Err(error) => Err((
                    io_code(&error),
                    "Cannot read a bounded, contained SKILL.md frontmatter block",
                )),
            };
            match result {
                Ok(frontmatter) => Some(PluginSkill {
                    directory,
                    marker_relative,
                    frontmatter,
                }),
                Err((code, message)) => {
                    diagnostics.push(PluginDiagnostic::new(
                        PluginBoundary::Skill { directory },
                        code,
                        marker_relative,
                        message,
                    ));
                    None
                }
            }
        })
        .collect()
}

fn parse_skill(bytes: &[u8], directory: &str) -> Result<PluginSkillFrontmatter, &'static str> {
    let text = std::str::from_utf8(bytes).map_err(|_| "Skill frontmatter must be UTF-8")?;
    let value = crate::skills::package::parse_frontmatter_yaml(text)
        .map_err(|_| "Skill frontmatter must contain a YAML mapping")?;
    let fields = value
        .as_mapping()
        .ok_or("Skill frontmatter must contain a YAML mapping")?;
    for (key, value) in fields {
        let valid = if key.as_str() == Some("metadata") {
            value.as_mapping().is_some_and(|metadata| {
                metadata
                    .iter()
                    .all(|(key, value)| key.is_string() && value.is_string())
            })
        } else {
            key.is_string() && value.is_string()
        };
        if !valid {
            return Err("Skill fields must be strings or a string-to-string metadata map");
        }
    }
    let frontmatter: PluginSkillFrontmatter = serde_yaml_ng::from_value(value)
        .map_err(|_| "Invalid or missing Skill frontmatter fields")?;
    let name = &frontmatter.name;
    if name != directory
        || name.chars().count() > 64
        || name.starts_with('-')
        || name.ends_with('-')
        || name.contains("--")
        || !name
            .chars()
            .all(|ch| ch == '-' || ch.is_alphanumeric() && !ch.is_uppercase())
    {
        return Err("Skill name must match its directory and satisfy Agent Skills naming rules");
    }
    if frontmatter.description.trim().is_empty() || frontmatter.description.chars().count() > 1024 {
        return Err("Skill description must contain 1–1024 characters");
    }
    if frontmatter
        .compatibility
        .as_ref()
        .is_some_and(|value| value.trim().is_empty() || value.chars().count() > 500)
    {
        return Err("Skill compatibility must contain 1–500 characters when present");
    }
    Ok(frontmatter)
}

pub(super) fn io_code(error: &io::Error) -> PluginDiagnosticCode {
    match error.kind() {
        io::ErrorKind::InvalidData
        | io::ErrorKind::InvalidInput
        | io::ErrorKind::NotADirectory
        | io::ErrorKind::FileTooLarge => PluginDiagnosticCode::Invalid,
        _ => PluginDiagnosticCode::Unavailable,
    }
}
