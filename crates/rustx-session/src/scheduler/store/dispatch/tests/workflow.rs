use super::*;
use crate::workflow::scheduled::lifecycle::*;
use crate::workflow::scheduled::{
    PinnedScheduledWorkflow, SCHEDULED_WORKFLOW_COMPILER_CONTRACT, ScheduledWorkflowLimits,
};
use rustx_declarations::runtime::permission::mode::ExecutionPermissionMode as ApprovalMode;
use rustx_events::runtime::subagent::InheritedExecutionPolicy;
use rustx_identity::{AgentId, RuntimeResourceRevision};
use rustx_transcript::runtime::workflow::scheduled::lifecycle::ScheduledWorkflowStartId;
use rustx_transcript::runtime::workflow::{
    WorkflowBlockInstance, WorkflowDefinitionPath, WorkflowId, WorkflowNodeInstance,
    WorkflowPolicy, WorkflowRunOrigin, WorkflowToolIdentity,
};
use std::path::Path;
use std::sync::Barrier;

fn pin() -> PinnedScheduledWorkflow {
    PinnedScheduledWorkflow {
        compiler_contract: SCHEDULED_WORKFLOW_COMPILER_CONTRACT,
        workspace: "/original".into(),
        root_agent_id: AgentId::new("root"),
        root_extensions_digest: "extensions".into(),
        environment_digest: "environment".into(),
        definition: WorkflowToolIdentity {
            workflow_id: WorkflowId::parse("review").unwrap(),
            program_digest: "v1".into(),
        },
        input_schema: json!({"type":"object"}),
        arguments_digest: "empty".into(),
        limits: ScheduledWorkflowLimits {
            policy: WorkflowPolicy::default(),
            steps: 2,
            agents: 0,
            model_calls: 0,
            retained_bytes: 1024,
            timeout_seconds: rustx_execution_protocol::Seconds::from_secs(1),
        },
        execution_policy: InheritedExecutionPolicy::default(),
        approval_mode: ApprovalMode::Automatic,
        dependencies: vec![],
        observed_resource_revision: RuntimeResourceRevision::new(1),
    }
}

const CONTROL: ScheduleCommandAuthority = ScheduleCommandAuthority::RuntimeControl;

fn schedule(
    store: &SchedulerStore,
    source: &ScheduleContext,
    target: SessionTarget,
) -> ScheduleValue {
    let mut command = create("workflow", target);
    let ScheduleMutation::Create(input) = &mut command.mutation else {
        unreachable!();
    };
    input.prompt = None;
    input.workflow_id = Some(pin().definition.workflow_id);
    applied(
        store
            .command(source, &command, &Minute(0), &CONTROL, Some(&pin()), None)
            .unwrap(),
    )
}

