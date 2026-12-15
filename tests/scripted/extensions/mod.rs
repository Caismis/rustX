//! Issue #256: the closed launch-scoped Native Agent Extension composition.
//!
//! This domain owns the *composition* contracts of optional Agent
//! augmentation: what an empty extension set does to an ordinary runtime,
//! and that a composed extension still reaches the model through its real
//! native owner. It deliberately does not re-prove the Agent Status module
//! semantics owned by [`super::agent::status`] and
//! [`super::background`]; it proves that migrating Agent Status under
//! `extensions` changed neither.
//!
//! Every interleaving here is decided by explicit gates — watches, channels,
//! and the registry's own authoritative state — never by a sleep.

use rustx::durable::{CanonicalStore, InboxStore, JournalStore, ObservationStore};
mod contribution;
mod schedule;

#[tokio::test]
async fn goal84_natural_intent_creates_from_human_with_stable_tools_and_current_context() {
    let extensions = direct_goal();
    let (_dir, runtime) =
        todo_tool_runtime("conv_e676044a-be02-7f84-92a4-1d66bc24ce9e", &extensions);
    let create = ScriptedCall {
        id: "create",
        tool_id: "native.create_goal",
        name: "create_goal",
        arguments: serde_json::json!({"objective": "Keep working until delivery"}),
    };
    let block = ScriptedCall {
        id: "block",
        tool_id: "native.update_goal",
        name: "update_goal",
        arguments: serde_json::json!({"action": "blocked", "goal_id": "goal-1", "revision": 1, "blocked_reason": "Need credentials"}),
    };
    let model = fake_model(vec![
        tool_turn(&[create]),
        tool_turn(&[scripted("read-goal", "native.get_goal", "get_goal")]),
        tool_turn(&[block]),
        stop_turn(),
    ]);
    let (result, _) = run_with_text(
        &extensions,
        &runtime,
        ToolRegistry::new(),
        model.clone(),
        "Keep working until delivery",
    )
    .await;
    assert!(
        matches!(result.outcome, AttemptOutcome::Completed { .. }),
        "{:?}",
        result.outcome
    );
    let requests = model.requests();
    assert_eq!(requests.len(), 4);
    for request in &requests {
        assert_eq!(request.tools, requests[0].tools);
        assert_eq!(
            request
                .tools
                .iter()
                .map(|tool| tool.name.as_str())
                .collect::<Vec<_>>(),
            ["get_goal", "create_goal", "update_goal", "codemode"]
        );
    }
    let observed = |request: &rustx::model::ModelRequest| {
        request
            .messages
            .iter()
            .filter_map(|input| match input.as_canonical() {
                Some(MessageBlock::User(user)) => match &user.kind {
                    InboundKind::Context(ContextKind::GoalStatus(goal)) => {
                        assert_eq!(user.source, UserSource::Runtime);
                        Some(goal.reference.revision)
                    }
                    _ => None,
                },
                _ => None,
            })
            .last()
    };
    assert_eq!(observed(&requests[0]), None);
    assert_eq!(observed(&requests[1]), Some(1));
    assert_eq!(
        observed(&requests[3]),
        Some(2),
        "historical Goal observation cannot suppress a fresh revision"
    );
    assert_eq!(
        observed(&requests[2]),
        Some(1),
        "unchanged state is still sampled for the new step"
    );
    let goal = runtime.goal().unwrap().view().unwrap();
    let goal = goal.current.unwrap();
    assert_eq!(goal.phase, rustx::goal::GoalPhase::Blocked);
    assert_eq!(goal.autonomous_rounds_consumed, 0);
    assert_eq!(
        goal.origin,
        rustx::goal::GoalOrigin::HumanAttempt {
            message_id: MessageId::new("ext256-inbound"),
            attempt_id: AttemptId::new("ext256-attempt")
        }
    );
}

/// Issue #351 requirements 1, 15, 16 and 17.
///
/// An explicit typed Create while the runtime is safely idle makes ordinary
/// admission eligible with no second operation: exactly one Goal continuation
/// crosses the durable frontier and reaches the Agent Loop through ordinary
/// inbound. Runtime shutdown then closes admission without touching the
/// durable phase — `Active` survives drain, no post-drain round is admitted,
/// and the preserved Goal is what a later reopen would resume.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn goal351_create_while_idle_admits_one_continuation_and_drain_preserves_active() {
    let extensions = direct_goal();
    let (_dir, tools) = todo_tool_runtime("conv_5970e081-a90a-73aa-b7cb-3639af4f1113", &extensions);
    let model = fake_model(vec![vec![FakeStep::ParkUntilCancelled]]);
    let capability =
        extension_capability(&tools, tools.extension_tool_plane(), Publication::Published)
            .published()
            .await;
    let composed = conversation_runtime_over_model(&tools, capability, model.clone()).unwrap();
    let host = rustx::runtime_client::RuntimeClientHost::new(
        rustx::runtime_client::RuntimeClientHostConfig {
            runtime: composed.runtime.clone(),
            replay_limit: None,
        },
    )
    .unwrap();
    let (attachment, _) = host
        .attach(rustx::runtime_client::RUNTIME_CLIENT_PROTOCOL_VERSION)
        .unwrap();
    let subscription = attachment
        .subscribe_events(
            host.checkpoint()
                .map(|checkpoint| (checkpoint.snapshot, checkpoint.cursor))
                .unwrap()
                .1,
        )
        .unwrap();
    composed.runtime.activate();
    assert_eq!(
        model.requests(),
        [] as [crate::model::types::ModelRequest; 0]
    );
    let mut parked = model.parked();
    let created = composed
        .runtime
        .control_goal(rustx::goal::GoalControl::Create {
            objective: "Deliver".into(),
            budget: 200,
        })
        .unwrap();
    let created = created.current.unwrap();
    assert_eq!(created.autonomous_round_budget, 200);
    assert_eq!(created.phase, rustx::goal::GoalPhase::Active);
    assert_eq!(created.autonomous_rounds_consumed, 0);
    // No play, arm or start operation follows the Create: the ordinary
    // admission owner was woken and admitted the continuation itself.
    tokio::time::timeout(Duration::from_secs(10), parked.wait_for(|parked| *parked))
        .await
        .unwrap()
        .unwrap();
    assert_eq!(model.requests().len(), 1);
    let view = composed.runtime.goal_view().unwrap().unwrap();
    assert_eq!(view.current.as_ref().unwrap().autonomous_rounds_consumed, 1);
    let (created_event, created_cursor) = goal_event(&subscription).await;
    assert_eq!(created_event.current.unwrap().autonomous_rounds_consumed, 0);
    let (admitted_event, admitted_cursor) = goal_event(&subscription).await;
    assert!(admitted_cursor > created_cursor);
    assert_eq!(admitted_event, goal_display(&view));
    assert_eq!(
        host.checkpoint()
            .map(|checkpoint| (checkpoint.snapshot, checkpoint.cursor))
            .unwrap()
            .0
            .goal,
        Some(goal_display(&view))
    );
    // Ordinary durable inbound carried it; there is no Goal -> model path.
    assert!(model.requests()[0].messages.iter().any(|message| matches!(message.as_canonical(), Some(MessageBlock::User(user)) if matches!(user.kind, InboundKind::GoalContinuation(_)))));

    composed.runtime.shutdown().await.unwrap();
    let after = composed.runtime.goal_view().unwrap().unwrap();
    assert_eq!(
        after.current, view.current,
        "runtime shutdown is not Goal pause: phase, revision and accepted rounds are untouched"
    );
    assert_eq!(
        after.current.as_ref().unwrap().phase,
        rustx::goal::GoalPhase::Active
    );
    // Drain published no Goal observation of its own, because no durable Goal
    // transition happened.
    assert!(
        tokio::time::timeout(Duration::from_millis(50), goal_event(&subscription))
            .await
            .is_err()
    );
    composed.runtime.admit_now_for_test();
    assert_eq!(
        model.requests().len(),
        1,
        "no post-drain Goal round may be admitted"
    );
    assert_eq!(
        composed.runtime.goal_view().unwrap().unwrap(),
        after,
        "the preserved Active Goal is exactly what a later reopen resumes"
    );
}

use super::{common, support};

/// Issue #351 requirements 12 and 14: both stoppers that can win *before* the
/// Goal-round durable frontier.
///
/// The admission gate parks the coordinator before it takes the lock, so the
/// contending commit provably linearizes first. An explicit Pause commits
/// `Active -> Paused`, and a runtime drain closes admission without touching
/// the phase. In both orders the frontier is never crossed: no round is
/// consumed, nothing is durably pending, no model request exists, and no
/// later Goal round is admitted.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn goal351_pause_or_drain_before_the_round_frontier_consumes_no_round() {
    for pausing in [true, false] {
        let extensions = direct_goal();
        let (_dir, tools) =
            todo_tool_runtime("conv_401bc8ab-5b35-78af-a36a-7996717e35b4", &extensions);
        let seed = tools
            .goal()
            .unwrap()
            .write(rustx::goal::GoalWrite::Create {
                objective: "Deliver".into(),
                budget: 2,
                origin: rustx::goal::GoalOrigin::RuntimeControl,
            })
            .unwrap()
            .unwrap();
        let capability =
            extension_capability(&tools, tools.extension_tool_plane(), Publication::Published)
                .published()
                .await;
        let model = fake_model(Vec::new());
        let composed = conversation_runtime_over_model(&tools, capability, model.clone()).unwrap();
        let gate = Arc::new(rustx::runtime::conversation_runtime::Gate::default());
        let release = gate.arm_scoped();
        composed.runtime.install_admission_gate(gate.clone());
        let runtime = composed.runtime.clone();
        let activation = std::thread::spawn(move || runtime.activate());
        gate.wait_entered();
        if pausing {
            // The interrupt half a user's explicit `/goal pause` commits. It
            // wins the coordinator boundary while admission is parked.
            let paused = composed
                .runtime
                .control_goal(rustx::goal::GoalControl::Mutate {
                    expected: seed.reference.clone(),
                    mutation: rustx::goal::GoalMutation::Pause,
                })
                .unwrap();
            assert_eq!(
                paused.current.unwrap().phase,
                rustx::goal::GoalPhase::Paused
            );
            drop(release);
            activation.join().unwrap();
            composed.runtime.shutdown().await.unwrap();
        } else {
            let mut shutdown = Box::pin(composed.runtime.shutdown());
            // Poll once to linearize drain before releasing admission. The
            // parked caller may be activation itself rather than the owned
            // worker, so drain can already be complete without owning it.
            let drained = futures_util::poll!(&mut shutdown);
            drop(release);
            activation.join().unwrap();
            match drained {
                std::task::Poll::Ready(result) => result.unwrap(),
                std::task::Poll::Pending => shutdown.await.unwrap(),
            }
        }
        composed.runtime.admit_now_for_test();
        let goal = tools.goal().unwrap().view().unwrap().current.unwrap();
        assert_eq!(
            goal.phase,
            if pausing {
                rustx::goal::GoalPhase::Paused
            } else {
                // Drain closed admission; it did not rewrite user intent.
                rustx::goal::GoalPhase::Active
            }
        );
        assert_eq!(goal.reference.revision, if pausing { 2 } else { 1 });
        assert_eq!(
            goal.autonomous_rounds_consumed, 0,
            "a winner before the frontier consumes no autonomous round"
        );
        assert_eq!(
            tools.durable_store().load_pending().unwrap(),
            [] as [crate::durable::inbox::PendingInboundItem; 0]
        );
        assert_eq!(
            model.requests(),
            [] as [crate::model::types::ModelRequest; 0]
        );
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn goal351_owned_background_is_awaited_without_polling_or_blocking_goal() {
    let extensions = direct_goal();
    let (_dir, tools) = todo_tool_runtime("conv_f99aedc7-a14e-7e14-9415-5dc73929b70c", &extensions);
    let capability =
        extension_capability(&tools, tools.extension_tool_plane(), Publication::Published)
            .published()
            .await;
    let model = fake_model(Vec::new());
    let composed = conversation_runtime_over_model(&tools, capability, model.clone()).unwrap();
    composed.runtime.activate();
    seed_detached_execution(&tools).await;
    composed
        .runtime
        .control_goal(rustx::goal::GoalControl::Create {
            objective: "Wait for owned result".into(),
            budget: 2,
        })
        .unwrap();
    composed.runtime.admit_now_for_test();
    let view = composed.runtime.goal_view().unwrap().unwrap();
    assert_eq!(
        view.current.as_ref().unwrap().phase,
        rustx::goal::GoalPhase::Active,
        "waiting for owned work is not Blocked; the Goal stays Active and authorized"
    );
    assert_eq!(view.current.as_ref().unwrap().autonomous_rounds_consumed, 0);
    assert!(
        model.requests().is_empty(),
        "an Active Goal never opens a polling round to discover whether owned work finished"
    );
    composed.runtime.shutdown().await.unwrap();
    composed.runtime.admit_now_for_test();
    assert_eq!(
        composed
            .runtime
            .goal_view()
            .unwrap()
            .unwrap()
            .current
            .unwrap()
            .autonomous_rounds_consumed,
        0
    );
    assert_eq!(
        model.requests(),
        [] as [crate::model::types::ModelRequest; 0]
    );
}

/// Issue #351 requirement 6: a Paused Goal admits zero autonomous rounds,
/// and the ordinary Human turn that runs beside it charges no Goal budget.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn goal351_paused_goal_admits_zero_rounds_and_a_human_turn_charges_no_budget() {
    let extensions = direct_goal();
    let (_dir, tools) = todo_tool_runtime("conv_c2830545-37a2-79bf-b07a-d53ea15dd88e", &extensions);
    let seed = tools
        .goal()
        .unwrap()
        .write(rustx::goal::GoalWrite::Create {
            objective: "Deliver".into(),
            budget: 2,
            origin: rustx::goal::GoalOrigin::RuntimeControl,
        })
        .unwrap()
        .unwrap();
    // Pause disarms future automatic rounds while preserving the objective.
    tools
        .goal()
        .unwrap()
        .write(rustx::goal::GoalWrite::Mutate {
            expected: seed.reference,
            mutation: rustx::goal::GoalMutation::Pause,
        })
        .unwrap()
        .unwrap();
    let capability =
        extension_capability(&tools, tools.extension_tool_plane(), Publication::Published)
            .published()
            .await;
    let model = fake_model(vec![vec![FakeStep::ParkUntilCancelled]]);
    let mut parked = model.parked();
    let composed = conversation_runtime_over_model(&tools, capability, model.clone()).unwrap();
    composed.runtime.activate();
    composed.runtime.admit_now_for_test();
    assert_eq!(
        tools
            .goal()
            .unwrap()
            .view()
            .unwrap()
            .current
            .unwrap()
            .autonomous_rounds_consumed,
        0
    );
    composed
        .runtime
        .submit_inbound(vec![UserContentBlock::Text(TextBlock {
            text: "An ordinary Human turn".into(),
        })])
        .await
        .unwrap();
    tokio::time::timeout(Duration::from_secs(10), parked.wait_for(|value| *value))
        .await
        .unwrap()
        .unwrap();
    assert_eq!(model.requests().len(), 1);
    assert_eq!(
        tools
            .goal()
            .unwrap()
            .view()
            .unwrap()
            .current
            .unwrap()
            .autonomous_rounds_consumed,
        0
    );
    composed.runtime.shutdown().await.unwrap();
    composed.runtime.admit_now_for_test();
    assert_eq!(model.requests().len(), 1);
}

/// Issue #351 requirements 4, 5, 29 and 30 — the complete recovery contract.
///
/// - durable Active + a storage read alone starts nothing;
/// - durable Active + Runtime Client attach/reconnect alone is not an
///   independent start authority;
/// - a Goal-disabled composition never executes stored Goal state, even
///   when its runtime is explicitly opened;
/// - opening while disabled disarms pursuit durably. Re-enabling still
///   requires explicit resume before ordinary admission can run.
///
/// Opening/activating the runtime is the product act that makes the
/// conversation live again. Nothing here scans, schedules or polls.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn goal_recovery_requires_resume_after_opening_a_disabled_profile() {
    let enabled = direct_goal();
    let (dir, initial) = todo_tool_runtime("conv_7b91cff3-13ea-7ca4-86dc-14dc50d19831", &enabled);
    let mut stored = initial
        .goal()
        .unwrap()
        .write(rustx::goal::GoalWrite::Create {
            objective: "Persist this objective".into(),
            budget: 1,
            origin: rustx::goal::GoalOrigin::RuntimeControl,
        })
        .unwrap()
        .unwrap();
    drop(initial);

    for extensions in [NativeAgentExtensions::none(), enabled] {
        let composed_goal = extensions.goal().is_some();
        let tools = extension_tool_runtime_at(
            dir.path(),
            "conv_7b91cff3-13ea-7ca4-86dc-14dc50d19831",
            &extensions,
        );
        // Reading durable state is not a start authority.
        assert_eq!(
            tools.durable_store().load_goal().unwrap(),
            Some(stored.clone())
        );
        let capability =
            extension_capability(&tools, tools.extension_tool_plane(), Publication::Published)
                .published()
                .await;
        let model = fake_model(vec![vec![FakeStep::ParkUntilCancelled]]);
        let mut parked = model.parked();
        let composed = conversation_runtime_over_model(&tools, capability, model.clone()).unwrap();
        let host = rustx::runtime_client::RuntimeClientHost::new(
            rustx::runtime_client::RuntimeClientHostConfig {
                runtime: composed.runtime.clone(),
                replay_limit: None,
            },
        )
        .unwrap();

        // Attach, read a coherent snapshot, detach and reattach — all before
        // the runtime is opened. A client is an observer, never a start
        // authority, so none of this may admit a round.
        let (attachment, initialized) = host
            .attach(rustx::runtime_client::RUNTIME_CLIENT_PROTOCOL_VERSION)
            .unwrap();
        let rustx::runtime_client::RuntimeClientResult::Initialized { .. } = initialized else {
            panic!("initialized")
        };
        let checkpoint = attachment.checkpoint().unwrap();
        let snapshot = checkpoint.snapshot;
        let cursor = checkpoint.cursor;
        assert_eq!(cursor.get(), 0);
        if !composed_goal {
            stored.activation = rustx::goal::GoalActivation::Disarmed;
        }
        assert_eq!(
            snapshot.goal,
            Some(rustx::observation::goal::RuntimeClientGoalView::from_native(Some(&stored)))
        );
        drop(attachment);
        let (reattached, _) = host
            .attach(rustx::runtime_client::RUNTIME_CLIENT_PROTOCOL_VERSION)
            .unwrap();
        drop(reattached);
        composed.runtime.admit_now_for_test();
        assert!(
            model.requests().is_empty(),
            "storage reads and client attach/reconnect start nothing on their own"
        );
        assert_eq!(
            tools.durable_store().load_goal().unwrap(),
            Some(stored.clone())
        );

        composed.runtime.activate();
        composed.runtime.admit_now_for_test();
        assert!(
            model.requests().is_empty(),
            "enable cannot implicitly resume pursuit"
        );
        let resume = rustx::goal::GoalControl::Mutate {
            expected: stored.reference.clone(),
            mutation: rustx::goal::GoalMutation::Resume,
        };
        if composed_goal {
            let rearmed = composed
                .runtime
                .control_goal(resume)
                .unwrap()
                .current
                .unwrap();
            assert_eq!(rearmed.activation, rustx::goal::GoalActivation::Armed);
            assert_eq!(rearmed.autonomous_rounds_consumed, 0);
            tokio::time::timeout(Duration::from_secs(10), parked.wait_for(|value| *value))
                .await
                .unwrap()
                .unwrap();
            assert_eq!(model.requests().len(), 1);
            assert!(model.requests()[0].messages.iter().any(|message| matches!(message.as_canonical(), Some(MessageBlock::User(user)) if matches!(user.kind, InboundKind::GoalContinuation(_)))));
            let resumed = composed
                .runtime
                .goal_view()
                .unwrap()
                .unwrap()
                .current
                .unwrap();
            assert_eq!(resumed.phase, rustx::goal::GoalPhase::Active);
            assert_eq!(resumed.autonomous_rounds_consumed, 1);
            assert_eq!(resumed.objective, stored.objective);
        } else {
            assert!(composed.runtime.control_goal(resume).is_err());
            composed.runtime.admit_now_for_test();
            assert!(
                model.requests().is_empty(),
                "a Goal-disabled composition never executes stored Goal state"
            );
            assert_eq!(
                composed.runtime.goal_view().unwrap(),
                Some(rustx::goal::GoalView {
                    current: Some(stored.clone())
                }),
                "the disabled runtime retains a disarmed Goal"
            );
        }
        assert_eq!(
            tools
                .extension_tool_plane_for(&extensions)
                .tool_names()
                .iter()
                .any(|name| name == "get_goal"),
            composed_goal
        );
        composed.runtime.shutdown().await.unwrap();
        // Whatever ran, the durable objective and phase survive the runtime.
        let after = tools.durable_store().load_goal().unwrap().unwrap();
        assert_eq!(after.objective, stored.objective);
        assert_eq!(after.phase, rustx::goal::GoalPhase::Active);
        // A Goal-disabled runtime consumed nothing; the composed one consumed
        // exactly its single budgeted round and, being exhausted, admits no
        // more — an Active Goal never busy-loops.
        assert_eq!(after.autonomous_rounds_consumed, u32::from(composed_goal));
        composed.runtime.admit_now_for_test();
        assert_eq!(model.requests().len(), usize::from(composed_goal));
    }
}

