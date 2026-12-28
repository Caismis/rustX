use super::{Connection, ConversationStoreError, content};
use crate::observation::{ObservationReadCut, delivery::RuntimeClientDeliveryHead};
use rustx_types::events::types::RuntimeEvent;
use rustx_types::message::types::MessageBlock;
use rustx_types::observation::content::{CONTENT_SAFE_INTEGER_MAX, CanonicalContentLocator};
use rustx_types::runtime::identity::ConversationId;
use rustx_types::tools::{session_files::SessionFileReference, types::ToolExecutionStatus};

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
                ToolInvocationId::Workflow { .. } => false,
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

pub(super) fn validate_locator(
    locator: &CanonicalContentLocator,
) -> Result<(), ConversationStoreError> {
    match locator {
        CanonicalContentLocator::ByWorkflowDelivery {
            sequence: 1..=CONTENT_SAFE_INTEGER_MAX,
        } => Ok(()),
        _ => content::validate_canonical_locator(locator),
    }
}

fn resolve(
    connection: &Connection,
    cut: &ObservationReadCut,
    locator: &CanonicalContentLocator,
) -> Result<(CanonicalContentLocator, Vec<SessionFileReference>), ConversationStoreError> {
    if let CanonicalContentLocator::ByWorkflowDelivery { sequence } = *locator {
        let invalid = || {
            ConversationStoreError::InvalidReference(
                "no committed workflow delivery at this journal cut".into(),
            )
        };
        if sequence > cut.read.journal {
            return Err(invalid());
        }
        let envelope =
            super::journal::find_event_at_sequence(connection, sequence)?.ok_or_else(invalid)?;
        let RuntimeEvent::WorkflowDeliveryCommitted {
            invocation, files, ..
        } = envelope.event
        else {
            return Err(invalid());
        };
        if envelope.sequence != sequence
            || envelope.conversation_id != cut.read.conversation_id
            || !matches!(&invocation, rustx_types::tools::types::ToolInvocationId::Workflow { node, .. } if node.block.run.conversation_id == envelope.conversation_id)
            || files.is_empty()
            || files.iter().any(|file| {
                file.scope.conversation_id != envelope.conversation_id
                    || file
                        .snapshot
                        .as_ref()
                        .is_none_or(|snapshot| snapshot.invocation != invocation)
            })
        {
            return Err(invalid());
        }
        return Ok((locator.clone(), files));
    }
    let position = content::canonical_position(connection, locator)?;
    if position > cut.ledger_through {
        return Err(ConversationStoreError::InvalidReference(
            "delivery beyond captured canonical cut".into(),
        ));
    }
    Ok((
        CanonicalContentLocator::ByLedgerPosition { position },
        deliveries(connection, position)?,
    ))
}

pub fn selected(
    connection: &Connection,
    conversation: &ConversationId,
    locator: &CanonicalContentLocator,
    index: u64,
) -> Result<crate::observation::NativeFileDelivery, ConversationStoreError> {
    validate_locator(locator)?;
    let cut = super::observation::cut(connection, conversation)?;
    let (locator, files) = resolve(connection, &cut, locator)?;
    let index_in_vec =
        usize::try_from(index).map_err(|_| ConversationStoreError::InvalidContentRange)?;
    let file = files
        .into_iter()
        .nth(index_in_vec)
        .ok_or(ConversationStoreError::InvalidContentRange)?;
    validate_native_reference(&file)?;
    Ok(crate::observation::NativeFileDelivery {
        cut,
        locator,
        index,
        file,
    })
}

pub fn read(
    connection: &Connection,
    cut: &ObservationReadCut,
    locator: &CanonicalContentLocator,
    index: u64,
    offset: u64,
    max_bytes: u32,
) -> Result<crate::observation::ObservationValueChunk, ConversationStoreError> {
    let index = usize::try_from(index).map_err(|_| ConversationStoreError::InvalidContentRange)?;
    let (_, files) = resolve(connection, cut, locator)?;
    let file = files
        .get(index)
        .ok_or(ConversationStoreError::InvalidContentRange)?;
    content::value_chunk(&content::canonical_json(file)?, offset, max_bytes)
}
pub fn page(
    connection: &Connection,
    cut: &ObservationReadCut,
    locator: &CanonicalContentLocator,
    offset: u64,
    limit: usize,
) -> Result<RuntimeClientDeliveryHead, ConversationStoreError> {
    let (locator, files) = resolve(connection, cut, locator)?;
    build_head(&locator, &files, offset, limit)
}

