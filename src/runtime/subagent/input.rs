use std::io::Write as _;
use std::path::Path;
use std::sync::Arc;

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use super::ipc::{DelegationFrame, MAX_FRAME_BYTES};
use crate::runtime::identity::ConversationId;
use crate::tools::ArtifactStore;
use crate::tools::text_input::{TextInput, TextRef};
use rustx_transcript::message::content::TextBlock;
use rustx_transcript::message::types::UserContentBlock;
use rustx_transcript::runtime::cancellation::CancellationSignal;

pub(super) const TASK_INLINE_BYTES: usize = 32 * 1024;
pub(super) const CONTEXT_INLINE_BYTES: usize = 64 * 1024;
pub type ActivationTask = ActivationText<TASK_INLINE_BYTES>;
pub type ActivationContext = ActivationText<CONTEXT_INLINE_BYTES>;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(crate) enum DelegationText<R> {
    Inline(String),
    Reference(R),
}

/// Immutable input before the child identity is allocated. Cloning a start
/// spec never duplicates a long task or context. Callers cannot name a file.
#[derive(Debug, Clone)]
pub struct ActivationText<const INLINE: usize>(Source);

#[derive(Debug, Clone)]
enum Source {
    Text(Arc<String>),
    Artifact(TextRef, ArtifactStore),
}

impl<const INLINE: usize> From<String> for ActivationText<INLINE> {
    fn from(text: String) -> Self {
        Self(Source::Text(Arc::new(text)))
    }
}

impl<const INLINE: usize> From<&str> for ActivationText<INLINE> {
    fn from(text: &str) -> Self {
        text.to_owned().into()
    }
}

impl<const INLINE: usize> ActivationText<INLINE> {
    pub(crate) fn bind(input: TextInput<String>, store: &ArtifactStore) -> Self {
        match input {
            TextInput::Inline(text) => text.into(),
            TextInput::Reference(source) => Self(Source::Artifact(source, store.clone())),
        }
    }

    pub(super) fn text(&self) -> Option<&str> {
        match &self.0 {
            Source::Text(text) => Some(text),
            Source::Artifact(..) => None,
        }
    }

    fn needs_store(&self) -> bool {
        self.text().is_none_or(|text| text.len() > INLINE)
    }

    fn stage(
        self,
        store: Option<&ArtifactStore>,
        cancel: &CancellationSignal,
        allow_blank: bool,
    ) -> Result<WireText, String> {
        if let Some(text) = self.text().filter(|_| !self.needs_store()) {
            return Ok(DelegationText::Inline(text.to_owned()));
        }
        let store = store.ok_or("missing child input store")?;
        let artifact_id = store.create_artifact().map_err(|e| e.to_string())?;
        let mut writer = store.open_writer(&artifact_id).map_err(|e| e.to_string())?;
        let source = match self.0 {
            Source::Artifact(source, owner) => {
                let nonblank = source
                    .copy_verified(&owner, &mut writer, || cancel.is_cancelled())
                    .map_err(|e| e.to_string())?;
                if !nonblank && !allow_blank {
                    return Err("task must contain nonblank text".into());
                }
                TextRef {
                    artifact_id,
                    ..source
                }
            }
            Source::Text(text) => {
                let mut digest = Sha256::new();
                for chunk in text.as_bytes().chunks(CONTEXT_INLINE_BYTES) {
                    if cancel.is_cancelled() {
                        return Err("delegation cancelled".into());
                    }
                    writer.write_all(chunk).map_err(|e| e.to_string())?;
                    digest.update(chunk);
                }
                TextRef {
                    artifact_id,
                    bytes: text.len() as u64,
                    sha256: format!("{:x}", digest.finalize()),
                }
            }
        };
        writer.finish().map_err(|e| e.to_string())?;
        Ok(DelegationText::Reference(source))
    }
}

pub(crate) type WireText = DelegationText<TextRef>;

