//! Event journal regressions of the SQLite store.

use crate::sqlite::test_support::*;
use crate::sqlite::*;
use crate::{CanonicalStore, InboxStore, JournalStore, ObservationStore, ProjectionStore};
use crate::{ConversationStore, ConversationStoreError, InboundDraft};
use chrono::TimeZone;
use chrono::Utc;
use rusqlite::{TransactionBehavior, params};
use rustx_types::events::types::RuntimeEvent;
use rustx_types::events::types::SubagentTerminalState;
use rustx_types::message::content::TextBlock;
use rustx_types::message::types::{
    AssistantContentBlock, ContentBlockIndex, InboundKind, MessageBlock, UserContentBlock,
    UserMessageBlock, UserSource,
};
use rustx_types::message::types::{AssistantMessageBlock, ToolMessageBlock};
use rustx_types::model::finish::ModelFinishReason;
use rustx_types::runtime::identity::{
    AgentId, AttemptId, ConversationId, EventId, MessageId, RequestId, ToolCallId, ToolId, TurnId,
};
use rustx_types::runtime::types::CancellationReason;
use rustx_types::tools::types::{
    ToolCall, ToolCancellationPhase, ToolExecutionResult, ToolExecutionStatus,
};
use std::sync::{Arc, Mutex};

fn admit_agent(
    mut event: RuntimeEventEnvelope,
) -> (
    RuntimeEventEnvelope,
    crate::store::journal::PrivateAgentAuthority,
) {
    if let RuntimeEvent::SubagentOwnershipCommitted {
        admitted_authority,
        child_agent_id,
        ownership: rustx_types::events::types::SubagentOwnershipKind::Normal,
        ..
    } = &mut event.event
    {
        *admitted_authority = Some(child_agent_id.clone());
    }
    (event, crate::sqlite::test_support::admit_authority_doc())
}

#[test]
fn proactive_admission_commits_start_and_status_together_or_neither() {
    use rustx_types::context::operation::{
        CompactionMode, CompactionOperationPhase, CompactionOperationStatus,
    };
    use rustx_types::runtime::identity::CompactionOperationId;
    let store = store();
    let conversation = store.conversation_id().clone();
    let operation = CompactionOperationId::new("atomic-proactive-admission");
    let started = envelope(
        &conversation,
        "proactive-start",
        None,
        RuntimeEvent::CompactionStarted {
            operation_id: operation.clone(),
            mode: CompactionMode::Proactive,
        },
    );
    let status = envelope(
        &conversation,
        "proactive-status",
        None,
        RuntimeEvent::CompactionOperationUpdated {
            status: CompactionOperationStatus {
                operation_id: operation,
                admission_generation: 1,
                triggering_attempt_id: None,
                waiting_attempt_id: None,
                phase: CompactionOperationPhase::Generating,
                accepted_fragments: 0,
                diagnostic: None,
            },
        },
    );
    assert!(
        store.append_event(started.clone()).is_err(),
        "proactive start requires the atomic admission path"
    );
    let mut mismatched = status.clone();
    let RuntimeEvent::CompactionOperationUpdated { status: changed } = &mut mismatched.event else {
        unreachable!()
    };
    changed.operation_id = CompactionOperationId::new("other");
    assert!(
        store
            .append_compaction_admission(started.clone(), mismatched)
            .is_err()
    );
    store.arm_fail_event_times(1);
    assert!(
        store
            .append_compaction_admission(started.clone(), status.clone())
            .is_err()
    );
    assert_eq!(
        store.read_events(None, 8).unwrap().events,
        [] as [rustx_types::events::types::RuntimeEventEnvelope; 0]
    );
    assert_eq!(
        store.latest_compaction_operations(i64::MAX as u64).unwrap(),
        [] as [rustx_types::context::operation::CompactionOperationStatus; 0]
    );

    let (first, second) = store.append_compaction_admission(started, status).unwrap();
    assert_eq!(second.sequence, first.sequence + 1);
    for event in [
        RuntimeEvent::CompactionCancelled {
            operation_id: CompactionOperationId::new("atomic-proactive-admission"),
        },
        RuntimeEvent::CompactionSkipped {
            operation_id: CompactionOperationId::new("atomic-proactive-admission"),
        },
        RuntimeEvent::CompactionFailed {
            operation_id: CompactionOperationId::new("atomic-proactive-admission"),
            error: "foreground-only".into(),
        },
    ] {
        assert!(matches!(
            store.append_event(envelope(&conversation, "invalid-terminal", None, event)),
            Err(ConversationStoreError::InvalidReference(_))
        ));
    }

    let events = store.read_events(None, 8).unwrap().events;
    assert_eq!(events, vec![first, second]);
    assert_eq!(
        store
            .latest_compaction_operations(i64::MAX as u64)
            .unwrap()
            .len(),
        1
    );
}

#[test]
fn compaction_progress_requires_open_owner_strict_sequence_and_bounded_ranges() {
    use rustx_types::model::auxiliary::{AuxiliarySourceRange, AuxiliarySourceRole};
    use rustx_types::runtime::identity::CompactionOperationId;
    let store = store();
    let conversation = store.conversation_id().clone();
    let operation = CompactionOperationId::new("progress-test");
    let range = AuxiliarySourceRange {
        projection_index: 0,
        role: AuxiliarySourceRole::User,
        byte_start: 0,
        byte_end: 1,
    };
    let chunk = |count, ranges: Vec<_>| RuntimeEvent::CompactionChunkAccepted {
        operation_id: operation.clone(),
        accepted_fragments: count,
        source_manifest: rustx_types::model::auxiliary::AuxiliarySourceManifest::new(&ranges)
            .unwrap(),
        generation: None,
    };
    assert!(
        store
            .append_event(envelope(
                &conversation,
                "orphan",
                None,
                chunk(1, vec![range.clone()])
            ))
            .is_err()
    );
    store
        .append_event(envelope(
            &conversation,
            "begin",
            None,
            RuntimeEvent::CompactionStarted {
                operation_id: operation.clone(),
                mode: rustx_types::context::operation::CompactionMode::Blocking,
            },
        ))
        .unwrap();
    assert!(
        store
            .append_event(envelope(
                &conversation,
                "jump",
                None,
                chunk(2, vec![range.clone()])
            ))
            .is_err()
    );
    assert!(rustx_types::model::auxiliary::AuxiliarySourceManifest::new(&[]).is_none());
    assert!(crate::auxiliary::validate_compaction_ranges(&vec![range.clone(); 33]).is_err());
    assert!(
        store
            .append_event(envelope(
                &conversation,
                "missing-generation",
                None,
                chunk(1, vec![range])
            ))
            .is_err()
    );
}

#[test]
fn background_terminal_publication_is_idempotent_and_terminal_unique() {
    let store = store();
    let conversation_id = store.conversation_id().clone();
    let execution_id = rustx_types::runtime::identity::ToolExecutionId::new(
        "exec_63093cff-69b8-7efb-82db-20a75f993612",
    );
    let message_id = MessageId::new("background-notification-1");
    let timestamp = Utc.with_ymd_and_hms(2026, 8, 7, 12, 0, 0).unwrap();
    let notification = UserMessageBlock {
        id: message_id.clone(),
        content: draft("background").content,
        source: UserSource::Runtime,
        kind: InboundKind::Message,
        timestamp: Some(timestamp),
    };
    let event = envelope(
        &conversation_id,
        "background-event-1",
        None,
        RuntimeEvent::BackgroundTerminalPublished {
            execution_id: execution_id.clone(),
            message_id: message_id.clone(),
            state: rustx_types::events::types::BackgroundTerminalState::Succeeded,
        },
    );
    let draft_for_store = || InboundDraft {
        message_id: Some(message_id.clone()),
        source: notification.source.clone(),
        kind: notification.kind.clone(),
        content: notification.content.clone(),
        timestamp,
        correlation: Some("background:execution-1".to_owned()),
    };
    let (accepted, persisted) = store
        .accept_inbound_with_event(draft_for_store(), event.clone(), None)
        .unwrap();
    assert!(!accepted.retried);
    assert_eq!(persisted.sequence, 1);

    let (retried, persisted_retry) = store
        .accept_inbound_with_event(draft_for_store(), event, None)
        .unwrap();
    assert!(retried.retried);
    assert_eq!(persisted_retry.sequence, persisted.sequence);

    let second_message_id = MessageId::new("background-notification-2");
    let second_event = envelope(
        &conversation_id,
        "background-event-2",
        None,
        RuntimeEvent::BackgroundTerminalPublished {
            execution_id,
            message_id: second_message_id.clone(),
            state: rustx_types::events::types::BackgroundTerminalState::Succeeded,
        },
    );
    let second_draft = InboundDraft {
        message_id: Some(second_message_id),
        source: UserSource::Runtime,
        kind: InboundKind::Message,
        content: vec![UserContentBlock::Text(TextBlock {
            text: "second".to_owned(),
        })],
        timestamp,
        correlation: Some("background:execution-2".to_owned()),
    };
    assert!(matches!(
        store.accept_inbound_with_event(second_draft, second_event, None),
        Err(ConversationStoreError::TerminalViolation(_))
    ));
    assert_eq!(store.load_pending().unwrap().len(), 1);
}

