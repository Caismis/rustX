use super::RuntimeClientError;
use crate::durable::ConversationStore;
use crate::observation::cut::{CheckpointPageItem, ViewSources};
use crate::runtime_client::checkpoint::{CheckpointPage, CheckpointValueChunk};

pub(crate) struct PublishedHistory {
    pub cut: crate::durable::observation::ObservationReadCut,
    pub statuses: super::projection::shared_snapshot::CowDomain<
        Vec<crate::observation::status::AgentStatusView>,
    >,
    pub needs_controls: bool,
}

pub(crate) fn window(
    store: &dyn ConversationStore,
    at: &crate::durable::reading::ConversationWindowAt,
    limit: usize,
) -> Result<super::snapshot::ConversationWindow, crate::durable::ConversationStoreError> {
    let read = store.read_window_headers(
        at,
        limit.min(crate::observation::bounded::CHECKPOINT_PAGE_ITEMS),
    )?;
    let mut page = crate::observation::transcript::transcript_header_view(read.page);
    super::response::decorate_window(store, &mut page, read.cut.read.journal)?;
    Ok(super::snapshot::ConversationWindow {
        cut: read.cut.read,
        statuses: Vec::new(),
        page,
        newer_cursor: read.newer_cursor.map(Into::into),
        target: read.target,
        target_cursor: read.target_cursor.map(Into::into),
    })
}

fn locator(
    value: &str,
) -> Result<crate::observation::content::CanonicalContentLocator, RuntimeClientError> {
    if let Some(position) = value.strip_prefix("ledger:") {
        let position = value_as_position(position)?;
        return Ok(
            crate::observation::content::CanonicalContentLocator::ByLedgerPosition { position },
        );
    }
    let value =
        value
            .strip_prefix("message:")
            .ok_or_else(|| RuntimeClientError::InvalidRequest {
                message: "invalid canonical locator namespace".into(),
            })?;
    if value.len() > 256 {
        return Err(RuntimeClientError::InvalidRequest {
            message: "historical locator is too long".into(),
        });
    }
    Ok(
        crate::observation::content::CanonicalContentLocator::ByMessageId {
            message_id: crate::runtime::identity::MessageId::new(value),
        },
    )
}
fn value_as_position(value: &str) -> Result<u64, RuntimeClientError> {
    value
        .parse::<u64>()
        .ok()
        .filter(|value| *value > 0 && *value <= 9_007_199_254_740_991)
        .ok_or(RuntimeClientError::ReadCutExpired)
}

pub(crate) fn page(
    store: &dyn ConversationStore,
    cut: &ViewSources,
    domain: &str,
    offset: u64,
    limit: usize,
) -> Result<CheckpointPage, RuntimeClientError> {
    if limit == 0 || limit > 32 || offset > 9_007_199_254_740_991 {
        return Err(RuntimeClientError::InvalidRequest {
            message: "invalid historical page bounds".into(),
        });
    }
    let native = native_cut(cut)?;
    if crate::runtime_client::delivery::selection(domain).is_some() {
        return crate::runtime_client::delivery::page(store, cut, domain, offset, limit);
    }
    if let Some(cursor) = super::response::identity_selection(domain) {
        return super::response::identity_page(store, cut, domain, cursor, offset, limit);
    }
    if let Some((identity, block)) = code_mode_selection(domain) {
        let window = child_window(offset, limit)?;
        let child_offset = window.start;
        let view = store
            .code_mode_children(native, &locator(identity)?, block, window)
            .map_err(source_error)?;
        let mut items = Vec::with_capacity(limit);
        if offset == 0 {
            items.push(code_mode_item(0, "code-mode".into(), &view.control_failure));
        }
        for (index, child) in view.children.iter().enumerate() {
            items.push(code_mode_item(
                (child_offset + index + 1) as u64,
                child.sequence.to_string(),
                child,
            ));
        }
        let total = view.total as u64 + 1;
        let next = offset + items.len() as u64;
        return Ok(CheckpointPage {
            read_cut: cut.clone(),

            domain: domain.into(),
            total,
            items,
            next_offset: (next < total).then_some(next),
            collections: Vec::new(),
        });
    }
    let (total, items, next_offset, collections) = if domain == "messages" {
        message_page(store, native, offset, limit)?
    } else if domain == "projections" {
        projection_page(store, native, offset, limit)?
    } else if domain == "transcript.entries" {
        transcript_page(store, native, cut.through, offset, limit)?
    } else if let Some(identity) = domain
        .strip_prefix("messages.")
        .and_then(|value| value.strip_suffix(".blocks"))
    {
        block_page(store, native, &locator(identity)?, offset, limit)?
    } else if let Some(identity) = domain
        .strip_prefix("messages.")
        .and_then(|value| value.strip_suffix(".tools"))
    {
        return super::tool_observation::page(
            store,
            cut,
            domain,
            &locator(identity)?,
            offset,
            limit,
        );
    } else {
        return Err(RuntimeClientError::InvalidRequest {
            message: "unknown historical display domain".into(),
        });
    };
    Ok(CheckpointPage {
        read_cut: cut.clone(),

        domain: domain.into(),
        total,
        items,
        next_offset,
        collections,
    })
}

