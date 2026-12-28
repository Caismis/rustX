//! The bounded, model-visible portion of an admitted Code Mode catalog.
use std::collections::{BTreeMap, BTreeSet};
use std::fmt::Write as _;

use serde::{Deserialize, Serialize};

const INTRO: &str = "Code Mode\nUse top-level tool_search for missing signatures. Call known methods with await tools.<name>(args) in codemode. Agent Status updates supersede this directory.";
const NAMESPACES: &str = "\nNamespaces";
const TOOLS: &str = "\nOther script tools";
const MORE: &str = "\nMore entries omitted. Use tool_search to find methods.";
const LIMIT: usize = 8192;

#[derive(Debug, Clone, Default, Eq, PartialEq, Serialize, Deserialize)]
pub struct CodeModeDirectory {
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub direct_only: bool,
    #[serde(default, skip_serializing_if = "BTreeSet::is_empty")]
    pub withdrawn: BTreeSet<String>,
    #[serde(default, skip_serializing_if = "BTreeSet::is_empty")]
    pub pending: BTreeSet<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reader: Option<SkillReadTool>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub skills: Vec<SkillCatalogEntry>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub namespaces: BTreeMap<String, String>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub contracts: BTreeMap<String, String>,
    #[serde(default, skip_serializing_if = "BTreeSet::is_empty")]
    pub tools: BTreeSet<String>,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub omitted: bool,
}

impl CodeModeDirectory {
    pub fn skill_guidance(&self) -> Option<String> {
        self.reader
            .map(|reader| render_skill_catalog(&self.skills, reader))
    }

    /// Reserve the discovery hint before selecting whole entries. Limit names
    /// separately so each entry can also fit in an Agent Status update.
    #[must_use]
    pub fn bounded(mut self) -> Self {
        let mut remaining = LIMIT - INTRO.len() - MORE.len();
        let mut header = NAMESPACES.len();
        self.namespaces.retain(|name, summary| {
            let size = header + "\n-  — ".len() + name.len() + summary.len();
            if name.len() > 256 || size > remaining {
                self.omitted = true;
                return false;
            }
            remaining -= size;
            header = 0;
            true
        });
        self.contracts
            .retain(|name, _| self.namespaces.contains_key(name));
        header = TOOLS.len();
        self.tools.retain(|name| {
            let size = header + "\n- ".len() + name.len();
            if name.len() > 256 || size > remaining {
                self.omitted = true;
                return false;
            }
            remaining -= size;
            header = 0;
            true
        });
        self
    }

    pub fn render(&self) -> String {
        let mut text = INTRO.to_owned();
        if !self.namespaces.is_empty() {
            text.push_str(NAMESPACES);
            for (name, summary) in &self.namespaces {
                let _ = write!(text, "\n- {name} — {summary}");
            }
        }
        if !self.tools.is_empty() {
            text.push_str(TOOLS);
            for name in &self.tools {
                let _ = write!(text, "\n- {name}");
            }
        }
        if self.omitted {
            text.push_str(MORE);
        }
        text
    }
}

/// One model-visible Skill catalog entry: standard metadata plus the host
/// location of the primary instructions file.
#[derive(
    Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize, schemars::JsonSchema,
)]
pub struct SkillCatalogEntry {
    /// The validated standard Skill name.
    pub name: String,
    /// The validated standard Skill description.
    pub description: String,
    /// The canonical absolute host path of the Skill instruction file. The
    /// model passes it to Read, and resolves the Skill's own relative
    /// references against its parent directory.
    pub location: String,
}

/// How to find a reader for Skill instructions.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum SkillReadTool {
    Read,
    Bash,
    Discovery,
}

/// Progressive disclosure: advertise metadata and the exact instruction path.
#[must_use]
pub fn render_skill_catalog(entries: &[SkillCatalogEntry], reader: SkillReadTool) -> String {
    use std::fmt::Write as _;
    if entries.is_empty() {
        return String::new();
    }
    let tool = match reader {
        SkillReadTool::Read => "the read tool",
        SkillReadTool::Bash => "bash",
        SkillReadTool::Discovery => {
            "tool_search to find an available file reader. If one is available, use it"
        }
    };
    let mut out = format!(
        "## Skills\n\nThe following skills provide specialized instructions for specific tasks.\nUse {tool} to load a skill's file when the task matches its description.\nWhen a skill file references a relative path, resolve it against the skill file's parent directory and use that absolute path in tool commands.\n\n<available_skills>\n"
    );
    for entry in entries {
        let name = escape_catalog_text(&entry.name);
        let description = escape_catalog_text(&entry.description);
        let location = escape_catalog_text(&entry.location);
        let _ = writeln!(
            out,
            "  <skill>\n    <name>{name}</name>\n    <description>{description}</description>\n    <location>{location}</location>\n  </skill>"
        );
    }
    out.push_str("</available_skills>");
    out
}

fn escape_catalog_text(value: &str) -> String {
    value
        .replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
        .replace('\'', "&apos;")
}