#[test]
fn agent_catalog_is_private_and_immutable_across_reopen() {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("conversation.sqlite");
    let id = ConversationId::generate();
    let store = SqliteConversationStore::open(id.clone(), &path).unwrap();
    store.initialize(&[]).unwrap();
    let catalog = r#"{"tools":[{"name":"echo"}]}"#;
    assert_eq!(store.agent_catalog("fixture").unwrap(), None);
    store
        .bind_agent_catalog("fixture".into(), catalog.into())
        .unwrap();
    drop(store);
    let reopened = SqliteConversationStore::open(id, &path).unwrap();
    assert!(
        reopened
            .bind_agent_catalog("fixture".into(), "{}".into())
            .is_err()
    );
    assert_eq!(
        reopened.agent_catalog("fixture").unwrap().as_deref(),
        Some(catalog)
    );
    assert_eq!(
        reopened.agent_catalog("plugin:other:fixture").unwrap(),
        None
    );
    assert_eq!(reopened.read_events(None, 10).unwrap().events, []);
}

#[test]
fn agent_authority_documents_reopen_from_private_capture_without_journal_secrets() {
    use rustx_types::runtime::identity::SubagentId;
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("conversation.sqlite");
    let id = ConversationId::generate();
    let child_id = ConversationId::generate();
    let agent_id = AgentId::new("private-agent");
    let store = SqliteConversationStore::open(id.clone(), &path).unwrap();
    store.initialize(&[]).unwrap();
    let event = envelope(
        &id,
        crate::subagent_facts::subagent_ownership_event_id(&SubagentId::for_conversation(&id, 1))
            .as_ref(),
        None,
        RuntimeEvent::SubagentOwnershipCommitted {
            parent_agent_id: AgentId::new("parent-agent"),
            subagent_id: SubagentId::for_conversation(&id, 1),
            child_agent_id: agent_id.clone(),
            child_conversation_id: child_id,
            admitted_authority: None,
            origin: rustx_types::runtime::subagent::AgentActivationOrigin::CreationTool {
                invocation_id: rustx_types::tools::types::ToolInvocationId::Agent {
                    call_id: ToolCallId::new("private-call"),
                },
            },
            agent: "explore".into(),
            definition_digest: "sha256:definition".into(),
            profile_digest: "sha256:profile".into(),
            task_name: Some(
                rustx_types::runtime::subagent::AgentTaskName::parse("explore_1").unwrap(),
            ),
            ownership: rustx_types::events::types::SubagentOwnershipKind::Normal,
            workspace: directory.path().to_path_buf(),
        },
    );
    let (event, authority) = admit_agent(event);
    store
        .append_agent_admission(event.clone(), &authority)
        .expect("ownership fact with private capture");
    assert!(
        store.append_agent_admission(event, &authority).is_err(),
        "duplicate admission rolls back"
    );
    let journal: String = store
        .lock()
        .unwrap()
        .query_row("SELECT event_json FROM entries", [], |row| row.get(0))
        .unwrap();
    for secret in ["private-literal", "captured-provider", "captured-source"] {
        assert!(
            !journal.contains(secret),
            "Event Journal contains private material"
        );
    }
    drop(store);
    let reopened = SqliteConversationStore::open(id, &path).unwrap();
    let restored = reopened.load_agent_authority(&agent_id).unwrap();
    assert_eq!(restored, authority);
    let events = reopened.read_events(None, 10).unwrap().events;
    assert!(
        matches!(&events[0].event, RuntimeEvent::SubagentOwnershipCommitted {
        admitted_authority: Some(reference), ..
    } if reference == &agent_id)
    );
    reopened
        .lock()
        .unwrap()
        .execute("DELETE FROM document_revisions WHERE kind='authority'", [])
        .unwrap();
    assert!(
        reopened.load_agent_authority(&agent_id).is_err(),
        "missing private capture must fail closed"
    );
}

#[test]
#[allow(clippy::too_many_lines)] // Real compaction, later Tool admission, and client admission.
fn resumed_agent_origin_survives_creation_call_compaction() {
    use rustx_types::runtime::identity::SubagentId;
    use rustx_types::runtime::subagent::AgentActivationOrigin;
    let store = store();
    let conversation = store.conversation_id().clone();
    let agent = AgentId::new("continuable-agent");
    let child = ConversationId::generate();
    let call_message = |message: &str, call: &str, name: &str| {
        MessageBlock::Assistant(AssistantMessageBlock {
            aborted: false,
            id: MessageId::new(message),
            content: vec![AssistantContentBlock::ToolCall(ToolCall {
                id: ToolCallId::new(call),
                tool_id: ToolId::new(name),
                name: name.into(),
                arguments: serde_json::json!({}),
                arguments_error: None,
            })],
        })
    };
    store
        .initialize(&[
            call_message("creation", "create-call", "subagent"),
            MessageBlock::Tool(ToolMessageBlock {
                id: MessageId::new("creation-result"),
                occurrence: rustx_types::message::types::ToolCallOccurrenceRef::new(
                    MessageId::new("creation"),
                    ContentBlockIndex::new(0),
                ),
                tool_call_id: ToolCallId::new("create-call"),
                tool_id: ToolId::new("subagent"),
                result: ToolExecutionResult {
                    todo_effects: Vec::new(),
                    deliveries: vec![],
                    status: ToolExecutionStatus::Success,
                    content: vec![],
                    duration_ms: 1,
                    exit_code: None,
                    artifacts: vec![],
                    truncation: None,
                    workflow: None,
                    managed_output: None,
                }
                .into(),
            }),
        ])
        .unwrap();
    let admission = |sequence, origin| {
        let activation = SubagentId::for_conversation(&conversation, sequence);
        envelope(
            &conversation,
            crate::subagent_facts::subagent_ownership_event_id(&activation).as_ref(),
            None,
            RuntimeEvent::SubagentOwnershipCommitted {
                parent_agent_id: AgentId::new("parent"),
                subagent_id: activation,
                child_agent_id: agent.clone(),
                child_conversation_id: child.clone(),
                admitted_authority: None,
                origin,
                agent: "explore".into(),
                definition_digest: "sha256:definition".into(),
                profile_digest: "sha256:profile".into(),
                task_name: Some(
                    rustx_types::runtime::subagent::AgentTaskName::parse("explore_1").unwrap(),
                ),
                ownership: rustx_types::events::types::SubagentOwnershipKind::Normal,
                workspace: std::path::PathBuf::from("/shared-workspace"),
            },
        )
    };
    let (creation, authority) = admit_agent(admission(
        1,
        AgentActivationOrigin::CreationTool {
            invocation_id: rustx_types::tools::types::ToolInvocationId::Agent {
                call_id: ToolCallId::new("create-call"),
            },
        },
    ));
    store.append_agent_admission(creation, &authority).unwrap();
    let settle = |sequence| {
        let (notice, report, event) = success_publication(
            &store,
            &SubagentId::for_conversation(&conversation, sequence),
            &agent,
            "done",
        );
        store
            .accept_subagent_terminal(Some(notice), report, event)
            .unwrap();
    };
    settle(1);
    store
        .commit_projection(crate::sqlite::test_support::checkpoint_commit_fixture(
            &store,
            crate::sqlite::test_support::checkpoint_fixture(
                &store,
                "creation-checkpoint",
                2,
                "creation retired",
            ),
            None,
        ))
        .unwrap();
    assert!(
        !store
            .load_head()
            .unwrap()
            .active_message_ids
            .contains(&MessageId::new("creation"))
    );
    store
        .append_canonical(&call_message("followup", "message-call", "send_message"))
        .unwrap();
    let resume = |sequence, origin: AgentActivationOrigin| {
        store
            .append_event(crate::subagent_facts::admission_event(
                &conversation,
                &agent,
                &SubagentId::for_conversation(&conversation, sequence),
                &origin,
                rustx_types::events::types::AgentActivationAdmissionPhase::Reserved,
                Utc::now(),
            ))
            .unwrap();
        store.append_event(admission(sequence, origin)).unwrap();
    };
    resume(
        2,
        AgentActivationOrigin::MessageTool {
            invocation_id: rustx_types::tools::types::ToolInvocationId::Agent {
                call_id: ToolCallId::new("message-call"),
            },
        },
    );
    settle(2);
    resume(3, AgentActivationOrigin::ClientControl);
    let origins = store
        .read_events(None, 100)
        .unwrap()
        .events
        .into_iter()
        .filter_map(|event| match event.event {
            RuntimeEvent::SubagentOwnershipCommitted {
                child_agent_id,
                child_conversation_id,
                origin,
                ..
            } => {
                assert_eq!(child_agent_id, agent);
                assert_eq!(child_conversation_id, child);
                Some(origin)
            }
            _ => None,
        })
        .collect::<Vec<_>>();
    assert_eq!(
        origins,
        vec![
            AgentActivationOrigin::CreationTool {
                invocation_id: rustx_types::tools::types::ToolInvocationId::Agent {
                    call_id: ToolCallId::new("create-call")
                }
            },
            AgentActivationOrigin::MessageTool {
                invocation_id: rustx_types::tools::types::ToolInvocationId::Agent {
                    call_id: ToolCallId::new("message-call")
                }
            },
            AgentActivationOrigin::ClientControl,
        ]
    );
    assert!(store.load_agent_authority(&agent).is_ok());
}

