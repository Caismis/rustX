use super::{
    ConversationStoreError, OptionalExtension, RuntimeEvent, RuntimeEventEnvelope,
    SqliteConversationStore, Transaction, find_event_by_id, params, persist_event_tx,
    process_death, same_event_ignoring_sequence, sqlite_error, storage,
};
use crate::sqlite::{observation_delivery, workflow_documents, workflow_trace};
use rustx_types::events::types::workflow_delivery_event_id;
use rustx_types::tools::types::ToolInvocationId;
use std::collections::HashSet;

pub(super) fn commit(
    store: &SqliteConversationStore,
    event: RuntimeEventEnvelope,
    cancelled: Box<dyn Fn() -> bool + Send + Sync>,
) -> Result<RuntimeEventEnvelope, ConversationStoreError> {
    let owner = store.clone();
    let (persisted, fresh) = store.write_batch(move |transaction| {
        if let Some(existing) = find_event_by_id(transaction, &event.event_id)? {
            if matches!(
                existing.event,
                RuntimeEvent::WorkflowDeliveryCommitted { .. }
            ) && same_event_ignoring_sequence(&existing, &event)
            {
                return Ok((existing, false));
            }
            return Err(ConversationStoreError::TerminalViolation(
                "Workflow delivery retry conflicts with its durable fact".into(),
            ));
        }
        validate(transaction, &owner, &event)?;
        if cancelled() {
            return Err(ConversationStoreError::OperationCancelled);
        }
        #[cfg(any(test, feature = "test-hooks"))]
        if SqliteConversationStore::consume(&owner.fail_event_remaining) {
            return Err(storage("fault injected: Workflow delivery commit"));
        }
        process_death::reach("before:workflow_delivery");
        let persisted = persist_event_tx(
            &owner.conn.event_guard,
            transaction,
            &owner.conversation_id,
            event,
        )?;
        if persisted.transcript_cursor.is_none() {
            return Err(storage(
                "Workflow delivery did not receive a transcript cursor",
            ));
        }
        Ok((persisted.event, true))
    })?;
    if fresh {
        process_death::reach("after:workflow_delivery");
    }
    Ok(persisted)
}