pub(crate) fn code_mode_selection(
    domain: &str,
) -> Option<(&str, rustx_types::message::types::ContentBlockIndex)> {
    let (identity, block) = domain
        .strip_prefix("messages.")?
        .rsplit_once(".code-mode:")?;
    let block = rustx_types::message::types::ContentBlockIndex::new(block.parse().ok()?);
    Some((identity, block))
}

fn native_cut(
    cut: &ViewSources,
) -> Result<&crate::durable::observation::ObservationReadCut, RuntimeClientError> {
    cut.source_cut
        .as_ref()
        .filter(|native| {
            cut.conversation_id == native.read.conversation_id && cut.through == native.read.journal
        })
        .ok_or(RuntimeClientError::ReadCutExpired)
}

fn child_window(offset: u64, limit: usize) -> Result<std::ops::Range<usize>, RuntimeClientError> {
    let start = usize::try_from(offset.saturating_sub(1))
        .map_err(|_| RuntimeClientError::ReadCutExpired)?;
    let end = start
        .checked_add(limit - usize::from(offset == 0))
        .ok_or(RuntimeClientError::ReadCutExpired)?;
    Ok(start..end)
}

fn code_mode_item(
    offset: u64,
    identity: String,
    value: &(impl serde::Serialize + schemars::JsonSchema),
) -> CheckpointPageItem {
    let value = crate::observation::bounded::structural_value(value);
    CheckpointPageItem {
        offset,
        identity,
        deferred: value.is_none(),
        value,
        content: Vec::new(),
        body_complete: None,
        key: None,
    }
}

type PageComponents = (
    u64,
    Vec<CheckpointPageItem>,
    Option<u64>,
    Vec<crate::observation::cut::CollectionFrontier>,
);
fn projection_page(
    store: &dyn ConversationStore,
    native: &crate::durable::observation::ObservationReadCut,
    offset: u64,
    limit: usize,
) -> Result<PageComponents, RuntimeClientError> {
    use crate::context::checkpoint::ProjectionActivationId;
    use crate::observation::trace::bounds::TRACE_PAGE_BYTES;

    let through = native.read.journal;
    let Some(head) = store
        .observation_projection_head(through)
        .map_err(source_error)?
    else {
        return Ok((0, Vec::new(), None, Vec::new()));
    };
    if head.activation_ledger.0 > native.ledger_through {
        return Err(RuntimeClientError::ReadCutExpired);
    }
    let total = head.activation_id.0;
    let last = total.saturating_sub(offset);
    if last == 0 {
        return Ok((total, Vec::new(), None, Vec::new()));
    }
    let count = usize::try_from(last).unwrap_or(limit).min(limit);
    let timeline = store
        .projection_timeline_at_journal_cut(
            through,
            ProjectionActivationId(last - count as u64),
            count,
        )
        .map_err(source_error)?;
    if timeline.records.len() != count {
        return Err(RuntimeClientError::ReadCutExpired);
    }
    let mut items = Vec::with_capacity(limit);
    let mut remaining = TRACE_PAGE_BYTES;
    for record in timeline.records.into_iter().rev() {
        let id = record.activation.activation;
        let detail = if id == head.activation_id
            && !head.summary_preview.as_ref().is_some_and(|v| v.truncated)
        {
            head.clone()
        } else {
            store
                .observation_projection_activation(id)
                .map_err(source_error)?
        };
        let Some((bytes, value)) = crate::observation::bounded::bounded_item(
            &crate::observation::structural_json::encoded(&detail),
            remaining,
        ) else {
            if items.is_empty() {
                return Err(RuntimeClientError::ObservationCapacityExceeded);
            }
            break;
        };
        remaining -= bytes.len();
        items.push(CheckpointPageItem {
            offset: total - id.0,
            identity: id.0.to_string(),
            value: Some(value),
            content: Vec::new(),
            deferred: false,
            body_complete: None,
            key: None,
        });
    }
    let next = offset + items.len() as u64;
    Ok((total, items, (next < total).then_some(next), Vec::new()))
}