pub(crate) fn workflow_head(
    sequence: u64,
    files: &[SessionFileReference],
) -> Result<RuntimeClientDeliveryHead, ConversationStoreError> {
    let locator = CanonicalContentLocator::ByWorkflowDelivery { sequence };
    validate_locator(&locator)?;
    build_head(&locator, files, 0, 8)
}

pub fn head(
    connection: &Connection,
    position: u64,
    offset: u64,
    limit: usize,
) -> Result<RuntimeClientDeliveryHead, ConversationStoreError> {
    build_head(
        &CanonicalContentLocator::ByLedgerPosition { position },
        &deliveries(connection, position)?,
        offset,
        limit,
    )
}

fn build_head(
    locator: &CanonicalContentLocator,
    files: &[SessionFileReference],
    offset: u64,
    limit: usize,
) -> Result<RuntimeClientDeliveryHead, ConversationStoreError> {
    if limit == 0 || limit > 32 || offset > CONTENT_SAFE_INTEGER_MAX {
        return Err(ConversationStoreError::InvalidContentRange);
    }
    let domain = match locator {
        CanonicalContentLocator::ByLedgerPosition { position } => {
            format!("messages.ledger:{position}.deliveries")
        }
        CanonicalContentLocator::ByWorkflowDelivery { sequence } => {
            format!("workflow.journal:{sequence}.deliveries")
        }
        CanonicalContentLocator::ByMessageId { .. } => unreachable!("resolved delivery owner"),
    };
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
            locator: locator.clone(),
            metadata_deferred: file.is_none(),
            file,
            encoded_bytes,
            metadata_domain: format!("{domain}.{index}.metadata"),
        });
    }
    Ok(crate::observation::delivery::RuntimeClientDeliveryHead {
        domain,
        total,
        items,
        next_offset: (end < total).then_some(end),
    })
}

