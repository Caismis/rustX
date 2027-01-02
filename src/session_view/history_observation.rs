use super::ViewError;

use crate::observation::cut::{CheckpointPageItem, ViewSources};
use crate::session_view::checkpoint::{CheckpointPage, CheckpointValueChunk};

#[derive(Clone, Copy)]
pub(crate) enum HistoryDemand {
    Cut,
    Latest(usize),
    Statistics,
}

impl HistoryDemand {
    pub(super) fn wants_head(self, total: u64) -> bool {
        match self {
            Self::Cut => false,
            Self::Latest(limit) => {
                total.min(limit as u64)
                    == total.min(super::checkpoint::CHECKPOINT_NATIVE_HEAD_ITEMS as u64)
            }
            Self::Statistics => true,
        }
    }
}

pub(crate) enum HistoryAccess {
    Attach,
    Browse,
    InspectStore,
}

pub(crate) struct PublishedHistory {
    pub cut: rustx_session::observation::ObservationReadCut,
    pub statuses: super::projection::shared_snapshot::CowDomain<
        Vec<crate::observation::status::AgentStatusView>,
    >,
    pub access: HistoryAccess,
    pub transcript: super::projection::shared_snapshot::SharedTranscript,
    pub context: super::projection::shared_snapshot::CowDomain<super::snapshot::ViewContext>,
}

impl PublishedHistory {
    pub(crate) fn latest(
        &self,
        limit: usize,
        statistics: bool,
    ) -> Option<super::snapshot::ConversationWindow> {
        let present = self.cut.transcript_total.min(limit as u64);
        let page = &self.transcript;
        if page.source_cut.as_ref() != Some(&self.cut)
            || page.statistics.is_none()
            || (page.entries.len() + page.deferred_entries.len()) as u64 != present
        {
            return None;
        }
        let mut page = page.owned();
        let totals = statistics && self.cut.inherited_through.get() == 0;
        if !totals {
            page.statistics = None;
        }
        Some(super::snapshot::ConversationWindow {
            occupancy: if totals {
                self.context.occupancy.clone()
            } else {
                None
            },
            cut: self.cut.read.clone(),
            statuses: crate::observation::capture::Capture::new(0).page("statuses", &self.statuses),
            page,
            newer_cursor: None,
            target: None,
            target_cursor: None,
        })
    }
}

pub(crate) fn window(
    store: &rustx_session::SessionReader,
    at: &rustx_session::reading::ConversationWindowAt,
    limit: usize,
    statistics: bool,
) -> Result<super::snapshot::ConversationWindow, rustx_session::StoreError> {
    let read = store.history_window(
        at,
        limit.min(crate::observation::bounded::CHECKPOINT_PAGE_ITEMS),
        statistics,
    )?;
    Ok(super::snapshot::ConversationWindow {
        occupancy: read.occupancy,
        cut: read.cut.read,
        statuses: Vec::new(),
        page: read.page,
        newer_cursor: read.newer_cursor.map(Into::into),
        target: read.target,
        target_cursor: read.target_cursor.map(Into::into),
    })
}

fn locator(value: &str) -> Result<rustx_observation::content::CanonicalContentLocator, ViewError> {
    if let Some(position) = value.strip_prefix("ledger:") {
        let position = value_as_position(position)?;
        return Ok(
            rustx_observation::content::CanonicalContentLocator::ByLedgerPosition { position },
        );
    }
    let value = value
        .strip_prefix("message:")
        .ok_or_else(|| ViewError::InvalidRequest {
            message: "invalid canonical locator namespace".into(),
        })?;
    if value.len() > 256 {
        return Err(ViewError::InvalidRequest {
            message: "historical locator is too long".into(),
        });
    }
    Ok(
        rustx_observation::content::CanonicalContentLocator::ByMessageId {
            message_id: crate::runtime::identity::MessageId::new(value),
        },
    )
}
fn value_as_position(value: &str) -> Result<u64, ViewError> {
    value
        .parse::<u64>()
        .ok()
        .filter(|value| *value > 0 && *value <= 9_007_199_254_740_991)
        .ok_or(ViewError::ReadCutExpired)
}

