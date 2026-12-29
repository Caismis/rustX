#![allow(clippy::too_many_lines)] // Real SQLite interruption/proof fixtures keep each transaction scenario together.
use super::*;
use crate::durable::{InboxStore, JournalStore};
use crate::runtime::workflow::scheduled::lifecycle::*;
use crate::scheduler::*;
use chrono::{DateTime, Duration, Utc};

struct Clock(DateTime<Utc>);
impl crate::runtime::types::RuntimeClock for Clock {
    fn now(&self) -> DateTime<Utc> {
        self.0
    }
}
fn clock() -> Clock {
    Clock(
        DateTime::parse_from_rfc3339("2026-10-24T06:00:00Z")
            .unwrap()
            .with_timezone(&Utc),
    )
}
pub(super) fn dispatch(current: &ScheduledWorkflowPreparation, key: &str) -> ScheduleClaim {
    let arguments = args();
    let prepared = current.prepare(&id(), &arguments).unwrap();
    ScheduleClaim {
        trigger: ScheduleTriggerId {
            schedule_id: ScheduleId(key.into()),
            admission_revision: 1,
            occurrence_utc: clock().0,
        },
        target_session_id: current.binding.session_id.clone(),
        target: ScheduleTarget::Session {
            session_id: current.binding.session_id.clone(),
        },
        context: ScheduleContext {
            binding: current.binding.clone(),
            settings: json!({}),
            workspace_id: None,
        },
        payload: SchedulePayload::Workflow {
            pinned: Box::new(prepared.contract().clone()),
            arguments,
        },
    }
}
fn admit(
    store: &crate::durable::SqliteConversationStore,
    schedule: &ScheduleClaim,
) -> ScheduledWorkflowHead {
    let later = Clock(clock().0 + Duration::seconds(1));
    let ScheduleAdmission::WorkflowAdmitted { start, .. } = store
        .admit_scheduled_target(&schedule.context.binding, schedule, &later)
        .unwrap()
    else {
        panic!("native Workflow admission")
    };
    *start
}
#[cfg(unix)]
#[tokio::test]
async fn scheduled_values_survive_reopen_claim_execution_and_return_recovery() {
    use crate::runtime::cancellation::{CancellationSignal, ExecutionCancellation};
    use sha2::{Digest as _, Sha256};
    use std::io::Write as _;
    for (kind, target) in [
        (NodeKind::LargeModelGraph, SessionTarget::ThisSession),
        (NodeKind::PureReturn, SessionTarget::ThisSession),
        (NodeKind::PureReturn, SessionTarget::NewOnce),
        (NodeKind::PureReturn, SessionTarget::New),
        (NodeKind::Report, SessionTarget::ThisSession),
    ] {
        let root = tempfile::tempdir().unwrap();
        let workspace = root.path().join("workspace");
        std::fs::create_dir(&workspace).unwrap();
        let inputs = Inputs {
            kind,
            ..Inputs::default()
        };
        let current = fixture(&workspace, &inputs);
        let (arguments, expected) = if matches!(kind, NodeKind::Report) {
            let store = crate::tools::ArtifactStore::new(
                current.binding.conversation_id.clone(),
                root.path().join("artifacts"),
            )
            .unwrap();
            let bytes = vec![b'Z'; MAX_SCHEDULED_WORKFLOW_VALUE_BYTES + 1];
            let artifact = store.create_artifact().unwrap();
            let mut writer = store.open_writer(&artifact).unwrap();
            writer.write_all(&bytes).unwrap();
            writer.finish().unwrap();
            let report = json!({"type":"artifact", "artifact_id":artifact, "bytes":bytes.len(),
                "sha256":format!("{:x}",Sha256::digest(&bytes))});
            let mut malformed = report.clone();
            malformed["sha256"] = json!("truncated");
            assert_eq!(
                current
                    .prepare(&id(), &json!({"task":malformed}))
                    .unwrap_err(),
                Error::InvalidArguments
            );
            (
                json!({"task":report}),
                json!({"answer":report,"tail":"Wg=="}),
            )
        } else {
            let max = MAX_SCHEDULED_WORKFLOW_VALUE_BYTES;
            let overhead = serde_json::to_vec(&json!({"task":""})).unwrap().len();
            current
                .prepare(&id(), &json!({"task":"x".repeat(max-overhead)}))
                .unwrap();
            assert_eq!(
                current
                    .prepare(&id(), &json!({"task":"x".repeat(max-overhead+1)}))
                    .unwrap_err(),
                Error::InvalidArguments
            );
            let text = "x".repeat(max - serde_json::to_vec(&json!({"answer":""})).unwrap().len());
            (json!({"task":text}), json!({"answer":text}))
        };
        let scheduler_path = root.path().join("scheduler.sqlite3");
        let scheduler = SchedulerStore::open(&scheduler_path).unwrap();
        let context = ScheduleContext {
            binding: current.binding.clone(),
            settings: json!({}),
            workspace_id: None,
        };
        let pin = current
            .prepare(&id(), &arguments)
            .unwrap()
            .contract()
            .clone();
        if matches!(kind, NodeKind::LargeModelGraph) {
            assert_eq!(pin.dependencies.len(), 240);
            assert!(serde_json::to_vec(&pin.dependencies).unwrap().len() > 64 * 1024);
        }
        let command = ScheduleCommand {
            command_id: "value".into(),
            mutation: ScheduleMutation::Create(ScheduleCreate {
                title: "Scheduled native work".into(),
                rrule: "DTSTART:20261024T060001Z\nRRULE:FREQ=DAILY;COUNT=1".into(),
                target,
                prompt: None,
                workflow_id: Some(id()),
                workflow_arguments: Some(arguments.clone()),
            }),
        };
        assert!(matches!(
            scheduler
                .command(
                    &context,
                    &command,
                    &clock(),
                    &ScheduleCommandAuthority::RuntimeControl,
                    Some(&pin),
                    None
                )
                .unwrap(),
            ScheduleCommandResult::Applied { .. }
        ));
        let mut current = if target == SessionTarget::ThisSession {
            current
        } else {
            drop(current);
            scheduler
                .target_deleted(&context.binding.session_id, clock().0)
                .unwrap();
            fixture(&workspace, &inputs)
        };
        drop(scheduler);
        let scheduler = SchedulerStore::open(&scheduler_path).unwrap();
        let due = Clock(clock().0 + Duration::seconds(1));
        let schedule = scheduler.claim_due(due.0, || false).unwrap().unwrap();
        current.binding.session_id = schedule.target_session_id.clone();
        assert_eq!(
            current.binding == context.binding,
            target == SessionTarget::ThisSession
        );
        let conversation = current.binding.conversation_id.clone();
        let path = root.path().join("values.sqlite");
        let open = || {
            Arc::new(
                crate::durable::SqliteConversationStore::open(conversation.clone(), &path).unwrap(),
            )
        };
        let store = open();
        let ScheduleAdmission::WorkflowAdmitted { start, receipt } = store
            .admit_scheduled_target(&current.binding, &schedule, &due)
            .unwrap()
        else {
            panic!("native Workflow admission")
        };
        assert_eq!(start.binding, current.binding);
        assert_eq!(start.run_id.conversation_id, conversation);
        scheduler.acknowledge(&receipt, due.0).unwrap();
        let definition = scheduler
            .get(&schedule.trigger.schedule_id)
            .unwrap()
            .unwrap();
        let delete = ScheduleCommand {
            command_id: "delete".into(),
            mutation: ScheduleMutation::Edit(ScheduleEdit {
                id: definition.id.clone(),
                revision: definition.revision,
                action: ScheduleAction::Delete,
                title: None,
                rrule: None,
                target: None,
                active: None,
                prompt: None,
                workflow_id: None,
                workflow_arguments: None,
            }),
        };
        assert!(matches!(
            scheduler
                .command(
                    &context,
                    &delete,
                    &due,
                    &ScheduleCommandAuthority::RuntimeControl,
                    None,
                    None
                )
                .unwrap(),
            ScheduleCommandResult::Deleted { .. }
        ));
        assert!(scheduler.get(&definition.id).unwrap().is_none());
        drop(scheduler);
        drop(store);
        let store = open();
        let saved = store.scheduled_workflow_get(&start.id).unwrap().unwrap();
        assert_eq!(saved.arguments.as_ref(), Some(&arguments));
        assert_eq!(saved.contract.as_ref(), Some(&pin));
        let prepared = current
            .reconstruct(saved.contract.as_ref().unwrap(), &arguments)
            .unwrap();
        let claim = store
            .scheduled_workflow_claim(&start.id, prepared.contract(), "test-owner", clock().0)
            .unwrap()
            .unwrap();
        assert!(matches!(
            store.admit_scheduled_target(&current.binding, &schedule, &due).unwrap(),
            ScheduleAdmission::Confirmed { receipt: original } if original == receipt
        ));
        assert_eq!(
            store
                .scheduled_workflow_get(&start.id)
                .unwrap()
                .unwrap()
                .head,
            claim.start.head
        );
        let monotonic = Arc::new(crate::runtime::ManualMonotonicClock::new());
        let mut context = super::uncertain::native_context(&current, &start, monotonic.clone());
        context.agent = context.agent.with_workflow_models(
            crate::runtime::auxiliary::executor::AuxiliaryExecutor::for_test(
                store.clone(),
                monotonic.clone(),
            )
            .unwrap(),
        );
        let runtime = super::uncertain::native_runtime(&current, &store, monotonic);
        let cancellation = ExecutionCancellation::detached(
            CancellationSignal::new(),
            crate::runtime::types::CancellationReason::UserRequested,
        );
        let cancellation = context.start_timer(
            &cancellation,
            std::time::Duration::from_millis(
                prepared.contract().limits.timeout_seconds.as_millis(),
            ),
        );
        let returned = runtime
            .run_scheduled(store.clone(), claim, prepared, context, cancellation)
            .await
            .unwrap();
        assert_eq!(returned, expected);
        assert!(
            store
                .read_events(None, 256)
                .unwrap()
                .events
                .iter()
                .all(|event| !matches!(
                    event.event,
                    crate::events::types::RuntimeEvent::AttemptStarted { .. }
                ))
        );
        assert_eq!(
            store
                .scheduled_workflow_settle(
                    &start.id,
                    ScheduledWorkflowOutcome::Completed,
                    ScheduledWorkflowQuiescence {
                        source: QuiescenceSource::NativeExecutor
                    },
                    Some(&returned),
                    clock().0
                )
                .unwrap(),
            ScheduledWorkflowSettlement::Settled
        );
        drop(runtime);
        drop(store);
        let reopened = open();
        assert_eq!(
            reopened
                .scheduled_workflow_recovery(&start.id, 0, 1)
                .unwrap()
                .unwrap()
                .result,
            Some(expected)
        );
    }
}