use std::sync::{Arc, Mutex};
use std::time::Duration;

use chrono::TimeZone;
use rustx::agent::{
    AgentCancellation, AgentExecution, AgentExecutionObserver, AgentExecutionRequest,
    AgentExecutionResult, AgentStatusObservation,
};
use rustx::context::{AgentStatusClock, ContextRuntime, DefaultTokenEstimator};
use rustx::durable::ConversationStore;
use rustx::events::types::{AttemptOutcome, RuntimeEvent};
use rustx::extensions::NativeAgentExtensions;
use rustx::message::content::TextBlock;
use rustx::message::types::{
    ContextKind, InboundKind, MessageBlock, UserContentBlock, UserMessageBlock, UserSource,
};
use rustx::model::event::ModelEvent;
use rustx::model::finish::ModelFinishReason;
use rustx::runtime::identity::{
    AgentId, AttemptId, MessageId, ToolCallId, ToolExecutionId, ToolId,
};
use rustx::runtime::inbound::{FreshInboundTurn, InitialTurnTrigger};
use rustx::runtime::types::CancellationReason;
use rustx::tools::background::{
    BackgroundDispatchOutcome, BackgroundLifecycle, ConversationBackgroundRegistry,
};
use rustx::tools::executor::ToolRegistry;
use rustx::tools::types::{ToolExecutionPolicy, ToolInvocation, ToolInvocationMode};
use support::fake::{
    FakeModel, FakeStep, FakeTool, ScriptedCall, fake_model, success_result, tool_call_events,
};

fn composition(document: serde_json::Value) -> NativeAgentExtensions {
    serde_json::from_value::<rustx::extensions::NativeAgentExtensionsDocument>(document)
        .expect("the closed extension document parses")
        .resolve()
}

fn direct_goal() -> NativeAgentExtensions {
    composition(serde_json::json!({"goal":{"enabled": true, "exposure":"direct"}}))
}

#[derive(Debug, Clone, Copy)]
struct FixedStatusClock;

impl AgentStatusClock for FixedStatusClock {
    fn now(&self) -> chrono::DateTime<chrono::Utc> {
        chrono::Utc
            .with_ymd_and_hms(2026, 9, 10, 9, 30, 0)
            .single()
            .expect("fixed status timestamp")
    }
}

#[derive(Debug, Default)]
struct Recorder {
    observations: Mutex<Vec<AgentStatusObservation>>,
    events: Mutex<Vec<RuntimeEvent>>,
}

impl Recorder {
    fn observations(&self) -> Vec<AgentStatusObservation> {
        self.observations.lock().expect("observations").clone()
    }

    fn events(&self) -> Vec<RuntimeEvent> {
        self.events.lock().expect("events").clone()
    }
}

impl AgentExecutionObserver for Recorder {
    fn observe_event(
        &self,
        _attempt_id: &AttemptId,
        event: &RuntimeEvent,
        _journal_sequence: u64,
        _tool_occurrence: Option<&rustx::events::types::ToolObservationOccurrence>,
        _receipt: Option<&rustx::durable::observation::NativeObservationBatch>,
    ) {
        self.events.lock().expect("events").push(event.clone());
    }

    fn observe_committed(
        &self,
        _attempt_id: &AttemptId,
        _block: &MessageBlock,
        _receipt: &rustx::durable::TranscriptCommitReceipt,
    ) {
    }

    fn observe_status(
        &self,
        observation: &AgentStatusObservation,
        _source: Option<&rustx::durable::StatusObservationSource>,
    ) {
        self.observations
            .lock()
            .expect("observations")
            .push(observation.clone());
    }

    fn observe_publication_opened(
        &self,
        _attempt_id: &AttemptId,
        _start: &rustx::publication::PublicationStreamStart,
    ) {
    }

    fn observe_publication(
        &self,
        _attempt_id: &AttemptId,
        _frame: &rustx::publication::PublicationFrame,
        _receipt: &rustx::publication::PublicationFrameReceipt,
    ) {
    }
}

fn inbound(id: &str, text: &str) -> UserMessageBlock {
    UserMessageBlock {
        id: MessageId::new(id),
        content: vec![UserContentBlock::Text(TextBlock {
            text: text.to_owned(),
        })],
        source: UserSource::Human,
        kind: InboundKind::Message,
        // A fresh inbound turn's referenced messages must carry persisted
        // timestamps; the Agent Loop validates that independently of any
        // extension.
        timestamp: Some(
            chrono::Utc
                .with_ymd_and_hms(2026, 9, 10, 9, 0, 0)
                .single()
                .expect("fixed inbound timestamp"),
        ),
    }
}

fn scripted(id: &'static str, tool_id: &'static str, name: &'static str) -> ScriptedCall {
    ScriptedCall {
        id,
        tool_id,
        name,
        arguments: serde_json::json!({}),
    }
}

fn tool_turn(calls: &[ScriptedCall]) -> Vec<FakeStep> {
    let mut steps = vec![FakeStep::Emit(ModelEvent::Started)];
    for (index, call) in calls.iter().enumerate() {
        steps.extend(
            tool_call_events(u32::try_from(index).expect("block index"), call)
                .into_iter()
                .map(FakeStep::Emit),
        );
    }
    steps.push(FakeStep::Emit(ModelEvent::Completed {
        finish_reason: ModelFinishReason::ToolCalls,
        usage: None,
    }));
    steps
}

fn stop_turn() -> Vec<FakeStep> {
    vec![
        FakeStep::Emit(ModelEvent::Started),
        FakeStep::Emit(ModelEvent::TextDelta {
            block_index: rustx::message::types::ContentBlockIndex::new(0),
            text: "done".to_owned(),
        }),
        FakeStep::Emit(ModelEvent::Completed {
            finish_reason: ModelFinishReason::Stop,
            usage: None,
        }),
    ]
}

fn context_runtime(model: &Arc<FakeModel>, extensions: &NativeAgentExtensions) -> ContextRuntime {
    let snapshot = support::attempt_model(model.clone(), "ext256-model");
    ContextRuntime::for_attempt(
        Arc::new(DefaultTokenEstimator),
        // The one materialization seam under test: the frozen composition
        // decides whether this attempt owns a status engine at all.
        extensions.agent_status_engine(Arc::new(FixedStatusClock)),
        &snapshot,
        rustx::model::ModelTimeoutPolicy::default(),
        support::default_monotonic_clock(),
    )
    .expect("valid context runtime")
}

/// One complete scripted attempt: a fresh inbound turn (the `FreshInbound`
/// opportunity) followed by a settled foreground tool batch (the
/// `PostToolBatch` opportunity) and a stop.
async fn run(
    extensions: &NativeAgentExtensions,
    tool_runtime: &rustx::tools::runtime::ConversationToolRuntime,
    tools: ToolRegistry,
    model: Arc<FakeModel>,
) -> (AgentExecutionResult, Recorder) {
    run_with_text(extensions, tool_runtime, tools, model, "work").await
}

async fn run_with_text(
    extensions: &NativeAgentExtensions,
    tool_runtime: &rustx::tools::runtime::ConversationToolRuntime,
    tools: ToolRegistry,
    model: Arc<FakeModel>,
    text: &str,
) -> (AgentExecutionResult, Recorder) {
    let capability = common::capability_lease(tools, tool_runtime).await;
    let request = AgentExecutionRequest {
        agent_id: AgentId::new("ext256-agent"),
        conversation_id: tool_runtime.conversation_id().clone(),
        attempt_id: AttemptId::new("ext256-attempt"),
        conversation: rustx::conversation::ConversationState::from_messages(vec![
            MessageBlock::User(inbound("ext256-inbound", text)),
        ])
        .expect("canonical conversation"),
        initial_turn_trigger: InitialTurnTrigger::FreshInbound(
            FreshInboundTurn::new(vec![MessageId::new("ext256-inbound")]).expect("fresh turn"),
        ),
        model: support::attempt_model(model.clone(), "ext256-model"),
    };
    let cancellation = AgentCancellation::new(CancellationReason::UserRequested);
    let mut execution = AgentExecution::new(
        request,
        capability.into_lease(),
        &cancellation,
        support::default_execution_policy(),
        context_runtime(&model, extensions),
        tool_runtime,
        rustx::agent::AttemptLifecycle::inert(),
    )
    .expect("conversation identity matches the tool runtime");
    let recorder = Recorder::default();
    execution.observe(&recorder);
    (execution.run().await, recorder)
}

/// The ordinary, extension-independent shape of one attempt: every fact the
/// Agent Loop owns, with Agent Status deliberately projected out.
#[derive(Debug, PartialEq, Eq)]
struct OrdinarySemantics {
    outcome: String,
    request_count: usize,
    canonical_kinds: Vec<String>,
    tool_call_ids: Vec<String>,
    tool_statuses: Vec<String>,
    events: Vec<String>,
}

fn is_agent_status(message: &MessageBlock) -> bool {
    matches!(
        message,
        MessageBlock::User(user)
            if matches!(&user.kind, InboundKind::Context(ContextKind::AgentStatus(_)))
    )
}

fn ordinary_semantics(
    result: &AgentExecutionResult,
    store: &dyn ConversationStore,
) -> OrdinarySemantics {
    OrdinarySemantics {
        outcome: format!("{:?}", result.outcome),
        request_count: 0,
        canonical_kinds: result
            .messages()
            .iter()
            .filter(|message| !is_agent_status(message))
            .map(|message| match message {
                MessageBlock::User(user) => format!("user:{:?}", user.kind),
                MessageBlock::Assistant(_) => "assistant".to_owned(),
                MessageBlock::Tool(tool) => format!("tool:{}", tool.tool_call_id),
            })
            .collect(),
        tool_call_ids: result
            .messages()
            .iter()
            .filter_map(|message| match message {
                MessageBlock::Tool(tool) => Some(tool.tool_call_id.to_string()),
                _ => None,
            })
            .collect(),
        tool_statuses: result
            .messages()
            .iter()
            .filter_map(|message| match message {
                MessageBlock::Tool(tool) => Some(format!("{:?}", tool.result.status)),
                _ => None,
            })
            .collect(),
        // The durable Event Journal, with the two Agent-Status-owned fact
        // kinds removed. Everything else — admission, request lifecycle,
        // tool lifecycle, settlement, terminal ordering — must match
        // exactly, in order.
        events: store
            .read_events(None, 256)
            .expect("event history")
            .events
            .into_iter()
            .map(|record| record.event)
            .filter(|event| !matches!(event, RuntimeEvent::ContextContributionEmitted { .. }))
            .map(|event| {
                // The stable serde discriminant, which is the wire identity
                // of the fact — not a Debug rendering that would also carry
                // per-run identities.
                serde_json::to_value(&event)
                    .expect("a runtime event serializes")
                    .get("type")
                    .and_then(serde_json::Value::as_str)
                    .expect("every runtime event carries its tag")
                    .to_owned()
            })
            .collect(),
    }
}

fn status_texts(result: &AgentExecutionResult) -> Vec<String> {
    result
        .messages()
        .iter()
        .filter_map(|message| match message {
            MessageBlock::User(user)
                if matches!(
                    &user.kind,
                    InboundKind::Context(ContextKind::AgentStatus(_))
                ) =>
            {
                user.content.first().and_then(|block| match block {
                    UserContentBlock::Text(text) => Some(text.text.clone()),
                    _ => None,
                })
            }
            _ => None,
        })
        .collect()
}

/// Issue #256 regressions 1 and 10.
///
/// The same scripted attempt runs twice against two frozen compositions:
/// one containing the Agent Status extension, one containing nothing at all.
/// The empty composition must produce a completely ordinary, fully
/// functioning runtime — the *only* observable difference being the absence
/// of Agent Status.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn ext256_an_empty_extension_composition_changes_nothing_but_agent_status() {
    let call = scripted("ext256-call", "ext256-tool", "worker");
    let script = vec![tool_turn(std::slice::from_ref(&call)), stop_turn()];

    let mut outcomes = Vec::new();
    let mut status_counts = Vec::new();
    let mut status_events = Vec::new();
    for document in [
        serde_json::json!({"agent_status": {"enabled": true}}),
        serde_json::json!({"agent_status": {"enabled": false}}),
    ] {
        let extensions = composition(document);
        let fixture = common::native_fixture();
        let tool = FakeTool::new(
            common::tool_policies("worker", "ext256-tool", ToolExecutionPolicy::ForegroundOnly),
            success_result("worker"),
        );
        let mut tools = fixture.ordinary_registry.clone();
        tool.register(&mut tools);
        let model = fake_model(script.clone());
        let (result, recorder) = run(&extensions, &fixture.runtime, tools, model.clone()).await;

        assert!(
            matches!(result.outcome, AttemptOutcome::Completed { .. }),
            "both compositions settle the attempt normally: {:?} {:?}",
            result.outcome,
            result.messages()
        );
        let mut semantics = ordinary_semantics(&result, fixture.store.as_ref());
        semantics.request_count = model.requests().len();
        outcomes.push(semantics);
        status_counts.push(recorder.observations().len());
        status_events.push(
            recorder
                .events()
                .into_iter()
                .filter(|event| matches!(event, RuntimeEvent::ContextContributionEmitted { .. }))
                .count(),
        );
    }

    assert!(
        status_counts[0] > 0,
        "the composed extension still contributes Agent Status"
    );
    assert_eq!(
        status_counts[1], 0,
        "an empty extension composition emits no Agent Status observation"
    );
    assert_eq!(
        status_events[1], 0,
        "an empty extension composition commits no Agent Status durable fact"
    );
    assert_eq!(
        outcomes[0], outcomes[1],
        "admission, request lifecycle, tool lifecycle, settlement, terminal \
         ordering, and canonical history are identical with and without the \
         extension"
    );
}

/// Issue #256 regression 1, at the canonical-history level: with no Agent
/// Status extension composed there is no Agent Status message anywhere —
/// not in the attempt result, not in the durable Ledger, and not in any
/// model request.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn ext256_a_disabled_agent_status_extension_emits_nothing_anywhere() {
    let extensions = composition(serde_json::json!({"agent_status": {"enabled": false}}));
    assert!(
        extensions.agent_status().is_none(),
        "this regression is about the Agent Status extension only; Todo composes \
         independently of it (Issue #259)"
    );
    let call = scripted("ext256-none", "ext256-tool", "worker");
    let fixture = common::native_fixture();
    let tool = FakeTool::new(
        common::tool_policies("worker", "ext256-tool", ToolExecutionPolicy::ForegroundOnly),
        success_result("worker"),
    );
    let mut tools = fixture.ordinary_registry.clone();
    tool.register(&mut tools);
    let model = fake_model(vec![tool_turn(std::slice::from_ref(&call)), stop_turn()]);
    let (result, recorder) = run(&extensions, &fixture.runtime, tools, model.clone()).await;

    assert_eq!(status_texts(&result), [] as [std::string::String; 0]);
    assert_eq!(
        recorder.observations(),
        [] as [crate::agent::observer::AgentStatusObservation; 0]
    );
    assert!(
        !result.messages().iter().any(is_agent_status),
        "canonical history carries no Agent Status fact"
    );
    for request in model.requests() {
        assert!(
            !request
                .messages
                .iter()
                .any(|message| message.as_canonical().is_some_and(is_agent_status)),
            "no model request carries an Agent Status context fact"
        );
    }
    assert!(matches!(result.outcome, AttemptOutcome::Completed { .. }));
}

/// Issue #256 regression 2: a composed Agent Status extension preserves the
/// existing Time and Background request/context semantics exactly — both
/// contributors, their authored configuration, their semantic order, and the
/// Context-Assembly-admitted Runtime context fact that carries them.
///
/// One detached background execution is committed on the conversation's own
/// authoritative registry *before* the attempt starts, and the test waits on
/// that registry's own Running state, so the Background contributor
/// provably has active state to report at the attempt's first fresh primary
/// step. Nothing here waits on a clock.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn ext256_a_composed_agent_status_extension_preserves_time_and_background_semantics() {
    for (document, expect_time, expect_background) in [
        (
            serde_json::json!({"agent_status": {
                "enabled": true,
                "time": {"enabled": true, "timezone": "Asia/Shanghai"},
                "background": {"enabled": true}
            }}),
            true,
            true,
        ),
        (
            serde_json::json!({"agent_status": {
                "enabled": true,
                "time": {"enabled": false},
                "background": {"enabled": true}
            }}),
            false,
            true,
        ),
        (
            serde_json::json!({"agent_status": {
                "enabled": true,
                "time": {"enabled": true, "timezone": "Asia/Shanghai"},
                "background": {"enabled": false}
            }}),
            true,
            false,
        ),
    ] {
        let extensions = composition(document);
        let fixture = common::native_fixture();
        let execution_id = seed_detached_execution(&fixture.runtime).await;
        let model = fake_model(vec![stop_turn()]);
        let (result, recorder) = run(
            &extensions,
            &fixture.runtime,
            fixture.ordinary_registry.clone(),
            model,
        )
        .await;

        assert!(matches!(result.outcome, AttemptOutcome::Completed { .. }));
        let rendered = status_texts(&result).join("\n");
        assert_eq!(
            rendered.contains("Current time:"),
            expect_time,
            "the Time contributor honors its own configuration: {rendered:?}"
        );
        if expect_time {
            assert!(
                rendered.contains("Asia/Shanghai"),
                "the configured timezone survives the migration: {rendered:?}"
            );
        }
        assert_eq!(
            rendered.contains("Background jobs:"),
            expect_background,
            "the Background contributor honors its own configuration: {rendered:?}"
        );
        if expect_background {
            assert!(
                rendered.contains("job 1000 |") && !rendered.contains(execution_id.as_str()),
                "the active execution identity is reported: {rendered:?}"
            );
        }
        if expect_time && expect_background {
            assert!(
                rendered.find("Current time:") < rendered.find("Background jobs:"),
                "semantic contributor order stays Time then Background: {rendered:?}"
            );
        }
        let observation = recorder
            .observations()
            .into_iter()
            .next()
            .expect("the composed extension contributes one status generation");
        assert!(
            observation.opportunities.fresh_inbound.is_some(),
            "the FreshInbound opportunity still owns the generation"
        );
        assert!(
            observation.opportunities.post_tool_batch.is_none(),
            "no tool batch settled before this primary step"
        );
        // Whatever the contributors decided, Context Assembly remains the one
        // request-time admission owner: every emitted status is a canonical
        // Runtime context User fact, never a second message authority.
        for message in result.messages().iter().filter(|m| is_agent_status(m)) {
            let MessageBlock::User(user) = message else {
                unreachable!("an Agent Status message is a canonical User fact")
            };
            assert_eq!(user.source, UserSource::Runtime);
            assert!(matches!(
                &user.kind,
                InboundKind::Context(ContextKind::AgentStatus(_))
            ));
        }
    }
}