fn message_page(
    store: &dyn ConversationStore,
    native: &crate::durable::observation::ObservationReadCut,
    offset: u64,
    limit: usize,
) -> Result<PageComponents, RuntimeClientError> {
    let mut collections = Vec::new();

    let page = store
        .message_header_page(native, Some(offset), limit)
        .map_err(source_error)?;
    collections.extend(
        page.headers
            .iter()
            .flat_map(|header| header.collections.clone()),
    );
    let items = page
        .headers
        .into_iter()
        .enumerate()
        .map(|(index, header)| CheckpointPageItem {
            offset: offset + index as u64,
            identity: header
                .locator
                .as_ref()
                .map_or_else(|| "deferred".into(), |locator| locator.key().into_owned()),
            value: header
                .display
                .as_ref()
                .and_then(crate::observation::bounded::structural_value)
                .or_else(|| {
                    crate::observation::transcript::RuntimeClientMessageDescriptor::from_header(
                        &header,
                    )
                    .as_ref()
                    .and_then(crate::observation::bounded::structural_value)
                }),
            content: header
                .content
                .into_iter()
                .map(|mut binding| {
                    if binding.path.first().is_some_and(|field| field == "display") {
                        binding.path.remove(0);
                    }
                    binding
                })
                .collect(),
            deferred: header.deferred,
            body_complete: None,
            key: None,
        })
        .collect();
    Ok((page.total, items, page.next_offset, collections))
}
fn transcript_page(
    store: &dyn ConversationStore,
    native: &crate::durable::observation::ObservationReadCut,
    through: u64,
    offset: u64,
    limit: usize,
) -> Result<PageComponents, RuntimeClientError> {
    let mut collections = Vec::new();

    let page = store
        .transcript_header_page(
            native,
            (offset > 0).then(|| crate::durable::TranscriptCursor::new(offset)),
            limit,
        )
        .map_err(source_error)?;
    let mut decorated = crate::observation::transcript::transcript_header_view(page.clone());
    super::response::decorate_through(store, &mut decorated, through)
        .map_err(RuntimeClientError::observation_store_error)?;
    collections.extend(decorated.collections);
    let mut entries: std::collections::BTreeMap<_, _> = decorated
        .entries
        .into_iter()
        .map(|entry| {
            (
                entry.cursor.get(),
                crate::observation::bounded::structural_value(&entry),
            )
        })
        .collect();
    entries.extend(
        decorated
            .deferred_entries
            .into_iter()
            .map(|entry| (entry.offset, entry.value)),
    );
    let items = page
        .headers
        .into_iter()
        .map(|header| CheckpointPageItem {
            offset: header.cursor.get(),
            identity: header.reference_id,
            value: entries.remove(&header.cursor.get()).flatten(),
            content: header
                .content
                .into_iter()
                .map(|mut binding| {
                    if binding.path.first().is_some_and(|field| field == "display") {
                        binding.path.remove(0);
                    }
                    binding
                })
                .collect(),
            deferred: header.deferred,
            body_complete: None,
            key: None,
        })
        .collect();
    Ok((
        page.total,
        items,
        page.next_cursor.map(crate::durable::TranscriptCursor::get),
        collections,
    ))
}
fn block_page(
    store: &dyn ConversationStore,
    native: &crate::durable::observation::ObservationReadCut,
    identity: &crate::observation::content::CanonicalContentLocator,
    offset: u64,
    limit: usize,
) -> Result<PageComponents, RuntimeClientError> {
    let page = store
        .message_block_header_page_by_locator(native, identity, offset, limit)
        .map_err(source_error)?;
    let items = page
        .headers
        .into_iter()
        .map(|header| CheckpointPageItem {
            offset: u64::from(header.block_index.get()),
            identity: header.kind,
            value: header.value,
            content: header.content,
            deferred: header.deferred,
            body_complete: None,
            key: None,
        })
        .collect();
    Ok((page.total, items, page.next_offset, Vec::new()))
}
pub(crate) fn value_read(
    store: &dyn ConversationStore,
    cut: &ViewSources,
    domain: &str,
    item_offset: u64,
    path: &[String],
    range: (u64, u32),
) -> Result<CheckpointValueChunk, RuntimeClientError> {
    if let Some((identity, block)) = code_mode_selection(domain) {
        let view = store
            .code_mode_children(
                native_cut(cut)?,
                &locator(identity)?,
                block,
                child_window(item_offset, 1)?,
            )
            .map_err(source_error)?;
        let source = if item_offset == 0 {
            rustx_durable::read_layout::SeekableObservationSource::new(&view.control_failure)
        } else {
            let child = view
                .children
                .first()
                .ok_or(RuntimeClientError::ReadCutExpired)?;
            rustx_durable::read_layout::SeekableObservationSource::new(child)
        }
        .map_err(super::domain::source_error)?;
        let chunk = source
            .read(path, range.0, range.1)
            .map_err(super::domain::source_error)?;
        return Ok(super::domain::chunk_result(
            chunk,
            cut,
            domain,
            item_offset,
            path,
            range.0,
        ));
    }
    if crate::runtime_client::delivery::selection(domain).is_some() {
        return crate::runtime_client::delivery::value_read(
            store,
            cut,
            domain,
            item_offset,
            path,
            range.0,
            range.1,
        );
    }
    if super::attempt_identity::selection(domain).is_some() {
        return super::attempt_identity::value_read(
            store,
            cut,
            domain,
            item_offset,
            path,
            range.0,
            range.1,
        );
    }
    if let Some(cursor) = super::response::identity_selection(domain) {
        if !path.is_empty() {
            return Err(RuntimeClientError::InvalidRequest {
                message: "identity source read requires empty field path".into(),
            });
        }
        return super::response::identity_read(store, cut, domain, cursor, item_offset, range);
    }
    if domain.starts_with("trace.records.") {
        return super::trace_observation::history_value_read(
            store,
            cut,
            domain,
            item_offset,
            path,
            range,
        );
    }
    if super::state_observation::owner(domain).is_some() {
        return super::state_observation::StateSource::resolve(store, cut, domain)?
            .ok_or(RuntimeClientError::ReadCutExpired)?
            .read(item_offset, path, range);
    }
    Err(RuntimeClientError::ObservationUnavailable {
        message:
            "historical message bodies are read through the descriptor's authoritative ContentRefs"
                .into(),
    })
}

#[test]
fn child_page_offsets_reserve_the_parent_only_once_and_have_no_256_child_ceiling() {
    assert_eq!(child_window(0, 1).unwrap(), 0..0);
    assert_eq!(child_window(0, 32).unwrap(), 0..31);
    assert_eq!(child_window(32, 32).unwrap(), 31..63);
    assert_eq!(child_window(257, 1).unwrap(), 256..257);
    assert_eq!(child_window(513, 32).unwrap(), 512..544);
}

fn source_error(error: crate::durable::ConversationStoreError) -> super::RuntimeClientError {
    super::RuntimeClientError::observation_store_error(error)
}
