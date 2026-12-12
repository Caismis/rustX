//! Complete invocation-local stdout, independent of model-facing previews.
use std::sync::{Arc, Mutex};

use rustx_identity::ArtifactId;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

/// A Session-owned, sealed original. No Execution Client path escapes the binding.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct StdoutRef {
    pub artifact_id: ArtifactId,
    pub bytes: u64,
    pub sha256: String,
}

/// The typed value exported to a Workflow. Binary stdout always uses the
/// reference variant, even if its raw length is below the inline threshold.
#[derive(Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case", deny_unknown_fields)]
pub enum BashStdout {
    Inline { text: String },
    Artifact(StdoutRef),
}

#[derive(Debug, PartialEq, Eq)]
pub enum StdoutContent {
    Inline(Vec<u8>),
    Artifact(StdoutRef),
}

/// The frozen consumer contract determines whether the complete encoded value fits.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum StdoutFormat {
    Code,
    Text,
    BashString,
    Bash,
}

impl StdoutFormat {
    /// Preserve only the diagnostic fields of the native projection. Its stdout
    /// preview is never the source of a Workflow value.
    ///
    /// # Errors
    /// Returns an error when the declared contract cannot express the output.
    pub fn native_value(
        self,
        preview: &Value,
        content: &StdoutContent,
        limit: usize,
    ) -> Result<Value, &'static str> {
        let stdout = match content {
            StdoutContent::Inline(bytes) => {
                let text = std::str::from_utf8(bytes).map_err(|_| "Bash stdout is not UTF-8")?;
                match self {
                    Self::Bash => json!(BashStdout::Inline {
                        text: text.to_owned()
                    }),
                    Self::BashString => json!(text),
                    Self::Text => return Ok(json!({"text":text})),
                    Self::Code => return Err("Code requires a JSON result"),
                }
            }
            StdoutContent::Artifact(reference) if self == Self::Bash => {
                json!(BashStdout::Artifact(reference.clone()))
            }
            StdoutContent::Artifact(_) => {
                return Err(
                    "complete Bash stdout requires an artifact reference but the node declares a string",
                );
            }
        };
        let mut value = json!({"exit_code":preview["exit_code"], "stdout":stdout,
            "stderr":preview["stderr"], "combined":preview["combined"]});
        // Control characters can expand sixfold in JSON. Even a small ref must
        // remain usable when the independently bounded previews expand too far.
        if matches!(content, StdoutContent::Artifact(_))
            && !rustx_bounded_file::json_fits(&value, limit)
        {
            value["combined"] = json!("[combined preview omitted]");
            if !rustx_bounded_file::json_fits(&value, limit) {
                value["stderr"] = json!("[stderr preview omitted]");
            }
        }
        Ok(value)
    }
}

/// The physical producer publishes once, only after EOF and verified transfer.
/// The local test executor also supports incremental, bounded inline writes.
#[derive(Clone)]
pub struct BoundedStdoutCapture {
    pub format: StdoutFormat,
    pub limit: usize,
    state: Arc<Mutex<State>>,
}

#[derive(Default)]
struct State {
    bytes: Vec<u8>,
    consumed: bool,
    overflow: bool,
    result: Option<Result<StdoutContent, String>>,
}

impl BoundedStdoutCapture {
    #[must_use]
    pub fn new(format: StdoutFormat, limit: usize) -> Self {
        Self {
            format,
            limit,
            state: Arc::default(),
        }
    }

    /// Charge the entire serialized node value, including escaping and diagnostics.
    #[must_use]
    pub fn fits_inline(&self, preview: &Value, content: &StdoutContent) -> bool {
        self.format
            .native_value(preview, content, self.limit)
            .is_ok_and(|value| rustx_bounded_file::json_fits(&value, self.limit))
    }

    /// # Panics
    /// Panics if the capture mutex is poisoned.
    pub fn push(&self, bytes: &[u8]) {
        let mut state = self.state.lock().expect("structured stdout capture");
        if state.consumed || state.overflow || state.result.is_some() {
            return;
        }
        if bytes.len() > self.limit - state.bytes.len() {
            state.overflow = true;
            state.bytes.clear();
        } else {
            state.bytes.extend_from_slice(bytes);
        }
    }

