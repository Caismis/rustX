use super::{Value, WorkflowExecutionContext, WorkflowRunError};
use crate::tools::artifacts::{ArtifactReadHandle, ArtifactStore, seal};
use base64::{Engine as _, engine::general_purpose::STANDARD};
use rustx_transcript::runtime::cancellation::ExecutionCancellation;
use rustx_transcript::tools::output::stdout::BashStdout;
use rustx_transcript::tools::output::stdout::StdoutRef;
use serde::Deserialize as _;
use serde_json::json;
use sha2::{Digest as _, Sha256};
use std::collections::BTreeMap;
use std::sync::{Arc, Mutex};

pub(super) const MARKER: &str = "x-rustx-content-ref";
pub(super) const PAGE_BYTES: usize = seal::CHUNK;
const MAX_SAFE_BYTES: u64 = (1_u64 << 53) - 1;

/// Base64 needs no JSON escaping. Both counters are safe integers, and
/// false is the longer boolean spelling. Charge only the requested page.
pub(super) fn page_bound(limit: u32) -> usize {
    let wrapper =
        json!({"base64":"", "next_offset":MAX_SAFE_BYTES,"bytes":MAX_SAFE_BYTES,"eof":false});
    serde_json::to_vec(&wrapper).expect("content page").len() + (limit as usize).div_ceil(3) * 4
}

pub(super) fn schema() -> Value {
    json!({"type":"object", (MARKER):true})
}

pub(super) fn declared(schema: &Value) -> bool {
    schema.get(MARKER) == Some(&Value::Bool(true))
}

pub(super) fn page_schema() -> Value {
    json!({"type":"object", "properties":{
        "base64":{"type":"string", "maxLength":PAGE_BYTES.div_ceil(3) * 4},
        "next_offset":{"type":"integer"}, "bytes":{"type":"integer"}, "eof":{"type":"boolean"}
    }, "required":["base64","next_offset","bytes","eof"], "additionalProperties":false})
}

fn invalid() -> WorkflowRunError {
    WorkflowRunError::InvalidValue("invalid or unavailable Workflow ContentRef".into())
}

pub(super) fn parse(value: &Value) -> Result<BashStdout, WorkflowRunError> {
    if !rustx_bounded_file::json_fits(value, rustx_transcript::runtime::workflow::MAX_VALUE_BYTES) {
        return Err(invalid());
    }
    let content = BashStdout::deserialize(value).map_err(|_| invalid())?;
    if let BashStdout::Artifact(reference) = &content {
        let id = reference.artifact_id.as_str();
        let ordinal = id
            .strip_prefix("artifact_")
            .and_then(|s| s.parse::<u64>().ok())
            .ok_or_else(invalid)?;
        if ordinal == 0
            || id != format!("artifact_{ordinal}")
            || reference.bytes > MAX_SAFE_BYTES
            || reference.sha256.len() != 64
            || !reference
                .sha256
                .bytes()
                .all(|b| b.is_ascii_hexdigit() && !b.is_ascii_uppercase())
        {
            return Err(invalid());
        }
    }
    Ok(content)
}

pub(super) fn visit(
    schema: &Value,
    value: &Value,
    artifact: &mut impl FnMut(StdoutRef),
) -> Result<(), WorkflowRunError> {
    if declared(schema) {
        if let BashStdout::Artifact(reference) = parse(value)? {
            artifact(reference);
        }
    } else if let (Some(fields), Some(properties)) = (value.as_object(), schema.get("properties")) {
        for (key, field) in fields {
            if let Some(property) = properties.get(key) {
                visit(property, field, artifact)?;
            }
        }
    } else if let (Some(items), Some(item_schema)) = (value.as_array(), schema.get("items")) {
        for item in items {
            visit(item_schema, item, artifact)?;
        }
    }
    Ok(())
}

type VerifiedDigests = BTreeMap<(String, [u8; 32]), String>;

#[derive(Clone, Default)]
pub(super) struct ContentAccess {
    digests: Arc<Mutex<VerifiedDigests>>,
}