/// A normal subagent terminal publication commits through
/// `accept_subagent_terminal` — the one durable authority for
/// `SubagentTerminalPublished` (Issue #192). The retry of a notice-free
/// non-success publication is an idempotent no-op, a semantically
/// different retry of the same child conflicts deterministically, and
/// the obsolete generic `accept_inbound_with_event` path rejects the
/// payload so it can never bypass the terminal-publication contract.
#[test]
#[allow(clippy::too_many_lines)]
fn subagent_terminal_publication_is_idempotent_and_terminal_unique() {
    let store = store();
    let conversation_id = store.conversation_id().clone();
    let subagent_id =
        rustx_types::runtime::identity::SubagentId::for_conversation(&conversation_id, 1);
    let child_agent_id =
        rustx_types::runtime::identity::AgentId::new(format!("agent-{subagent_id}"));
    own_normal_subagent(&store, &subagent_id, &child_agent_id);

    // A failed terminal: one runtime-authored message, no notice.
    let (report, event) = non_success_publication(
        &store,
        &subagent_id,
        &child_agent_id,
        SubagentTerminalState::Failed,
        "subagent failed: boom",
    );

    // The obsolete generic path can no longer publish a normal subagent
    // terminal fact — for either a success-shaped or a failure-shaped
    // payload.
    assert!(matches!(
        store.accept_inbound_with_event(report.clone(), event.clone(), None),
        Err(ConversationStoreError::InvalidReference(_))
    ));
    assert_eq!(
        store.load_pending().unwrap().len(),
        0,
        "the rejected generic transition accepted nothing"
    );

    let (notice, accepted, persisted) = store
        .accept_subagent_terminal(None, report.clone(), event.clone())
        .unwrap();
    assert!(
        notice.is_none(),
        "a non-success terminal carries no successful-terminal notice"
    );
    assert!(!accepted.retried);
    assert_eq!(persisted.sequence, 2, "the ownership commit is sequence 1");

    // The notice-free retry is an idempotent no-op.
    let (notice, retried, persisted_retry) = store
        .accept_subagent_terminal(None, report.clone(), event.clone())
        .unwrap();
    assert!(notice.is_none());
    assert!(retried.retried);
    assert_eq!(persisted_retry.sequence, persisted.sequence);

    // A semantically different retry of the same child's terminal —
    // same canonical identities, changed content — is a deterministic
    // conflict, never a second publication.
    let (conflicting_report, _) = non_success_publication(
        &store,
        &subagent_id,
        &child_agent_id,
        SubagentTerminalState::Failed,
        "a different diagnostic",
    );
    assert!(matches!(
        store.accept_subagent_terminal(None, conflicting_report, event),
        Err(ConversationStoreError::CorrelationConflict { .. })
    ));
    assert_eq!(store.load_pending().unwrap().len(), 1, "exactly once");

    // Provenance: a failed terminal must be Runtime-authored — an
    // Agent-authored one is rejected before anything is accepted.
    let other = rustx_types::runtime::identity::SubagentId::for_conversation(&conversation_id, 2);
    let other_child = rustx_types::runtime::identity::AgentId::new("agent-other");
    own_normal_subagent(&store, &other, &other_child);
    let (mut wrong_report, wrong_event) = non_success_publication(
        &store,
        &other,
        &other_child,
        SubagentTerminalState::Failed,
        "subagent failed: boom",
    );
    wrong_report.source = UserSource::Agent {
        agent_id: other_child,
    };
    assert!(matches!(
        store.accept_subagent_terminal(None, wrong_report, wrong_event),
        Err(ConversationStoreError::InvalidReference(_))
    ));
    assert_eq!(store.load_pending().unwrap().len(), 1);
}

/// The Issue #192 pair publication: a successful terminal commits the
/// runtime-authored terminal notice (the parent-model execution
/// correlation) and the child-authored report in one transaction —
/// notice first, report (the terminal result) last, the event
/// committed once.
#[test]
#[allow(clippy::too_many_lines)]
fn subagent_terminal_pair_publication_is_atomic_idempotent_and_ordered() {
    let store = store();
    let conversation_id = store.conversation_id().clone();
    let subagent_id =
        rustx_types::runtime::identity::SubagentId::for_conversation(&conversation_id, 1);
    let child_agent_id =
        rustx_types::runtime::identity::AgentId::new(format!("agent-{subagent_id}"));
    own_normal_subagent(&store, &subagent_id, &child_agent_id);
    let notice_id = crate::subagent_facts::terminal_notice_message_id(&subagent_id);
    let report_id = crate::subagent_facts::terminal_message_id(&subagent_id);
    let (notice, report, event) =
        success_publication(&store, &subagent_id, &child_agent_id, "the final report");

    let (notice, report, persisted) = store
        .accept_subagent_terminal(Some(notice), report, event)
        .unwrap();
    let notice = notice.expect("the notice was accepted");
    assert!(!notice.retried && !report.retried);
    assert!(
        notice.sequence < report.sequence,
        "the notice is ordered strictly before the terminal report"
    );
    let pending = store.load_pending().unwrap();
    assert_eq!(pending.len(), 2);
    assert_eq!(pending[0].message.id, notice_id);
    assert_eq!(pending[1].message.id, report_id);
    let notice_text = match &pending[0].message.content[0] {
        UserContentBlock::Text(text) => text.text.clone(),
        other => panic!("the notice is text: {other:?}"),
    };
    assert!(
        notice_text.contains("Agent explore_1 activation a1")
            && !notice_text.contains(child_agent_id.as_str())
            && !notice_text.contains(subagent_id.as_str()),
        "the notice identifies the task and run without internal IDs: {notice_text}"
    );

    // The retry of the identical pair is an idempotent no-op on both
    // sides and never re-commits the event.
    let (notice, report, event) =
        success_publication(&store, &subagent_id, &child_agent_id, "the final report");
    let (notice_retry, report_retry, persisted_retry) = store
        .accept_subagent_terminal(Some(notice), report, event)
        .unwrap();
    assert!(notice_retry.expect("notice").retried);
    assert!(report_retry.retried);
    assert_eq!(persisted_retry.sequence, persisted.sequence);
    assert_eq!(store.load_pending().unwrap().len(), 2);

    // A notice that is not runtime-authored is rejected before anything
    // is accepted.
    let other = rustx_types::runtime::identity::SubagentId::for_conversation(&conversation_id, 2);
    let other_child = rustx_types::runtime::identity::AgentId::new("agent-other");
    own_normal_subagent(&store, &other, &other_child);
    let (mut child_authored_notice, other_report, other_event) =
        success_publication(&store, &other, &other_child, "the other report");
    child_authored_notice.source = UserSource::Agent {
        agent_id: other_child.clone(),
    };
    assert!(matches!(
        store.accept_subagent_terminal(
            Some(child_authored_notice),
            other_report.clone(),
            other_event.clone()
        ),
        Err(ConversationStoreError::InvalidReference(_))
    ));
    // A non-terminal event payload is rejected just as strictly.
    let wrong_event = envelope(
        &conversation_id,
        "not-a-terminal",
        None,
        RuntimeEvent::SubagentOwnershipCommitted {
            parent_agent_id: rustx_types::runtime::identity::AgentId::new("agent-parent"),
            admitted_authority: None,
            subagent_id: other.clone(),
            child_agent_id: other_child,
            child_conversation_id: crate::sqlite::test_support::child_conversation_id(
                other.as_str(),
            ),
            origin: rustx_types::runtime::subagent::AgentActivationOrigin::CreationTool {
                invocation_id: rustx_types::tools::types::ToolInvocationId::Agent {
                    call_id: ToolCallId::new("call-other"),
                },
            },
            agent: "explore".to_owned(),
            definition_digest: "sha256:definition".to_owned(),
            profile_digest: "sha256:profile".to_owned(),
            task_name: Some(
                rustx_types::runtime::subagent::AgentTaskName::parse("explore_1").unwrap(),
            ),
            ownership: rustx_types::events::types::SubagentOwnershipKind::Normal,
            workspace: std::path::PathBuf::from("/shared-workspace"),
        },
    );
    assert!(matches!(
        store.accept_subagent_terminal(None, other_report, wrong_event),
        Err(ConversationStoreError::InvalidReference(_))
    ));
    assert_eq!(
        store.load_pending().unwrap().len(),
        2,
        "rejections accept nothing"
    );
}

/// A durable failure between the pair's acceptances and the event commit
/// commits nothing: the bounded retry then publishes the pair and the
/// fact cleanly and exactly once.
#[test]
fn subagent_terminal_pair_publication_retries_atomically_after_a_fault() {
    let store = store();
    let conversation_id = store.conversation_id().clone();
    let subagent_id =
        rustx_types::runtime::identity::SubagentId::for_conversation(&conversation_id, 1);
    let child_agent_id =
        rustx_types::runtime::identity::AgentId::new(format!("agent-{subagent_id}"));
    own_normal_subagent(&store, &subagent_id, &child_agent_id);
    let publication =
        || success_publication(&store, &subagent_id, &child_agent_id, "the final report");

    store.arm_fail_event_times(1);
    let (notice, report, event) = publication();
    assert!(
        store
            .accept_subagent_terminal(Some(notice), report, event)
            .is_err(),
        "the injected journal fault fails the publication"
    );
    assert_eq!(
        store.load_pending().unwrap().len(),
        0,
        "the failed transaction committed neither the notice nor the report"
    );

    let (notice, report, event) = publication();
    let (notice, report, persisted) = store
        .accept_subagent_terminal(Some(notice), report, event)
        .expect("the bounded retry commits the pair");
    assert!(!notice.expect("notice").retried);
    assert!(!report.retried);
    assert_eq!(persisted.sequence, 2);
    assert_eq!(store.load_pending().unwrap().len(), 2);
}