#[cfg(unix)]
#[tokio::test]
async fn a_matching_pin_cannot_authorize_another_target_node() {
    use crate::runtime::cancellation::{CancellationSignal, ExecutionCancellation};
    let root = tempfile::tempdir().unwrap();
    let workspace = root.path().join("workspace");
    std::fs::create_dir(&workspace).unwrap();
    let current = fixture(
        &workspace,
        &Inputs {
            kind: NodeKind::PureReturn,
            ..Inputs::default()
        },
    );
    let store = Arc::new(
        crate::durable::SqliteConversationStore::in_memory(current.binding.conversation_id.clone())
            .unwrap(),
    );
    let start = admit(&store, &dispatch(&current, "wrong-node"));
    let mut other = current.binding.clone();
    other.node_id = SessionNodeId::generate();
    let prepared =
        ScheduledWorkflowPreparation::new(other, current.resources.clone(), current.model.clone())
            .unwrap()
            .prepare(&id(), &args())
            .unwrap();
    let claim = store
        .scheduled_workflow_claim(&start.id, prepared.contract(), "owner", clock().0)
        .unwrap()
        .unwrap();
    let monotonic = Arc::new(crate::runtime::ManualMonotonicClock::new());
    let mut context = super::uncertain::native_context(&current, &start, monotonic.clone());
    let runtime = super::uncertain::native_runtime(&current, &store, monotonic);
    let cancellation = ExecutionCancellation::detached(
        CancellationSignal::new(),
        crate::runtime::types::CancellationReason::UserRequested,
    );
    let cancellation = context.start_timer(
        &cancellation,
        std::time::Duration::from_millis(prepared.contract().limits.timeout_seconds.as_millis()),
    );
    assert!(matches!(
        runtime
            .run_scheduled(store.clone(), claim, prepared, context, cancellation)
            .await,
        Err(crate::runtime::workflow::WorkflowRunError::InvocationAuthority(_))
    ));
    assert_eq!(store.read_events(None, 256).unwrap().events.len(), 0);
}