impl WireText {
    fn resolve(
        self,
        root: &Path,
        child: &ArtifactStore,
        inline: usize,
        can_read: bool,
        allow_blank: bool,
        cancel: &CancellationSignal,
    ) -> Result<String, String> {
        let source = match self {
            Self::Inline(text) if text.len() <= inline => return Ok(text),
            Self::Inline(_) => return Err("oversized inline delegation".into()),
            Self::Reference(source) => source,
        };
        let staged = ArtifactStore::new(child.conversation_id().clone(), root.join("delegation"))
            .map_err(|e| e.to_string())?;
        let direct = if can_read {
            inline
        } else {
            CONTEXT_INLINE_BYTES
        };
        if source.bytes <= direct as u64 {
            let mut body = Vec::new();
            source
                .copy_verified(&staged, &mut body, || cancel.is_cancelled())
                .map_err(|e| e.to_string())?;
            return String::from_utf8(body).map_err(|e| e.to_string());
        }
        if !can_read {
            return Err("delegated text above 64 KiB requires the child Read capability".into());
        }
        let id = child.create_artifact().map_err(|e| e.to_string())?;
        let mut writer = child.open_writer(&id).map_err(|e| e.to_string())?;
        let nonblank = source
            .copy_verified(&staged, &mut writer, || cancel.is_cancelled())
            .map_err(|e| e.to_string())?;
        if !allow_blank && !nonblank {
            return Err("empty delegated task".into());
        }
        writer.finish().map_err(|e| e.to_string())?;
        let reader = ArtifactStore::open_owned_reader(child.root(), child.conversation_id(), &id)
            .map_err(|e| e.to_string())?;
        let path = crate::tools::text_input::delegation_path(&id, &reader.version(), 0);
        let page = crate::tools::text_input::read_page(child, &path).map_err(|e| e.to_string())?;
        let preview = &page[..page.floor_char_boundary(4096)];
        Ok(format!(
            "Delegated text ({} bytes, SHA-256 {}). Read from {path} for the complete text.\n{preview}",
            source.bytes, source.sha256
        ))
    }
}

