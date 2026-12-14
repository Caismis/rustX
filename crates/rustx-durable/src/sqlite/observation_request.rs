//! Structural inspection of frozen requests and segmented state sources.
use super::{Connection, ConversationStoreError, OptionalExtension, params, sqlite_error, storage};
use crate::observation::{
    HEADER_PAGE_MAX, ObservationValueChunk, RequestObservationField, RequestObservationHeader,
    RequestObservationPage,
};
use crate::sqlite::statements::FixedStatements;
use rustx_types::runtime::identity::RequestId;
mod frozen_read;
pub(super) use frozen_read::{RequestRead, RequestReadCache};
mod input;
#[cfg(test)]
mod input_tests;
pub mod provenance;

fn provenance_source(
    sequence: u64,
    item: u64,
    encoded_bytes: u64,
) -> crate::observation::trace::TraceFieldSource {
    crate::observation::trace::TraceFieldSource::Value {
        field: crate::observation::trace::TraceFieldKind::Provenance,
        domain: format!("trace.records.{sequence}.detail.request.messages"),
        item_offset: item,
        path: vec!["provenance".into()],
        encoded_bytes,
    }
}
fn input_view(
    connection: &Connection,
    scope: &rustx_types::runtime::identity::ConversationId,
    message: &rustx_types::model::input::ModelInputMessage,
    frozen: &rustx_types::model::projected::FrozenModelInput,
    images: &rustx_types::model::images::ResolvedImages,
) -> Result<
    (
        crate::observation::trace::TraceRequestMessage,
        Option<crate::observation::MessageHeader>,
    ),
    ConversationStoreError,