pub(super) fn validate_native_reference(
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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::sqlite::test_support::{envelope, store};
    use crate::workflow::snapshot::test_run_snapshot;
    use crate::{ConversationStore, JournalStore, ObservationStore};
    use rustx_types::events::types::workflow_delivery_event_id;
    use rustx_types::runtime::{identity::ArtifactId, workflow::test_instance};
    use rustx_types::tools::{
        session_files::{DeliverySnapshot, SessionFileScope},
        types::ToolInvocationId,
    };

    #[test]
    fn workflow_delivery_never_aliases_a_committed_ledger_delivery() {
        use crate::sqlite::test_support::{
            commit_original_tool_result, original_success_tool_result, original_tool_before_result,
        };
        let (store, attempt, proposal, call) = original_tool_before_result();
        let mut result = original_success_tool_result();
        result.deliveries.push(SessionFileReference {
            scope: SessionFileScope {
                conversation_id: store.conversation_id().clone(),
                device: "1".into(),
                inode: "2".into(),
            },
            snapshot: None,
            path: "ledger.txt".into(),
            name: "ledger.txt".into(),
            description: None,
            mime_type: "text/plain".into(),
        });
        commit_original_tool_result(&store, &attempt, &proposal, &call, &result);
        let cut = store.observation_read_cut().unwrap();
        let ledger = CanonicalContentLocator::ByLedgerPosition { position: 2 };
        assert_eq!(
            store.observation_file_delivery(&ledger, 0).unwrap().file,
            result.deliveries[0]
        );
        let workflow = CanonicalContentLocator::ByWorkflowDelivery { sequence: 2 };
        assert!(content::canonical_position(&store.lock().unwrap(), &workflow).is_err());
        assert!(store.observation_file_delivery(&workflow, 0).is_err());
        assert!(store.observation_deliveries(&cut, &workflow, 0, 8).is_err());
        assert!(
            store
                .observation_delivery_read(&cut, &workflow, 0, 0, 32)
                .is_err()
        );
    }

    fn workflow_files(
        conversation: &ConversationId,
        invocation: &ToolInvocationId,
    ) -> Vec<SessionFileReference> {
        (0..9)
            .map(|i| SessionFileReference {
                scope: SessionFileScope {
                    conversation_id: conversation.clone(),
                    device: "1".into(),
                    inode: "2".into(),
                },
                snapshot: Some(Box::new(DeliverySnapshot {
                    invocation: invocation.clone(),
                    artifact_id: ArtifactId::new(format!("artifact_{i}")),
                })),
                name: format!("{i}.txt"),
                path: format!("{i}.txt"),
                description: (i == 8).then(|| "水".repeat(512)),
                mime_type: "text/plain".into(),
            })
            .collect()
    }

    #[test]
    fn workflow_delivery_reads_only_the_committed_journal_manifest() {
        let store = store();
        let conversation = store.conversation_id();
        let mut node = test_instance("delivery", "present");
        node.block.run.conversation_id = conversation.clone();
        let workflow_id = node.block.definition.workflow_id.clone();
        let attempt = node.block.run.origin.attempt_id().cloned();
        let start = RuntimeEvent::WorkflowStarted {
            deadline: None,
            workflow_id: workflow_id.clone(),
            run_id: node.block.run.clone(),
            tool_call_id: None,
        };
        store
            .publish_workflow_start(
                envelope(conversation, "start", None, start),
                &test_run_snapshot(workflow_id),
            )
            .unwrap();
        let before = store.observation_read_cut().unwrap();
        let invocation = ToolInvocationId::Workflow {
            node: Box::new(node),
            retry: 1,
        };
        let files = workflow_files(conversation, &invocation);
        let event = envelope(
            conversation,
            workflow_delivery_event_id(&invocation).as_str(),
            attempt,
            RuntimeEvent::WorkflowDeliveryCommitted {
                invocation,
                after_nodes: 1,
                files: files.clone(),
            },
        );
        let sequence = store
            .commit_workflow_delivery(event, Box::new(|| false))
            .unwrap()
            .sequence;
        let locator = CanonicalContentLocator::ByWorkflowDelivery { sequence };
        let cut = store.observation_read_cut().unwrap();
        assert!(sequence > cut.ledger_through);
        assert!(
            store
                .observation_deliveries(&before, &locator, 0, 8)
                .is_err()
        );
        assert!(
            store
                .observation_delivery_read(&before, &locator, 8, 0, 32)
                .is_err()
        );
        for invalid in [
            CanonicalContentLocator::ByWorkflowDelivery {
                sequence: before.read.journal,
            },
            CanonicalContentLocator::ByWorkflowDelivery { sequence: 0 },
            CanonicalContentLocator::ByLedgerPosition { position: sequence },
        ] {
            assert!(store.observation_file_delivery(&invalid, 0).is_err());
            assert!(store.observation_deliveries(&cut, &invalid, 0, 8).is_err());
            assert!(
                store
                    .observation_delivery_read(&cut, &invalid, 0, 0, 32)
                    .is_err()
            );
        }
        let head = workflow_head(sequence, &files).unwrap();
        assert_eq!(
            head,
            store.observation_deliveries(&cut, &locator, 0, 32).unwrap()
        );
        assert_eq!(
            head.domain,
            format!("workflow.journal:{sequence}.deliveries")
        );
        assert_eq!(head.next_offset, Some(8));
        let page = store.observation_deliveries(&cut, &locator, 8, 8).unwrap();
        assert_eq!(page.next_offset, None);
        let item = &page.items[0];
        assert_eq!(item.locator, locator);
        assert_eq!(item.metadata_domain, format!("{}.8.metadata", head.domain));
        assert!(item.metadata_deferred && item.file.is_none());
        let chunk = store
            .observation_delivery_read(&cut, &locator, 8, 11, 32)
            .unwrap();
        assert_eq!(
            chunk.bytes,
            &content::canonical_json(&files[8]).unwrap()[11..43]
        );
        assert_eq!(chunk.readable_end, item.encoded_bytes);
        let selected = store.observation_file_delivery(&locator, 8).unwrap();
        assert_eq!(selected.locator, locator);
        assert_eq!(selected.file, files[8]);
        assert!(store.observation_file_delivery(&locator, 9).is_err());
    }
}
