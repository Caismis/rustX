use crate::durable::ConversationStore;
use crate::observation::cut::{CheckpointPageItem, ViewSources};
use crate::runtime_client::checkpoint::{CheckpointPage, CheckpointValueChunk};
use crate::runtime_client::types::RuntimeClientError;
use base64::Engine as _;
use rustx_durable::store::observation::RequestFieldSource;
mod inspection;
mod workflow;
pub(crate) use inspection::{
    canonical_selection, compaction_page, compaction_selection, messages_page, messages_selection,
};
pub(crate) use workflow::{
    history_workflow_node, history_workflow_run_snapshot_document,
    history_workflow_run_snapshot_header, workflow_node, workflow_page, workflow_selection,
};

pub(crate) fn context_selection(domain: &str) -> Option<u64> {
    domain
        .strip_prefix("trace.records.")?
        .strip_suffix(".context")?
        .parse()
        .ok()
}
fn context_page(
    store: &dyn ConversationStore,
    cut: &ViewSources,
    domain: &str,
    offset: u64,
    limit: usize,
) -> Result<CheckpointPage, RuntimeClientError> {
    let start = context_selection(domain).ok_or_else(|| RuntimeClientError::InvalidRequest {
        message: "invalid request Context domain".into(),
    })?;
    let source = cut
        .source_cut
        .as_ref()
        .ok_or(RuntimeClientError::ReadCutExpired)?;
    let page = store
        .observation_request_context_at(source, start, offset, limit.min(16))
        .map_err(RuntimeClientError::observation_store_error)?;
    let items = page
        .items
        .into_iter()
        .enumerate()
        .map(|(index, value)| {
            Ok(CheckpointPageItem {
                body_complete: None,
                key: None,
                offset: offset + index as u64,
                identity: format!("context:{}", offset + index as u64),
                value: Some(
                    crate::observation::bounded::structural_value(&value).ok_or_else(|| {
                        RuntimeClientError::ObservationUnavailable {
                            message: "native Context header exceeds bound".into(),
                        }
                    })?,
                ),
                content: Vec::new(),
                deferred: value.truncated,
            })
        })
        .collect::<Result<Vec<_>, RuntimeClientError>>()?;
    Ok(CheckpointPage {
        collections: Vec::new(),

        read_cut: cut.clone(),
        domain: domain.into(),
        total: page.total,
        items,
        next_offset: page.next_offset,
    })
}
fn selection(domain: &str) -> Option<(u64, Vec<String>)> {
    let tail = domain.strip_prefix("trace.records.")?;
    let (sequence, tail) = tail.split_once('.')?;
    let sequence = sequence.parse().ok()?;
    if tail == "detail" {
        return Some((sequence, Vec::new()));
    }
    let path = tail
        .strip_prefix("detail.request.")?
        .split('.')
        .map(str::to_owned)
        .collect();
    Some((sequence, path))
}
pub(crate) fn needs_predecessor(domain: &str) -> bool {
    if domain.len() > 256 {
        return false;
    }
    domain == "trace.records"
        || selection(domain).is_some_and(|(_, path)| {
            matches!(
                path.first().map(String::as_str),
                None | Some("predecessor" | "previous_system_prompt" | "previous_tools")
            )
        })
}

fn preceding_source<'a>(
    store: &'a dyn ConversationStore,
    local: Option<&crate::durable::observation::TraceRequestPredecessorHeader>,
    through: u64,
) -> Option<(&'a dyn ConversationStore, u64, u64)> {
    match local {
        Some(previous) => previous
            .summary
            .as_ref()
            .map(|_| (store, previous.start_sequence, through)),
        None => store.lineage_request().and_then(|source| {
            source.header.summary.as_ref()?;
            Some((
                source.store.as_ref(),
                source.header.start_sequence,
                source.through,
            ))
        }),
    }
}

