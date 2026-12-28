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