/// The subagent terminal transition is semantically closed (Issue #192):
/// every combination of event, report, and notice that no legal runtime
/// decision sequence could produce is rejected deterministically, and a
/// rejection accepts nothing.
#[test]
#[allow(clippy::too_many_lines)]
fn subagent_terminal_transition_rejects_semantically_unreachable_states() {
    let store = store();
    let conversation_id = store.conversation_id().clone();
    let owned = |ordinal: u64| {
        let subagent_id =
            rustx_types::runtime::identity::SubagentId::for_conversation(&conversation_id, ordinal);
        let child_agent_id =
            rustx_types::runtime::identity::AgentId::new(format!("agent-{subagent_id}"));
        own_normal_subagent(&store, &subagent_id, &child_agent_id);
        (subagent_id, child_agent_id)
    };
    let reject = |result: Result<_, ConversationStoreError>, pending: usize| {
        assert!(
            matches!(result, Err(ConversationStoreError::InvalidReference(_))),
            "the unreachable state is rejected"
        );
        assert_eq!(
            store.load_pending().unwrap().len(),
            pending,
            "a rejection accepts nothing"
        );
    };

    // Both the source and exact inline bytes are part of the success receipt.
    let (subagent_id, child) = owned(30);
    let (notice, report, mut event) = success_publication(&store, &subagent_id, &child, "report");
    let RuntimeEvent::SubagentTerminalPublished {
        report: delivery, ..
    } = &mut event.event
    else {
        panic!("terminal event")
    };
    *delivery = None;
    reject(
        store.accept_subagent_terminal(Some(notice), report, event),
        0,
    );
    let (notice, report, mut event) = success_publication(&store, &subagent_id, &child, "report");
    let RuntimeEvent::SubagentTerminalPublished {
        report: Some(delivery),
        ..
    } = &mut event.event
    else {
        panic!("terminal event")
    };
    delivery.source.bytes += 1;
    reject(
        store.accept_subagent_terminal(Some(notice), report, event),
        0,
    );

    // A success without its runtime-authored terminal notice.
    let (subagent_id, child) = owned(1);
    let (_, report, event) = success_publication(&store, &subagent_id, &child, "report");
    reject(store.accept_subagent_terminal(None, report, event), 0);

    // A success whose notice names a different subagent.
    let (subagent_id, child) = owned(2);
    let (other_id, other_child) = owned(22);
    let (wrong_notice, _, _) = success_publication(&store, &other_id, &other_child, "other");
    let (_, report, event) = success_publication(&store, &subagent_id, &child, "report");
    reject(
        store.accept_subagent_terminal(Some(wrong_notice), report, event),
        0,
    );
    let _ = other_child;

    // A success with a non-canonical report message identity.
    let (subagent_id, child) = owned(3);
    let (notice, mut report, event) = success_publication(&store, &subagent_id, &child, "report");
    report.message_id = Some(MessageId::new("subagent-3-not-the-terminal"));
    reject(
        store.accept_subagent_terminal(Some(notice), report, event),
        0,
    );

    // A success with the wrong report producer correlation.
    let (subagent_id, child) = owned(4);
    let (notice, mut report, event) = success_publication(&store, &subagent_id, &child, "report");
    report.correlation = Some("subagent-terminal:someone-else".to_owned());
    reject(
        store.accept_subagent_terminal(Some(notice), report, event),
        0,
    );

    // A success whose notice carries the wrong producer correlation.
    let (subagent_id, child) = owned(5);
    let (mut notice, report, event) = success_publication(&store, &subagent_id, &child, "report");
    notice.correlation = Some("subagent-terminal-notice:someone-else".to_owned());
    reject(
        store.accept_subagent_terminal(Some(notice), report, event),
        0,
    );

    // A success whose notice has an invalid inbound kind.
    let (subagent_id, child) = owned(6);
    let (mut notice, report, event) = success_publication(&store, &subagent_id, &child, "report");
    notice.kind =
        InboundKind::Context(rustx_types::message::types::ContextKind::RuntimeToolObservation);
    reject(
        store.accept_subagent_terminal(Some(notice), report, event),
        0,
    );

    // A terminal event referencing the wrong report message.
    let (subagent_id, child) = owned(7);
    let (notice, report, mut event) = success_publication(&store, &subagent_id, &child, "report");
    let RuntimeEvent::SubagentTerminalPublished { message_id, .. } = &mut event.event else {
        panic!("terminal event");
    };
    *message_id = MessageId::new("some-other-message");
    reject(
        store.accept_subagent_terminal(Some(notice), report, event),
        0,
    );

    // A non-success terminal must not carry the successful-terminal
    // notice.
    for (ordinal, state) in [
        (9, SubagentTerminalState::Failed),
        (10, SubagentTerminalState::Cancelled),
        (11, SubagentTerminalState::Interrupted),
    ] {
        let (subagent_id, child) = owned(ordinal);
        let (report, event) =
            non_success_publication(&store, &subagent_id, &child, state, "runtime terminal");
        let notice = crate::subagent_facts::terminal_notice(
            &rustx_types::runtime::subagent::AgentTaskName::parse("explore_1").unwrap(),
            store.conversation_id(),
            &subagent_id,
            &rustx_types::runtime::subagent::SubagentName::parse("explore")
                .expect("canonical name"),
            None,
            Utc.with_ymd_and_hms(2026, 8, 7, 12, 0, 0).unwrap(),
        );
        reject(
            store.accept_subagent_terminal(Some(notice), report, event),
            0,
        );
    }

    // A non-canonical event identity.
    let (subagent_id, child) = owned(12);
    let (notice, report, mut event) = success_publication(&store, &subagent_id, &child, "report");
    event.event_id = EventId::new("not-the-canonical-terminal-event");
    reject(
        store.accept_subagent_terminal(Some(notice), report, event),
        0,
    );

    // An attempt/turn envelope is not a publication fact's shape.
    let (subagent_id, child) = owned(13);
    let (notice, report, mut event) = success_publication(&store, &subagent_id, &child, "report");
    event.attempt_id = Some(AttemptId::new("attempt-13"));
    reject(
        store.accept_subagent_terminal(Some(notice), report, event),
        0,
    );
}

/// The notice/report pair is one atomic publication: a retry that finds
/// exactly one side already durable — a state only a bypass could reach —
/// is rejected, and the ambiguous conflicting retry of the same
/// correlation is a deterministic conflict.
#[test]
fn subagent_terminal_pair_retry_must_be_unambiguous() {
    let store = store();
    let conversation_id = store.conversation_id().clone();

    // Only the notice side is durable (committed through the plain
    // acceptance seam): the pair retry must not complete.
    let subagent_id =
        rustx_types::runtime::identity::SubagentId::for_conversation(&conversation_id, 1);
    let child_agent_id =
        rustx_types::runtime::identity::AgentId::new(format!("agent-{subagent_id}"));
    own_normal_subagent(&store, &subagent_id, &child_agent_id);
    let (notice, report, event) =
        success_publication(&store, &subagent_id, &child_agent_id, "report");
    store.accept_inbound(notice.clone()).expect("notice alone");
    assert!(matches!(
        store.accept_subagent_terminal(Some(notice), report, event),
        Err(ConversationStoreError::InvalidReference(_))
    ));
    assert_eq!(
        store.load_pending().unwrap().len(),
        1,
        "the mismatched pair retry accepted nothing further"
    );

    // Only the report side is durable: symmetric rejection.
    let subagent_id =
        rustx_types::runtime::identity::SubagentId::for_conversation(&conversation_id, 2);
    let child_agent_id =
        rustx_types::runtime::identity::AgentId::new(format!("agent-{subagent_id}"));
    own_normal_subagent(&store, &subagent_id, &child_agent_id);
    let (notice, report, event) =
        success_publication(&store, &subagent_id, &child_agent_id, "report");
    store.accept_inbound(report.clone()).expect("report alone");
    assert!(matches!(
        store.accept_subagent_terminal(Some(notice), report, event),
        Err(ConversationStoreError::InvalidReference(_))
    ));
    assert_eq!(store.load_pending().unwrap().len(), 2);

    // A committed pair retried with the same correlations but changed
    // content is a deterministic correlation conflict.
    let subagent_id =
        rustx_types::runtime::identity::SubagentId::for_conversation(&conversation_id, 3);
    let child_agent_id =
        rustx_types::runtime::identity::AgentId::new(format!("agent-{subagent_id}"));
    own_normal_subagent(&store, &subagent_id, &child_agent_id);
    let (notice, report, event) =
        success_publication(&store, &subagent_id, &child_agent_id, "report");
    store
        .accept_subagent_terminal(Some(notice), report, event)
        .expect("pair commits");
    let (notice, mut report, event) =
        success_publication(&store, &subagent_id, &child_agent_id, "report");
    report.content = vec![UserContentBlock::Text(TextBlock {
        text: "a conflicting report body".to_owned(),
    })];
    assert!(matches!(
        store.accept_subagent_terminal(Some(notice), report, event),
        Err(ConversationStoreError::InvalidReference(_))
    ));
    let (notice, report, event) = success_publication(
        &store,
        &subagent_id,
        &child_agent_id,
        "a conflicting report body",
    );
    assert!(matches!(
        store.accept_subagent_terminal(Some(notice), report, event),
        Err(ConversationStoreError::CorrelationConflict { .. })
    ));
    assert_eq!(store.load_pending().unwrap().len(), 4, "exactly once");
}