> {
    let original = match frozen {
        rustx_types::model::projected::FrozenModelInput::Original(original) => Some(original),
        _ => None,
    };
    let mut view =
        crate::observation::trace::request::project_message(message, scope, original, Some(images));
    let header = message
        .canonical_id()
        .map(|id| {
            super::observation::message(connection, id)?
                .ok_or_else(|| storage("frozen canonical header unavailable"))
        })
        .transpose()?;
    if let Some(header) = &header {
        crate::observation::trace::request::bind_original_provenance(&mut view, header)?;
    }
    Ok((view, header))
}
#[cfg(any(test, feature = "test-hooks"))]
pub fn legacy_request_source_bytes(
    connection: &Connection,
    sequence: u64,
    scope: &rustx_types::runtime::identity::ConversationId,
    messages: &rustx_types::model::selected_input::SelectedModelInput,
    snapshot: &crate::model::snapshot::RequestSnapshot,
) -> Result<Vec<u8>, ConversationStoreError> {
    let capture = |_ordinal: u64, _bytes: &[u8]| Ok(());
    let value = crate::observation::trace::frozen_request_detail(
        snapshot,
        FrozenMessages {
            connection,
            scope,
            messages,
            snapshot,
            sequence,
            capture_header: &capture,
        },
    );
    let mut bytes = Vec::new();
    rustx_types::observation::structural_json::to_writer(&mut bytes, &value)
        .map_err(|error| storage(error.to_string()))?;
    Ok(bytes)
}
#[cfg(any(test, feature = "test-hooks"))]
type LegacyFieldHeader = (Vec<String>, u64, u64, u64, Vec<u8>);
#[cfg(any(test, feature = "test-hooks"))]
pub fn legacy_field_headers_oracle(
    connection: &Connection,
    sequence: u64,
    scope: &rustx_types::runtime::identity::ConversationId,
    messages: &rustx_types::model::selected_input::SelectedModelInput,
    snapshot: &crate::model::snapshot::RequestSnapshot,
) -> Result<Vec<LegacyFieldHeader>, ConversationStoreError> {
    let headers = std::cell::RefCell::new(Vec::new());
    let capture = |_ordinal: u64, bytes: &[u8]| {
        headers.borrow_mut().push(bytes.to_vec());
        Ok(())
    };
    let value = crate::observation::trace::frozen_request_detail(
        snapshot,
        FrozenMessages {
            connection,
            scope,
            messages,
            snapshot,
            sequence,
            capture_header: &capture,
        },
    );
    let source = crate::read_layout::SeekableObservationSource::new(&value).map_err(storage)?;
    let mut fields = Vec::new();
    source
        .visit_fields(
            |path, _encoded, _parent, start, end, children, key_span, preview| {
                let bytes = if path.len() == 2 && path[0] == "messages" {
                    headers.borrow()[path[1]
                        .parse::<usize>()
                        .map_err(|_| "legacy message ordinal invalid")?]
                    .clone()
                } else {
                    rustx_types::observation::bounded::bounded_bytes(preview, 16_384)
                        .unwrap_or_else(|| b"null".to_vec())
                };
                fields.push((path.to_vec(), start, end, children, bytes));
                if let Some((start, end)) = key_span
                    && path.last().is_some_and(|part| part.starts_with('@'))
                {
                    let mut key = path.to_vec();
                    key.push("$key".into());
                    fields.push((key, start, end, 0, b"\"\"".to_vec()));
                }
                Ok(())
            },
        )
        .map_err(storage)?;
    Ok(fields)
}
type CaptureHeader<'a> = dyn Fn(u64, &[u8]) -> Result<(), ConversationStoreError> + 'a;
struct FrozenMessages<'a> {
    connection: &'a Connection,
    scope: &'a rustx_types::runtime::identity::ConversationId,
    messages: &'a rustx_types::model::selected_input::SelectedModelInput,
    snapshot: &'a crate::model::snapshot::RequestSnapshot,
    sequence: u64,
    capture_header: &'a CaptureHeader<'a>,
}
impl serde::Serialize for FrozenMessages<'_> {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        use serde::ser::{Error as _, SerializeSeq as _};
        let mut sequence = serializer.serialize_seq(Some(self.messages.len()))?;
        for (ordinal, message) in self.messages.iter().enumerate() {
            let frozen = self
                .snapshot
                .input
                .get(ordinal)
                .ok_or_else(|| S::Error::custom("frozen request item absent"))?;
            let (mut view, header) = input_view(
                self.connection,
                self.scope,
                message,
                frozen,
                &self.snapshot.images,
            )
            .map_err(S::Error::custom)?;
            let bytes = provenance::Raw::frozen(frozen, &view.provenance)
                .encoded_bytes()
                .map_err(S::Error::custom)?;
            view.provenance_source = Some(provenance_source(self.sequence, ordinal as u64, bytes));
            let occurrence = rustx_types::context::checkpoint::RequestMessageOccurrence {
                request_id: self.snapshot.request_id.clone(),
                item_index: u32::try_from(ordinal).expect("bounded request input"),
            };
            if crate::observation::trace::identity_fits(occurrence.request_id.as_str()) {
                view.request_occurrence = Some(occurrence.clone());
            }
            let retained = if ordinal == 0 && view.compaction_summary {
                retained_count(self.connection, self.snapshot, self.sequence)
            } else {
                None
            };
            let value = message_value_capture(header.as_ref(), &view, ordinal, retained)
                .map_err(S::Error::custom)?;
            let bytes = rustx_types::observation::bounded::bounded_bytes(&value, 16_384)
                .ok_or_else(|| S::Error::custom("request item header exceeds bound"))?;
            (self.capture_header)(ordinal as u64, &bytes).map_err(S::Error::custom)?;
            sequence.serialize_element(&input::FrozenMessage {
                request_occurrence: &occurrence,
                provenance: provenance::Raw::frozen(frozen, &view.provenance),
                provenance_source: &view.provenance_source,
                role: &view.role,
                message_id: message.canonical_id(),
                source: &view.source,
                blocks: &view.blocks,
                compaction_summary: view.compaction_summary,
                input_unavailable: view.input_unavailable,
                truncated: false,
            })?;
        }
        sequence.end()
    }
}