    /// # Panics
    /// Panics if the capture mutex is poisoned.
    pub fn finish(&self) {
        let mut state = self.state.lock().expect("structured stdout capture");
        if !state.consumed && state.result.is_none() {
            state.result = Some(if state.overflow {
                Err("structured stdout exceeds its byte bound".into())
            } else {
                Ok(StdoutContent::Inline(std::mem::take(&mut state.bytes)))
            });
        }
    }

    /// # Panics
    /// Panics if the capture mutex is poisoned.
    pub fn publish(&self, result: Result<StdoutContent, String>) {
        let mut state = self.state.lock().expect("structured stdout capture");
        if !state.consumed && state.result.is_none() {
            state.result = Some(result);
        }
    }

    /// # Errors
    /// Fails before EOF, on a delivery error, and after the value has been taken.
    ///
    /// # Panics
    /// Panics if the capture mutex is poisoned.
    pub fn take_complete(&self) -> Result<StdoutContent, String> {
        let mut state = self.state.lock().expect("structured stdout capture");
        let Some(result) = state.result.take() else {
            return Err("structured stdout capture did not reach EOF".into());
        };
        state.consumed = true;
        result
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn workflow_stdout_inline_threshold_includes_json_escaping_and_previews() {
        let preview =
            json!({"exit_code":0, "stdout":"preview", "stderr":"message", "combined":"both"});
        let content = StdoutContent::Inline(b"\x00\n\"\\".to_vec());
        let value = StdoutFormat::Bash
            .native_value(&preview, &content, usize::MAX)
            .unwrap();
        let limit = serde_json::to_vec(&value).unwrap().len();
        assert!(
            BoundedStdoutCapture::new(StdoutFormat::Bash, limit).fits_inline(&preview, &content)
        );
        assert!(
            !BoundedStdoutCapture::new(StdoutFormat::Bash, limit - 1)
                .fits_inline(&preview, &content)
        );
        assert_eq!(
            serde_json::from_value::<BashStdout>(value["stdout"].clone()).unwrap(),
            BashStdout::Inline {
                text: "\0\n\"\\".into()
            }
        );
    }

    #[test]
    fn workflow_stdout_uses_raw_bytes_and_never_coerces_an_artifact_to_text() {
        let preview = json!({"exit_code":0,"stdout":"preview", "stderr":"error", "combined":"\u{0}".repeat(1024)});
        let inline = StdoutContent::Inline(b"original".to_vec());
        assert_eq!(
            StdoutFormat::BashString
                .native_value(&preview, &inline, 8192)
                .unwrap()["stdout"],
            "original"
        );
        let reference = StdoutRef {
            artifact_id: ArtifactId::new("artifact_1"),
            bytes: 1_048_577,
            sha256: "a".repeat(64),
        };
        let content = StdoutContent::Artifact(reference.clone());
        assert!(
            StdoutFormat::BashString
                .native_value(&preview, &content, 512)
                .is_err()
        );
        let value = StdoutFormat::Bash
            .native_value(&preview, &content, 512)
            .unwrap();
        assert!(rustx_bounded_file::json_fits(&value, 512));
        assert_eq!(
            serde_json::from_value::<BashStdout>(value["stdout"].clone()).unwrap(),
            BashStdout::Artifact(reference)
        );
        let capture = BoundedStdoutCapture::new(StdoutFormat::Bash, 512);
        capture.publish(Err("storage unavailable".into()));
        capture.publish(Ok(content));
        assert_eq!(capture.take_complete().unwrap_err(), "storage unavailable");
        capture.finish();
        assert!(capture.take_complete().is_err());
    }

    #[test]
    fn structured_bytes_require_eof_and_never_substitute_a_truncated_preview() {
        let capture = BoundedStdoutCapture::new(StdoutFormat::Code, 4);
        capture.push(&[0xff, 0x00]);
        capture.push(&[0xc3, 0xa9]);
        assert!(capture.take_complete().is_err());
        capture.finish();
        assert_eq!(
            capture.take_complete().unwrap(),
            StdoutContent::Inline(vec![0xff, 0x00, 0xc3, 0xa9])
        );
        assert!(capture.take_complete().is_err());

        let overflow = BoundedStdoutCapture::new(StdoutFormat::Code, 4);
        overflow.push(b"1234");
        overflow.push(b"5");
        overflow.push(b"6789");
        overflow.finish();
        assert_eq!(
            overflow.take_complete(),
            Err("structured stdout exceeds its byte bound".into())
        );
    }
}
