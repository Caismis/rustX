//! Shared SQLite store fixtures for the domain test modules.

use crate::model::snapshot::RequestSnapshot;
use crate::observation::EnvelopeNativeObservation;
use crate::sqlite::{LineageSeed, Session};

use crate::InboundDraft;
use crate::working_set::SurfaceOp;
use chrono::TimeZone;
use chrono::{DateTime, Utc};
use rustx_declarations::model::protocol::ModelProtocol;
use rustx_declarations::model::request_params::RequestParams;
use rustx_events::types::SubagentTerminalState;
use rustx_events::types::{RuntimeEvent, RuntimeEventEnvelope};
use rustx_identity::ToolId;
use rustx_identity::{AgentId, AttemptId, ConversationId, EventId, MessageId, ToolCallId, TurnId};
use rustx_model::capabilities::ModelCapabilities;
use rustx_model::capabilities::ModelCompat;
use rustx_model::context::contribution::ContributionStart;
use rustx_model::invocation_config::ModelInvocationConfig;
use rustx_model::snapshot::RequestIdentity;
use rustx_model::types::ModelRequest;
use rustx_transcript::context::assembly::ContextGeneration;
use rustx_transcript::message::content::TextBlock;
use rustx_transcript::message::types::ToolMessageBlock;
use rustx_transcript::message::types::{
    AgentStatusGenerationMetadata, AgentStatusModuleId, AssistantMessageBlock, ContextKind,
};
use rustx_transcript::message::types::{
    AssistantContentBlock, ContentBlockIndex, ContributionEmission, InboundKind, MessageBlock,
    UserContentBlock, UserMessageBlock, UserSource,
};
use rustx_transcript::model::finish::ModelFinishReason;
use rustx_transcript::runtime::types::{TokenMeasurement, TokenMeasurementSource};
use rustx_transcript::tools::types::{ToolCall, ToolExecutionResult, ToolExecutionStatus};
use std::path::Path;
use std::sync::Arc;

pub struct OccupancySourceFault {
    connection: rusqlite::Connection,
    seed: String,
}

impl OccupancySourceFault {
    #[must_use]
    pub fn new(path: &Path) -> Self {
        let connection = rusqlite::Connection::open(path).unwrap();
        let seed = connection
            .query_row(
                "SELECT record->'$.seed' FROM conversations WHERE rowid=1",
                [],
                |row| row.get(0),
            )
            .expect("the initialized conversation has a seed");
        assert_eq!(
            connection
                .execute(
                    "UPDATE conversations SET record=json_set(record,'$.seed',json_set(
                        json_patch(json_object('responses',0,'history_digest','','provenance_digest',''),
                            record->'$.seed'),
                        '$.occupancy_json',coalesce(record->'$.seed.occupancy_json',json('null')),
                        '$.occupancy_digest','')) WHERE rowid=1",
                    [],
                )
                .unwrap(),
            1
        );
        Self { connection, seed }
    }

    pub fn repair(&self) {
        assert_eq!(
            self.connection
                .execute(
                    "UPDATE conversations SET record=json_set(record,'$.seed',json(?1)) WHERE rowid=1",
                    [&self.seed],
                )
                .unwrap(),
            1
        );
    }
}

impl Drop for OccupancySourceFault {
    fn drop(&mut self) {
        self.repair();
    }
}

#[must_use]
pub fn draft(text: &str) -> InboundDraft {
    InboundDraft {
        message_id: None,
        source: UserSource::Human,
        kind: InboundKind::Message,
        content: vec![UserContentBlock::Text(TextBlock {
            text: text.to_owned(),
        })],
        timestamp: Utc.with_ymd_and_hms(2026, 8, 7, 12, 0, 0).unwrap(),
        correlation: None,
    }
}

#[must_use]
pub fn store() -> Session {
    Session::in_memory(ConversationId::new(
        "conv_36524fd8-f674-7fc2-8125-06d01fee0e18",
    ))
    .unwrap()
}

#[must_use]
pub fn user_message(id: &str, text: &str) -> MessageBlock {
    MessageBlock::User(UserMessageBlock {
        id: MessageId::new(id),
        content: vec![UserContentBlock::Text(TextBlock {
            text: text.to_owned(),
        })],
        source: UserSource::Human,
        kind: InboundKind::Message,
        timestamp: Some(Utc.with_ymd_and_hms(2026, 8, 7, 12, 0, 0).unwrap()),
    })
}

#[must_use]
pub fn request_context_message(id: &str, text: &str) -> MessageBlock {
    MessageBlock::User(UserMessageBlock {
        id: MessageId::new(id),
        content: vec![UserContentBlock::Text(TextBlock {
            text: text.to_owned(),
        })],
        source: UserSource::Runtime,
        kind: InboundKind::Context(ContextKind::RuntimeToolObservation),
        timestamp: None,
    })
}

#[must_use]
pub fn agent_status_message(
    id: &str,
    generated_at: DateTime<Utc>,
    modules: &[AgentStatusModuleId],
) -> MessageBlock {
    MessageBlock::User(UserMessageBlock {
        id: MessageId::new(id),
        content: vec![UserContentBlock::Text(TextBlock {
            text: "<system-reminder>bounded status</system-reminder>".to_owned(),
        })],
        source: UserSource::Runtime,
        kind: InboundKind::Context(ContextKind::AgentStatus(
            AgentStatusGenerationMetadata::new(generated_at, modules.to_vec())
                .expect("valid Agent Status metadata"),
        )),
        timestamp: None,
    })
}

#[must_use]
pub fn assistant_message(id: &str, text: &str) -> MessageBlock {
    MessageBlock::Assistant(AssistantMessageBlock {
        aborted: false,
        id: MessageId::new(id),
        content: vec![AssistantContentBlock::Text(TextBlock {
            text: text.to_owned(),
        })],
    })
}

#[must_use]
pub fn envelope(
    conversation_id: &ConversationId,
    event_id: &str,
    attempt_id: Option<AttemptId>,
    event: RuntimeEvent,
) -> RuntimeEventEnvelope {
    RuntimeEventEnvelope {
        tool_occurrence: None,
        observation: None,
        event_id: EventId::new(event_id),
        sequence: 0,
        conversation_id: conversation_id.clone(),
        attempt_id,
        turn_id: None,
        timestamp: Utc.with_ymd_and_hms(2026, 8, 7, 12, 0, 0).unwrap(),
        event,
    }
}

#[must_use]
pub fn invocation() -> ModelInvocationConfig {
    ModelInvocationConfig {
        replay_binding: Some("test-binding".into()),
        model: "model-before-restart".to_owned(),
        protocol: ModelProtocol::OpenAiChatCompletions,
        max_output_tokens: 128,
        request_params: RequestParams::new(),
        capabilities: ModelCapabilities::text_only(),
        compat: ModelCompat::default(),
    }
}