#[test]
fn workflow_ownership_requires_matching_kind_origin_and_parent_conversation() {
    use rustx_types::events::types::SubagentOwnershipKind;
    use rustx_types::runtime::subagent::AgentActivationOrigin;
    for case in [
        "foreign_run",
        "foreign_envelope",
        "ordinary_origin",
        "normal_kind",
    ] {
        let (source, terminal, output) = workflow_terminal_fixture(
            &rustx_types::runtime::workflow::test_instance("review_pr", "review"),
            false,
        );
        let target = store();
        let mut ownership = source.read_events(None, 10).unwrap().events[0].clone();
        ownership.sequence = 0;
        assert_eq!(&ownership.conversation_id, target.conversation_id());
        let mut invalid = ownership.clone();
        let RuntimeEvent::SubagentOwnershipCommitted {
            origin,
            ownership: kind,
            child_agent_id,
            ..
        } = &mut invalid.event
        else {
            unreachable!()
        };
        let child = child_agent_id.clone();
        match case {
            "foreign_run" | "foreign_envelope" => {
                let AgentActivationOrigin::Workflow { node_id } = origin else {
                    unreachable!()
                };
                node_id.block.run.conversation_id = ConversationId::generate();
                if case == "foreign_envelope" {
                    invalid.conversation_id = node_id.block.run.conversation_id.clone();
                }
            }
            "ordinary_origin" => *origin = AgentActivationOrigin::ClientControl,
            "normal_kind" => *kind = SubagentOwnershipKind::Normal,
            _ => unreachable!(),
        }
        let result = if case == "normal_kind" {
            // Supply legitimate private authority so this tests the kind/origin
            // boundary, not an unrelated missing-authority rejection.
            let (event, authority) = admit_agent(invalid);
            target.append_agent_admission(event, &authority)
        } else {
            target.append_event(invalid)
        };
        if case == "foreign_envelope" {
            assert!(
                matches!(
                    result,
                    Err(ConversationStoreError::ConversationIdMismatch { .. })
                ),
                "{case}: {result:?}"
            );
        } else {
            assert!(
                matches!(result, Err(ConversationStoreError::InvalidReference(_))),
                "{case}: {result:?}"
            );
        }
        assert!(
            target.read_events(None, 10).unwrap().events.is_empty(),
            "{case}"
        );
        assert!(
            target.load_agent_authority(&child).is_err(),
            "no partial private authority: {case}"
        );
        let lifecycle_count: i64 = target
            .lock()
            .unwrap()
            .query_row(
                "SELECT COUNT(*) FROM entries WHERE terminal_key IS NOT NULL",
                [],
                |row| row.get(0),
            )
            .unwrap();
        assert_eq!(lifecycle_count, 0, "no partial lifecycle: {case}");
        // The same exact identity is still admissible after rejection.
        target.append_event(ownership).unwrap();
        let committed = target
            .commit_workflow_agent_terminal(terminal.clone(), output.clone())
            .unwrap();
        assert_eq!(
            target
                .commit_workflow_agent_terminal(terminal, output)
                .unwrap(),
            committed
        );
        assert_eq!(target.read_events(None, 10).unwrap().events.len(), 3);
    }
}

#[test]
fn programmatic_agent_ownership_requires_the_exact_committed_parent_occurrence() {
    use rustx_types::message::types::ToolCallOccurrenceRef;
    use rustx_types::runtime::identity::SubagentId;
    use rustx_types::runtime::subagent::{AgentActivationOrigin, SubagentName};
    use rustx_types::tools::types::ToolInvocationId;
    let (store, attempt, proposal, _) = original_tool_before_result();
    let activation = SubagentId::for_conversation(store.conversation_id(), 1);
    let child = ConversationId::generate();
    let origin = |attempt_id, block| AgentActivationOrigin::CreationTool {
        invocation_id: ToolInvocationId::Programmatic {
            attempt_id,
            parent: ToolCallOccurrenceRef::new(
                proposal.id().clone(),
                ContentBlockIndex::new(block),
            ),
            child_sequence: 7,
        },
    };
    let commit = |origin: &AgentActivationOrigin| {
        let (event, authority) = admit_agent(crate::subagent_facts::ownership_event(
            &AgentId::new("parent"),
            store.conversation_id(),
            &activation,
            &AgentId::new("child"),
            &child,
            Some(&rustx_types::runtime::subagent::AgentTaskName::parse("explore_1").unwrap()),
            origin,
            &SubagentName::parse("explore").unwrap(),
            "sha256:definition",
            "sha256:profile",
            rustx_types::events::types::SubagentOwnershipKind::Normal,
            std::path::Path::new("/shared-workspace"),
            Utc::now(),
        ));
        store.append_agent_admission(event, &authority)
    };
    for invalid in [
        origin(AttemptId::new("another-attempt"), 0),
        origin(attempt.clone(), 1),
    ] {
        assert!(matches!(
            commit(&invalid),
            Err(ConversationStoreError::InvalidReference(_))
        ));
    }
    let valid = origin(attempt, 0);
    assert!(valid.tool_call_id().is_none());
    commit(&valid).unwrap();
    assert!(store.read_events(None, 10).unwrap().events.iter().any(|event|
        matches!(&event.event, RuntimeEvent::SubagentOwnershipCommitted { origin, .. } if origin == &valid)
    ));
}

#[test]
fn normal_agent_creation_and_resume_ownership_keep_their_native_admission_paths() {
    let store = store();
    let first =
        rustx_types::runtime::identity::SubagentId::for_conversation(store.conversation_id(), 1);
    let second =
        rustx_types::runtime::identity::SubagentId::for_conversation(store.conversation_id(), 2);
    let child = AgentId::new("durable-ordinary-agent");
    own_normal_subagent(&store, &first, &child);
    let (notice, report, event) = success_publication(&store, &first, &child, "first result");
    store
        .accept_subagent_terminal(Some(notice), report, event)
        .unwrap();
    own_normal_subagent(&store, &second, &child);
    let (notice, report, event) = success_publication(&store, &second, &child, "resumed result");
    store
        .accept_subagent_terminal(Some(notice), report, event)
        .unwrap();
    assert!(store.load_agent_authority(&child).is_ok());
    let events = store.read_events(None, 10).unwrap().events;
    assert_eq!(
        events
            .iter()
            .filter(|event| matches!(event.event, RuntimeEvent::SubagentOwnershipCommitted { .. }))
            .count(),
        2
    );
    assert_eq!(
        events
            .iter()
            .filter(|event| matches!(
                event.event,
                RuntimeEvent::AgentActivationAdmission {
                    phase: rustx_types::events::types::AgentActivationAdmissionPhase::Reserved,
                    ..
                }
            ))
            .count(),
        1
    );
}

#[test]
fn workflow_agent_value_and_child_terminal_are_one_atomic_transition() {
    let (store, terminal, output) = workflow_terminal_fixture(
        &rustx_types::runtime::workflow::test_instance("review_pr", "review"),
        false,
    );
    let mut unproven = terminal.clone();
    if let RuntimeEvent::SubagentTerminalSettled {
        physical_settlement_proven,
        ..
    } = &mut unproven.event
    {
        *physical_settlement_proven = false;
    }
    assert!(
        matches!(
            store.commit_workflow_agent_terminal(unproven, output.clone()),
            Err(ConversationStoreError::InvalidReference(_))
        ),
        "a valid value cannot commit Workflow success without physical proof"
    );
    assert_eq!(store.read_events(None, 10).unwrap().events.len(), 1);

    // A fault after both event rows are staged must roll the pair back;
    // the ownership fact is the only durable state left.
    store.arm_fail_event_times(1);
    assert!(
        store
            .commit_workflow_agent_terminal(terminal.clone(), output.clone())
            .is_err()
    );
    assert_eq!(store.read_events(None, 10).unwrap().events.len(), 1);

    let committed = store
        .commit_workflow_agent_terminal(terminal.clone(), output.clone())
        .expect("compound Workflow terminal");
    assert_eq!(committed.0.sequence, 2);
    assert_eq!(committed.1.sequence, 3);
    assert_eq!(store.read_events(None, 10).unwrap().events.len(), 3);

    // An ambiguous/idempotent retry returns the same two durable facts and
    // cannot allocate another lifecycle terminal or value event.
    let retried = store
        .commit_workflow_agent_terminal(terminal, output)
        .expect("idempotent compound retry");
    assert_eq!(retried, committed);
    assert_eq!(store.read_events(None, 10).unwrap().events.len(), 3);
}

