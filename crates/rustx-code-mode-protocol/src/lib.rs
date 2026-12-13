//! One invocation per supervised process. The host owns authorization, child
//! settlement and physical cancellation. Request IDs are worker message IDs.
//! JSON values (including i64/u64) are never passed through a JS string parser.

#![allow(clippy::missing_errors_doc)]

use std::collections::{BTreeMap, BTreeSet};

use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};

mod options;
mod wire;

pub use options::{ScriptOptions, parse_options};
pub use rustx_execution_protocol::transport::{EncodedRecord as EncodedFrame, MAX_RECORD_BYTES};
pub use rustx_execution_protocol::{
    MAX_ENCODED_FRAME_BYTES as MAX_FRAME_BYTES, MAX_RAW_CHUNK_BYTES,
};
pub use wire::{Decoder, EncodedMessage, encode_host, encode_worker, read_host, read_worker};

pub const VM_HEAP_BYTES: usize = 256 * 1024 * 1024;
/// Flow-control window. Further calls wait inside the worker until a reply arrives.
pub const MAX_PENDING_REQUESTS: usize = 64;
pub const MAX_BRIDGE_BYTES: usize = 8 * MAX_FRAME_BYTES;
pub const MAX_OUTPUT_CHARS: usize = 16_777_216;
pub const MAX_OUTPUT_ITEMS: usize = 100_000;
pub const MAX_STORE_VALUE_CHARS: usize = 262_144;
pub const MAX_STORE_CHARS: usize = 1_048_576;
pub const MAX_DIAGNOSTIC_BYTES: usize = 2048;

pub type RequestId = u32;

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case", deny_unknown_fields)]
pub enum HostMessage {
    Start {
        code: String,
        /// Remaining time at dispatch, if the script or an ancestor set a deadline.
        timeout_ms: Option<u64>,
        store: BTreeMap<String, Value>,
    },
    Reply {
        id: RequestId,
        reply: Reply,
    },
    /// Best effort. Supervisor shutdown is independent of the data pipes.
    Cancel {},
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case", deny_unknown_fields)]
pub enum WorkerMessage {
    Request { id: RequestId, request: Request },
    Output { id: RequestId, output: Output },
    Finished { id: RequestId, result: RunResult },
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case", deny_unknown_fields)]
pub enum Request {
    /// The host resolves the literal property path against its admitted directory.
    Call {
        path: Vec<String>,
        arguments: Map<String, Value>,
    },
    Discover {
        method: Discovery,
        arguments: Vec<Value>,
    },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Discovery {
    Api,
    SearchTools,
    DescribeTool,
    DescribeNamespace,
    AllTools,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case", deny_unknown_fields)]
pub enum Reply {
    /// Complete script-facing data, including structured business failures.
    Fulfilled {
        value: Value,
    },
    Rejected {
        error: HostError,
    },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct HostError {
    pub code: String,
    pub message: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case", deny_unknown_fields)]
pub enum Output {
    Text { value: Value },
    Return { value: Value },
    Console { line: String },
    Image { data: String, mime_type: String },
}

/// Separate tombstones keep deletion distinct from storing JSON null.
#[derive(Debug, Default, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct StoreChanges {
    pub set: BTreeMap<String, Value>,
    pub delete: BTreeSet<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case", deny_unknown_fields)]
pub enum RunResult {
    Succeeded { changes: StoreChanges },
    Failed { error: Diagnostic },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Diagnostic {
    pub kind: FailureKind,
    pub message: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum FailureKind {
    Syntax,
    Script,
    InvalidValue,
    OutputLimit,
    StalledPromise,
    DeadlineExceeded,
    Cancelled,
    Protocol,
    HostDisconnected,
    Worker,
}
