//! Read committed Present effects from their owning canonical Tool result.
use super::{Connection, ConversationStoreError, content};
use rustx_types::message::types::MessageBlock;
use rustx_types::observation::content::CanonicalContentLocator;
use rustx_types::runtime::identity::ConversationId;
use rustx_types::tools::{session_files::SessionFileReference, types::ToolExecutionStatus};

/// A failed outer call can retain successful nested Present effects. A direct
/// failure, an unsealed reference or a mismatched child cannot authorize them.
pub(super) fn committed(tool: &rustx_types::message::types::ToolMessageBlock) -> bool {
    use rustx_types::tools::types::ToolInvocationId;
    let success = tool.result.status == ToolExecutionStatus::Success;
    (success || !tool.result.deliveries.is_empty())
        && tool.result.deliveries.iter().all(|file| {
            let Some(snapshot) = &file.snapshot else {
                return success;
            };
            match &snapshot.invocation {
                ToolInvocationId::Programmatic { parent, .. } => parent == &tool.occurrence,
                ToolInvocationId::Workflow { node, .. } => {
                    node.block.run.conversation_id == file.scope.conversation_id
                        && tool.result.workflow.as_ref().is_some_and(|workflow| {
                            workflow.workflow_id == node.block.definition.workflow_id
                        })
                }
                ToolInvocationId::Agent { call_id } => success && call_id == &tool.tool_call_id,
            }
        })
}

fn deliveries(
    connection: &Connection,
    position: u64,
) -> Result<Vec<SessionFileReference>, ConversationStoreError> {
    match content::message_at(connection, position)? {
        MessageBlock::Tool(tool) if committed(&tool) => {
            Ok(std::sync::Arc::unwrap_or_clone(tool.result).deliveries)
        }
        _ => Err(ConversationStoreError::InvalidReference(
            "canonical source has no committed delivery".into(),
        )),
    }
}

pub fn selected(
    connection: &Connection,
    conversation: &ConversationId,
    locator: &CanonicalContentLocator,
    index: u64,
) -> Result<crate::observation::NativeFileDelivery, ConversationStoreError> {
    crate::sqlite::content::validate_canonical_locator(locator)?;
    let cut = super::observation::cut(connection, conversation)?;
    let position = crate::sqlite::content::canonical_position(connection, locator)?;
    if position > cut.ledger_through {
        return Err(ConversationStoreError::InvalidReference(
            "delivery beyond original canonical cut".into(),
        ));
    }
    let index_in_vec =
        usize::try_from(index).map_err(|_| ConversationStoreError::InvalidContentRange)?;
    let file = deliveries(connection, position)?
        .into_iter()
        .nth(index_in_vec)
        .ok_or(ConversationStoreError::InvalidContentRange)?;
    validate_native_reference(&file)?;
    Ok(crate::observation::NativeFileDelivery {
        cut,
        ledger_position: position,
        index,
        file,
    })
}

pub fn read(
    connection: &Connection,
    position: u64,
    index: u64,
    offset: u64,
    max_bytes: u32,
) -> Result<crate::observation::ObservationValueChunk, ConversationStoreError> {
    let index = usize::try_from(index).map_err(|_| ConversationStoreError::InvalidContentRange)?;
    let files = deliveries(connection, position)?;
    let file = files
        .get(index)
        .ok_or(ConversationStoreError::InvalidContentRange)?;
    content::value_chunk(&content::canonical_json(file)?, offset, max_bytes)
}
pub fn head(
    connection: &Connection,
    position: u64,
    offset: u64,
    limit: usize,
) -> Result<crate::observation::delivery::RuntimeClientDeliveryHead, ConversationStoreError> {
    if limit == 0
        || limit > 32
        || offset > rustx_types::observation::content::CONTENT_SAFE_INTEGER_MAX
    {
        return Err(ConversationStoreError::InvalidContentRange);
    }
    let files = deliveries(connection, position)?;
    let total = files.len() as u64;
    if offset > total {
        return Err(ConversationStoreError::InvalidContentRange);
    }
    let end = offset
        .checked_add(u64::try_from(limit.min(8)).expect("bounded delivery head"))
        .ok_or(ConversationStoreError::InvalidContentRange)?
        .min(total);
    let mut items = Vec::with_capacity(limit.min(8));
    let start_index =
        usize::try_from(offset).map_err(|_| ConversationStoreError::InvalidContentRange)?;
    for (index, file) in (offset..end).zip(&files[start_index..]) {
        let encoded_bytes = content::canonical_json(file)?.len() as u64;
        let file = (encoded_bytes <= 1024).then(|| file.clone());
        items.push(crate::observation::delivery::RuntimeClientDeliveryItem {
            index,
            locator: CanonicalContentLocator::ByLedgerPosition { position },
            metadata_deferred: file.is_none(),
            file,
            encoded_bytes,
            metadata_domain: format!("messages.ledger:{position}.deliveries.{index}.metadata"),
        });
    }
    Ok(crate::observation::delivery::RuntimeClientDeliveryHead {
        domain: format!("messages.ledger:{position}.deliveries"),
        total,
        items,
        next_offset: (end < total).then_some(end),
    })
}

fn validate_native_reference(
    file: &rustx_types::tools::session_files::SessionFileReference,
) -> Result<(), ConversationStoreError> {
    let path = std::path::Path::new(&file.path);
    if file.path.is_empty()
        || file.path.len() > 4096
        || file.path.contains('\0')
        || path.components().any(|component| match component {
            std::path::Component::Normal(_) => false,
            std::path::Component::RootDir => file.snapshot.is_none(),
            _ => true,
        })
        || path.file_name().and_then(|name| name.to_str()) != Some(file.name.as_str())
        || file.name.len() > 255
        || file
            .description
            .as_ref()
            .is_some_and(|value| value.chars().count() > 512)
        || file.mime_type.len() > 128
        || file.scope.device.parse::<u64>().is_err()
        || file.scope.inode.parse::<u64>().is_err()
    {
        return Err(ConversationStoreError::InvalidReference(
            "delivery fields exceed native declared metadata bounds".into(),
        ));
    }
    Ok(())
}