/// Every rejection leaves the exact committed prefix untouched; the valid
/// pair can then commit and retry, including repeated/nested instances.
#[test]
fn workflow_terminal_rejects_inconsistent_and_substituted_typed_identities() {
    use rustx_types::runtime::workflow::{WorkflowId, test_instance};
    for case in [
        "run_field",
        "workflow_field",
        "owned_run",
        "owned_node",
        "visit",
        "loop",
        "parallel",
    ] {
        let mut owned = test_instance("review_pr", "review");
        if case == "loop" {
            owned.block.definition.blocks = vec!["retry".into(), "body".into()];
            owned.block.invocations = vec![0, 1];
        } else if case == "parallel" {
            owned.block.definition.blocks = vec!["checks".into(), "left".into()];
            owned.block.invocations = vec![0, 0];
        }
        let (store, terminal, output) = workflow_terminal_fixture(&owned, false);
        let before = store.read_events(None, 100).unwrap().events;
        let mut invalid = output.clone();
        let RuntimeEvent::WorkflowAgentOutputCommitted {
            workflow_id,
            run_id,
            node_id,
            ..
        } = &mut invalid.event
        else {
            unreachable!()
        };
        match case {
            "run_field" => run_id.invocation += 1,
            "workflow_field" => *workflow_id = WorkflowId::parse("other_workflow").unwrap(),
            "owned_run" => {
                run_id.invocation += 1;
                node_id.block.run = run_id.clone();
            }
            "owned_node" => node_id.node = "another_node".into(),
            "visit" => node_id.visit += 1,
            "loop" => node_id.block.invocations[1] += 1,
            "parallel" => node_id.block.definition.blocks[1] = "right".into(),
            _ => unreachable!(),
        }
        assert!(
            matches!(
                store.commit_workflow_agent_terminal(terminal.clone(), invalid.clone()),
                Err(ConversationStoreError::InvalidReference(_))
            ),
            "{case}"
        );
        assert_eq!(
            store.read_events(None, 100).unwrap().events,
            before,
            "{case}"
        );
        let committed = store
            .commit_workflow_agent_terminal(terminal.clone(), output.clone())
            .unwrap();
        assert_eq!(
            store
                .commit_workflow_agent_terminal(terminal.clone(), output)
                .unwrap(),
            committed
        );
        let after = store.read_events(None, 100).unwrap().events;
        assert_eq!(after.len(), before.len() + 2);
        // The retry fast path must not bypass identity validation either.
        assert!(
            matches!(
                store.commit_workflow_agent_terminal(terminal, invalid),
                Err(ConversationStoreError::InvalidReference(_))
            ),
            "{case}"
        );
        assert_eq!(store.read_events(None, 100).unwrap().events, after);
    }
}

/// The frozen Session execution binding in an ownership fact is one
/// absolute directory; a relative binding is refused before any write.
#[test]
fn subagent_ownership_rejects_a_relative_session_workspace_binding() {
    let store = store();
    let conversation_id = store.conversation_id().clone();
    let subagent_id =
        rustx_types::runtime::identity::SubagentId::for_conversation(&conversation_id, 1);
    let workspace = std::path::PathBuf::from("relative/workspace");
    let error = store
        .append_event(envelope(
            &conversation_id,
            crate::subagent_facts::subagent_ownership_event_id(&subagent_id).as_ref(),
            None,
            RuntimeEvent::SubagentOwnershipCommitted {
                parent_agent_id: rustx_types::runtime::identity::AgentId::new("agent-parent"),
                admitted_authority: None,
                subagent_id: subagent_id.clone(),
                child_agent_id: AgentId::new(format!("agent-{subagent_id}")),
                child_conversation_id: crate::sqlite::test_support::child_conversation_id(
                    subagent_id.as_str(),
                ),
                origin: rustx_types::runtime::subagent::AgentActivationOrigin::CreationTool {
                    invocation_id: rustx_types::tools::types::ToolInvocationId::Agent {
                        call_id: rustx_types::runtime::identity::ToolCallId::new("call-sub"),
                    },
                },
                agent: "worker".to_owned(),
                definition_digest: "sha256:definition".to_owned(),
                profile_digest: "sha256:profile".to_owned(),
                task_name: Some(
                    rustx_types::runtime::subagent::AgentTaskName::parse("explore_1").unwrap(),
                ),
                ownership: rustx_types::events::types::SubagentOwnershipKind::Normal,
                workspace,
            },
        ))
        .expect_err("durable ownership must reject a relative workspace binding");
    assert!(matches!(error, ConversationStoreError::InvalidReference(_)));
    assert_eq!(
        store.read_events(None, 8).unwrap().events,
        [] as [rustx_types::events::types::RuntimeEventEnvelope; 0]
    );
}

/// The durable identity of a `SubagentOwnershipCommitted` fact is
/// canonical: the `EventId` must be the deterministic
/// `subagent-committed-event:{id}` derived from the very `SubagentId`
/// embedded in the payload. A mismatched pair is malformed and must
/// never enter durable authority — no Event Journal row and no
/// lifecycle opening.
#[test]
fn subagent_ownership_rejects_a_mismatched_event_identity() {
    let store = store();
    let conversation_id = store.conversation_id().clone();
    let s1 = rustx_types::runtime::identity::SubagentId::for_conversation(&conversation_id, 1);
    let s2 = rustx_types::runtime::identity::SubagentId::for_conversation(&conversation_id, 2);
    // The body names S1 but the EventId is the canonical identity of S2:
    // the pair must be rejected by the write-side validation.
    let malformed = envelope(
        &conversation_id,
        crate::subagent_facts::subagent_ownership_event_id(&s2).as_ref(),
        None,
        RuntimeEvent::SubagentOwnershipCommitted {
            parent_agent_id: rustx_types::runtime::identity::AgentId::new("agent-parent"),
            admitted_authority: None,
            subagent_id: s1.clone(),
            child_agent_id: AgentId::new("agent-a"),
            child_conversation_id: rustx_types::runtime::identity::ConversationId::new(
                "conv_4761f81f-3cff-7c88-84c5-21410a0b63f3",
            ),
            origin: rustx_types::runtime::subagent::AgentActivationOrigin::CreationTool {
                invocation_id: rustx_types::tools::types::ToolInvocationId::Agent {
                    call_id: rustx_types::runtime::identity::ToolCallId::new("call-a"),
                },
            },
            agent: "explore".to_owned(),
            definition_digest: "sha256:definition".to_owned(),
            profile_digest: "sha256:profile".to_owned(),
            task_name: Some(
                rustx_types::runtime::subagent::AgentTaskName::parse("explore_1").unwrap(),
            ),
            ownership: rustx_types::events::types::SubagentOwnershipKind::Normal,
            workspace: std::path::PathBuf::from("/shared-workspace"),
        },
    );
    let (malformed, authority) = admit_agent(malformed);
    assert!(matches!(
        store.append_agent_admission(malformed, &authority),
        Err(ConversationStoreError::InvalidReference(_))
    ));
    assert!(
        store
            .read_events(None, 64)
            .expect("events")
            .events
            .is_empty(),
        "no Event Journal row was committed"
    );
    // The correct canonical binding for the same body succeeds.
    let canonical = envelope(
        &conversation_id,
        crate::subagent_facts::subagent_ownership_event_id(&s1).as_ref(),
        None,
        RuntimeEvent::SubagentOwnershipCommitted {
            parent_agent_id: rustx_types::runtime::identity::AgentId::new("agent-parent"),
            admitted_authority: None,
            subagent_id: s1.clone(),
            child_agent_id: AgentId::new("agent-a"),
            child_conversation_id: rustx_types::runtime::identity::ConversationId::new(
                "conv_4761f81f-3cff-7c88-84c5-21410a0b63f3",
            ),
            origin: rustx_types::runtime::subagent::AgentActivationOrigin::CreationTool {
                invocation_id: rustx_types::tools::types::ToolInvocationId::Agent {
                    call_id: rustx_types::runtime::identity::ToolCallId::new("call-a"),
                },
            },
            agent: "explore".to_owned(),
            definition_digest: "sha256:definition".to_owned(),
            profile_digest: "sha256:profile".to_owned(),
            task_name: Some(
                rustx_types::runtime::subagent::AgentTaskName::parse("explore_1").unwrap(),
            ),
            ownership: rustx_types::events::types::SubagentOwnershipKind::Normal,
            workspace: std::path::PathBuf::from("/shared-workspace"),
        },
    );
    let (canonical, authority) = admit_agent(canonical);
    store
        .append_agent_admission(canonical, &authority)
        .expect("canonical binding succeeds");
}