fn request_field_source<'a>(
    store: &'a dyn ConversationStore,
    cut: &ViewSources,
    sequence: u64,
    path: &[String],
) -> Result<(&'a dyn ConversationStore, u64, u64, Vec<String>), RuntimeClientError> {
    let alias = match path.first().map(String::as_str) {
        Some("previous_system_prompt") => "effective_system_prompt",
        Some("previous_tools") => "tools",
        _ => return Ok((store, sequence, cut.through, path.to_vec())),
    };
    let local = store
        .observation_request_predecessor_at(sequence, cut.through)
        .map_err(RuntimeClientError::observation_store_error)?;
    let (source, previous, through) = preceding_source(store, local.as_ref(), cut.through)
        .ok_or(RuntimeClientError::ReadCutExpired)?;
    let mut path = path.to_vec();
    path[0] = alias.into();
    Ok((source, previous, through, path))
}

struct RequestView<'a> {
    previous_prompt: Option<Part<'a>>,
    value: serde_json::Value,
    dynamic: bool,
    deferred: bool,
    messages: crate::observation::cut::CollectionFrontier,
}
fn request_view<'a>(
    store: &'a dyn ConversationStore,
    cut: &ViewSources,
    sequence: u64,
) -> Result<RequestView<'a>, RuntimeClientError> {
    let header = store
        .request_preview_at(sequence, cut.through)
        .map_err(RuntimeClientError::observation_store_error)?;
    let mut value = header.value;
    let mut deferred = header.deferred;
    let predecessor = store
        .observation_request_predecessor_at(sequence, cut.through)
        .map_err(RuntimeClientError::observation_store_error)?;
    let previous = preceding_source(store, predecessor.as_ref(), cut.through);
    let mut previous_prompt = None;
    if let Some(previous_header) = predecessor
        .map(|header| header.presentation(false))
        .or_else(|| {
            store
                .lineage_request()
                .map(|source| source.header.presentation(true))
        })
    {
        value["predecessor"] = serde_json::json!(previous_header);
        value["previous_system_prompt"] = if let Some((source, previous, through)) = previous {
            let field = source
                .request_field_header_at(
                    RequestFieldSource::Frozen(previous),
                    through,
                    &["effective_system_prompt".into()],
                )
                .map_err(RuntimeClientError::observation_store_error)?;
            deferred |= field.deferred;
            previous_prompt = Some(Part::Native {
                store: source,
                through,
                request: RequestFieldSource::Frozen(previous),
                path: field.path,
                length: field.encoded_bytes,
            });
            field.value
        } else {
            serde_json::Value::Null
        };
    }
    let outcome = header.outcome;
    if let Some(outcome) = &outcome {
        value["usage"] =
            crate::observation::bounded::structural_value(&outcome.usage).ok_or_else(|| {
                RuntimeClientError::RuntimeFailure {
                    message: "native usage header exceeds its finite contract".into(),
                }
            })?;
        value["failure"] = crate::observation::bounded::structural_value(&outcome.failure)
            .ok_or_else(|| RuntimeClientError::RuntimeFailure {
                message: "native failure header exceeds its finite contract".into(),
            })?;
        value["generation"] = crate::observation::bounded::structural_value(&outcome.generation)
            .ok_or_else(|| RuntimeClientError::RuntimeFailure {
                message: "native generation header exceeds its finite contract".into(),
            })?;
        deferred |= outcome
            .failure
            .as_ref()
            .is_some_and(|failure| failure.message.truncated);
    }
    Ok(RequestView {
        previous_prompt,
        value,
        dynamic: outcome.is_some(),
        deferred,
        messages: header.messages,
    })
}
fn page(
    store: &dyn ConversationStore,
    cut: &ViewSources,
    domain: &str,
    sequence: u64,
    offset: u64,
) -> Result<CheckpointPage, RuntimeClientError> {
    let projection = inspection::projection(store, cut)?;
    let anchor = projection
        .inspection_anchor(sequence)
        .map_err(RuntimeClientError::observation_store_error)?;
    if !inspection::is_request(&anchor) {
        return inspection::page(&projection, &anchor, cut, domain, offset);
    }
    let source = request_view(store, cut, sequence)?;
    let value = serde_json::json!({"id":format!("trace:{sequence}"),"kind":"request","request":source.value,"tool":null,"messages":[],"truncated":source.deferred});
    Ok(CheckpointPage {
        collections: vec![crate::observation::cut::CollectionFrontier {
            domain: format!("{domain}.request.messages"),
            ..source.messages
        }],
        read_cut: cut.clone(),
        domain: domain.into(),
        total: 1,
        items: if offset == 0 {
            vec![CheckpointPageItem {
                body_complete: None,
                key: None,
                offset: 0,
                identity: format!("trace:{sequence}"),
                value: Some(value),
                content: Vec::new(),
                deferred: source.deferred,
            }]
        } else {
            Vec::new()
        },
        next_offset: None,
    })
}
fn field_page(
    store: &dyn ConversationStore,
    cut: &ViewSources,
    domain: &str,
    sequence: u64,
    path: &[String],
    offset: u64,
    limit: usize,
) -> Result<CheckpointPage, RuntimeClientError> {
    let alias = match path.first().map(String::as_str) {
        Some("previous_system_prompt") => {
            Some(("effective_system_prompt", "previous_system_prompt"))
        }
        Some("previous_tools") => Some(("tools", "previous_tools")),
        _ => None,
    };
    let (store, request, through, path) = request_field_source(store, cut, sequence, path)?;
    let source = store
        .request_field_page_at(
            RequestFieldSource::Trace(request),
            through,
            &path,
            offset,
            limit,
        )
        .map_err(RuntimeClientError::observation_store_error)?;
    let mut collections = Vec::new();
    let items = source
        .fields
        .into_iter()
        .enumerate()
        .map(|(index, field)| {
            collections.extend(field.collections.into_iter().map(|mut frontier| {
                let relative = match alias {
                    Some((target, requested)) if frontier.domain == target => requested.to_owned(),
                    Some((target, requested))
                        if frontier
                            .domain
                            .strip_prefix(target)
                            .is_some_and(|rest| rest.starts_with('.')) =>
                    {
                        format!("{requested}{}", &frontier.domain[target.len()..])
                    }
                    _ => frontier.domain,
                };
                frontier.domain = format!("trace.records.{sequence}.detail.request.{relative}");
                frontier
            }));
            CheckpointPageItem {
                body_complete: None,
                key: field.key.map(|key| crate::observation::cut::CheckpointKey {
                    path: vec!["$key".into()],
                    preview: key.preview,
                    encoded_bytes: key.encoded_bytes,
                }),
                offset: offset + index as u64,
                identity: field.path.join("."),
                value: Some(field.value),
                content: field.content,
                deferred: field.deferred,
            }
        })
        .collect();
    Ok(CheckpointPage {
        collections,

        read_cut: cut.clone(),
        domain: domain.into(),
        total: source.total,
        items,
        next_offset: source.next_offset,
    })
}
fn field_read(
    store: &dyn ConversationStore,
    cut: &ViewSources,
    domain: &str,
    sequence: u64,
    parent: &[String],
    selection: (u64, &[String]),
    range: (u64, u32),
) -> Result<CheckpointValueChunk, RuntimeClientError> {
    let (item_offset, path) = selection;
    let (offset, max_bytes) = range;
    let (store, request, through, parent) = request_field_source(store, cut, sequence, parent)?;
    let page = store
        .request_field_page_at(
            RequestFieldSource::Trace(request),
            through,
            &parent,
            item_offset,
            1,
        )
        .map_err(RuntimeClientError::observation_store_error)?;
    let mut selected = if page.total == 0 {
        if item_offset != 0 || !path.is_empty() {
            return Err(RuntimeClientError::InvalidRequest {
                message: "scalar request selection must use item zero and empty path".into(),
            });
        }
        parent
    } else {
        page.fields
            .into_iter()
            .next()
            .ok_or(RuntimeClientError::InvalidRange)?
            .path
    };
    selected.extend_from_slice(path);
    let chunk = store
        .request_value_read_at(
            RequestFieldSource::Trace(request),
            through,
            &selected,
            offset,
            max_bytes,
        )
        .map_err(RuntimeClientError::observation_store_error)?;
    Ok(CheckpointValueChunk {
        representation:
            crate::runtime_client::checkpoint::CheckpointValueRepresentation::CanonicalJsonV1,
        cut: cut.clone(),
        domain: domain.into(),
        item_offset,
        path: path.to_vec(),
        offset,
        bytes_base64: base64::engine::general_purpose::STANDARD.encode(chunk.bytes),
        next_offset: chunk.next_offset,
        readable_end: chunk.readable_end,
    })
}