pub(crate) fn page(
    store: &rustx_session::SessionReader,
    cut: &ViewSources,
    domain: &str,
    offset: u64,
    limit: usize,
) -> Result<CheckpointPage, ViewError> {
    if limit == 0 || limit > 32 || offset > 9_007_199_254_740_991 {
        return Err(ViewError::InvalidRequest {
            message: "invalid historical page bounds".into(),
        });
    }
    let native = native_cut(cut)?;
    if crate::session_view::delivery::selection(domain).is_some() {
        return crate::session_view::delivery::page(store, cut, domain, offset, limit);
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
        transcript_page(store, native, offset, limit)?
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
        return Err(ViewError::InvalidRequest {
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
) -> Option<(&str, rustx_transcript::message::types::ContentBlockIndex)> {
    let (identity, block) = domain
        .strip_prefix("messages.")?
        .rsplit_once(".code-mode:")?;
    let block = rustx_transcript::message::types::ContentBlockIndex::new(block.parse().ok()?);
    Some((identity, block))
}

fn native_cut(
    cut: &ViewSources,
) -> Result<&rustx_session::observation::ObservationReadCut, ViewError> {
    cut.source_cut
        .as_ref()
        .filter(|native| {
            cut.conversation_id == native.read.conversation_id && cut.through == native.read.journal
        })
        .ok_or(ViewError::ReadCutExpired)
}

fn child_window(offset: u64, limit: usize) -> Result<std::ops::Range<usize>, ViewError> {
    let start = usize::try_from(offset.saturating_sub(1)).map_err(|_| ViewError::ReadCutExpired)?;
    let end = start
        .checked_add(limit - usize::from(offset == 0))
        .ok_or(ViewError::ReadCutExpired)?;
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
    store: &rustx_session::SessionReader,
    native: &rustx_session::observation::ObservationReadCut,
    offset: u64,
    limit: usize,
) -> Result<PageComponents, ViewError> {
    use crate::observation::trace::bounds::TRACE_PAGE_BYTES;
    use rustx_model::context::checkpoint::ProjectionActivationId;

    let through = native.read.journal;
    let Some(head) = store
        .observation_projection_head(through)
        .map_err(source_error)?
    else {
        return Ok((0, Vec::new(), None, Vec::new()));
    };
    if head.activation_ledger.0 > native.ledger_through {
        return Err(ViewError::ReadCutExpired);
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
        return Err(ViewError::ReadCutExpired);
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
            &rustx_observation::structural_json::encoded(&detail),
            remaining,
        ) else {
            if items.is_empty() {
                return Err(ViewError::ObservationCapacityExceeded);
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
    store: &rustx_session::SessionReader,
    native: &rustx_session::observation::ObservationReadCut,
    offset: u64,
    limit: usize,
) -> Result<PageComponents, ViewError> {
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
                    crate::observation::transcript::ViewMessageDescriptor::from_header(&header)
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
    store: &rustx_session::SessionReader,
    native: &rustx_session::observation::ObservationReadCut,
    offset: u64,
    limit: usize,
) -> Result<PageComponents, ViewError> {
    let (decorated, (total, next, items)) = store
        .transcript_view(
            native,
            (offset > 0)
                .then(|| rustx_transcript::durable::canonical::TranscriptCursor::new(offset)),
            limit,
            |page| {
                let items = page
                    .headers
                    .iter()
                    .map(|h| {
                        (
                            h.cursor.get(),
                            h.reference_id.clone(),
                            h.content.clone(),
                            h.deferred,
                        )
                    })
                    .collect::<Vec<_>>();
                (
                    page.total,
                    page.next_cursor
                        .map(rustx_transcript::durable::canonical::TranscriptCursor::get),
                    items,
                )
            },
        )
        .map_err(source_error)?;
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
    let items = items
        .into_iter()
        .map(|(offset, identity, content, deferred)| CheckpointPageItem {
            offset,
            identity,
            value: entries.remove(&offset).flatten(),
            content: content
                .into_iter()
                .map(|mut binding| {
                    if binding.path.first().is_some_and(|field| field == "display") {
                        binding.path.remove(0);
                    }
                    binding
                })
                .collect(),
            deferred,
            body_complete: None,
            key: None,
        })
        .collect();
    Ok((
        total,
        items,
        next,
        decorated.collections.into_iter().collect(),
    ))
}
fn block_page(
    store: &rustx_session::SessionReader,
    native: &rustx_session::observation::ObservationReadCut,
    identity: &rustx_observation::content::CanonicalContentLocator,
    offset: u64,
    limit: usize,
) -> Result<PageComponents, ViewError> {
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
    store: &rustx_session::SessionReader,
    cut: &ViewSources,
    domain: &str,
    item_offset: u64,
    path: &[String],
    range: (u64, u32),
) -> Result<CheckpointValueChunk, ViewError> {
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
            rustx_session::read_layout::SeekableObservationSource::new(&view.control_failure)
        } else {
            let child = view.children.first().ok_or(ViewError::ReadCutExpired)?;
            rustx_session::read_layout::SeekableObservationSource::new(child)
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
    if crate::session_view::delivery::selection(domain).is_some() {
        return crate::session_view::delivery::value_read(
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
            return Err(ViewError::InvalidRequest {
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
            .ok_or(ViewError::ReadCutExpired)?
            .read(item_offset, path, range);
    }
    Err(ViewError::ObservationUnavailable {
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

fn source_error(error: rustx_session::StoreError) -> super::ViewError {
    super::ViewError::observation_store_error(error)
}