fn validate(
    transaction: &Transaction<'_>,
    store: &SqliteConversationStore,
    event: &RuntimeEventEnvelope,
) -> Result<(), ConversationStoreError> {
    let RuntimeEvent::WorkflowDeliveryCommitted {
        invocation: invocation @ ToolInvocationId::Workflow { node, .. },
        files,
        ..
    } = &event.event
    else {
        return Err(ConversationStoreError::InvalidReference(
            "Workflow delivery requires a Workflow invocation".into(),
        ));
    };
    let run = &node.block.run;
    let key = workflow_trace::validate_run_id(&store.conversation_id, run)?;
    if event.event_id != workflow_delivery_event_id(invocation)
        || event.conversation_id != run.conversation_id
        || event.attempt_id.as_ref() != run.origin.attempt_id()
        || !node.block.has_valid_nesting()
        || node.node.is_empty()
    {
        return Err(ConversationStoreError::InvalidReference(
            "Workflow delivery identity disagrees with its invocation".into(),
        ));
    }
    let invalid_owner = || {
        ConversationStoreError::InvalidReference(
            "Workflow delivery lacks a matching WorkflowStarted binding".into(),
        )
    };
    let start: u64 = transaction
        .query_row(
            workflow_trace::RUN_START_SQL,
            params![key, i64::MAX],
            |row| row.get(0),
        )
        .optional()
        .map_err(|error| sqlite_error(&error, "Workflow delivery start lookup"))?
        .ok_or_else(invalid_owner)?;
    let header = workflow_documents::read_header(transaction, &store.conversation_id, start, run)?
        .ok_or_else(invalid_owner)?;
    if header.run_id != *run || header.workflow_id != node.block.definition.workflow_id {
        return Err(invalid_owner());
    }

    let invalid_file = || {
        ConversationStoreError::InvalidReference(
            "Workflow delivery requires distinct sealed files from its invocation and workspace"
                .into(),
        )
    };
    let scope = &files.first().ok_or_else(invalid_file)?.scope;
    if scope.conversation_id != run.conversation_id {
        return Err(invalid_file());
    }
    let mut artifacts = HashSet::new();
    let mut paths = HashSet::new();
    for file in files {
        observation_delivery::validate_native_reference(file)?;
        let snapshot = file.snapshot.as_ref().ok_or_else(invalid_file)?;
        if &file.scope != scope
            || &snapshot.invocation != invocation
            || snapshot
                .artifact_id
                .as_str()
                .strip_prefix("artifact_")
                .and_then(|id| id.parse::<u64>().ok())
                .is_none()
            || !artifacts.insert(&snapshot.artifact_id)
            || !paths.insert(&file.path)
        {
            return Err(invalid_file());
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::sqlite::test_support::{envelope, store};
    use crate::workflow::snapshot::test_run_snapshot;
    use crate::{CanonicalStore, ConversationStore, JournalStore, TranscriptItem};
    use rustx_types::runtime::identity::{ArtifactId, ConversationId, EventId};
    use rustx_types::runtime::workflow::test_instance;
    use rustx_types::tools::session_files::{
        DeliverySnapshot, SessionFileReference, SessionFileScope,
    };

    fn delivery(store: &SqliteConversationStore, start: bool) -> RuntimeEventEnvelope {
        let conversation = store.conversation_id();
        let mut node = test_instance("delivery", "present");
        node.block.run.conversation_id = conversation.clone();
        let attempt = node.block.run.origin.attempt_id().cloned();
        if start {
            let workflow_id = node.block.definition.workflow_id.clone();
            let snapshot = test_run_snapshot(workflow_id.clone());
            let event = RuntimeEvent::WorkflowStarted {
                deadline: None,
                tool_call_id: None,
                workflow_id,
                run_id: node.block.run.clone(),
            };
            store
                .publish_workflow_start(envelope(conversation, "start", None, event), &snapshot)
                .unwrap();
        }
        let invocation = ToolInvocationId::Workflow {
            node: Box::new(node),
            retry: 1,
        };
        let file = SessionFileReference {
            scope: SessionFileScope {
                conversation_id: conversation.clone(),
                device: "1".into(),
                inode: "2".into(),
            },
            snapshot: Some(Box::new(DeliverySnapshot {
                artifact_id: ArtifactId::new("artifact_1"),
                invocation: invocation.clone(),
            })),
            path: "report.txt".into(),
            name: "report.txt".into(),
            description: None,
            mime_type: "text/plain".into(),
        };
        envelope(
            conversation,
            workflow_delivery_event_id(&invocation).as_str(),
            attempt,
            RuntimeEvent::WorkflowDeliveryCommitted {
                invocation,
                after_nodes: 1,
                files: vec![file],
            },
        )
    }

    #[test]
    fn delivery_replays_before_cancellation_and_has_one_transcript_entry() {
        let store = store();
        let event = delivery(&store, true);
        assert!(store.append_event(event.clone()).is_err());
        assert!(matches!(
            store.commit_workflow_delivery(event.clone(), Box::new(|| true)),
            Err(ConversationStoreError::OperationCancelled)
        ));
        assert_eq!(
            store.load_transcript_page(None, 10).unwrap().entries.len(),
            0
        );
        let saved = store
            .commit_workflow_delivery(event.clone(), Box::new(|| false))
            .unwrap();
        let replay = store
            .commit_workflow_delivery(event.clone(), Box::new(|| panic!("already committed")))
            .unwrap();
        assert_eq!(saved.sequence, replay.sequence);
        let mut conflict = event;
        let RuntimeEvent::WorkflowDeliveryCommitted { after_nodes, .. } = &mut conflict.event
        else {
            unreachable!()
        };
        *after_nodes += 1;
        assert!(matches!(
            store.commit_workflow_delivery(conflict, Box::new(|| true)),
            Err(ConversationStoreError::TerminalViolation(_))
        ));
        let page = store.load_transcript_page(None, 10).unwrap();
        assert_eq!(page.entries.len(), 1);
        assert!(
            matches!(&page.entries[0].item, TranscriptItem::WorkflowDelivery { event } if event.sequence == saved.sequence && event.event == saved.event)
        );
        assert_eq!(store.read_events(None, 10).unwrap().events.len(), 2);
    }

    #[test]
    fn rejects_unbound_or_mismatched_delivery() {
        let store = store();
        let reject = |event| {
            assert!(matches!(
                store.commit_workflow_delivery(event, Box::new(|| false)),
                Err(ConversationStoreError::InvalidReference(_))
            ));
        };
        reject(delivery(&store, false));
        let event = delivery(&store, true);
        reject(RuntimeEventEnvelope {
            event_id: EventId::new("forged"),
            ..event.clone()
        });
        reject(RuntimeEventEnvelope {
            attempt_id: None,
            ..event.clone()
        });
        let reject_file = |change: fn(&mut SessionFileReference)| {
            let mut altered = event.clone();
            let RuntimeEvent::WorkflowDeliveryCommitted { files, .. } = &mut altered.event else {
                unreachable!()
            };
            change(&mut files[0]);
            reject(altered);
        };
        reject_file(|file| file.snapshot = None);
        reject_file(|file| {
            file.scope.conversation_id =
                ConversationId::new("conv_47f0e826-cb00-7b0b-8ce4-af52ffdacf51");
        });
        reject_file(|file| file.snapshot.as_mut().unwrap().artifact_id = ArtifactId::new(""));
        reject_file(|file| {
            let snapshot = file.snapshot.as_mut().unwrap();
            let ToolInvocationId::Workflow { retry, .. } = &mut snapshot.invocation else {
                unreachable!()
            };
            *retry = 0;
        });
        assert_eq!(store.read_events(None, 10).unwrap().events.len(), 1);
    }
}
