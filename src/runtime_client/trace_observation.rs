//! Bounded immutable request inspection over native commit-owned field indexes.
use crate::durable::ConversationStore;
use crate::observation::cut::{CheckpointPageItem, CheckpointReadCut};
use crate::runtime_client::checkpoint::{CheckpointPage, CheckpointValueChunk};
use crate::runtime_client::types::{RuntimeClientCursor, RuntimeClientError};
use base64::Engine as _;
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
pub(crate) fn context_page(
    store: &dyn ConversationStore,
    cut: &CheckpointReadCut,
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
        cursor: RuntimeClientCursor::new(cut.revision),
        read_cut: cut.clone(),
        domain: domain.into(),
        total: page.total,
        items,
        next_offset: page.next_offset,
    })
}
pub(crate) fn selection(domain: &str) -> Option<(u64, Vec<String>)> {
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
/// Resolve the preceding request without changing either store's read authority.
fn preceding_source(
    store: &dyn ConversationStore,
    sequence: u64,
    through: u64,
) -> Result<Option<(&dyn ConversationStore, u64, u64)>, RuntimeClientError> {
    let local = store
        .observation_request_predecessor_at(sequence, through)
        .map_err(RuntimeClientError::observation_store_error)?;
    Ok(match local {
        Some(previous) => previous
            .summary
            .map(|_| (store, previous.start_sequence, through)),
        None => store.lineage_request().and_then(|source| {
            source.header.summary.as_ref()?;
            Some((
                source.store.as_ref(),
                source.header.start_sequence,
                source.through,
            ))
        }),
    })
}

fn request_field_source<'a>(
    store: &'a dyn ConversationStore,
    cut: &CheckpointReadCut,
    sequence: u64,
    path: &[String],
) -> Result<(&'a dyn ConversationStore, u64, u64, Vec<String>), RuntimeClientError> {
    let alias = match path.first().map(String::as_str) {
        Some("previous_system_prompt") => "effective_system_prompt",
        Some("previous_tools") => "tools",
        _ => return Ok((store, sequence, cut.through, path.to_vec())),
    };
    let (source, previous, through) = preceding_source(store, sequence, cut.through)?
        .ok_or(RuntimeClientError::ReadCutExpired)?;
    let mut path = path.to_vec();
    path[0] = alias.into();
    Ok((source, previous, through, path))
}

