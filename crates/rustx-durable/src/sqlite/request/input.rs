use std::io::{BufWriter, Write};

use rusqlite::{Connection, OptionalExtension, params};
use rustx_types::context::checkpoint::CheckpointMessage;
use rustx_types::model::projected::{
    CanonicalMessageRef, DigestWriter, FrozenModelInput, ProjectedMessage, ProjectedUserKind,
};
use rustx_types::model::selected_input::SelectedInputManifest;
use rustx_types::runtime::identity::{ConversationId, MessageId};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use super::configuration::{MAX_BYTES, encode};
use crate::context_resources::LedgerFrontier;
use crate::model::snapshot::RequestSnapshot;
use crate::projection::HistoricalModelInput;
use crate::sqlite::statements::FixedStatements;
use crate::sqlite::{ConversationStoreError, projection, sqlite_error, storage};

fn invalid(message: &str) -> ConversationStoreError {
    ConversationStoreError::InvalidReference(message.into())
}

#[derive(Clone, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct CheckpointPrefix<T> {
    after: LedgerFrontier,
    items: T,
}

#[derive(Clone, Default)]
pub(in crate::sqlite) struct FrozenHistory {
    digest: DigestWriter,
    count: usize,
    inline_checkpoint: Option<CheckpointPrefix<usize>>,
}

impl FrozenHistory {
    pub(in crate::sqlite) fn checkpoint(
        head: &HistoricalModelInput,
    ) -> Result<Self, ConversationStoreError> {
        let input = &head.input_manifest;
        let mut history = Self::default();
        let mut writer = BufWriter::new(&mut history.digest);
        for item in input {
            if let FrozenModelInput::Derived(derived) = item
                && matches!(
                    derived.message,
                    ProjectedMessage::User {
                        kind: ProjectedUserKind::CompactionContext,
                        ..
                    }
                )
            {
                let trailing = head.evidence.as_ref().map_or(0, |e| e.trailing_originals);
                history.inline_checkpoint = Some(CheckpointPrefix {
                    after: LedgerFrontier(head.cut.base_frontier.0 - trailing as u64),
                    items: input.len() - trailing,
                });
            }
            Self::push(&mut writer, &mut history.count, item)?;
        }
        writer
            .into_inner()
            .map_err(|error| storage(error.to_string()))?;
        Ok(history)
    }

    fn push(
        writer: &mut impl Write,
        count: &mut usize,
        item: &FrozenModelInput,
    ) -> Result<(), ConversationStoreError> {
        writer
            .write_all(if *count == 0 { b"[" } else { b"," })
            .map_err(|error| storage(error.to_string()))?;
        serde_json::to_writer(writer, item).map_err(|error| storage(error.to_string()))?;
        *count += 1;
        Ok(())
    }

    pub(in crate::sqlite) fn extend(
        &mut self,
        input: &SelectedInputManifest,
    ) -> Result<(), ConversationStoreError> {
        #[cfg(any(test, feature = "test-hooks"))]
        let _stage = crate::sqlite::query_work::time_stage("seal_history");
        if self.count == input.len() {
            return Ok(());
        }
        let mut writer = BufWriter::new(&mut self.digest);
        for index in self.count..input.len() {
            Self::push(&mut writer, &mut self.count, &input[index])?;
        }
        writer.flush().map_err(|error| storage(error.to_string()))
    }

    fn finish(mut self) -> Result<(usize, String), ConversationStoreError> {
        self.digest
            .write_all(if self.count == 0 { b"[]" } else { b"]" })
            .map_err(|error| storage(error.to_string()))?;
        let (bytes, digest) = self.digest.finish();
        Ok((bytes, format!("{digest:x}")))
    }
}

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct CutInput<T> {
    bytes: usize,
    digest: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    checkpoint: Option<CheckpointPrefix<Vec<T>>>,
    extra: Vec<T>,
}

pub(super) struct Encoded {
    pub json: String,
    pub bytes: usize,
}

pub(super) fn freeze(
    snapshot: &RequestSnapshot,
    history: Option<FrozenHistory>,
) -> Result<Encoded, ConversationStoreError> {
    #[cfg(any(test, feature = "test-hooks"))]
    let _stage = crate::sqlite::query_work::time_stage("encode_input");
    let input = &snapshot.input;
    if let Some(mut history) = history.filter(|h| {
        h.count
            > h.inline_checkpoint
                .as_ref()
                .map_or(0, |prefix| prefix.items)
    }) {
        let first = history.count;
        let checkpoint = history
            .inline_checkpoint
            .as_ref()
            .map(|prefix| CheckpointPrefix {
                after: prefix.after,
                items: input.iter().take(prefix.items).collect(),
            });
        history.extend(input)?;
        let (bytes, digest) = history.finish()?;
        if bytes > MAX_BYTES {
            return Err(invalid("frozen request exceeds storage byte budget"));
        }
        let extra = (first..input.len()).map(|i| &input[i]).collect();
        let json = encode(
            &CutInput {
                bytes,
                digest,
                checkpoint,
                extra,
            },
            MAX_BYTES,
        )?;
        if json.len() < bytes {
            return Ok(Encoded { json, bytes });
        }
    }
    let json = encode(input, MAX_BYTES)?;
    Ok(Encoded {
        bytes: json.len(),
        json,
    })
}