/// Commits one never-settling detached execution on the conversation's own
/// background registry and returns once that registry authoritatively
/// reports it Running.
async fn seed_detached_execution(
    tool_runtime: &rustx::tools::runtime::ConversationToolRuntime,
) -> ToolExecutionId {
    let (tool, _never_released) = FakeTool::parking(
        common::tool_policies(
            "detached",
            "ext256-detached",
            ToolExecutionPolicy::BackgroundOnly,
        ),
        success_result("detached"),
    );
    let mut started = tool.started();
    let executor: Arc<dyn rustx::tools::executor::ToolExecutor> = Arc::new(tool);
    let registry = tool_runtime.background();
    let invocation = ToolInvocation {
        id: rustx::tools::types::ToolInvocationId::Agent {
            call_id: ToolCallId::new("ext256-detached-call"),
        },
        tool_id: ToolId::new("ext256-detached"),
        tool_name: "detached".to_owned(),
        mode: ToolInvocationMode::Background,
        arguments: serde_json::json!({}),
    };
    let prepared = registry
        .prepare_dispatch(
            &invocation,
            &executor,
            rustx::tools::environment::ToolEnvironment::new(),
        )
        .expect("the detached dispatch prepares");
    let outcome = registry
        .commit_dispatch(prepared, &rustx::runtime::CancellationSignal::new())
        .expect("the detached dispatch commits ownership");
    let BackgroundDispatchOutcome::Accepted { execution_id, .. } = outcome else {
        panic!("the detached dispatch is accepted")
    };
    tokio::time::timeout(Duration::from_secs(30), started.wait_for(|value| *value))
        .await
        .expect("the detached execution starts")
        .expect("the start channel stays open");
    wait_for_running(registry, &execution_id).await;
    execution_id
}

async fn wait_for_running(registry: &ConversationBackgroundRegistry, id: &ToolExecutionId) {
    for _ in 0..2000 {
        if registry
            .snapshot(id)
            .is_some_and(|snapshot| snapshot.state == BackgroundLifecycle::Running)
        {
            return;
        }
        tokio::task::yield_now().await;
    }
    panic!("the detached execution never reached the authoritative Running state");
}

// ===========================================================================
// Issue #259 — Todo as a stateful, Tool-providing Native Agent Extension.
//
// These regressions own the *composition* contracts the migration
// introduced: that composing Todo composes one coherent capability, that
// ordinary Tool selection is a separate authority plane which can neither
// add nor remove the extension's Tool, that Agent Status consumes Todo
// without owning it, and that neither extension changes anything the Agent
// Loop owns.
//
// The Todo state machine, its batch transaction semantics, and its recovery
// from canonical evidence are owned by `super::tools::todo_plane` and
// `super::tools::todo_transaction` and are deliberately not re-proven here.
// ===========================================================================

/// Both extension axes, spelled as the public authored document.
fn todo_and_status(todo: bool, agent_status: bool) -> NativeAgentExtensions {
    composition(serde_json::json!({
        "todo": {"enabled": todo},
        "agent_status": {"enabled": agent_status},
    }))
}

/// The model-facing Tool names one composition publishes under one ordinary
/// activation policy, and the ordinary *available* catalog beside them.
async fn published_tools(
    extensions: &NativeAgentExtensions,
    mut policy: rustx::capabilities::AgentActivation,
) -> (Vec<String>, Vec<String>, Vec<String>) {
    let fixture = common::native_fixture_with_extensions(
        Vec::new(),
        rustx::tools::native::NativeToolPolicies::default(),
        extensions,
    );
    // The base registry is the *ordinary* native plane only; the extension
    // plane is composed by the coordinator from the frozen composition.
    let mut ordinary = rustx::tools::executor::ToolRegistry::new();
    rustx::tools::native::register_native_tools(
        &mut ordinary,
        rustx::tools::NativeToolResources {
            subagent_catalog: rustx::runtime::subagent::AgentCatalog::empty(),
            background: fixture.runtime.background().clone(),
            subagents: None,
        },
        rustx::tools::NativeToolPolicies::default(),
    )
    .expect("ordinary native registration");
    policy.profile.extensions = common::plugin_document(extensions);
    let capability = common::capability_lease_with(ordinary, &fixture.runtime, policy).await;
    let snapshot = capability.snapshot().clone();
    let active = snapshot
        .tool_registry()
        .names()
        .into_iter()
        .map(str::to_owned)
        .collect();
    let available = snapshot
        .available_tools()
        .definitions()
        .into_iter()
        .map(|definition| definition.name)
        .collect();
    let script = snapshot
        .script_registry()
        .names()
        .into_iter()
        .map(str::to_owned)
        .collect();
    (active, available, script)
}

#[tokio::test]
async fn extension_exposure_and_code_mode_control_both_routes() {
    use rustx::capabilities::selection::CodeMode;
    for (mode, exposure, direct, script) in [
        (
            CodeMode::On,
            "direct",
            vec!["todo_write", "codemode"],
            vec!["todo_write"],
        ),
        (
            CodeMode::On,
            "code_mode",
            vec!["codemode"],
            vec!["todo_write"],
        ),
        (
            CodeMode::Only,
            "direct",
            vec!["codemode"],
            vec!["todo_write"],
        ),
        (CodeMode::Off, "code_mode", vec![], vec![]),
    ] {
        let extensions =
            composition(serde_json::json!({"todo":{"enabled":true,"exposure":exposure}}));
        let mut policy = rustx::capabilities::AgentActivation::default();
        policy.profile.tools.codemode = mode;
        let (declarations, _, callable) = published_tools(&extensions, policy).await;
        assert_eq!(declarations, direct, "{mode:?} {exposure}");
        assert_eq!(callable, script, "{mode:?} {exposure}");
    }
    let goal = NativeAgentExtensions::none().and_goal();
    let (declarations, _, callable) =
        published_tools(&goal, rustx::capabilities::AgentActivation::default()).await;
    assert_eq!(declarations, ["codemode"]);
    assert_eq!(callable, ["get_goal", "create_goal", "update_goal"]);
}

/// Todo's direct route is independent of the ordinary builtin selection.
/// A tool-free request also requires disabling Code Mode.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn ext259_ordinary_tool_selection_neither_adds_nor_removes_the_extension_tool() {
    use rustx::capabilities::AgentActivation as Selection;
    use rustx::capabilities::selection::{CodeMode, SourceExposure};

    let enabled = todo_and_status(true, true);
    let disabled = todo_and_status(false, true);

    for (mode, read) in [
        (CodeMode::On, None),
        (CodeMode::On, Some(SourceExposure::Direct)),
        (CodeMode::On, Some(SourceExposure::CodeMode)),
        (CodeMode::On, Some(SourceExposure::Disabled)),
        (CodeMode::Off, None),
    ] {
        let mut policy = Selection::default();
        policy.profile.tools.codemode = mode;
        if let Some(exposure) = read {
            policy.profile.tools.builtin.insert("read".into(), exposure);
        }
        let (active, available, _) = published_tools(&enabled, policy.clone()).await;
        assert!(
            active.contains(&"todo_write".to_owned()),
            "an enabled Todo extension publishes its Tool under {policy:?}"
        );
        assert!(
            !available.contains(&"todo_write".to_owned()),
            "and it is never an ordinary available capability, which is what makes it \
             unnameable on every selection surface: {policy:?}"
        );

        let (active, _, _) = published_tools(&disabled, policy.clone()).await;
        assert!(
            !active.contains(&"todo_write".to_owned()),
            "a composition without the Todo extension publishes no todo Tool under {policy:?}"
        );
    }

    // The exact shape of the two ends of the range.
    let mut empty = Selection::default();
    empty.profile.tools.codemode = CodeMode::Off;
    let (empty_selection_with_todo, _, _) = published_tools(&enabled, empty.clone()).await;
    assert_eq!(
        empty_selection_with_todo,
        vec!["todo_write".to_owned()],
        "empty ordinary Tool selection selects zero ordinary capabilities and says nothing about an extension"
    );
    let (nothing, _, _) = published_tools(&disabled, empty).await;
    assert!(
        nothing.is_empty(),
        "a truly Tool-free request needs no ordinary Tools AND no Tool-providing extension"
    );
}

/// Issue #259 regression 3: `todo` is refused on every ordinary Tool
/// selection surface, with a diagnostic that names the plane it belongs to.
///
/// The surfaces are enumerated from the authoring side, because that is where
/// an author actually meets them: root configuration, the CLI-facing
/// activation policy, and the shared source-qualified selection vocabulary
/// that named-role frontmatter, a Workflow Agent node's override, and the
/// model-facing `subagent` Tool's override all use.
#[test]
fn ext259_todo_is_rejected_on_every_ordinary_selection_surface() {
    use rustx::capabilities::AgentActivation as Selection;
    use rustx::capabilities::selection::SourceExposure;

    // Root configuration.
    let config = r#"agent_id = "agent-ext259"


[agent]
[agent.model]
model = "local/model-a"


[agent.tools]
builtin = {read = 'direct', todo_write = 'direct'}
"#;
    let error = rustx::local_runtime::CurrentRuntimeConfig::from_toml_slice(config.as_bytes())
        .expect_err("agent.tools.builtin may not name an extension Tool");
    let rendered = error.to_string();
    assert!(
        rendered.contains("Plugin")
            && rendered.contains("todo_write")
            && rendered.contains("tools.builtin"),
        "the refusal identifies the extension tool and the invalid selection surface: {rendered}"
    );

    // Extension names are invalid even when their requested exposure is disabled.
    for exposure in [
        SourceExposure::Direct,
        SourceExposure::CodeMode,
        SourceExposure::Disabled,
    ] {
        let mut policy = Selection::default();
        policy
            .profile
            .tools
            .builtin
            .insert("todo_write".into(), exposure);
        let rendered = policy
            .validate()
            .expect_err("an extension Tool is not an ordinary selector");
        assert!(
            rendered.contains("Plugin"),
            "{policy:?} must be refused by name: {rendered}"
        );
    }

    // The one shared trusted selection vocabulary.
    let document: rustx::capabilities::selection::ToolSelectionDocument = serde_json::from_value(
        serde_json::json!({"builtin": {"read": "direct", "todo_write": "direct"}}),
    )
    .expect("the selection document parses");
    let rendered = document
        .validate_spelling()
        .expect_err("tools.builtin may not name an extension Tool");
    assert!(
        rendered.contains("Plugin")
            && rendered.contains("todo_write")
            && rendered.contains("tools.builtin"),
        "the shared vocabulary refuses it too: {rendered}"
    );

    // And an ordinary Builtin name remains perfectly ordinary.
    let ordinary: rustx::capabilities::selection::ToolSelectionDocument =
        serde_json::from_value(serde_json::json!({"builtin": {"read": "direct"}})).expect("parses");
    assert!(ordinary.validate_spelling().is_ok());
    assert!(
        Selection {
            profile: {
                let mut profile = rustx::local_runtime::config::AgentProfileDocument::default();
                profile.tools.builtin = [(
                    "read".into(),
                    rustx::capabilities::selection::SourceExposure::Direct,
                )]
                .into();
                profile
            },
            ..Selection::default()
        }
        .validate()
        .is_ok()
    );
}

/// Issue #259 regression 16: the `todo` Tool definition is stable for the
/// lifetime of a composition.
///
/// Todo list contents are conversation state, not capability state, so
/// creating, completing, and clearing tasks must leave the published Tool
/// definition and the capability revision exactly where they were. A schema
/// that appeared only once the list was non-empty would make the model's
/// capability set a function of its own working state.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn ext259_the_todo_tool_schema_is_stable_across_list_mutations() {
    use rustx::tools::todo::{TodoStatus, TodoTask};

    let fixture = common::native_fixture_with_extensions(
        Vec::new(),
        rustx::tools::native::NativeToolPolicies::default(),
        &NativeAgentExtensions::with_todo(),
    );
    let capability = common::capability_lease_with(
        rustx::tools::executor::ToolRegistry::new(),
        &fixture.runtime,
        rustx::capabilities::AgentActivation {
            profile: rustx::local_runtime::config::AgentProfileDocument {
                extensions: common::plugin_document(fixture.runtime.extensions()),
                ..Default::default()
            },
            ..Default::default()
        },
    )
    .await;
    let (lease, coordinator) = capability.into_lease_and_coordinator();
    let definition_of = |snapshot: &rustx::capabilities::CapabilitySnapshot| {
        snapshot
            .tool_registry()
            .definitions()
            .into_iter()
            .find(|definition| definition.name == "todo_write")
            .expect("an enabled Todo extension publishes its Tool")
            .clone()
    };

    let before = definition_of(lease.snapshot());
    let revision_before = lease.revision();
    assert!(
        fixture
            .runtime
            .todo_snapshot()
            .expect("Todo is composed")
            .todos
            .is_empty(),
        "the Tool exists over an empty list, which is the whole point"
    );

    // Drive the list through its real authority: create, complete, clear.
    let todos = fixture.runtime.todos().expect("Todo is composed");
    for step in 0..3u8 {
        let batch = todos.open_batch().expect("one batch at a time");
        let snapshot = batch.test_writer().replace_direct(match step {
            0 | 1 => vec![TodoTask {
                content: "Write the parser".to_owned(),
                status: if step == 0 {
                    TodoStatus::Pending
                } else {
                    TodoStatus::Completed
                },
            }],
            _ => Vec::new(),
        });
        batch.settle(&[common::todo_result_message(
            &format!("mutation-{step}"),
            &snapshot,
        )]);

        assert_eq!(
            definition_of(lease.snapshot()),
            before,
            "a Todo mutation never republishes the Tool definition"
        );
        assert_eq!(
            lease.revision(),
            revision_before,
            "nor does it advance the capability revision"
        );
        assert_eq!(
            coordinator.current_snapshot().revision(),
            revision_before,
            "the coordinator publishes nothing on a Todo state change either"
        );
    }
}

/// Issue #259 regressions 5, 6 and 15: Todo and Agent Status are independent
/// axes, and neither changes anything the Agent Loop owns.
///
/// All four combinations run the *same* scripted attempt — a fresh inbound
/// turn, a settled foreground tool batch, a stop — against a conversation
/// whose committed list already holds actionable work, which is precisely the
/// state a Todo reminder is about. What differs is only what each composition
/// is supposed to produce:
///
/// ```text
/// Todo on,  Status on   the Todo Tool is published, and a Todo section is
///                       admitted into Agent Status
/// Todo on,  Status off  the Todo Tool is published; no Agent Status at all
/// Todo off, Status on   Agent Status runs, with NO Todo section fabricated
/// Todo off, Status on   Time/Background are unaffected by Todo's absence
/// Todo off, Status off  neither
/// ```
///
/// Everything else — admission, request count, canonical history, tool call
/// identities and statuses, the durable Event Journal's ordering, terminal
/// settlement — is compared across all four and must be identical.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[allow(clippy::too_many_lines)]
async fn ext259_todo_and_agent_status_are_independent_and_change_no_loop_semantics() {
    use rustx::tools::todo::{TodoStatus, TodoTask};

    let call = scripted("ext259-call", "ext259-tool", "worker");
    let script = vec![tool_turn(std::slice::from_ref(&call)), stop_turn()];

    let mut ordinary = Vec::new();
    let mut observed = Vec::new();
    for (todo, agent_status) in [(true, true), (true, false), (false, true), (false, false)] {
        let extensions = todo_and_status(todo, agent_status);
        let fixture = common::native_fixture_with_extensions(
            Vec::new(),
            rustx::tools::native::NativeToolPolicies::default(),
            &extensions,
        );

        // Seed actionable committed work wherever a list exists, through the
        // list's real batch authority and its real canonical evidence.
        if let Some(todos) = fixture.runtime.todos() {
            let batch = todos.open_batch().expect("a fresh list opens one batch");
            let snapshot = batch.test_writer().replace_direct(vec![TodoTask {
                content: "Write the parser".to_owned(),
                status: TodoStatus::Pending,
            }]);
            batch.settle(&[common::todo_result_message("seed", &snapshot)]);
            assert_eq!(
                fixture
                    .runtime
                    .todo_snapshot()
                    .expect("Todo is composed")
                    .todos
                    .len(),
                1
            );
        }

        let tool = FakeTool::new(
            common::tool_policies("worker", "ext259-tool", ToolExecutionPolicy::ForegroundOnly),
            success_result("worker"),
        );
        let mut tools = fixture.ordinary_registry.clone();
        tool.register(&mut tools);
        let model = fake_model(script.clone());
        let (result, recorder) = run(&extensions, &fixture.runtime, tools, model.clone()).await;

        assert!(
            matches!(result.outcome, AttemptOutcome::Completed { .. }),
            "every combination settles the attempt normally: {:?}",
            result.outcome
        );

        // The Tool half of the composition, read off the registry the attempt
        // actually ran against.
        let todo_tool_published = fixture
            .registry
            .definitions()
            .iter()
            .any(|definition| definition.name == "todo_write");
        // The status half: the sections Agent Status actually admitted.
        let sections: Vec<String> = recorder
            .observations()
            .iter()
            .flat_map(|observation| observation.status.sections.iter())
            .map(|section| section.id.to_string())
            .collect();

        let mut semantics = ordinary_semantics(&result, fixture.store.as_ref());
        semantics.request_count = model.requests().len();
        ordinary.push(semantics);
        observed.push((todo_tool_published, sections));

        // The list survives the attempt untouched in every composition: this
        // attempt calls `worker`, not `todo`.
        assert_eq!(
            fixture.runtime.todo_snapshot().map(|list| list.todos.len()),
            Some(1),
            "current state remains independent of Plugin visibility"
        );
    }

    let [both, todo_only, status_only, neither] = <[_; 4]>::try_from(observed).expect("four runs");

    // Todo on, Agent Status on: both halves present.
    assert!(both.0, "an enabled Todo extension publishes its Tool");
    assert!(
        both.1.iter().any(|id| id == "todo"),
        "and Agent Status admits the Todo section it was offered: {:?}",
        both.1
    );

    // Todo on, Agent Status off: the Tool and the list are fully composed,
    // and there is simply no reminder.
    assert!(
        todo_only.0,
        "Todo does not need Agent Status to publish its Tool"
    );
    assert!(
        todo_only.1.is_empty(),
        "with no Agent Status composed there is no status of any kind: {:?}",
        todo_only.1
    );

    // Todo off, Agent Status on: Time and Background continue, and no Todo
    // section is fabricated from anywhere.
    assert!(!status_only.0, "a disabled Todo publishes no Tool");
    assert!(
        !status_only.1.iter().any(|id| id == "todo"),
        "no Todo section is fabricated without the Todo extension: {:?}",
        status_only.1
    );
    assert!(
        status_only.1.iter().any(|id| id == "temporal"),
        "and the other contributors are entirely unaffected: {:?}",
        status_only.1
    );

    assert!(!neither.0 && neither.1.is_empty());

    // And the Agent Loop's own semantics are identical across all four.
    for (index, semantics) in ordinary.iter().enumerate().skip(1) {
        assert_eq!(
            *semantics, ordinary[0],
            "combination {index} changed admission, request count, canonical history, tool \
             identities/statuses, terminal ordering, or durable event ordering"
        );
    }
}