struct RequestView<'a> {
    request: u64,
    previous: Option<(&'a dyn ConversationStore, u64, u64)>,
    value: serde_json::Value,
    dynamic: bool,
    deferred: bool,
    content: Vec<crate::observation::cut::ContentBinding>,
    collections: Vec<crate::observation::cut::CollectionFrontier>,
}
fn request_view<'a>(
    store: &'a dyn ConversationStore,
    cut: &CheckpointReadCut,
    sequence: u64,
) -> Result<RequestView<'a>, RuntimeClientError> {
    let request = sequence;
    let header = store
        .request_summary_header_at(request, cut.through)
        .map_err(RuntimeClientError::observation_store_error)?;
    let mut value = header.value;
    let mut deferred = header.deferred;
    let predecessor = store
        .observation_request_predecessor_at(sequence, cut.through)
        .map_err(RuntimeClientError::observation_store_error)?;
    let previous = preceding_source(store, sequence, cut.through)?;
    let predecessor = predecessor.or_else(|| {
        store.lineage_request().map(|source| {
            let mut header = source.header.clone();
            header.source = None;
            header
        })
    });
    if let Some(previous_header) = predecessor {
        value["predecessor"] = serde_json::json!({"availability":if previous_header.summary.is_some(){"available"}else{"unavailable"},"request_id":previous_header.request_id,"request_id_source":previous_header.source});
        value["previous_system_prompt"] = if let Some((source, previous, through)) = previous {
            let field = source
                .request_field_header_at(previous, through, &["effective_system_prompt".into()])
                .map_err(RuntimeClientError::observation_store_error)?;
            deferred |= field.deferred;
            field.value
        } else {
            serde_json::Value::Null
        };
    }
    let outcome = store
        .request_outcome_header_at(request, cut.through)
        .map_err(RuntimeClientError::observation_store_error)?;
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
        deferred |= outcome.failure_deferred;
    }
    Ok(RequestView {
        request,
        previous,
        value,
        dynamic: outcome.is_some(),
        deferred,
        content: header.content,
        collections: header.collections,
    })
}
pub(crate) fn page(
    store: &dyn ConversationStore,
    cut: &CheckpointReadCut,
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
        collections: source
            .collections
            .into_iter()
            .map(|mut frontier| {
                frontier.domain = format!("{domain}.request.{}", frontier.domain);
                frontier
            })
            .collect(),
        cursor: RuntimeClientCursor::new(cut.revision),
        read_cut: cut.clone(),
        domain: domain.into(),
        total: 1,
        items: if offset == 0 {
            vec![CheckpointPageItem {
                body_complete: None,
                key: None,
                offset: 0,
                identity: format!("trace:{}", source.request),
                value: Some(value),
                content: source
                    .content
                    .into_iter()
                    .map(|mut binding| {
                        binding.path.insert(0, "request".into());
                        binding
                    })
                    .collect(),
                deferred: source.deferred,
            }]
        } else {
            Vec::new()
        },
        next_offset: None,
    })
}
pub(crate) fn field_page(
    store: &dyn ConversationStore,
    cut: &CheckpointReadCut,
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
        .request_field_page_at(request, through, &path, offset, limit)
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
        cursor: RuntimeClientCursor::new(cut.revision),
        read_cut: cut.clone(),
        domain: domain.into(),
        total: source.total,
        items,
        next_offset: source.next_offset,
    })
}
pub(crate) fn field_read(
    store: &dyn ConversationStore,
    cut: &CheckpointReadCut,
    domain: &str,
    sequence: u64,
    parent: &[String],
    selection: (u64, &[String]),
    range: (u64, u32),
) -> Result<CheckpointValueChunk, RuntimeClientError> {
    let (item_offset, path) = selection;
    let (offset, max_bytes) = range;
    let (store, request, through, parent) = request_field_source(store, cut, sequence, parent)?;
    let header = store
        .request_field_header_at(request, through, &parent)
        .map_err(RuntimeClientError::observation_store_error)?;
    let mut selected = if header.children_total == 0 {
        if item_offset != 0 || !path.is_empty() {
            return Err(RuntimeClientError::InvalidRequest {
                message: "scalar request selection must use item zero and empty path".into(),
            });
        }
        parent
    } else {
        store
            .request_field_page_at(request, through, &parent, item_offset, 1)
            .map_err(RuntimeClientError::observation_store_error)?
            .fields
            .into_iter()
            .next()
            .ok_or(RuntimeClientError::InvalidRange)?
            .path
    };
    selected.extend_from_slice(path);
    let chunk = store
        .request_value_read_at(request, through, &selected, offset, max_bytes)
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
        request: u64,
        path: Vec<String>,
        length: u64,
        dynamic: bool,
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
    cut: &CheckpointReadCut,
    sequence: u64,
    source: &RequestView<'a>,
) -> Result<Vec<Part<'a>>, RuntimeClientError> {
    let fields = store
        .request_field_page_at(source.request, cut.through, &[], 0, 32)
        .map_err(RuntimeClientError::observation_store_error)?;
    if fields.next_offset.is_some() {
        return Err(RuntimeClientError::RuntimeFailure {
            message: "request DTO field count exceeds its closed contract".into(),
        });
    }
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
            if let Some((previous_store, previous, through)) = source.previous {
                match previous_store.request_field_header_at(
                    previous,
                    through,
                    &["effective_system_prompt".into()],
                ) {
                    Ok(header) => parts.push(Part::Native {
                        store: previous_store,
                        through,
                        request: previous,
                        path: vec!["effective_system_prompt".into()],
                        length: header.encoded_bytes,
                        dynamic: false,
                    }),
                    Err(error) => return Err(RuntimeClientError::observation_store_error(error)),
                }
            } else {
                parts.push(Part::Inline(b"null".to_vec()));
            }
        } else {
            let dynamic =
                source.dynamic && matches!(name.as_str(), "usage" | "failure" | "generation");
            let length = if dynamic {
                store
                    .request_outcome_read_at(source.request, cut.through, &field.path, 0, 1)
                    .map_err(RuntimeClientError::observation_store_error)?
                    .readable_end
            } else {
                field.encoded_bytes
            };
            parts.push(Part::Native {
                store,
                through: cut.through,
                request: source.request,
                path: field.path,
                length,
                dynamic,
            });
        }
    }
    parts.push(Part::Inline(
        b"},\"tool\":null,\"messages\":[],\"truncated\":false}".to_vec(),
    ));
    Ok(parts)
}
pub(crate) fn read(
    store: &dyn ConversationStore,
    cut: &CheckpointReadCut,
    domain: &str,
    sequence: u64,
    selection: (u64, &[String]),
    range: (u64, u32),
) -> Result<CheckpointValueChunk, RuntimeClientError> {
    let anchor = inspection::projection(store, cut)?
        .inspection_anchor(sequence)
        .map_err(RuntimeClientError::observation_store_error)?;
    if !inspection::is_request(&anchor) {
        return Err(RuntimeClientError::InvalidRequest { message: "finite Trace inspection heads expose original content through their advertised fields and collections".into() });
    }
    let (item_offset, path) = selection;
    let (offset, max_bytes) = range;
    if item_offset != 0 || !path.is_empty() {
        return Err(RuntimeClientError::InvalidRequest {
            message: "Trace detail read names its complete indexed request record".into(),
        });
    }
    let source = request_view(store, cut, sequence)?;
    let parts = parts(store, cut, sequence, &source)?;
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
                    dynamic,
                    ..
                } => {
                    let chunk = if dynamic {
                        store.request_outcome_read_at(request, through, &path, local, count)
                    } else {
                        store.request_value_read_at(request, through, &path, local, count)
                    }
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

/// A retained-history cut is created by the existing durable source owner.
pub(crate) fn history_cut(
    store: &dyn ConversationStore,
) -> Result<CheckpointReadCut, RuntimeClientError> {
    history_store_cut(store).map_err(RuntimeClientError::observation_store_error)
}
pub(crate) fn history_store_cut(
    store: &dyn ConversationStore,
) -> Result<CheckpointReadCut, crate::durable::ConversationStoreError> {
    let source = store.observation_read_cut()?;
    Ok(CheckpointReadCut {
        canonical_foreground: None,
        collection_cuts: crate::observation::metadata::MetadataFragment::default(),
        conversation_id: store.conversation_id().clone(),
        activation_id: None,
        revision: 0,
        through: source.read.journal,
        source_cut: Some(source),
        domain_revisions: crate::observation::metadata::MetadataFragment::default(),
    })
}
const IMMUTABLE_HISTORY_RETRY_ATTEMPTS: usize = 4;

fn resolve_immutable_history_cut(
    store: &dyn ConversationStore,
    cut: &CheckpointReadCut,
) -> Result<(CheckpointReadCut, u64), RuntimeClientError> {
    let source = cut
        .source_cut
        .as_ref()
        .ok_or(RuntimeClientError::ReadCutExpired)?;
    if cut.conversation_id != *store.conversation_id()
        || source.read.conversation_id != cut.conversation_id
        || source.read.journal != cut.through
        || source.read.ledger_through != source.ledger_through
        || source.read.surface_revision != source.surface_revision
        || source.read.transcript_total != source.transcript_total
    {
        return Err(RuntimeClientError::ReadCutExpired);
    }
    let current = store
        .observation_read_cut()
        .map_err(RuntimeClientError::observation_store_error)?;
    if !source.read.reconstructible_immutable_from(&current.read)
        || source.inherited_through != current.inherited_through
    {
        return Err(RuntimeClientError::ReadCutExpired);
    }
    let mut effective = cut.clone();
    if let Some(effective_source) = effective.source_cut.as_mut() {
        effective_source.read.mutation_revision = current.read.mutation_revision;
        effective_source.read.pending_through = 0;
        effective_source.read.pending_total = 0;
    }
    Ok((effective, current.read.mutation_revision))
}

pub(crate) fn with_immutable_history_cut<T>(
    store: &dyn ConversationStore,
    cut: &CheckpointReadCut,
    read: impl Fn(&CheckpointReadCut) -> Result<T, RuntimeClientError>,
) -> Result<T, RuntimeClientError> {
    let (mut effective, mut seen_mutation) = resolve_immutable_history_cut(store, cut)?;
    for attempt in 0..IMMUTABLE_HISTORY_RETRY_ATTEMPTS {
        match read(&effective) {
            Err(RuntimeClientError::ReadCutExpired)
                if attempt + 1 < IMMUTABLE_HISTORY_RETRY_ATTEMPTS =>
            {
                let (next_effective, next_mutation) = resolve_immutable_history_cut(store, cut)?;
                if next_mutation <= seen_mutation {
                    return Err(RuntimeClientError::ReadCutExpired);
                }
                effective = next_effective;
                seen_mutation = next_mutation;
            }
            result => return result,
        }
    }
    Err(RuntimeClientError::ReadCutExpired)
}

pub(crate) fn validate_history_cut(
    store: &dyn ConversationStore,
    cut: &CheckpointReadCut,
) -> Result<(), RuntimeClientError> {
    resolve_immutable_history_cut(store, cut).map(|_| ())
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
    cut: &CheckpointReadCut,
    record_id: &str,
) -> Result<CheckpointPage, RuntimeClientError> {
    history_page(store, cut, &detail_domain(record_id)?, 0, 32)
}
pub(crate) fn history_page(
    store: &dyn ConversationStore,
    cut: &CheckpointReadCut,
    domain: &str,
    offset: u64,
    limit: usize,
) -> Result<CheckpointPage, RuntimeClientError> {
    let mut page = with_immutable_history_cut(store, cut, |effective| {
        if domain == "trace.records" {
            return super::trace::checkpoint_page(store, effective, offset, limit);
        }
        if canonical_selection(domain) {
            return super::history_observation::page(store, effective, domain, offset, limit);
        }
        if compaction_selection(domain).is_some() {
            return compaction_page(store, effective, domain, offset, limit);
        }
        if messages_selection(domain).is_some() {
            return messages_page(store, effective, domain, offset, limit);
        }
        if workflow_selection(domain).is_some() {
            return workflow_page(store, effective, domain, offset, limit, None);
        }
        if context_selection(domain).is_some() {
            return context_page(store, effective, domain, offset, limit);
        }
        if crate::runtime_client::delivery::selection(domain).is_some() {
            return crate::runtime_client::delivery::page(store, effective, domain, offset, limit);
        }
        if super::occupancy::selection(domain).is_some() {
            return super::occupancy::page(store, effective, domain, offset, limit);
        }
        if super::journal_observation::selection(domain).is_some() {
            return super::journal_observation::page(store, effective, domain, offset, limit);
        }
        let (sequence, path) =
            selection(domain).ok_or_else(|| RuntimeClientError::InvalidRequest {
                message: "invalid native Trace domain".into(),
            })?;
        if limit == 0 || limit > 32 || domain.len() > 256 || path.len() > 32 {
            return Err(RuntimeClientError::InvalidRequest {
                message: "invalid Trace page bounds".into(),
            });
        }
        if path.is_empty() {
            page(store, effective, domain, sequence, offset)
        } else {
            field_page(store, effective, domain, sequence, &path, offset, limit)
        }
    })?;
    page.read_cut = cut.clone();
    Ok(page)
}
pub(crate) fn history_value_read(
    store: &dyn ConversationStore,
    cut: &CheckpointReadCut,
    domain: &str,
    item_offset: u64,
    path: &[String],
    range: (u64, u32),
) -> Result<CheckpointValueChunk, RuntimeClientError> {
    let mut chunk = with_immutable_history_cut(store, cut, |effective| {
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
            return super::trace::header_read(store, effective, item_offset, path, range);
        }
        if super::history_observation::code_mode_selection(domain).is_some() {
            return super::history_observation::value_read(
                store,
                effective,
                domain,
                item_offset,
                path,
                range,
            );
        }
        if crate::runtime_client::delivery::selection(domain).is_some() {
            return crate::runtime_client::delivery::value_read(
                store,
                effective,
                domain,
                item_offset,
                path,
                offset,
                max_bytes,
            );
        }
        if super::attempt_identity::selection(domain).is_some() {
            return super::attempt_identity::value_read(
                store,
                effective,
                domain,
                item_offset,
                path,
                offset,
                max_bytes,
            );
        }
        if super::occupancy::selection(domain).is_some() {
            return super::occupancy::value_read(
                store,
                effective,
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
                effective,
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
            read(
                store,
                effective,
                domain,
                sequence,
                (item_offset, path),
                (offset, max_bytes),
            )
        } else {
            field_read(
                store,
                effective,
                domain,
                sequence,
                &selected,
                (item_offset, path),
                (offset, max_bytes),
            )
        }
    })?;
    chunk.cut = cut.clone();
    Ok(chunk)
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
    use std::sync::atomic::{AtomicUsize, Ordering};

    fn seeded_store_with_request() -> (SqliteConversationStore, CheckpointReadCut, String) {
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
    fn immutable_history_cut_survives_mutation_advance_preserves_caller_cut_and_rejects_pending() {
        let (store, mut live_cut, record_id) = seeded_store_with_request();
        live_cut.revision = 17;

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

    #[test]
    fn with_immutable_history_cut_retries_only_when_mutation_revision_advances() {
        let (store, cut, _) = seeded_store_with_request();

        let attempts = AtomicUsize::new(0);
        let result = with_immutable_history_cut(&store, &cut, |effective| {
            let source = effective.source_cut.as_ref().unwrap();
            assert_eq!(source.read.pending_through, 0);
            assert_eq!(source.read.pending_total, 0);
            let n = attempts.fetch_add(1, Ordering::SeqCst);
            if n == 0 {
                let pending = store
                    .accept_inbound(InboundDraft {
                        message_id: Some(MessageId::new("concurrent-mutation")),
                        source: UserSource::Human,
                        kind: InboundKind::Message,
                        content: vec![UserContentBlock::Text(TextBlock {
                            text: "concurrent".into(),
                        })],
                        timestamp: chrono::DateTime::from_timestamp(1_700_000_002, 0).unwrap(),
                        correlation: None,
                    })
                    .unwrap();
                store
                    .remove_pending(&PendingInboundRef {
                        sequence: pending.sequence,
                        revision: 0,
                    })
                    .unwrap();
                return Err(RuntimeClientError::ReadCutExpired);
            }
            Ok(source.read.mutation_revision)
        })
        .unwrap();
        assert_eq!(attempts.load(Ordering::SeqCst), 2);
        assert_eq!(
            result,
            store.observation_read_cut().unwrap().read.mutation_revision
        );

        let stagnant_attempts = AtomicUsize::new(0);
        let err = with_immutable_history_cut(&store, &cut, |_| {
            stagnant_attempts.fetch_add(1, Ordering::SeqCst);
            Err::<(), _>(RuntimeClientError::ReadCutExpired)
        })
        .unwrap_err();
        assert_eq!(err, RuntimeClientError::ReadCutExpired);
        assert_eq!(
            stagnant_attempts.load(Ordering::SeqCst),
            1,
            "without a mutation_revision advance, ReadCutExpired must not retry"
        );
    }
}
