use super::RuntimeClientError;
use crate::durable::ConversationStore;
use crate::observation::content::CanonicalContentLocator;
use crate::observation::cut::CheckpointReadCut;
use crate::runtime_client::checkpoint::{CheckpointValueChunk, CheckpointValueRepresentation};
pub(crate) fn selection(domain: &str) -> Option<(CanonicalContentLocator, Option<u64>)> {
    if domain.len() > 256 {
        return None;
    }
    let (prefix, source) = domain.split_once(':')?;
    let (position, tail) = source.split_once(".deliveries")?;
    let position = position.parse::<u64>().ok().filter(|value| {
        *value > 0 && *value <= crate::observation::content::CONTENT_SAFE_INTEGER_MAX
    })?;
    let index = if tail.is_empty() {
        None
    } else {
        Some(
            tail.strip_prefix('.')?
                .strip_suffix(".metadata")?
                .parse::<u64>()
                .ok()?,
        )
    };
    let locator = match prefix {
        "messages.ledger" => CanonicalContentLocator::ByLedgerPosition { position },
        "workflow.journal" => CanonicalContentLocator::ByWorkflowDelivery { sequence: position },
        _ => return None,
    };
    let canonical = if let Some(index) = index {
        format!("{prefix}:{position}.deliveries.{index}.metadata")
    } else {
        format!("{prefix}:{position}.deliveries")
    };
    (domain == canonical).then_some((locator, index))
}
fn native_cut<'a>(
    store: &dyn ConversationStore,
    cut: &'a CheckpointReadCut,
) -> Result<&'a crate::durable::observation::ObservationReadCut, RuntimeClientError> {
    if &cut.conversation_id != store.conversation_id() {
        return Err(RuntimeClientError::ContentSourceUnavailable);
    }
    let native = cut
        .source_cut
        .as_ref()
        .ok_or(RuntimeClientError::ReadCutExpired)?;
    if native.read.conversation_id != cut.conversation_id || native.read.journal != cut.through {
        return Err(RuntimeClientError::ReadCutExpired);
    }
    Ok(native)
}
pub(crate) fn value_read(
    store: &dyn ConversationStore,
    cut: &CheckpointReadCut,
    domain: &str,
    item_offset: u64,
    path: &[String],
    offset: u64,
    max_bytes: u32,
) -> Result<CheckpointValueChunk, RuntimeClientError> {
    use base64::Engine as _;
    let (locator, Some(index)) =
        selection(domain).ok_or_else(|| RuntimeClientError::InvalidRequest {
            message: "invalid selected delivery domain".into(),
        })?
    else {
        return Err(RuntimeClientError::InvalidRequest {
            message: "delivery metadata requires its selected domain".into(),
        });
    };
    if item_offset != 0 || !path.is_empty() {
        return Err(RuntimeClientError::InvalidRequest {
            message: "delivery metadata requires its advertised item and path".into(),
        });
    }
    let native = native_cut(store, cut)?;
    let chunk = store
        .observation_delivery_read(native, &locator, index, offset, max_bytes)
        .map_err(RuntimeClientError::observation_store_error)?;
    Ok(CheckpointValueChunk {
        representation: CheckpointValueRepresentation::CanonicalJsonV1,
        cut: cut.clone(),
        domain: domain.into(),
        item_offset,
        path: path.to_vec(),
        offset,
        bytes_base64: base64::engine::general_purpose::STANDARD.encode(chunk.bytes),
        readable_end: chunk.readable_end,
        next_offset: chunk.next_offset,
    })
}
pub(crate) fn page(
    store: &dyn ConversationStore,
    cut: &CheckpointReadCut,
    domain: &str,
    offset: u64,
    limit: usize,
) -> Result<super::checkpoint::CheckpointPage, RuntimeClientError> {
    let (locator, None) = selection(domain).ok_or_else(|| RuntimeClientError::InvalidRequest {
        message: "invalid delivery collection".into(),
    })?
    else {
        return Err(RuntimeClientError::InvalidRequest {
            message: "selected metadata is not a collection".into(),
        });
    };
    let native = native_cut(store, cut)?;
    let head = store
        .observation_deliveries(native, &locator, offset, limit)
        .map_err(RuntimeClientError::observation_store_error)?;
    let loaded = u64::try_from(head.items.len()).expect("bounded delivery head");
    let items = head
        .items
        .iter()
        .map(|item| crate::observation::cut::CheckpointPageItem {
            body_complete: None,
            key: None,
            content: Vec::new(),
            offset: item.index,
            identity: match locator {
                CanonicalContentLocator::ByLedgerPosition { position } => {
                    format!("delivery:{position}:{}", item.index)
                }
                _ => format!("delivery:{}:{}", locator.key(), item.index),
            },
            value: crate::observation::bounded::structural_value(item),
            deferred: item.metadata_deferred,
        })
        .collect();
    Ok(super::checkpoint::CheckpointPage {
        cursor: super::types::RuntimeClientCursor::new(cut.revision),
        read_cut: cut.clone(),
        domain: domain.into(),
        total: head.total,
        next_offset: head.next_offset,
        collections: vec![crate::observation::cut::CollectionFrontier {
            domain: domain.into(),
            revision: 1,
            total: head.total,
            loaded,
            next_offset: head.next_offset,
        }],
        items,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn workflow_delivery_domains_keep_their_journal_owner() {
        let locator = CanonicalContentLocator::ByWorkflowDelivery { sequence: 7 };
        assert_eq!(
            selection("workflow.journal:7.deliveries"),
            Some((locator.clone(), None))
        );
        assert_eq!(
            selection("workflow.journal:7.deliveries.8.metadata"),
            Some((locator, Some(8)))
        );
        assert_eq!(
            selection("messages.ledger:7.deliveries.8.metadata"),
            Some((
                CanonicalContentLocator::ByLedgerPosition { position: 7 },
                Some(8)
            ))
        );
        for invalid in [
            "workflow.journal:0.deliveries",
            "workflow.journal:07.deliveries",
            "workflow.journal:9007199254740992.deliveries",
            "workflow.journal:7.deliveries.08.metadata",
            "workflow.journal:7.deliveries.8",
            "workflow.ledger:7.deliveries",
        ] {
            assert_eq!(selection(invalid), None, "{invalid}");
        }
    }
}