impl DelegationFrame {
    pub(super) async fn stage(
        admission: &super::ActivationAdmission,
        root: &Path,
        child: &ConversationId,
        cancel: &CancellationSignal,
    ) -> Result<Self, String> {
        let cancel = cancel.clone();
        let task = admission.task.clone();
        let context = admission.context.clone();
        let attachments = admission.attachments.clone();
        let needs_store =
            task.needs_store() || context.as_ref().is_some_and(ActivationText::needs_store);
        let frame = move |store: Option<&ArtifactStore>| {
            let frame = Self {
                task: task.stage(store, &cancel, !attachments.is_empty())?,
                context: context
                    .map(|text| text.stage(store, &cancel, true))
                    .transpose()?,
                attachments,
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
        child: &ArtifactStore,
        can_read: bool,
        cancel: &CancellationSignal,
    ) -> Result<Vec<UserContentBlock>, String> {
        if matches!(self.task, WireText::Inline(_))
            && !matches!(self.context, Some(WireText::Reference(_)))
        {
            return self.into_content(root, child, can_read, cancel);
        }
        let root = root.to_owned();
        let child = child.clone();
        let cancel = cancel.clone();
        tokio::task::spawn_blocking(move || self.into_content(&root, &child, can_read, &cancel))
            .await
            .map_err(|error| error.to_string())?
    }

    fn into_content(
        self,
        root: &Path,
        child: &ArtifactStore,
        can_read: bool,
        cancel: &CancellationSignal,
    ) -> Result<Vec<UserContentBlock>, String> {
        let mut content = Vec::new();
        if let Some(context) = self.context {
            content.push(UserContentBlock::Text(TextBlock {
                text: format!(
                    "Context supplied by the delegating agent:\n{}",
                    context.resolve(root, child, CONTEXT_INLINE_BYTES, can_read, true, cancel)?
                ),
            }));
        }
        let task = self.task.resolve(
            root,
            child,
            TASK_INLINE_BYTES,
            can_read,
            !self.attachments.is_empty(),
            cancel,
        )?;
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
    use {
        crate::runtime::subagent::{ActivationAdmission, SubagentTerminalMode},
        rustx_events::runtime::subagent::AgentActivationOrigin,
    };

    fn admission(task: String, context: String) -> ActivationAdmission {
        ActivationAdmission {
            task: task.into(),
            context: Some(context.into()),
            attachments: Vec::new(),
            origin: AgentActivationOrigin::ClientControl,
            terminal: SubagentTerminalMode::Normal,
            approval_mode:
                rustx_declarations::runtime::permission::mode::ExecutionPermissionMode::FullAccess,
        }
    }

    #[tokio::test]
    async fn representation_counts_utf8_bytes_and_verifies_the_exact_child_owned_source() {
        let dir = tempfile::tempdir().unwrap();
        let child = ConversationId::new("conv_5d71cacf-35af-790f-8022-fe16cd1b9fe0");
        let other =
            ArtifactStore::new(ConversationId::generate(), dir.path().join("other")).unwrap();
        let cancel = CancellationSignal::new();
        let mut task = "🙂".repeat(TASK_INLINE_BYTES / 4);
        let mut context = "é".repeat(CONTEXT_INLINE_BYTES / 2);
        let inline = DelegationFrame::stage(
            &admission(task.clone(), context.clone()),
            dir.path(),
            &child,
            &cancel,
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
            &cancel,
        )
        .await
        .unwrap();
        let child = ArtifactStore::new(child, dir.path().join("child")).unwrap();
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
            assert_eq!(source.bytes, expected.len() as u64);
            assert_eq!(
                source.sha256,
                format!("{:x}", Sha256::digest(expected.as_bytes()))
            );
        }
        assert!(
            decoded
                .clone()
                .materialize(dir.path(), &other, true, &cancel)
                .await
                .is_err()
        );
        let mut bad = decoded.clone();
        let WireText::Reference(source) = &mut bad.task else {
            unreachable!()
        };
        source.sha256.clear();
        assert!(
            bad.materialize(dir.path(), &child, true, &cancel)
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
            bad.materialize(dir.path(), &child, true, &cancel)
                .await
                .unwrap_err()
                .contains("length")
        );
        let mut bad = decoded.clone();
        bad.task = WireText::Inline(task.clone());
        assert!(
            bad.materialize(dir.path(), &child, true, &cancel)
                .await
                .is_err()
        );
        let blocks = decoded
            .materialize(dir.path(), &child, true, &cancel)
            .await
            .unwrap();
        let [UserContentBlock::Text(first), UserContentBlock::Text(last)] = blocks.as_slice()
        else {
            panic!("context and task")
        };
        assert!(
            first
                .text
                .starts_with("Context supplied by the delegating agent:\n")
        );
        check_pages(&child, &first.text, &context);
        check_pages(&child, &last.text, &task);
    }

    fn check_pages(store: &ArtifactStore, message: &str, expected: &str) {
        assert!(message.len() < CONTEXT_INLINE_BYTES);
        let mut path = message
            .split("Read from ")
            .nth(1)
            .unwrap()
            .split_whitespace()
            .next()
            .unwrap()
            .to_owned();
        let mut remaining = expected;
        loop {
            let page = crate::tools::text_input::read_page(store, &path).unwrap();
            if let Some((text, next)) = page.rsplit_once("\n[Continue with read path ") {
                remaining = remaining.strip_prefix(text).unwrap();
                path = next.strip_suffix(']').unwrap().to_owned();
            } else {
                assert_eq!(page, remaining);
                break;
            }
        }
    }

    #[tokio::test]
    async fn larger_than_frame_bodies_round_trip_and_oversized_metadata_is_rejected() {
        let dir = tempfile::tempdir().unwrap();
        let child = ConversationId::new("conv_5d71cacf-35af-790f-8022-fe16cd1b9fe0");
        let task = format!("a{}\r\n尾", "🦀".repeat(4 * 1024 * 1024));
        let parent =
            ArtifactStore::new(ConversationId::generate(), dir.path().join("parent")).unwrap();
        let id = parent.create_artifact().unwrap();
        let mut writer = parent.open_writer(&id).unwrap();
        writer.write_all(task.as_bytes()).unwrap();
        writer.finish().unwrap();
        let source = TextRef {
            artifact_id: id,
            bytes: task.len() as u64,
            sha256: format!("{:x}", Sha256::digest(&task)),
        };
        let mut input = admission(String::new(), String::new());
        input.task = ActivationTask::bind(TextInput::Reference(source.clone()), &parent);
        input.context = Some(ActivationContext::bind(
            TextInput::Reference(source),
            &parent,
        ));
        let cancel = CancellationSignal::new();
        let frame = DelegationFrame::stage(&input, dir.path(), &child, &cancel)
            .await
            .unwrap();
        assert!(serde_json::to_vec(&frame).unwrap().len() < 1024);
        drop(input);
        drop(parent);
        std::fs::remove_dir_all(dir.path().join("parent")).unwrap();
        let store = ArtifactStore::new(child.clone(), dir.path().join("child")).unwrap();
        let stopped = CancellationSignal::new();
        stopped.cancel();
        assert!(
            frame
                .clone()
                .materialize(dir.path(), &store, true, &stopped)
                .await
                .unwrap_err()
                .contains("cancelled")
        );
        let blocks = frame
            .materialize(dir.path(), &store, true, &cancel)
            .await
            .unwrap();
        drop(store);
        std::fs::remove_dir_all(dir.path().join("delegation")).unwrap();
        let reopened = ArtifactStore::new(child.clone(), dir.path().join("child")).unwrap();
        assert_eq!(blocks.len(), 2);
        for block in blocks {
            let UserContentBlock::Text(text) = block else {
                panic!("expected ordinary inbound text")
            };
            check_pages(&reopened, &text.text, &task);
        }
        let mut oversized = admission("task".into(), "context".into());
        oversized
            .attachments
            .push(rustx_transcript::message::content::UploadedFileRef {
                name: "\n".repeat(MAX_FRAME_BYTES / 2),
                batch_id: "batch".into(),
            });
        assert!(
            DelegationFrame::stage(&oversized, dir.path(), &child, &cancel)
                .await
                .unwrap_err()
                .contains("control frame")
        );
    }
}