#[test]
#[expect(
    clippy::too_many_lines,
    reason = "Keep the setup and assertions for this recovery scenario together"
)]
fn frozen_workflow_survives_cold_claim() {
    use crate::workflow::scheduled::{ScheduledProviderIdentity, ScheduledWorkflowDependency};
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("scheduler.sqlite3");
    let source = context();
    let mut contract = pin();
    contract.input_schema["description"] = json!("x".repeat(70000));
    contract.dependencies = (0..240)
        .map(|i| ScheduledWorkflowDependency::Model {
            path: vec![format!("work{i:060}")],
            invocation_digest: "a".repeat(64),
            provider: ScheduledProviderIdentity {
                provider: "model".into(),
                endpoint_digest: "b".repeat(64),
            },
        })
        .collect();
    let mut command = create("workflow", SessionTarget::ThisSession);
    let ScheduleMutation::Create(input) = &mut command.mutation else {
        unreachable!()
    };
    input.prompt = None;
    input.workflow_id = Some(contract.definition.workflow_id.clone());
    applied(
        SchedulerStore::open(&path)
            .unwrap()
            .command(
                &source,
                &command,
                &Minute(0),
                &CONTROL,
                Some(&contract),
                None,
            )
            .unwrap(),
    );
    let store = SchedulerStore::open(&path).unwrap();
    assert!(matches!(
        store.claim_due(Minute(1).now(), || true),
        Err(SchedulerStoreError::Cancelled)
    ));
    assert!(!store.has_dispatches().unwrap());
    let claim = store.claim_due(Minute(1).now(), || false).unwrap().unwrap();
    let db = rusqlite::Connection::open(&path).unwrap();
    assert_eq!(
        db.execute("DELETE FROM scheduler_pages WHERE ordinal=1", [])
            .unwrap(),
        1
    );
    assert!(matches!(
        store.dispatches("", 1),
        Err(SchedulerStoreError::CorruptContent)
    ));
    let open = || {
        Session::open(
            source.binding.conversation_id.clone(),
            &dir.path().join("target.sqlite3"),
        )
        .unwrap()
    };
    let ScheduleAdmission::WorkflowAdmitted { start, .. } = open()
        .admit_scheduled_target(&source.binding, &claim, &Minute(1))
        .unwrap()
    else {
        panic!()
    };
    let retry_at = Minute(1).now();
    open()
        .scheduled_workflow_wait(&start.id, "waiting", retry_at)
        .unwrap();
    assert!(open().dispatch_state(None).unwrap().scheduled.is_none());
    assert!(
        open()
            .dispatch_state(Some(retry_at - chrono::Duration::milliseconds(1)))
            .unwrap()
            .scheduled
            .is_none()
    );
    assert_eq!(
        open()
            .dispatch_state(Some(retry_at))
            .unwrap()
            .scheduled
            .unwrap()
            .id,
        start.id
    );
    let mut missing = contract.clone();
    missing.dependencies.pop();
    assert!(
        open()
            .scheduled_workflow_claim(&start.id, &missing, "wrong", Minute(1).now())
            .is_err()
    );
    let owner = open()
        .scheduled_workflow_claim(&start.id, &contract, "executor", Minute(1).now())
        .unwrap()
        .unwrap();
    assert_eq!(
        open()
            .dispatch_state(Some(Minute(0).now()))
            .unwrap()
            .scheduled,
        Some(owner.start.head.clone())
    );
    assert_eq!(owner.start.contract, Some(contract));
    let target = rusqlite::Connection::open(dir.path().join("target.sqlite3")).unwrap();
    assert_eq!(target.execute("UPDATE documents SET content='\"damaged\"' WHERE kind='scheduled-manifest' AND seq=2", []).unwrap(), 1);
    assert!(open().scheduled_workflow_get(&start.id).is_err());
}

#[test]
fn direct_arrivals_only_yield_to_claimed_workflows_after_restart() {
    use crate::inbox::Submitted;
    use crate::sqlite::test_support::draft;

    for claimed in [false, true] {
        let dir = tempfile::tempdir().unwrap();
        let source = context();
        let scheduler = SchedulerStore::open(&dir.path().join("scheduler.sqlite3")).unwrap();
        schedule(&scheduler, &source, SessionTarget::ThisSession);
        let due = scheduler
            .claim_due(Minute(1).now(), || false)
            .unwrap()
            .unwrap();
        let open = || {
            Session::open(
                source.binding.conversation_id.clone(),
                &dir.path().join("target.sqlite3"),
            )
            .unwrap()
        };
        let ScheduleAdmission::WorkflowAdmitted { start, .. } = open()
            .admit_scheduled_target(&source.binding, &due, &Minute(1))
            .unwrap()
        else {
            panic!("scheduled start")
        };
        if claimed {
            open()
                .scheduled_workflow_claim(&start.id, &pin(), "executor", Minute(1).now())
                .unwrap()
                .unwrap();
        }
        let result = open()
            .accept_and_start_attempt(draft("next"), true)
            .unwrap();
        assert_eq!(matches!(result, Submitted::Accepted(_)), claimed);
        let selected = open().dispatch_state(Some(Minute(1).now())).unwrap();
        assert_eq!(selected.scheduled.unwrap().id, start.id);
        assert_eq!(selected.task.is_none(), claimed);
        assert_eq!(selected.admission.inbox, claimed);
    }
}

