//! Immutable canonical bodies beyond the hot selection live in an anonymous file.
//! File offsets are append-only, including across clones of a warm frozen cut.
use super::{Arc, FrozenModelInput, InputNode, MessageBlock, ModelInputMessage, Mutex, OnceLock};
use crate::context::resources::COMPACTION_RESOURCE_BYTES_MAX;
use sha2::{Digest, Sha256};
use std::fs::File;
use std::io::{self, Read, Seek, SeekFrom, Write};

#[derive(Clone, Debug, Default)]
pub(super) struct HistoryStorage {
    pub resident_bytes: usize,
    file: Option<Arc<Mutex<File>>>,
}

#[derive(Debug)]
pub(super) struct StoredBody {
    file: Arc<Mutex<File>>,
    offset: u64,
    length: usize,
}

impl HistoryStorage {
    pub fn admit(
        &mut self,
        message: &MessageBlock,
        length: usize,
    ) -> io::Result<Option<Arc<StoredBody>>> {
        if length <= COMPACTION_RESOURCE_BYTES_MAX - self.resident_bytes {
            self.resident_bytes += length;
            return Ok(None);
        }
        if self.file.is_none() {
            self.file = Some(Arc::new(Mutex::new(tempfile::tempfile()?)));
        }
        let file = self.file.as_ref().expect("opened history spool");
        let bytes = serde_json::to_vec(message)?;
        if bytes.len() != length {
            return Err(io::Error::other("canonical history encoding changed"));
        }
        let mut writer = file
            .lock()
            .map_err(|_| io::Error::other("history spool lock"))?;
        let offset = writer.seek(SeekFrom::End(0))?;
        writer.write_all(&bytes)?;
        Ok(Some(Arc::new(StoredBody {
            file: file.clone(),
            offset,
            length,
        })))
    }
}

impl InputNode {
    pub(super) fn lease(&self) -> io::Result<Arc<ModelInputMessage>> {
        if let Some(actual) = &self.actual {
            return Ok(actual.clone());
        }
        let (Some(body), Some(FrozenModelInput::Original(reference))) =
            (&self.stored, self.frozen_input())
        else {
            return Err(io::Error::other("missing selected history body"));
        };
        let mut bytes = vec![0; body.length];
        {
            let mut file = body
                .file
                .lock()
                .map_err(|_| io::Error::other("history spool lock"))?;
            file.seek(SeekFrom::Start(body.offset))?;
            file.read_exact(&mut bytes)?;
        }
        if format!("{:x}", Sha256::digest(&bytes)) != reference.content_digest {
            return Err(io::Error::other("selected history body digest mismatch"));
        }
        let message: MessageBlock = serde_json::from_slice(&bytes)?;
        if message.id() != &reference.message_id {
            return Err(io::Error::other("selected history body identity mismatch"));
        }
        Ok(Arc::new(ModelInputMessage::Canonical(message)))
    }

    pub(super) fn restore_mut(&mut self) {
        self.actual = Some(self.lease().expect("read selected history before editing"));
        self.stored = None;
    }
}

/// Explicit borrowed access needs stable addresses until the caller releases
/// its selection. Never pin those reads in the shared manifest or warm owner.
#[derive(Default, Debug)]
pub(super) struct BorrowedBodies(OnceLock<Box<[OnceLock<Arc<ModelInputMessage>>]>>);
impl Clone for BorrowedBodies {
    fn clone(&self) -> Self {
        Self::default()
    }
}
impl BorrowedBodies {
    pub fn get<'a>(
        &'a self,
        node: &'a InputNode,
        index: usize,
        len: usize,
    ) -> &'a ModelInputMessage {
        if let Some(actual) = node.actual.as_deref() {
            return actual;
        }
        let slots = self
            .0
            .get_or_init(|| (0..len).map(|_| OnceLock::new()).collect());
        slots[index].get_or_init(|| node.lease().expect("read selected history body"))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::message::types::{InboundKind, UserMessageBlock, UserSource};
    use crate::model::selected_input::SelectedInputManifest;
    use rustx_identity::{ConversationId, MessageId};

    #[test]
    fn damaged_spill_fails_reads_and_serialization_without_losing_the_cut() {
        let scope = ConversationId::generate();
        let mut selected = SelectedInputManifest::from_messages(&scope, std::iter::empty());
        selected.history.resident_bytes = COMPACTION_RESOURCE_BYTES_MAX;
        let message = MessageBlock::User(UserMessageBlock {
            id: MessageId::new("spilled"),
            source: UserSource::Human,
            kind: InboundKind::Message,
            content: Vec::new(),
            timestamp: None,
        });
        selected
            .append_history(&scope, Arc::new(message.into()))
            .unwrap();
        let input = selected.messages();
        assert!(input.try_shared(0).is_ok());
        let mut file = selected.history.file.as_ref().unwrap().lock().unwrap();
        file.rewind().unwrap();
        file.write_all(b"!").unwrap();
        drop(file);
        assert!(
            input
                .try_shared(0)
                .unwrap_err()
                .to_string()
                .contains("digest mismatch")
        );
        assert!(serde_json::to_writer(io::sink(), &input).is_err());
        assert_eq!(input.len(), 1);
    }
}