#[test]
fn workflow_admission_requires_the_resolved_target_and_retries_keep_the_original_start() {
    let root = tempfile::tempdir().unwrap();
    let current = fixture(
        root.path(),
        &Inputs {
            kind: NodeKind::PureReturn,
            ..Inputs::default()
        },
    );
    let store =
        crate::durable::SqliteConversationStore::in_memory(current.binding.conversation_id.clone())
            .unwrap();
    let schedule = dispatch(&current, "atomic");
    let generation = store.schedule_summary().unwrap().generation;
    let mut foreign = current.binding.clone();
    foreign.conversation_id = ConversationId::generate();
    assert!(
        store
            .admit_scheduled_target(&foreign, &schedule, &clock())
            .is_err()
    );
    store
        .fail_accept_remaining
        .store(1, std::sync::atomic::Ordering::SeqCst);
    assert!(
        store
            .admit_scheduled_target(&current.binding, &schedule, &clock())
            .is_err()
    );
    assert_eq!(
        store.scheduled_workflow_pending(256).unwrap(),
        [] as [crate::runtime::workflow::scheduled::lifecycle::ScheduledWorkflowHead; 0]
    );
    assert_eq!(store.schedule_summary().unwrap().generation, generation);
    let start = admit(&store, &schedule);
    assert_eq!(
        store.load_pending().unwrap(),
        [] as [crate::durable::inbox::PendingInboundItem; 0]
    );
    assert_eq!(
        store.schedule_summary().unwrap().pending,
        vec![start.trigger_id.clone()]
    );
    assert!(matches!(
        store.admit_scheduled_target(&current.binding, &schedule, &clock()).unwrap(),
        ScheduleAdmission::Confirmed { receipt } if receipt.trigger == start.trigger_id && receipt.binding == current.binding
    ));
    drop(schedule);
    assert_eq!(
        store
            .scheduled_workflow_get(&start.id)
            .unwrap()
            .unwrap()
            .head,
        start
    );
    assert_eq!(store.schedule_summary().unwrap().pending.len(), 1);
}
#[test]
fn scheduler85_claim_is_not_reissued_after_reopen_or_cancellation() {
    for cancel_before_reopen in [false, true] {
        assert_claim_survives_restart(cancel_before_reopen);
    }
}