#[test]
fn arguments_revalidate_the_saved_pin_and_explicit_workflow_id_resolves_a_new_one() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("scheduler.sqlite3");
    let store = SchedulerStore::open(&path).unwrap();
    let source = context();
    let original = schedule(&store, &source, SessionTarget::NewOnce);
    drop(store);
    let store = SchedulerStore::open(&path).unwrap();
    let mut manager = context();
    manager.settings["cwd"] = json!("/different");
    let apply = |command: &ScheduleCommand, prepared: Option<&PinnedScheduledWorkflow>| {
        store
            .command(&manager, command, &Minute(0), &CONTROL, prepared, None)
            .unwrap()
    };
    let args = json!({"task":"revisit"});
    let change = edit("args", &original, json!({"workflow_arguments":args}));
    let SchedulePreparation::Revalidate { pinned, arguments } =
        store.prepare(&manager.binding, &change, &CONTROL).unwrap()
    else {
        panic!("expected the stored pin");
    };
    assert_eq!(*pinned, pin());
    assert_eq!(arguments, args);
    let mut updated = *pinned;
    updated.arguments_digest = "revisit".into();
    let mut replacement = updated.clone();
    replacement.definition.program_digest = "v2".into();
    assert!(matches!(
        apply(&change, Some(&replacement)),
        ScheduleCommandResult::Invalid { .. }
    ));
    let edited = applied(apply(&change, Some(&updated)));
    assert_eq!(edited.pinned_workflow_version.as_deref(), Some("v1"));
    assert_eq!(edited.workflow_arguments, Some(args.clone()));
    let first = store.claim_due(Minute(1).now(), || false).unwrap().unwrap();
    assert_eq!(first.context, source);
    assert_eq!(
        first.payload,
        SchedulePayload::Workflow {
            pinned: Box::new(updated),
            arguments: args
        }
    );

    let current = store.get(&original.id).unwrap().unwrap();
    let switch = edit("switch", &current, json!({"workflow_id":"report"}));
    let SchedulePreparation::Resolve { id, arguments } =
        store.prepare(&manager.binding, &switch, &CONTROL).unwrap()
    else {
        panic!("an explicit Workflow ID must resolve again");
    };
    assert_eq!(id, WorkflowId::parse("report").unwrap());
    assert_eq!(arguments, json!({}));
    assert!(matches!(
        apply(&switch, Some(&replacement)),
        ScheduleCommandResult::Invalid { .. }
    ));
    replacement.definition.workflow_id = id.clone();
    replacement.arguments_digest = "empty".into();
    let switched = applied(apply(&switch, Some(&replacement)));
    assert_eq!(switched.workflow_id, Some(id));
    assert_eq!(switched.workflow_arguments, Some(json!({})));
    assert_eq!(switched.pinned_workflow_version.as_deref(), Some("v2"));
    assert_eq!(switched.target, original.target);
    assert_eq!(store.dispatches("", 10).unwrap(), vec![(first, None)]);
}

fn race_first_claim(path: &Path) -> ScheduleClaim {
    let left = SchedulerStore::open(path).unwrap();
    let right = SchedulerStore::open(path).unwrap();
    let gate = Barrier::new(2);
    let claim = |store: &SchedulerStore| {
        gate.wait();
        store.claim_due(Minute(1).now(), || false).unwrap()
    };
    std::thread::scope(|scope| {
        let other = scope.spawn(|| claim(&right));
        let results = [claim(&left), other.join().unwrap()];
        let mut winners = results.into_iter().flatten();
        let winner = winners.next().unwrap();
        assert!(winners.next().is_none());
        winner
    })
}

