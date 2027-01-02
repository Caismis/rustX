use super::super::{common, support};
use support::audit::{assistant_texts, runtime_feedback};
use support::user;

use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

use rustx::runtime::identity::{
    AgentId, AttemptId, ContextContributorIdentity, ConversationId, MessageId,
    NativeContextContributor, RequestId,
};
use rustx::runtime::inbound::{FreshInboundTurn, InitialTurnTrigger};
use rustx::tools::executor::ToolRegistry;
use rustx_events::types::{AttemptFailure, AttemptOutcome, RuntimeEvent};
use rustx_model::error::{
    ContextOverflowReport, ModelError, ModelErrorKind, ModelRetryDisposition,
};
use rustx_model::event::ModelEvent;
use rustx_model::types::ModelUsage;
use rustx_session::working_set::WorkingSet;
use rustx_transcript::message::content::TextBlock;
use rustx_transcript::message::types::{
    ContentBlockIndex, InboundKind, MessageBlock, UserContentBlock, UserMessageBlock, UserSource,
};
use rustx_transcript::model::finish::ModelFinishReason;
use rustx_transcript::runtime::monotonic::{ManualMonotonicClock, MonotonicClock};
use rustx_transcript::runtime::types::CancellationReason;
use support::context::{FakeContextSummarizer, FakeSummaryStep, ScriptedEstimator};
use support::fake::{FakeModel, FakeStep, FakeTool, ScriptedCall, fake_model, tool_call_events};
use {
    rustx::agent::{AgentExecution, AgentExecutionRequest},
    rustx_host::cancellation::AgentCancellation,
};
use {
    rustx::context::{
        AgentStatusClock, AgentStatusConfig, AgentStatusEngine, AgentStatusTestSeam,
        ContextAssembly, ContextEngine, ContextProposal, ContextRuntime, UserMessageProposal,
    },
    rustx_model::context::engine::{CompactionBudgets, ContextConfig},
    rustx_transcript::message::types::AgentStatusModuleId,
};

const CONVERSATION: &str = "conv_32894992-27db-75ad-8b32-a722ec7f6e76";

fn conversation() -> ConversationId {
    ConversationId::new(CONVERSATION)
}

fn fresh_user(id: &str, text: &str) -> MessageBlock {
    MessageBlock::User(UserMessageBlock {
        id: MessageId::new(id),
        content: vec![UserContentBlock::Text(TextBlock {
            text: text.to_owned(),
        })],
        source: UserSource::Human,
        kind: InboundKind::Message,
        timestamp: Some(
            chrono::DateTime::parse_from_rfc3339("2026-08-27T00:00:00Z")
                .expect("fixed inbound timestamp")
                .with_timezone(&chrono::Utc),
        ),
    })
}

fn request(
    attempt: &str,
    initial_messages: Vec<MessageBlock>,
    model: &Arc<FakeModel>,
    trigger: InitialTurnTrigger,
) -> AgentExecutionRequest {
    AgentExecutionRequest {
        agent_id: AgentId::new("agent-134"),
        conversation_id: conversation(),
        attempt_id: AttemptId::new(attempt),
        conversation: WorkingSet::from_messages(initial_messages)
            .expect("valid fixture conversation"),
        initial_turn_trigger: trigger,
        model: support::attempt_model_with_window(model.clone(), "fake-model", 10_000_000, 512),
    }
}

fn continuation_request(
    attempt: &str,
    initial_messages: Vec<MessageBlock>,
    model: &Arc<FakeModel>,
) -> AgentExecutionRequest {
    request(
        attempt,
        initial_messages,
        model,
        InitialTurnTrigger::Continuation,
    )
}

fn fresh_request(
    attempt: &str,
    initial_messages: Vec<MessageBlock>,
    model: &Arc<FakeModel>,
    inbound_id: &str,
) -> AgentExecutionRequest {
    request(
        attempt,
        initial_messages,
        model,
        InitialTurnTrigger::FreshInbound(
            FreshInboundTurn::new(vec![MessageId::new(inbound_id)])
                .expect("valid fresh inbound trigger"),
        ),
    )
}

fn runtime(summarizer_steps: Vec<FakeSummaryStep>) -> ContextRuntime {
    let engine = ContextEngine::new(
        ContextConfig {
            context_window_tokens: 10_000_000,
            reserve_tokens: 0,
            keep_recent_tokens: 0,
        },
        Arc::new(ScriptedEstimator::new(10, 10, 10)),
    )
    .expect("valid context configuration");
    ContextRuntime::with_scripted_summarizer(
        engine,
        Arc::new(FakeContextSummarizer::new(summarizer_steps)),
        Some(AgentStatusEngine::default()),
        CompactionBudgets::new(1, 1, 1_000_000),
    )
}

fn compacting_runtime(summarizer_steps: Vec<FakeSummaryStep>) -> ContextRuntime {
    let engine = ContextEngine::new(
        ContextConfig {
            context_window_tokens: 600,
            reserve_tokens: 0,
            keep_recent_tokens: 5,
        },
        Arc::new(ScriptedEstimator::new(100, 10, 0)),
    )
    .expect("valid context configuration");
    ContextRuntime::with_scripted_summarizer(
        engine,
        Arc::new(FakeContextSummarizer::new(summarizer_steps)),
        Some(AgentStatusEngine::default()),
        CompactionBudgets::new(1, 1, 1_000_000),
    )
}

async fn make_execution<'a>(
    request: AgentExecutionRequest,
    tools: ToolRegistry,
    cancellation: &'a AgentCancellation,
    runtime: ContextRuntime,
    tool_runtime: &'a rustx::tools::runtime::ConversationToolRuntime,
) -> AgentExecution<'a> {
    let capability = common::capability_lease(tools, tool_runtime).await;
    AgentExecution::new(
        request,
        capability.into_lease(),
        cancellation,
        support::default_execution_policy(),
        runtime,
        tool_runtime,
        rustx::agent::AttemptLifecycle::full_access(),
    )
    .expect("conversation identity matches the tool runtime")
}

async fn finish_execution<'a>(
    execution: AgentExecution<'a>,
    tool_runtime: &'a rustx::tools::runtime::ConversationToolRuntime,
    publication: &'a common::RecordingPublicationObserver,
) -> common::DurableExecutionAudit {
    let mut execution = execution;
    execution.observe(publication);
    common::durable_agent_result_with_publication(
        Box::pin(execution.run()).await,
        tool_runtime.durable_store().as_ref(),
        publication,
    )
}

fn started_ids(events: &[RuntimeEvent]) -> Vec<RequestId> {
    events
        .iter()
        .filter_map(|event| match event {
            RuntimeEvent::ModelRequestStarted { request_id, .. } => Some(request_id.clone()),
            _ => None,
        })
        .collect()
}

fn retry_schedules(events: &[RuntimeEvent]) -> Vec<(RequestId, u32, Option<u64>)> {
    events
        .iter()
        .filter_map(|event| match event {
            RuntimeEvent::ModelRetryScheduled {
                failed_request_id,
                retry_number,
                retry_delay_ms,
                ..
            } => Some((failed_request_id.clone(), *retry_number, *retry_delay_ms)),
            _ => None,
        })
        .collect()
}