/// Issue #259 regressions 12 and 13: extension state and canonical history
/// are different facts, and a launch decides only the former.
///
/// One conversation is driven through three consecutive compositions over the
/// *same* durable store, which is exactly what restart/resume is:
///
/// ```text
/// launch 1  Todo composed    commits a real todo result
/// launch 2  Todo absent      no current list, no Tool; history untouched
/// launch 3  Todo composed    rebuilds launch 1's accepted snapshot exactly
/// ```
///
/// The third launch is the reconstruction contract: it must recover the
/// latest accepted authoritative snapshot from canonical evidence, and it
/// must do so by *reading* the newest result rather than replaying
/// mutations — so it commits no new `ToolResult` and emits no new event.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn ext259_disabling_todo_preserves_history_and_re_enabling_reconstructs_it() {
    use rustx::tools::todo::{TodoStatus, TodoTask};

    let dir = tempfile::tempdir().expect("lab");
    let workspace = dir.path().join("workspace");
    std::fs::create_dir_all(&workspace).expect("workspace");
    let conversation =
        rustx::runtime::identity::ConversationId::new("conv_b804ac0f-9015-746d-89ec-146a29f6b0c2");
    let store = Arc::new(
        rustx::durable::SqliteConversationStore::open(
            conversation.clone(),
            &dir.path().join("conversation.sqlite"),
        )
        .expect("durable store"),
    );
    let launch = |todo: bool| {
        rustx::tools::runtime::ConversationToolRuntime::from_config(
            conversation.clone(),
            rustx::tools::runtime::ConversationRuntimeConfig {
                durable_binding: Some(rustx::durable::ConversationStoreBinding::new(Arc::clone(
                    &store,
                ))),
                ..rustx::tools::runtime::ConversationRuntimeConfig::new(
                    &workspace,
                    dir.path().join("artifacts"),
                )
            }
            .with_extensions(if todo {
                NativeAgentExtensions::with_todo()
            } else {
                NativeAgentExtensions::none()
            }),
        )
        .expect("tool runtime")
    };

    // ---- Launch 1: Todo composed, one accepted mutation ----
    let first = launch(true);
    let todos = first.todos().expect("launch 1 composes Todo");
    let batch = todos.open_batch().expect("one batch");
    let accepted = batch.test_writer().replace_direct(vec![TodoTask {
        content: "Write the parser".to_owned(),
        status: TodoStatus::Pending,
    }]);
    let evidence = common::todo_result_message("accepted", &accepted);
    // The canonical evidence is what makes the settlement truthful, so it is
    // committed to the Ledger, not merely handed to the batch.
    store
        .initialize(&[
            rustx::message::types::MessageBlock::Assistant(
                rustx::message::types::AssistantMessageBlock {
                    aborted: false,
                    id: rustx::runtime::identity::MessageId::new("assistant"),
                    content: vec![rustx::message::types::AssistantContentBlock::ToolCall(
                        rustx::tools::types::ToolCall {
                            id: rustx::runtime::identity::ToolCallId::new("call-accepted"),
                            tool_id: rustx::runtime::identity::ToolId::new(
                                rustx::tools::todo::TODO_TOOL_ID,
                            ),
                            name: "todo_write".into(),
                            arguments: serde_json::json!({"todos": accepted.todos}),
                            arguments_error: None,
                        },
                    )],
                },
            ),
            evidence.clone(),
        ])
        .expect("commit the canonical todo result");
    batch.settle(std::slice::from_ref(&evidence));
    assert_eq!(first.todo_snapshot().expect("composed"), accepted);
    let canonical_before = store.load_canonical().expect("canonical history");
    let events_before = store.read_events(None, 256).expect("events").events.len();
    drop(first);

    // ---- Launch 2: Todo absent ----
    let second = launch(false);
    assert!(
        second.todos().is_some() && second.todo_snapshot().as_ref() == Some(&accepted),
        "disabling a Plugin preserves its independently owned current state"
    );
    let mut extension_registry = rustx::tools::executor::ToolRegistry::new();
    second
        .extension_tool_plane_for(second.extensions())
        .register_into(&mut extension_registry)
        .unwrap();
    assert!(
        extension_registry.names().is_empty(),
        "and publishes no current todo Tool"
    );
    assert_eq!(
        store.load_canonical().expect("canonical history"),
        canonical_before,
        "disabling the extension rewrites, hides, and deletes nothing"
    );
    drop(second);

    // ---- Launch 3: Todo composed again ----
    let third = launch(true);
    assert_eq!(
        third.todo_snapshot().expect("launch 3 composes Todo"),
        accepted,
        "re-enabling reconstructs the latest accepted authoritative snapshot"
    );
    assert_eq!(
        store.load_canonical().expect("canonical history"),
        canonical_before,
        "reconstruction reads the newest result; it never replays a mutation, so it \
         commits no duplicate ToolResult"
    );
    assert_eq!(
        store.read_events(None, 256).expect("events").events.len(),
        events_before,
        "and generates no duplicate events"
    );
    // The reconstructed list is a live authority, not a frozen copy: it opens
    // batches and accepts a new whole-list replacement.
    let batch = third
        .todos()
        .expect("composed")
        .open_batch()
        .expect("the reconstructed list opens a batch");
    let replaced = batch.test_writer().replace_direct(vec![TodoTask {
        content: "Write the tests".to_owned(),
        status: TodoStatus::Pending,
    }]);
    assert_eq!(replaced.todos[0].content, "Write the tests");
    drop(batch);
    assert_eq!(third.todo_snapshot().expect("composed"), accepted);
}

/// CFG3 changes Plugin capability selection at publication while retaining state.
#[tokio::test]
async fn cfg3_plugin_publication_changes_tools_without_replacing_domain_state() {
    let extensions = NativeAgentExtensions::with_todo();
    let fixture = common::native_fixture_with_extensions(
        Vec::new(),
        crate::tools::NativeToolPolicies::default(),
        &extensions,
    );
    let capability =
        common::capability_lease(fixture.ordinary_registry.clone(), &fixture.runtime).await;
    let (lease, coordinator) = capability.into_lease_and_coordinator();
    let frozen = lease.snapshot().clone();
    assert!(frozen.tool_registry().names().contains(&"todo_write"));
    drop(lease);
    for enabled in [false, true] {
        let mut activation = rustx::capabilities::AgentActivation::default();
        activation.profile.extensions.todo.enabled = enabled;
        let candidate = coordinator
            .prepare_candidate_with_inputs(rustx::capabilities::CapabilityResourceInputs {
                source_demand: crate::capabilities::source::ToolSourceDemand::default(),
                base_tool_registry: Arc::new(fixture.ordinary_registry.clone()),
                agent_activation: activation,
                skill_discovery: crate::skills::SkillDiscoveryConfig::default(),
                mcp_servers: std::collections::BTreeMap::default(),
                base_environment: fixture.runtime.environment().clone(),
            })
            .await
            .unwrap();
        let before = coordinator.current_snapshot().revision();
        coordinator.commit(candidate).unwrap();
        assert!(coordinator.current_snapshot().revision() > before);
        assert_eq!(
            coordinator
                .current_snapshot()
                .tool_registry()
                .names()
                .contains(&"todo_write"),
            enabled
        );
        assert!(fixture.runtime.todos().is_some());
        assert!(
            frozen.tool_registry().names().contains(&"todo_write"),
            "admitted snapshot stays frozen"
        );
    }
}

// ---------------------------------------------------------------------------
// Issue #259 — one frozen composition, four facets.
//
// The contract these prove is the one the whole migration rests on:
//
// ```text
// NativeAgentExtensions          one frozen value, stored by the conversation
//   |                            tool runtime that materializes it
//   |-- ConversationTodoList     Todo state authority
//   |-- ExtensionToolPlane       the model Tool surface, DERIVED from that
//   |                            authority — the only constructor reads the
//   |                            owners, never a configuration value
//   |-- AgentStatusEngine        the status materialization
//   `-- native_extensions()      the Runtime Client effective projection,
//                                read straight off the stored value
// ```
//
// So the invalid states #259 is about are not "rejected at runtime"; the
// non-empty Tool plane has no constructor that does not take the state owner,
// and the `ConversationRuntime` ownership-transfer boundary refuses the one
// remaining way to build an incoherent runtime — pairing facets materialized
// for two different compositions.
// ---------------------------------------------------------------------------

/// Composes one `ConversationRuntime` over an explicit conversation tool
/// runtime and an explicit extension Tool plane (Issue #259).
///
/// This is the **real** ownership-transfer boundary — the place a
/// conversation's Todo state owner, its extension Tool plane, and its Agent
/// Status engine become one runtime — so it is where the single-composition
/// invariant is proved, rather than at `LocalConversationCore`. Passing the
/// plane separately is what lets a test hand this boundary two facets
/// materialized for two different compositions; production never can, because
/// both real composition sites derive the plane from the tool runtime they
/// just built.
///
/// The Agent Status engine is derived from the tool runtime's own frozen
/// composition, for the same reason: it is a facet of one decision, not a
/// second input.
///
/// # Errors
///
/// Returns the construction failure, including
/// `ConversationRuntimeError::ExtensionCompositionMismatch` when the facets
/// do not follow from one frozen composition.
async fn conversation_runtime_with_extension_plane(
    tool_runtime: &rustx::tools::runtime::ConversationToolRuntime,
    extension_tools: rustx::extensions::ExtensionToolPlane,
) -> Result<ComposedRuntime, rustx::runtime::ConversationRuntimeError> {
    let capability = extension_capability(tool_runtime, extension_tools, Publication::Published)
        .published()
        .await;
    conversation_runtime_over(tool_runtime, capability)
}

/// Whether a fixture publishes an executable capability generation before the
/// runtime is constructed (Issue #259).
///
/// This is a caller decision precisely because the two are different facts.
/// A `CapabilityCoordinator` holds its configured extension Tool plane from
/// construction, but opens at revision zero with an **empty** executable
/// registry and publishes nothing until a prepared candidate is committed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Publication {
    /// `prepare_candidate()` then `commit()`: the active generation really
    /// carries the configured extension Tools.
    Published,
    /// Neither prepared nor committed. The configured plane still names the
    /// extension Tool; nothing executable carries it.
    Unpublished,
}

/// One capability coordinator over `tool_runtime`'s conversation, configured
/// with `extension_tools` and published — or deliberately not — per
/// `publication`.
fn extension_capability(
    tool_runtime: &rustx::tools::runtime::ConversationToolRuntime,
    extension_tools: rustx::extensions::ExtensionToolPlane,
    publication: Publication,
) -> ExtensionCapability {
    let dir = tempfile::tempdir().expect("capability temp dir");
    let coordinator = rustx::capabilities::CapabilityCoordinator::new(
        rustx::capabilities::CapabilityCoordinatorConfig {
            source_demand: rustx::capabilities::source::ToolSourceDemand::default(),
            conversation_id: tool_runtime.conversation_id().clone(),
            workspace: tool_runtime.workspace().clone(),
            base_tool_registry: std::sync::Arc::new(rustx::tools::executor::ToolRegistry::new()),
            extension_tools,
            agent_activation: rustx::capabilities::AgentActivation {
                profile: rustx::local_runtime::config::AgentProfileDocument {
                    extensions: common::plugin_document(tool_runtime.extensions()),
                    ..Default::default()
                },
                ..Default::default()
            },
            skill_discovery: rustx::skills::SkillDiscoveryConfig::default(),
            mcp_servers: std::collections::BTreeMap::new(),
            base_environment: tool_runtime.environment().clone(),
            environment_store_root: dir.path().join("skill-env"),
        },
    )
    .expect("capability coordinator");
    match publication {
        // `prepare_candidate` is async, so publication is driven by the
        // caller's runtime through `publish()`; keeping it out of this
        // constructor is what lets the unpublished case contain literally no
        // preparation call.
        Publication::Published => ExtensionCapability {
            coordinator,
            publish: true,
            _dir: dir,
        },
        Publication::Unpublished => ExtensionCapability {
            coordinator,
            publish: false,
            _dir: dir,
        },
    }
}

/// A coordinator and the environment-store root it outlives.
struct ExtensionCapability {
    coordinator: rustx::capabilities::CapabilityCoordinator,
    publish: bool,
    _dir: tempfile::TempDir,
}

impl ExtensionCapability {
    /// Publishes the configured generation, when this fixture asked for one.
    async fn published(self) -> Self {
        if self.publish {
            let candidate = self
                .coordinator
                .prepare_candidate()
                .await
                .expect("candidate preparation");
            self.coordinator
                .commit(candidate)
                .expect("candidate commit");
        }
        self
    }

    /// The extension Tool authority the **currently active** generation
    /// carries, by exact canonical `ToolDefinition` rather than by name.
    fn active_carries_todo(&self) -> bool {
        let canonical = rustx::tools::native::todo_tool_definition();
        self.coordinator
            .current_snapshot()
            .tool_registry()
            .definitions()
            .contains(&canonical)
    }
}

/// Composes one `ConversationRuntime` over an already-built capability.
fn conversation_runtime_over(
    tool_runtime: &rustx::tools::runtime::ConversationToolRuntime,
    capability: ExtensionCapability,
) -> Result<ComposedRuntime, rustx::runtime::ConversationRuntimeError> {
    conversation_runtime_over_model(
        tool_runtime,
        capability,
        support::fake::fake_model(Vec::new()),
    )
}

fn conversation_runtime_over_model(
    tool_runtime: &rustx::tools::runtime::ConversationToolRuntime,
    capability: ExtensionCapability,
    model: Arc<FakeModel>,
) -> Result<ComposedRuntime, rustx::runtime::ConversationRuntimeError> {
    let ExtensionCapability {
        coordinator,
        publish: _,
        _dir: dir,
    } = capability;
    let estimator: std::sync::Arc<dyn rustx::context::TokenEstimator> =
        std::sync::Arc::new(rustx::context::DefaultTokenEstimator);
    let runtime =
        rustx::runtime::ConversationRuntime::new(rustx::runtime::RuntimeConversationConfig {
            explicit_model: true,
            agent_id: rustx::runtime::identity::AgentId::new("agent-extension-composition"),
            model: support::model::scripted_session_model(model),
            // Extension composition suites drive FakeTool execution; Plan
            // would deny starts without elevation and hang liveness waits.
            approval_mode: rustx::runtime::ApprovalMode::FullAccess,
            model_timeout_policy: rustx::model::ModelTimeoutPolicy::default(),
            tool_deadline_policy: rustx::tools::deadline::ToolExecutionDeadlinePolicy::default(),
            context: rustx::runtime::ConversationContextConfig {
                status_clock: std::sync::Arc::new(rustx::context::SystemClock),
                estimator,
                // The status facet of the same frozen decision.
                status_engine: tool_runtime
                    .extensions()
                    .agent_status_engine(std::sync::Arc::new(rustx::context::SystemClock)),
            },
            tool_runtime: tool_runtime.clone(),
            resources: std::sync::Arc::new(rustx::runtime::RuntimeResourceSnapshot::new(
                rustx::runtime::RuntimeResourceRevision::new(1),
                Vec::new(),
                None,
                rustx::context::ContextAssembly::new(),
                coordinator.current_snapshot(),
            )),
            capability: coordinator,
            clock: None,
            initial_messages: Vec::new(),
            subagents: None,
            role: crate::runtime::conversation_runtime::ConversationRole::Root,
        })?;
    Ok(ComposedRuntime { runtime, _dir: dir })
}

/// One composed runtime and the environment-store root it outlives.
///
/// The directory is declared **last**: struct fields drop in declaration
/// order, so the runtime and every handle taken from it are released before
/// the directory is removed.
struct ComposedRuntime {
    runtime: rustx::runtime::ConversationRuntime,
    _dir: tempfile::TempDir,
}

/// One conversation tool runtime frozen on an explicit composition.
fn todo_tool_runtime(
    label: &str,
    extensions: &NativeAgentExtensions,
) -> (
    tempfile::TempDir,
    rustx::tools::runtime::ConversationToolRuntime,
) {
    let dir = tempfile::tempdir().expect("lab");
    let runtime = extension_tool_runtime_at(dir.path(), label, extensions);
    (dir, runtime)
}

fn extension_tool_runtime_at(
    root: &std::path::Path,
    label: &str,
    extensions: &NativeAgentExtensions,
) -> rustx::tools::runtime::ConversationToolRuntime {
    let workspace = root.join("workspace");
    std::fs::create_dir_all(&workspace).expect("workspace");
    let conversation = rustx::runtime::identity::ConversationId::new(label);
    let store = Arc::new(
        rustx::durable::SqliteConversationStore::open(
            conversation.clone(),
            &root.join("conversation.sqlite"),
        )
        .expect("fixture store"),
    );
    rustx::tools::runtime::ConversationToolRuntime::from_config(
        conversation,
        rustx::tools::runtime::ConversationRuntimeConfig {
            durable_binding: Some(rustx::durable::ConversationStoreBinding::new(store)),
            ..rustx::tools::runtime::ConversationRuntimeConfig::new(
                workspace,
                root.join("artifacts"),
            )
            .with_extensions(extensions.clone())
        },
    )
    .expect("tool runtime")
}

/// Issue #259 regressions 1 and 4: one frozen composition decides Todo
/// state, the Todo Tool, and the effective projection together.
///
/// The three facets are read back from one materialization, across both
/// authored spellings of the public document. Nothing here configures the
/// Tool surface: it is derived from the state owner, which is why the two
/// columns cannot come apart.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn ext259_one_frozen_composition_decides_todo_state_tool_and_projection() {
    for composed in [true, false] {
        let extensions = composition(serde_json::json!({"todo": {"enabled": composed}}));
        let (_dir, runtime) =
            todo_tool_runtime("conv_cb8257ee-cdd7-7aed-b02b-c582225ce1b4", &extensions);

        // Facet 1: the conversation-owned Todo state authority.
        assert!(runtime.todos().is_some());
        assert!(runtime.todo_snapshot().is_some());

        // Facet 2: the extension Tool plane, derived from facet 1.
        let plane = runtime.extension_tool_plane_for(&extensions);
        assert_eq!(
            plane.tool_names(),
            if composed {
                vec!["todo_write".to_owned()]
            } else {
                Vec::new()
            },
            "the published extension Tool set follows the materialized owner"
        );

        // Facet 3: the stored composition the effective projection reads.
        assert_eq!(runtime.extensions(), &extensions);
        assert_eq!(runtime.extensions().todo().is_some(), composed);

        // And the capability plane a coordinator composes from that plane
        // agrees with both, under an ordinary activation policy that selects
        // every ordinary capability.
        let capability =
            common::capability_lease(rustx::tools::executor::ToolRegistry::new(), &runtime).await;
        assert_eq!(
            capability
                .snapshot()
                .tool_registry()
                .names()
                .contains(&"todo_write"),
            composed,
            "the model's Tool set cannot disagree with the conversation's Todo state"
        );
    }
}

/// Issue #259 regressions 2 and 3: neither mismatched runtime is
/// constructible.
///
/// "Todo Tool on / Todo state off" is proved *unrepresentable* rather than
/// rejected: [`ExtensionToolPlane`] has exactly two constructors, and the one
/// that can publish `todo` takes the materialized `ConversationTodoList`. The
/// public one produces the empty plane and nothing else, so there is no value
/// in the process that offers `todo` without a list behind it.
///
/// "Todo state on / Todo Tool off" is what remains representable — a
/// coordinator composed from *another* conversation's materialization — and
/// it is refused at the `ConversationRuntime` ownership-transfer boundary,
/// which is the real construction seam rather than `LocalConversationCore`.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn ext259_neither_mismatched_todo_runtime_can_be_constructed() {
    use rustx::extensions::ExtensionToolPlane;

    // ---- Todo Tool without Todo state: unrepresentable ----
    //
    // The only publicly constructible plane is the empty one. A plane that
    // publishes `todo` can be obtained from nowhere but a tool runtime that
    // materialized the list, so the deterministic `tool_runtime.todos()`
    // failure this blocker is about has no reachable precondition.
    assert!(
        ExtensionToolPlane::none().tool_names().is_empty(),
        "the one public plane constructor cannot publish an extension Tool"
    );
    let (_absent_dir, absent) = todo_tool_runtime(
        "conv_b1dfe066-27bb-7c0f-9d43-9ecafed89054",
        &NativeAgentExtensions::none(),
    );
    assert!(
        absent.todos().is_some()
            && absent
                .extension_tool_plane_for(absent.extensions())
                .tool_names()
                .is_empty()
    );

    // ---- Todo state without the Todo Tool: refused at construction ----
    //
    // Both runtimes are real and individually coherent; the coordinator is
    // composed from the *wrong* one's materialization. That is the only way
    // left to spell the mismatch, and it fails closed.
    let (_owning_dir, owning) = todo_tool_runtime(
        "conv_10377eee-6780-75cf-9386-446246bbd01c",
        &NativeAgentExtensions::with_todo(),
    );
    assert!(owning.todos().is_some());
    let mismatched = conversation_runtime_with_extension_plane(
        &owning,
        absent.extension_tool_plane_for(absent.extensions()),
    )
    .await;
    assert!(
        matches!(
            mismatched,
            Err(
                rustx::runtime::ConversationRuntimeError::ExtensionCompositionMismatch {
                    composed_todo: true,
                    materialized_todo_state: true,
                    configured_todo_tool: false,
                    active_todo_tool: false,
                    ..
                }
            )
        ),
        "a Todo-owning conversation may not be served a Tool plane without its Tool: {:?}",
        mismatched.err()
    );

    // The symmetric pairing is refused for the symmetric reason: a
    // conversation that owns no list may not be served a plane that offers
    // the Tool.
    let (_second_owner_dir, second_owner) = todo_tool_runtime(
        "conv_753fa01e-54ae-75d1-b538-4de65bb9b298",
        &NativeAgentExtensions::with_todo(),
    );
    let reversed =
        conversation_runtime_with_extension_plane(&absent, second_owner.extension_tool_plane())
            .await;
    let reversed = reversed.expect("an unselected backing plane grants no capability");
    assert!(
        !reversed
            .runtime
            .capability()
            .current_snapshot()
            .tool_registry()
            .names()
            .contains(&"todo_write")
    );

    // And the coherent pairing of the same two facets constructs normally,
    // so the two refusals above are about the mismatch and not about the
    // fixture.
    let coherent =
        conversation_runtime_with_extension_plane(&owning, owning.extension_tool_plane()).await;
    assert!(
        coherent.is_ok(),
        "the coherent composition constructs: {:?}",
        coherent.err()
    );
}

