use super::{
    ConversationId, PublicationFrame, PublicationStreamStart, StoreError, chunks,
    live_content::{LiveContent, OutputHead},
    storage,
};
use rustx_observation::content::{CONTENT_SAFE_INTEGER_MAX, ContentSource};
use std::sync::{Arc, Mutex};

pub(in crate::sqlite) struct HeldPublication {
    output: ReleasedOutput,
    persisted: usize,
}

struct Source {
    start: PublicationStreamStart,
    conversation: ConversationId,
    content: Mutex<LiveContent>,
}

/// A reader pins a prefix. The writer only appends frames and never locks the read index.
#[derive(Clone)]
pub struct ReleasedOutput {
    source: Arc<Source>,
    frames: imbl::Vector<Arc<PublicationFrame>>,
}

impl std::fmt::Debug for ReleasedOutput {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ReleasedOutput")
            .field("stream", &self.start().stream_id)
            .field("revision", &self.frames.len())
            .finish_non_exhaustive()
    }
}

impl ReleasedOutput {
    fn new(conversation: ConversationId, start: PublicationStreamStart) -> Self {
        Self {
            source: Arc::new(Source {
                start,
                conversation,
                content: Mutex::default(),
            }),
            frames: imbl::Vector::new(),
        }
    }

    #[cfg(any(test, feature = "test-hooks"))]
    pub fn test_frame(
        previous: Option<&Self>,
        conversation: ConversationId,
        start: PublicationStreamStart,
        frame: PublicationFrame,
    ) -> Self {
        let mut output = previous
            .cloned()
            .unwrap_or_else(|| Self::new(conversation, start));
        output.frames.push_back(Arc::new(frame));
        output
    }

    pub fn start(&self) -> &PublicationStreamStart {
        &self.source.start
    }
    pub(super) fn conversation(&self) -> &ConversationId {
        &self.source.conversation
    }
    pub fn revision(&self) -> u64 {
        self.frames.len() as u64
    }

    #[cfg(any(test, feature = "test-hooks"))]
    pub fn indexed_frames(&self) -> usize {
        self.source.content.lock().expect("read index").indexed()
    }

    pub fn frame(&self, sequence: u64) -> Option<&PublicationFrame> {
        self.frames
            .get(usize::try_from(sequence).ok()?)
            .map(Arc::as_ref)
    }

    fn read<T>(
        &self,
        through: u64,
        f: impl FnOnce(&LiveContent) -> Result<T, StoreError>,
    ) -> Result<T, StoreError> {
        if through > self.revision() {
            return Err(StoreError::InvalidReference("unreleased output".into()));
        }
        let mut content = self.source.content.lock().expect("output read index");
        while (content.indexed() as u64) < through {
            let next = content.indexed();
            content.index(&self.frames[next])?;
        }
        f(&content)
    }

    pub fn head(
        &self,
        through: u64,
        limit: usize,
        preview_bytes: usize,
    ) -> Result<OutputHead<'_>, StoreError> {
        self.read(through, |index| {
            index.head(self, through, limit, preview_bytes)
        })
    }
}

impl HeldPublication {
    pub(super) fn new(conversation: &ConversationId, start: &PublicationStreamStart) -> Self {
        Self {
            output: ReleasedOutput::new(conversation.clone(), start.clone()),
            persisted: 0,
        }
    }
    pub(in crate::sqlite) fn checkpointed(&self) -> bool {
        self.persisted != 0
    }
    pub(in crate::sqlite) fn frames(&self) -> impl Iterator<Item = &PublicationFrame> {
        self.output.frames.iter().map(Arc::as_ref)
    }
    pub(super) fn pending(&self) -> Vec<&PublicationFrame> {
        (self.persisted..self.output.frames.len())
            .map(|i| self.output.frames[i].as_ref())
            .collect()
    }
    pub(super) fn persisted(&mut self, count: usize) {
        self.persisted += count;
    }

    pub(super) fn hold(
        &mut self,
        frames: Vec<PublicationFrame>,
    ) -> Result<(ReleasedOutput, bool), StoreError> {
        let start = self.output.start();
        let mut next = self.output.revision();
        for frame in &frames {
            if frame.stream_id != start.stream_id
                || frame.message_id != start.message_id
                || frame.sequence != next
            {
                return Err(StoreError::PublicationViolation(
                    "held frames do not continue the open generation".into(),
                ));
            }
            next = next
                .checked_add(1)
                .filter(|n| *n <= CONTENT_SAFE_INTEGER_MAX)
                .ok_or_else(|| storage("publication sequence exhausted"))?;
        }
        let began = self.output.frames.len() == self.persisted;
        self.output.frames.extend(frames.into_iter().map(Arc::new));
        Ok((self.output.clone(), began))
    }

    pub(in crate::sqlite) fn matches(&self, start: &PublicationStreamStart) -> bool {
        self.output.start() == start
    }
}

impl crate::SessionReader {
    pub(in crate::sqlite) fn read_live_content<T>(
        &self,
        source: &ContentSource,
        read: impl FnOnce(&LiveContent, &PublicationStreamStart) -> Result<T, StoreError>,
    ) -> Result<T, StoreError> {
        let unavailable =
            || StoreError::InvalidReference("publication content source unavailable".into());
        let ContentSource::LivePublicationPrefix { stream_id, .. } = source else {
            return Err(unavailable());
        };
        let output = self
            .conn
            .held_publication
            .lock()
            .expect("held publication")
            .as_ref()
            .map(|live| &live.output)
            .filter(|output| output.start().stream_id == *stream_id)
            .cloned();
        if let Some(output) = output {
            return output.read(output.revision(), |content| read(content, output.start()));
        }
        self.read_transaction(|tx| {
            let record = chunks::read(tx, stream_id)?.ok_or_else(unavailable)?;
            super::live_content::verify_source(&record, source)?;
            let content = LiveContent::load(tx, &record)?;
            read(&content, &record)
        })
    }
}
