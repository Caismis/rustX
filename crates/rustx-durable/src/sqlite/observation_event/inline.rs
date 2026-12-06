//! Audited closed events defer their structural Source behind a frozen native
//! digest. Other small events retain an exact quote overlay, including scalar
//! distinctions that cannot survive typed JSON decoding (such as Some(NaN)).
use super::{Connection, ConversationStoreError, OptionalExtension, storage};
use crate::observation::{
    ObservationValueChunk, RequestObservationField, RequestObservationKey, RequestObservationPage,
};
use crate::read_layout::{FieldPreview, FieldPreviewPolicy, SeekableObservationSource};
use sha2::{Digest as _, Sha256};

mod overlay;
pub const MAX_BYTES: usize = 16_384;
// The audited families contain at most eleven unsigned scalars (including the
// envelope), so structural decimal quoting adds at most 22 bytes. Leave 64
// bytes of headroom without encoding merely to decide whether to defer.
const MAX_NATIVE_BYTES: usize = MAX_BYTES - 64;
fn can_defer(event: &rustx_types::events::types::RuntimeEvent) -> bool {
    use rustx_types::events::types::RuntimeEvent as Event;
    matches!(
        event,
        Event::AttemptStarted { .. }
            | Event::AttemptTimedOut { .. }
            | Event::TurnStarted
            | Event::TurnCompleted
            | Event::ModelRequestStarted { .. }
            | Event::InboundTurnAdopted { .. }
            | Event::AssistantMessageCommitted { .. }
            | Event::AttemptCompleted { .. }
            | Event::ModelRequestCompleted { .. }
    )
}
pub fn capture_native(
    event: &rustx_types::events::types::RuntimeEvent,
    native: &[u8],
) -> Option<Vec<u8>> {
    (can_defer(event) && !native.is_empty() && native.len() <= MAX_NATIVE_BYTES).then(|| {
        let mut record = Vec::with_capacity(33);
        record.push(0);
        record.extend_from_slice(&Sha256::digest(native));
        record
    })
}
pub fn capture_overlay(
    native: &[u8],
    structural: &[u8],
) -> Result<Option<Vec<u8>>, ConversationStoreError> {
    Ok(overlay::encode(native, structural)?.map(|mut bytes| {
        bytes.insert(0, 1);
        bytes
    }))
}

pub struct Source(pub SeekableObservationSource);
type StoredNative = (Option<Vec<u8>>, Option<Vec<u8>>);

impl Source {
    pub fn new(source: SeekableObservationSource) -> Result<Self, ConversationStoreError> {
        // The segmented layout rejects duplicate field paths through its primary
        // key. Keep that rule without retaining every full ancestor path: only
        // sibling components along the active traversal stack need ownership.
        let mut siblings: Vec<std::collections::HashSet<String>> = Vec::new();
        source
            .visit_field_geometry(|field| {
                let depth = field.path.len();
                siblings.truncate(depth);
                if let Some(component) = field.path.last() {
                    let seen = siblings
                        .last_mut()
                        .ok_or("inline event parent unavailable")?;
                    if !seen.insert(component.clone()) {
                        return Err("inline event field path repeats");
                    }
                }
                if field.container {
                    siblings.push(std::collections::HashSet::new());
                }
                Ok(())
            })
            .map_err(storage)?;
        Ok(Self(source))
    }
    pub fn load(connection: &Connection, sequence: u64) -> Result<Self, ConversationStoreError> {
        // A present digest selects this layout. Missing or malformed evidence
        // never becomes an unbuilt-cache miss or selects the segmented reader.
        let row: Option<StoredNative> = connection
            .prepare_cached("SELECT CASE WHEN typeof(observation_source)='blob' AND length(observation_source) BETWEEN 33 AND 16385 THEN observation_source END,CASE WHEN typeof(event_json)='text' AND octet_length(event_json) BETWEEN 1 AND 16384 THEN CAST(event_json AS BLOB) END FROM events WHERE sequence=?1")
            .map_err(|error| crate::sqlite::sqlite_error(&error,error.to_string()))?
            .query_row([sequence], |row| Ok((row.get(0)?, row.get(1)?)))
            .optional()
            .map_err(|error| crate::sqlite::sqlite_error(&error,error.to_string()))?;
        match row {
            Some((Some(record), Some(native))) => match record.split_first() {
                Some((0, digest)) if digest.len() == 32 && native.len() <= MAX_NATIVE_BYTES => {
                    if Sha256::digest(&native).as_slice() != digest {
                        return Err(storage("native event source digest differs"));
                    }
                    let event: rustx_types::events::types::RuntimeEventEnvelope =
                        serde_json::from_slice(&native)
                            .map_err(|_| storage("native event source malformed"))?;
                    if event.sequence != sequence || !can_defer(&event.event) {
                        return Err(storage("native event source identity or family differs"));
                    }
                    SeekableObservationSource::new(&event)
                        .map_err(storage)
                        .and_then(Self::new)
                }
                Some((1, overlay)) => {
                    let bytes = overlay::restore(&native, overlay)?;
                    SeekableObservationSource::from_bounded_bytes(&bytes)
                        .map_err(storage)
                        .and_then(Self::new)
                }
                _ => Err(storage("native event source representation malformed")),
            },
            _ => Err(storage("frozen native event source unavailable")),
        }
    }

