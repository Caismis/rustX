//! Project the public request inspection shape from one frozen request.

use std::cell::RefCell;

use rustx_types::runtime::identity::{ConversationId, RequestId};
use serde_json::Value;

use super::{
    Connection, ConversationStoreError, FrozenMessages, HEADER_PAGE_MAX, ObservationValueChunk,
    OptionalExtension, RequestObservationField, RequestObservationHeader, RequestObservationPage,
    field_path, params, storage, validate_start,
};
use crate::observation::{RequestObservationKey, cut::CollectionFrontier};
use crate::read_layout::{ObservationReadError, SeekableObservationSource};
use crate::sqlite::{request::snapshot, statements::FixedStatements};

pub(super) struct RequestRead {
    request: RequestId,
    sequence: u64,
    source: SeekableObservationSource,
    message_headers: Vec<Vec<u8>>,
}

fn field_error(error: ObservationReadError) -> ConversationStoreError {
    match error {
        ObservationReadError::InvalidRequest(message) => {
            ConversationStoreError::InvalidReference(message.into())
        }
        ObservationReadError::Unavailable(message) => storage(message),
    }
}

impl RequestRead {
    pub(super) fn load(
        connection: &Connection,
        sequence: u64,
        through: u64,
    ) -> Result<Self, ConversationStoreError> {
        validate_start(connection, sequence, through)?;
        let (request, scope): (String, String) = connection
            .query_row_cached(
                "SELECT key,scope FROM document_revisions WHERE kind='request' AND position=?1
                 AND scope=(SELECT conversation_id FROM rustx_store WHERE id=1)",
                params![sequence],
                |row| Ok((row.get(0)?, row.get(1)?)),
            )
            .optional()
            .map_err(|error| storage(error.to_string()))?
            .ok_or_else(|| storage("frozen request document unavailable"))?;
        let request = RequestId::new(request);
        let scope = ConversationId::new(scope);
        let snapshot = snapshot::load_request_snapshot(connection, &scope, &request)?;
        let model_request = snapshot::reconstruct_snapshot_input(connection, &scope, &snapshot)?;
        let message_headers = RefCell::new(Vec::with_capacity(model_request.messages.len()));
        let capture = |_: u64, bytes: &[u8]| {
            message_headers.borrow_mut().push(bytes.to_vec());
            Ok(())
        };
        let detail = crate::observation::trace::frozen_request_detail(
            &snapshot,
            FrozenMessages {
                connection,
                scope: &scope,
                messages: &model_request.messages,
                snapshot: &snapshot,
                sequence,
                capture_header: &capture,
            },
        );
        let source = SeekableObservationSource::new(&detail).map_err(storage)?;
        Ok(Self {
            request,
            sequence,
            source,
            message_headers: message_headers.into_inner(),
        })
    }

    pub(super) fn header(&self) -> Result<RequestObservationHeader, ConversationStoreError> {
        let field = self.field(&[])?;
        let count = self.message_headers.len() as u64;
        Ok(RequestObservationHeader {
            request_id: Some(self.request.clone()),
            started_sequence: self.sequence,
            value: field.value,
            content: Vec::new(),
            collections: vec![CollectionFrontier {
                revision: self.sequence,
                domain: "messages".into(),
                total: count,
                loaded: 0,
                next_offset: (count > 0).then_some(0),
            }],
            encoded_bytes: field.encoded_bytes,
            children_total: field.children_total,
            deferred: field.deferred,
        })
    }

    pub(super) fn field(
        &self,
        path: &[String],
    ) -> Result<RequestObservationField, ConversationStoreError> {
        field_path(path)?;
        let (encoded_bytes, children_total, preview, key_bytes) =
            self.source.inspection_field(path).map_err(field_error)?;
        let message_header = match path {
            [messages, ordinal] if messages == "messages" => ordinal
                .parse::<usize>()
                .ok()
                .and_then(|ordinal| self.message_headers.get(ordinal)),
            _ => None,
        };
        let (value, preview_bytes, content, collections) = if let Some(bytes) = message_header {
            let value =
                serde_json::from_slice(bytes).map_err(|error| storage(error.to_string()))?;
            (
                value,
                bytes.len(),
                message_metadata(bytes, "content")?,
                message_metadata(bytes, "collections")?,
            )
        } else {
            let bytes = rustx_types::observation::bounded::bounded_bytes(&preview, 16_384);
            match bytes {
                Some(bytes) => (preview, bytes.len(), Vec::new(), Vec::new()),
                None => (Value::Null, 4, Vec::new(), Vec::new()),
            }
        };
        let deferred = encoded_bytes > preview_bytes as u64
            || message_header.is_some() && value["deferred"].as_bool() == Some(true);
        Ok(RequestObservationField {
            path: path.to_vec(),
            key: key_bytes.map(|encoded_bytes| {
                let mut path = path.to_vec();
                path.push("$key".into());
                RequestObservationKey {
                    path,
                    preview: String::new(),
                    encoded_bytes,
                }
            }),
            value,
            content,
            collections,
            encoded_bytes,
            children_total,
            deferred,
        })
    }

    pub(super) fn page(
        &self,
        path: &[String],
        offset: u64,
        limit: usize,
    ) -> Result<RequestObservationPage, ConversationStoreError> {
        field_path(path)?;
        if limit == 0 || limit > HEADER_PAGE_MAX {
            return Err(ConversationStoreError::InvalidContentRange);
        }
        let (total, children) = self
            .source
            .inspection_children(path, offset, limit)
            .map_err(field_error)?;
        let mut path = path.to_vec();
        let mut fields = Vec::with_capacity(children.len());
        for child in children {
            path.push(child);
            fields.push(self.field(&path)?);
            path.pop();
        }
        while rustx_types::observation::bounded::bounded_bytes(&fields, 524_288).is_none() {
            if fields.len() <= 1 {
                return Err(storage("request field page exceeds bound"));
            }
            fields.pop();
        }
        let next = offset + fields.len() as u64;
        Ok(RequestObservationPage {
            total,
            offset,
            fields,
            next_offset: (next < total).then_some(next),
        })
    }

    pub(super) fn read(
        &self,
        path: &[String],
        offset: u64,
        max_bytes: u32,
    ) -> Result<ObservationValueChunk, ConversationStoreError> {
        field_path(path)?;
        if max_bytes == 0 || max_bytes > 65_536 {
            return Err(ConversationStoreError::InvalidContentRange);
        }
        let chunk = self
            .source
            .read(path, offset, max_bytes)
            .map_err(field_error)?;
        Ok(ObservationValueChunk {
            end_offset: offset + chunk.bytes.len() as u64,
            bytes: chunk.bytes,
            readable_end: chunk.readable_end,
            next_offset: chunk.next_offset,
        })
    }
}

fn message_metadata<T: serde::de::DeserializeOwned + schemars::JsonSchema>(
    bytes: &[u8],
    name: &str,
) -> Result<Vec<T>, ConversationStoreError> {
    let value: Value = serde_json::from_slice(bytes).map_err(|error| storage(error.to_string()))?;
    value
        .get(name)
        .cloned()
        .map(crate::observation::bounded::decode_domain_value)
        .transpose()
        .map(Option::unwrap_or_default)
        .map_err(|error| storage(error.to_string()))
}