/// Issue #259: a coordinator *configured* to publish `todo` is not a
/// coordinator that *has* published it.
///
/// `CapabilityCoordinator::new` deliberately opens at revision zero, whose
/// active executable registry is empty — only a prepared, committed candidate
/// publishes executable authority. So the configured extension Tool plane and
/// the currently active capability generation are different facts, and only
/// the second one lets the Agent Loop dispatch the Tool:
///
/// ```text
/// configured plane   what a FUTURE prepared candidate will carry
/// active snapshot    what the CURRENT executable generation carries
/// ```
///
/// Checking only the configured plane would therefore admit a runtime whose
/// model is offered `todo` while the active registry cannot dispatch it —
/// exactly the architectural failure #259 exists to prevent. This drives both
/// halves over one composition:
///
/// ```text
/// Case A  no prepare, no commit  -> construction refused
/// Case B  prepare + commit       -> construction succeeds
/// ```
///
/// Case B is what proves Case A fails because executable authority was never
/// published, and not because the fixture is malformed.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn ext259_a_configured_but_unpublished_todo_tool_cannot_become_a_runtime() {
    // ---- Case A: configured, never published ----
    let (_dir, tool_runtime) = todo_tool_runtime(
        "conv_9af20b57-8bf5-7fd2-a506-180663ec20b7",
        &NativeAgentExtensions::with_todo(),
    );

    // The coordinator is built from this conversation's own materialization,
    // so every *configured* facet agrees. It is then deliberately left
    // unprepared and uncommitted: there is no `prepare_candidate`,
    // no `prepare_candidate_with_inputs`, and no `commit` anywhere below.
    let capability = extension_capability(
        &tool_runtime,
        tool_runtime.extension_tool_plane(),
        Publication::Unpublished,
    );

    // The precondition, stated explicitly: state present, configured plane
    // present, active executable authority absent.
    assert!(
        tool_runtime.todos().is_some(),
        "the conversation materialized its Todo state owner"
    );
    assert!(
        tool_runtime
            .extension_tool_plane()
            .tool_names()
            .contains(&"todo_write".to_owned()),
        "and the configured extension plane names the Tool"
    );
    assert!(
        !capability.active_carries_todo(),
        "but nothing executable carries it: revision zero publishes an empty registry"
    );

    let unpublished = conversation_runtime_over(&tool_runtime, capability);
    assert!(
        matches!(
            unpublished,
            Err(
                rustx::runtime::ConversationRuntimeError::ExtensionCompositionMismatch {
                    composed_todo: true,
                    materialized_todo_state: true,
                    configured_todo_tool: true,
                    active_todo_tool: false,
                    agent_status_agrees: true,
                    ..
                }
            )
        ),
        "a composition whose Tool was never published into an executable \
         generation is refused, and the diagnostic separates the configured \
         plane from the active authority: {:?}",
        unpublished.err()
    );

    // ---- Case B: the same composition, actually published ----
    //
    // A fresh conversation, because the refused construction above must not
    // have consumed one-shot ownership — proved separately by
    // `ext259_a_refused_active_capability_check_consumes_no_ownership` — and
    // because one coordinator identity binds at most one runtime.
    let (_published_dir, published_runtime) = todo_tool_runtime(
        "conv_cdbd1235-337b-7c0e-8612-1d7a9c9574b3",
        &NativeAgentExtensions::with_todo(),
    );
    let published = extension_capability(
        &published_runtime,
        published_runtime.extension_tool_plane(),
        Publication::Published,
    )
    .published()
    .await;
    assert!(
        published.active_carries_todo(),
        "a committed candidate publishes the exact canonical Todo Tool authority"
    );
    let composed = conversation_runtime_over(&published_runtime, published);
    assert!(
        composed.is_ok(),
        "the identical composition constructs once its Tool is really executable: {:?}",
        composed.err()
    );
}

/// Issue #259: the refused active-capability check consumes no one-shot
/// ownership.
///
/// The coherence validation runs in the pure-validation half of
/// `ConversationRuntime::new`, before the conversation tool runtime's
/// inactive claim, before the coordinator's runtime claim, and before mailbox,
/// lifecycle and subagent ownership transfer. A construction it refuses must
/// therefore leave every plane reusable — otherwise one unpublished attempt
/// would permanently poison a conversation that is about to become valid.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn ext259_a_refused_active_capability_check_consumes_no_ownership() {
    let (_dir, tool_runtime) = todo_tool_runtime(
        "conv_304ec7aa-a2c3-7eee-8c65-f04978745f3d",
        &NativeAgentExtensions::with_todo(),
    );

    // One refused construction over an unpublished coordinator.
    let refused = conversation_runtime_over(
        &tool_runtime,
        extension_capability(
            &tool_runtime,
            tool_runtime.extension_tool_plane(),
            Publication::Unpublished,
        ),
    );
    assert!(
        matches!(
            refused,
            Err(rustx::runtime::ConversationRuntimeError::ExtensionCompositionMismatch { .. })
        ),
        "the unpublished capability is refused: {:?}",
        refused.err()
    );

    // The *same* tool runtime — not a fresh one — now composes successfully
    // against a coordinator that really published. That is only possible if
    // the refusal claimed neither its inactive runtime identity nor its
    // mailbox, background or lifecycle ownership.
    let capability = extension_capability(
        &tool_runtime,
        tool_runtime.extension_tool_plane(),
        Publication::Published,
    )
    .published()
    .await;
    let accepted = conversation_runtime_over(&tool_runtime, capability);
    assert!(
        accepted.is_ok(),
        "a refused coherence check leaves the tool runtime claimable: {:?}",
        accepted.err()
    );
}

/// Issue #259 regression 4: the Runtime Client effective Todo projection is
/// the same stored decision the Tool Plane was proved against.
///
/// `native_extensions()` no longer reconstructs the composition from
/// materialized parts — it returns the one value the conversation tool
/// runtime stored — and construction already proved every facet followed from
/// it. So "projection says Todo composed, Tool Plane says otherwise" is not a
/// disagreement the runtime can reach.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn ext259_the_effective_projection_cannot_disagree_with_the_tool_plane() {
    for composed in [true, false] {
        let extensions = composition(serde_json::json!({
            "todo": {"enabled": composed},
            "agent_status": {"enabled": false},
        }));
        let (_dir, tool_runtime) =
            todo_tool_runtime("conv_48c9607b-57a2-726f-ae90-73fc36c4287f", &extensions);
        let composed_runtime = conversation_runtime_with_extension_plane(
            &tool_runtime,
            tool_runtime.extension_tool_plane(),
        )
        .await
        .expect("the coherent composition constructs");
        let runtime = &composed_runtime.runtime;

        let projected = runtime.native_extensions();
        assert_eq!(
            projected, extensions,
            "the projection is the frozen decision"
        );
        assert_eq!(
            projected.todo().is_some(),
            composed,
            "and it is the authoritative Todo answer"
        );
        assert_eq!(
            rustx::runtime_client::settings::EffectivePlugins::project(&projected)
                .todo
                .is_some(),
            composed,
            "the wire projection carries exactly that fact"
        );
        assert!(
            runtime.tool_runtime().todos().is_some(),
            "Conversation-owned current state remains available independently"
        );
        assert_eq!(
            runtime
                .tool_runtime()
                .extension_tool_plane_for(&projected)
                .tool_names()
                .contains(&"todo_write".to_owned()),
            composed,
            "and the Tool Plane the same decision published"
        );
    }
}

fn goal_create_call() -> ScriptedCall {
    ScriptedCall {
        id: "create",
        tool_id: "native.create_goal",
        name: "create_goal",
        arguments: serde_json::json!({"objective": "Keep working until deployment succeeds"}),
    }
}

fn goal_update_call(id: &'static str, revision: u64, action: &str) -> ScriptedCall {
    let mut call = scripted(id, "native.update_goal", "update_goal");
    call.arguments =
        serde_json::json!({"action": action, "goal_id": "goal-1", "revision": revision});
    call
}

fn goal_complete_call() -> ScriptedCall {
    goal_update_call("complete", 1, "complete")
}

fn goal_inspection_tools() -> ToolRegistry {
    let mut tools = ToolRegistry::new();
    for (name, id, output) in [
        ("read", "goal-read", "Repository files read"),
        ("bash", "goal-bash", "Tests need further work"),
    ] {
        FakeTool::new(
            common::tool_policies(name, id, ToolExecutionPolicy::ForegroundOnly),
            success_result(output),
        )
        .register(&mut tools);
    }
    tools
}

fn assert_goal_tool_result(result: &AgentExecutionResult, id: &str, error: Option<&str>) {
    let canonical_messages = result.messages();
    let tool = canonical_messages
        .iter()
        .find_map(|message| match message {
            MessageBlock::Tool(tool) if tool.tool_call_id.as_str() == id => Some(tool),
            _ => None,
        })
        .expect("Tool result committed");
    match (&tool.result.status, error) {
        (rustx::tools::types::ToolExecutionStatus::Success, None) => {}
        (rustx::tools::types::ToolExecutionStatus::Failed { error }, Some(expected)) => {
            assert!(error.contains(expected), "{error}");
        }
        (status, expected) => panic!("{id}: unexpected {status:?}, expected {expected:?}"),
    }
}

/// Exercise the same foreground invocation boundary used by Code Mode. The
/// outer executor has no grant of its own and can only borrow this Attempt's.
#[tokio::test]
async fn goal_programmatic_create_spends_the_same_human_grant_as_direct_calls() {
    use crate::tools::deadline::{ForegroundPolicy, ToolProgressCapability};
    use crate::tools::executor::{
        ToolExecutionContext, ToolExecutionHandle, ToolExecutor, ToolRegistration,
    };
    use crate::tools::invocation::{ProgrammaticInvocationScope, ProgrammaticResultContent};
    use crate::tools::types::ToolExecutionStatus;

    struct Program(Vec<ToolRegistration>);
    impl ToolExecutor for Program {
        fn progress_capability(&self) -> ToolProgressCapability {
            ToolProgressCapability::None
        }

        fn start<'a>(
            &'a self,
            _: ToolInvocation,
            context: ToolExecutionContext<'a>,
        ) -> ToolExecutionHandle<'a> {
            let cancellation = context.cancellation.clone();
            ToolExecutionHandle::settled_by_operation(
                Box::pin(async move {
                    let program = ProgrammaticInvocationScope::new(
                        &context,
                        crate::tools::invocation::Review::ModeCleared,
                    )
                    .unwrap();
                    let create = self
                        .0
                        .iter()
                        .find(|r| r.definition.name == "create_goal")
                        .unwrap();
                    let result = program
                        .invoke_leaf(
                            1,
                            &self.0,
                            &create.definition,
                            &goal_create_call().arguments,
                            |_, _, _| Ok(()),
                            &|reason| panic!("{reason}"),
                        )
                        .await
                        .unwrap();
                    assert_eq!(result.status, ToolExecutionStatus::Success);
                    let ProgrammaticResultContent::Complete {
                        structured_content: Some(value),
                        ..
                    } = result.output
                    else {
                        panic!("Goal must return a structured programmatic result");
                    };
                    assert_eq!(value["goal"]["revision"], 1);
                    assert_eq!(value["activation"], "armed");
                    crate::tools::invocation::terminal(result.status)
                }),
                cancellation,
            )
        }
    }

    let extensions = direct_goal();
    let (_dir, tools) = todo_tool_runtime("conv_94b44ed3-fa18-702e-a837-d743f54abebc", &extensions);
    let mut registry = ToolRegistry::new();
    registry
        .register_with_execution_metadata(
            common::tool_policies(
                "goal_program",
                "goal-program",
                ToolExecutionPolicy::ForegroundOnly,
            ),
            Arc::new(Program(
                tools.extension_tool_plane().registrations().to_vec(),
            )),
            |args| Ok(args.clone()),
            ForegroundPolicy::RuntimeComposite,
        )
        .unwrap();
    let model = fake_model(vec![
        tool_turn(&[scripted("program", "goal-program", "goal_program")]),
        tool_turn(&[goal_complete_call()]),
        tool_turn(&[goal_create_call()]),
        stop_turn(),
    ]);
    let (result, _) = run_with_text(
        &extensions,
        &tools,
        registry,
        model,
        "Keep working until deployment succeeds, then complete the Goal.",
    )
    .await;
    assert_goal_tool_result(&result, "program", None);
    assert_goal_tool_result(&result, "complete", None);
    assert_goal_tool_result(
        &result,
        "create",
        Some("unused current Human request authorization"),
    );
    let goal = tools.durable_store().load_goal().unwrap().unwrap();
    assert_eq!(goal.phase, rustx::goal::GoalPhase::Complete);
    assert_eq!(
        goal.origin,
        rustx::goal::GoalOrigin::HumanAttempt {
            message_id: MessageId::new("ext256-inbound"),
            attempt_id: AttemptId::new("ext256-attempt"),
        }
    );
}

