use std::cell::RefCell;

use rustx_types::runtime::identity::{ConversationId, RequestId};
use serde_json::Value;

use super::{
    Connection, ConversationStoreError, FrozenMessages, ObservationValueChunk, OptionalExtension,
    RequestObservationField, RequestObservationHeader, RequestObservationPage, field_path, params,
    sqlite_error, storage, validate_start,
};
use crate::observation::{RequestObservationKey, cut::CollectionFrontier};
use crate::read_layout::{ObservationReadError, SeekableObservationSource};
use crate::sqlite::{request::snapshot, statements::FixedStatements};

#[cfg(test)]
thread_local! {
    pub(super) static BUILDS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

pub(in crate::sqlite) struct RequestRead {
    request: RequestId,
    sequence: u64,
    source: SeekableObservationSource,
    message_headers: Vec<Vec<u8>>,
}

#[derive(Default)]
pub(in crate::sqlite) struct RequestReadCache {
    latest: Option<((u64, u64), RequestRead)>,
}

impl RequestReadCache {
    pub(in crate::sqlite) fn get(
        &mut self,
        connection: &Connection,
        sequence: u64,
        through: u64,
    ) -> Result<&RequestRead, ConversationStoreError> {
        validate_start(connection, sequence, through)?;
        let data_version: u64 = connection
            .query_row_cached("PRAGMA data_version", [], |row| row.get(0))
            .map_err(|error| sqlite_error(&error, error.to_string()))?;
        let version = (data_version, connection.total_changes());
        let latest = &mut self.latest;
        if !latest
            .as_ref()
            .is_some_and(|(seen, request)| *seen == version && request.sequence == sequence)
        {
            *latest = None;
            *latest = Some((version, RequestRead::build(connection, sequence)?));
        }
        Ok(&latest.as_ref().expect("cached request layout").1)
    }
}

fn field_error(error: ObservationReadError) -> ConversationStoreError {
    match error {
        ObservationReadError::InvalidRequest(message) => {
            ConversationStoreError::InvalidReference(message.into())
        }
        ObservationReadError::InvalidRange(_) => ConversationStoreError::InvalidContentRange,
        ObservationReadError::Unavailable(message) => storage(message),
    }
}

impl RequestRead {
    #[cfg(feature = "test-hooks")]
    pub(super) fn load(
        connection: &Connection,
        sequence: u64,
        through: u64,
    ) -> Result<Self, ConversationStoreError> {
        validate_start(connection, sequence, through)?;
        Self::build(connection, sequence)
    }

    fn build(connection: &Connection, sequence: u64) -> Result<Self, ConversationStoreError> {
        let (request, scope): (String, String) = connection
            .query_row_cached(
                "SELECT key,rustx_conversation() FROM request_documents WHERE kind='request' AND wire_sequence=?1
                 AND scope=rustx_conversation_row()",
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
        #[cfg(test)]
        BUILDS.with(|builds| builds.set(builds.get() + 1));
        let source = SeekableObservationSource::new(&detail).map_err(storage)?;
        Ok(Self {
            request,
            sequence,
            source,
            message_headers: message_headers.into_inner(),
        })
    }

    pub(in crate::sqlite) fn resolved_field(
        &self,
        connection: &Connection,
        through: u64,
        path: &[String],
        lineage: Option<&crate::store::LineageRequest>,
    ) -> Result<Option<Self>, ConversationStoreError> {
        let source = match path.first().map(String::as_str) {
            Some("usage" | "failure" | "generation") => {
                let Some(event) = super::terminal_at(connection, self.sequence, through)? else {
                    return Ok(None);
                };
                let outcome = crate::observation::trace::frozen_request_outcome(&event.event)
                    .ok_or_else(|| storage("native request outcome unavailable"))?;
                SeekableObservationSource::new(&outcome).map_err(storage)?
            }
            Some("predecessor") => {
                let Some(previous) = crate::sqlite::observation_trace::predecessor(
                    connection,
                    self.sequence,
                    through,
                )?
                .map(|header| header.presentation(false))
                .or_else(|| lineage.map(|previous| previous.header.presentation(true))) else {
                    return Ok(None);
                };
                SeekableObservationSource::from_json(&serde_json::json!({"predecessor":previous}))
                    .map_err(storage)?
            }
            _ => return Ok(None),
        };
        Ok(Some(Self {
            request: self.request.clone(),
            sequence: self.sequence,
            source,
            message_headers: Vec::new(),
        }))
    }

    pub(in crate::sqlite) fn header(
        &self,
    ) -> Result<RequestObservationHeader, ConversationStoreError> {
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

    pub(in crate::sqlite) fn field(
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

    pub(in crate::sqlite) fn page(
        &self,
        path: &[String],
        offset: u64,
        limit: usize,
    ) -> Result<RequestObservationPage, ConversationStoreError> {
        field_path(path)?;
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

    pub(in crate::sqlite) fn read(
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

#[cfg(test)]
mod tests {
    use super::BUILDS;
    use crate::sqlite::SqliteConversationStore;
    use crate::sqlite::observation::tests::inspection::inspection_request;
    use crate::sqlite::test_support::store;
    use crate::store::observation::RequestFieldSource;
    use crate::{CanonicalStore, ConversationStoreError, ObservationStore};

    fn frozen_request() -> (SqliteConversationStore, u64) {
        let store = store();
        store.initialize(&[]).unwrap();
        let (_, start) = inspection_request(&store, 0, "original native schema");
        (store, start)
    }

    #[test]
    fn request_inspection_reuses_one_layout_across_header_page_and_ranges() {
        let (store, start) = frozen_request();
        BUILDS.with(|builds| builds.set(0));
        let header = store.request_summary_header_at(start, start).unwrap();
        let page = store
            .request_field_page_at(RequestFieldSource::Frozen(start), start, &[], 0, 1)
            .unwrap();
        assert!(!page.fields.is_empty());
        let mut bytes = Vec::new();
        for offset in [0, 8, 16, 24] {
            let chunk = store
                .request_value_read_at(RequestFieldSource::Frozen(start), start, &[], offset, 8)
                .unwrap();
            bytes.extend(chunk.bytes);
            assert_eq!(chunk.readable_end, header.encoded_bytes);
        }
        assert_eq!(bytes.len(), 32);
        let builds = BUILDS.with(std::cell::Cell::get);
        println!("request inspection layout rebuilds for header, page and four ranges: {builds}");
        assert_eq!(builds, 1);
    }

    #[test]
    fn request_inspection_reports_offsets_beyond_byte_and_page_frontiers_as_invalid_ranges() {
        let (store, start) = frozen_request();
        let header = store.request_summary_header_at(start, start).unwrap();
        let byte_error = store
            .request_value_read_at(
                RequestFieldSource::Frozen(start),
                start,
                &[],
                header.encoded_bytes + 1,
                16,
            )
            .unwrap_err();
        let page_error = store
            .request_field_page_at(
                RequestFieldSource::Frozen(start),
                start,
                &[],
                header.children_total + 1,
                1,
            )
            .unwrap_err();
        assert!(
            matches!(byte_error, ConversationStoreError::InvalidContentRange)
                && matches!(page_error, ConversationStoreError::InvalidContentRange),
            "byte error: {byte_error:?}; page error: {page_error:?}"
        );
    }
}