pub(super) fn started(
    connection: &Connection,
    request: &RequestId,
    through: u64,
) -> Result<u64, ConversationStoreError> {
    let sequence:Option<u64>=connection.query_row_cached("SELECT wire_sequence FROM request_documents WHERE kind='request' AND key=?1 AND wire_sequence<=?2 AND scope=rustx_conversation_row()",params![request.as_str(),through],|row|row.get(0)).optional().map_err(|error|crate::sqlite::sqlite_error(&error,error.to_string()))?;
    sequence.ok_or_else(|| {
        ConversationStoreError::InvalidReference("request is outside native read cut".into())
    })
}
fn encoded_path(path: &[String]) -> Result<String, ConversationStoreError> {
    serde_json::to_string(path).map_err(|error| storage(error.to_string()))
}
pub fn field_path(path: &[String]) -> Result<String, ConversationStoreError> {
    if path.len() > 256
        || path.iter().any(|part| part.len() > 256)
        || encoded_path(path)?.len() > 4096
    {
        return Err(ConversationStoreError::InvalidReference(
            "request field locator exceeds bound".into(),
        ));
    }
    encoded_path(path)
}
pub fn validate_start(
    connection: &Connection,
    sequence: u64,
    through: u64,
) -> Result<(), ConversationStoreError> {
    let agent: bool = connection
        .query_row_cached(
            "SELECT EXISTS(SELECT 1 FROM conversation_entries WHERE wire_sequence=?1 AND wire_sequence<=?2 AND event_owner_kind='agent' AND event_kind='model_request_started')",
            params![sequence, through],
            |row| row.get(0),
        )
        .map_err(|error| sqlite_error(&error, error.to_string()))?;
    if agent {
        Ok(())
    } else {
        Err(ConversationStoreError::InvalidReference(
            "source is not an actual primary Agent Request start".into(),
        ))
    }
}
#[cfg(feature = "test-hooks")]
pub fn page_at(
    connection: &Connection,
    sequence: u64,
    through: u64,
    path: &[String],
    offset: u64,
    limit: usize,
) -> Result<RequestObservationPage, ConversationStoreError> {
    RequestRead::load(connection, sequence, through)?.page(path, offset, limit)
}
// The CASE branches must reject malformed cells before rusqlite allocates them.
// NULL is legal only for an absent key; integer 0 deliberately fails BLOB decode.
#[cfg(feature = "test-hooks")]
pub fn read_at(
    connection: &Connection,
    sequence: u64,
    through: u64,
    path: &[String],
    offset: u64,
    max_bytes: u32,
) -> Result<ObservationValueChunk, ConversationStoreError> {
    RequestRead::load(connection, sequence, through)?.read(path, offset, max_bytes)
}
#[cfg(feature = "test-hooks")]
pub fn field_header_at(
    connection: &Connection,
    sequence: u64,
    through: u64,
    path: &[String],
) -> Result<RequestObservationField, ConversationStoreError> {
    RequestRead::load(connection, sequence, through)?.field(path)
}
fn typed_value<T: serde::Serialize + schemars::JsonSchema>(
    value: &T,
) -> Result<serde_json::Value, ConversationStoreError> {
    let root = rustx_types::observation::structural_json::root::<T>();
    serde_json::to_value(rustx_types::observation::structural_json::Encoded {
        value,
        schema: &root,
        root: &root,
    })
    .map_err(|error| storage(error.to_string()))
}

fn outcome_header(
    event: &rustx_types::events::types::RuntimeEventEnvelope,
    source: &crate::observation::trace::frozen::RequestOutcomeSource<'_>,
) -> Result<crate::observation::RequestObservationOutcome, ConversationStoreError> {
    let encoded_bytes = super::content::structural_json(source)?.len() as u64;
    let failure_deferred = source
        .failure
        .as_ref()
        .is_some_and(|value| value.message().chars().nth(256).is_some());
    let failure = source
        .failure
        .as_ref()
        .map(crate::observation::trace::frozen::BorrowedFailure::header);
    Ok(crate::observation::RequestObservationOutcome {
        terminal_sequence: event.sequence,
        event_id: (event.event_id.as_str().len() <= 512).then(|| event.event_id.clone()),
        usage: source.usage.clone(),
        failure,
        generation: source.generation,
        failure_deferred,
        encoded_bytes,
    })
}