fn assert_claim_survives_restart(cancel_before_reopen: bool) {
    let root = tempfile::tempdir().unwrap();
    let current = fixture(
        root.path(),
        &Inputs {
            kind: NodeKind::PureReturn,
            ..Inputs::default()
        },
    );
    let path = root.path().join("durable.sqlite");
    let store = crate::durable::SqliteConversationStore::open(
        current.binding.conversation_id.clone(),
        &path,
    )
    .unwrap();
    let schedule = dispatch(&current, "claim");
    let start = admit(&store, &schedule);
    let prepared = current
        .reconstruct(
            store
                .scheduled_workflow_get(&start.id)
                .unwrap()
                .unwrap()
                .contract
                .as_ref()
                .unwrap(),
            &args(),
        )
        .unwrap();
    let claim = store
        .scheduled_workflow_claim(
            &start.id,
            prepared.contract(),
            "original-native-owner",
            clock().0,
        )
        .unwrap()
        .unwrap();
    assert!(
        store
            .scheduled_workflow_claim(&start.id, prepared.contract(), "duplicate", clock().0)
            .unwrap()
            .is_none()
    );
    drop(claim);
    if cancel_before_reopen {
        store
            .scheduled_workflow_cancel(&start.id, clock().0)
            .unwrap();
    }
    drop(store);
    let store = crate::durable::SqliteConversationStore::open(
        current.binding.conversation_id.clone(),
        &path,
    )
    .unwrap();
    assert!(
        store
            .scheduled_workflow_claim(&start.id, prepared.contract(), "after-restart", clock().0)
            .unwrap()
            .is_none()
    );
    if !cancel_before_reopen {
        store
            .scheduled_workflow_cancel(&start.id, clock().0)
            .unwrap();
    }
    let head = store
        .scheduled_workflow_get(&start.id)
        .unwrap()
        .unwrap()
        .head;
    assert_eq!(head.cancellation_requested_at, Some(clock().0));
    assert!(matches!(
        head.state,
        ScheduledWorkflowState::Claimed { owner, effects_started: false, .. }
            if owner == "original-native-owner"
    ));
    assert_eq!(
        store.schedule_summary().unwrap().pending.len(),
        1,
        "cancellation is not physical proof"
    );
    let result = store
        .scheduled_workflow_settle(
            &start.id,
            ScheduledWorkflowOutcome::OutcomeUnknown {
                reason: "crash immediately after Claim, before effects".into(),
            },
            ScheduledWorkflowQuiescence {
                source: QuiescenceSource::RecoveredNoEffects,
            },
            None,
            clock().0,
        )
        .unwrap();
    assert_eq!(result, ScheduledWorkflowSettlement::Settled);
    assert_eq!(
        store.schedule_summary().unwrap().pending,
        [] as [crate::scheduler::ScheduleTriggerId; 0]
    );
    assert_eq!(
        store
            .scheduled_workflow_settle(
                &start.id,
                ScheduledWorkflowOutcome::Cancelled,
                ScheduledWorkflowQuiescence {
                    source: QuiescenceSource::RecoveredNoEffects
                },
                None,
                clock().0
            )
            .unwrap(),
        ScheduledWorkflowSettlement::AlreadySettled
    );
}
#[derive(Clone, Debug)]
enum ClaimStep {
    Cancel,
    Reopen,
    Reconcile,
    Compete,
}