fn finish_once(store: &Session, receipt: &AdmissionReceipt, claim: &ScheduleClaim, clock: &Minute) {
    let at = clock.now();
    let ScheduledTargetReceipt::Workflow { start_id, run_id } = &receipt.target else {
        panic!("expected a native Workflow receipt");
    };
    assert_eq!(
        *start_id,
        ScheduledWorkflowStartId::for_trigger(&claim.trigger)
    );
    assert_eq!(run_id.conversation_id, receipt.binding.conversation_id);
    assert_eq!(
        run_id.origin,
        WorkflowRunOrigin::Scheduled {
            start_id: start_id.clone()
        }
    );
    assert!(store.has_accepted_submission().unwrap());
    let owner = store
        .scheduled_workflow_claim(start_id, &pin(), "executor", at)
        .unwrap()
        .unwrap();
    assert!(!store.has_accepted_submission().unwrap());
    assert_eq!(owner.start.head.binding, receipt.binding);
    assert_eq!(owner.start.head.run_id, *run_id);
    assert_eq!(owner.start.contract, Some(pin()));
    assert_eq!(owner.start.arguments, Some(json!({})));
    let node = WorkflowNodeInstance {
        block: WorkflowBlockInstance {
            run: run_id.clone(),
            definition: WorkflowDefinitionPath {
                workflow_id: pin().definition.workflow_id,
                blocks: vec![],
            },
            invocations: vec![0],
        },
        node: "review".into(),
        visit: 0,
    };
    store
        .scheduled_workflow_begin_effect(&owner, &node, ScheduledEffectKind::Review)
        .unwrap();
    store
        .scheduled_workflow_effect_owner(&owner, &node, ScheduledEffectOwner::Review)
        .unwrap();
    let retry = store
        .admit_scheduled_target(&receipt.binding, claim, clock)
        .unwrap();
    assert!(matches!(retry, ScheduleAdmission::Confirmed { receipt: saved } if saved == *receipt));
    assert!(
        store
            .scheduled_workflow_claim(start_id, &pin(), "retry", at)
            .unwrap()
            .is_none()
    );
    store
        .scheduled_workflow_effect_settled(&owner, &node, true, None)
        .unwrap();
    let proof = ScheduledWorkflowQuiescence {
        source: QuiescenceSource::NativeExecutor,
    };
    assert_eq!(
        store
            .scheduled_workflow_settle(
                start_id,
                ScheduledWorkflowOutcome::Completed,
                proof,
                Some(&json!(true)),
                at
            )
            .unwrap(),
        ScheduledWorkflowSettlement::Settled
    );
    let recovery = store
        .scheduled_workflow_recovery(start_id, 0, 10)
        .unwrap()
        .unwrap();
    assert_eq!(recovery.effects.len(), 1);
    assert_eq!(recovery.effects[0].node, node);
    assert!(recovery.effects[0].physical_settlement_proven);
    assert_eq!(store.load_pending().unwrap(), []);
    assert_eq!(store.load_canonical().unwrap(), []);
}