pub fn freeze_test_input(
    store: &Session,
    snapshot: &mut RequestSnapshot,
    context: &[MessageBlock],
) {
    let history = store.projected_history().unwrap();
    let mut messages = history.messages.to_vec();
    messages.extend(rustx_model::input::canonical_input(context));
    snapshot.history_cut = history.cut;
    snapshot
        .freeze_input(
            store.conversation_id(),
            &ModelRequest {
                prompt_fallback_authorization:
                    rustx_model::types::PromptFallbackAuthorization::default(),
                response_schema: None,
                response_byte_limit: None,
                continuation_source: None,
                images: rustx_model::images::ResolvedImages::new(),
                invocation: snapshot.invocation.clone(),
                messages: messages.into(),
                tools: snapshot.tool_definitions.clone(),
                effective_system_prompt: snapshot.effective_system_prompt.clone(),
                continuation: snapshot.continuation.clone(),
            },
        )
        .unwrap();
}

#[must_use]
pub fn test_request_snapshot(
    revision: crate::working_set::SurfaceRevision,
    invocation: ModelInvocationConfig,
) -> RequestSnapshot {
    RequestSnapshot::new(
        rustx_declarations::runtime::permission::mode::ExecutionPermissionMode::FullAccess,
        RequestIdentity {
            attempt_id: AttemptId::new("attempt-1"),
            turn: TurnId::new("1"),
            retry_number: 0,
        },
        rustx_model::context::resources::LedgerFrontier((revision).get()),
        "system frozen before restart".to_owned(),
        Vec::new(),
        rustx_identity::RuntimeResourceRevision::new(1),
        invocation,
        4096,
        None,
        Vec::new(),
        rustx_identity::CapabilityRevision::new(7),
        ContextGeneration {
            id: 9,
            contributors: Vec::new(),
        },
        None,
        Vec::new(),
    )
}

#[must_use]
pub fn progress_request_snapshot(
    attempt_id: &str,
    turn: &str,
    retry_number: u32,
    revision: crate::working_set::SurfaceRevision,
    request_context_ids: Vec<MessageId>,
) -> RequestSnapshot {
    RequestSnapshot::new(
        rustx_declarations::runtime::permission::mode::ExecutionPermissionMode::FullAccess,
        RequestIdentity {
            attempt_id: AttemptId::new(attempt_id),
            turn: TurnId::new(turn),
            retry_number,
        },
        rustx_model::context::resources::LedgerFrontier((revision).get()),
        "frozen".to_owned(),
        Vec::new(),
        rustx_identity::RuntimeResourceRevision::new(1),
        invocation(),
        1024,
        None,
        Vec::new(),
        rustx_identity::CapabilityRevision::new(1),
        ContextGeneration {
            id: 1,
            contributors: Vec::new(),
        },
        None,
        request_context_ids,
    )
}

#[must_use]
pub fn status_start_snapshot_for(
    attempt_id: &str,
    turn: &str,
    revision: crate::working_set::SurfaceRevision,
    message_id: MessageId,
    emissions: Vec<ContributionEmission>,
    request_context_ids: Vec<MessageId>,
) -> RequestSnapshot {
    let mut snapshot =
        progress_request_snapshot(attempt_id, turn, 0, revision, request_context_ids);
    let producer = rustx_identity::ContextContributorIdentity::Native(
        rustx_identity::NativeContextContributor::AgentStatus,
    );
    snapshot.context_generation.contributors.push(
        rustx_transcript::context::assembly::ContributorGeneration {
            identity: producer.clone(),
            attestation: None,
        },
    );
    for id in snapshot.request_context_ids.clone() {
        if id != message_id {
            test_bind_contribution(
                &mut snapshot,
                id,
                ContextKind::RuntimeToolObservation,
                vec![],
            );
        }
    }
    snapshot.contributions.push(ContributionStart {
        message_id,
        producer,
        metadata: ContextKind::AgentStatus(
            AgentStatusGenerationMetadata::new(
                Utc.with_ymd_and_hms(2026, 8, 27, 6, 0, 0).unwrap(),
                vec![AgentStatusModuleId::Todo],
            )
            .unwrap(),
        ),
        presentation: None,
        emissions,
        opportunities: rustx_model::context::contribution::ContributionOpportunities::default(),
        post_tool_batch_anchor: None,
    });
    snapshot
}

#[must_use]
pub fn context_start_snapshot(
    revision: crate::working_set::SurfaceRevision,
    request_context_ids: Vec<MessageId>,
) -> RequestSnapshot {
    let mut snapshot =
        progress_request_snapshot("attempt-1", "1", 0, revision, request_context_ids.clone());
    for message_id in request_context_ids {
        test_bind_contribution(
            &mut snapshot,
            message_id,
            ContextKind::RuntimeToolObservation,
            vec![],
        );
    }
    snapshot
}

pub fn test_bind_contribution(
    snapshot: &mut RequestSnapshot,
    message_id: MessageId,
    metadata: ContextKind,
    emissions: Vec<ContributionEmission>,
) {
    let producer = rustx_identity::ContextContributorIdentity::Native(
        metadata.native_contribution_owner().unwrap().0,
    );
    if !snapshot
        .context_generation
        .contributors
        .iter()
        .any(|entry| entry.identity == producer)
    {
        snapshot.context_generation.contributors.push(
            rustx_transcript::context::assembly::ContributorGeneration {
                identity: producer.clone(),
                attestation: None,
            },
        );
    }
    snapshot.contributions.push(ContributionStart {
        message_id,
        producer,
        metadata,
        presentation: None,
        emissions,
        opportunities: rustx_model::context::contribution::ContributionOpportunities::default(),
        post_tool_batch_anchor: None,
    });
}

#[must_use]
pub fn status_start_snapshot(
    revision: crate::working_set::SurfaceRevision,
    message_id: MessageId,
    emissions: Vec<ContributionEmission>,
) -> RequestSnapshot {
    status_start_snapshot_for(
        "attempt-1",
        "1",
        revision,
        message_id.clone(),
        emissions,
        vec![message_id],
    )
}

pub fn own_normal_subagent(
    store: &Session,
    subagent_id: &rustx_identity::SubagentId,
    child_agent_id: &AgentId,
) {
    own_normal_subagent_with_workspace(
        store,
        subagent_id,
        child_agent_id,
        std::path::PathBuf::from("/shared-workspace"),
    );
}

#[must_use]
pub fn test_task_name() -> rustx_events::runtime::subagent::AgentTaskName {
    rustx_events::runtime::subagent::AgentTaskName::parse("explore_1").expect("canonical task name")
}

pub fn own_normal_subagent_with_workspace(
    store: &Session,
    subagent_id: &rustx_identity::SubagentId,
    child_agent_id: &AgentId,
    workspace: std::path::PathBuf,
) {
    own_named_subagent(
        store,
        subagent_id,
        child_agent_id,
        workspace,
        test_task_name(),
    );
}