enum Part<'a> {
    Inline(Vec<u8>),
    Native {
        store: &'a dyn ConversationStore,
        through: u64,
        request: RequestFieldSource,
        path: Vec<String>,
        length: u64,
    },
}
impl Part<'_> {
    fn length(&self) -> u64 {
        match self {
            Self::Inline(bytes) => bytes.len() as u64,
            Self::Native { length, .. } => *length,
        }
    }
}
fn parts<'a>(
    store: &'a dyn ConversationStore,
    cut: &ViewSources,
    sequence: u64,
) -> Result<Vec<Part<'a>>, RuntimeClientError> {
    let fields = store
        .request_field_page_at(
            RequestFieldSource::Frozen(sequence),
            cut.through,
            &[],
            0,
            32,
        )
        .map_err(RuntimeClientError::observation_store_error)?;
    if fields.next_offset.is_some() {
        return Err(RuntimeClientError::RuntimeFailure {
            message: "request DTO field count exceeds its closed contract".into(),
        });
    }
    let mut source = request_view(store, cut, sequence)?;
    let mut parts = vec![Part::Inline(
        format!("{{\"id\":\"trace:{sequence}\",\"kind\":\"request\",\"request\":{{").into_bytes(),
    )];
    for (index, field) in fields.fields.into_iter().enumerate() {
        let name = field
            .path
            .last()
            .ok_or(RuntimeClientError::ReadCutExpired)?;
        let key = serde_json::to_string(name).expect("finite field name");
        parts.push(Part::Inline(
            format!("{}{key}:", if index == 0 { "" } else { "," }).into_bytes(),
        ));
        if name == "predecessor" {
            parts.push(Part::Inline(
                serde_json::to_vec(&source.value[name]).expect("finite identity"),
            ));
        } else if name == "previous_system_prompt" {
            parts.push(
                source
                    .previous_prompt
                    .take()
                    .unwrap_or_else(|| Part::Inline(b"null".to_vec())),
            );
        } else {
            let (request, length) =
                if source.dynamic && matches!(name.as_str(), "usage" | "failure" | "generation") {
                    let request = RequestFieldSource::Trace(sequence);
                    let field = store
                        .request_field_header_at(request, cut.through, &field.path)
                        .map_err(RuntimeClientError::observation_store_error)?;
                    (request, field.encoded_bytes)
                } else {
                    (RequestFieldSource::Frozen(sequence), field.encoded_bytes)
                };
            parts.push(Part::Native {
                store,
                through: cut.through,
                request,
                path: field.path,
                length,
            });
        }
    }
    parts.push(Part::Inline(
        b"},\"tool\":null,\"messages\":[],\"truncated\":false}".to_vec(),
    ));
    Ok(parts)
}
fn read(
    store: &dyn ConversationStore,
    cut: &ViewSources,
    domain: &str,
    sequence: u64,
    selection: (u64, &[String]),
    range: (u64, u32),
) -> Result<CheckpointValueChunk, RuntimeClientError> {
    let (item_offset, path) = selection;
    let (offset, max_bytes) = range;
    if item_offset != 0 || !path.is_empty() {
        return Err(RuntimeClientError::InvalidRequest {
            message: "Trace detail read names its complete indexed request record".into(),
        });
    }
    let parts = match parts(store, cut, sequence) {
        Err(error @ RuntimeClientError::ContentSourceUnavailable) => {
            let anchor = inspection::projection(store, cut)?
                .inspection_anchor(sequence)
                .map_err(RuntimeClientError::observation_store_error)?;
            if !inspection::is_request(&anchor) {
                return Err(RuntimeClientError::InvalidRequest {
                    message: "finite Trace inspection heads expose original content through their advertised fields and collections".into(),
                });
            }
            return Err(error);
        }
        result => result?,
    };
    let end = parts
        .iter()
        .try_fold(0u64, |total, part| total.checked_add(part.length()))
        .filter(|end| *end <= 9_007_199_254_740_991)
        .ok_or(RuntimeClientError::ReadCutExpired)?;
    if offset > end {
        return Err(RuntimeClientError::InvalidRequest {
            message: "Trace byte offset exceeds its readable end".into(),
        });
    }
    let through = offset.saturating_add(u64::from(max_bytes)).min(end);
    let mut cursor = 0;
    let mut bytes = Vec::with_capacity(max_bytes as usize);
    for part in parts {
        let next = cursor + part.length();
        let start = offset.max(cursor);
        let finish = through.min(next);
        if finish > start {
            let local = start - cursor;
            let count = u32::try_from(finish - start).expect("bounded range");
            match part {
                Part::Inline(value) => bytes.extend_from_slice(
                    &value[usize::try_from(local).expect("finite inline")
                        ..usize::try_from(local).expect("finite inline") + count as usize],
                ),
                Part::Native {
                    store,
                    through,
                    request,
                    path,
                    ..
                } => {
                    let chunk = store
                        .request_value_read_at(request, through, &path, local, count)
                        .map_err(RuntimeClientError::observation_store_error)?;
                    bytes.extend(chunk.bytes);
                }
            }
        }
        cursor = next;
        if cursor >= through {
            break;
        }
    }
    let next = offset + bytes.len() as u64;
    if next <= offset && offset < end {
        return Err(RuntimeClientError::RuntimeFailure {
            message: "indexed Trace read did not advance".into(),
        });
    }
    Ok(CheckpointValueChunk {
        representation:
            crate::runtime_client::checkpoint::CheckpointValueRepresentation::CanonicalJsonV1,
        cut: cut.clone(),
        domain: domain.into(),
        item_offset,
        path: Vec::new(),
        offset,
        bytes_base64: base64::engine::general_purpose::STANDARD.encode(bytes),
        next_offset: (next < end).then_some(next),
        readable_end: end,
    })
}