    pub fn bytes(&self) -> Result<Vec<u8>, ConversationStoreError> {
        Ok(self
            .0
            .read(
                &[],
                0,
                u32::try_from(MAX_BYTES).map_err(|_| storage("inline event bound exceeds u32"))?,
            )
            .map_err(|error| storage(error.to_string()))?
            .bytes)
    }

    fn coordinates(&self, path: &[String]) -> Result<(u64, u64, u64), ConversationStoreError> {
        super::super::observation_request::field_path(path)?;
        let key = path.last().is_some_and(|part| part == "$key");
        let target = if key { &path[..path.len() - 1] } else { path };
        let mut found = None;
        self.0
            .visit_field_geometry(|field| {
                if field.path == target {
                    found = if key {
                        field
                            .path
                            .last()
                            .filter(|part| part.starts_with('@'))
                            .and_then(|_| field.key_span.map(|(start, end)| (start, end, 0)))
                    } else {
                        Some((field.start, field.end, field.children))
                    };
                }
                Ok(())
            })
            .map_err(storage)?;
        found.ok_or_else(|| {
            ConversationStoreError::InvalidReference("request field is unavailable".into())
        })
    }

    pub fn field(
        &self,
        path: &[String],
    ) -> Result<(u64, u64, u64, Vec<u8>), ConversationStoreError> {
        let (start, end, children) = self.coordinates(path)?;
        if path.last().is_some_and(|part| part == "$key") {
            return Ok((start, end, children, b"\"\"".to_vec()));
        }
        let mut bytes = None;
        self.0
            .visit_fields_selecting_previews(
                |candidate| {
                    if candidate == path {
                        FieldPreviewPolicy::Inline
                    } else {
                        FieldPreviewPolicy::Skip
                    }
                },
                |candidate, _, _, _, _, _, _, preview| {
                    if candidate == path
                        && let FieldPreview::Inline(value) = preview
                    {
                        bytes = Some(
                            rustx_types::observation::bounded::bounded_bytes(value, MAX_BYTES)
                                .unwrap_or_else(|| b"null".to_vec()),
                        );
                    }
                    Ok(())
                },
            )
            .map_err(storage)?;
        Ok((
            start,
            end,
            children,
            bytes.ok_or_else(|| storage("inline event preview unavailable"))?,
        ))
    }