proptest::proptest! {
    #![proptest_config(proptest::test_runner::Config::with_cases(12))]
    #[test]
    fn interleaved_claims_keep_their_owner_until_physical_settlement(
        history in proptest::collection::vec((0..2usize, proptest::prop_oneof![
            proptest::strategy::Just(ClaimStep::Cancel),
            proptest::strategy::Just(ClaimStep::Reopen),
            proptest::strategy::Just(ClaimStep::Reconcile),
            proptest::strategy::Just(ClaimStep::Compete),
        ]), 2..10)
    ) {
        replay_claims(history);
    }
}

fn replay_claims(history: Vec<(usize, ClaimStep)>) {
    let root = tempfile::tempdir().unwrap();
    let current = fixture(
        root.path(),
        &Inputs {
            kind: NodeKind::PureReturn,
            ..Inputs::default()
        },
    );
    let path = root.path().join("claims.sqlite");
    let open = || {
        crate::durable::SqliteConversationStore::open(
            current.binding.conversation_id.clone(),
            &path,
        )
        .unwrap()
    };
    let mut store = open();
    let prepared = current.prepare(&id(), &args()).unwrap();
    let claims = ["first", "second"].map(|owner| {
        let schedule = dispatch(&current, owner);
        let start = admit(&store, &schedule);
        store
            .scheduled_workflow_claim(&start.id, prepared.contract(), owner, clock().0)
            .unwrap()
            .unwrap();
        (owner, start.id, schedule.trigger)
    });
    let mut settled = [false; 2];
    let mut cancelled = [false; 2];
    for (i, action) in history {
        let (_, id, _) = &claims[i];
        match action {
            ClaimStep::Cancel => {
                store.scheduled_workflow_cancel(id, clock().0).unwrap();
                cancelled[i] = true;
            }
            ClaimStep::Reopen => {
                drop(store);
                store = open();
            }
            ClaimStep::Reconcile => {
                let result = store
                    .scheduled_workflow_settle(
                        id,
                        ScheduledWorkflowOutcome::OutcomeUnknown {
                            reason: "owner exited".into(),
                        },
                        ScheduledWorkflowQuiescence {
                            source: QuiescenceSource::RecoveredNoEffects,
                        },
                        None,
                        clock().0,
                    )
                    .unwrap();
                assert_eq!(
                    result,
                    if settled[i] {
                        ScheduledWorkflowSettlement::AlreadySettled
                    } else {
                        ScheduledWorkflowSettlement::Settled
                    }
                );
                settled[i] = true;
            }
            ClaimStep::Compete => assert!(
                store
                    .scheduled_workflow_claim(id, prepared.contract(), "competitor", clock().0)
                    .unwrap()
                    .is_none()
            ),
        }
        let pending = store.schedule_summary().unwrap().pending;
        assert_eq!(pending.len(), settled.iter().filter(|done| !**done).count());
        for (index, (owner, id, trigger)) in claims.iter().enumerate() {
            assert_eq!(pending.contains(trigger), !settled[index]);
            if !settled[index] {
                let head = store.scheduled_workflow_get(id).unwrap().unwrap().head;
                assert_eq!(head.cancellation_requested_at.is_some(), cancelled[index]);
                assert!(
                    matches!(head.state, ScheduledWorkflowState::Claimed { owner: actual, .. } if actual == *owner)
                );
            }
        }
    }
}