pub(crate) fn history_cut(
    store: &dyn ConversationStore,
) -> Result<ViewSources, RuntimeClientError> {
    store
        .observation_read_cut()
        .map(ViewSources::history)
        .map_err(RuntimeClientError::observation_store_error)
}

pub(super) fn history_domain(domain: &str) -> bool {
    matches!(domain, "trace.records" | "messages" | "transcript.entries")
        || selection(domain).is_some()
        || compaction_selection(domain).is_some()
        || messages_selection(domain).is_some()
        || workflow_selection(domain).is_some()
        || canonical_selection(domain)
        || context_selection(domain).is_some()
        || super::journal_observation::selection(domain).is_some()
        || super::delivery::selection(domain).is_some()
        || super::occupancy::selection(domain).is_some()
        || super::attempt_identity::selection(domain).is_some()
        || super::response::identity_selection(domain).is_some()
}

pub(crate) fn validate_published<'a>(
    cut: &'a ViewSources,
    published: &ViewSources,
) -> Result<&'a crate::durable::observation::ObservationReadCut, RuntimeClientError> {
    if cut.activation_id == published.activation_id
        && cut.conversation_id == published.conversation_id
        && let (Some(source), Some(upper)) = (&cut.source_cut, &published.source_cut)
        && source.read.conversation_id == cut.conversation_id
        && source.read.journal == cut.through
        && source.read.committed_within(&upper.read)
        && source.inherited_through == upper.inherited_through
    {
        return Ok(source);
    }
    Err(RuntimeClientError::ReadCutExpired)
}