    pub fn page(
        &self,
        path: &[String],
        offset: u64,
        limit: usize,
    ) -> Result<RequestObservationPage, ConversationStoreError> {
        if limit == 0 || limit > crate::observation::HEADER_PAGE_MAX {
            return Err(ConversationStoreError::InvalidContentRange);
        }
        let (_, _, total) = self.coordinates(path)?;
        if offset > total {
            return Err(ConversationStoreError::InvalidContentRange);
        }
        let end = offset.saturating_add(limit as u64).min(total);
        let mut fields = Vec::new();
        let mut failure = None;
        let mut child_ordinal = 0_u64;
        self.0
            .visit_fields_selecting_previews(
                |candidate| {
                    if candidate.len() == path.len() + 1 && candidate.starts_with(path) {
                        let ordinal = child_ordinal;
                        child_ordinal += 1;
                        if ordinal >= offset && ordinal < end {
                            return FieldPreviewPolicy::Inline;
                        }
                    }
                    FieldPreviewPolicy::Skip
                },
                |candidate, _, parent, start, finish, children, key_span, preview| {
                    let Some((_, ordinal)) = parent else {
                        return Ok(());
                    };
                    if candidate.len() != path.len() + 1
                        || !candidate.starts_with(path)
                        || ordinal < offset
                        || ordinal >= end
                    {
                        return Ok(());
                    }
                    let FieldPreview::Inline(value) = preview else {
                        return Err("inline event preview unavailable");
                    };
                    let bytes = rustx_types::observation::bounded::bounded_bytes(value, MAX_BYTES)
                        .unwrap_or_else(|| b"null".to_vec());
                    let value = match serde_json::from_slice(&bytes) {
                        Ok(value) => value,
                        Err(error) => {
                            failure = Some(storage(error.to_string()));
                            return Err("inline event preview invalid");
                        }
                    };
                    let key = candidate
                        .last()
                        .filter(|part| part.starts_with('@'))
                        .and(key_span)
                        .map(|(start, end)| {
                            let mut key_path = candidate.to_vec();
                            key_path.push("$key".into());
                            RequestObservationKey {
                                path: key_path,
                                preview: String::new(),
                                encoded_bytes: end - start,
                            }
                        });
                    fields.push(RequestObservationField {
                        path: candidate.to_vec(),
                        value,
                        key,
                        content: Vec::new(),
                        collections: Vec::new(),
                        encoded_bytes: finish - start,
                        children_total: children,
                        deferred: finish - start > bytes.len() as u64,
                    });
                    Ok(())
                },
            )
            .map_err(|error| failure.unwrap_or_else(|| storage(error)))?;
        while rustx_types::observation::bounded::bounded_bytes(&fields, 524_288).is_none() {
            if fields.len() <= 1 {
                return Err(storage("native field descriptor cannot fit bounded page"));
            }
            fields.pop();
        }
        let next = offset
            .checked_add(fields.len() as u64)
            .ok_or(ConversationStoreError::InvalidContentRange)?;
        if next == offset && next < total {
            return Err(storage("request field page cannot advance"));
        }
        Ok(RequestObservationPage {
            total,
            offset,
            fields,
            next_offset: (next < total).then_some(next),
        })
    }

    pub fn read(
        &self,
        path: &[String],
        offset: u64,
        max_bytes: u32,
    ) -> Result<ObservationValueChunk, ConversationStoreError> {
        let (start, end, _) = self.coordinates(path)?;
        let readable_end = end - start;
        if max_bytes == 0 || max_bytes > 65_536 || offset > readable_end {
            return Err(ConversationStoreError::InvalidContentRange);
        }
        let end_offset = offset
            .saturating_add(u64::from(max_bytes))
            .min(readable_end);
        let bytes = self
            .0
            .byte_reader()
            .map_err(|error| storage(error.to_string()))?
            .indexed_span(start + offset, start + end_offset, max_bytes)
            .map_err(|error| storage(error.to_string()))?;
        Ok(ObservationValueChunk {
            bytes,
            end_offset,
            readable_end,
            next_offset: (end_offset < readable_end).then_some(end_offset),
        })
    }
}