#[test]
fn scheduler85_changed_accepted_dependency_is_durably_rejected_with_zero_effects() {
    let root = tempfile::tempdir().unwrap();
    let current = fixture(
        root.path(),
        &Inputs {
            kind: NodeKind::Tool,
            ..Inputs::default()
        },
    );
    let path = root.path().join("rejected.sqlite");
    let store = crate::durable::SqliteConversationStore::open(
        current.binding.conversation_id.clone(),
        &path,
    )
    .unwrap();
    let schedule = dispatch(&current, "reject");
    let start = admit(&store, &schedule);
    let saved = store.scheduled_workflow_get(&start.id).unwrap().unwrap();
    let changed = fixture(
        root.path(),
        &Inputs {
            kind: NodeKind::Tool,
            tool_description: "different native capability",
            revision: 2,
            ..Inputs::default()
        },
    );
    let (refused, effects) = crate::local_runtime::static_effects::measure(|| {
        changed.reconstruct(
            saved.contract.as_ref().unwrap(),
            saved.arguments.as_ref().unwrap(),
        )
    });
    assert!(refused.is_err());
    assert_no_graph_effects(effects);
    assert!(
        store
            .scheduled_workflow_reject(&start.id, "native dependency contract changed", clock().0)
            .unwrap()
    );
    drop(store);
    let store = crate::durable::SqliteConversationStore::open(
        current.binding.conversation_id.clone(),
        &path,
    )
    .unwrap();
    assert!(matches!(
        store
            .scheduled_workflow_get(&start.id)
            .unwrap()
            .unwrap()
            .head
            .state,
        ScheduledWorkflowState::Settled {
            outcome: ScheduledWorkflowOutcome::RejectedBeforeStart { .. },
            ..
        }
    ));
    assert!(
        store
            .scheduled_workflow_claim(
                &start.id,
                saved.contract.as_ref().unwrap(),
                "cannot-resurrect",
                clock().0
            )
            .unwrap()
            .is_none()
    );
}
#[test]
fn scheduler85_missing_native_proof_stays_blocked_until_the_actual_owner_settles() {
    let root = tempfile::tempdir().unwrap();
    let current = fixture(
        root.path(),
        &Inputs {
            kind: NodeKind::Tool,
            ..Inputs::default()
        },
    );
    let store =
        crate::durable::SqliteConversationStore::in_memory(current.binding.conversation_id.clone())
            .unwrap();
    let schedule = dispatch(&current, "unknown");
    let start = admit(&store, &schedule);
    let prepared = current.prepare(&id(), &args()).unwrap();
    let claim = store
        .scheduled_workflow_claim(&start.id, prepared.contract(), "native-owner", clock().0)
        .unwrap()
        .unwrap();
    let node = crate::runtime::workflow::WorkflowNodeInstance {
        block: crate::runtime::workflow::WorkflowBlockInstance {
            run: start.run_id.clone(),
            definition: crate::runtime::workflow::WorkflowDefinitionPath {
                workflow_id: id(),
                blocks: vec![],
            },
            invocations: vec![0],
        },
        node: "work".into(),
        visit: 0,
    };
    store
        .scheduled_workflow_begin_effect(&claim, &node, ScheduledEffectKind::Tool)
        .unwrap();
    store
        .scheduled_workflow_effect_owner(
            &claim,
            &node,
            ScheduledEffectOwner::Tool {
                invocation: ToolInvocationId::Workflow {
                    node: Box::new(node.clone()),
                    retry: 0,
                },
            },
        )
        .unwrap();
    for _ in 0..3 {
        store
            .scheduled_workflow_cancel(&start.id, clock().0)
            .unwrap();
        store
            .scheduled_workflow_recover_effects(
                &start.id,
                0,
                100,
                &ScheduledWorkflowOwnerRetirement {
                    start_id: start.id.clone(),
                    recovered_writer: true,
                    agent_domain_quiescent: false,
                    interactions_closed: true,
                },
            )
            .unwrap();
        assert_eq!(
            store
                .scheduled_workflow_settle(
                    &start.id,
                    ScheduledWorkflowOutcome::OutcomeUnknown {
                        reason: "missing native proof".into()
                    },
                    ScheduledWorkflowQuiescence {
                        source: QuiescenceSource::RecoveredOwners
                    },
                    None,
                    clock().0
                )
                .unwrap(),
            ScheduledWorkflowSettlement::AwaitingNativeProof
        );
        let view = store
            .scheduled_workflow_recovery(&start.id, 0, 100)
            .unwrap()
            .unwrap();
        assert_eq!(view.start.run_id, start.run_id);
        assert!(view.capacity_blocked && view.deletion_blocked);
        assert!(!view.effects[0].physical_settlement_proven);
    }
    store
        .scheduled_workflow_effect_settled(
            &claim,
            &node,
            true,
            Some("original native owner confirmed physical settlement"),
        )
        .unwrap();
    assert_eq!(
        store
            .scheduled_workflow_settle(
                &start.id,
                ScheduledWorkflowOutcome::OutcomeUnknown {
                    reason: "physical owner retired; external result remains unknown".into()
                },
                ScheduledWorkflowQuiescence {
                    source: QuiescenceSource::RecoveredOwners
                },
                None,
                clock().0
            )
            .unwrap(),
        ScheduledWorkflowSettlement::Settled
    );
    assert!(
        !store
            .scheduled_workflow_recovery(&start.id, 0, 100)
            .unwrap()
            .unwrap()
            .capacity_blocked
    );
}
#[test]
fn scheduled_recovery_uses_one_snapshot_across_concurrent_return_commit() {
    let root = tempfile::tempdir().unwrap();
    let current = fixture(
        root.path(),
        &Inputs {
            kind: NodeKind::PureReturn,
            ..Inputs::default()
        },
    );
    let conversation = current.binding.conversation_id.clone();
    let path = root.path().join("recovery.sqlite");
    let writer =
        crate::durable::SqliteConversationStore::open(conversation.clone(), &path).unwrap();
    let reader =
        crate::durable::SqliteConversationStore::open_existing(conversation, &path).unwrap();
    let start = admit(&writer, &dispatch(&current, "read-during-settlement"));
    let prepared = current.prepare(&id(), &args()).unwrap();
    writer
        .scheduled_workflow_claim(&start.id, prepared.contract(), "native-owner", clock().0)
        .unwrap()
        .unwrap();

    let start_id = start.id.clone();
    let returned = serde_json::json!({"answer":"settled during the read"});
    let result = returned.clone();
    reader.arm_head_read_probe(move || {
        assert_eq!(
            writer
                .scheduled_workflow_settle(
                    &start_id,
                    ScheduledWorkflowOutcome::Completed,
                    ScheduledWorkflowQuiescence {
                        source: QuiescenceSource::NativeExecutor,
                    },
                    Some(&result),
                    clock().0,
                )
                .unwrap(),
            ScheduledWorkflowSettlement::Settled
        );
    });

    let before = reader
        .scheduled_workflow_recovery(&start.id, 0, 1)
        .unwrap()
        .unwrap();
    assert!(matches!(
        before.start.state,
        ScheduledWorkflowState::Claimed { .. }
    ));
    assert!(before.result.is_none() && before.start.result_digest.is_none());
    let after = reader
        .scheduled_workflow_recovery(&start.id, 0, 1)
        .unwrap()
        .unwrap();
    assert!(matches!(
        after.start.state,
        ScheduledWorkflowState::Settled {
            outcome: ScheduledWorkflowOutcome::Completed,
            ..
        }
    ));
    assert_eq!(after.result, Some(returned));
    assert!(after.start.result_digest.is_some());
}