pub fn own_named_subagent(
    store: &Session,
    subagent_id: &rustx_identity::SubagentId,
    child_agent_id: &AgentId,
    workspace: std::path::PathBuf,
    name: rustx_events::runtime::subagent::AgentTaskName,
) {
    let mut event = envelope(
        store.conversation_id(),
        crate::subagent_facts::subagent_ownership_event_id(subagent_id).as_ref(),
        None,
        RuntimeEvent::SubagentOwnershipCommitted {
            parent_agent_id: rustx_identity::AgentId::new("agent-parent"),
            admitted_authority: None,
            expires_at: chrono::Utc::now() + chrono::TimeDelta::hours(1),
            subagent_id: subagent_id.clone(),
            child_agent_id: child_agent_id.clone(),
            child_conversation_id: child_conversation_id(subagent_id.as_str()),
            task_name: Some(name),
            origin: rustx_events::runtime::subagent::AgentActivationOrigin::CreationTool {
                delivery: None,
                invocation_id: rustx_transcript::tools::types::ToolInvocationId::Agent {
                    call_id: ToolCallId::new("call-sub"),
                },
            },
            agent: "explore".to_owned(),
            definition_digest: "sha256:definition".to_owned(),
            profile_digest: "sha256:profile".to_owned(),
            ownership: rustx_events::types::SubagentOwnershipKind::Normal,
            workspace,
        },
    );
    if store.load_agent_authority(child_agent_id).is_ok() {
        let RuntimeEvent::SubagentOwnershipCommitted { origin, .. } = &event.event else {
            unreachable!("ownership fixture")
        };
        store
            .append_fixture_event(crate::subagent_facts::admission_event(
                store.conversation_id(),
                child_agent_id,
                subagent_id,
                origin,
                rustx_events::types::AgentActivationAdmissionPhase::Reserved,
                Utc::now(),
            ))
            .unwrap();
        store
            .append_fixture_event(event)
            .expect("resumed ownership fact");
    } else {
        let authority = admit_authority_doc();
        if let RuntimeEvent::SubagentOwnershipCommitted {
            admitted_authority,
            child_agent_id,
            ..
        } = &mut event.event
        {
            *admitted_authority = Some(child_agent_id.clone());
        }
        store
            .admit_agent_fixture(event, &authority)
            .expect("ownership fact");
    }
}

pub fn success_publication(
    store: &Session,
    subagent_id: &rustx_identity::SubagentId,
    child_agent_id: &AgentId,
    report_text: &str,
) -> (InboundDraft, RuntimeEventEnvelope) {
    let timestamp = Utc.with_ymd_and_hms(2026, 8, 7, 12, 0, 0).unwrap();
    crate::subagent_facts::terminal_publication(
        store.conversation_id(),
        subagent_id,
        child_agent_id,
        SubagentTerminalState::Succeeded,
        vec![UserContentBlock::Text(TextBlock {
            text: report_text.to_owned(),
        })],
        Some(rustx_events::runtime::subagent::ChildReport {
            source: rustx_events::runtime::subagent::ChildReportSource::new(
                rustx_identity::AttemptId::new("attempt"),
                MessageId::new("assistant"),
                report_text,
            ),
            archive: None,
        }),
        true,
        timestamp,
    )
}

pub fn non_success_publication(
    store: &Session,
    subagent_id: &rustx_identity::SubagentId,
    child_agent_id: &AgentId,
    state: SubagentTerminalState,
    text: &str,
) -> (InboundDraft, RuntimeEventEnvelope) {
    crate::subagent_facts::terminal_publication(
        store.conversation_id(),
        subagent_id,
        child_agent_id,
        state,
        vec![UserContentBlock::Text(TextBlock {
            text: text.to_owned(),
        })],
        None,
        true,
        Utc.with_ymd_and_hms(2026, 8, 7, 12, 0, 0).unwrap(),
    )
}

#[must_use]
pub fn workflow_terminal_fixture(
    node_instance: &rustx_transcript::runtime::workflow::WorkflowNodeInstance,
    normal: bool,
) -> (Session, RuntimeEventEnvelope, RuntimeEventEnvelope) {
    let store = store();
    let conversation_id = store.conversation_id().clone();
    let mut node_instance = node_instance.clone();
    node_instance.block.run.conversation_id = conversation_id.clone();
    let subagent_id = rustx_identity::SubagentId::for_conversation(&conversation_id, 1);
    let child_agent_id = AgentId::new(format!("agent-{subagent_id}"));
    let timestamp = Utc.with_ymd_and_hms(2026, 8, 31, 12, 0, 0).unwrap();
    if normal {
        own_normal_subagent(&store, &subagent_id, &child_agent_id);
    } else {
        store
            .append_fixture_event(envelope(
                &conversation_id,
                crate::subagent_facts::subagent_ownership_event_id(&subagent_id).as_ref(),
                None,
                RuntimeEvent::SubagentOwnershipCommitted {
                    parent_agent_id: rustx_identity::AgentId::new("agent-parent"),
                    admitted_authority: None,
                    expires_at: chrono::Utc::now() + chrono::TimeDelta::hours(1),
                    subagent_id: subagent_id.clone(),
                    child_agent_id: child_agent_id.clone(),
                    child_conversation_id: child_conversation_id(subagent_id.as_str()),
                    task_name: None,
                    origin: rustx_events::runtime::subagent::AgentActivationOrigin::Workflow {
                        node_id: Box::new(node_instance.clone()),
                    },
                    agent: "reviewer".to_owned(),
                    definition_digest: "sha256:definition".to_owned(),
                    profile_digest: "sha256:profile".to_owned(),
                    ownership: rustx_events::types::SubagentOwnershipKind::Workflow,
                    workspace: std::path::PathBuf::from("/shared-workspace"),
                },
            ))
            .expect("ownership fact");
    }

    let workflow_id = node_instance.block.definition.workflow_id.clone();
    let run_id = node_instance.block.run.clone();
    let terminal = crate::subagent_facts::terminal_settlement(
        &conversation_id,
        &subagent_id,
        &child_agent_id,
        rustx_events::types::SubagentTerminalState::Succeeded,
        true,
        timestamp,
    );
    let output = crate::subagent_facts::workflow_output_event(
        &conversation_id,
        &subagent_id,
        &workflow_id,
        &run_id,
        &node_instance,
        serde_json::json!({"passed": true}),
        timestamp,
    );

    (store, terminal, output)
}

pub fn assert_status_original_ranges(
    store: &Session,
    view: &crate::observation::status::AgentStatusView,
    rendered: &str,
    target: &MessageId,
) {
    use base64::Engine as _;
    let bytes = store
        .content_read(view.rendered_ref.as_ref().unwrap(), 0, 65_536)
        .unwrap();
    assert_eq!(
        base64::engine::general_purpose::STANDARD
            .decode(bytes.data_base64)
            .unwrap(),
        rendered.as_bytes()
    );
    let reference = view
        .opportunities
        .fresh_inbound
        .as_ref()
        .unwrap()
        .target_metadata_ref
        .as_ref()
        .unwrap();
    let chunk = store.content_read(reference, 0, 65_536).unwrap();
    let bytes = base64::engine::general_purpose::STANDARD
        .decode(chunk.data_base64)
        .unwrap();
    let expected_end = reference.readable_end.min(65_536);
    assert_eq!(bytes.len() as u64, expected_end);
    assert_eq!(chunk.offset, 0);
    assert_eq!(chunk.end_offset, expected_end);
    assert_eq!(chunk.readable_end, reference.readable_end);
    assert_eq!(chunk.complete, expected_end == reference.readable_end);
    assert_eq!(
        chunk.next_offset,
        (expected_end < reference.readable_end).then_some(expected_end)
    );
    assert_eq!(
        serde_json::from_slice::<serde_json::Value>(&bytes).unwrap()["id"],
        target.as_str()
    );
}