#[cfg(test)]
mod native_budget_tests {
    use super::*;
    use rustx_types::events::types::{RuntimeEvent, RuntimeEventEnvelope};
    use rustx_types::runtime::identity::{
        AttemptId, ConversationId, EventId, MessageId, RequestId, TurnId,
    };
    #[test]
    fn deferred_native_budget_keeps_every_audited_family_below_the_memory_index_bound() {
        let attempt = AttemptId::new("owner\\\"\n水");
        let cases = [
            RuntimeEvent::AttemptStarted {
                attempt_id: attempt.clone(),
            },
            RuntimeEvent::AttemptTimedOut {
                attempt_id: attempt.clone(),
            },
            RuntimeEvent::TurnStarted,
            RuntimeEvent::TurnCompleted,
            RuntimeEvent::ModelRequestStarted {
                owner: crate::model::snapshot::ModelRequestOwner::Agent {
                    identity: rustx_types::model::snapshot::RequestIdentity {
                        attempt_id: attempt.clone(),
                        turn: TurnId::new("1"),
                        retry_number: 0,
                    },
                },
                request_id: RequestId::new("request"),
                model: "model\n水".into(),
            },
            RuntimeEvent::InboundTurnAdopted {
                message_ids: vec![MessageId::new("first"), MessageId::new("second")],
            },
            RuntimeEvent::AssistantMessageCommitted {
                aborted: false,
                message_id: MessageId::new("message"),
            },
            RuntimeEvent::AttemptCompleted {
                attempt_id: attempt.clone(),
                finish_reason: rustx_types::model::finish::ModelFinishReason::Other {
                    reason: "reason\n水".into(),
                },
            },
            RuntimeEvent::ModelRequestCompleted {
                owner: crate::model::snapshot::ModelRequestOwner::Agent {
                    identity: rustx_types::model::snapshot::RequestIdentity {
                        attempt_id: attempt.clone(),
                        turn: TurnId::new("1"),
                        retry_number: 0,
                    },
                },
                request_id: RequestId::new("request"),
                finish_reason: rustx_types::model::finish::ModelFinishReason::Stop,
                usage: Some(rustx_types::model::types::ModelUsage {
                    input_tokens: Some(u64::MAX),
                    output_tokens: Some(u64::MAX),
                    total_tokens: Some(u64::MAX),
                    details: Some(rustx_types::model::types::UsageDetails {
                        reasoning_tokens: Some(u64::MAX),
                        cached_input_tokens: Some(u64::MAX),
                        cache_write_input_tokens: Some(u64::MAX),
                    }),
                }),
                generation: Some(
                    rustx_types::model::generation_evidence::GenerationEvidence {
                        dispatch_after_start_ms: Some(9_007_199_254_740_991),
                        first_output_ms: Some(9_007_199_254_740_991),
                        last_output_ms: Some(9_007_199_254_740_991),
                        terminal_ms: 9_007_199_254_740_991,
                    },
                ),
            },
        ];
        for event in cases {
            let mut envelope = RuntimeEventEnvelope {
                event_id: EventId::new(""),
                sequence: u64::MAX,
                tool_occurrence: None,
                observation: None,
                conversation_id: ConversationId::generate(),
                attempt_id: Some(attempt.clone()),
                turn_id: Some(TurnId::new("turn")),
                timestamp: chrono::DateTime::from_timestamp(1_700_000_000, 123_456_789).unwrap(),
                event,
            };
            let base = serde_json::to_vec(&envelope).unwrap().len();
            envelope.event_id = EventId::new("x".repeat(MAX_NATIVE_BYTES - base));
            let native = serde_json::to_vec(&envelope).unwrap();
            assert_eq!(native.len(), MAX_NATIVE_BYTES);
            assert_eq!(capture_native(&envelope.event, &native).unwrap().len(), 33);
            let source = SeekableObservationSource::new(&envelope).unwrap();
            let extent = source.read(&[], 0, 1).unwrap().readable_end;
            assert!(extent <= MAX_BYTES as u64, "{extent}");
            assert!(extent <= native.len() as u64 + 64);
            envelope.event_id = EventId::new("x".repeat(MAX_NATIVE_BYTES - base + 1));
            assert!(
                capture_native(&envelope.event, &serde_json::to_vec(&envelope).unwrap()).is_none()
            );
        }
    }
}