fn transient_failure(message: &str, retry_after_ms: Option<u64>) -> ModelEvent {
    ModelEvent::Failed {
        error: ModelError {
            kind: ModelErrorKind::RateLimit,
            message: message.to_owned(),
            retry_disposition: ModelRetryDisposition::Transient,
            retry_after_ms,
            provider_code: Some("rate_limit_error".to_owned()),
            context_overflow: None,
            malformed_tool_proposal: None,
            timeout_phase: None,
            generation: None,
        },
    }
}

fn transient_transport_failure(message: &str, retry_after_ms: Option<u64>) -> ModelEvent {
    ModelEvent::Failed {
        error: ModelError {
            kind: ModelErrorKind::Transport,
            message: message.to_owned(),
            retry_disposition: ModelRetryDisposition::Transient,
            retry_after_ms,
            provider_code: None,
            context_overflow: None,
            malformed_tool_proposal: None,
            timeout_phase: None,
            generation: None,
        },
    }
}

fn overflow_failure() -> ModelEvent {
    ModelEvent::Failed {
        error: ModelError {
            kind: ModelErrorKind::ContextWindowExceeded,
            message: "provider context window exceeded".to_owned(),
            retry_disposition: ModelRetryDisposition::Never,
            retry_after_ms: None,
            provider_code: Some("context_length_exceeded".to_owned()),
            context_overflow: Some(ContextOverflowReport {
                reported_input_tokens: None,
                context_limit: None,
            }),
            malformed_tool_proposal: None,
            timeout_phase: None,
            generation: None,
        },
    }
}

fn completed() -> ModelEvent {
    ModelEvent::Completed {
        finish_reason: ModelFinishReason::Stop,
        usage: None,
    }
}

fn completed_with_usage(input_tokens: u64, output_tokens: u64) -> ModelEvent {
    ModelEvent::Completed {
        finish_reason: ModelFinishReason::Stop,
        usage: Some(ModelUsage {
            input_tokens: Some(input_tokens),
            output_tokens: Some(output_tokens),
            total_tokens: Some(input_tokens + output_tokens),
            details: None,
        }),
    }
}

#[derive(Debug, Clone, Copy)]
struct FixedStatusClock;

impl AgentStatusClock for FixedStatusClock {
    fn now(&self) -> chrono::DateTime<chrono::Utc> {
        chrono::DateTime::parse_from_rfc3339("2026-08-27T00:00:00Z")
            .expect("fixed status timestamp")
            .with_timezone(&chrono::Utc)
    }
}

