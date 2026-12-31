use super::ProjectionCheckpoint;
use crate::ConversationStoreError;
use rustx_types::context::checkpoint::{CheckpointCandidate, CheckpointMessage};
use rustx_types::context::occupancy::ContextOccupancy;
use rustx_types::runtime::identity::{CheckpointId, MessageId};
use std::io::{BufReader, BufWriter, Write};
use std::sync::Arc;
use tempfile::NamedTempFile;

#[derive(Debug)]
pub(crate) struct CheckpointOriginals {
    pub id: CheckpointId,
    pub generation: u64,
    pub base_frontier: u64,
    pub ids: Vec<MessageId>,
}

impl CheckpointOriginals {
    pub(crate) fn verified(
        candidate: &CheckpointCandidate,
        generation: u64,
    ) -> Result<Arc<Self>, ConversationStoreError> {
        let mut ids = Vec::new();
        for item in candidate.items.iter() {
            if let CheckpointMessage::Original(reference) = &item?.message {
                ids.push(reference.message_id.clone());
            }
        }
        Ok(Arc::new(Self {
            id: candidate.checkpoint_id.clone(),
            generation,
            base_frontier: candidate.base_frontier.0,
            ids,
        }))
    }
}

#[derive(Debug, Clone)]
struct Head {
    originals: Arc<CheckpointOriginals>,
    occupancy: Option<ContextOccupancy>,
    max_ledger: u64,
    max_activation: u64,
}

#[derive(Debug, Default, Clone)]
pub struct LineageProjections {
    file: Option<Arc<NamedTempFile>>,
    count: usize,
    head: Option<Head>,
}

fn storage(error: impl std::fmt::Display) -> ConversationStoreError {
    ConversationStoreError::Storage(format!("lineage checkpoint stream: {error}"))
}

impl LineageProjections {
    pub fn len(&self) -> usize {
        self.count
    }
    pub fn is_empty(&self) -> bool {
        self.count == 0
    }

    pub(crate) fn originals(&self) -> Option<&Arc<CheckpointOriginals>> {
        self.head.as_ref().map(|head| &head.originals)
    }

    pub(crate) fn activation(&self) -> u64 {
        self.originals().map_or(0, |head| head.generation)
    }

    pub(crate) fn occupancy(&self) -> Option<(u64, &Option<ContextOccupancy>)> {
        self.head
            .as_ref()
            .map(|head| (head.originals.base_frontier, &head.occupancy))
    }

    pub(crate) fn through(
        &self,
        ledger: u64,
        activation: u64,
    ) -> Result<Self, ConversationStoreError> {
        if self
            .head
            .as_ref()
            .is_none_or(|head| head.max_ledger <= ledger && head.max_activation <= activation)
        {
            return Ok(self.clone());
        }
        let mut selected = Self::default();
        for checkpoint in self.iter() {
            let checkpoint = checkpoint?;
            if checkpoint.activation.activation.0 <= activation
                && checkpoint.activation.ledger.0 <= ledger
            {
                selected.push(&checkpoint)?;
            }
        }
        Ok(selected)
    }

    /// # Errors
    /// Fails on a shared snapshot or an incomplete spool write.
    pub fn push(
        &mut self,
        checkpoint: &ProjectionCheckpoint,
    ) -> Result<(), ConversationStoreError> {
        let generation = checkpoint.activation.activation.0;
        let originals = CheckpointOriginals::verified(&checkpoint.candidate, generation)?;
        if self.file.is_none() {
            self.file = Some(Arc::new(NamedTempFile::new().map_err(storage)?));
        }
        let file = self
            .file
            .as_mut()
            .and_then(Arc::get_mut)
            .ok_or_else(|| storage("shared snapshot"))?;
        let mut writer = BufWriter::new(file);
        serde_json::to_writer(&mut writer, checkpoint).map_err(storage)?;
        writer.flush().map_err(storage)?;
        self.count += 1;
        self.head = Some(Head {
            originals,
            occupancy: checkpoint.occupancy.clone(),
            max_ledger: self
                .head
                .as_ref()
                .map_or(0, |head| head.max_ledger)
                .max(checkpoint.activation.ledger.0),
            max_activation: self
                .head
                .as_ref()
                .map_or(0, |head| head.max_activation)
                .max(generation),
        });
        Ok(())
    }

    /// Each reader owns its cursor. A short stream must never silently shorten a fork.
    pub fn iter(
        &self,
    ) -> impl Iterator<Item = Result<ProjectionCheckpoint, ConversationStoreError>> + '_ {
        let mut reader = self.file.as_ref().map(|file| {
            file.reopen().map(|file| {
                serde_json::Deserializer::from_reader(BufReader::new(file))
                    .into_iter::<ProjectionCheckpoint>()
            })
        });
        (0..self.count).map(move |_| {
            let stream = reader
                .as_mut()
                .ok_or_else(|| storage("missing stream"))?
                .as_mut()
                .map_err(|error| storage(&*error))?;
            let checkpoint = stream
                .next()
                .ok_or_else(|| storage("short stream"))?
                .map_err(storage)?;
            if checkpoint.candidate.fingerprint() != checkpoint.fingerprint {
                return Err(storage("checkpoint fingerprint changed"));
            }
            Ok(checkpoint)
        })
    }
}

impl TryFrom<Vec<ProjectionCheckpoint>> for LineageProjections {
    type Error = ConversationStoreError;

    fn try_from(checkpoints: Vec<ProjectionCheckpoint>) -> Result<Self, Self::Error> {
        let mut stream = Self::default();
        for checkpoint in checkpoints {
            stream.push(&checkpoint)?;
        }
        Ok(stream)
    }
}

impl PartialEq for LineageProjections {
    fn eq(&self, other: &Self) -> bool {
        self.count == other.count
            && self
                .iter()
                .zip(other.iter())
                .all(|pair| matches!(pair, (Ok(a), Ok(b)) if a == b))
    }
}