fn terminal_at(
    connection: &Connection,
    source_sequence: u64,
    through: u64,
) -> Result<Option<rustx_types::events::types::RuntimeEventEnvelope>, ConversationStoreError> {
    validate_start(connection, source_sequence, through)?;
    let terminal: Option<Option<u64>> = connection
        .query_row_cached(
            "SELECT min(wire_sequence) FROM (
           SELECT min(e.wire_sequence) AS wire_sequence FROM conversation_entries e JOIN request_documents d
             ON d.scope=e.conversation_id AND d.key=e.event_request_id
             WHERE d.kind='request' AND d.wire_sequence=?1 AND e.event_kind='model_request_completed'
           UNION ALL
           SELECT min(e.wire_sequence) AS wire_sequence FROM conversation_entries e JOIN request_documents d
             ON d.scope=e.conversation_id AND d.key=e.event_request_id
             WHERE d.kind='request' AND d.wire_sequence=?1 AND e.event_kind='model_request_failed'
         )",
            [source_sequence],
            |row| row.get(0),
        )
        .optional()
        .map_err(|error| sqlite_error(&error, error.to_string()))?;
    let Some(terminal) = terminal.flatten().filter(|sequence| *sequence <= through) else {
        return Ok(None);
    };
    if terminal <= source_sequence {
        return Err(storage("request terminal precedes the frozen request"));
    }
    super::journal::find_event_at_sequence(connection, terminal)?
        .map(Some)
        .ok_or_else(|| storage("native request outcome unavailable"))
}

pub fn outcome_at(
    connection: &Connection,
    source_sequence: u64,
    through: u64,
) -> Result<Option<crate::observation::RequestObservationOutcome>, ConversationStoreError> {
    terminal_at(connection, source_sequence, through)?
        .map(|event| {
            let source = crate::observation::trace::frozen_request_outcome(&event.event)
                .ok_or_else(|| storage("native request outcome unavailable"))?;
            outcome_header(&event, &source)
        })
        .transpose()
}
pub fn outcome_read_at(
    connection: &Connection,
    source_sequence: u64,
    through: u64,
    path: &[String],
    offset: u64,
    max_bytes: u32,
) -> Result<ObservationValueChunk, ConversationStoreError> {
    let event = terminal_at(connection, source_sequence, through)?.ok_or_else(|| {
        ConversationStoreError::InvalidReference(
            "request terminal source is outside native cut".into(),
        )
    })?;
    let source = crate::observation::trace::frozen_request_outcome(&event.event)
        .ok_or_else(|| storage("native request outcome unavailable"))?;
    let bytes = match path
        .iter()
        .map(String::as_str)
        .collect::<Vec<_>>()
        .as_slice()
    {
        [] => super::content::structural_json(&source)?,
        ["failure"] => super::content::structural_json(&source.failure)?,
        ["failure", "message", "text"] => super::content::structural_json(
            &source
                .failure
                .as_ref()
                .map(crate::observation::trace::frozen::BorrowedFailure::message),
        )?,
        ["usage"] => super::content::structural_json(&source.usage)?,
        ["generation"] => super::content::structural_json(&source.generation)?,
        _ => {
            return Err(ConversationStoreError::InvalidReference(
                "request terminal field is not allowlisted".into(),
            ));
        }
    };
    super::content::value_chunk(&bytes, offset, max_bytes)
}

