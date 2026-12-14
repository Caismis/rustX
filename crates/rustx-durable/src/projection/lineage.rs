//! Frozen checkpoint stream shared by a lineage cut and its consumers.
use super::ProjectionCheckpoint;
use crate::ConversationStoreError;
use rustx_types::context::occupancy::ContextOccupancy;
use std::io::{BufReader, BufWriter, Write};
use std::sync::Arc;
use tempfile::NamedTempFile;

#[derive(Debug, Default, Clone)]
pub struct LineageProjections {
    file: Option<Arc<NamedTempFile>>,
    count: usize,
    pub(crate) last_activation: u64,
    pub(crate) last_occupancy: Option<(u64, Option<ContextOccupancy>)>,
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

    /// # Errors
    /// Fails on a shared snapshot or an incomplete spool write.
    pub fn push(
        &mut self,
        checkpoint: &ProjectionCheckpoint,
    ) -> Result<(), ConversationStoreError> {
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
        self.last_activation = checkpoint.activation.activation.0;
        self.last_occupancy = Some((
            checkpoint.candidate.base_frontier.0,
            checkpoint.occupancy.clone(),
        ));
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