fn validate_history_cut(
    store: &dyn ConversationStore,
    cut: &ViewSources,
) -> Result<(), RuntimeClientError> {
    let source = cut
        .source_cut
        .as_ref()
        .ok_or(RuntimeClientError::ReadCutExpired)?;
    if source.read.conversation_id != cut.conversation_id || source.read.journal != cut.through {
        return Err(RuntimeClientError::ReadCutExpired);
    }
    store
        .validate_history_source(source)
        .map_err(RuntimeClientError::observation_store_error)
}

pub(crate) fn detail_domain(record_id: &str) -> Result<String, RuntimeClientError> {
    let sequence = record_id
        .strip_prefix("trace:")
        .and_then(|id| id.parse::<u64>().ok())
        .filter(|sequence| *sequence > 0)
        .ok_or_else(|| RuntimeClientError::InvalidRequest {
            message: "invalid native Trace record identity".into(),
        })?;
    Ok(format!("trace.records.{sequence}.detail"))
}
pub(crate) fn history_detail(
    store: &dyn ConversationStore,
    cut: &ViewSources,
    record_id: &str,
) -> Result<CheckpointPage, RuntimeClientError> {
    history_page(store, cut, &detail_domain(record_id)?, 0, 32)
}
pub(crate) fn history_page(
    store: &dyn ConversationStore,
    cut: &ViewSources,
    domain: &str,
    offset: u64,
    limit: usize,
) -> Result<CheckpointPage, RuntimeClientError> {
    validate_history_cut(store, cut)?;
    if domain == "trace.records" {
        return super::trace::checkpoint_page(store, cut, offset, limit);
    }
    if matches!(domain, "messages" | "transcript.entries")
        || canonical_selection(domain)
        || super::response::identity_selection(domain).is_some()
        || super::delivery::selection(domain).is_some()
    {
        return super::history_observation::page(store, cut, domain, offset, limit);
    }
    if compaction_selection(domain).is_some() {
        return compaction_page(store, cut, domain, offset, limit);
    }
    if messages_selection(domain).is_some() {
        return messages_page(store, cut, domain, offset, limit);
    }
    if workflow_selection(domain).is_some() {
        return workflow_page(store, cut, domain, offset, limit, None);
    }
    if context_selection(domain).is_some() {
        return context_page(store, cut, domain, offset, limit);
    }
    if super::occupancy::selection(domain).is_some() {
        return super::occupancy::page(store, cut, domain, offset, limit);
    }
    if super::journal_observation::selection(domain).is_some() {
        return super::journal_observation::page(store, cut, domain, offset, limit);
    }
    let (sequence, path) = selection(domain).ok_or_else(|| RuntimeClientError::InvalidRequest {
        message: "invalid native Trace domain".into(),
    })?;
    if limit == 0 || limit > 32 || domain.len() > 256 || path.len() > 32 {
        return Err(RuntimeClientError::InvalidRequest {
            message: "invalid Trace page bounds".into(),
        });
    }
    if path.is_empty() {
        page(store, cut, domain, sequence, offset)
    } else {
        field_page(store, cut, domain, sequence, &path, offset, limit)
    }
}
pub(crate) fn history_value_read(
    store: &dyn ConversationStore,
    cut: &ViewSources,
    domain: &str,
    item_offset: u64,
    path: &[String],
    range: (u64, u32),
) -> Result<CheckpointValueChunk, RuntimeClientError> {
    validate_history_cut(store, cut)?;
    let (offset, max_bytes) = range;
    if domain.len() > 256
        || path.len() > 32
        || path.iter().any(|part| part.len() > 256)
        || max_bytes == 0
        || max_bytes > 65536
        || offset > 9_007_199_254_740_991
        || item_offset > 9_007_199_254_740_991
    {
        return Err(RuntimeClientError::InvalidRequest {
            message: "invalid Trace read bounds".into(),
        });
    }
    if domain == "trace.records" {
        return super::trace::header_read(store, cut, item_offset, path, range);
    }
    if super::history_observation::code_mode_selection(domain).is_some()
        || super::response::identity_selection(domain).is_some()
        || super::delivery::selection(domain).is_some()
        || super::attempt_identity::selection(domain).is_some()
    {
        return super::history_observation::value_read(
            store,
            cut,
            domain,
            item_offset,
            path,
            range,
        );
    }
    if super::occupancy::selection(domain).is_some() {
        return super::occupancy::value_read(
            store,
            cut,
            domain,
            item_offset,
            path,
            offset,
            max_bytes,
        );
    }
    if super::journal_observation::selection(domain).is_some() {
        return super::journal_observation::value_read(
            store,
            cut,
            domain,
            item_offset,
            path,
            offset,
            max_bytes,
        );
    }
    let (sequence, selected) =
        selection(domain).ok_or_else(|| RuntimeClientError::InvalidRequest {
            message: "invalid native Trace domain".into(),
        })?;
    if selected.is_empty() {
        read(store, cut, domain, sequence, (item_offset, path), range)
    } else {
        field_read(
            store,
            cut,
            domain,
            sequence,
            &selected,
            (item_offset, path),
            range,
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::durable::{
        ConversationInboundCapability, InboundDraft, ObservationStore, PendingInboundRef,
        SqliteConversationStore,
    };
    use crate::message::TextBlock;
    use crate::message::types::{InboundKind, UserContentBlock, UserSource};
    use crate::runtime::identity::{ConversationId, MessageId};

    #[test]
    fn trace_comparisons_alone_join_the_previous_request_on_field_reads() {
        let detail = detail_domain("trace:1").unwrap();
        assert!(needs_predecessor("trace.records"));
        assert!(needs_predecessor(&detail));
        for field in ["predecessor", "previous_system_prompt", "previous_tools.0"] {
            assert!(needs_predecessor(&format!("{detail}.request.{field}")));
        }
        for field in [
            "messages",
            "messages.0",
            "effective_system_prompt",
            "tools",
            "usage",
        ] {
            assert!(!needs_predecessor(&format!("{detail}.request.{field}")));
        }
    }

    fn seeded_store_with_request() -> (SqliteConversationStore, ViewSources, String) {
        let conversation_id = ConversationId::new("conv_01900000-0000-7000-8000-000000006680");
        let store = SqliteConversationStore::in_memory(conversation_id).unwrap();
        let accepted = store
            .accept_inbound(InboundDraft {
                message_id: Some(MessageId::new("immutable-cut-user")),
                source: UserSource::Human,
                kind: InboundKind::Message,
                content: vec![UserContentBlock::Text(TextBlock {
                    text: "initial prompt".into(),
                })],
                timestamp: chrono::DateTime::from_timestamp(1_700_000_000, 0).unwrap(),
                correlation: None,
            })
            .unwrap();
        store
            .adopt_pending_batch(
                accepted.sequence,
                Some(crate::runtime::identity::AttemptId::new("attempt-1")),
            )
            .unwrap();
        crate::runtime_client::response::tests::request(&store, "attempt-1", 0, None);
        let trace_page = super::super::trace::TraceProjection::new(&store)
            .unwrap()
            .page(None, 32)
            .unwrap();
        let record_id = trace_page
            .records
            .iter()
            .find(|r| r.kind == crate::observation::trace::TraceKind::Request)
            .expect("seeded request record")
            .id
            .clone();
        let cut = history_cut(&store).unwrap();
        (store, cut, record_id)
    }

    #[test]
    fn non_request_detail_can_only_be_read_through_its_advertised_fields() {
        let (store, cut, _) = seeded_store_with_request();
        let record = super::super::trace::TraceProjection::new(&store)
            .unwrap()
            .page(None, 32)
            .unwrap()
            .records
            .into_iter()
            .find(|record| record.kind != crate::observation::trace::TraceKind::Request)
            .unwrap();
        let domain = detail_domain(&record.id).unwrap();
        assert!(matches!(
            history_value_read(&store, &cut, &domain, 0, &[], (0, 32)),
            Err(RuntimeClientError::InvalidRequest { .. })
        ));
    }

    #[test]
    fn consecutive_detail_chunks_do_not_reload_the_trace_header() {
        use rustx_durable::sqlite::observation_trace::take_header_queries;

        let (store, cut, record_id) = seeded_store_with_request();
        let domain = detail_domain(&record_id).unwrap();
        let read = |range| history_value_read(&store, &cut, &domain, 0, &[], range).unwrap();
        let first = read((0, 32));
        take_header_queries();
        let next = read((first.next_offset.unwrap(), 32));
        assert_eq!(take_header_queries(), 0);
        assert_eq!(first.readable_end, next.readable_end);
        let decode = |chunk: CheckpointValueChunk| {
            base64::engine::general_purpose::STANDARD
                .decode(chunk.bytes_base64)
                .unwrap()
        };
        assert_eq!(
            [decode(first), decode(next)].concat(),
            decode(read((0, 64)))
        );
    }

    #[test]
    fn an_empty_request_input_reads_as_an_empty_array() {
        use crate::durable::CanonicalStore;
        let store = SqliteConversationStore::in_memory(ConversationId::generate()).unwrap();
        store.initialize(&[]).unwrap();
        crate::runtime_client::response::tests::request(&store, "empty", 0, None);
        let projection = super::super::trace::TraceProjection::new(&store).unwrap();
        let page = projection.page(None, 32).unwrap();
        let request = page
            .records
            .iter()
            .find(|r| r.kind == crate::observation::trace::TraceKind::Request)
            .unwrap();
        let sequence = request.id.strip_prefix("trace:").unwrap();
        let domain = format!("trace.records.{sequence}.detail.request.messages");
        let cut = history_cut(&store).unwrap();
        let first = history_value_read(&store, &cut, &domain, 0, &[], (0, 1)).unwrap();
        let last = history_value_read(&store, &cut, &domain, 0, &[], (1, 1)).unwrap();
        assert_eq!(first.readable_end, 2);
        assert_eq!(first.next_offset, Some(1));
        assert_eq!(last.next_offset, None);
        let decode = |chunk: CheckpointValueChunk| {
            base64::engine::general_purpose::STANDARD
                .decode(chunk.bytes_base64)
                .unwrap()
        };
        assert_eq!([decode(first), decode(last)].concat(), b"[]");
        assert!(history_value_read(&store, &cut, &domain, 1, &[], (0, 2)).is_err());
        assert!(history_value_read(&store, &cut, &domain, 0, &["blocks".into()], (0, 2)).is_err());
    }

    #[test]
    fn immutable_history_cut_survives_mutation_advance_preserves_caller_cut_and_rejects_pending() {
        let (store, live_cut, record_id) = seeded_store_with_request();

        let pending = store
            .accept_inbound(InboundDraft {
                message_id: Some(MessageId::new("pending-mutation")),
                source: UserSource::Human,
                kind: InboundKind::Message,
                content: vec![UserContentBlock::Text(TextBlock {
                    text: "queued steering".into(),
                })],
                timestamp: chrono::DateTime::from_timestamp(1_700_000_001, 0).unwrap(),
                correlation: None,
            })
            .unwrap();
        store
            .remove_pending(&PendingInboundRef {
                sequence: pending.sequence,
                revision: 0,
            })
            .unwrap();
        let current = store.observation_read_cut().unwrap();
        assert!(
            current.read.mutation_revision
                > live_cut.source_cut.as_ref().unwrap().read.mutation_revision
        );

        let detail = history_detail(&store, &live_cut, &record_id).unwrap();
        assert_eq!(detail.read_cut, live_cut);
        assert_eq!(detail.total, 1);

        let chunk =
            history_value_read(&store, &live_cut, &detail.domain, 0, &[], (0, 4096)).unwrap();
        assert_eq!(chunk.cut, live_cut);
        assert!(chunk.readable_end > 0);

        assert!(matches!(
            history_page(&store, &live_cut, "inbound.pending", 0, 32),
            Err(RuntimeClientError::InvalidRequest { .. })
        ));

        let mut future_mutation = live_cut.clone();
        future_mutation
            .source_cut
            .as_mut()
            .unwrap()
            .read
            .mutation_revision = current.read.mutation_revision + 1;
        assert_eq!(
            history_detail(&store, &future_mutation, &record_id).unwrap_err(),
            RuntimeClientError::ReadCutExpired
        );

        let mut tampered_inherited = live_cut.clone();
        tampered_inherited
            .source_cut
            .as_mut()
            .unwrap()
            .inherited_through = crate::durable::TranscriptCursor::new(1);
        assert_eq!(
            history_detail(&store, &tampered_inherited, &record_id).unwrap_err(),
            RuntimeClientError::ReadCutExpired
        );

        let mut foreign = live_cut;
        foreign.conversation_id = ConversationId::new("conv_01900000-0000-7000-8000-000000006681");
        assert_eq!(
            history_detail(&store, &foreign, &record_id).unwrap_err(),
            RuntimeClientError::ReadCutExpired
        );
    }
}
