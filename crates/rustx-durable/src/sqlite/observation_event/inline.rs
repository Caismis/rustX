//! The seekable structural representation of an owning fact.
use super::{Connection, ConversationStoreError, storage};
use crate::observation::{
    ObservationValueChunk, RequestObservationField, RequestObservationKey, RequestObservationPage,
};
use crate::read_layout::{FieldPreview, FieldPreviewPolicy, SeekableObservationSource};
use crate::sqlite::statements::FixedStatements;

const MAX_BYTES: usize = 16_384;
pub struct Source(pub SeekableObservationSource);

impl Source {
    pub fn new(source: SeekableObservationSource) -> Result<Self, ConversationStoreError> {
        // Validate encoded field paths using the active traversal stack.
        let mut siblings: Vec<std::collections::HashSet<String>> = Vec::new();
        source
            .visit_field_geometry(|field| {
                let depth = field.path.len();
                siblings.truncate(depth);
                if let Some(component) = field.path.last() {
                    let seen = siblings
                        .last_mut()
                        .ok_or("observation parent unavailable")?;
                    if !seen.insert(component.clone()) {
                        return Err("observation field path repeats");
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
        use rusqlite::OptionalExtension as _;
        use rustx_types::events::types::RuntimeEventEnvelope;
        use rustx_types::observation::structural_json::codec;
        use sha2::{Digest as _, Sha256};

        let row: Option<(String, Vec<u8>, String)> = connection
            .query_row_cached(
                "SELECT event_json,event_json_digest,observation_kind FROM conversation_entries WHERE wire_sequence=?1",
                [sequence],
                |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
            )
            .optional()
            .map_err(|error| crate::sqlite::sqlite_error(&error, error.to_string()))?;
        let (json, digest, kind) = row.ok_or_else(|| storage("native event source unavailable"))?;
        if Sha256::digest(json.as_bytes()).as_slice() != digest {
            return Err(storage("native event bytes changed"));
        }
        // A Value preserves the original order and the explicit nulls in the
        // native record, including nonfinite progress values emitted as null.
        let mut value: serde_json::Value = super::super::decode(&json, "observation event")?;
        if value["sequence"].as_u64() != Some(sequence)
            || value["event"]["type"].as_str() != Some(&kind)
        {
            return Err(storage("native event source has mismatched identity"));
        }
        codec::<RuntimeEventEnvelope>()
            .root()
            .convert_wire(&mut value, true)
            .map_err(storage)?;
        Self::new(SeekableObservationSource::from_json(&value).map_err(storage)?)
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
            bytes.ok_or_else(|| storage("observation preview unavailable"))?,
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
                        return Err("observation preview unavailable");
                    };
                    let bytes = rustx_types::observation::bounded::bounded_bytes(value, MAX_BYTES)
                        .unwrap_or_else(|| b"null".to_vec());
                    let value = match serde_json::from_slice(&bytes) {
                        Ok(value) => value,
                        Err(error) => {
                            failure = Some(storage(error.to_string()));
                            return Err("observation preview invalid");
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
