//! Delegation inputs are authored as complete text. Only the runtime can mint
//! a reference, scoped to one already reserved child incarnation. Its files
//! live until physical rollback/reap. Ordinary child inbound owns the durable
//! copy after acceptance, independent of those files and the parent.

use std::io::Write as _;
use std::path::Path;
use std::sync::Arc;

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use super::ipc::{DelegationFrame, MAX_FRAME_BYTES};
use crate::message::content::TextBlock;
use crate::message::types::UserContentBlock;
use crate::runtime::identity::{ArtifactId, ConversationId};
use crate::tools::ArtifactStore;

pub(super) const TASK_INLINE_BYTES: usize = 32 * 1024;
pub(super) const CONTEXT_INLINE_BYTES: usize = 64 * 1024;
pub type ActivationTask = ActivationText<TASK_INLINE_BYTES>;
pub type ActivationContext = ActivationText<CONTEXT_INLINE_BYTES>;

// Ordinary inbound needs contiguous UTF-8 text for both blocks at once.
// Bound that working set independently of the encoded control frame.
pub(super) const INBOUND_TEXT_BYTES: usize = 16 * 1024 * 1024;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(crate) enum DelegationText<R> {
    Inline(String),
    Reference(R),
}

/// Immutable input before the child identity is allocated. Cloning a start
/// spec never duplicates a long task or context. Callers cannot name a file.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(from = "String")]
pub struct ActivationText<const INLINE: usize>(DelegationText<Arc<String>>);

impl<const INLINE: usize> From<String> for ActivationText<INLINE> {
    fn from(text: String) -> Self {
        Self(if text.len() <= INLINE {
            DelegationText::Inline(text)
        } else {
            DelegationText::Reference(Arc::new(text))
        })
    }
}

impl<const INLINE: usize> From<&str> for ActivationText<INLINE> {
    fn from(text: &str) -> Self {
        text.to_owned().into()
    }
}

impl<const INLINE: usize> ActivationText<INLINE> {
    #[must_use]
    pub fn as_str(&self) -> &str {
        match &self.0 {
            DelegationText::Inline(text) => text,
            DelegationText::Reference(text) => text,
        }
    }