impl ContentAccess {
    fn open(
        &self,
        store: &ArtifactStore,
        reference: &StdoutRef,
        cancellation: &ExecutionCancellation,
    ) -> Result<ArtifactReadHandle, WorkflowRunError> {
        if cancellation.is_cancelled() {
            return Err(WorkflowRunError::from_cancellation(cancellation));
        }
        let open_owned = || {
            let reader = ArtifactStore::open_owned_reader(
                store.root(),
                store.conversation_id(),
                &reference.artifact_id,
            )
            .map_err(|_| invalid())?;
            if reader.len != reference.bytes {
                return Err(invalid());
            }
            Ok(reader)
        };
        let reader = open_owned()?;
        let seal = *reader.seal.digest();
        let key = (reference.artifact_id.as_str().to_owned(), seal);
        let cached = self
            .digests
            .lock()
            .expect("content digests")
            .get(&key)
            .cloned();
        if let Some(digest) = cached {
            if digest != reference.sha256 {
                return Err(invalid());
            }
            return Ok(reader);
        }
        let mut hash = Sha256::new();
        reader
            .stream_verified(|chunk| {
                if cancellation.is_cancelled() {
                    return Err(std::io::ErrorKind::Interrupted.into());
                }
                hash.update(chunk);
                Ok(())
            })
            .map_err(|_| {
                if cancellation.is_cancelled() {
                    WorkflowRunError::from_cancellation(cancellation)
                } else {
                    invalid()
                }
            })?;
        if format!("{:x}", hash.finalize()) != reference.sha256 {
            return Err(invalid());
        }
        let reader = open_owned()?;
        if *reader.seal.digest() != seal {
            return Err(invalid());
        }
        let mut digests = self.digests.lock().expect("content digests");
        if digests.len() == 64 {
            digests.pop_first();
        }
        digests.insert(key, reference.sha256.clone());
        Ok(reader)
    }
}

impl WorkflowExecutionContext {
    fn content_store(&self) -> Result<ArtifactStore, WorkflowRunError> {
        let store = self.native.runtime.artifacts();
        if store.conversation_id() != self.agent.resources().capability().conversation_id() {
            return Err(invalid());
        }
        Ok(store.clone())
    }

    pub(super) async fn authorize_content(
        &self,
        schema: &Value,
        value: &Value,
        cancellation: &ExecutionCancellation,
    ) -> Result<(), WorkflowRunError> {
        let mut references = Vec::new();
        visit(schema, value, &mut |reference| references.push(reference))?;
        if references.is_empty() {
            return Ok(());
        }
        let store = self.content_store()?;
        let access = self.content.clone();
        let cancellation = cancellation.clone();
        tokio::task::spawn_blocking(move || {
            for reference in references {
                access.open(&store, &reference, &cancellation)?;
            }
            Ok(())
        })
        .await
        .map_err(|_| invalid())?
    }

    pub(super) async fn read_content(
        &self,
        content: BashStdout,
        offset: u64,
        limit: u32,
        cancellation: &ExecutionCancellation,
    ) -> Result<Value, WorkflowRunError> {
        if cancellation.is_cancelled() {
            return Err(WorkflowRunError::from_cancellation(cancellation));
        }
        let limit = limit as usize;
        if !(1..=PAGE_BYTES).contains(&limit) {
            return Err(WorkflowRunError::InvalidValue(
                "invalid content page size".into(),
            ));
        }
        let (bytes, total) = match content {
            BashStdout::Inline { text } => {
                let start = usize::try_from(offset).map_err(|_| invalid())?;
                let remaining = text.as_bytes().get(start..).ok_or_else(invalid)?;
                (
                    remaining[..remaining.len().min(limit)].to_vec(),
                    text.len() as u64,
                )
            }
            BashStdout::Artifact(reference) => {
                if offset > reference.bytes {
                    return Err(invalid());
                }
                let access = self.content.clone();
                let store = self.content_store()?;
                let cancellation = cancellation.clone();
                tokio::task::spawn_blocking(move || {
                    let reader = access.open(&store, &reference, &cancellation)?;
                    let bytes = reader.read_range(offset, limit).map_err(|_| invalid())?;
                    Ok::<_, WorkflowRunError>((bytes, reader.len))
                })
                .await
                .map_err(|_| invalid())??
            }
        };
        let next = offset + bytes.len() as u64;
        Ok(
            json!({"base64":STANDARD.encode(bytes),"next_offset":next,"bytes":total,"eof":next==total}),
        )
    }
}
