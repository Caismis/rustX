//! UTF-8 tool input bound to a sealed artifact of the invoking conversation.
use crate::runtime::identity::ArtifactId;
use crate::tools::ArtifactStore;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::fmt::Write as _;
use std::io::{self, Write};

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(untagged)]
pub(crate) enum TextInput<T> {
    Inline(T),
    Reference(TextRef),
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub(crate) struct TextRef {
    pub artifact_id: ArtifactId,
    pub bytes: u64,
    /// Lowercase SHA-256 of the complete UTF-8 bytes.
    pub sha256: String,
}

pub(crate) const DELEGATION_PREFIX: &str = "/.rustx-output/delegation/";

pub(crate) fn delegation_path(id: &ArtifactId, version: &str, offset: u64) -> String {
    format!("{DELEGATION_PREFIX}{id}/{version}/{offset}")
}

/// The cursor includes the authenticated seal and byte offset. One long line
/// can therefore be read without a line-sized allocation or a prefix scan.
pub(crate) fn read_page(store: &ArtifactStore, path: &str) -> io::Result<String> {
    let invalid = || io::Error::other("invalid delegation continuation");
    let mut parts = path
        .strip_prefix(DELEGATION_PREFIX)
        .ok_or_else(invalid)?
        .split('/');
    let id = ArtifactId::new(parts.next().ok_or_else(invalid)?);
    let version = parts.next().ok_or_else(invalid)?;
    let offset: u64 = parts
        .next()
        .ok_or_else(invalid)?
        .parse()
        .map_err(|_| invalid())?;
    let reader = ArtifactStore::open_owned_reader(store.root(), store.conversation_id(), &id)
        .map_err(io::Error::other)?;
    if parts.next().is_some() || version != reader.version() || offset >= reader.len {
        return Err(invalid());
    }
    let mut page = reader.read_range(offset, rustx_execution_protocol::MAX_TEXT_BYTES - 512)?;
    if let Err(error) = std::str::from_utf8(&page) {
        if error.error_len().is_some() || offset + page.len() as u64 == reader.len {
            return Err(invalid());
        }
        page.truncate(error.valid_up_to());
    }
    let next = offset + page.len() as u64;
    let mut text = String::from_utf8(page).map_err(io::Error::other)?;
    if next < reader.len {
        write!(
            text,
            "\n[Continue with read path {}]",
            delegation_path(&id, version, next)
        )
        .map_err(io::Error::other)?;
    }
    Ok(text)
}

impl TextRef {
    /// The destination must stay private until verification succeeds. Return
    /// whether the text has any non-whitespace characters.
    pub fn copy_verified(
        &self,
        store: &ArtifactStore,
        mut out: impl Write,
        cancelled: impl Fn() -> bool,
    ) -> io::Result<bool> {
        let reader = ArtifactStore::open_owned_reader(
            store.root(),
            store.conversation_id(),
            &self.artifact_id,
        )
        .map_err(io::Error::other)?;
        if reader.len != self.bytes {
            return Err(io::Error::other("text input length mismatch"));
        }
        let mut digest = Sha256::new();
        let mut pending = Vec::new();
        let mut nonblank = false;
        reader.stream_verified(|chunk| {
            if cancelled() {
                return Err(io::Error::other("text input cancelled"));
            }
            pending.extend_from_slice(chunk);
            let valid = match std::str::from_utf8(&pending) {
                Ok(text) => text,
                Err(error) if error.error_len().is_none() => {
                    std::str::from_utf8(&pending[..error.valid_up_to()])
                        .map_err(io::Error::other)?
                }
                Err(error) => return Err(io::Error::other(error)),
            };
            nonblank |= !valid.trim().is_empty();
            pending.drain(..valid.len());
            digest.update(chunk);
            out.write_all(chunk)
        })?;
        if !pending.is_empty() || format!("{:x}", digest.finalize()) != self.sha256 {
            return Err(io::Error::other("text input integrity mismatch"));
        }
        Ok(nonblank)
    }
}