impl Session {
    pub fn observe_commits(&self) {
        struct Subscriber;
        impl crate::presentation::JournalObserver for Subscriber {
            fn committed(
                &self,
                _through: Option<u64>,
                _: Vec<crate::observation::ObservationEventWitness>,
            ) {
            }
        }
        self.observe_journal(std::sync::Arc::new(Subscriber))
            .unwrap();
    }

    pub fn fail_auxiliary_request_insert_once_for_test(
        &self,
        automatic_rollback: bool,
    ) -> Arc<std::sync::atomic::AtomicUsize> {
        use rusqlite::functions::FunctionFlags;
        use std::sync::atomic::{AtomicUsize, Ordering};
        let seen = Arc::new(AtomicUsize::new(0));
        let observed = seen.clone();
        let connection = self.lock().unwrap();
        connection
            .create_scalar_function(
                "auxiliary_request_fault_once",
                0,
                FunctionFlags::SQLITE_UTF8,
                move |_| Ok(i64::from(observed.fetch_add(1, Ordering::SeqCst) == 0)),
            )
            .unwrap();
        let raise = if automatic_rollback {
            "ROLLBACK"
        } else {
            "FAIL"
        };
        connection
            .execute_batch(&format!(
                "CREATE TEMP TRIGGER auxiliary_request_fault
            AFTER UPDATE OF status ON tasks
            WHEN NEW.kind='auxiliary_call' AND NEW.status='running' AND auxiliary_request_fault_once() = 1
            BEGIN SELECT RAISE({raise}, 'consumed required RequestStart storage fault'); END;"
            ))
            .unwrap();
        seen
    }
}

