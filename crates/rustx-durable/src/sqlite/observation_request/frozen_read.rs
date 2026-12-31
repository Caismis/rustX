use std::cell::{OnceCell, RefCell};
use std::io::{Read, Seek, SeekFrom, Write};
use std::ops::Range;
use std::sync::Arc;

use rustx_types::model::selected_input::SelectedModelInput;
use rustx_types::runtime::identity::{ConversationId, RequestId};
use serde_json::Value;

use super::{
    Connection, ConversationStoreError, FrozenMessages, ObservationValueChunk, OptionalExtension,
    RequestObservationField, RequestObservationHeader, RequestObservationPage, field_path, params,
    storage, validate_start,
};
use crate::model::snapshot::RequestSnapshot;
use crate::observation::{
    HEADER_PAGE_MAX, RequestObservationKey, RequestObservationOutcome, RequestPreview,
    TraceRequestPredecessorHeader, cut::CollectionFrontier,
};
use crate::read_layout::{ObservationReadError, SeekableObservationSource};
use crate::sqlite::{
    request::{
        input::{Selection, VerifiedPrefix},
        snapshot,
    },
    statements::FixedStatements,
};

#[cfg(test)]
thread_local! {
    pub(super) static BUILDS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

pub(in crate::sqlite) struct RequestRead {
    request: RequestId,
    sequence: u64,
    source: Arc<SeekableObservationSource>,
    terminal: OnceCell<Terminal>,
    archive: Option<Archive>,
    message_headers: Vec<Vec<u8>>,
    first: usize,
    total: usize,
}

struct Terminal {
    header: RequestObservationOutcome,
    source: Arc<SeekableObservationSource>,
}

struct Archive {
    file: std::fs::File,
    len: u64,
    messages: Range<u64>,
}

impl Archive {
    fn write(
        prefix: &SeekableObservationSource,
        detail: &(impl serde::Serialize + schemars::JsonSchema),
    ) -> Result<Self, ConversationStoreError> {
        let mut file = tempfile::tempfile().map_err(|error| storage(error.to_string()))?;
        let mut writer = std::io::BufWriter::with_capacity(65_536, &mut file);
        rustx_types::observation::structural_json::to_writer(&mut writer, detail)
            .map_err(|error| storage(error.to_string()))?;
        writer.flush().map_err(|error| storage(error.to_string()))?;
        drop(writer);
        let len = file
            .stream_position()
            .map_err(|error| storage(error.to_string()))?;
        let (start, end) = prefix
            .field_span(&["messages".into()])
            .map_err(field_error)?;
        let suffix = prefix.byte_length() - end;
        if len < prefix.byte_length() || len > 9_007_199_254_740_991 {
            return Err(storage("invalid complete request extent"));
        }
        Ok(Self {
            file,
            len,
            messages: start..len - suffix,
        })
    }

    fn span(&self, path: &[String]) -> Option<Range<u64>> {
        match path {
            [] => Some(0..self.len),
            [field] if message_list(field) => Some(self.messages.clone()),
            _ => None,
        }
    }

    fn read(
        &self,
        span: Range<u64>,
        offset: u64,
        max_bytes: u32,
    ) -> Result<ObservationValueChunk, ConversationStoreError> {
        let readable_end = span.end - span.start;
        let remaining = readable_end
            .checked_sub(offset)
            .ok_or(ConversationStoreError::InvalidContentRange)?;
        let length = usize::try_from(remaining.min(u64::from(max_bytes)))
            .map_err(|_| ConversationStoreError::InvalidContentRange)?;
        let mut bytes = vec![0; length];
        let mut file = &self.file;
        file.seek(SeekFrom::Start(span.start + offset))
            .and_then(|_| file.read_exact(&mut bytes))
            .map_err(|error| storage(error.to_string()))?;
        let end_offset = offset + bytes.len() as u64;
        Ok(ObservationValueChunk {
            bytes,
            end_offset,
            readable_end,
            next_offset: (end_offset < readable_end).then_some(end_offset),
        })
    }
}

fn message_list(field: &str) -> bool {
    field == "messages"
        || field
            .strip_prefix('@')
            .and_then(|n| n.parse::<usize>().ok())
            == Some(crate::observation::trace::frozen::REQUEST_MESSAGES_ORDINAL)
}
fn message_index(index: &str) -> Option<usize> {
    index.strip_prefix('@').unwrap_or(index).parse().ok()
}

pub(in crate::sqlite) enum RequestPart {
    Complete,
    Fields,
    Messages(Range<usize>),
}

impl RequestPart {
    pub(in crate::sqlite) fn field(path: &[String]) -> Self {
        match path {
            [field, ordinal, ..] if message_list(field) => message_index(ordinal)
                .map_or(Self::Fields, |i| Self::Messages(i..i.saturating_add(1))),
            [field, ..] if !message_list(field) => Self::Fields,
            _ => Self::Complete,
        }
    }

    pub(in crate::sqlite) fn page(
        path: &[String],
        offset: u64,
        limit: usize,
    ) -> Result<Self, ConversationStoreError> {
        if !(1..=HEADER_PAGE_MAX).contains(&limit) {
            return Err(ConversationStoreError::InvalidContentRange);
        }
        if matches!(path, [field] if message_list(field)) {
            let first =
                usize::try_from(offset).map_err(|_| ConversationStoreError::InvalidContentRange)?;
            Ok(Self::Messages(first..first.saturating_add(limit)))
        } else {
            Ok(Self::field(path))
        }
    }
}

#[derive(Default)]
pub(in crate::sqlite) struct RequestReadCache {
    version: (u64, u64),
    predecessor: Option<(u64, Option<TraceRequestPredecessorHeader>)>,
    complete: Option<RequestRead>,
    fields: Option<RequestRead>,
    window: Option<RequestRead>,
    prefix: VerifiedPrefix,
}

impl RequestReadCache {
    fn validate(
        &mut self,
        connection: &Connection,
        sequence: u64,
        through: u64,
    ) -> Result<(), ConversationStoreError> {
        validate_start(connection, sequence, through)?;
        let data_version = crate::sqlite::schema::version(connection, "PRAGMA main.data_version")?;
        let version = (data_version, connection.total_changes());
        if version != self.version {
            *self = Self {
                version,
                ..Self::default()
            };
        }
        Ok(())
    }

    pub(in crate::sqlite) fn predecessor(
        &mut self,
        connection: &Connection,
        sequence: u64,
        through: u64,
    ) -> Result<Option<TraceRequestPredecessorHeader>, ConversationStoreError> {
        self.validate(connection, sequence, through)?;
        if let Some((start, previous)) = &self.predecessor
            && *start == sequence
        {
            return Ok(previous.clone());
        }
        let previous =
            crate::sqlite::observation_trace::previous_primary(connection, sequence - 1, through)?;
        self.predecessor = Some((sequence, previous.clone()));
        Ok(previous)
    }

    pub(in crate::sqlite) fn get(
        &mut self,
        connection: &Connection,
        sequence: u64,
        through: u64,
        part: RequestPart,
    ) -> Result<&RequestRead, ConversationStoreError> {
        self.validate(connection, sequence, through)?;
        let same = |read: &RequestRead| read.sequence == sequence;
        let slot = if matches!(part, RequestPart::Complete)
            || self
                .complete
                .as_ref()
                .is_some_and(|read| same(read) && read.covers(&part))
        {
            &mut self.complete
        } else if matches!(part, RequestPart::Fields) && !self.window.as_ref().is_some_and(same) {
            &mut self.fields
        } else {
            &mut self.window
        };
        if slot
            .as_ref()
            .is_none_or(|read| !same(read) || !read.covers(&part))
        {
            *slot = None;
            *slot = Some(RequestRead::build(
                connection,
                sequence,
                part,
                &mut self.prefix,
            )?);
        }
        Ok(slot.as_ref().expect("cached request layout"))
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
    fn covers(&self, part: &RequestPart) -> bool {
        match part {
            RequestPart::Messages(range) => {
                self.first <= range.start
                    && self.first + self.message_headers.len() >= range.end.min(self.total)
            }
            RequestPart::Complete | RequestPart::Fields => true,
        }
    }

    fn build(
        connection: &Connection,
        sequence: u64,
        part: RequestPart,
        prefix: &mut VerifiedPrefix,
    ) -> Result<Self, ConversationStoreError> {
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
        let frozen = snapshot::read_observed(connection, &scope, &request, sequence)?;
        let retained_through = match &part {
            RequestPart::Complete | RequestPart::Messages(Range { start: 0, .. }) => {
                super::retained_through(connection, &frozen.metadata, sequence)
            }
            _ => None,
        };
        let (snapshot, messages, first, total) = match part {
            RequestPart::Complete => {
                let (snapshot, total) = frozen.select(connection, &scope, Selection::Complete)?;
                let model = snapshot::reconstruct_snapshot_input(connection, &scope, &snapshot)?;
                #[cfg(test)]
                BUILDS.with(|builds| builds.set(builds.get() + 1));
                (snapshot, model.messages, 0, total)
            }
            RequestPart::Fields => (frozen.metadata, SelectedModelInput::default(), 0, 0),
            RequestPart::Messages(range) => {
                let first = range.start;
                let selection = if retained_through.is_some() {
                    Selection::Complete
                } else {
                    Selection::Window(range.clone(), prefix)
                };
                let (snapshot, total) = frozen.select(connection, &scope, selection)?;
                let messages = snapshot
                    .input
                    .iter()
                    .take(range.len())
                    .map(|item| {
                        RequestSnapshot::resolve_input(item, |source| {
                            snapshot::load_original(connection, &scope, source)
                        })
                        .map_err(|e| ConversationStoreError::InvalidReference(e.to_string()))
                    })
                    .collect::<Result<Vec<_>, _>>()?;
                (snapshot, messages.into(), first, total)
            }
        };
        let prefix = messages.range(0..messages.len().min(HEADER_PAGE_MAX));
        let message_headers = RefCell::new(Vec::with_capacity(prefix.len()));
        let page = FrozenMessages {
            first,
            retained_through,
            connection,
            scope: &scope,
            messages: &prefix,
            snapshot: &snapshot,
            sequence,
            headers: Some(&message_headers),
        };
        let source = SeekableObservationSource::new(
            &crate::observation::trace::frozen_request_detail(&snapshot, &page),
        )
        .map_err(storage)?;
        let archive = if prefix.len() < messages.len() {
            let all = FrozenMessages {
                messages: &messages,
                headers: None,
                ..page
            };
            let detail = crate::observation::trace::frozen_request_detail(&snapshot, all);
            Some(Archive::write(&source, &detail)?)
        } else {
            None
        };
        Ok(Self {
            request,
            sequence,
            source: Arc::new(source),
            archive,
            terminal: OnceCell::new(),
            message_headers: message_headers.into_inner(),
            first,
            total,
        })
    }

    fn outcome(
        &self,
        connection: &Connection,
        through: u64,
    ) -> Result<Option<&Terminal>, ConversationStoreError> {
        if let Some(terminal) = self.terminal.get() {
            return Ok((terminal.header.terminal_sequence <= through).then_some(terminal));
        }
        let Some(event) = super::terminal_at(connection, &self.request, self.sequence, through)?
        else {
            return Ok(None);
        };
        let outcome = crate::observation::trace::frozen_request_outcome(&event.event)
            .ok_or_else(|| storage("native request outcome unavailable"))?;
        let source = SeekableObservationSource::new(&outcome).map_err(storage)?;
        let failure = outcome
            .failure
            .as_ref()
            .map(crate::observation::trace::frozen::BorrowedFailure::header);
        let header = RequestObservationOutcome {
            terminal_sequence: event.sequence,
            usage: outcome.usage.clone(),
            failure,
            generation: outcome.generation,
        };
        Ok(Some(self.terminal.get_or_init(|| Terminal {
            header,
            source: Arc::new(source),
        })))
    }

    pub(in crate::sqlite) fn resolved_field(
        &self,
        connection: &Connection,
        through: u64,
        path: &[String],
        previous: Option<crate::observation::trace::TraceRequestPredecessor>,
    ) -> Result<Option<Self>, ConversationStoreError> {
        let source = match path.first().map(String::as_str) {
            Some("usage" | "failure" | "generation") => {
                let Some(terminal) = self.outcome(connection, through)? else {
                    return Ok(None);
                };
                Arc::clone(&terminal.source)
            }
            Some("predecessor") => {
                let Some(previous) = previous else {
                    return Ok(None);
                };
                Arc::new(
                    SeekableObservationSource::from_json(
                        &serde_json::json!({"predecessor":previous}),
                    )
                    .map_err(storage)?,
                )
            }
            _ => return Ok(None),
        };
        Ok(Some(Self {
            request: self.request.clone(),
            sequence: self.sequence,
            source,
            archive: None,
            terminal: OnceCell::new(),
            message_headers: Vec::new(),
            first: 0,
            total: 0,
        }))
    }

    fn messages(&self) -> CollectionFrontier {
        CollectionFrontier {
            revision: self.sequence,
            domain: "messages".into(),
            total: self.total as u64,
            loaded: 0,
            next_offset: (self.total > 0).then_some(0),
        }
    }

    pub(in crate::sqlite) fn preview(
        &self,
        connection: &Connection,
        through: u64,
    ) -> Result<RequestPreview, ConversationStoreError> {
        let field = self.field(&[])?;
        Ok(RequestPreview {
            value: field.value,
            outcome: self
                .outcome(connection, through)?
                .map(|terminal| terminal.header.clone()),
            messages: self.messages(),
            deferred: field.deferred,
        })
    }

    pub(in crate::sqlite) fn header(
        &self,
    ) -> Result<RequestObservationHeader, ConversationStoreError> {
        let field = self.field(&[])?;
        Ok(RequestObservationHeader {
            request_id: Some(self.request.clone()),
            started_sequence: self.sequence,
            value: field.value,
            content: Vec::new(),
            collections: vec![self.messages()],
            encoded_bytes: field.encoded_bytes,
            children_total: field.children_total,
            deferred: field.deferred,
        })
    }

    fn local_path<'a>(
        &self,
        path: &'a [String],
    ) -> Result<std::borrow::Cow<'a, [String]>, ConversationStoreError> {
        field_path(path)?;
        if let [field, ordinal, ..] = path
            && message_list(field)
            && let Some(ordinal) = message_index(ordinal)
        {
            let index = ordinal
                .checked_sub(self.first)
                .filter(|&i| i < self.message_headers.len())
                .ok_or_else(|| {
                    ConversationStoreError::InvalidReference("invalid request message path".into())
                })?;
            if self.first == 0 {
                return Ok(std::borrow::Cow::Borrowed(path));
            }
            let mut local = path.to_vec();
            local[1] = index.to_string();
            return Ok(std::borrow::Cow::Owned(local));
        }
        Ok(std::borrow::Cow::Borrowed(path))
    }

    pub(in crate::sqlite) fn field(
        &self,
        path: &[String],
    ) -> Result<RequestObservationField, ConversationStoreError> {
        let local = self.local_path(path)?;
        let (encoded_bytes, children_total, preview, key_bytes) =
            self.source.inspection_field(&local).map_err(field_error)?;
        let (encoded_bytes, children_total) =
            match self.archive.as_ref().and_then(|a| a.span(&local)) {
                Some(range) => (
                    range.end - range.start,
                    if local.is_empty() {
                        children_total
                    } else {
                        self.total as u64
                    },
                ),
                None => (encoded_bytes, children_total),
            };
        let message_header = match &*local {
            [messages, ordinal] if message_list(messages) => {
                message_index(ordinal).and_then(|ordinal| self.message_headers.get(ordinal))
            }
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
        let messages = matches!(path, [field] if message_list(field));
        let local = if messages {
            if offset > self.total as u64 {
                return Err(ConversationStoreError::InvalidContentRange);
            }
            offset
                .checked_sub(self.first as u64)
                .ok_or(ConversationStoreError::InvalidContentRange)?
        } else {
            offset
        };
        let (total, children) = self
            .source
            .inspection_children(&self.local_path(path)?, local, limit)
            .map_err(field_error)?;
        let total = if messages { self.total as u64 } else { total };
        let mut path = path.to_vec();
        let mut fields = Vec::with_capacity(children.len());
        for (index, child) in children.into_iter().enumerate() {
            path.push(if messages {
                (offset + index as u64).to_string()
            } else {
                child
            });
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
        let path = self.local_path(path)?;
        if max_bytes == 0 || max_bytes > 65_536 {
            return Err(ConversationStoreError::InvalidContentRange);
        }
        if let Some(archive) = &self.archive
            && let Some(span) = archive.span(&path)
        {
            return archive.read(span, offset, max_bytes);
        }
        let chunk = self
            .source
            .read(&path, offset, max_bytes)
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
        let header = store
            .request_field_header_at(RequestFieldSource::Frozen(start), start, &[])
            .unwrap();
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
        let header = store
            .request_field_header_at(RequestFieldSource::Frozen(start), start, &[])
            .unwrap();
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