fn expand(
    connection: &Connection,
    scope: &ConversationId,
    snapshot: &RequestSnapshot,
    input: CutInput<FrozenModelInput>,
    max_bytes: usize,
) -> Result<SelectedInputManifest, ConversationStoreError> {
    if input.bytes > max_bytes {
        return Err(crate::context_resources::bound(
            "historical frozen request input exceeds materialization bound",
        ));
    }
    let cut = &snapshot.history_cut;
    let mut selected = SelectedInputManifest::default();
    let mut proof = FrozenHistory::default();
    let mut writer = BufWriter::new(&mut proof.digest);
    let mut add = |item: FrozenModelInput| -> Result<(), ConversationStoreError> {
        FrozenHistory::push(&mut writer, &mut proof.count, &item)?;
        if writer.get_ref().bytes() + writer.buffer().len() >= input.bytes {
            return Err(invalid("frozen history exceeds its input budget"));
        }
        selected.push(item);
        Ok(())
    };
    let mut after = cut.base_frontier;
    if let Some(prefix) = input.checkpoint {
        if prefix.after > cut.base_frontier || cut.checkpoint_id.is_none() {
            return Err(invalid("frozen checkpoint prefix boundary mismatch"));
        }
        after = prefix.after;
        for item in prefix.items {
            add(item)?;
        }
    } else if let Some(id) = &cut.checkpoint_id {
        let checkpoint = projection::activated(connection, cut.activation.0)?;
        if &checkpoint.activation.checkpoint_id != id
            || checkpoint.candidate.base_frontier != cut.base_frontier
        {
            return Err(invalid("frozen checkpoint boundary mismatch"));
        }
        for item in checkpoint.candidate.items.iter() {
            add(match item?.into_owned().message {
                CheckpointMessage::Original(reference) => FrozenModelInput::Original(reference),
                CheckpointMessage::Derived(derived) => FrozenModelInput::Derived(derived),
            })?;
        }
    }
    projection::visit_history_tail(
        connection,
        after,
        cut.ledger,
        "SELECT message_ordinal, message_id,
                CASE WHEN record->>'$.message.role'='assistant' AND record->>'$.message.aborted' THEN NULL
                     ELSE rustx_content_digest(resolved_message_json) END
         FROM canonical_messages
         WHERE message_ordinal>?1 AND message_ordinal<=?2 ORDER BY message_ordinal",
        |row| {
            let digest: Option<String> = row.get(2).map_err(|e| storage(e.to_string()))?;
            if let Some(content_digest) = digest {
                let id: String = row.get(1).map_err(|e| storage(e.to_string()))?;
                add(FrozenModelInput::Original(CanonicalMessageRef {
                    conversation_id: scope.clone(),
                    message_id: MessageId::new(id),
                    content_digest,
                }))?;
            }
            Ok(())
        },
    )?;
    for extra in input.extra {
        add(extra)?;
    }
    writer
        .into_inner()
        .map_err(|error| storage(error.to_string()))?;
    let (bytes, actual) = proof.finish()?;
    if actual != input.digest || input.bytes != bytes {
        return Err(invalid("frozen request input integrity mismatch"));
    }
    Ok(selected)
}

pub(super) fn load(
    connection: &Connection,
    scope: &ConversationId,
    snapshot: &RequestSnapshot,
    digest: &str,
    max_bytes: usize,
) -> Result<SelectedInputManifest, ConversationStoreError> {
    #[cfg(feature = "issue-387-profile")]
    crate::sqlite::session_profile::FROZEN_INPUTS
        .fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    let json: Option<String> = connection
        .query_row_cached(
            "SELECT CASE WHEN octet_length(content->'$.input')<=?2
                               AND json_type(content,'$.input') IN ('array','object')
                         THEN content->'$.input' END
             FROM addressed_revisions WHERE kind='request' AND key=?1
               AND scope=rustx_conversation_row()",
            params![snapshot.request_id.as_str(), max_bytes],
            |row| row.get(0),
        )
        .optional()
        .map_err(|error| sqlite_error(&error, error.to_string()))?
        .flatten();
    let json = json.ok_or_else(|| {
        crate::context_resources::bound(
            "historical frozen request input exceeds materialization bound",
        )
    })?;
    if format!("{:x}", Sha256::digest(json.as_bytes())) != digest {
        return Err(invalid("frozen request input integrity mismatch"));
    }
    if json.starts_with('{') {
        return expand(
            connection,
            scope,
            snapshot,
            crate::sqlite::decode(&json, "frozen request cut")?,
            max_bytes,
        );
    }
    crate::sqlite::decode(&json, "frozen request selected input")
}