pub fn outcome(
    connection: &Connection,
    request: &RequestId,
    through: u64,
) -> Result<Option<crate::observation::RequestObservationOutcome>, ConversationStoreError> {
    outcome_at(connection, started(connection, request, through)?, through)
}
pub fn outcome_read(
    connection: &Connection,
    request: &RequestId,
    through: u64,
    path: &[String],
    offset: u64,
    max_bytes: u32,
) -> Result<ObservationValueChunk, ConversationStoreError> {
    outcome_read_at(
        connection,
        started(connection, request, through)?,
        through,
        path,
        offset,
        max_bytes,
    )
}
fn bounded_message_descriptor(
    message: &crate::observation::trace::TraceRequestMessage,
    mut loaded: usize,
    deferred: bool,
) -> Result<serde_json::Value, ConversationStoreError> {
    // A full native input view may carry detail-sized blocks. Admit its
    // canonical descriptor before materializing JSON; original block bytes
    // remain available through the exact canonical bindings below.
    #[derive(serde::Serialize)]
    struct Descriptor<'a> {
        #[serde(skip_serializing_if = "std::ops::Not::not")]
        compaction_summary: bool,
        #[serde(skip_serializing_if = "std::ops::Not::not")]
        input_unavailable: bool,
        request_occurrence: &'a Option<rustx_types::context::checkpoint::RequestMessageOccurrence>,
        provenance: &'a crate::observation::trace::TraceInputProvenance,
        provenance_source: &'a Option<crate::observation::trace::TraceFieldSource>,
        role: &'a crate::observation::trace::TraceMessageRole,
        message_id: &'a Option<rustx_types::runtime::identity::MessageId>,
        source: &'a Option<String>,
        blocks: &'a [crate::observation::trace::TraceContentBlock],
        truncated: bool,
    }
    impl schemars::JsonSchema for Descriptor<'_> {
        fn schema_name() -> std::borrow::Cow<'static, str> {
            <crate::observation::trace::TraceRequestMessage as schemars::JsonSchema>::schema_name()
        }
        fn json_schema(generator: &mut schemars::SchemaGenerator) -> schemars::Schema {
            <crate::observation::trace::TraceRequestMessage as schemars::JsonSchema>::json_schema(
                generator,
            )
        }
    }
    let value = loop {
        let descriptor = Descriptor {
            compaction_summary: message.compaction_summary,
            input_unavailable: message.input_unavailable,
            request_occurrence: &message.request_occurrence,
            provenance_source: &message.provenance_source,
            provenance: &message.provenance,
            role: &message.role,
            message_id: &message.message_id,
            source: &message.source,
            blocks: &message.blocks[..loaded],
            truncated: message.truncated || loaded < message.blocks.len() || deferred,
        };
        if let Some(value) = crate::observation::bounded::structural_value(&descriptor) {
            break value;
        }
        loaded = loaded
            .checked_sub(1)
            .ok_or_else(|| storage("native Trace identity exceeds finite descriptor bound"))?;
    };
    Ok(value)
}
// The selected suffix is in canonical order. Probe only the transition from
// installed history to new input, including when compaction ran after inbound
// adoption. Never fold a request-only insertion into an unproven prefix.
fn retained_count(
    connection: &Connection,
    snapshot: &crate::model::snapshot::RequestSnapshot,
    sequence: u64,
) -> Option<u32> {
    use rustx_types::model::projected::FrozenModelInput;
    use rustx_types::runtime::identity::MessageId;

    let activation =
        super::projection::eligibility_header(connection, snapshot.history_cut.activation.0)
            .ok()?;
    if activation.checkpoint != snapshot.history_cut.checkpoint_id.as_ref()?.as_str()
        || activation.journal >= sequence
    {
        return None;
    }
    let previous_start = connection.query_row_cached(
        "SELECT coalesce(max(wire_sequence),0) FROM entries INDEXED BY entries_journal_primary_request_kind_idx
         WHERE conversation_id=rustx_conversation_row() AND event_owner_kind='agent'
           AND event_kind='model_request_started' AND wire_sequence<?1",
        [sequence], |row| row.get::<_, u64>(0),
    ).ok()?;
    if previous_start > activation.journal {
        return None;
    }
    let installed_through = activation.ledger;
    let first_inbound: Option<u64> = connection
        .query_row_cached(
            "SELECT (SELECT message_ordinal FROM conversation_entries
                      WHERE message_id=json_extract(e.event_json,'$.event.message_ids[0]'))
             FROM entries e INDEXED BY entries_journal_kind_idx
             WHERE conversation_id=rustx_conversation_row() AND event_kind_key=x'0001'
               AND wire_sequence>?1 AND wire_sequence<?2 ORDER BY wire_sequence LIMIT 1",
            [previous_start, sequence],
            |row| row.get(0),
        )
        .optional()
        .ok()?;
    let mut through = first_inbound.map_or(installed_through, |first| {
        installed_through.min(first.saturating_sub(1))
    });
    let position = |id: &MessageId| -> Option<u64> {
        connection
            .query_row_cached(
                "SELECT message_ordinal FROM conversation_entries WHERE message_id=?1",
                [id.as_str()],
                |row| row.get(0),
            )
            .ok()
    };
    if let Some(rustx_types::model::input::RequestOnlyInsertionAnchor::BeforeMessage(id)) =
        &snapshot.unresolved_output_carryover_anchor
        && snapshot.unresolved_output_carryover.is_some()
    {
        through = through.min(position(id)?.checked_sub(1)?);
    }
    let mut start = 1;
    let mut end = snapshot.input.len();
    while start < end {
        let mid = start + (end - start) / 2;
        let retained = match snapshot.input.get(mid)? {
            FrozenModelInput::Original(source) => position(&source.message_id)? <= through,
            FrozenModelInput::Derived(value) => {
                let Some(source) = value.sources.single() else {
                    return None;
                };
                position(&source.message_id)? <= through
            }
            FrozenModelInput::RequestOnly(_) => false,
        };
        if retained {
            start = mid + 1;
        } else {
            end = mid;
        }
    }
    u32::try_from(start - 1).ok()
}