    fn stage(self, store: Option<&ArtifactStore>) -> Result<WireText, String> {
        let text = match self.0 {
            DelegationText::Inline(text) => return Ok(DelegationText::Inline(text)),
            DelegationText::Reference(text) => text,
        };
        let store = store.ok_or("missing child input store")?;
        let artifact_id = store.create_artifact().map_err(|e| e.to_string())?;
        let mut writer = store.open_writer(&artifact_id).map_err(|e| e.to_string())?;
        writer
            .write_all(text.as_bytes())
            .map_err(|e| e.to_string())?;
        writer.finish().map_err(|e| e.to_string())?;
        Ok(DelegationText::Reference(InputRef {
            artifact_id,
            bytes: text.len(),
            sha256: Sha256::digest(text.as_bytes()).into(),
        }))
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(crate) struct InputRef {
    artifact_id: ArtifactId,
    bytes: usize,
    sha256: [u8; 32],
}

pub(crate) type WireText = DelegationText<InputRef>;

impl WireText {
    fn bytes<const INLINE: usize>(&self) -> Result<usize, String> {
        match self {
            Self::Inline(text) if text.len() <= INLINE => Ok(text.len()),
            Self::Reference(source) if source.bytes > INLINE => Ok(source.bytes),
            _ => Err("noncanonical delegation input representation".into()),
        }
    }

    fn resolve(self, root: &Path, child: &ConversationId, prefix: &str) -> Result<String, String> {
        let source = match self {
            Self::Inline(text) if prefix.is_empty() => return Ok(text),
            Self::Inline(text) => return Ok(format!("{prefix}{text}")),
            Self::Reference(source) => source,
        };
        let reader =
            ArtifactStore::open_owned_reader(&root.join("delegation"), child, &source.artifact_id)
                .map_err(|e| e.to_string())?;
        if reader.len != source.bytes as u64 {
            return Err("delegation input length mismatch".into());
        }
        let mut body = Vec::with_capacity(prefix.len() + source.bytes);
        body.extend_from_slice(prefix.as_bytes());
        let mut digest = Sha256::new();
        reader
            .stream_verified(|chunk| {
                digest.update(chunk);
                body.extend_from_slice(chunk);
                Ok(())
            })
            .map_err(|e| e.to_string())?;
        if body.len() != prefix.len() + source.bytes
            || <[u8; 32]>::from(digest.finalize()) != source.sha256
        {
            return Err("delegation input integrity mismatch".into());
        }
        String::from_utf8(body).map_err(|_| "delegation input is not UTF-8".into())
    }
}

impl DelegationFrame {
    pub(super) async fn stage(
        admission: &super::ActivationAdmission,
        root: &Path,
        child: &ConversationId,
    ) -> Result<Self, String> {
        let task = admission.task.clone();
        let context = admission.context.clone();
        let attachments = admission.attachments.clone();
        let needs_store = matches!(task.0, DelegationText::Reference(_))
            || matches!(
                context.as_ref().map(|text| &text.0),
                Some(DelegationText::Reference(_))
            );
        let frame = move |store: Option<&ArtifactStore>| {
            let frame = Self {
                task: task.stage(store)?,
                context: context.map(|text| text.stage(store)).transpose()?,
                attachments,
                // The driver samples the watch again at delivery. False is
                // the larger JSON encoding of the two possible values.
                interaction_provider_available: false,
            };
            crate::context::resources::bounded_encoded_len(&frame, MAX_FRAME_BYTES - 1)
                .map_err(|_| "delegation envelope exceeds the control frame budget".to_owned())?;
            Ok(frame)
        };
        if !needs_store {
            return frame(None);
        }
        let directory = root.join("delegation");
        let child = child.clone();
        tokio::task::spawn_blocking(move || {
            std::fs::create_dir(&directory).map_err(|e| e.to_string())?;
            let store = ArtifactStore::new(child, directory).map_err(|e| e.to_string())?;
            frame(Some(&store))
        })
        .await
        .map_err(|e| e.to_string())?
    }

    pub(crate) async fn materialize(
        self,
        root: &Path,
        child: &ConversationId,
    ) -> Result<Vec<UserContentBlock>, String> {
        if matches!(self.task, WireText::Inline(_))
            && !matches!(self.context, Some(WireText::Reference(_)))
        {
            return self.into_content(root, child);
        }
        let root = root.to_owned();
        let child = child.clone();
        tokio::task::spawn_blocking(move || self.into_content(&root, &child))
            .await
            .map_err(|error| error.to_string())?
    }

    fn into_content(
        self,
        root: &Path,
        child: &ConversationId,
    ) -> Result<Vec<UserContentBlock>, String> {
        let task_bytes = self.task.bytes::<TASK_INLINE_BYTES>()?;
        let context_bytes = self
            .context
            .as_ref()
            .map(WireText::bytes::<CONTEXT_INLINE_BYTES>)
            .transpose()?
            .unwrap_or(0);
        if task_bytes.saturating_add(context_bytes) > INBOUND_TEXT_BYTES {
            return Err("delegation exceeds the child inbound materialization budget".into());
        }
        let mut content = Vec::new();
        if let Some(context) = self.context {
            content.push(UserContentBlock::Text(TextBlock {
                text: context.resolve(
                    root,
                    child,
                    "Context supplied by the delegating agent:\n",
                )?,
            }));
        }
        let task = self.task.resolve(root, child, "")?;
        if task.trim().is_empty() && self.attachments.is_empty() {
            return Err("empty delegated task".into());
        }
        content.push(UserContentBlock::Text(TextBlock { text: task }));
        content.extend(
            self.attachments
                .into_iter()
                .map(UserContentBlock::UploadedFile),
        );
        Ok(content)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::runtime::subagent::{
        ActivationAdmission, AgentActivationOrigin, SubagentTerminalMode,
    };

    fn admission(task: String, context: String) -> ActivationAdmission {
        ActivationAdmission {
            task: task.into(),
            context: Some(context.into()),
            attachments: Vec::new(),
            origin: AgentActivationOrigin::ClientControl,
            terminal: SubagentTerminalMode::Normal,
            approval_mode: crate::runtime::ApprovalMode::FullAccess,
        }
    }

    #[tokio::test]
    async fn representation_counts_utf8_bytes_and_verifies_the_exact_child_owned_source() {
        let dir = tempfile::tempdir().unwrap();
        let child = ConversationId::new("conv_5d71cacf-35af-790f-8022-fe16cd1b9fe0");
        let other = ConversationId::new("conv_70bbecdd-3617-7fdf-b79d-bb3881570201");
        let mut task = "🙂".repeat(TASK_INLINE_BYTES / 4);
        let mut context = "é".repeat(CONTEXT_INLINE_BYTES / 2);
        let inline = DelegationFrame::stage(
            &admission(task.clone(), context.clone()),
            dir.path(),
            &child,
        )
        .await
        .unwrap();
        assert_eq!(inline.task, WireText::Inline(task.clone()));
        assert_eq!(inline.context, Some(WireText::Inline(context.clone())));
        assert!(!dir.path().join("delegation").exists());

        task.push('!');
        context.push('\n');
        let frame = DelegationFrame::stage(
            &admission(task.clone(), context.clone()),
            dir.path(),
            &child,
        )
        .await
        .unwrap();
        let encoded = serde_json::to_vec(&frame).unwrap();
        assert!(encoded.len() < 1024);
        let decoded: DelegationFrame = serde_json::from_slice(&encoded).unwrap();
        for (field, expected) in [
            (&decoded.task, &task),
            (decoded.context.as_ref().unwrap(), &context),
        ] {
            let WireText::Reference(source) = field else {
                panic!("expected a sealed reference")
            };
            assert_eq!(source.bytes, expected.len());
            assert_eq!(
                source.sha256,
                <[u8; 32]>::from(Sha256::digest(expected.as_bytes()))
            );
        }
        assert!(
            decoded
                .clone()
                .materialize(dir.path(), &other)
                .await
                .is_err()
        );
        let mut bad = decoded.clone();
        let WireText::Reference(source) = &mut bad.task else {
            unreachable!()
        };
        source.sha256[0] ^= 1;
        assert!(
            bad.materialize(dir.path(), &child)
                .await
                .unwrap_err()
                .contains("integrity")
        );
        let mut bad = decoded.clone();
        let WireText::Reference(source) = bad.context.as_mut().unwrap() else {
            unreachable!()
        };
        source.bytes += 1;
        assert!(
            bad.materialize(dir.path(), &child)
                .await
                .unwrap_err()
                .contains("length")
        );
        let mut bad = decoded.clone();
        bad.task = WireText::Inline(task.clone());
        assert!(bad.materialize(dir.path(), &child).await.is_err());
        let blocks = decoded.materialize(dir.path(), &child).await.unwrap();
        let [UserContentBlock::Text(first), UserContentBlock::Text(last)] = blocks.as_slice()
        else {
            panic!("context and task")
        };
        assert_eq!(
            first.text,
            format!("Context supplied by the delegating agent:\n{context}")
        );
        assert_eq!(last.text, task);
    }

    #[tokio::test]
    async fn larger_than_frame_bodies_round_trip_and_oversized_metadata_is_rejected() {
        let dir = tempfile::tempdir().unwrap();
        let child = ConversationId::new("conv_5d71cacf-35af-790f-8022-fe16cd1b9fe0");
        let task = format!("{}\r\n尾", "\"\\".repeat(MAX_FRAME_BYTES / 2));
        let input = admission(task.clone(), "context".into());
        let frame = DelegationFrame::stage(&input, dir.path(), &child)
            .await
            .unwrap();
        assert!(serde_json::to_vec(&frame).unwrap().len() < 1024);
        let blocks = frame.materialize(dir.path(), &child).await.unwrap();
        assert!(matches!(&blocks[1], UserContentBlock::Text(text) if text.text == task));
        let mut oversized = admission("task".into(), "context".into());
        oversized
            .attachments
            .push(crate::message::content::UploadedFileRef {
                name: "\n".repeat(MAX_FRAME_BYTES / 2),
                batch_id: "batch".into(),
            });
        assert!(
            DelegationFrame::stage(&oversized, dir.path(), &child)
                .await
                .unwrap_err()
                .contains("control frame")
        );
    }
}