#[tokio::test]
async fn transient_retry_uses_shared_identity_and_frozen_request() {
    let _ = rustx_host::adapter::validation::take_preparation_work();
    let model = fake_model(vec![
        vec![
            FakeStep::Emit(ModelEvent::Started),
            FakeStep::Emit(ModelEvent::TextDelta {
                block_index: ContentBlockIndex::new(0),
                text: "retained partial".to_owned(),
            }),
            FakeStep::Emit(transient_failure("temporary throttle", Some(0))),
        ],
        vec![
            FakeStep::Emit(ModelEvent::Started),
            FakeStep::Emit(ModelEvent::TextDelta {
                block_index: ContentBlockIndex::new(0),
                text: "accepted".to_owned(),
            }),
            FakeStep::Emit(completed()),
        ],
    ]);
    let cancellation = AgentCancellation::new(CancellationReason::UserRequested);
    let tool_runtime = common::tool_runtime(CONVERSATION);
    let publication = common::RecordingPublicationObserver::default();
    let execution = make_execution(
        continuation_request("attempt-134-identity", vec![user("seed", "hello")], &model),
        ToolRegistry::new(),
        &cancellation,
        runtime(Vec::new()),
        &tool_runtime,
    )
    .await;
    let audit = finish_execution(execution, &tool_runtime, &publication).await;
    assert_eq!(
        rustx_host::adapter::validation::take_preparation_work(),
        (1, 1)
    );

    assert!(matches!(
        audit.outcome,
        AttemptOutcome::Completed {
            finish_reason: ModelFinishReason::Stop
        }
    ));
    assert_eq!(model.requests().len(), 2);
    assert_eq!(started_ids(&audit.event_history).len(), 2);
    assert_eq!(
        audit
            .snapshot_history()
            .iter()
            .map(|snapshot| snapshot.identity.retry_number)
            .collect::<Vec<_>>(),
        vec![0, 1]
    );
    assert_ne!(
        audit.snapshot_history()[0].request_id,
        audit.snapshot_history()[1].request_id
    );
    assert_ne!(
        audit.snapshot_history()[0].provisional_message_id,
        audit.snapshot_history()[1].provisional_message_id
    );
    for snapshot in audit.snapshot_history() {
        let expected_owner = rustx_model::snapshot::ModelRequestOwner::Agent {
            identity: snapshot.identity.clone(),
        };
        let start_owner = audit.event_history.iter().find_map(|event| match event {
            RuntimeEvent::ModelRequestStarted {
                request_id, owner, ..
            } if request_id == &snapshot.request_id => Some(owner),
            _ => None,
        });
        assert_eq!(start_owner, Some(&expected_owner));
        let terminal_owner = audit.event_history.iter().find_map(|event| match event {
            RuntimeEvent::ModelRequestCompleted {
                request_id, owner, ..
            }
            | RuntimeEvent::ModelRequestFailed {
                request_id, owner, ..
            } if request_id == &snapshot.request_id => Some(owner),
            _ => None,
        });
        assert_eq!(
            terminal_owner,
            Some(&expected_owner),
            "each terminal identifies the exact request start it settles"
        );
    }
    let relations = crate::scripted_suites::support::audit::assert_primary_input_trace(
        tool_runtime.durable_store().as_ref(),
        &[false, false],
    );
    assert_eq!(
        relations[1],
        rustx::observation::trace::TraceRequestInputRelation::Reuse
    );
    let opened = publication.opened();
    assert_eq!(opened.len(), 2);
    assert_ne!(opened[0].stream_id, opened[1].stream_id);
    assert_eq!(opened[0].request_id, audit.snapshot_history()[0].request_id);
    assert_eq!(opened[1].request_id, audit.snapshot_history()[1].request_id);
    assert_eq!(model.requests()[0], model.requests()[1]);
    assert_eq!(assistant_texts(&audit), ["retained partial", "accepted"]);
    assert!(
        audit
            .event_history
            .iter()
            .any(|event| matches!(event, RuntimeEvent::ModelRequestFailed { usage: None, .. }))
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn transient_backoff_is_deterministic_and_bounded_by_manual_clock() {
    use crate::agent::execution::test_sync::RetryBackoffPause;

    let failure = |number| {
        FakeStep::Emit(transient_failure(
            &format!("temporary failure {number}"),
            None,
        ))
    };
    let model = fake_model(vec![
        vec![FakeStep::Emit(ModelEvent::Started), failure(0)],
        vec![FakeStep::Emit(ModelEvent::Started), failure(1)],
        vec![FakeStep::Emit(ModelEvent::Started), failure(2)],
        vec![
            FakeStep::Emit(ModelEvent::Started),
            FakeStep::Emit(completed()),
        ],
    ]);
    let cancellation = AgentCancellation::new(CancellationReason::UserRequested);
    let tool_runtime = common::tool_runtime(CONVERSATION);
    let publication = common::RecordingPublicationObserver::default();
    let clock = Arc::new(ManualMonotonicClock::new());
    let (pause, mut reached, release) = RetryBackoffPause::install();
    let execution = make_execution(
        continuation_request("attempt-134-backoff", vec![user("seed", "hello")], &model),
        ToolRegistry::new(),
        &cancellation,
        runtime(Vec::new()),
        &tool_runtime,
    )
    .await;
    let mut execution = execution;
    execution.install_publication_policy(
        rustx_host::coalescer::CoalescePolicy::default(),
        clock.clone() as Arc<dyn MonotonicClock>,
    );
    execution.install_retry_backoff_pause(pause);
    let controller_clock = clock.clone();
    let controller = tokio::spawn(async move {
        for (ordinal, delay) in [(1_u32, 2_000_u64), (2, 4_000), (3, 8_000)] {
            reached
                .wait_for(|count| *count >= ordinal)
                .await
                .expect("retry backoff pause remains open");
            release.send(()).expect("release captured retry deadline");
            controller_clock.advance(delay);
        }
    });
    let audit = finish_execution(execution, &tool_runtime, &publication).await;
    controller.await.expect("backoff controller completes");

    assert_eq!(model.requests().len(), 4);
    assert_eq!(
        retry_schedules(&audit.event_history)
            .into_iter()
            .map(|(_, number, delay)| (number, delay))
            .collect::<Vec<_>>(),
        vec![(1, Some(2_000)), (2, Some(4_000)), (3, Some(8_000))]
    );
    assert_eq!(
        audit
            .snapshot_history()
            .iter()
            .map(|snapshot| snapshot.identity.retry_number)
            .collect::<Vec<_>>(),
        vec![0, 1, 2, 3]
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn retry_after_hint_overrides_default_and_is_capped() {
    use crate::agent::execution::test_sync::RetryBackoffPause;

    let model = fake_model(vec![
        vec![
            FakeStep::Emit(ModelEvent::Started),
            FakeStep::Emit(transient_failure("provider retry hint", Some(120_000))),
        ],
        vec![
            FakeStep::Emit(ModelEvent::Started),
            FakeStep::Emit(completed()),
        ],
    ]);
    let cancellation = AgentCancellation::new(CancellationReason::UserRequested);
    let tool_runtime = common::tool_runtime(CONVERSATION);
    let publication = common::RecordingPublicationObserver::default();
    let clock = Arc::new(ManualMonotonicClock::new());
    let (pause, mut reached, release) = RetryBackoffPause::install();
    let mut execution = make_execution(
        continuation_request("attempt-134-hint", vec![user("seed", "hello")], &model),
        ToolRegistry::new(),
        &cancellation,
        runtime(Vec::new()),
        &tool_runtime,
    )
    .await;
    execution.install_publication_policy(
        rustx_host::coalescer::CoalescePolicy::default(),
        clock.clone() as Arc<dyn MonotonicClock>,
    );
    execution.install_retry_backoff_pause(pause);
    let controller_clock = clock.clone();
    let controller = tokio::spawn(async move {
        reached
            .wait_for(|count| *count >= 1)
            .await
            .expect("retry backoff pause remains open");
        release.send(()).expect("release retry deadline");
        controller_clock.advance(60_000);
    });
    let audit = finish_execution(execution, &tool_runtime, &publication).await;
    controller.await.expect("hint controller completes");

    let schedules = retry_schedules(&audit.event_history);
    assert_eq!(schedules.len(), 1);
    assert_eq!(schedules[0].1, 1);
    assert_eq!(schedules[0].2, Some(60_000));
    assert!(schedules[0].0.as_str().ends_with(":0"));
    assert_eq!(model.requests().len(), 2);
}

#[tokio::test]
async fn transient_retry_budget_exhaustion_is_terminal() {
    use crate::observation::model_recovery::{AbortedDraftProvenance, ModelRetryState};

    let model = fake_model(
        (0..4)
            .map(|number| {
                vec![
                    FakeStep::Emit(ModelEvent::Started),
                    FakeStep::Emit(ModelEvent::TextDelta {
                        block_index: ContentBlockIndex::new(0),
                        text: format!("draft {number}"),
                    }),
                    FakeStep::Emit(transient_failure(&format!("failure {number}"), Some(0))),
                ]
            })
            .collect(),
    );
    let cancellation = AgentCancellation::new(CancellationReason::UserRequested);
    let tool_runtime = common::tool_runtime(CONVERSATION);
    let publication = common::RecordingPublicationObserver::default();
    let execution = make_execution(
        continuation_request("attempt-134-budget", vec![user("seed", "hello")], &model),
        ToolRegistry::new(),
        &cancellation,
        runtime(Vec::new()),
        &tool_runtime,
    )
    .await;
    let audit = finish_execution(execution, &tool_runtime, &publication).await;

    assert_eq!(model.requests().len(), 4);
    assert_eq!(started_ids(&audit.event_history).len(), 4);
    assert_eq!(retry_schedules(&audit.event_history).len(), 3);
    let store = tool_runtime.durable_store();
    let cut = store.observation_read_cut().unwrap();
    let (page, ()) = store.transcript_view(&cut, None, 32, |_| ()).unwrap();
    let recovery = page.model_recovery.expect("retry evidence");
    assert_eq!(recovery.drafts.len(), 4);
    assert!(
        recovery.drafts[..3]
            .iter()
            .all(|draft| draft.provenance == Some(AbortedDraftProvenance::Superseded))
    );
    assert_eq!(
        recovery.drafts[3].provenance,
        Some(AbortedDraftProvenance::Failed)
    );
    let [chain] = recovery.chains.as_slice() else {
        panic!("expected one chain")
    };
    assert_eq!(chain.entries.len(), 3);
    assert!(
        chain
            .entries
            .iter()
            .all(|retry| retry.state == ModelRetryState::Closed
                && retry.started_request_id.is_some())
    );
    assert!(matches!(
        audit.outcome,
        AttemptOutcome::Failed {
            error: AttemptFailure::Model { .. }
        }
    ));
    assert!(audit.event_history.iter().all(|event| {
        !matches!(event, RuntimeEvent::ModelRequestStarted { request_id, .. }
            if request_id.as_str().ends_with(":4"))
    }));
}

#[tokio::test]
async fn transient_and_overflow_recovery_share_ordinal_and_budgets() {
    let model = fake_model(vec![
        vec![
            FakeStep::Emit(ModelEvent::Started),
            FakeStep::Emit(transient_failure("before overflow", Some(0))),
        ],
        vec![
            FakeStep::Emit(ModelEvent::Started),
            FakeStep::Emit(overflow_failure()),
        ],
        vec![
            FakeStep::Emit(ModelEvent::Started),
            FakeStep::Emit(transient_failure("after compaction 1", Some(0))),
        ],
        vec![
            FakeStep::Emit(ModelEvent::Started),
            FakeStep::Emit(transient_failure("after compaction 2", Some(0))),
        ],
        vec![
            FakeStep::Emit(ModelEvent::Started),
            FakeStep::Emit(transient_failure("exhausted", Some(0))),
        ],
        vec![
            FakeStep::Emit(ModelEvent::Started),
            FakeStep::Emit(completed()),
        ],
    ]);
    let cancellation = AgentCancellation::new(CancellationReason::UserRequested);
    let tool_runtime = common::tool_runtime(CONVERSATION);
    let publication = common::RecordingPublicationObserver::default();
    let execution = make_execution(
        continuation_request(
            "attempt-134-composition",
            vec![user("seed", "hello")],
            &model,
        ),
        ToolRegistry::new(),
        &cancellation,
        compacting_runtime(vec![FakeSummaryStep::Return("summary".to_owned())]),
        &tool_runtime,
    )
    .await;
    let audit = finish_execution(execution, &tool_runtime, &publication).await;

    assert_eq!(model.requests().len(), 5);
    assert_eq!(
        audit
            .snapshot_history()
            .iter()
            .map(|snapshot| snapshot.identity.retry_number)
            .collect::<Vec<_>>(),
        vec![0, 1, 2, 3, 4]
    );
    assert_eq!(
        audit
            .snapshot_history()
            .iter()
            .map(|s| (s.transient_retries, s.overflow_retries))
            .collect::<Vec<_>>(),
        [(0, 0), (1, 0), (1, 1), (2, 1), (3, 1)]
    );
    let schedules = retry_schedules(&audit.event_history);
    assert_eq!(schedules.len(), 4);
    assert_eq!(
        schedules
            .iter()
            .map(|(_, number, _)| *number)
            .collect::<Vec<_>>(),
        vec![1, 2, 3, 4]
    );
    assert_eq!(
        schedules
            .iter()
            .map(|(_, _, delay)| *delay)
            .collect::<Vec<_>>(),
        vec![Some(0), None, Some(0), Some(0)]
    );
    assert_eq!(
        audit
            .event_history
            .iter()
            .filter(|event| matches!(event, RuntimeEvent::CompactionCompleted { .. }))
            .count(),
        1
    );
    assert!(matches!(
        audit.outcome,
        AttemptOutcome::Failed {
            error: AttemptFailure::Model { .. }
        }
    ));
}

#[tokio::test]
async fn transient_retry_does_not_reset_overflow_budget() {
    let model = fake_model(vec![
        vec![
            FakeStep::Emit(ModelEvent::Started),
            FakeStep::Emit(overflow_failure()),
        ],
        vec![
            FakeStep::Emit(ModelEvent::Started),
            FakeStep::Emit(transient_failure("temporary", Some(0))),
        ],
        vec![
            FakeStep::Emit(ModelEvent::Started),
            FakeStep::Emit(overflow_failure()),
        ],
    ]);
    let cancellation = AgentCancellation::new(CancellationReason::UserRequested);
    let tool_runtime = common::tool_runtime(CONVERSATION);
    let publication = common::RecordingPublicationObserver::default();
    let execution = make_execution(
        continuation_request(
            "attempt-134-overflow-budget",
            vec![user("seed", "hello")],
            &model,
        ),
        ToolRegistry::new(),
        &cancellation,
        compacting_runtime(vec![FakeSummaryStep::Return("summary".to_owned())]),
        &tool_runtime,
    )
    .await;
    let audit = finish_execution(execution, &tool_runtime, &publication).await;

    let requests = model.requests();
    assert_ne!(
        requests[0], requests[1],
        "overflow authorizes a new semantic input"
    );
    assert_eq!(
        requests[1], requests[2],
        "transient retry retains the post-compaction input"
    );
    let snapshots = audit.snapshot_history();
    assert_ne!(
        snapshots[0].semantic_input_fingerprint,
        snapshots[1].semantic_input_fingerprint
    );
    assert_eq!(
        snapshots[1].semantic_input_fingerprint,
        snapshots[2].semantic_input_fingerprint
    );
    assert_eq!(snapshots[1].request_context_ids.len(), 2);
    let [status_id, reminder_id] = snapshots[1].request_context_ids.as_slice() else {
        unreachable!()
    };
    let status = snapshots[1]
        .contributions
        .iter()
        .find(|entry| &entry.message_id == status_id)
        .unwrap();
    let metadata = status.metadata.agent_status_metadata().unwrap();
    assert_eq!(
        metadata.compaction_generation(),
        snapshots[1].history_cut.activation.0
    );
    assert!(
        metadata
            .time_reasons()
            .contains(&rustx_transcript::context::status::TimeReminderReason::AfterCompaction)
    );
    assert_eq!(snapshots[1].contributions, snapshots[2].contributions);
    assert!(
        snapshots[2].request_context_ids.is_empty(),
        "transient retry appends no new canonical context"
    );
    for index in 1..=2 {
        let reminders = snapshots[index]
            .contributions
            .iter()
            .filter(|contribution| &contribution.message_id == reminder_id)
            .collect::<Vec<_>>();
        assert_eq!(reminders.len(), 1);
        assert_eq!(
            reminders[0].producer,
            ContextContributorIdentity::Native(NativeContextContributor::PermissionReminder),
            "both starts select the same canonical permission reminder"
        );
        assert_eq!(
            requests[index]
                .messages
                .iter()
                .filter(|message| message.canonical_id() == Some(reminder_id))
                .count(),
            1,
            "each selected request includes the exact reminder identity once"
        );
    }
    for id in &snapshots[0].request_context_ids {
        for request in &requests {
            assert_eq!(
                request
                    .messages
                    .iter()
                    .filter(|m| m.canonical_id() == Some(id))
                    .count(),
                1
            );
        }
    }
    assert_eq!(model.requests().len(), 3);
    assert_eq!(
        audit
            .snapshot_history()
            .iter()
            .map(|snapshot| snapshot.identity.retry_number)
            .collect::<Vec<_>>(),
        vec![0, 1, 2]
    );
    assert_eq!(
        audit
            .event_history
            .iter()
            .filter(|event| matches!(event, RuntimeEvent::CompactionCompleted { .. }))
            .count(),
        1
    );
    assert_eq!(retry_schedules(&audit.event_history).len(), 2);
    assert!(matches!(
        audit.outcome,
        AttemptOutcome::Failed {
            error: AttemptFailure::Model { .. }
        }
    ));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn inbound_during_backoff_is_not_inserted_into_frozen_retry() {
    use crate::agent::execution::test_sync::RetryBackoffPause;

    let model = fake_model(vec![
        vec![
            FakeStep::Emit(ModelEvent::Started),
            FakeStep::Emit(transient_failure("temporary", Some(0))),
        ],
        vec![
            FakeStep::Emit(ModelEvent::Started),
            FakeStep::Emit(completed()),
        ],
        vec![
            FakeStep::Emit(ModelEvent::Started),
            FakeStep::Emit(completed()),
        ],
    ]);
    let cancellation = AgentCancellation::new(CancellationReason::UserRequested);
    let tool_runtime = common::tool_runtime(CONVERSATION);
    let publication = common::RecordingPublicationObserver::default();
    let clock = Arc::new(ManualMonotonicClock::new());
    let (pause, mut reached, release) = RetryBackoffPause::install();
    let execution = make_execution(
        continuation_request("attempt-134-inbound", vec![user("seed", "hello")], &model),
        ToolRegistry::new(),
        &cancellation,
        runtime(Vec::new()),
        &tool_runtime,
    )
    .await;
    let mut execution = execution;
    execution.install_publication_policy(
        rustx_host::coalescer::CoalescePolicy::default(),
        clock.clone() as Arc<dyn MonotonicClock>,
    );
    execution.install_retry_backoff_pause(pause);
    let mailbox = tool_runtime.mailbox();
    let controller_clock = clock.clone();
    let controller = tokio::spawn(async move {
        reached
            .wait_for(|count| *count >= 1)
            .await
            .expect("retry pause remains open");
        mailbox
            .enqueue(support::fake::inbound_message(
                "late-inbound",
                "arrived during backoff",
                rustx_transcript::message::types::UserSource::Human,
            ))
            .expect("late inbound is accepted into the mailbox");
        release.send(()).expect("release retry deadline");
        controller_clock.advance(0);
    });
    let audit = finish_execution(execution, &tool_runtime, &publication).await;
    controller.await.expect("inbound controller completes");

    let requests = model.requests();
    assert_eq!(requests.len(), 3);
    assert!(!requests[1].messages.iter().any(|message| {
        matches!(message, rustx_model::input::ModelInputMessage::Canonical(MessageBlock::User(message)) if message.id == MessageId::new("late-inbound"))
    }));
    assert!(requests[2].messages.iter().any(|message| {
        matches!(message, rustx_model::input::ModelInputMessage::Canonical(MessageBlock::User(message)) if message.id == MessageId::new("late-inbound"))
    }));
    assert_eq!(
        audit
            .snapshot_history()
            .iter()
            .map(|snapshot| snapshot.identity.retry_number)
            .collect::<Vec<_>>(),
        vec![0, 1, 0]
    );
}

#[tokio::test]
async fn proactive_compaction_refreshes_time_once_before_transient_retry() {
    let model = fake_model(vec![
        vec![
            FakeStep::Emit(ModelEvent::Started),
            FakeStep::Emit(transient_failure("temporary", Some(0))),
        ],
        vec![
            FakeStep::Emit(ModelEvent::Started),
            FakeStep::Emit(completed()),
        ],
    ]);
    let cancellation = AgentCancellation::new(CancellationReason::UserRequested);
    let tool_runtime = common::tool_runtime(CONVERSATION);
    let publication = common::RecordingPublicationObserver::default();
    let history = (0..5)
        .map(|index| user(&format!("seed-{index}"), "history"))
        .collect();
    let mut request = continuation_request("attempt-post-compaction-time", history, &model);
    request.model = support::attempt_model_with_window(model.clone(), "fake-model", 10_000_000, 1);
    let execution = make_execution(
        request,
        ToolRegistry::new(),
        &cancellation,
        compacting_runtime(vec![FakeSummaryStep::Return("summary".to_owned())]),
        &tool_runtime,
    )
    .await;
    let audit = finish_execution(execution, &tool_runtime, &publication).await;
    assert!(matches!(audit.outcome, AttemptOutcome::Completed { .. }));
    let requests = model.requests();
    assert_eq!(requests.len(), 2);
    assert_eq!(requests[0], requests[1]);
    let metadata = requests[0]
        .messages
        .iter()
        .filter_map(|message| message.as_canonical()?.agent_status_metadata())
        .collect::<Vec<_>>();
    assert_eq!(metadata.len(), 1);
    assert_eq!(metadata[0].compaction_generation(), 1);
    assert_eq!(
        metadata[0].time_reasons(),
        &[rustx_transcript::context::status::TimeReminderReason::AfterCompaction]
    );
    let snapshots = audit.snapshot_history();
    assert_eq!(snapshots[0].contributions, snapshots[1].contributions);
    assert_eq!(snapshots[1].request_context_ids.len(), 0);
}

#[tokio::test]
async fn transient_retry_does_not_regenerate_status_or_contributors() {
    let model = fake_model(vec![
        vec![
            FakeStep::Emit(ModelEvent::Started),
            FakeStep::Emit(transient_failure("temporary", Some(0))),
        ],
        vec![
            FakeStep::Emit(ModelEvent::Started),
            FakeStep::Emit(completed()),
        ],
    ]);
    let contributor_calls = Arc::new(AtomicUsize::new(0));
    let calls = contributor_calls.clone();
    let mut assembly = ContextAssembly::new();
    assembly
        .register_extension(
            "issue134.frozen",
            Some("package-1".to_owned()),
            Arc::new(move |_: &rustx::context::ContributorInputSnapshot| {
                calls.fetch_add(1, Ordering::SeqCst);
                Ok(vec![ContextProposal::UserMessage(UserMessageProposal {
                    content: vec![UserContentBlock::Text(TextBlock {
                        text: "accepted contributor".to_owned(),
                    })],
                })])
            }),
        )
        .expect("register extension contributor");
    let seam = AgentStatusTestSeam::new();
    let status_engine =
        AgentStatusEngine::new(AgentStatusConfig::default(), Arc::new(FixedStatusClock))
            .with_test_seam(seam.clone());
    let context_engine = ContextEngine::new(
        ContextConfig {
            context_window_tokens: 10_000_000,
            reserve_tokens: 0,
            keep_recent_tokens: 0,
        },
        Arc::new(ScriptedEstimator::new(10, 10, 10)),
    )
    .expect("valid context configuration");
    let runtime = ContextRuntime::with_scripted_summarizer_and_assembly(
        context_engine,
        Arc::new(FakeContextSummarizer::new(Vec::new())),
        Some(status_engine),
        assembly,
        CompactionBudgets::new(1, 1, 1_000_000),
    );
    let cancellation = AgentCancellation::new(CancellationReason::UserRequested);
    let tool_runtime = common::tool_runtime(CONVERSATION);
    let publication = common::RecordingPublicationObserver::default();
    let execution = make_execution(
        fresh_request(
            "attempt-134-status",
            vec![fresh_user("fresh-inbound", "new work")],
            &model,
            "fresh-inbound",
        ),
        ToolRegistry::new(),
        &cancellation,
        runtime,
        &tool_runtime,
    )
    .await;
    let audit = finish_execution(execution, &tool_runtime, &publication).await;

    assert_eq!(model.requests().len(), 2);
    assert_eq!(model.requests()[0], model.requests()[1]);
    assert_eq!(contributor_calls.load(Ordering::SeqCst), 1);
    assert_eq!(seam.capture_count(AgentStatusModuleId::Time), 1);
    assert_eq!(seam.evaluate_count(AgentStatusModuleId::Time), 1);
    assert_eq!(
        audit.snapshot_history()[0].context_generation,
        audit.snapshot_history()[1].context_generation
    );
    assert_eq!(
        audit.snapshot_history()[0].contributions,
        audit.snapshot_history()[1].contributions
    );
}

#[tokio::test]
async fn phase_b_failed_partial_is_retained_before_retry() {
    let model = fake_model(vec![
        vec![
            FakeStep::Emit(ModelEvent::Started),
            FakeStep::Emit(ModelEvent::TextDelta {
                block_index: ContentBlockIndex::new(0),
                text: "failed partial".to_owned(),
            }),
            FakeStep::Emit(transient_transport_failure("temporary", Some(0))),
        ],
        vec![
            FakeStep::Emit(ModelEvent::Started),
            FakeStep::Emit(ModelEvent::TextDelta {
                block_index: ContentBlockIndex::new(0),
                text: "final answer".to_owned(),
            }),
            FakeStep::Emit(completed()),
        ],
    ]);
    let cancellation = AgentCancellation::new(CancellationReason::UserRequested);
    let tool_runtime = common::tool_runtime(CONVERSATION);
    let publication = common::RecordingPublicationObserver::default();
    let execution = make_execution(
        continuation_request(
            "attempt-134-publication",
            vec![user("seed", "hello")],
            &model,
        ),
        ToolRegistry::new(),
        &cancellation,
        runtime(Vec::new()),
        &tool_runtime,
    )
    .await;
    let audit = finish_execution(execution, &tool_runtime, &publication).await;

    assert_eq!(model.requests().len(), 2);
    assert_eq!(audit.snapshot_history().len(), 2);
    let r0 = audit.snapshot_history()[0].request_id.clone();
    let r1 = audit.snapshot_history()[1].request_id.clone();
    assert_ne!(r0, r1);
    assert_eq!(
        audit
            .snapshot_history()
            .iter()
            .map(|snapshot| snapshot.identity.retry_number)
            .collect::<Vec<_>>(),
        vec![0, 1]
    );
    assert_eq!(
        retry_schedules(&audit.event_history),
        vec![(r0.clone(), 1, Some(0))]
    );
    assert!(audit.event_history.iter().any(|event| matches!(
        event,
        RuntimeEvent::ModelRequestFailed {
            request_id,
            error,
            ..
        } if request_id == &r0
            && error.kind == ModelErrorKind::Transport
            && error.retry_disposition == ModelRetryDisposition::Transient
    )));
    let trace = publication.trace();
    assert!(matches!(
        trace.as_slice(),
        [
            common::PublicationObservation::Opened(_),
            common::PublicationObservation::Opened(_),
        ]
    ));
    assert_eq!(
        assistant_texts(&audit),
        vec!["failed partial", "final answer"]
    );
    assert_eq!(
        audit
            .event_history
            .iter()
            .filter_map(|event| match event {
                RuntimeEvent::AssistantMessageCommitted { aborted, .. } => Some(*aborted),
                _ => None,
            })
            .collect::<Vec<_>>(),
        [true, false],
    );
    assert!(!publication.released_text().contains("failed partial"));
}

#[tokio::test]
async fn failed_tool_call_proposal_never_executes() {
    let scripted = ScriptedCall {
        id: "failed-call",
        tool_id: "tool-alpha",
        name: "alpha",
        arguments: serde_json::json!({}),
    };
    let first = std::iter::once(FakeStep::Emit(ModelEvent::Started))
        .chain(
            tool_call_events(0, &scripted)
                .into_iter()
                .map(FakeStep::Emit),
        )
        .chain(std::iter::once(FakeStep::Emit(
            transient_transport_failure("temporary", Some(0)),
        )))
        .collect();
    let model = fake_model(vec![
        first,
        vec![
            FakeStep::Emit(ModelEvent::Started),
            FakeStep::Emit(completed()),
        ],
    ]);
    let fake_tool = FakeTool::new(
        common::tool("alpha", "tool-alpha"),
        support::fake::success_result("should not run"),
    );
    let calls = fake_tool.calls();
    let mut tools = ToolRegistry::new();
    fake_tool.register(&mut tools);
    let cancellation = AgentCancellation::new(CancellationReason::UserRequested);
    let tool_runtime = common::tool_runtime(CONVERSATION);
    let publication = common::RecordingPublicationObserver::default();
    let execution = make_execution(
        continuation_request(
            "attempt-134-tool-proposal",
            vec![user("seed", "hello")],
            &model,
        ),
        tools,
        &cancellation,
        runtime(Vec::new()),
        &tool_runtime,
    )
    .await;
    let audit = finish_execution(execution, &tool_runtime, &publication).await;

    assert!(calls.borrow().is_empty(), "failed proposal never executes");
    assert!(audit.event_history.iter().all(|event| {
        !matches!(
            event,
            RuntimeEvent::ToolExecutionStarted { .. } | RuntimeEvent::ToolExecutionCompleted { .. }
        )
    }));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn cancellation_during_retry_backoff_prevents_next_start() {
    use crate::agent::execution::test_sync::RetryBackoffPause;

    let model = fake_model(vec![
        vec![
            FakeStep::Emit(ModelEvent::Started),
            FakeStep::Emit(transient_failure("temporary", None)),
        ],
        vec![
            FakeStep::Emit(ModelEvent::Started),
            FakeStep::Emit(completed()),
        ],
    ]);
    let cancellation = AgentCancellation::new(CancellationReason::UserRequested);
    let tool_runtime = common::tool_runtime(CONVERSATION);
    let publication = common::RecordingPublicationObserver::default();
    let clock = Arc::new(ManualMonotonicClock::new());
    let (pause, mut reached, release) = RetryBackoffPause::install();
    let execution = make_execution(
        continuation_request(
            "attempt-134-cancel-backoff",
            vec![user("seed", "hello")],
            &model,
        ),
        ToolRegistry::new(),
        &cancellation,
        runtime(Vec::new()),
        &tool_runtime,
    )
    .await;
    let mut execution = execution;
    execution.install_publication_policy(
        rustx_host::coalescer::CoalescePolicy::default(),
        clock as Arc<dyn MonotonicClock>,
    );
    execution.install_retry_backoff_pause(pause);
    let controller_cancellation = cancellation.clone();
    let controller = tokio::spawn(async move {
        reached
            .wait_for(|count| *count >= 1)
            .await
            .expect("retry deadline captured");
        controller_cancellation.cancel();
        release.send(()).expect("release cancelled backoff");
    });
    let audit = finish_execution(execution, &tool_runtime, &publication).await;
    controller.await.expect("cancellation controller completes");

    assert_eq!(model.requests().len(), 1);
    assert_eq!(started_ids(&audit.event_history).len(), 1);
    assert_eq!(retry_schedules(&audit.event_history).len(), 1);
    assert_eq!(
        audit
            .event_history
            .iter()
            .filter(|event| matches!(event, RuntimeEvent::AttemptCancelled { .. }))
            .count(),
        1
    );
    assert!(matches!(
        audit.event_history.last(),
        Some(RuntimeEvent::AttemptCancelled { .. })
    ));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn cancellation_at_retry_start_frontier_uses_normal_arbitration() {
    use crate::agent::execution::test_sync::StartBoundaryPause;

    let model = fake_model(vec![
        vec![
            FakeStep::Emit(ModelEvent::Started),
            FakeStep::Emit(transient_failure("temporary", Some(0))),
        ],
        vec![
            FakeStep::Emit(ModelEvent::Started),
            FakeStep::Emit(completed()),
        ],
    ]);
    let cancellation = AgentCancellation::new(CancellationReason::UserRequested);
    let tool_runtime = common::tool_runtime(CONVERSATION);
    let publication = common::RecordingPublicationObserver::default();
    let (pause, pre_start, _) = StartBoundaryPause::install(true, false);
    let mut pre_start = pre_start.expect("pre-start phase installed");
    let execution = make_execution(
        continuation_request(
            "attempt-134-cancel-frontier",
            vec![user("seed", "hello")],
            &model,
        ),
        ToolRegistry::new(),
        &cancellation,
        runtime(Vec::new()),
        &tool_runtime,
    )
    .await;
    let mut execution = execution;
    execution.install_start_boundary_pause(pause);
    let controller_cancellation = cancellation.clone();
    let controller = tokio::spawn(async move {
        pre_start.await_park(1).await;
        pre_start.release();
        pre_start.await_park(2).await;
        controller_cancellation.cancel();
        pre_start.release();
    });
    let audit = finish_execution(execution, &tool_runtime, &publication).await;
    controller.await.expect("frontier controller completes");

    assert_eq!(model.requests().len(), 1);
    assert_eq!(started_ids(&audit.event_history).len(), 1);
    assert_eq!(retry_schedules(&audit.event_history).len(), 1);
    assert!(matches!(
        audit.outcome,
        AttemptOutcome::Cancelled {
            reason: CancellationReason::UserRequested
        }
    ));
}

#[tokio::test]
async fn failed_request_usage_is_latest_known_snapshot_and_not_duplicated() {
    let model = fake_model(vec![
        vec![
            FakeStep::Emit(ModelEvent::Started),
            FakeStep::Emit(ModelEvent::UsageUpdate {
                usage: ModelUsage {
                    input_tokens: Some(10),
                    output_tokens: Some(2),
                    total_tokens: Some(12),
                    details: None,
                },
            }),
            FakeStep::Emit(ModelEvent::UsageUpdate {
                usage: ModelUsage {
                    input_tokens: Some(11),
                    output_tokens: Some(3),
                    total_tokens: Some(14),
                    details: None,
                },
            }),
            FakeStep::Emit(transient_failure("temporary", Some(0))),
        ],
        vec![
            FakeStep::Emit(ModelEvent::Started),
            FakeStep::Emit(completed_with_usage(20, 4)),
        ],
    ]);
    let cancellation = AgentCancellation::new(CancellationReason::UserRequested);
    let tool_runtime = common::tool_runtime(CONVERSATION);
    let publication = common::RecordingPublicationObserver::default();
    let execution = make_execution(
        continuation_request("attempt-134-usage", vec![user("seed", "hello")], &model),
        ToolRegistry::new(),
        &cancellation,
        runtime(Vec::new()),
        &tool_runtime,
    )
    .await;
    let audit = finish_execution(execution, &tool_runtime, &publication).await;

    let failed_usage = audit.event_history.iter().find_map(|event| match event {
        RuntimeEvent::ModelRequestFailed { usage, .. } => usage.clone(),
        _ => None,
    });
    assert_eq!(
        failed_usage,
        Some(ModelUsage {
            input_tokens: Some(11),
            output_tokens: Some(3),
            total_tokens: Some(14),
            details: None,
        })
    );
    assert_eq!(
        audit
            .event_history
            .iter()
            .filter_map(|event| match event {
                RuntimeEvent::ModelRequestFailed { usage, .. } => Some(usage.clone()),
                _ => None,
            })
            .count(),
        1
    );
    assert!(audit.event_history.iter().any(|event| {
        matches!(
            event,
            RuntimeEvent::ModelRequestCompleted {
                usage: Some(ModelUsage {
                    input_tokens: Some(20),
                    output_tokens: Some(4),
                    total_tokens: Some(24),
                    ..
                }),
                ..
            }
        )
    }));

    let no_usage_model = fake_model(vec![vec![
        FakeStep::Emit(ModelEvent::Started),
        FakeStep::Emit(transient_failure("no usage evidence", Some(0))),
    ]]);
    let no_usage_tool_runtime = common::tool_runtime(CONVERSATION);
    let no_usage_publication = common::RecordingPublicationObserver::default();
    let no_usage_execution = make_execution(
        continuation_request(
            "attempt-134-no-usage",
            vec![user("seed-no-usage", "hello")],
            &no_usage_model,
        ),
        ToolRegistry::new(),
        &cancellation,
        runtime(Vec::new()),
        &no_usage_tool_runtime,
    )
    .await;
    let no_usage_audit = finish_execution(
        no_usage_execution,
        &no_usage_tool_runtime,
        &no_usage_publication,
    )
    .await;
    assert!(
        no_usage_audit
            .event_history
            .iter()
            .any(|event| { matches!(event, RuntimeEvent::ModelRequestFailed { usage: None, .. }) })
    );
}

#[tokio::test]
async fn transient_retry_preserves_frozen_provider_continuation() {
    let continuation =
        rustx_transcript::runtime::continuation::OpenAiResponsesContinuation::Stored {
            previous_response_id: "response-134".to_owned(),
        };
    let call = ScriptedCall {
        id: "continuation-call",
        tool_id: "tool-alpha",
        name: "alpha",
        arguments: serde_json::json!({}),
    };
    let first_turn = std::iter::once(FakeStep::Emit(ModelEvent::Started))
        .chain(std::iter::once(FakeStep::Emit(
            ModelEvent::ContinuationState {
                block_index: ContentBlockIndex::new(0),
                state: rustx_transcript::runtime::continuation::ProviderContinuationState::OpenAiResponses(
                    continuation.clone(),
                ),
            },
        )))
        .chain(tool_call_events(1, &call).into_iter().map(FakeStep::Emit))
        .chain(std::iter::once(FakeStep::Emit(ModelEvent::Completed {
            finish_reason: ModelFinishReason::ToolCalls,
            usage: None,
        })))
        .collect();
    let model = fake_model(vec![
        first_turn,
        vec![
            FakeStep::Emit(ModelEvent::Started),
            FakeStep::Emit(transient_failure("temporary", Some(0))),
        ],
        vec![
            FakeStep::Emit(ModelEvent::Started),
            FakeStep::Emit(completed()),
        ],
    ]);
    let mut tools = ToolRegistry::new();
    FakeTool::new(
        common::tool("alpha", "tool-alpha"),
        support::fake::success_result("tool result"),
    )
    .register(&mut tools);
    let cancellation = AgentCancellation::new(CancellationReason::UserRequested);
    let tool_runtime = common::tool_runtime(CONVERSATION);
    let publication = common::RecordingPublicationObserver::default();
    let mut input = continuation_request(
        "attempt-134-continuation",
        vec![user("seed", "hello")],
        &model,
    );
    input.model = support::model::fixture_session_model(
        &[support::model::FixtureModel::text(
            "fixture/fake-model",
            rustx_declarations::model::protocol::ModelProtocol::OpenAiResponses,
        )
        .with_context_window(10_000_000)
        .with_max_output_tokens(512)],
        "fixture/fake-model",
        &support::model::ScriptedAdapterFactory::new(model.clone()),
    )
    .snapshot()
    .unwrap();
    let execution = make_execution(
        input,
        tools,
        &cancellation,
        runtime(Vec::new()),
        &tool_runtime,
    )
    .await;
    let audit = finish_execution(execution, &tool_runtime, &publication).await;

    let requests = model.requests();
    assert_eq!(requests.len(), 3);
    assert_eq!(
        requests[1].continuation,
        Some(
            rustx_transcript::runtime::continuation::ProviderContinuationState::OpenAiResponses(
                continuation.clone(),
            ),
        )
    );
    assert_eq!(requests[2].continuation, requests[1].continuation);
    assert_eq!(
        audit
            .snapshot_history()
            .iter()
            .map(|snapshot| snapshot.identity.retry_number)
            .collect::<Vec<_>>(),
        vec![0, 0, 1]
    );
}

#[test]
fn retry_schedule_wire_shape_has_failed_request_and_no_next_request_id() {
    let event = RuntimeEvent::ModelRetryScheduled {
        failed_request_id: RequestId::new("request-r0"),
        retry_number: 1,
        retry_delay_ms: Some(2_000),
        recovery: rustx_events::types::ModelRetryRecovery::TransientBackoff,
        retry_index: 1,
        retry_max: 3,
    };
    let value = serde_json::to_value(event).expect("serialize retry schedule");
    assert_eq!(value["failed_request_id"], "request-r0");
    assert_eq!(value["retry_number"], 1);
    assert_eq!(value["retry_delay_ms"], 2_000);
    assert!(value.get("next_request_id").is_none());
}

#[tokio::test]
async fn corrective_overflow_transient_retry_retains_latest_input_and_context() {
    use rustx_transcript::tools::todo::{TodoStatus, TodoTask};

    let model = fake_model(vec![
        vec![
            FakeStep::Emit(ModelEvent::Started),
            FakeStep::Emit(ModelEvent::Failed {
                error: ModelError::malformed_tool_proposal(
                    rustx_model::error::MalformedToolProposalSource::StreamAssembly,
                    "missing usable call id",
                ),
            }),
        ],
        vec![
            FakeStep::Emit(ModelEvent::Started),
            FakeStep::Emit(overflow_failure()),
        ],
        vec![
            FakeStep::Emit(ModelEvent::Started),
            FakeStep::Emit(transient_failure("temporary", Some(0))),
        ],
        vec![
            FakeStep::Emit(ModelEvent::Started),
            FakeStep::Emit(completed()),
        ],
    ]);
    let cancellation = AgentCancellation::new(CancellationReason::UserRequested);
    let fixture = common::native_fixture();
    let tool_runtime = &fixture.runtime;
    let batch = tool_runtime.todos().unwrap().open_batch().unwrap();
    let snapshot = batch.test_writer().replace_direct(vec![TodoTask {
        content: "Finish the parser".into(),
        status: TodoStatus::Pending,
    }]);
    batch.settle(&[common::todo_result_message("seed-todo", &snapshot)]);
    let publication = common::RecordingPublicationObserver::default();
    let execution = make_execution(
        AgentExecutionRequest {
            conversation_id: tool_runtime.conversation_id().clone(),
            ..continuation_request(
                "attempt-composed-correction",
                vec![user("seed", "hello")],
                &model,
            )
        },
        ToolRegistry::new(),
        &cancellation,
        compacting_runtime(vec![FakeSummaryStep::Return("summary".into())]),
        tool_runtime,
    )
    .await;
    let audit = finish_execution(execution, tool_runtime, &publication).await;
    let requests = model.requests();
    assert_eq!(requests.len(), 4, "{:?}", audit.outcome);
    assert!(requests[0].effective_system_prompt.contains("todo"));
    assert!(
        requests
            .iter()
            .all(|request| request.effective_system_prompt == requests[0].effective_system_prompt),
        "request-only feedback never changes the Effective System Prompt"
    );
    assert_eq!(runtime_feedback(&requests[0]), None);
    let hints = requests[1..]
        .iter()
        .map(|request| runtime_feedback(request).expect("the corrective hint is the tail"))
        .collect::<Vec<_>>();
    assert_eq!(
        hints.len(),
        3,
        "every actual request of the corrective generation carries the hint"
    );
    for hint in &hints {
        assert!(
            hint.contains("[runtime generation feedback]"),
            "unexpected feedback: {hint}"
        );
    }
    assert_eq!(hints[0], hints[1]);
    assert_eq!(hints[1], hints[2]);
    assert_ne!(requests[1].messages, requests[2].messages);
    assert_eq!(requests[2], requests[3]);
    let snapshots = audit.snapshot_history();
    assert_eq!(
        snapshots
            .iter()
            .map(|s| s.identity.retry_number)
            .collect::<Vec<_>>(),
        vec![0, 1, 2, 3]
    );
    assert_eq!(
        snapshots[2].semantic_input_fingerprint,
        snapshots[3].semantic_input_fingerprint
    );
    assert!(
        snapshots[1].request_context_ids.is_empty(),
        "corrective retry adds no canonical context"
    );
    assert_eq!(snapshots[2].request_context_ids.len(), 2);
    let [status_id, reminder_id] = snapshots[2].request_context_ids.as_slice() else {
        unreachable!()
    };
    let status = snapshots[2]
        .contributions
        .iter()
        .find(|entry| &entry.message_id == status_id)
        .unwrap();
    let metadata = status.metadata.agent_status_metadata().unwrap();
    assert_eq!(
        metadata.compaction_generation(),
        snapshots[2].history_cut.activation.0
    );
    assert!(
        metadata
            .time_reasons()
            .contains(&rustx_transcript::context::status::TimeReminderReason::AfterCompaction)
    );
    assert_eq!(snapshots[2].contributions, snapshots[3].contributions);
    assert_eq!(
        metadata.todo_reason(),
        Some(rustx_transcript::context::status::TodoReminderReason::Restore)
    );
    let head = fixture
        .store
        .latest_contribution_emission(
            &status.producer,
            rustx_transcript::context::status::TODO_STATUS_EMISSION_KEY,
        )
        .unwrap()
        .unwrap();
    assert_eq!(&head.canonical_message_id, status_id);
    assert_eq!(head.logical_step_origin, 1);
    assert_eq!(head.request_id, snapshots[2].request_id);
    let context = snapshots[2]
        .request_context_ids
        .iter()
        .map(|id| {
            audit
                .messages()
                .iter()
                .find(|message| message.id() == id)
                .unwrap()
                .clone()
        })
        .collect::<Vec<_>>();
    let through = fixture.store.presentation_frontier().unwrap();
    assert!(
        fixture
            .store
            .commit_model_turn_start(&context, &snapshots[2], chrono::Utc::now())
            .is_err()
    );
    assert_eq!(fixture.store.presentation_frontier().unwrap(), through);
    let emission = fixture
        .store
        .read_events(Some(head.event_sequence - 1), 1)
        .unwrap()
        .events
        .pop()
        .unwrap();
    assert_eq!(emission.sequence, head.event_sequence);
    assert!(
        matches!(emission.event, RuntimeEvent::ContextContributionEmitted { message_id, request_id, .. } if &message_id==status_id && request_id==head.request_id)
    );
    let emitted = audit.event_history.iter().filter(|event| matches!(event,
        RuntimeEvent::ContextContributionEmitted { message_id, .. } if message_id == status_id
    )).count();
    assert_eq!(emitted, 1);
    assert!(
        snapshots[3].request_context_ids.is_empty(),
        "transient retry appends no new canonical context"
    );
    for index in 2..=3 {
        let reminders = snapshots[index]
            .contributions
            .iter()
            .filter(|contribution| &contribution.message_id == reminder_id)
            .collect::<Vec<_>>();
        assert_eq!(reminders.len(), 1);
        assert_eq!(
            reminders[0].producer,
            ContextContributorIdentity::Native(NativeContextContributor::PermissionReminder),
            "both starts select the same canonical permission reminder"
        );
        assert_eq!(
            requests[index]
                .messages
                .iter()
                .filter(|message| message.canonical_id() == Some(reminder_id))
                .count(),
            1,
            "each selected request includes the exact reminder identity once"
        );
    }
    for id in &snapshots[0].request_context_ids {
        for request in &requests {
            assert_eq!(
                request
                    .messages
                    .iter()
                    .filter(|m| m.canonical_id() == Some(id))
                    .count(),
                1
            );
        }
    }
    assert_eq!(started_ids(&audit.event_history).len(), 4);
    assert_eq!(
        audit
            .event_history
            .iter()
            .filter(|e| matches!(e, RuntimeEvent::CompactionCompleted { .. }))
            .count(),
        1
    );
    assert!(matches!(audit.outcome, AttemptOutcome::Completed { .. }));
}