#[tokio::test]
async fn goal_human_updates_use_exact_revisions_and_return_compact_state() {
    let extensions = direct_goal();
    let (_dir, tools) = todo_tool_runtime("conv_6b32134c-e9fd-75cb-923c-936555dcc7ea", &extensions);
    let mut edit = goal_update_call("edit", 2, "edit");
    edit.arguments["objective"] = serde_json::json!("Verify deployment");
    let mut wrong_id = goal_update_call("wrong-id", 3, "complete");
    wrong_id.arguments["goal_id"] = serde_json::json!("another-goal");
    let model = fake_model(vec![
        tool_turn(&[scripted("empty", "native.get_goal", "get_goal")]),
        tool_turn(&[goal_create_call()]),
        tool_turn(&[goal_update_call("pause", 1, "pause")]),
        tool_turn(&[goal_update_call("paused", 2, "pause")]),
        tool_turn(&[edit]),
        tool_turn(&[goal_update_call("stale", 2, "resume")]),
        tool_turn(&[wrong_id]),
        tool_turn(&[goal_update_call("resume", 3, "resume")]),
        tool_turn(&[goal_update_call("complete", 4, "complete")]),
        tool_turn(&[goal_update_call("revive", 5, "resume")]),
        stop_turn(),
    ]);
    let (result, _) = run_with_text(&extensions, &tools, ToolRegistry::new(), model,
        "Keep working until deployment succeeds. Pause, edit the goal to Verify deployment, then resume it and mark it complete once verified.").await;
    for id in [
        "empty", "create", "pause", "paused", "edit", "resume", "complete",
    ] {
        assert_goal_tool_result(&result, id, None);
    }
    for id in ["stale", "wrong-id"] {
        assert_goal_tool_result(&result, id, Some("Stale GoalRef"));
    }
    assert_goal_tool_result(&result, "revive", Some("Create a new Goal"));
    let canonical = result.messages();
    let value = |id: &str| {
        canonical
            .iter()
            .find_map(|message| {
                let MessageBlock::Tool(tool) = message else {
                    return None;
                };
                if tool.tool_call_id.as_str() != id {
                    return None;
                }
                let [rustx::tools::types::ToolResultContent::Json { value }] =
                    tool.result.content.as_slice()
                else {
                    panic!("compact Goal output")
                };
                Some(value.clone())
            })
            .unwrap()
    };
    assert_eq!(value("empty"), serde_json::json!({"goal":null}));
    assert_eq!(value("pause"), value("paused"));
    assert_eq!(
        value("edit"),
        serde_json::json!({
            "goal": {"id":"goal-1", "revision":3, "objective":"Verify deployment", "phase":"paused", "roundsStarted":0, "maxGoalRounds":10},
            "activation":"disarmed",
        })
    );
    assert_eq!(value("resume")["activation"], "armed");
    let goal = tools.durable_store().load_goal().unwrap().unwrap();
    assert_eq!(goal.phase, rustx::goal::GoalPhase::Complete);
    assert_eq!(goal.reference.revision, 5);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn goal84_human_authorization_survives_read_and_test_steps_before_create() {
    let extensions = direct_goal();
    let (_dir, tools) = todo_tool_runtime("conv_bdc47e57-43fd-7174-8d21-5ed2a01531bf", &extensions);
    let model = fake_model(vec![
        tool_turn(&[scripted("read", "goal-read", "read")]),
        tool_turn(&[scripted("test", "goal-bash", "bash")]),
        tool_turn(&[goal_create_call()]),
        stop_turn(),
    ]);
    let (result, _) = run_with_text(
        &extensions,
        &tools,
        goal_inspection_tools(),
        model.clone(),
        "Keep working until all tests pass",
    )
    .await;
    assert_eq!(model.requests().len(), 4);
    for id in ["read", "test", "create"] {
        assert_goal_tool_result(&result, id, None);
    }
    let goal = tools.goal().unwrap().view().unwrap().current.unwrap();
    assert_eq!(
        goal.origin,
        rustx::goal::GoalOrigin::HumanAttempt {
            message_id: MessageId::new("ext256-inbound"),
            attempt_id: AttemptId::new("ext256-attempt"),
        }
    );
    assert_eq!(goal.autonomous_rounds_consumed, 0);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn goal84_successful_create_consumes_authorization_even_within_one_tool_batch() {
    // Prove consumption at the create commit, both across logical steps and
    // before the enclosing ToolResult batch has settled.
    for same_batch in [false, true] {
        let extensions = direct_goal();
        let (_dir, tools) =
            todo_tool_runtime("conv_f5c4d9b8-98e1-7ed5-81f0-ad6d90829090", &extensions);
        let mut second = goal_create_call();
        second.id = "second-create";
        let calls = [goal_create_call(), goal_complete_call(), second];
        let mut script = if same_batch {
            vec![tool_turn(&calls)]
        } else {
            calls
                .iter()
                .map(|call| tool_turn(std::slice::from_ref(call)))
                .collect()
        };
        script.push(stop_turn());
        let (result, _) = run_with_text(
            &extensions,
            &tools,
            ToolRegistry::new(),
            fake_model(script),
            "Keep working until all tests pass",
        )
        .await;
        assert_goal_tool_result(&result, "create", None);
        assert_goal_tool_result(&result, "complete", None);
        assert_goal_tool_result(
            &result,
            "second-create",
            Some("unused current Human request authorization"),
        );
        let goal = tools.goal().unwrap().view().unwrap().current.unwrap();
        assert_eq!(goal.phase, rustx::goal::GoalPhase::Complete);
        assert_eq!(goal.reference.revision, 2);
        assert_eq!(
            goal.origin,
            rustx::goal::GoalOrigin::HumanAttempt {
                message_id: MessageId::new("ext256-inbound"),
                attempt_id: AttemptId::new("ext256-attempt"),
            }
        );
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn goal_model_cannot_choose_or_increase_the_authorized_budget() {
    let extensions = direct_goal();
    let (_dir, tools) = todo_tool_runtime("conv_7356b410-23c5-7fa9-b71f-7891e0a2410e", &extensions);
    let mut forged = goal_create_call();
    forged.id = "choose-budget";
    forged.arguments["autonomous_round_budget"] = serde_json::json!(200);
    let mut increase = goal_complete_call();
    increase.id = "increase-budget";
    increase.arguments["action"] = serde_json::json!("budget");
    increase.arguments["rounds"] = serde_json::json!(200);
    let model = fake_model(vec![
        tool_turn(&[forged]),
        tool_turn(&[goal_create_call()]),
        tool_turn(&[increase]),
        stop_turn(),
    ]);
    let (result, _) = run_with_text(
        &extensions,
        &tools,
        ToolRegistry::new(),
        model,
        "Keep working until deployment succeeds",
    )
    .await;
    assert_goal_tool_result(&result, "choose-budget", Some("autonomous_round_budget"));
    assert_goal_tool_result(&result, "create", None);
    assert_goal_tool_result(&result, "increase-budget", Some("canonical schema"));
    let goal = tools.goal().unwrap().view().unwrap().current.unwrap();
    assert_eq!(goal.reference.revision, 1);
    assert_eq!(goal.autonomous_round_budget, 10);
    assert_eq!(goal.autonomous_rounds_consumed, 0);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn goal84_failed_create_retains_authorization_for_later_valid_create() {
    let extensions = direct_goal();
    let (_dir, tools) = todo_tool_runtime("conv_bf715f40-23c5-7fa9-b71f-7891e0a2410e", &extensions);
    let mut invalid = goal_create_call();
    invalid.id = "invalid-create";
    invalid.arguments["objective"] = serde_json::json!("  ");
    let model = fake_model(vec![
        tool_turn(&[invalid]),
        tool_turn(&[scripted("read", "goal-read", "read")]),
        tool_turn(&[goal_create_call()]),
        stop_turn(),
    ]);
    let (result, _) = run_with_text(
        &extensions,
        &tools,
        goal_inspection_tools(),
        model,
        "Keep working until all tests pass",
    )
    .await;
    assert_goal_tool_result(&result, "invalid-create", Some("out of bounds"));
    assert_goal_tool_result(&result, "read", None);
    assert_goal_tool_result(&result, "create", None);
    let goal = tools.goal().unwrap().view().unwrap().current.unwrap();
    assert_eq!(goal.reference.revision, 1);
    assert_eq!(
        goal.origin,
        rustx::goal::GoalOrigin::HumanAttempt {
            message_id: MessageId::new("ext256-inbound"),
            attempt_id: AttemptId::new("ext256-attempt"),
        }
    );
    assert_eq!(goal.autonomous_rounds_consumed, 0);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn goal84_recovery_authorizes_pending_human_but_does_not_infer_continuation_authority() {
    for already_adopted in [false, true] {
        let extensions = direct_goal();
        let (_dir, tools) =
            todo_tool_runtime("conv_3006f1b9-cb5a-7f6f-ac57-889774a1100e", &extensions);
        let store = tools.durable_store();
        store.initialize(&[]).unwrap();
        let human = inbound("recovered-human", "Keep working until tests pass");
        let accepted = store
            .accept_inbound(rustx::durable::InboundDraft {
                message_id: Some(human.id),
                source: human.source,
                kind: human.kind,
                content: human.content,
                timestamp: human.timestamp.unwrap(),
                correlation: None,
            })
            .unwrap();
        if already_adopted {
            store.adopt_pending_batch(accepted.sequence, None).unwrap();
        }
        // Crash prefix: either Pending Inbound, or adopted before model start.
        // The latter restores an answer obligation, not a fresh Human identity.
        let mut script = vec![
            tool_turn(&[scripted("inspect", "native.get_goal", "get_goal")]),
            tool_turn(&[goal_create_call()]),
        ];
        if !already_adopted {
            script.push(tool_turn(&[goal_complete_call()]));
        }
        script.push(stop_turn());
        let model = fake_model(script);
        let capability =
            extension_capability(&tools, tools.extension_tool_plane(), Publication::Published)
                .published()
                .await;
        let composed = conversation_runtime_over_model(&tools, capability, model.clone()).unwrap();
        assert_eq!(
            composed.runtime.recovery().resume(),
            if already_adopted {
                rustx::runtime::recovery::ResumeDisposition::ContinueAdoptedTurn { goal: None }
            } else {
                rustx::runtime::recovery::ResumeDisposition::PendingInboundOnly
            },
        );
        // Subscribe before activation: a fast recovered attempt can settle on
        // another worker before activate() returns. notify_waiters does not
        // retain that notification for futures created after settlement.
        let settled = composed.runtime.settlement_signal().notified();
        composed.runtime.activate();
        tokio::time::timeout(Duration::from_secs(10), settled)
            .await
            .expect("recovered attempt settles");
        assert!(
            model.requests()[0]
                .messages
                .iter()
                .any(|message| message.canonical_id() == Some(&accepted.message_id))
        );
        let canonical = store.load_canonical().unwrap();
        let status = canonical
            .iter()
            .find_map(|message| match message {
                MessageBlock::Tool(tool) if tool.tool_call_id.as_str() == "create" => {
                    Some(&tool.result.status)
                }
                _ => None,
            })
            .expect("create result committed");
        if already_adopted {
            assert!(
                matches!(status, rustx::tools::types::ToolExecutionStatus::Failed { error }
                if error.contains("unused current Human request authorization"))
            );
            assert!(tools.goal().unwrap().view().unwrap().current.is_none());
        } else {
            assert_eq!(*status, rustx::tools::types::ToolExecutionStatus::Success);
            let goal = tools.goal().unwrap().view().unwrap().current.unwrap();
            assert!(
                matches!(goal.origin, rustx::goal::GoalOrigin::HumanAttempt { message_id, .. }
                if message_id == accepted.message_id)
            );
            assert_eq!(goal.phase, rustx::goal::GoalPhase::Complete);
        }
        composed.runtime.shutdown().await.unwrap();
    }
}

fn goal_display(view: &rustx::goal::GoalView) -> rustx::observation::goal::RuntimeClientGoalView {
    rustx::observation::goal::RuntimeClientGoalView::from_native(view.current.as_ref())
}

async fn goal_event(
    subscription: &rustx::runtime_client::EventSubscription,
) -> (
    rustx::observation::goal::RuntimeClientGoalView,
    rustx::runtime_client::RuntimeClientCursor,
) {
    tokio::time::timeout(Duration::from_secs(10), async {
        loop {
            match subscription.next().await {
                rustx::runtime_client::EventDelivery::Event(event) => {
                    if let Some(view) = event.event.facts().iter().find_map(|fact| {
                        if let rustx::runtime_client::RuntimeClientEvent::GoalChanged { view } =
                            fact
                        {
                            Some(view.clone())
                        } else {
                            None
                        }
                    }) {
                        return (view, event.cursor);
                    }
                }
                other => panic!("Goal stream ended: {other:?}"),
            }
        }
    })
    .await
    .expect("Goal observation must arrive")
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn goal84_safe_boundary_non_human_start_authorizes_exact_later_human() {
    goal_safe_boundary_origin(UserSource::Runtime, true).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn goal84_safe_boundary_human_b_replaces_a_survives_steps_and_is_consumed() {
    goal_safe_boundary_origin(UserSource::Human, true).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn goal84_safe_boundary_runtime_input_preserves_human_authorization() {
    goal_safe_boundary_origin(UserSource::Human, false).await;
}

async fn goal_safe_boundary_origin(source: UserSource, newer_human: bool) {
    let extensions = direct_goal();
    let (_dir, tools) = todo_tool_runtime("conv_75f4ca52-06ba-77e2-99fe-3830abcc01cc", &extensions);
    let (release, wait) = support::fake::model_release();
    let mut first = tool_turn(&[scripted("read-a", "goal-read", "read")]);
    first.insert(1, FakeStep::ParkUntilReleased(wait));
    let mut stale_create = goal_create_call();
    stale_create.id = "stale-create";
    let model = fake_model(vec![
        first,
        tool_turn(&[scripted("read-b", "goal-read", "read")]),
        tool_turn(&[scripted("test", "goal-bash", "bash")]),
        tool_turn(&[goal_create_call()]),
        tool_turn(&[goal_complete_call()]),
        tool_turn(&[stale_create]),
        stop_turn(),
    ]);
    let capability = common::capability_lease(goal_inspection_tools(), &tools).await;
    let mut initial = inbound("human-a", "Initial request");
    initial.source = source.clone();
    let trigger = if source == UserSource::Human {
        InitialTurnTrigger::FreshInbound(FreshInboundTurn::new(vec![initial.id.clone()]).unwrap())
    } else {
        InitialTurnTrigger::Continuation
    };
    let request = AgentExecutionRequest {
        agent_id: AgentId::new("goal-agent"),
        conversation_id: tools.conversation_id().clone(),
        attempt_id: AttemptId::new("goal-attempt"),
        conversation: rustx::conversation::ConversationState::from_messages(vec![
            MessageBlock::User(initial),
        ])
        .unwrap(),
        initial_turn_trigger: trigger,
        model: support::attempt_model(model.clone(), "goal-model"),
    };
    let mut parked = model.parked();
    let mailbox = tools.mailbox();
    let controller = tokio::spawn(async move {
        tokio::time::timeout(Duration::from_secs(10), parked.wait_for(|value| *value))
            .await
            .unwrap()
            .unwrap();
        // Explicit native sequence: optionally two Humans, then Runtime input.
        if newer_human {
            mailbox
                .enqueue(inbound("human-b1", "Keep working until tests pass"))
                .unwrap();
            mailbox
                .enqueue(inbound(
                    "human-b2",
                    "Keep working until deployment succeeds",
                ))
                .unwrap();
        }
        let mut runtime_tail = inbound("runtime-tail", "A runtime observation");
        runtime_tail.source = UserSource::Runtime;
        mailbox.enqueue(runtime_tail).unwrap();
        release.send(true).unwrap();
    });
    let cancellation = AgentCancellation::new(CancellationReason::UserRequested);
    let result = AgentExecution::new(
        request,
        capability.into_lease(),
        &cancellation,
        support::default_execution_policy(),
        context_runtime(&model, &extensions),
        &tools,
        rustx::agent::AttemptLifecycle::inert(),
    )
    .unwrap()
    .run()
    .await;
    controller.await.unwrap();
    assert!(
        matches!(result.outcome, AttemptOutcome::Completed { .. }),
        "{:?}",
        result.outcome
    );
    let requests = model.requests();
    assert_eq!(requests.len(), 7);
    assert!(!requests[0].messages.iter().any(
        |m| matches!(m.as_canonical(), Some(MessageBlock::User(u)) if u.id.as_str() == "human-b2")
    ));
    assert_eq!(requests[1].messages.iter().any(
        |m| matches!(m.as_canonical(), Some(MessageBlock::User(u)) if u.id.as_str() == "human-b2")
    ), newer_human);
    assert!(requests[1].messages.iter().any(
        |m| matches!(m.as_canonical(), Some(MessageBlock::User(u)) if u.id.as_str() == "runtime-tail")
    ));
    for id in ["read-a", "read-b", "test", "create", "complete"] {
        assert_goal_tool_result(&result, id, None);
    }
    let goal = tools.goal().unwrap().view().unwrap().current.unwrap();
    assert_eq!(
        goal.origin,
        rustx::goal::GoalOrigin::HumanAttempt {
            message_id: MessageId::new(if newer_human { "human-b2" } else { "human-a" }),
            attempt_id: AttemptId::new("goal-attempt")
        }
    );
    assert_eq!(goal.phase, rustx::goal::GoalPhase::Complete);
    assert_eq!(goal.autonomous_rounds_consumed, 0);
    assert_eq!(
        goal.reference.revision, 2,
        "later step cannot create another Goal using stale Human authorization"
    );
    assert_goal_tool_result(
        &result,
        "stale-create",
        Some("unused current Human request authorization"),
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn goal351_runtime_client_projection_same_cursor_controls_and_replay() {
    use rustx::goal::{GoalControl, GoalMutation};
    let extensions = direct_goal();
    let (_dir, tools) = todo_tool_runtime("conv_daf85bf4-ff53-7400-afbf-d4e4d8b4dc5b", &extensions);
    let model = fake_model(vec![vec![FakeStep::ParkUntilCancelled]]);
    let capability =
        extension_capability(&tools, tools.extension_tool_plane(), Publication::Published)
            .published()
            .await;
    let composed = conversation_runtime_over_model(&tools, capability, model.clone()).unwrap();
    let host = rustx::runtime_client::RuntimeClientHost::new(
        rustx::runtime_client::RuntimeClientHostConfig {
            runtime: composed.runtime.clone(),
            replay_limit: None,
        },
    )
    .unwrap();
    let (attachment, _) = host
        .attach(rustx::runtime_client::RUNTIME_CLIENT_PROTOCOL_VERSION)
        .unwrap();
    composed.runtime.activate();
    let mut parked = model.parked();
    composed
        .runtime
        .submit_inbound(inbound("unused", "Hold foreground").content)
        .await
        .unwrap();
    tokio::time::timeout(Duration::from_secs(10), parked.wait_for(|value| *value))
        .await
        .unwrap()
        .unwrap();
    // Join publication of the admitted native request before freezing the
    // asynchronous source reader. The provider gate alone precedes that handoff.
    let checkpoint_owner = host.clone();
    let joined = tokio::task::spawn_blocking(move || checkpoint_owner.checkpoint())
        .await
        .unwrap();
    if let Err(error) = joined {
        panic!(
            "initial checkpoint {error:?}: {}",
            host.weak_inner()
                .upgrade()
                .unwrap()
                .projection_source_debug()
        );
    }
    let inner = host.weak_inner().upgrade().unwrap();
    // Native execution is parked. Parking the asynchronous reader joins its
    // preparation boundary; successful controls still publish synchronously.
    inner.park_projection_worker();
    let initial = host.checkpoint().unwrap();
    assert_eq!(
        initial.snapshot.goal,
        Some(goal_display(&rustx::goal::GoalView { current: None }))
    );
    let subscription = attachment.subscribe_events(initial.cursor).unwrap();
    let mut expected_reference = None;
    let mut first_reference = None;
    let mut last_cursor = initial.cursor;
    let mut published = Vec::new();
    for mutation in [
        None,
        Some(GoalMutation::Pause),
        Some(GoalMutation::Edit {
            objective: "Deliver verified".into(),
        }),
        Some(GoalMutation::Budget { rounds: 4 }),
        Some(GoalMutation::Resume),
    ] {
        let action = mutation.map_or_else(
            || GoalControl::Create {
                objective: "Deliver".into(),
                budget: 3,
            },
            |mutation| GoalControl::Mutate {
                expected: expected_reference.clone().unwrap(),
                mutation,
            },
        );
        let rustx::runtime_client::RuntimeClientResult::GoalMutation { reference } =
            inner.goal_control(action).unwrap()
        else {
            panic!("finite committed Goal receipt")
        };
        let native = composed.runtime.goal_view().unwrap().unwrap();
        let expected = goal_display(&native);
        assert_eq!(
            reference,
            expected.current.as_ref().map(|goal| goal.reference.clone())
        );
        let checkpoint = host.checkpoint().unwrap();
        assert_eq!(
            checkpoint.cursor.get(),
            last_cursor.get() + 1,
            "one atomic native Goal commit"
        );
        assert_eq!(checkpoint.snapshot.goal, Some(expected.clone()));
        assert_eq!(
            goal_event(&subscription).await,
            (expected.clone(), checkpoint.cursor)
        );
        let (read_attachment, _) = host
            .attach_read_only(rustx::runtime_client::RUNTIME_CLIENT_PROTOCOL_VERSION)
            .unwrap();
        let independently_read = read_attachment.checkpoint().unwrap();
        assert_eq!(independently_read.cursor, checkpoint.cursor);
        assert_eq!(independently_read.snapshot.goal, Some(expected.clone()));
        first_reference.get_or_insert_with(|| reference.clone().unwrap());
        expected_reference = reference;
        last_cursor = checkpoint.cursor;
        published.push((expected, last_cursor));
    }
    let unchanged = inner
        .goal_control(GoalControl::Mutate {
            expected: expected_reference.clone().unwrap(),
            mutation: GoalMutation::Resume,
        })
        .unwrap();
    assert!(
        matches!(unchanged, rustx::runtime_client::RuntimeClientResult::GoalMutation { reference } if reference == expected_reference)
    );
    assert_eq!(host.checkpoint().unwrap().cursor, last_cursor);
    assert!(
        inner
            .goal_control(GoalControl::Mutate {
                expected: first_reference.unwrap(),
                mutation: GoalMutation::Complete,
            })
            .is_err()
    );
    let final_checkpoint = host.checkpoint().unwrap();
    assert_eq!(
        final_checkpoint.cursor, last_cursor,
        "stale CAS publishes no transition"
    );
    let projected = final_checkpoint.snapshot.goal.clone().unwrap();
    assert_eq!(
        projected.current.as_ref().unwrap().phase,
        rustx::goal::GoalPhase::Active
    );
    assert_eq!(
        projected.current.as_ref().unwrap().activation,
        rustx::goal::GoalActivation::Armed
    );
    let replay = attachment.subscribe_events(initial.cursor).unwrap();
    for expected in published {
        assert_eq!(goal_event(&replay).await, expected);
    }
    inner.unpark_projection_worker();
    composed.runtime.shutdown().await.unwrap();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn goal84_runtime_client_subscriber_sees_model_create_block_and_complete() {
    for complete in [false, true] {
        let extensions = direct_goal();
        let (_dir, tools) =
            todo_tool_runtime("conv_c5cf0c58-3ee4-79e6-a894-4f2daea7b44f", &extensions);
        let update = ScriptedCall {
            id: "update",
            tool_id: "native.update_goal",
            name: "update_goal",
            arguments: if complete {
                serde_json::json!({"action":"complete","goal_id":"goal-1","revision":1})
            } else {
                serde_json::json!({"action":"blocked","goal_id":"goal-1","revision":1,"blocked_reason":"Need access"})
            },
        };
        let model = fake_model(vec![
            tool_turn(&[goal_create_call()]),
            tool_turn(&[update]),
            vec![FakeStep::ParkUntilCancelled],
        ]);
        let capability =
            extension_capability(&tools, tools.extension_tool_plane(), Publication::Published)
                .published()
                .await;
        let composed = conversation_runtime_over_model(&tools, capability, model).unwrap();
        let host = rustx::runtime_client::RuntimeClientHost::new(
            rustx::runtime_client::RuntimeClientHostConfig {
                runtime: composed.runtime.clone(),
                replay_limit: None,
            },
        )
        .unwrap();
        let (attachment, _) = host
            .attach(rustx::runtime_client::RUNTIME_CLIENT_PROTOCOL_VERSION)
            .unwrap();
        let subscription = attachment
            .subscribe_events(
                host.checkpoint()
                    .map(|checkpoint| (checkpoint.snapshot, checkpoint.cursor))
                    .unwrap()
                    .1,
            )
            .unwrap();
        composed.runtime.activate();
        let accepted = composed
            .runtime
            .submit_inbound(inbound("unused", "Keep working until deployment succeeds").content)
            .await
            .unwrap();
        let (created, cursor1) = goal_event(&subscription).await;
        let created = created.current.unwrap();
        assert_eq!(created.phase, rustx::goal::GoalPhase::Active);
        assert!(
            matches!(created.origin,rustx::observation::goal::RuntimeClientGoalOrigin::HumanAttempt{message_id:Some(message_id),..} if message_id==accepted.message_id)
        );
        let (updated, cursor2) = goal_event(&subscription).await;
        assert!(cursor2 > cursor1);
        assert_eq!(
            updated.current.as_ref().unwrap().phase,
            if complete {
                rustx::goal::GoalPhase::Complete
            } else {
                rustx::goal::GoalPhase::Blocked
            }
        );
        assert_eq!(
            host.checkpoint()
                .map(|checkpoint| (checkpoint.snapshot, checkpoint.cursor))
                .unwrap()
                .0
                .goal,
            Some(updated)
        );
        composed.runtime.shutdown().await.unwrap();
    }
}

/// The conversation identity every Goal interrupt test below uses, so the
/// deterministic attempt ordinals can be named without an observation bridge.
fn goal_runtime(
    label: &'static str,
    budget: u32,
    phase: Option<rustx::goal::GoalMutation>,
) -> (
    tempfile::TempDir,
    rustx::tools::runtime::ConversationToolRuntime,
    Option<rustx::goal::GoalSnapshot>,
) {
    let extensions = direct_goal();
    let (dir, tools) = todo_tool_runtime(label, &extensions);
    let created = tools
        .goal()
        .unwrap()
        .write(rustx::goal::GoalWrite::Create {
            objective: "Deliver the objective".into(),
            budget,
            origin: rustx::goal::GoalOrigin::RuntimeControl,
        })
        .unwrap()
        .unwrap();
    let seeded = match phase {
        None => created,
        Some(mutation) => tools
            .goal()
            .unwrap()
            .write(rustx::goal::GoalWrite::Mutate {
                expected: created.reference,
                mutation,
            })
            .unwrap()
            .unwrap(),
    };
    (dir, tools, Some(seeded))
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn goal_round_can_only_report_status_for_its_exact_admission() {
    use rustx::tools::types::ToolExecutionStatus;
    for action in ["blocked", "complete"] {
        let (_dir, tools, _) = goal_runtime("conv_4bdaf2f4-2404-7ab9-b384-ecd555f913fb", 2, None);
        let mut edit = goal_update_call("edit", 2, "edit");
        edit.arguments["objective"] = serde_json::json!("Replace the objective");
        let mut status = goal_update_call("status", 2, action);
        if action == "blocked" {
            status.arguments["blocked_reason"] = serde_json::json!("Need registry access");
        }
        let model = fake_model(vec![
            tool_turn(&[edit]),
            tool_turn(&[goal_update_call("pause", 2, "pause")]),
            tool_turn(&[goal_update_call("resume", 2, "resume")]),
            tool_turn(&[goal_update_call("different-round", 1, "complete")]),
            tool_turn(&[status]),
            vec![FakeStep::ParkUntilCancelled],
        ]);
        let mut parked = model.parked();
        let capability =
            extension_capability(&tools, tools.extension_tool_plane(), Publication::Published)
                .published()
                .await;
        let composed = conversation_runtime_over_model(&tools, capability, model).unwrap();
        composed.runtime.activate();
        tokio::time::timeout(Duration::from_secs(10), parked.wait_for(|value| *value))
            .await
            .unwrap()
            .unwrap();
        let messages = tools.durable_store().load_canonical().unwrap();
        let result = |id: &str| {
            messages
                .iter()
                .find_map(|message| match message {
                    MessageBlock::Tool(tool) if tool.tool_call_id.as_str() == id => {
                        Some(&tool.result.status)
                    }
                    _ => None,
                })
                .unwrap()
        };
        for id in ["edit", "pause", "resume", "different-round"] {
            assert!(
                matches!(result(id), ToolExecutionStatus::Failed { error } if error.contains("current Human request")),
                "{id}"
            );
        }
        assert_eq!(result("status"), &ToolExecutionStatus::Success);
        let goal = tools.durable_store().load_goal().unwrap().unwrap();
        assert_eq!(goal.reference.revision, 3);
        assert_eq!(goal.autonomous_rounds_consumed, 1);
        assert_eq!(goal.activation, rustx::goal::GoalActivation::Disarmed);
        if action == "blocked" {
            assert_eq!(goal.phase, rustx::goal::GoalPhase::Blocked);
            assert_eq!(goal.blocked_reason.as_deref(), Some("Need registry access"));
        } else {
            assert_eq!(goal.phase, rustx::goal::GoalPhase::Complete);
        }
        composed.runtime.shutdown().await.unwrap();
    }
}

/// Issue #351 requirements 10, 13 and 14: explicit interruption of an
/// autonomous Goal attempt.
///
/// The interrupt has one ordering. Under the coordinator lock the runtime
/// proves — from its own admission provenance — that the current attempt is a
/// Goal continuation, durably commits `Active -> Paused`, and only then
/// requests cancellation of that exact attempt. Acceptance is reported after
/// both boundaries are won, so the Goal is never "Active but inert".
///
/// The round that already crossed the durable frontier stays consumed: a
/// later interrupt refunds nothing. While Paused, no further Goal round is
/// admitted even though budget remains.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn goal351_interrupting_a_goal_continuation_pauses_it_and_cancels_that_attempt() {
    let label = "conv_1d2b0fca-0a63-7bd4-9c3f-4d9a6b7c1e20";
    let (_dir, tools, seeded) = goal_runtime(label, 3, None);
    let seeded = seeded.unwrap();
    let capability =
        extension_capability(&tools, tools.extension_tool_plane(), Publication::Published)
            .published()
            .await;
    let model = fake_model(vec![vec![FakeStep::ParkUntilCancelled]]);
    let mut parked = model.parked();
    let composed = conversation_runtime_over_model(&tools, capability, model.clone()).unwrap();
    composed.runtime.activate();
    tokio::time::timeout(Duration::from_secs(10), parked.wait_for(|value| *value))
        .await
        .unwrap()
        .unwrap();
    // The Goal round crossed the durable frontier before this attempt was
    // published, so the round is already consumed.
    let running = composed
        .runtime
        .goal_view()
        .unwrap()
        .unwrap()
        .current
        .unwrap();
    assert_eq!(running.phase, rustx::goal::GoalPhase::Active);
    assert_eq!(running.autonomous_rounds_consumed, 1);
    assert_eq!(running.reference.revision, seeded.reference.revision + 1);

    // Park the settlement-driven admission before interrupting, so the test
    // can prove the runtime actually *reached* its next eligible idle
    // boundary with the Goal paused, rather than inferring it from timing.
    let boundary = Arc::new(rustx::runtime::conversation_runtime::Gate::default());
    let release = boundary.arm_scoped();
    composed.runtime.install_admission_gate(boundary.clone());
    let attempt = rustx::runtime::identity::AttemptId::for_conversation(
        &rustx::runtime::identity::ConversationId::new(label),
        0,
    );
    let cancelled = composed.runtime.cancel_current_attempt(&attempt).unwrap();
    assert_eq!(cancelled, attempt, "exactly the attempt that was running");
    // Acceptance means both halves committed: the durable pause is already
    // visible on this thread, with no settlement await.
    let paused = composed
        .runtime
        .goal_view()
        .unwrap()
        .unwrap()
        .current
        .unwrap();
    assert_eq!(paused.phase, rustx::goal::GoalPhase::Paused);
    assert_eq!(
        paused.autonomous_rounds_consumed, 1,
        "a committed round is never refunded by a later interrupt"
    );
    assert_eq!(paused.reference.revision, running.reference.revision + 1);
    assert_eq!(paused.autonomous_round_budget, 3, "budget is untouched");

    // The cancelled attempt settles and the runtime reaches its next
    // eligible idle boundary. The Paused Goal admits nothing there.
    let entered = boundary.clone();
    tokio::time::timeout(
        Duration::from_secs(10),
        tokio::task::spawn_blocking(move || entered.wait_entered()),
    )
    .await
    .unwrap()
    .unwrap();
    assert!(!composed.runtime.has_current_attempt());
    drop(release);
    composed.runtime.admit_now_for_test();
    assert_eq!(
        model.requests().len(),
        1,
        "no subsequent Goal round while Paused"
    );
    assert_eq!(
        composed
            .runtime
            .goal_view()
            .unwrap()
            .unwrap()
            .current
            .unwrap(),
        paused
    );
    composed.runtime.shutdown().await.unwrap();
}

/// Issue #351 requirement 11: cancelling an ordinary Human attempt never
/// pauses an Active Goal merely because one exists.
///
/// The runtime decides from its own admission provenance, not from "some Goal
/// is Active". The Human attempt is admitted while the Goal-round frontier is
/// unreachable (pending inbound wins), so the current attempt is provably not
/// a Goal continuation.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn goal351_cancelling_an_unrelated_human_attempt_never_pauses_an_active_goal() {
    let label = "conv_2f7c1a55-5f80-7ad1-b0c2-8a1d3e5f9b41";
    let (_dir, tools, seeded) = goal_runtime(label, 3, None);
    let seeded = seeded.unwrap();
    let capability =
        extension_capability(&tools, tools.extension_tool_plane(), Publication::Published)
            .published()
            .await;
    let model = fake_model(vec![vec![FakeStep::ParkUntilCancelled]]);
    let mut parked = model.parked();
    let composed = conversation_runtime_over_model(&tools, capability, model.clone()).unwrap();
    // Park admission before its lock, accept the Human message while parked,
    // then release: the released cycle finds pending inbound and never
    // reaches the Goal-round frontier.
    let gate = Arc::new(rustx::runtime::conversation_runtime::Gate::default());
    let release = gate.arm_scoped();
    composed.runtime.install_admission_gate(gate.clone());
    let activating = composed.runtime.clone();
    let activation = std::thread::spawn(move || activating.activate());
    gate.wait_entered();
    composed
        .runtime
        .submit_inbound(inbound("unused", "An ordinary Human turn").content)
        .await
        .unwrap();
    drop(release);
    activation.join().unwrap();
    tokio::time::timeout(Duration::from_secs(10), parked.wait_for(|value| *value))
        .await
        .unwrap()
        .unwrap();
    assert_eq!(
        composed
            .runtime
            .goal_view()
            .unwrap()
            .unwrap()
            .current
            .unwrap(),
        seeded,
        "the Human turn consumed no Goal round"
    );

    // Park the settlement-driven admission so the assertions below observe a
    // stable cut instead of racing the next eligible idle boundary.
    let after = Arc::new(rustx::runtime::conversation_runtime::Gate::default());
    let release = after.arm_scoped();
    composed.runtime.install_admission_gate(after.clone());
    let attempt = rustx::runtime::identity::AttemptId::for_conversation(
        &rustx::runtime::identity::ConversationId::new(label),
        0,
    );
    composed.runtime.cancel_current_attempt(&attempt).unwrap();
    let entered = after.clone();
    tokio::time::timeout(
        Duration::from_secs(10),
        tokio::task::spawn_blocking(move || entered.wait_entered()),
    )
    .await
    .unwrap()
    .unwrap();
    assert_eq!(
        composed
            .runtime
            .goal_view()
            .unwrap()
            .unwrap()
            .current
            .unwrap(),
        seeded,
        "cancelling an unrelated Human attempt changed no Goal state at all"
    );
    drop(release);
    composed.runtime.shutdown().await.unwrap();
}

/// Issue #351 requirement 2: a model `create_goal` inside a Human attempt
/// starts no nested execution.
///
/// The tool-commit gate parks inside the durable Goal write, proving that the
/// Human attempt is still the only attempt and that it consumed zero
/// autonomous rounds. Continuation is admitted only after that attempt
/// reaches the ordinary settlement/admission handoff.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn goal351_model_create_goal_starts_no_nested_attempt_and_continues_after_settlement() {
    let label = "conv_3a5e7d91-6b24-70ce-9d13-5c2f8b4a1e73";
    let extensions = direct_goal();
    let (_dir, tools) = todo_tool_runtime(label, &extensions);
    let capability =
        extension_capability(&tools, tools.extension_tool_plane(), Publication::Published)
            .published()
            .await;
    let model = fake_model(vec![
        tool_turn(&[goal_create_call()]),
        stop_turn(),
        vec![FakeStep::ParkUntilCancelled],
    ]);
    let mut parked = model.parked();
    let composed = conversation_runtime_over_model(&tools, capability, model.clone()).unwrap();
    let domain = tools.goal().unwrap().clone();
    domain.tool_commit_gate(false).arm();
    composed.runtime.activate();
    composed
        .runtime
        .submit_inbound(inbound("unused", "Keep working until deployment succeeds").content)
        .await
        .unwrap();
    let waiter = domain.clone();
    tokio::time::timeout(
        Duration::from_secs(10),
        tokio::task::spawn_blocking(move || waiter.tool_commit_gate(false).wait_entered()),
    )
    .await
    .unwrap()
    .unwrap();
    assert!(
        composed.runtime.has_current_attempt(),
        "the Human attempt still holds the one execution slot"
    );
    assert_eq!(
        model.requests().len(),
        1,
        "no nested Agent Loop was started for the Goal"
    );
    assert_eq!(domain.view().unwrap().current, None);
    domain.tool_commit_gate(false).release();

    // The Human attempt settles; the ordinary handoff then admits the first
    // Goal continuation through durable inbound.
    tokio::time::timeout(Duration::from_secs(10), parked.wait_for(|value| *value))
        .await
        .unwrap()
        .unwrap();
    let requests = model.requests();
    assert_eq!(requests.len(), 3);
    assert!(requests[2].messages.iter().any(|message| matches!(message.as_canonical(), Some(MessageBlock::User(user)) if matches!(user.kind, InboundKind::GoalContinuation(_)))));
    let goal = domain.view().unwrap().current.unwrap();
    assert_eq!(goal.phase, rustx::goal::GoalPhase::Active);
    assert_eq!(
        goal.autonomous_rounds_consumed, 1,
        "the Human attempt charged nothing; the continuation charged one"
    );
    assert!(matches!(
        goal.origin,
        rustx::goal::GoalOrigin::HumanAttempt { .. }
    ));
    // #430: three model requests above belong to two native Attempts. The
    // automatic continuation is an ordered turn even before it publishes.
    let store = tools.durable_store();
    let cut = store.conversation_read_cut().unwrap();
    let outline = store.conversation_turns(0, 64).unwrap();
    assert_eq!(outline.total, 2);
    assert_eq!(outline.turns.len(), 2);
    let rustx::goal::GoalOrigin::HumanAttempt { attempt_id, .. } = &goal.origin else {
        panic!("native Human origin");
    };
    assert_eq!(&outline.turns[0].id.attempt_id, attempt_id);
    assert_ne!(outline.turns[0].id, outline.turns[1].id);
    assert_eq!(outline.turns[0].ordinal, 1);
    assert_eq!(outline.turns[1].ordinal, 2);
    assert!(outline.turns[0].cursor.is_some());
    assert!(outline.turns[1].cursor.is_none());
    assert_eq!(store.conversation_read_cut().unwrap(), cut);
    assert_eq!(model.requests().len(), 3, "outline starts no model work");

    composed.runtime.shutdown().await.unwrap();
    let settled = store.conversation_turns(0, 64).unwrap();
    assert_eq!(settled.total, 2);
    assert_eq!(settled.turns[1].id, outline.turns[1].id);
    let window = store
        .conversation_window(
            &rustx::durable::reading::ConversationWindowAt::Older {
                cut: None,
                before: rustx::durable::TranscriptCursor::new(
                    settled.turns[1].cursor.unwrap().get() + 1,
                ),
            },
            1,
        )
        .unwrap();
    assert!(matches!(
        window.page.entries[0].item,
        rustx::durable::TranscriptItem::AttemptTerminal { .. }
    ));
    let rustx::durable::TranscriptItem::AttemptTerminal { event } = &window.page.entries[0].item
    else {
        panic!("native continuation terminal");
    };
    assert!(matches!(
        event.event,
        rustx::events::RuntimeEvent::AttemptCancelled { .. }
    ));
    assert_eq!(
        event.attempt_id.as_ref(),
        Some(&settled.turns[1].id.attempt_id)
    );
    let canonical = store.load_canonical().unwrap();
    let provenance = store
        .read_lineage_cut(store.load_head().unwrap().revision)
        .map(|cut| cut.turns)
        .unwrap();
    assert_eq!(
        provenance
            .iter()
            .map(|turn| turn.id.clone())
            .collect::<Vec<_>>(),
        settled
            .turns
            .iter()
            .map(|turn| turn.id.clone())
            .collect::<Vec<_>>()
    );
    assert_eq!(
        provenance[0].outcome,
        rustx::durable::reading::InheritedTurnOutcome::Completed
    );
    assert_eq!(
        provenance[1].outcome,
        rustx::durable::reading::InheritedTurnOutcome::Cancelled
    );
    let child = rustx::durable::SqliteConversationStore::in_memory(
        rustx::runtime::ConversationId::generate(),
    )
    .unwrap();
    child
        .initialize_lineage(
            &rustx::durable::LineageSeed::replayed(
                canonical,
                store
                    .load_surface_history(store.load_head().unwrap().revision)
                    .unwrap(),
            )
            .unwrap()
            .with_turns(provenance)
            .unwrap(),
        )
        .unwrap();
    let inherited = child.conversation_turns(0, 64).unwrap();
    assert_eq!(
        inherited
            .turns
            .iter()
            .map(|turn| (&turn.id, turn.ordinal))
            .collect::<Vec<_>>(),
        settled
            .turns
            .iter()
            .map(|turn| (&turn.id, turn.ordinal))
            .collect::<Vec<_>>()
    );
    assert_eq!(
        inherited
            .turns
            .iter()
            .map(|turn| turn.cursor.unwrap().get())
            .collect::<Vec<_>>(),
        [3, 8]
    );
    for turn in &inherited.turns {
        let located = child
            .conversation_window(
                &rustx::durable::reading::ConversationWindowAt::Older {
                    cut: None,
                    before: rustx::durable::TranscriptCursor::new(turn.cursor.unwrap().get() + 1),
                },
                1,
            )
            .unwrap();
        assert_eq!(located.page.entries[0].cursor, turn.cursor.unwrap());
    }
}

/// Issue #351 requirements 6, 7, 8 and 9.
///
/// Paused, Blocked and Complete each admit zero autonomous rounds at an
/// eligible idle boundary. A single explicit Resume then restores
/// continuation eligibility with no second operation — no arm, play or start
/// — while Complete stays terminal and refuses Resume outright.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn goal351_stopped_phases_admit_nothing_and_resume_alone_restores_eligibility() {
    for (label, mutation) in [
        (
            "conv_4c8b2e17-7f31-79a2-8e45-6d0a9c3b2f18",
            rustx::goal::GoalMutation::Pause,
        ),
        (
            "conv_5d9c3f28-8042-7ab3-9f56-7e1b0d4c3a29",
            rustx::goal::GoalMutation::Block {
                reason: "needs a human decision".into(),
            },
        ),
        (
            "conv_6eadf039-9153-7bc4-a067-8f2c1e5d4b3a",
            rustx::goal::GoalMutation::Complete,
        ),
    ] {
        let terminal = matches!(mutation, rustx::goal::GoalMutation::Complete);
        let (_dir, tools, seeded) = goal_runtime(label, 2, Some(mutation));
        let seeded = seeded.unwrap();
        let capability =
            extension_capability(&tools, tools.extension_tool_plane(), Publication::Published)
                .published()
                .await;
        let model = fake_model(vec![vec![FakeStep::ParkUntilCancelled]]);
        let mut parked = model.parked();
        let composed = conversation_runtime_over_model(&tools, capability, model.clone()).unwrap();
        composed.runtime.activate();
        composed.runtime.admit_now_for_test();
        assert!(
            model.requests().is_empty(),
            "{:?} admits zero autonomous rounds",
            seeded.phase
        );
        assert_eq!(
            tools.durable_store().load_goal().unwrap(),
            Some(seeded.clone())
        );

        let resume = rustx::goal::GoalControl::Mutate {
            expected: seeded.reference.clone(),
            mutation: rustx::goal::GoalMutation::Resume,
        };
        if terminal {
            assert!(
                composed.runtime.control_goal(resume).is_err(),
                "Complete is terminal"
            );
            composed.runtime.admit_now_for_test();
            assert_eq!(
                model.requests(),
                [] as [crate::model::types::ModelRequest; 0]
            );
        } else {
            let resumed = composed
                .runtime
                .control_goal(resume)
                .unwrap()
                .current
                .unwrap();
            assert_eq!(resumed.phase, rustx::goal::GoalPhase::Active);
            assert_eq!(resumed.blocked_reason, None, "resume clears the blocker");
            // One operation. Nothing else is called before the continuation
            // reaches the model through ordinary admission.
            tokio::time::timeout(Duration::from_secs(10), parked.wait_for(|value| *value))
                .await
                .unwrap()
                .unwrap();
            assert_eq!(model.requests().len(), 1);
            assert!(model.requests()[0].messages.iter().any(|message| matches!(message.as_canonical(), Some(MessageBlock::User(user)) if matches!(user.kind, InboundKind::GoalContinuation(_)))));
        }
        composed.runtime.shutdown().await.unwrap();
    }
}

/// Issue #351 requirements 21, 24 and 28.
///
/// A Goal-round durability failure is a runtime-health fact, not a Goal
/// intent change: the runtime's existing absorbing durability authority
/// fences all further admission while the durable phase stays truthfully
/// `Active`. Because the fence is absorbing, the failure cannot become a hot
/// retry loop — repeated idle boundaries admit nothing and write nothing.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn goal351_a_round_durability_failure_fences_admission_without_changing_active() {
    let label = "conv_7fbe1140-a264-7cd5-b178-9a3d2f6e5c4b";
    let extensions = direct_goal();
    let dir = tempfile::tempdir().unwrap();
    std::fs::create_dir_all(dir.path().join("workspace")).unwrap();
    let store = Arc::new(
        rustx::durable::SqliteConversationStore::in_memory(
            rustx::runtime::identity::ConversationId::new(label),
        )
        .unwrap(),
    );
    let tools = rustx::tools::runtime::ConversationToolRuntime::from_config(
        rustx::runtime::identity::ConversationId::new(label),
        rustx::tools::runtime::ConversationRuntimeConfig {
            durable_binding: Some(rustx::durable::ConversationStoreBinding::new(store.clone())),
            ..rustx::tools::runtime::ConversationRuntimeConfig::new(
                dir.path().join("workspace"),
                dir.path().join("artifacts"),
            )
        }
        .with_extensions(extensions.clone()),
    )
    .unwrap();
    let seeded = tools
        .goal()
        .unwrap()
        .write(rustx::goal::GoalWrite::Create {
            objective: "Deliver the objective".into(),
            budget: 3,
            origin: rustx::goal::GoalOrigin::RuntimeControl,
        })
        .unwrap()
        .unwrap();
    let capability =
        extension_capability(&tools, tools.extension_tool_plane(), Publication::Published)
            .published()
            .await;
    let model = fake_model(vec![vec![FakeStep::ParkUntilCancelled]]);
    let composed = conversation_runtime_over_model(&tools, capability, model.clone()).unwrap();
    // Exactly one atomic Goal-round acceptance fails. Nothing else is armed,
    // so a retry would succeed — proving the runtime does not retry.
    store.arm_fail_accept_times(1);
    composed.runtime.activate();
    composed.runtime.admit_now_for_test();
    assert_eq!(
        model.requests(),
        [] as [crate::model::types::ModelRequest; 0]
    );
    assert_eq!(
        store.load_goal().unwrap(),
        Some(seeded.clone()),
        "durable Goal intent is untouched by a runtime-health failure"
    );
    assert_eq!(
        store.load_pending().unwrap(),
        [] as [crate::durable::inbox::PendingInboundItem; 0]
    );
    assert_eq!(
        composed.runtime.idle_epoch(),
        Err(rustx::runtime::conversation_runtime::IdleBusyReason::Durability),
        "the absorbing durability fence closed admission"
    );
    // Repeated eligible boundaries change nothing: no round, no durable
    // write, no hot loop.
    for _ in 0..8 {
        composed.runtime.admit_now_for_test();
    }
    assert_eq!(
        model.requests(),
        [] as [crate::model::types::ModelRequest; 0]
    );
    assert_eq!(store.load_goal().unwrap(), Some(seeded));
    composed.runtime.shutdown().await.ok();
}

/// Issue #351 requirement 28: hiding internal Goal command tools from the
/// primary product surface never erases their diagnostic provenance. The
/// runtime's own Trace/debug projection still names the exact native Tool
/// identity behind a semantic Goal transition.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn goal351_trace_still_identifies_the_exact_native_goal_tools() {
    let extensions = direct_goal();
    let (_dir, tools) = todo_tool_runtime("conv_8a0cf251-b375-7de6-9289-ab4e3a7f6d5c", &extensions);
    let model = fake_model(vec![
        tool_turn(&[goal_create_call()]),
        tool_turn(&[goal_complete_call()]),
        vec![FakeStep::ParkUntilCancelled],
    ]);
    let mut parked = model.parked();
    let capability =
        extension_capability(&tools, tools.extension_tool_plane(), Publication::Published)
            .published()
            .await;
    let composed = conversation_runtime_over_model(&tools, capability, model.clone()).unwrap();
    let host = rustx::runtime_client::RuntimeClientHost::new(
        rustx::runtime_client::RuntimeClientHostConfig {
            runtime: composed.runtime.clone(),
            replay_limit: None,
        },
    )
    .unwrap();
    composed.runtime.activate();
    composed
        .runtime
        .submit_inbound(inbound("unused", "Keep working until deployment succeeds").content)
        .await
        .unwrap();
    tokio::time::timeout(Duration::from_secs(10), parked.wait_for(|value| *value))
        .await
        .unwrap()
        .unwrap();
    let snapshot = host
        .checkpoint()
        .map(|checkpoint| (checkpoint.snapshot, checkpoint.cursor))
        .unwrap()
        .0;
    let rustx::runtime_client::RuntimeClientResult::TracePage { page, .. } = host
        .weak_inner()
        .upgrade()
        .unwrap()
        .trace_page(None, 32, Vec::new())
        .unwrap()
    else {
        panic!("native Trace source page");
    };
    let traced: Vec<_> = page
        .records
        .iter()
        .filter_map(|record| record.tool.as_ref())
        .map(|tool| {
            tool.tool_id
                .as_ref()
                .expect("bounded native Tool identity")
                .as_str()
                .to_owned()
        })
        .collect();
    for tool_id in ["native.create_goal", "native.update_goal"] {
        assert!(
            traced.iter().any(|id| id == tool_id),
            "Trace must still identify {tool_id}: {traced:?}"
        );
    }
    // The product-facing Goal surface, meanwhile, carries the semantic
    // transition those tools produced — not the tool names.
    assert_eq!(
        snapshot.goal.unwrap().current.unwrap().phase,
        rustx::goal::GoalPhase::Complete
    );
    composed.runtime.shutdown().await.unwrap();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn goal351_model_mutation_and_drain_have_one_owned_commit_order() {
    for inside in [false, true] {
        for update in [false, true] {
            let extensions = direct_goal();
            let (_dir, tools) =
                todo_tool_runtime("conv_098ec358-50f6-79ee-8405-fa8496732020", &extensions);
            if update {
                tools
                    .goal()
                    .unwrap()
                    .write(rustx::goal::GoalWrite::Create {
                        objective: "Deliver".into(),
                        budget: 2,
                        origin: rustx::goal::GoalOrigin::RuntimeControl,
                    })
                    .unwrap()
                    .unwrap();
            }
            let call = if update {
                goal_complete_call()
            } else {
                goal_create_call()
            };
            let model = fake_model(vec![tool_turn(&[call]), vec![FakeStep::ParkUntilCancelled]]);
            let capability =
                extension_capability(&tools, tools.extension_tool_plane(), Publication::Published)
                    .published()
                    .await;
            let composed = conversation_runtime_over_model(&tools, capability, model).unwrap();
            let arrival = Arc::new(tokio::sync::Notify::new());
            let linearized = Arc::new(tokio::sync::Notify::new());
            composed
                .runtime
                .install_drain_signals(arrival.clone(), linearized.clone());
            let domain = tools.goal().unwrap().clone();
            domain.tool_commit_gate(inside).arm();
            // Issue #351 requirement 18: accepted Human inbound wins over
            // automatic Goal continuation. The admission gate parks the
            // coordinator before it takes its lock, the Human message is
            // durably accepted while it is parked, and the released
            // admission therefore finds a non-empty pending batch — the Goal
            // round frontier is never even reached, so this Human attempt is
            // the only attempt that runs.
            let gate = Arc::new(rustx::runtime::conversation_runtime::Gate::default());
            let release = gate.arm_scoped();
            composed.runtime.install_admission_gate(gate.clone());
            let activating = composed.runtime.clone();
            let activation = std::thread::spawn(move || activating.activate());
            gate.wait_entered();
            composed
                .runtime
                .submit_inbound(inbound("unused", "Keep working until delivery").content)
                .await
                .unwrap();
            drop(release);
            activation.join().unwrap();
            let waiter = domain.clone();
            tokio::time::timeout(
                Duration::from_secs(10),
                tokio::task::spawn_blocking(move || waiter.tool_commit_gate(inside).wait_entered()),
            )
            .await
            .unwrap()
            .unwrap();
            let runtime = composed.runtime.clone();
            let shutdown = tokio::spawn(async move { runtime.shutdown().await });
            tokio::time::timeout(Duration::from_secs(10), arrival.notified())
                .await
                .unwrap();
            if !inside {
                tokio::time::timeout(Duration::from_secs(10), linearized.notified())
                    .await
                    .unwrap();
            }
            domain.tool_commit_gate(inside).release();
            tokio::time::timeout(Duration::from_secs(10), shutdown)
                .await
                .unwrap()
                .unwrap()
                .unwrap();
            let view = domain.view().unwrap();
            if update {
                let goal = view.current.unwrap();
                assert_eq!(goal.reference.revision, if inside { 2 } else { 1 });
                assert_eq!(
                    goal.phase,
                    if inside {
                        rustx::goal::GoalPhase::Complete
                    } else {
                        rustx::goal::GoalPhase::Active
                    }
                );
            } else {
                assert_eq!(view.current.is_some(), inside);
            }
        }
    }
}

/// The current attempt remains parked while a newer durable authority wins.
/// Interrupt cancels that attempt, but cannot undo edits, explicit resume, or
/// replacement. The next frontier is gated so assertions cannot race a new round.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn goal350_old_attempt_cannot_pause_newer_goal_authority() {
    use rustx::goal::{GoalControl, GoalMutation};
    for change in ["edit", "resume", "replace"] {
        let label = "conv_45000000-0000-7000-8000-000000000001";
        let (_dir, tools, _) = goal_runtime(label, 3, None);
        let capability =
            extension_capability(&tools, tools.extension_tool_plane(), Publication::Published)
                .published()
                .await;
        let model = fake_model(vec![vec![FakeStep::ParkUntilCancelled]]);
        let mut parked = model.parked();
        let composed = conversation_runtime_over_model(&tools, capability, model.clone()).unwrap();
        composed.runtime.activate();
        tokio::time::timeout(Duration::from_secs(10), parked.wait_for(|v| *v))
            .await
            .unwrap()
            .unwrap();
        let admitted = tools.goal().unwrap().view().unwrap().current.unwrap();
        let mutate = |expected, mutation| {
            composed
                .runtime
                .control_goal(GoalControl::Mutate { expected, mutation })
                .unwrap()
                .current
                .unwrap()
        };
        let newer = match change {
            "edit" => mutate(
                admitted.reference.clone(),
                GoalMutation::Edit {
                    objective: "New objective authority".into(),
                },
            ),
            "resume" => {
                let paused = mutate(admitted.reference.clone(), GoalMutation::Pause);
                mutate(paused.reference, GoalMutation::Resume)
            }
            _ => {
                mutate(admitted.reference.clone(), GoalMutation::Complete);
                composed
                    .runtime
                    .control_goal(GoalControl::Create {
                        objective: "Replacement Goal".into(),
                        budget: 3,
                    })
                    .unwrap()
                    .current
                    .unwrap()
            }
        };
        let boundary = Arc::new(rustx::runtime::conversation_runtime::Gate::default());
        let release = boundary.arm_scoped();
        composed.runtime.install_admission_gate(boundary.clone());
        let settled = Arc::new(rustx::runtime::conversation_runtime::Gate::default());
        let settled_release = settled.arm_scoped();
        composed
            .runtime
            .install_residency_probe(None, Some(settled.clone()));
        let attempt =
            AttemptId::for_conversation(&rustx::runtime::identity::ConversationId::new(label), 0);
        assert_eq!(
            composed.runtime.cancel_current_attempt(&attempt).unwrap(),
            attempt
        );
        assert_eq!(
            tools.durable_store().load_goal().unwrap(),
            Some(newer.clone())
        );
        let entered = settled.clone();
        tokio::time::timeout(
            Duration::from_secs(10),
            tokio::task::spawn_blocking(move || entered.wait_entered()),
        )
        .await
        .unwrap()
        .unwrap();
        assert!(!composed.runtime.has_current_attempt());
        assert_eq!(model.requests().len(), 1);
        assert_eq!(tools.durable_store().load_goal().unwrap(), Some(newer));
        let mut shutdown = Box::pin(composed.runtime.shutdown());
        assert!(futures_util::poll!(&mut shutdown).is_pending());
        drop(settled_release);
        drop(release);
        shutdown.await.unwrap();
    }
}

/// Settlement releases the named attempt under the same coordinator lock
/// cancellation takes. Once that boundary wins, a stale interrupt is refused
/// without pausing the Goal. The provider watch and admission gate fix the order.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn goal350_settlement_before_interrupt_leaves_active_unchanged() {
    let label = "conv_45000000-0000-7000-8000-000000000002";
    let (_dir, tools, _) = goal_runtime(label, 2, None);
    let capability =
        extension_capability(&tools, tools.extension_tool_plane(), Publication::Published)
            .published()
            .await;
    let (finish, wait) = support::fake::model_release();
    let mut script = vec![FakeStep::ParkUntilReleased(wait)];
    script.extend(stop_turn());
    let model = fake_model(vec![script]);
    let mut parked = model.parked();
    let composed = conversation_runtime_over_model(&tools, capability, model.clone()).unwrap();
    composed.runtime.activate();
    tokio::time::timeout(Duration::from_secs(10), parked.wait_for(|v| *v))
        .await
        .unwrap()
        .unwrap();
    let admitted = tools.durable_store().load_goal().unwrap();
    let boundary = Arc::new(rustx::runtime::conversation_runtime::Gate::default());
    let release = boundary.arm_scoped();
    composed.runtime.install_admission_gate(boundary.clone());
    finish.send(true).unwrap();
    let entered = boundary.clone();
    tokio::time::timeout(
        Duration::from_secs(10),
        tokio::task::spawn_blocking(move || entered.wait_entered()),
    )
    .await
    .unwrap()
    .unwrap();
    assert!(!composed.runtime.has_current_attempt());
    let attempt =
        AttemptId::for_conversation(&rustx::runtime::identity::ConversationId::new(label), 0);
    assert!(matches!(
        composed.runtime.cancel_current_attempt(&attempt),
        Err(rustx::runtime::CancelAttemptError::NoCurrentAttempt)
    ));
    assert_eq!(tools.durable_store().load_goal().unwrap(), admitted);
    let mut shutdown = Box::pin(composed.runtime.shutdown());
    assert!(futures_util::poll!(&mut shutdown).is_pending());
    drop(release);
    shutdown.await.unwrap();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn goal350_background_terminal_publication_wakes_next_continuation() {
    let extensions = direct_goal();
    let (_dir, tools) = todo_tool_runtime("conv_45000000-0000-7000-8000-000000000003", &extensions);
    let capability =
        extension_capability(&tools, tools.extension_tool_plane(), Publication::Published)
            .published()
            .await;
    let model = fake_model(vec![stop_turn(), vec![FakeStep::ParkUntilCancelled]]);
    let mut parked = model.parked();
    let composed = conversation_runtime_over_model(&tools, capability, model.clone()).unwrap();
    composed.runtime.activate();
    let execution = seed_detached_execution(&tools).await;
    composed
        .runtime
        .control_goal(rustx::goal::GoalControl::Create {
            objective: "Use the owned result".into(),
            budget: 2,
        })
        .unwrap();
    composed.runtime.admit_now_for_test();
    assert_eq!(
        model.requests(),
        [] as [crate::model::types::ModelRequest; 0]
    );
    assert_eq!(
        tools
            .durable_store()
            .load_goal()
            .unwrap()
            .unwrap()
            .autonomous_rounds_consumed,
        0
    );
    // Native terminal publication is the only new wake source. No Human input
    // or manual admission call follows it.
    tools.background().cancel(&execution).unwrap();
    tokio::time::timeout(Duration::from_secs(10), parked.wait_for(|v| *v))
        .await
        .unwrap()
        .unwrap();
    assert_eq!(model.requests().len(), 2);
    assert_eq!(
        tools
            .durable_store()
            .load_goal()
            .unwrap()
            .unwrap()
            .autonomous_rounds_consumed,
        1
    );
    assert!(model.requests()[1].messages.iter().any(|m| matches!(m.as_canonical(), Some(MessageBlock::User(u)) if matches!(u.kind, InboundKind::GoalContinuation(_)))));
    composed.runtime.shutdown().await.unwrap();
}

/// Process-death tests prove both `SQLite` commit cuts. This test closes the
/// remaining liveness seam: a fresh runtime adopts the accepted message itself,
/// with budget still available, rather than charging a second Goal round.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn goal350_reopen_adopts_already_accepted_round_without_recharging() {
    let label = "conv_45000000-0000-7000-8000-000000000004";
    let (dir, initial, _) = goal_runtime(label, 200, None);
    let accepted = initial
        .goal()
        .unwrap()
        .reserve_and_accept(|reference| rustx::durable::InboundDraft {
            message_id: None,
            source: UserSource::Runtime,
            kind: InboundKind::GoalContinuation(reference),
            content: inbound("unused", "Continue accepted Goal round").content,
            timestamp: chrono::Utc::now(),
            correlation: None,
        })
        .unwrap()
        .unwrap();
    let committed = initial.durable_store().load_goal().unwrap().unwrap();
    assert_eq!(committed.autonomous_round_budget, 200);
    assert_eq!(committed.autonomous_rounds_consumed, 1);
    drop(initial);
    let tools = extension_tool_runtime_at(dir.path(), label, &direct_goal());
    let capability =
        extension_capability(&tools, tools.extension_tool_plane(), Publication::Published)
            .published()
            .await;
    let model = fake_model(vec![vec![FakeStep::ParkUntilCancelled]]);
    let mut parked = model.parked();
    let composed = conversation_runtime_over_model(&tools, capability, model.clone()).unwrap();
    assert_eq!(
        model.requests(),
        [] as [crate::model::types::ModelRequest; 0]
    );
    composed.runtime.activate();
    tokio::time::timeout(Duration::from_secs(10), parked.wait_for(|v| *v))
        .await
        .unwrap()
        .unwrap();
    assert_eq!(tools.durable_store().load_goal().unwrap(), Some(committed));
    assert_eq!(
        tools.durable_store().load_pending().unwrap(),
        [] as [crate::durable::inbox::PendingInboundItem; 0]
    );
    assert_eq!(model.requests().len(), 1);
    let messages: Vec<_> = model.requests()[0]
        .messages
        .iter()
        .filter_map(|m| match m.as_canonical() {
            Some(MessageBlock::User(u)) if matches!(u.kind, InboundKind::GoalContinuation(_)) => {
                Some(u.id.clone())
            }
            _ => None,
        })
        .collect();
    assert_eq!(messages, vec![accepted.message_id]);
    // Recovered Pending Inbound also retains exact interrupt provenance.
    let attempt =
        AttemptId::for_conversation(&rustx::runtime::identity::ConversationId::new(label), 0);
    composed.runtime.cancel_current_attempt(&attempt).unwrap();
    assert_eq!(
        tools.durable_store().load_goal().unwrap().unwrap().phase,
        rustx::goal::GoalPhase::Paused
    );
    composed.runtime.shutdown().await.unwrap();
}