fn lose_ack_and_recover(
    path: &Path,
    binding: &ScheduleBinding,
    claim: &ScheduleClaim,
    minute: i64,
) {
    let open_target = || {
        let file = path.with_file_name(format!("{}.sqlite3", binding.session_id));
        Session::open(binding.conversation_id.clone(), &file).unwrap()
    };
    let root = SchedulerStore::open(path).unwrap();
    let store = open_target();
    let id = &claim.trigger.schedule_id;
    let before = root.get(id).unwrap().unwrap();
    assert!(store.scheduled_delivery(binding, claim).unwrap().is_none());
    let ScheduleAdmission::WorkflowAdmitted { receipt, start } = store
        .admit_scheduled_target(binding, claim, &Minute(minute))
        .unwrap()
    else {
        panic!("expected a fresh start");
    };
    assert_eq!(start.trigger_id, claim.trigger);
    assert_eq!(start.binding, *binding);
    drop(store);
    drop(root);

    let root = SchedulerStore::open(path).unwrap();
    let store = open_target();
    let clock = Minute(minute + 4);
    let later = clock.now();
    assert_eq!(before.pinned_workflow_version.as_deref(), Some("v1"));
    assert_eq!(before.last_delivery.is_none(), minute == 1);
    assert_eq!(root.get(id).unwrap().unwrap(), before);
    assert!(root.claim_due(later, || false).unwrap().is_none());
    let rows = root.dispatches("", 10).unwrap();
    assert_eq!(rows, vec![(claim.clone(), None)]);
    let retry = &rows[0].0;
    let (saved, state) = store.scheduled_delivery(binding, retry).unwrap().unwrap();
    assert_eq!(saved, receipt);
    assert_eq!(state, DeliveryState::Ready);
    assert_eq!(store.scheduled_workflow_pending(10).unwrap(), vec![*start]);
    root.acknowledge(&saved, later).unwrap();
    root.acknowledge(&saved, later).unwrap();
    let after = root.get(id).unwrap().unwrap();
    assert_eq!(after.revision, before.revision + 1);
    assert_eq!(
        after.last_delivery,
        Some(LastDelivery {
            occurrence_id: claim.trigger.correlation(),
            scheduled_at: claim.trigger.occurrence_utc,
            delivered_at: Minute(minute).now(),
            target_session_id: binding.session_id.clone(),
        })
    );
    if claim.target.session_id().is_some() {
        assert!(root.claim_due(later, || false).unwrap().is_none());
    }
    finish_once(&store, &saved, retry, &clock);
    let receipts: u64 = store
        .lock()
        .unwrap()
        .query_row(
            "SELECT count(*) FROM documents WHERE kind='schedule-admission' AND key=?1",
            [retry.trigger.correlation()],
            |row| row.get(0),
        )
        .unwrap();
    assert_eq!(receipts, 1);
    let (confirmed, state) = store.scheduled_delivery(binding, retry).unwrap().unwrap();
    assert_eq!(confirmed, saved);
    assert_eq!(state, DeliveryState::Finished);
    root.record_dispatch(retry, Ok(state), later).unwrap();
    assert_eq!(root.dispatches("", 10).unwrap(), []);
}

#[test]
fn pinned_targets_reconcile_lost_acknowledgements_and_coalesce_after_reopen() {
    for target in [
        SessionTarget::ThisSession,
        SessionTarget::NewOnce,
        SessionTarget::New,
    ] {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("scheduler.sqlite3");
        let source = context();
        let root = SchedulerStore::open(&path).unwrap();
        let created = schedule(&root, &source, target);
        if target != SessionTarget::ThisSession {
            assert!(
                !root
                    .target_deleted(&source.binding.session_id, Minute(0).now())
                    .unwrap()
            );
        }
        drop(root);
        let first = race_first_claim(&path);
        assert_eq!(first.context, source);
        assert_eq!(first.target, created.target);
        assert_eq!(first.trigger.schedule_id, created.id);
        assert_eq!(first.trigger.occurrence_utc, Minute(1).now());
        let SchedulePayload::Workflow { pinned, .. } = &first.payload else {
            panic!("expected a persisted Workflow");
        };
        assert_eq!(**pinned, pin());
        let encoded = serde_json::to_string(pinned).unwrap();
        assert!(!encoded.contains(source.binding.session_id.as_str()));
        assert!(!encoded.contains(source.binding.node_id.as_str()));
        assert!(!encoded.contains(source.binding.conversation_id.as_str()));
        let first_binding = if target == SessionTarget::ThisSession {
            source.binding.clone()
        } else {
            assert_ne!(first.target_session_id, source.binding.session_id);
            binding(first.target_session_id.clone())
        };
        if target != SessionTarget::New {
            assert_eq!(created.target.session_id(), Some(&first_binding.session_id));
        }
        lose_ack_and_recover(&path, &first_binding, &first, 1);
        let root = SchedulerStore::open(&path).unwrap();
        let second = root.claim_due(Minute(5).now(), || false).unwrap().unwrap();
        assert_eq!(second.trigger.occurrence_utc, Minute(5).now());
        assert_eq!(second.context, source);
        assert_eq!(second.payload, first.payload);
        drop(root);
        let second_binding = if target == SessionTarget::New {
            assert_ne!(second.target_session_id, first.target_session_id);
            binding(second.target_session_id.clone())
        } else {
            assert_eq!(second.target_session_id, first.target_session_id);
            first_binding
        };
        lose_ack_and_recover(&path, &second_binding, &second, 5);
    }
}