#[test]
fn scheduler85_recovery_pages_do_not_expand_into_unbounded_work_lists() {
    let root = tempfile::tempdir().unwrap();
    let current = fixture(
        root.path(),
        &Inputs {
            kind: NodeKind::Tool,
            ..Inputs::default()
        },
    );
    let store =
        crate::durable::SqliteConversationStore::in_memory(current.binding.conversation_id.clone())
            .unwrap();
    let schedule = dispatch(&current, "pages");
    let start = admit(&store, &schedule);
    let prepared = current.prepare(&id(), &args()).unwrap();
    let claim = store
        .scheduled_workflow_claim(&start.id, prepared.contract(), "native-owner", clock().0)
        .unwrap()
        .unwrap();
    for visit in 0..3 {
        let node = crate::runtime::workflow::WorkflowNodeInstance {
            block: crate::runtime::workflow::WorkflowBlockInstance {
                run: start.run_id.clone(),
                definition: crate::runtime::workflow::WorkflowDefinitionPath {
                    workflow_id: id(),
                    blocks: vec![],
                },
                invocations: vec![0],
            },
            node: "work".into(),
            visit,
        };
        store
            .scheduled_workflow_begin_effect(&claim, &node, ScheduledEffectKind::Tool)
            .unwrap();
    }
    let first = store
        .scheduled_workflow_recovery(&start.id, 0, 2)
        .unwrap()
        .unwrap();
    assert_eq!(first.effects.len(), 2);
    let second = store
        .scheduled_workflow_recovery(&start.id, first.next_effect_ordinal.unwrap(), 2)
        .unwrap()
        .unwrap();
    assert_eq!(second.effects.len(), 1);
    assert!(second.next_effect_ordinal.is_none());
    assert!(
        store
            .scheduled_workflow_recovery(&start.id, 0, 101)
            .is_err()
    );
    assert!(
        store
            .scheduled_workflow_recovery(&start.id, u64::MAX, 1)
            .is_err()
    );
    assert!(
        store
            .read_events(None, 256)
            .unwrap()
            .events
            .iter()
            .all(|event| !matches!(
                event.event,
                crate::events::types::RuntimeEvent::AttemptStarted { .. }
            ))
    );
}

