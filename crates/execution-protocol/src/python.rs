//! Explicit, user-initiated operations on a Client-owned Python package.
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

#[derive(Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum PythonAction {
    List,
    Read,
    Save {
        files: BTreeMap<String, String>,
        revision: Option<String>,
    },
    Delete {
        revision: String,
    },
    Status {
        measure: bool,
    },
    Prepare {
        token: String,
    },
    Rebuild {
        token: String,
    },
    Clean,
    Inspect {
        token: String,
        revision: String,
    },
    Run {
        token: String,
        revision: String,
        tool: String,
        arguments: BTreeMap<String, serde_json::Value>,
    },
    Cancel {
        token: String,
    },
}

impl std::fmt::Debug for PythonAction {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("PythonAction(..)")
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct PythonFunction {
    pub name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    pub input_schema: serde_json::Value,
}

#[derive(Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum PythonOutcome {
    Names {
        names: Vec<String>,
    },
    Package {
        files: BTreeMap<String, String>,
        revision: String,
    },
    Deleted,
    Environment {
        ready: bool,
        obsolete: u64,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        bytes: Option<u64>,
        python: String,
    },
    Tools {
        tools: Vec<PythonFunction>,
    },
    Output {
        output: String,
    },
    Cancelled,
    Error {
        message: String,
    },
}

impl std::fmt::Debug for PythonOutcome {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("PythonOutcome(..)")
    }
}
