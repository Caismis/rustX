//! The Code Mode companion handles one invocation over stdin/stdout. A host
//! sends `Start` followed by correlated `Reply` messages as needed. The
//! worker sends increasing IDs starting at one, then one `Finished` if the
//! transport is still usable. The host independently owns authorization,
//! cancellation of dispatched tools, and confirmation of physical exit.
//!
//! Frames use the execution protocol's four-byte big-endian JSON length
//! prefix. The 1 MiB limit includes the prefix. Application values are plain
//! JSON, with 64-bit integers serialized as numbers. No JavaScript engine is
//! needed to produce or consume these frames.

#![allow(clippy::missing_errors_doc)]

use std::io::{self, Read};

use rustx_execution_protocol::transport::{
    decode_record_body, encode_record, read_optional_record,
};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};

pub use rustx_execution_protocol::MAX_ENCODED_FRAME_BYTES as MAX_FRAME_BYTES;
pub use rustx_execution_protocol::transport::{EncodedRecord as EncodedFrame, MAX_RECORD_BYTES};

pub const FRAME_PREFIX_BYTES: usize = 4;
pub const MAX_BRIDGE_BYTES: usize = 8 * MAX_FRAME_BYTES;
pub const MAX_PENDING_REQUESTS: usize = 64;
pub const MAX_PENDING_TOOL_CALLS: usize = 4;
pub const MAX_TOOL_CALLS: usize = 256;
/// The existing model tool result cap. The host can pass a smaller budget.
pub const MAX_OUTPUT_BYTES: usize = 64 * 1024;
pub const MAX_DIAGNOSTIC_BYTES: usize = 2048;

pub type RequestId = u32;

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case", deny_unknown_fields)]
pub enum HostMessage<T = Value> {
    Start {
        code: String,
        /// Remaining budget from the host's hard deadline at dispatch.
        timeout_ms: u64,
        output_limit: usize,
    },
    Reply {
        id: RequestId,
        reply: Reply<T>,
    },
    /// Cooperative stop when the pipe is available. Physical stop uses the
    /// supervisor's independent control channel.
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
    Sources {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        cursor: Option<String>,
    },
    SearchTools {
        source: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        query: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        cursor: Option<String>,
    },
    DescribeTool {
        reference: ToolRef,
    },
    ReadResult {
        artifact_id: String,
        #[serde(default)]
        byte_offset: u64,
    },
    Call {
        reference: ToolRef,
        arguments: Map<String, Value>,
    },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ToolRef {
    pub source: String,
    pub tool: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case", deny_unknown_fields)]
pub enum Reply<T = Value> {
    /// The host supplies the complete script-facing data. In particular, a
    /// settled tool call fulfills with its typed business status, even when
    /// that status indicates a known failure.
    Fulfilled { value: T },
    /// The bridge request could not be admitted. Rejects the JS promise with
    /// an Error carrying the host's `code` and `message`.
    Rejected { error: HostError },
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
    Image { reference: ImageRef },
}

/// An opaque managed-image reference. The host must validate it within the
/// invocation's authority before projecting any image into model output.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ImageRef {
    pub artifact_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub alt: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case", deny_unknown_fields)]
pub enum RunResult {
    Succeeded {},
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
    PendingRequests,
    StalledPromise,
    DeadlineExceeded,
    Cancelled,
    Protocol,
    HostDisconnected,
    Worker,
}

pub fn encode_host<T: Serialize>(message: &HostMessage<T>) -> io::Result<EncodedFrame> {
    encode_record(message)
}

pub fn encode_worker(message: &WorkerMessage) -> io::Result<EncodedFrame> {
    encode_record(message)
}

/// Decode a framed host message body after consuming its length prefix.
pub fn decode_host(body: &[u8]) -> io::Result<HostMessage> {
    decode_record_body(body)
}

/// Decode a framed worker message body after consuming its length prefix.
pub fn decode_worker(body: &[u8]) -> io::Result<WorkerMessage> {
    decode_record_body(body)
}

/// Clean EOF before the prefix returns `None`. A truncated frame is an error.
pub fn read_host(reader: &mut impl Read) -> io::Result<Option<HostMessage>> {
    read_optional_record(reader)
}

/// Clean EOF before the prefix returns `None`. A truncated frame is an error.
pub fn read_worker(reader: &mut impl Read) -> io::Result<Option<WorkerMessage>> {
    read_optional_record(reader)
}