/// Even when a malformed ownership fact exists (reachable only through
/// a raw database row, since the write path rejects it), the
/// deterministic terminal-provenance lookup defensively revalidates the
/// embedded `SubagentId` before trusting `child_agent_id`: the located
/// fact must actually belong to the requested child.
#[test]
fn subagent_terminal_provenance_revalidates_the_embedded_subagent_identity() {
    let store = store();
    store.initialize(&[]).expect("initialize");
    let conversation_id = store.conversation_id().clone();
    let s1 = rustx_types::runtime::identity::SubagentId::for_conversation(&conversation_id, 1);
    let s2 = rustx_types::runtime::identity::SubagentId::for_conversation(&conversation_id, 2);
    // Raw-insert a fact whose EventId is canonical for S1 but whose
    // embedded SubagentId is S2 — the state only a bypass of the write
    // path could produce.
    let malformed = envelope(
        &conversation_id,
        crate::subagent_facts::subagent_ownership_event_id(&s1).as_ref(),
        None,
        RuntimeEvent::SubagentOwnershipCommitted {
            parent_agent_id: rustx_types::runtime::identity::AgentId::new("agent-parent"),
            admitted_authority: None,
            subagent_id: s2.clone(),
            child_agent_id: AgentId::new("agent-b"),
            child_conversation_id: rustx_types::runtime::identity::ConversationId::new(
                "conv_027fd54f-460d-7e47-84f4-ffff3ee8af4a",
            ),
            origin: rustx_types::runtime::subagent::AgentActivationOrigin::CreationTool {
                invocation_id: rustx_types::tools::types::ToolInvocationId::Agent {
                    call_id: rustx_types::runtime::identity::ToolCallId::new("call-b"),
                },
            },
            agent: "explore".to_owned(),
            definition_digest: "sha256:definition".to_owned(),
            profile_digest: "sha256:profile".to_owned(),
            task_name: Some(
                rustx_types::runtime::subagent::AgentTaskName::parse("explore_1").unwrap(),
            ),
            ownership: rustx_types::events::types::SubagentOwnershipKind::Normal,
            workspace: std::path::PathBuf::from("/shared-workspace"),
        },
    );
    {
        let mut connection = store.lock().expect("store lock");
        let transaction = connection
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .expect("transaction");
        transaction
            .execute(
                "INSERT INTO entries(wire_sequence,event_id,wire_conversation_id,attempt_id,turn_id,event_json,event_timestamp,id,context,kind,at) VALUES(?1,?2,?3,NULL,NULL,?4,json_extract(?4,'$.timestamp'),(SELECT coalesce(max(position),0) FROM entries)+?1,0,'test_journal',0)",
                params![
                    1i64,
                    malformed.event_id.as_str(),
                    conversation_id.as_str(),
                    encode(&malformed, "raw subagent ownership").expect("encode")
                ],
            )
            .expect("raw ownership row");
        transaction
            .execute(
                "UPDATE conversations SET record=json_set(record,'$.event_seq',?1) WHERE rowid=1",
                [1i64],
            )
            .expect("bump event sequence");
        transaction.commit().expect("commit raw row");
    }

    // A terminal for S1 resolves the ownership fact by S1's canonical
    // EventId and must reject the embedded-S2 mismatch.
    let (notice, report, event) =
        success_publication(&store, &s1, &AgentId::new("agent-b"), "terminal");
    assert!(
        matches!(
            store.accept_subagent_terminal(Some(notice), report, event),
            Err(ConversationStoreError::InvalidReference(_))
        ),
        "the ownership fact located by S1's canonical EventId belongs to S2 and must be rejected"
    );
}

#[test]
#[allow(clippy::too_many_lines)]
fn event_journal_enforces_dependencies_order_and_terminal_absorption() {
    let store = store();
    let conversation_id = store.conversation_id().clone();
    let attempt_id = AttemptId::new("attempt-events");
    let started = store
        .append_event(envelope(
            &conversation_id,
            "attempt-started",
            Some(attempt_id.clone()),
            RuntimeEvent::AttemptStarted {
                attempt_id: attempt_id.clone(),
            },
        ))
        .unwrap();
    assert_eq!(started.sequence, 1);

    assert!(matches!(
        store.append_event(envelope(
            &conversation_id,
            "attempt-identity-conflict",
            Some(attempt_id.clone()),
            RuntimeEvent::AttemptStarted {
                attempt_id: AttemptId::new("different-attempt"),
            },
        )),
        Err(ConversationStoreError::InvalidReference(detail))
            if detail.contains("attempt identity")
    ));

    let mut turn_started = envelope(
        &conversation_id,
        "turn-started",
        Some(attempt_id.clone()),
        RuntimeEvent::TurnStarted,
    );
    turn_started.turn_id = Some(TurnId::new("turn-events"));
    assert_eq!(store.append_event(turn_started).unwrap().sequence, 2);

    let missing = envelope(
        &conversation_id,
        "missing-assistant",
        Some(attempt_id.clone()),
        RuntimeEvent::AssistantMessageCommitted {
            aborted: false,
            message_id: MessageId::new("assistant-missing"),
        },
    );
    assert!(matches!(
        store.append_event(missing),
        Err(ConversationStoreError::InvalidReference(_))
    ));

    let assistant = assistant_message("assistant-1", "provider body");
    let committed = store
        .append_canonical_with_event(
            &assistant,
            envelope(
                &conversation_id,
                "assistant-committed",
                Some(attempt_id.clone()),
                RuntimeEvent::AssistantMessageCommitted {
                    aborted: false,
                    message_id: MessageId::new("assistant-1"),
                },
            ),
        )
        .unwrap();
    assert_eq!(committed.0.sequence, 3);
    assert_eq!(store.load_canonical().unwrap().len(), 1);

    let mut turn_completed = envelope(
        &conversation_id,
        "turn-completed",
        Some(attempt_id.clone()),
        RuntimeEvent::TurnCompleted,
    );
    turn_completed.turn_id = Some(TurnId::new("turn-events"));
    assert_eq!(store.append_event(turn_completed).unwrap().sequence, 4);
    assert!(matches!(
        store.append_event({
            let mut duplicate = envelope(
                &conversation_id,
                "turn-terminal-duplicate",
                Some(attempt_id.clone()),
                RuntimeEvent::TurnCompleted,
            );
            duplicate.turn_id = Some(TurnId::new("turn-events"));
            duplicate
        }),
        Err(ConversationStoreError::TerminalViolation(_))
    ));
    assert!(matches!(
        store.append_event({
            let mut late = envelope(
                &conversation_id,
                "after-turn-terminal",
                Some(attempt_id.clone()),
                RuntimeEvent::ModelRetryScheduled {
                    failed_request_id: RequestId::new("request:attempt-events:turn-events:0"),
                    retry_number: 1,
                    retry_delay_ms: None,
                    recovery:
                        rustx_types::events::types::ModelRetryRecovery::ContextOverflowCompact,
                    retry_index: 1,
                    retry_max: 1,
                },
            );
            late.turn_id = Some(TurnId::new("turn-events"));
            late
        }),
        // The event is rejected at the new request-correlation boundary
        // before lifecycle absorption can be checked: this fixture has
        // no durable failed request with that identity.
        Err(ConversationStoreError::InvalidReference(_))
    ));

    let terminal = store
        .append_event(envelope(
            &conversation_id,
            "attempt-terminal",
            Some(attempt_id.clone()),
            RuntimeEvent::AttemptCompleted {
                attempt_id: attempt_id.clone(),
                finish_reason: ModelFinishReason::Stop,
            },
        ))
        .unwrap();
    assert_eq!(terminal.sequence, 5);
    assert!(matches!(
        store.append_event({
            let mut after = envelope(
                &conversation_id,
                "after-terminal",
                Some(attempt_id),
                RuntimeEvent::TurnCompleted,
            );
            after.turn_id = Some(TurnId::new("turn-events"));
            after
        }),
        Err(ConversationStoreError::TerminalViolation(_))
    ));

    store.arm_fail_event_times(1);
    assert!(
        store
            .append_event(envelope(
                &conversation_id,
                "standalone-event",
                None,
                RuntimeEvent::CompactionStarted {
                    operation_id: rustx_types::runtime::identity::CompactionOperationId::new(
                        "fixture-compaction"
                    ),
                    mode: rustx_types::context::operation::CompactionMode::Blocking,
                },
            ))
            .is_err()
    );
    let standalone = store
        .append_event(envelope(
            &conversation_id,
            "standalone-event",
            None,
            RuntimeEvent::CompactionStarted {
                operation_id: rustx_types::runtime::identity::CompactionOperationId::new(
                    "fixture-compaction",
                ),
                mode: rustx_types::context::operation::CompactionMode::Blocking,
            },
        ))
        .unwrap();
    assert_eq!(standalone.sequence, 6);
    assert!(
        store
            .append_event(envelope(
                &conversation_id,
                "standalone-event",
                None,
                RuntimeEvent::CompactionStarted {
                    operation_id: rustx_types::runtime::identity::CompactionOperationId::new(
                        "fixture-compaction"
                    ),
                    mode: rustx_types::context::operation::CompactionMode::Blocking,
                },
            ))
            .is_err()
    );
    let page = store.read_events(None, 2).unwrap();
    assert_eq!(page.events.len(), 2);
    assert_eq!(page.events[0].sequence, 1);
    assert_eq!(page.next_sequence, Some(2));
    let rest = store.read_events(page.next_sequence, 10).unwrap();
    assert_eq!(
        rest.events
            .iter()
            .map(|event| event.sequence)
            .collect::<Vec<_>>(),
        vec![3, 4, 5, 6]
    );
    let journal_json = serde_json::to_string(&rest.events).unwrap();
    assert!(!journal_json.contains("provider body"));
}