impl Session {
    pub fn park_auxiliary_request_insert_until_interrupted_for_test(
        &self,
    ) -> tokio::sync::oneshot::Receiver<()> {
        use rusqlite::functions::FunctionFlags;
        let (entered, running) = tokio::sync::oneshot::channel();
        let entered = std::sync::Mutex::new(Some(entered));
        let connection = self.lock().unwrap();
        connection
            .create_scalar_function(
                "auxiliary_request_insert_entered",
                0,
                FunctionFlags::SQLITE_UTF8,
                move |_| {
                    if let Some(entered) = entered.lock().unwrap().take() {
                        let _ = entered.send(());
                    }
                    Ok(1_i64)
                },
            )
            .unwrap();
        connection.execute_batch("CREATE TEMP TRIGGER auxiliary_request_interrupt
            AFTER UPDATE OF status ON tasks WHEN NEW.kind='auxiliary_call' AND NEW.status='running' BEGIN
                SELECT auxiliary_request_insert_entered();
                SELECT (WITH RECURSIVE n(x) AS (VALUES(0) UNION ALL SELECT x+1 FROM n WHERE x<1000000000) SELECT sum(x) FROM n);
            END;").unwrap();
        running
    }
}

#[must_use]
pub fn admit_authority_doc() -> crate::journal::PrivateAgentAuthority {
    crate::journal::PrivateAgentAuthority {
        authority: serde_json::json!({
            "title": "fixture-agent",
            "resolved": {
                "instructions": "private-instructions",
                "environment": [["PRIVATE_KEY", "private-literal"]],
                "materialization": {"sources": {}},
            },
        }),
        credentials: vec![
            ("PROVIDER_TOKEN".to_owned(), "captured-provider".to_owned()),
            ("SOURCE_TOKEN".to_owned(), "captured-source".to_owned()),
        ],
    }
}

#[must_use]
pub fn child_conversation_id(key: &str) -> rustx_identity::ConversationId {
    use sha2::Digest;
    let digest = sha2::Sha256::digest(key.as_bytes());
    let mut bytes: [u8; 16] = digest[..16].try_into().unwrap();
    bytes[6] = (bytes[6] & 0x0f) | 0x70;
    bytes[8] = (bytes[8] & 0x3f) | 0x80;
    rustx_identity::ConversationId::from_uuid(uuid::Uuid::from_bytes(bytes)).unwrap()
}
pub fn complete_fixture_request(store: &Session, identity: &RequestIdentity) {
    let mut step = envelope(
        store.conversation_id(),
        "",
        Some(identity.attempt_id.clone()),
        RuntimeEvent::ModelRequestCompleted {
            owner: rustx_model::snapshot::ModelRequestOwner::Agent {
                identity: identity.clone(),
            },
            request_id: identity.request_id(),
            finish_reason: ModelFinishReason::Stop,
            usage: None,
            generation: None,
        },
    );
    step.turn_id = Some(identity.turn.clone());
    store.settle_request(step).unwrap();
}

pub fn response_start(store: &Session, name: &str) -> AttemptId {
    let attempt = AttemptId::new(format!("response-{name}"));
    store
        .append_fixture_event(envelope(
            store.conversation_id(),
            &format!("{name}-start"),
            Some(attempt.clone()),
            RuntimeEvent::AttemptStarted {
                attempt_id: attempt.clone(),
            },
        ))
        .unwrap();
    attempt
}
pub fn response_message(store: &Session, attempt: &AttemptId, id: &str) {
    store
        .append_canonical_with_event(
            &assistant_message(id, "original exact body 水"),
            envelope(
                store.conversation_id(),
                &format!("event-{id}"),
                Some(attempt.clone()),
                RuntimeEvent::AssistantMessageCommitted {
                    aborted: false,
                    message_id: MessageId::new(id),
                },
            ),
        )
        .unwrap();
}
pub fn response_complete(store: &Session, attempt: &AttemptId) {
    store
        .append_fixture_event(envelope(
            store.conversation_id(),
            &format!("{}-end", attempt.as_str()),
            Some(attempt.clone()),
            RuntimeEvent::AttemptCompleted {
                attempt_id: attempt.clone(),
                finish_reason: ModelFinishReason::Stop,
            },
        ))
        .unwrap();
}
#[allow(clippy::too_many_lines)]
pub fn append_completed_turns(store: &Session, first: usize, turns: usize, tool: bool) {
    use crate::sqlite::test_support::{response_complete, response_message};
    use rustx_identity::{MessageId, ToolCallId, ToolId};
    use rustx_transcript::message::types::{
        AssistantContentBlock, AssistantMessageBlock, ContentBlockIndex, ToolMessageBlock,
    };
    use rustx_transcript::tools::types::{ToolCall, ToolExecutionResult, ToolExecutionStatus};

    fn model_step(
        store: &Session,
        attempt: &AttemptId,
        turn: &str,
        tools: bool,
    ) -> RequestSnapshot {
        let phase = super::query_work::phase;
        phase("read:request");
        let mut snapshot = progress_request_snapshot(
            attempt.as_str(),
            turn,
            0,
            store.load_head().unwrap().revision,
            vec![],
        );
        if turn == "1" {
            phase("event:attempt_started");
            store.open_request_turn(&snapshot).unwrap();
        } else {
            phase("event:turn_started");
            store
                .advance_turn(attempt, turn.parse().unwrap(), crate::TurnStep::Start)
                .unwrap();
        }
        phase("read:request");
        let history = store.projected_history().unwrap();
        let request = rustx_model::types::ModelRequest {
            prompt_fallback_authorization: rustx_model::types::PromptFallbackAuthorization::default(
            ),
            response_schema: None,
            response_byte_limit: None,
            continuation_source: None,
            images: snapshot.images.clone(),
            invocation: snapshot.invocation.clone(),
            messages: history.messages.clone(),
            tools: snapshot.tool_definitions.clone(),
            effective_system_prompt: snapshot.effective_system_prompt.clone(),
            continuation: snapshot.continuation.clone(),
        };
        snapshot.history_cut = history.cut.clone();
        snapshot.tool_associations = crate::model::occurrence::freeze_associations(
            &history,
            &snapshot.request_id,
            &request,
            None,
        )
        .unwrap();
        snapshot
            .freeze_selected_input(store.conversation_id(), &request, &history.input_manifest)
            .unwrap();
        phase("commit_model_turn_start");
        store
            .commit_model_turn_start(&[], &snapshot, Utc::now())
            .unwrap();
        phase("event:model_request_completed");
        let mut event = envelope(
            store.conversation_id(),
            "",
            Some(attempt.clone()),
            RuntimeEvent::ModelRequestCompleted {
                owner: rustx_model::snapshot::ModelRequestOwner::Agent {
                    identity: snapshot.identity.clone(),
                },
                request_id: snapshot.request_id.clone(),
                finish_reason: if tools {
                    rustx_transcript::model::finish::ModelFinishReason::ToolCalls
                } else {
                    rustx_transcript::model::finish::ModelFinishReason::Stop
                },
                usage: None,
                generation: None,
            },
        );
        event.turn_id = Some(snapshot.identity.turn.clone());
        store.append_fixture_event(event).unwrap();
        snapshot
    }

    let phase = super::query_work::phase;
    for ordinal in first..first + turns {
        phase("accept_inbound");
        let accepted = store.accept_inbound(draft("turn growth")).unwrap();
        phase("adopt_pending_batch");
        store.adopt_pending_batch(accepted.sequence, None).unwrap();
        let attempt = AttemptId::new(format!("response-frontier-{ordinal}"));
        let first_request = model_step(store, &attempt, "1", tool);
        let final_request = if tool {
            let call = ToolCall {
                id: ToolCallId::new(format!("call-{ordinal}")),
                tool_id: ToolId::new("read"),
                name: "read".into(),
                arguments: serde_json::json!({"path":"fixture.txt"}),
                arguments_error: None,
            };
            phase("canonical:tool_call");
            let proposal = MessageBlock::Assistant(AssistantMessageBlock {
                aborted: false,
                id: first_request.provisional_message_id.clone(),
                content: vec![AssistantContentBlock::ToolCall(call.clone())],
            });
            store
                .append_canonical_with_event(
                    &proposal,
                    envelope(
                        store.conversation_id(),
                        "",
                        Some(attempt.clone()),
                        RuntimeEvent::AssistantMessageCommitted {
                            aborted: false,
                            message_id: proposal.id().clone(),
                        },
                    ),
                )
                .unwrap();
            phase("event:tool_started");
            store
                .append_fixture_event(envelope(
                    store.conversation_id(),
                    "",
                    Some(attempt.clone()),
                    RuntimeEvent::ToolExecutionStarted {
                        tool_call_id: call.id.clone(),
                        tool_id: call.tool_id.clone(),
                    },
                ))
                .unwrap();
            let result = ToolExecutionResult {
                status: ToolExecutionStatus::Success,
                content: vec![],
                duration_ms: 0,
                exit_code: None,
                artifacts: vec![],
                todo_effects: Vec::new(),
                deliveries: vec![],
                truncation: None,
                workflow: None,
                managed_output: None,
            };
            phase("event:tool_completed");
            store
                .append_fixture_event(envelope(
                    store.conversation_id(),
                    "",
                    Some(attempt.clone()),
                    RuntimeEvent::ToolExecutionCompleted {
                        tool_call_id: call.id.clone(),
                        tool_id: call.tool_id.clone(),
                        result: result.clone().into(),
                    },
                ))
                .unwrap();
            phase("canonical:tool_result");
            let message = MessageBlock::Tool(ToolMessageBlock {
                id: MessageId::new(format!("result-{ordinal}")),
                occurrence: rustx_transcript::message::types::ToolCallOccurrenceRef::new(
                    proposal.id().clone(),
                    ContentBlockIndex::new(0),
                ),
                tool_call_id: call.id.clone(),
                tool_id: call.tool_id,
                result: result.into(),
            });
            store
                .append_canonical_with_event(
                    &message,
                    envelope(
                        store.conversation_id(),
                        "",
                        Some(attempt.clone()),
                        RuntimeEvent::ToolMessageCommitted {
                            message_id: message.id().clone(),
                            tool_call_id: call.id,
                        },
                    ),
                )
                .unwrap();
            model_step(store, &attempt, "2", false)
        } else {
            first_request
        };
        phase("canonical:assistant");
        response_message(
            store,
            &attempt,
            final_request.provisional_message_id.as_str(),
        );
        phase("event:attempt_completed");
        response_complete(store, &attempt);
        phase("");
    }
}

#[must_use]
pub fn success_result(text: &str) -> rustx_transcript::tools::types::ToolExecutionResult {
    rustx_transcript::tools::types::ToolExecutionResult {
        todo_effects: Vec::new(),
        deliveries: Vec::new(),
        status: rustx_transcript::tools::types::ToolExecutionStatus::Success,
        content: vec![rustx_transcript::tools::types::ToolResultContent::Text(
            rustx_transcript::message::content::TextBlock {
                text: text.to_owned(),
            },
        )],
        duration_ms: 7,
        exit_code: Some(0),
        artifacts: Vec::new(),
        truncation: None,
        workflow: None,
        managed_output: None,
    }
}

#[must_use]
pub fn invocation_for(
    protocol: rustx_declarations::model::protocol::ModelProtocol,
    model: &str,
) -> rustx_model::invocation_config::ModelInvocationConfig {
    let chat_reasoning_replay = (protocol
        == rustx_declarations::model::protocol::ModelProtocol::OpenAiChatCompletions)
        .then_some(rustx_model::capabilities::ChatReasoningReplay::Omit);
    rustx_model::invocation_config::ModelInvocationConfig {
        replay_binding: Some("test-binding".into()),
        model: model.to_owned(),
        protocol,
        max_output_tokens: 512,
        request_params: rustx_declarations::model::request_params::RequestParams::new(),
        capabilities: rustx_model::capabilities::ModelCapabilities::text_only(),
        compat: rustx_model::capabilities::ModelCompat {
            chat_reasoning_replay,
            ..rustx_model::capabilities::ModelCompat::default()
        },
    }
}

#[must_use]
pub fn simple_request(
    protocol: rustx_declarations::model::protocol::ModelProtocol,
    model: &str,
    prompt: &str,
) -> rustx_model::types::ModelRequest {
    use rustx_identity::MessageId;
    use rustx_transcript::message::content::TextBlock;
    use rustx_transcript::message::types::{
        MessageBlock, UserContentBlock, UserMessageBlock, UserSource,
    };
    rustx_model::types::ModelRequest {
        prompt_fallback_authorization: rustx_model::types::PromptFallbackAuthorization::default(),
        response_schema: None,
        response_byte_limit: None,
        continuation_source: None,
        images: std::collections::BTreeMap::new(),
        invocation: invocation_for(protocol, model),
        messages: vec![rustx_model::input::ModelInputMessage::Canonical(
            MessageBlock::User(UserMessageBlock {
                id: MessageId::new("msg-user-1"),
                content: vec![UserContentBlock::Text(TextBlock {
                    text: prompt.to_owned(),
                })],
                source: UserSource::Human,
                kind: rustx_transcript::message::types::InboundKind::Message,
                timestamp: None,
            }),
        )]
        .into(),
        tools: Vec::new(),
        effective_system_prompt: String::new(),
        continuation: None,
    }
}

pub fn commit_non_contiguous_checkpoint(
    store: &Session,
    id: &str,
    keep_first: usize,
    retire_range: std::ops::Range<usize>,
    summary_text: &str,
) {
    use rustx_identity::CheckpointId;
    use rustx_model::context::checkpoint::{
        CheckpointCandidate, CheckpointItem, CheckpointMessage,
    };
    use rustx_model::projected::{
        CanonicalMessageRef, DerivedModelMessage, ProjectedMessage, ProjectedUserKind,
        SemanticTransformation,
    };

    let history = store.projected_history().unwrap();
    let parent = store.projection_head().unwrap();
    let all_items = history.checkpoint_items(parent.as_ref()).unwrap();
    let retired_originals: Vec<MessageBlock> = history
        .messages
        .iter()
        .skip(retire_range.start)
        .take(retire_range.len())
        .filter_map(|message| message.as_canonical().cloned())
        .collect();
    let mut items = Vec::new();
    items.extend(all_items[..keep_first].iter().cloned());
    items.push(CheckpointItem {
        message: CheckpointMessage::Derived(Box::new(DerivedModelMessage {
            message: ProjectedMessage::User {
                content: vec![UserContentBlock::Text(TextBlock {
                    text: summary_text.to_owned(),
                })],
                source: UserSource::Runtime,
                kind: ProjectedUserKind::Message,
                timestamp: None,
            },
            sources: retired_originals
                .iter()
                .map(|message| CanonicalMessageRef::of(store.conversation_id(), message))
                .collect(),
            checkpoint_sources: [].into(),
            transformations: vec![SemanticTransformation::Summary],
        })),
        call_sources: Vec::new(),
        result_call: None,
    });
    items.extend(all_items[retire_range.end..].iter().cloned());
    let candidate = CheckpointCandidate {
        checkpoint_id: CheckpointId::new(id),
        expected_head: history.cut.checkpoint_id,
        read_cut: store.compaction_resource_cut().unwrap(),
        base_frontier: history.cut.ledger,
        items: items.try_into().unwrap(),
        prefix_coverage: None,
        summary_metadata: None,
        summary_generation: None,
    };
    store
        .commit_projection(checkpoint_commit_fixture(store, candidate, None))
        .unwrap();
}

pub fn checkpoint_fixture(
    store: &crate::Session,
    id: &str,
    retired: usize,
    text: &str,
) -> rustx_model::context::checkpoint::CheckpointCandidate {
    use rustx_model::context::checkpoint::{
        CheckpointCandidate, CheckpointItem, CheckpointMessage,
    };
    use rustx_model::input::ModelInputMessage;
    use rustx_model::projected::{
        CanonicalMessageRef, CheckpointSourceRef, DerivedModelMessage, ProjectedMessage,
        SemanticTransformation,
    };
    let history = store.projected_history().expect("fixture historical input");
    assert!(retired > 0 && retired <= history.messages.len());
    let parent = store.projection_head().unwrap();
    let originals: Vec<_> = history
        .messages
        .iter()
        .take(retired)
        .filter_map(|m| m.as_canonical().cloned())
        .collect();
    let physical = rustx_model::context::compaction_metadata::retired_span_metadata(&originals);
    let uses_parent = history.messages.iter().take(retired).any(|m| {
        matches!(m, ModelInputMessage::Derived(d) if d.transformations.contains(&SemanticTransformation::Summary))
    });
    let metadata = rustx_transcript::message::types::CompactionSummaryMetadata::accumulate(
        parent
            .as_ref()
            .filter(|_| uses_parent)
            .and_then(|p| p.candidate.summary_metadata.as_ref()),
        physical.read_files().to_vec(),
        physical.modified_files().to_vec(),
    );
    let checkpoint_id = rustx_identity::CheckpointId::new(id);
    let mut items = vec![CheckpointItem {
        message: CheckpointMessage::Derived(Box::new(DerivedModelMessage {
            message: ProjectedMessage::User {
                content: vec![rustx_transcript::message::types::UserContentBlock::Text(
                    rustx_transcript::message::content::TextBlock {
                        text: rustx_model::context::compaction_metadata::render_summary_text(
                            text, &metadata,
                        ),
                    },
                )],
                source: rustx_transcript::message::types::UserSource::Runtime,
                kind: rustx_model::projected::ProjectedUserKind::Message,
                timestamp: None,
            },
            sources: originals
                .iter()
                .map(|m| CanonicalMessageRef::of(store.conversation_id(), m))
                .collect(),
            checkpoint_sources: parent
                .as_ref()
                .filter(|_| uses_parent)
                .map(|p| CheckpointSourceRef {
                    conversation_id: store.conversation_id().clone(),
                    checkpoint_id: p.candidate.checkpoint_id.clone(),
                    content_digest: p.fingerprint.clone(),
                })
                .into_iter()
                .collect(),
            transformations: vec![SemanticTransformation::Summary],
        })),
        call_sources: vec![],
        result_call: None,
    }];
    for mut item in history
        .checkpoint_items(parent.as_ref())
        .expect("fixture checkpoint items")
        .into_iter()
        .skip(retired)
    {
        if let Some(call) = &mut item.result_call {
            call.message.checkpoint_id = checkpoint_id.clone();
            call.message.item_index = call
                .message
                .item_index
                .checked_sub(u32::try_from(retired).expect("bounded fixture prefix"))
                .unwrap()
                + 1;
        }
        items.push(item);
    }
    CheckpointCandidate {
        prefix_coverage: None,
        checkpoint_id,
        expected_head: history.cut.checkpoint_id,
        read_cut: store.compaction_resource_cut().unwrap(),
        base_frontier: history.cut.ledger,
        items: items.try_into().unwrap(),
        summary_metadata: Some(metadata),
        summary_generation: None,
    }
}

#[allow(clippy::needless_pass_by_value)]
pub fn checkpoint_commit_fixture(
    store: &crate::Session,
    candidate: rustx_model::context::checkpoint::CheckpointCandidate,
    attempt: Option<rustx_identity::AttemptId>,
) -> crate::projection::ProjectionCommitInput {
    let operation_id = rustx_identity::CompactionOperationId::new(format!(
        "operation:{}",
        candidate.checkpoint_id
    ));
    let signal = rustx_transcript::runtime::cancellation::CancellationSignal::new();
    crate::projection::ProjectionCommitInput {
        direct: crate::DirectDeclarations::default(),
        code_mode: None,
        prefix_proof: None,
        grant: signal
            .authorize_compaction_commit(operation_id.clone())
            .unwrap(),
        operation_id,
        candidate,
        owner: store.projection_owner(attempt.as_ref()).unwrap(),
        tokens_before: rustx_transcript::runtime::types::TokenMeasurement {
            input_tokens: 100,
            source: rustx_transcript::runtime::types::TokenMeasurementSource::Estimated,
        },
        estimated_tokens_after: 10,
        occupancy: None,
        turn_id: None,
        timestamp: chrono::Utc::now(),
    }
}

#[must_use]
pub fn derived_enrichment_proposal() -> (MessageBlock, ToolCall) {
    let call = ToolCall {
        id: ToolCallId::new("derived-tool-call"),
        tool_id: ToolId::new("derived-tool"),
        name: "Original native tool".into(),
        arguments: serde_json::json!({"original":true}),
        arguments_error: None,
    };
    (
        MessageBlock::Assistant(AssistantMessageBlock {
            aborted: false,
            id: MessageId::new("derived-native-proposal"),
            content: vec![AssistantContentBlock::ToolCall(call.clone())],
        }),
        call,
    )
}

#[must_use]
pub fn original_success_tool_result() -> ToolExecutionResult {
    use rustx_transcript::tools::types::ToolResultContent;
    ToolExecutionResult {
        status: ToolExecutionStatus::Success,
        content: vec![
            ToolResultContent::Text(TextBlock {
                text: "original🙂".repeat(10_000),
            }),
            ToolResultContent::Json {
                value: serde_json::json!({"content":[{"not":"a ContentBinding"}],"collections":[{"not":"a frontier"}],"integer":u64::MAX}),
            },
        ],
        duration_ms: 7,
        exit_code: None,
        artifacts: vec![],
        todo_effects: Vec::new(),
        deliveries: vec![],
        truncation: None,
        workflow: None,
        managed_output: None,
    }
}

#[must_use]
pub fn original_tool_before_result() -> (Session, AttemptId, MessageBlock, ToolCall) {
    let store = store();
    store.initialize(&[]).unwrap();
    let attempt = AttemptId::new("successful-original-owner");
    let (proposal, call) = derived_enrichment_proposal();
    store
        .append_canonical_with_event(
            &proposal,
            envelope(
                store.conversation_id(),
                "original-proposal",
                Some(attempt.clone()),
                RuntimeEvent::AssistantMessageCommitted {
                    aborted: false,
                    message_id: proposal.id().clone(),
                },
            ),
        )
        .unwrap();
    store
        .append_fixture_event(envelope(
            store.conversation_id(),
            "original-start",
            Some(attempt.clone()),
            RuntimeEvent::ToolExecutionStarted {
                tool_call_id: call.id.clone(),
                tool_id: call.tool_id.clone(),
            },
        ))
        .unwrap();
    (store, attempt, proposal, call)
}

#[must_use]
pub fn member_completed_lineage(original: &str) -> LineageSeed {
    use crate::reading::{
        ConversationTurnId, InheritedTurnOutcome, TurnExecution, TurnReadingProvenance,
    };
    use crate::response::{CompletedResponseProvenance, ResponseOrigin};
    let id = MessageId::new(original);
    let conversation = ConversationId::generate();
    let attempt = AttemptId::new("inherited-giant-final");
    let at = Utc.with_ymd_and_hms(2026, 9, 1, 12, 0, 0).unwrap();
    LineageSeed::history(vec![
        user_message("giant-member-input", "native input"),
        assistant_message(original, "original final"),
    ])
    .with_turns(vec![TurnReadingProvenance {
        id: ConversationTurnId {
            conversation_id: conversation.clone(),
            attempt_id: attempt.clone(),
        },
        process_message_ids: vec![id.clone()],
        preceding_message_id: None,
        prompt_message_id: Some(MessageId::new("giant-member-input")),
        outcome: InheritedTurnOutcome::Completed,
        started_at: Some(at),
        ended_at: Some(at),
        execution: Some(TurnExecution {
            completed_response: true,
            ..Default::default()
        }),
    }])
    .unwrap()
    .with_completed_responses(vec![CompletedResponseProvenance {
        process_message_ids: vec![id.clone()],
        closing_message_id: id.clone(),
        origin: ResponseOrigin {
            conversation_id: conversation,
            attempt_id: attempt,
            closing_message_id: id,
        },
        completed_at: at,
        retry_message_id: None,
        usage: None,
        timing: None,
        models: Vec::new(),
    }])
    .unwrap()
}

pub fn member_source_page(
    store: &Session,
    cut: &crate::observation::ObservationReadCut,
) -> crate::observation::transcript::ViewTranscriptPage {
    let mut page = crate::observation::transcript::transcript_header_view(
        store.transcript_header_page(cut, None, 32).unwrap(),
    );
    crate::response_completed::decorate_window(store, &mut page, cut.read.journal).unwrap();
    page
}

pub fn commit_original_tool_result(
    store: &Session,
    attempt: &AttemptId,
    proposal: &MessageBlock,
    call: &ToolCall,
    result: &ToolExecutionResult,
) {
    store.observe_commits();
    let message = MessageBlock::Tool(ToolMessageBlock {
        id: MessageId::new("original-success-c"),
        occurrence: rustx_transcript::message::types::ToolCallOccurrenceRef::new(
            proposal.id().clone(),
            ContentBlockIndex::new(0),
        ),
        tool_call_id: call.id.clone(),
        tool_id: call.tool_id.clone(),
        result: result.clone().into(),
    });
    let (committed, receipt) = store
        .append_canonical_with_event(
            &message,
            envelope(
                store.conversation_id(),
                "original-result-commit",
                Some(attempt.clone()),
                RuntimeEvent::ToolMessageCommitted {
                    tool_call_id: call.id.clone(),
                    message_id: message.id().clone(),
                },
            ),
        )
        .unwrap();
    assert_eq!(receipt.ledger_position, 2);
    assert!(
        !committed
            .observation
            .native_batch()
            .unwrap()
            .source_unavailable
    );
    assert_eq!(
        store.load_messages(&[message.id().clone()]).unwrap(),
        vec![message]
    );
}

pub fn assert_projection_receipt_head(receipt: &crate::projection::ProjectionCommitReceipt) {
    let witness = projection_receipt_witness(receipt);
    assert!(!witness.source_unavailable);
    let reading = witness.occupancy.as_ref().unwrap();
    assert_eq!(
        reading.projection_head.transcript_anchor.get(),
        receipt
            .completed
            .observation
            .native_batch()
            .unwrap()
            .read_cut
            .read
            .transcript
    );
    assert_eq!(
        reading.projection_head.activation_id,
        receipt.checkpoint.activation.activation
    );
    assert_eq!(
        reading.projection_head.checkpoint_id,
        receipt.checkpoint.candidate.checkpoint_id
    );
    assert_eq!(
        reading.projection_head.origin.completed_journal.0,
        receipt.completed.sequence
    );
    assert_eq!(
        reading.compaction.activation_id,
        reading.projection_head.activation_id
    );
}

pub fn observation_projection_input(
    store: &Session,
    id: &str,
) -> crate::projection::ProjectionCommitInput {
    let candidate =
        crate::sqlite::test_support::checkpoint_fixture(store, id, 1, &"\u{1}".repeat(130_000));
    let mut input = crate::sqlite::test_support::checkpoint_commit_fixture(store, candidate, None);
    input.occupancy = Some(occupancy_origin_native(
        &"original-model".repeat(20_000),
        200,
    ));
    input
}

pub fn occupancy_origin_compact(
    store: &Session,
    predecessor: &str,
    summary: &str,
    occupancy: &rustx_transcript::context::occupancy::ContextOccupancy,
) -> RuntimeEventEnvelope {
    let _ = predecessor;
    let history = store.projected_history().unwrap();
    let candidate = crate::sqlite::test_support::checkpoint_fixture(
        store,
        summary,
        history.messages.len(),
        "native summary",
    );
    let mut input = crate::sqlite::test_support::checkpoint_commit_fixture(store, candidate, None);
    input.tokens_before = TokenMeasurement {
        input_tokens: 400,
        source: TokenMeasurementSource::Estimated,
    };
    input.estimated_tokens_after = occupancy.input_tokens;
    input.occupancy = Some(occupancy.clone());
    store.commit_projection(input).unwrap().completed
}

#[must_use]
pub fn occupancy_origin_native(
    model: &str,
    input_tokens: u64,
) -> rustx_transcript::context::occupancy::ContextOccupancy {
    rustx_transcript::context::occupancy::ContextOccupancy {
        estimated: true,
        input_tokens,
        context_window_tokens: 8_192,
        model: model.into(),
        breakdown: rustx_transcript::context::occupancy::ContextBreakdown {
            system_tokens: 7,
            tool_tokens: 11,
            message_tokens: input_tokens - 18,
        },
    }
}

pub fn occupancy_origin_cut(store: &Session) -> crate::observation::cut::ViewSources {
    let source = store.observation_read_cut().unwrap();
    crate::observation::cut::ViewSources {
        canonical_foreground: None,
        conversation_id: store.conversation_id().clone(),
        activation_id: None,

        live: None,
        through: source.read.journal,
        source_cut: Some(source),
        domain_revisions: crate::observation::metadata::MetadataFragment::default(),
        collection_cuts: crate::observation::metadata::MetadataFragment::default(),
    }
}

#[must_use]
pub fn statistics_inherited_seed() -> LineageSeed {
    let inherited = crate::reading::TurnReadingProvenance {
        id: crate::reading::ConversationTurnId {
            conversation_id: ConversationId::new("conv_01900000-0000-7000-8000-000000000021"),
            attempt_id: AttemptId::new("inherited-statistics"),
        },
        process_message_ids: vec![MessageId::new("inherited-stats-answer")],
        preceding_message_id: None,
        prompt_message_id: Some(MessageId::new("inherited-stats-input")),
        outcome: crate::reading::InheritedTurnOutcome::Completed,
        started_at: None,
        ended_at: None,
        execution: Some(crate::reading::TurnExecution {
            model_requests: 9,
            ..Default::default()
        }),
    };
    LineageSeed::history(vec![
        user_message("inherited-stats-input", "original"),
        assistant_message("inherited-stats-answer", "answer"),
    ])
    .with_turns(vec![inherited])
    .unwrap()
}

#[must_use]
pub fn inherited_seed(count: usize, measured_last: bool) -> LineageSeed {
    use crate::reading::{
        ConversationTurnId, InheritedTurnOutcome, TurnExecution, TurnReadingProvenance,
    };
    let mut canonical = Vec::new();
    let mut history = Vec::new();
    let mut turns = Vec::new();
    for index in 0..count {
        let id = MessageId::new(format!("inherited-{index}"));
        canonical.push(assistant_message(id.as_str(), "historical content"));
        history.push(SurfaceOp::Append {
            message_id: id.clone(),
        });
        turns.push(TurnReadingProvenance {
            id: ConversationTurnId {
                conversation_id: ConversationId::new("conv_7ee23a93-1fb2-7d39-84d8-def51c2d5f73"),
                attempt_id: AttemptId::new(format!("attempt-{index}")),
            },
            process_message_ids: vec![id.clone()],
            preceding_message_id: None,
            prompt_message_id: None,
            outcome: InheritedTurnOutcome::Completed,
            started_at: None,
            ended_at: None,
            execution: Some(TurnExecution {
                model_requests: 1,
                occupancy: (index + 1 < count || measured_last).then(|| {
                    rustx_transcript::context::occupancy::ContextOccupancy {
                        estimated: true,
                        input_tokens: 12,
                        context_window_tokens: 4096,
                        model: "historical/model".into(),
                        breakdown: rustx_transcript::context::occupancy::ContextBreakdown {
                            system_tokens: 0,
                            tool_tokens: 0,
                            message_tokens: 12,
                        },
                    }
                }),
                ..Default::default()
            }),
        });
    }
    LineageSeed::replayed(canonical, history)
        .unwrap()
        .with_turns(turns)
        .unwrap()
}

#[must_use]
pub fn deny_selected_original_columns(
    context: rusqlite::hooks::AuthContext<'_>,
) -> rusqlite::hooks::Authorization {
    use rusqlite::hooks::{AuthAction, Authorization};
    match context.action {
        AuthAction::Read {
            table_name,
            column_name,
        } if matches!(
            (table_name, column_name),
            ("entries", "message_id" | "message_json" | "record")
                | ("documents", "provenance_payload" | "content")
        ) =>
        {
            Authorization::Deny
        }
        _ => Authorization::Allow,
    }
}

#[must_use]
pub fn trace_arguments_reference(
    fields: &[crate::observation::trace::TraceFieldSource],
) -> rustx_observation::content::ContentRef {
    use crate::observation::trace::{TraceFieldKind, TraceFieldSource};
    (fields
        .iter()
        .find_map(|field| match field {
            TraceFieldSource::Content {
                field: TraceFieldKind::Arguments,
                binding,
            } => Some(binding.content_ref.clone()),
            _ => None,
        })
        .expect("original arguments field"))
    .as_ref()
    .clone()
}

#[must_use]
pub fn projection_receipt_witness(
    receipt: &crate::projection::ProjectionCommitReceipt,
) -> &crate::observation::ObservationEventWitness {
    let batch = receipt.completed.observation.native_batch().unwrap();
    assert_eq!(batch.read_cut.read.journal, receipt.completed.sequence);
    let crate::observation::NativeObservationTransition::Single(witness) = &batch.transition else {
        panic!("original completion must carry one native witness");
    };
    assert_eq!(witness.sequence, receipt.completed.sequence);
    witness
}
