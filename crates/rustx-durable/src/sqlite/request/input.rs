use std::io::{BufWriter, Write};

use rusqlite::{Connection, OptionalExtension, types::ValueRef};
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

pub(in crate::sqlite) fn exact_prefix(
    selected: &SelectedInputManifest,
    history: &SelectedInputManifest,
) -> Result<bool, ConversationStoreError> {
    fn identity(message: &ProjectedMessage) -> Result<DigestWriter, ConversationStoreError> {
        let mut hash = DigestWriter::default();
        serde_json::to_writer(&mut hash, message).map_err(|error| storage(error.to_string()))?;
        Ok(hash)
    }

    if selected.len() < history.len() {
        return Ok(false);
    }
    for (actual, expected) in selected.iter().zip(history) {
        match (actual, expected) {
            (FrozenModelInput::Original(left), FrozenModelInput::Original(right))
                if left == right => {}
            (FrozenModelInput::Derived(left), FrozenModelInput::Derived(right))
                if left == right
                    && identity(&left.message)?.finish() == identity(&right.message)?.finish() => {}
            _ => return Ok(false),
        }
    }
    Ok(true)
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

#[derive(Default)]
pub(in crate::sqlite) struct VerifiedPrefix(Option<(LedgerFrontier, FrozenHistory)>);

pub(in crate::sqlite) enum Selection<'a> {
    Complete,
    Window(std::ops::Range<usize>, &'a mut VerifiedPrefix),
    Verify(&'a mut VerifiedPrefix),
}

fn visit_originals(
    connection: &Connection,
    scope: &ConversationId,
    after: LedgerFrontier,
    through: LedgerFrontier,
    mut add: impl FnMut(FrozenModelInput) -> Result<(), ConversationStoreError>,
) -> Result<(), ConversationStoreError> {
    if after == through {
        return Ok(());
    }
    projection::visit_history_tail(
        connection,
        after,
        through,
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
    )
}

fn expand(
    connection: &Connection,
    scope: &ConversationId,
    snapshot: &RequestSnapshot,
    input: CutInput<FrozenModelInput>,
    max_bytes: usize,
    selection: Selection<'_>,
) -> Result<(SelectedInputManifest, usize), ConversationStoreError> {
    if input.bytes > max_bytes {
        return Err(crate::context_resources::bound(
            "historical frozen request input exceeds materialization bound",
        ));
    }
    let cut = &snapshot.history_cut;
    let mut selected = SelectedInputManifest::default();
    let plain =
        cut.checkpoint_id.is_none() && cut.base_frontier.0 == 0 && input.checkpoint.is_none();
    let (wanted, cache) = match selection {
        Selection::Complete => (0..usize::MAX, None),
        Selection::Window(range, prefix) => (range, Some(prefix)),
        Selection::Verify(prefix) => (0..0, Some(prefix)),
    };
    let cache = cache.filter(|_| plain);
    let (mut after, mut proof) = cache
        .as_deref()
        .and_then(|prefix| prefix.0.as_ref())
        .filter(|(ledger, history)| {
            *ledger <= cut.ledger && (wanted.is_empty() || history.count as u64 == ledger.0)
        })
        .cloned()
        .unwrap_or_else(|| (cut.base_frontier, FrozenHistory::default()));
    if wanted.start < proof.count {
        visit_originals(
            connection,
            scope,
            LedgerFrontier(wanted.start as u64),
            LedgerFrontier(wanted.end.min(proof.count) as u64),
            |item| {
                selected.push(item);
                Ok(())
            },
        )?;
    }
    let mut writer = BufWriter::new(&mut proof.digest);
    let mut add = |item: FrozenModelInput| -> Result<(), ConversationStoreError> {
        FrozenHistory::push(&mut writer, &mut proof.count, &item)?;
        if writer.get_ref().bytes() + writer.buffer().len() >= input.bytes {
            return Err(invalid("frozen history exceeds its input budget"));
        }
        if wanted.contains(&(proof.count - 1)) {
            selected.push(item);
        }
        Ok(())
    };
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
    visit_originals(connection, scope, after, cut.ledger, add)?;
    writer
        .into_inner()
        .map_err(|error| storage(error.to_string()))?;
    let prefix = cache.map(|cache| (cache, proof.clone()));
    for extra in input.extra {
        if wanted.contains(&proof.count) {
            selected.push(extra.clone());
        }
        FrozenHistory::push(&mut proof.digest, &mut proof.count, &extra)?;
    }
    let count = proof.count;
    let (bytes, actual) = proof.finish()?;
    if actual != input.digest || input.bytes != bytes {
        return Err(invalid("frozen request input integrity mismatch"));
    }
    if let Some((cache, history)) = prefix {
        cache.0 = Some((cut.ledger, history));
    }
    Ok((selected, count))
}

pub(super) struct Stored {
    json: String,
    budget: usize,
}

pub(super) fn read(
    connection: &Connection,
    snapshot: &RequestSnapshot,
    digest: &str,
    max_bytes: usize,
) -> Result<Stored, ConversationStoreError> {
    let json: Option<String> = connection
        .query_row_cached(
            "SELECT content->'$.input' FROM addressed_revisions
             WHERE kind='request' AND key=?1 AND scope=rustx_conversation_row()",
            [snapshot.request_id.as_str()],
            |row| match row.get_ref(0)? {
                ValueRef::Text(bytes)
                    if bytes.len() <= max_bytes && matches!(bytes.first(), Some(b'[' | b'{')) =>
                {
                    row.get(0).map(Some)
                }
                _ => Ok(None),
            },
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
    Ok(Stored {
        json,
        budget: max_bytes,
    })
}

impl Stored {
    pub(super) fn select(
        &self,
        connection: &Connection,
        scope: &ConversationId,
        snapshot: &RequestSnapshot,
        selection: Selection<'_>,
    ) -> Result<(SelectedInputManifest, usize), ConversationStoreError> {
        #[cfg(feature = "issue-387-profile")]
        if matches!(selection, Selection::Complete) {
            crate::sqlite::session_profile::FROZEN_INPUTS
                .fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        }
        if self.json.starts_with('{') {
            return expand(
                connection,
                scope,
                snapshot,
                crate::sqlite::decode(&self.json, "frozen request cut")?,
                self.budget,
                selection,
            );
        }
        match selection {
            Selection::Complete => {
                let input: SelectedInputManifest =
                    crate::sqlite::decode(&self.json, "frozen request selected input")?;
                let count = input.len();
                Ok((input, count))
            }
            Selection::Verify(_) => Ok((SelectedInputManifest::default(), 0)),
            Selection::Window(range, _) => serde::Deserializer::deserialize_seq(
                &mut serde_json::Deserializer::from_str(&self.json),
                LiteralWindow(range),
            )
            .map_err(|error| invalid(&format!("frozen request selected input: {error}"))),
        }
    }
}

struct LiteralWindow(std::ops::Range<usize>);

impl<'de> serde::de::Visitor<'de> for LiteralWindow {
    type Value = (SelectedInputManifest, usize);

    fn expecting(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str("a frozen input array")
    }

    fn visit_seq<A: serde::de::SeqAccess<'de>>(self, mut seq: A) -> Result<Self::Value, A::Error> {
        let mut selected = SelectedInputManifest::default();
        let mut count = 0;
        loop {
            if self.0.contains(&count) {
                let Some(item) = seq.next_element()? else {
                    break;
                };
                selected.push(item);
            } else if seq.next_element::<serde::de::IgnoredAny>()?.is_none() {
                break;
            }
            count += 1;
        }
        Ok((selected, count))
    }
}