#[test]
fn journal_cut_observer_reports_commits_but_never_reads_or_rollbacks() {
    #[derive(Default)]
    struct Observer(Mutex<Vec<Option<u64>>>);
    impl crate::presentation::JournalObserver for Observer {
        fn committed(&self, through: Option<u64>) {
            self.0.lock().unwrap().push(through);
        }
    }
    let id = ConversationId::new("conv_2be184c1-ab11-725b-82c3-81daea936178");
    let store = SqliteConversationStore::in_memory(id.clone()).unwrap();
    let observer = Arc::new(Observer::default());
    assert_eq!(store.observe_journal(observer.clone()).unwrap(), 0);
    let mut event = envelope(
        &id,
        "committed",
        Some(AttemptId::new("attempt")),
        RuntimeEvent::TurnStarted,
    );
    event.turn_id = Some(TurnId::new("1"));
    let committed = store.append_event(event.clone()).unwrap();
    assert_eq!(*observer.0.lock().unwrap(), vec![Some(committed.sequence)]);
    assert!(store.append_event(event).is_err()); // Rejected duplicate is not a new cut.
    store.presentation_frontier().unwrap();
    store.load_head().unwrap();
    {
        let mut connection = store.lock().unwrap();
        let transaction = connection.transaction().unwrap();
        transaction
            .execute(
                "UPDATE conversations SET record=json_set(record,'$.event_seq',(record->>'$.event_seq') + 1) WHERE rowid=1",
                [],
            )
            .unwrap();
        transaction.rollback().unwrap();
    }
    assert_eq!(*observer.0.lock().unwrap(), vec![Some(committed.sequence)]);
    assert_eq!(
        journal_prefix(&store.lock().unwrap()).unwrap(),
        committed.sequence
    );
}

#[test]
fn t10_t19_large_native_terminal_remains_readable_alongside_its_witness() {
    let id = ConversationId::new("conv_2be184c1-ab11-725b-82c3-81daea936179");
    let store = SqliteConversationStore::in_memory(id.clone()).unwrap();
    let attempt = AttemptId::new("terminal-layout-failure");
    store
        .append_event(envelope(
            &id,
            "start",
            Some(attempt.clone()),
            RuntimeEvent::AttemptStarted {
                attempt_id: attempt.clone(),
            },
        ))
        .unwrap();
    let event = store
        .append_event(envelope(
            &id,
            "settled",
            Some(attempt.clone()),
            RuntimeEvent::AttemptFailed {
                attempt_id: attempt.clone(),
                error: rustx_types::events::types::AttemptFailure::Runtime {
                    error: rustx_types::runtime::types::RuntimeError::Internal {
                        message: "native diagnostic".repeat(10000),
                    },
                },
            },
        ))
        .unwrap();
    assert_eq!(event.sequence, 2);
    let witness = store.observation_event_witness(2, 2).unwrap().unwrap();
    assert_eq!(witness.event_kind, "attempt_failed");
    assert_eq!(witness.value["error"]["type"], "runtime");
    assert_eq!(witness.value["error"]["error"]["type"], "internal");
    assert!(witness.deferred);
    let diagnostic = store
        .event_value_read(
            2,
            2,
            &[
                "event".into(),
                "error".into(),
                "error".into(),
                "message".into(),
            ],
            0,
            65_536,
        )
        .unwrap();
    assert_eq!(
        diagnostic.readable_end,
        "native diagnostic".len() as u64 * 10_000 + 2
    );
    assert_eq!(diagnostic.next_offset, Some(65_536));
    let terminal = store.observation_attempt_summary(&attempt, 2).unwrap();
    assert_eq!(terminal.terminal_kind.as_deref(), Some("attempt_failed"));
    assert!(terminal.failure.is_some());
    assert_eq!(store.read_events(None, 32).unwrap().events.len(), 2);
}

#[test]
fn loop_lifecycle_facts_round_trip_without_executable_state() {
    use rustx_types::runtime::workflow::{
        WorkflowExecutionOutcome, WorkflowLoopExit, test_instance,
    };
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("loop-facts.sqlite");
    let conversation = ConversationId::new("conv_701197a0-a688-77da-8a0f-ce405d769eb8");
    let mut node = test_instance("feedback", "loop");
    node.block.run.conversation_id = conversation.clone();
    node.block.invocations = vec![0, 2];
    let mut body = node.block.clone();
    body.definition
        .blocks
        .extend(["loop".into(), "body".into()]);
    body.invocations.push(3);
    let facts = vec![
        RuntimeEvent::WorkflowLoopIterationAdmitted {
            node: node.clone(),
            body: body.clone(),
            iteration: 3,
        },
        RuntimeEvent::WorkflowLoopIterationSettled {
            node: node.clone(),
            body,
            iteration: 3,
            outcome: WorkflowExecutionOutcome::Completed,
        },
        RuntimeEvent::WorkflowLoopExited {
            node: node.clone(),
            iterations: 3,
            status: WorkflowLoopExit::LoopBreak,
        },
        RuntimeEvent::WorkflowLoopExited {
            node,
            iterations: 3,
            status: WorkflowLoopExit::LoopCompleted,
        },
    ];
    {
        let store = SqliteConversationStore::open(conversation.clone(), &path).unwrap();
        for (index, fact) in facts.iter().enumerate() {
            store
                .append_event(envelope(
                    &conversation,
                    &format!("loop-fact-{index}"),
                    None,
                    fact.clone(),
                ))
                .unwrap();
        }
    }
    let store = SqliteConversationStore::open(conversation, &path).unwrap();
    let read = store
        .read_events(None, 16)
        .unwrap()
        .events
        .into_iter()
        .map(|e| e.event)
        .collect::<Vec<_>>();
    assert_eq!(read, facts);
    assert_eq!(
        store.load_canonical().unwrap(),
        [] as [rustx_types::message::types::MessageBlock; 0]
    );
}

/// Both typed cancellation phases are durable canonical facts. They must
/// survive a close/reopen round trip without a compatibility default or
/// prose-based reconstruction.
#[test]
fn issue136_cancellation_phases_survive_durable_reload() {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("cancellation-phases.sqlite");
    let conversation_id = ConversationId::new("conv_d865e314-7198-7c52-8c86-68581b290333");
    let base = user_message("user-issue-136", "Run the tools");
    let assistant = MessageBlock::Assistant(AssistantMessageBlock {
        aborted: false,
        id: MessageId::new("assistant-issue-136"),
        content: vec![
            AssistantContentBlock::ToolCall(ToolCall {
                id: ToolCallId::new("call-before-start"),
                tool_id: ToolId::new("tool-before-start"),
                name: "before_start".to_owned(),
                arguments: serde_json::json!({}),
                arguments_error: None,
            }),
            AssistantContentBlock::ToolCall(ToolCall {
                id: ToolCallId::new("call-during-execution"),
                tool_id: ToolId::new("tool-during-execution"),
                name: "during_execution".to_owned(),
                arguments: serde_json::json!({}),
                arguments_error: None,
            }),
        ],
    });
    let cancelled = |index: u32,
                     message_id: &str,
                     call_id: &str,
                     tool_id: &str,
                     reason: CancellationReason,
                     phase: ToolCancellationPhase| {
        MessageBlock::Tool(ToolMessageBlock {
            occurrence: rustx_types::message::types::ToolCallOccurrenceRef::new(
                rustx_types::runtime::identity::MessageId::new("assistant-issue-136"),
                rustx_types::message::types::ContentBlockIndex::new(index),
            ),
            id: MessageId::new(message_id),
            tool_call_id: ToolCallId::new(call_id),
            tool_id: ToolId::new(tool_id),
            result: ToolExecutionResult {
                todo_effects: Vec::new(),
                deliveries: Vec::new(),
                status: ToolExecutionStatus::Cancelled { reason, phase },
                content: Vec::new(),
                duration_ms: 0,
                exit_code: None,
                artifacts: Vec::new(),
                truncation: None,
                workflow: None,
                managed_output: None,
            }
            .into(),
        })
    };
    let before_start = cancelled(
        0,
        "result-before-start",
        "call-before-start",
        "tool-before-start",
        CancellationReason::UserRequested,
        ToolCancellationPhase::BeforeStart,
    );
    let during_execution = cancelled(
        1,
        "result-during-execution",
        "call-during-execution",
        "tool-during-execution",
        CancellationReason::RuntimeShutdown,
        ToolCancellationPhase::DuringExecution,
    );
    let expected = vec![
        base.clone(),
        assistant.clone(),
        before_start.clone(),
        during_execution.clone(),
    ];

    {
        let store = SqliteConversationStore::open(conversation_id.clone(), &path).unwrap();
        store.initialize(std::slice::from_ref(&base)).unwrap();
        store.append_canonical(&assistant).unwrap();
        store
            .append_canonical_batch(&[before_start.clone(), during_execution.clone()])
            .unwrap();
        assert_eq!(store.load_canonical().unwrap(), expected);
    }

    let reopened = SqliteConversationStore::open(conversation_id, &path).unwrap();
    assert_eq!(reopened.load_canonical().unwrap(), expected);
}
