//! The bounded, model-visible portion of an admitted Code Mode catalog.
use std::collections::{BTreeMap, BTreeSet};
use std::fmt::Write as _;

use serde::{Deserialize, Serialize};

const INTRO: &str = "Code Mode\nAgent Status updates supersede this initial directory. Use return await api() for the current overview, api('tool') for signatures and api('namespace') to discover tools. MCP connects in the background. Named calls and scoped lookups wait for the source. Unscoped searchTools(query) and ALL_TOOLS cover resolved tools only. Emit results with return, text or image. Inspect returned business errors, including MCP isError, content and structuredContent. Text blocks remain text.";
const NAMESPACES: &str = "\nNamespaces";
const TOOLS: &str = "\nOther script tools";
const MORE: &str = "\nMore entries omitted. Use return await api() for discovery.";
const LIMIT: usize = 8192;

#[derive(Debug, Clone, Default, Eq, PartialEq, Serialize, Deserialize)]
pub struct CodeModeDirectory {
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub namespaces: BTreeMap<String, String>,
    #[serde(default, skip_serializing_if = "BTreeSet::is_empty")]
    pub tools: BTreeSet<String>,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub omitted: bool,
}

impl CodeModeDirectory {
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