#[test]
fn scheduler85_claimed_blocker_cannot_hide_later_accepted_workflow_or_reactivate_itself() {
    let root = tempfile::tempdir().unwrap();
    let current = fixture(
        root.path(),
        &Inputs {
            kind: NodeKind::PureReturn,
            ..Inputs::default()
        },
    );
    let store =
        crate::durable::SqliteConversationStore::in_memory(current.binding.conversation_id.clone())
            .unwrap();
    let first = dispatch(&current, "blocked");
    let blocked = admit(&store, &first);
    let prepared = current.prepare(&id(), &args()).unwrap();
    let _claim = store
        .scheduled_workflow_claim(
            &blocked.id,
            prepared.contract(),
            "retained-native-owner",
            clock().0,
        )
        .unwrap()
        .unwrap();
    let second = dispatch(&current, "ready");
    let ready = admit(&store, &second);
    let summary = store.schedule_summary().unwrap();
    assert_eq!(summary.pending.len(), 2);
    assert!(summary.pending.contains(&blocked.trigger_id));
    assert!(summary.pending.contains(&ready.trigger_id));
    assert_eq!(summary.ready, vec![ready.trigger_id]);
}

#[test]
fn scheduler85_settlement_compacts_payloads_without_losing_lifetime_start_identity() {
    let root = tempfile::tempdir().unwrap();
    let current = fixture(
        root.path(),
        &Inputs {
            kind: NodeKind::PureReturn,
            ..Inputs::default()
        },
    );
    let store =
        crate::durable::SqliteConversationStore::in_memory(current.binding.conversation_id.clone())
            .unwrap();
    let prepared = current.prepare(&id(), &args()).unwrap();
    let mut starts = Vec::new();
    for index in 0..201 {
        let schedule = dispatch(&current, &format!("retention-{index}"));
        let start = admit(&store, &schedule);
        let now = clock().0 + Duration::seconds(10 + index);
        match index % 3 {
            0 => {
                let _claim = store
                    .scheduled_workflow_claim(
                        &start.id,
                        prepared.contract(),
                        "native-executor",
                        clock().0,
                    )
                    .unwrap()
                    .unwrap();
                assert_eq!(
                    store
                        .scheduled_workflow_settle(
                            &start.id,
                            ScheduledWorkflowOutcome::Completed,
                            ScheduledWorkflowQuiescence {
                                source: QuiescenceSource::NativeExecutor
                            },
                            Some(&serde_json::json!({"answer":"durable"})),
                            now
                        )
                        .unwrap(),
                    ScheduledWorkflowSettlement::Settled
                );
            }
            1 => {
                store.scheduled_workflow_cancel(&start.id, now).unwrap();
            }
            _ => {
                store
                    .scheduled_workflow_reject(&start.id, "dependency changed before Claim", now)
                    .unwrap();
            }
        }
        starts.push(start.id);
    }
    let oldest = store.scheduled_workflow_get(&starts[0]).unwrap().unwrap();
    assert!(oldest.contract.is_none() && oldest.arguments.is_none() && oldest.result.is_none());
    assert!(oldest.head.result_digest.is_some());
    assert!(matches!(
        oldest.head.state,
        ScheduledWorkflowState::Settled { .. }
    ));
    assert!(
        store
            .scheduled_workflow_claim(&oldest.head.id, prepared.contract(), "duplicate", clock().0)
            .unwrap()
            .is_none()
    );
    assert_eq!(
        starts
            .iter()
            .filter(|id| store
                .scheduled_workflow_get(id)
                .unwrap()
                .unwrap()
                .contract
                .is_some())
            .count(),
        200
    );
    let later = admit(&store, &dispatch(&current, "later"));
    store
        .scheduled_workflow_cancel(&later.id, clock().0 + Duration::days(31))
        .unwrap();
    assert_eq!(starts.len(), 201);
    assert!(starts.iter().all(|id| {
        store
            .scheduled_workflow_get(id)
            .unwrap()
            .is_some_and(|start| start.contract.is_none())
    }));
}