fn message_value_capture(
    header: Option<&crate::observation::MessageHeader>,
    message: &crate::observation::trace::TraceRequestMessage,
    ordinal: usize,
    retained: Option<u32>,
) -> Result<serde_json::Value, ConversationStoreError> {
    let canonical = header.filter(|header| header.role != "tool");
    let initial = if canonical.is_some_and(|header| header.display.is_none()) {
        0
    } else {
        message
            .blocks
            .len()
            .min(crate::observation::trace::bounds::TRACE_DETAIL_BLOCKS)
    };
    let deferred = canonical.is_some_and(|header| header.deferred);
    let mut value = bounded_message_descriptor(message, initial, deferred)?;
    let loaded = value["blocks"].as_array().map_or(0, Vec::len);
    let content = canonical
        .map(message_bindings)
        .transpose()?
        .unwrap_or_default();
    let domain = format!("messages.{ordinal}.blocks");
    let total = message.blocks.len() as u64;
    let pretrimmed = loaded < message.blocks.len();
    let loaded = loaded as u64;
    let collections = vec![crate::observation::cut::CollectionFrontier {
        revision: 1,
        domain,
        total,
        loaded,
        next_offset: (loaded < total).then_some(loaded),
    }];
    // Inspection metadata only, outside the exact serialized model input.
    if let Some(count) = retained {
        value["retained_count"] = serde_json::Value::from(count);
    }
    value["content"] = typed_value(&content)?;
    value["collections"] = typed_value(&collections)?;
    value["deferred"] = serde_json::Value::Bool(deferred || pretrimmed);
    while rustx_types::observation::bounded::bounded_bytes(&value, 16_384).is_none() {
        value["truncated"] = serde_json::Value::Bool(true);
        value["deferred"] = serde_json::Value::Bool(true);
        if value["content"]
            .as_array_mut()
            .is_some_and(|content| content.pop().is_some())
        {
            continue;
        }
        if let Some(blocks) = value["blocks"].as_array_mut()
            && blocks.pop().is_some()
        {
            let loaded = serde_json::Value::String(blocks.len().to_string());
            value["collections"][0]["loaded"] = loaded.clone();
            value["collections"][0]["next_offset"] = loaded;
            continue;
        }
        return Err(storage(
            "native Trace identity exceeds finite descriptor bound",
        ));
    }
    Ok(value)
}
fn message_bindings(
    header: &crate::observation::MessageHeader,
) -> Result<Vec<crate::observation::cut::ContentBinding>, ConversationStoreError> {
    use rustx_types::observation::content::{CanonicalContentComponent, ContentSource};
    let mut content = Vec::new();
    for binding in &header.content {
        if matches!(
            binding.content_ref.source,
            ContentSource::CanonicalMessageBlock {
                component: CanonicalContentComponent::MessageMetadata,
                ..
            }
        ) {
            if header.identity.is_none() {
                content.push(crate::observation::cut::ContentBinding {
                    path: vec!["message_id".into()],
                    source_path: Some(vec!["id".into()]),
                    content_ref: binding.content_ref.clone(),
                    deferred: true,
                });
            }
            continue;
        }
        let Some(position) = binding.path.iter().position(|field| field == "content") else {
            continue;
        };
        let Some(index) = binding.path.get(position + 1) else {
            continue;
        };
        let mut path = vec!["blocks".into()];
        path.push(index.clone());
        let component = match &binding.content_ref.source {
            ContentSource::CanonicalMessageBlock { component, .. } => *component,
            _ => continue,
        };
        let native_index = index
            .parse::<usize>()
            .map_err(|_| storage("canonical block locator invalid"))?;
        let native_kind = native_block_kind(header, native_index);
        let selections: Vec<(Vec<String>, Option<Vec<String>>)> =
            if component == CanonicalContentComponent::BlockMetadata {
                if native_kind == Some("tool_call") {
                    vec![(vec!["name".into()], Some(vec!["name".into()]))]
                } else {
                    Vec::new()
                }
            } else {
                match binding.path.last().map(String::as_str) {
                    Some("text") => vec![(vec!["text".into(), "text".into()], None)],
                    Some("arguments") => vec![(vec!["arguments".into(), "value".into()], None)],
                    Some("value") => vec![(vec!["value".into(), "value".into()], None)],
                    _ => match native_kind {
                        Some("file") => vec![
                            (
                                vec!["artifact".into(), "name".into()],
                                Some(vec!["name".into()]),
                            ),
                            (
                                vec!["artifact".into(), "mime_type".into()],
                                Some(vec!["mime_type".into()]),
                            ),
                        ],
                        Some("image") => vec![(vec!["alt".into()], Some(vec!["alt".into()]))],
                        Some("upload") => vec![(vec!["name".into()], Some(vec!["name".into()]))],
                        _ => Vec::new(),
                    },
                }
            };
        for (suffix, source_path) in selections {
            let mut target = path.clone();
            target.extend(suffix);
            content.push(crate::observation::cut::ContentBinding {
                source_path,
                path: target,
                content_ref: binding.content_ref.clone(),
                deferred: true,
            });
        }
    }
    Ok(content)
}
fn native_block_kind(
    header: &crate::observation::MessageHeader,
    native_index: usize,
) -> Option<&'static str> {
    header.display.as_ref().and_then(|message| match message {
        rustx_types::message::types::MessageBlock::User(message) => {
            message.content.get(native_index).map(|block| match block {
                rustx_types::message::types::UserContentBlock::Text(_) => "text",
                rustx_types::message::types::UserContentBlock::Image(_) => "image",
                rustx_types::message::types::UserContentBlock::File(_) => "file",
                rustx_types::message::types::UserContentBlock::UploadedFile(_) => "upload",
            })
        }
        rustx_types::message::types::MessageBlock::Assistant(message) => {
            message.content.get(native_index).map(|block| match block {
                rustx_types::message::types::AssistantContentBlock::Text(_) => "text",
                rustx_types::message::types::AssistantContentBlock::Refusal(_) => "refusal",
                rustx_types::message::types::AssistantContentBlock::Reasoning(_) => "reasoning",
                rustx_types::message::types::AssistantContentBlock::ToolCall(_) => "tool_call",
                rustx_types::message::types::AssistantContentBlock::Image(_) => "image",
            })
        }
        rustx_types::message::types::MessageBlock::Tool(message) => message
            .result
            .content
            .get(native_index)
            .map(|block| match block {
                rustx_types::tools::types::ToolResultContent::Text(_) => "text",
                rustx_types::tools::types::ToolResultContent::Json { .. } => "json",
                rustx_types::tools::types::ToolResultContent::Image(_) => "image",
                rustx_types::tools::types::ToolResultContent::File(_) => "file",
            }),
    })
}