fn install_prior_manifest(path: &Path) {
    let db = rusqlite::Connection::open(path).unwrap();
    let mut manifest = json!(pin());
    manifest["compiler_contract"] = json!(5);
    manifest["limits"]
        .as_object_mut()
        .unwrap()
        .remove("timeout_seconds");
    manifest["limits"]["timeout_ms"] = json!(1000);
    let reference =
        ScheduleContentRef::publish(&db, "workflow", &serde_json::to_vec(&manifest).unwrap())
            .unwrap();
    let text = serde_json::to_string(&reference).unwrap();
    db.execute(
        "UPDATE definitions SET record=json_set(record,'$.payload.pinned.manifest',json(?1))",
        [&text],
    )
    .unwrap();
    db.execute(
        "UPDATE dispatches SET claim=json_set(claim,'$.payload.pinned.manifest',json(?1))",
        [&text],
    )
    .unwrap();
}

#[test]
fn prior_workflow_does_not_starve_later_occurrences_or_dispatch_recovery() {
    for dispatched in [false, true] {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("scheduler.sqlite3");
        let store = SchedulerStore::open(&path).unwrap();
        let source = context();
        let old = schedule(&store, &source, SessionTarget::ThisSession);
        if dispatched {
            store.claim_due(Minute(1).now(), || false).unwrap().unwrap();
        }
        install_prior_manifest(&path);
        let later = applied(
            store
                .command(
                    &source,
                    &create("later", SessionTarget::ThisSession),
                    &Minute(1),
                    &CONTROL,
                    None,
                    None,
                )
                .unwrap(),
        );
        drop(store);
        let reopened = SchedulerStore::open(&path).unwrap();
        let changes = reopened.catalog_changed().subscribe();
        if dispatched {
            assert_eq!(reopened.dispatches("", 1).unwrap(), []);
        } else {
            assert!(
                reopened
                    .claim_due(Minute(2).now(), || false)
                    .unwrap()
                    .is_none()
            );
        }
        assert!(changes.has_changed().unwrap());
        let paused = reopened.get(&old.id).unwrap().unwrap();
        assert_eq!(paused.status, ScheduleStatus::Paused);
        assert!(
            paused
                .last_error
                .unwrap()
                .message
                .contains("Unsupported scheduled Workflow")
        );
        assert!(!reopened.has_dispatches().unwrap());
        assert_eq!(
            reopened
                .claim_due(Minute(2).now(), || false)
                .unwrap()
                .unwrap()
                .trigger
                .schedule_id,
            later.id
        );
    }
}

#[test]
fn retiring_a_prior_dispatch_keeps_a_replacement_pin_active() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("scheduler.sqlite3");
    let store = SchedulerStore::open(&path).unwrap();
    let source = context();
    let old = schedule(&store, &source, SessionTarget::ThisSession);
    store.claim_due(Minute(1).now(), || false).unwrap().unwrap();
    install_prior_manifest(&path);
    let current = store.get(&old.id).unwrap().unwrap();
    let repin = edit("repin", &current, json!({"workflow_id":"review"}));
    applied(
        store
            .command(&source, &repin, &Minute(1), &CONTROL, Some(&pin()), None)
            .unwrap(),
    );
    let changes = store.catalog_changed().subscribe();
    assert_eq!(store.dispatches("", 1).unwrap(), []);
    assert!(!changes.has_changed().unwrap());
    assert!(!store.has_dispatches().unwrap());
    let active = store.get(&old.id).unwrap().unwrap();
    assert_eq!(active.status, ScheduleStatus::Active);
    assert_eq!(active.last_error, None);
    let next = store.claim_due(Minute(2).now(), || false).unwrap().unwrap();
    assert_eq!(next.trigger.schedule_id, old.id);
    assert!(matches!(next.payload, SchedulePayload::Workflow {pinned,..} if *pinned==pin()));
}
