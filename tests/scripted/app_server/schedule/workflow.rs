use super::*;
use crate::runtime::workflow::scheduled::lifecycle::*;
use rustx_transcript::runtime::workflow::scheduled::lifecycle::ScheduledWorkflowStartId;

async fn finished(
    f: &Fixture,
    runtime: &crate::runtime::driver::SessionDriver,
    id: &ScheduledWorkflowStartId,
) -> ScheduledWorkflowRecovery {
    loop {
        let done = runtime.settlement_signal().notified();
        tokio::pin!(done);
        done.as_mut().enable();
        let view = f
            .manager
            .scheduled_workflow_recovery(
                &f.sessions[0].id,
                &f.sessions[0].active_node,
                id.clone(),
                0,
                100,
            )
            .await
            .unwrap()
            .unwrap();
        if matches!(view.start.state, ScheduledWorkflowState::Settled { .. }) {
            return view;
        }
        done.await;
    }
}
async fn apply(f: &Fixture, command_id: &str, mutation: ScheduleMutation) -> ScheduleValue {
    let session = &f.sessions[0];
    let result = f
        .manager
        .schedule_command(
            &session.id,
            &session.active_node,
            ScheduleCommand {
                command_id: command_id.into(),
                mutation,
            },
        )
        .await
        .unwrap();
    let ScheduleCommandResult::Applied { receipt } = result else {
        panic!("{result:?}")
    };
    *receipt
}

fn once(f: &Fixture, seconds: i64) -> String {
    let at = f.manager.schedule_clock.now() + Duration::seconds(seconds);
    format!(
        "DTSTART:{}\nRRULE:FREQ=DAILY;COUNT=1",
        at.format("%Y%m%dT%H%M%SZ")
    )
}

fn workflow_create(f: &Fixture) -> ScheduleCreate {
    ScheduleCreate {
        title: "Native scheduled run".into(),
        rrule: once(f, 60),
        target: SessionTarget::ThisSession,
        prompt: None,
        workflow_id: Some(
            rustx_transcript::runtime::workflow::WorkflowId::parse("scheduled").unwrap(),
        ),
        workflow_arguments: None,
    }
}

fn update(value: &ScheduleValue) -> ScheduleEdit {
    ScheduleEdit {
        id: value.id.clone(),
        revision: value.revision,
        action: ScheduleAction::Update,
        title: None,
        rrule: None,
        target: None,
        active: None,
        prompt: None,
        workflow_id: None,
        workflow_arguments: None,
    }
}

fn due(f: &Fixture, value: &ScheduleValue) -> ScheduleOperation {
    let claim = f
        .manager
        .scheduler
        .claim_due(f.manager.schedule_clock.now(), || false)
        .unwrap()
        .unwrap();
    assert_eq!(claim.trigger.schedule_id, value.id);
    assert_eq!(claim.trigger.admission_revision, value.revision);
    ScheduleOperation::Admit {
        claim: Box::new(claim),
    }
}

async fn scheduled(f: &Fixture) -> ScheduleValue {
    apply(
        f,
        "native-workflow",
        ScheduleMutation::Create(workflow_create(f)),
    )
    .await
}
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn scheduler85_native_runtime_executes_pure_workflow_once_without_an_attempt() {
    bounded(async {
        let mut f = Fixture::with_session_count(None, 1).await;
        f.install_scheduled_workflow("Native execution");
        let clock = Arc::new(Clock(Mutex::new(DateTime::UNIX_EPOCH)));
        f.manager.schedule_clock = clock.clone();
        let resident = f.load(0).await.unwrap().unwrap();
        let runtime = resident.inspect_runtime().unwrap();
        let gate = Arc::new(crate::runtime::driver::Gate::default());
        let release = gate.arm_scoped();
        runtime.install_scheduled_settlement_gate(gate.clone());
        let created = scheduled(&f).await;
        clock.add(60);
        let session = &f.sessions[0];
        let operation = due(&f, &created);
        let admit = || {
            f.manager
                .schedule_operation(&session.id, &session.active_node, operation.clone())
        };
        let ScheduleOperationResult::Admission(ScheduleAdmission::WorkflowAdmitted {
            receipt: original,
            start,
        }) = admit().await.unwrap()
        else {
            panic!("native target admission")
        };
        tokio::task::spawn_blocking(move || gate.wait_entered())
            .await
            .unwrap();
        let before_settlement = admit().await.unwrap();
        assert!(matches!(
            before_settlement,
            ScheduleOperationResult::Admission(ScheduleAdmission::Confirmed { receipt })
                if receipt == original
        ));

        clock.add(1);
        drop(release);
        let view = finished(&f, &runtime, &start.id).await;
        let after_settlement = admit().await.unwrap();
        assert!(
            matches!(
                &after_settlement,
                ScheduleOperationResult::Admission(ScheduleAdmission::Confirmed { receipt })
                    if receipt == &original
            ),
            "stale admission after settlement returned {after_settlement:?}"
        );
        assert!(matches!(
            view.start.state,
            ScheduledWorkflowState::Settled {
                outcome: ScheduledWorkflowOutcome::Completed,
                settled_at,
            } if settled_at == clock.now()
        ));
        assert_eq!(
            view.result,
            Some(serde_json::json!({"answer":"native durable return"}))
        );
        assert!(!view.capacity_blocked && !view.deletion_blocked);
        let store = runtime.tool_runtime().durable_store();
        let events = store.read_events(None, 256).unwrap().events;
        assert_eq!(
            events
                .iter()
                .filter(|event| matches!(
                    &event.event,
                    RuntimeEvent::WorkflowStarted { run_id, tool_call_id: None, .. }
                        if run_id == &start.run_id
                ))
                .count(),
            1
        );
        assert!(
            events
                .iter()
                .all(|event| !matches!(event.event, RuntimeEvent::AttemptStarted { .. }))
        );
        assert_eq!(
            store.load_pending().unwrap(),
            [] as [rustx_session::PendingInboundItem; 0]
        );
        f.close().await;
    })
    .await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn scheduler85_review_metadata_preserves_v1_after_v2_composition_and_on_cold_targets() {
    bounded(async {
        for cold in [false, true] {
            let f = Fixture::with_session_count(None, 1).await;
            f.install_scheduled_workflow("Version one");
            let resident = f.load(0).await.unwrap().unwrap();
            let created = scheduled(&f).await;
            let session = f.sessions[0].clone();
            let original = f
                .manager
                .schedule_get(&session.id, &session.active_node, created.id.clone())
                .await
                .unwrap()
                .unwrap();
            drop(resident);
            let conversation = f.id(0).await;
            f.manager.unload(&conversation).await.unwrap();
            let path = f.workspaces[0].join(".agents/workflows/scheduled.yaml");
            let mut document: serde_json::Value =
                serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
            document["block"]["input"]["properties"]["answer"]["default"] =
                serde_json::json!("Version two output");
            std::fs::write(&path, serde_json::to_vec_pretty(&document).unwrap()).unwrap();
            let resident = f.load(0).await.unwrap().unwrap();
            f.manager
                .reconcile_configuration(
                    &crate::local_runtime::configuration::settings::SourceTarget::Workspace {
                        directory: f.workspaces[0].clone(),
                    },
                )
                .await
                .unwrap();
            super::super::configuration::applied(&f, 0).await;
            let second = apply(
                &f,
                "prepare-v2-probe",
                ScheduleMutation::Create(workflow_create(&f)),
            )
            .await;
            let v2 = f
                .manager
                .schedule_get(&session.id, &session.active_node, second.id)
                .await
                .unwrap()
                .unwrap();
            assert!(original.pinned_workflow_version.is_some());
            assert_ne!(
                original.pinned_workflow_version, v2.pinned_workflow_version,
                "the resident runtime has composed the new Workflow contract"
            );
            if cold {
                drop(resident);
                f.manager.unload(&conversation).await.unwrap();
            }
            let compositions = f
                .manager
                .probe(&conversation)
                .compositions
                .load(Ordering::SeqCst);
            let mut current = created;
            for (index, rrule) in [None, Some(once(&f, 3600))].into_iter().enumerate() {
                current = apply(
                    &f,
                    &format!("metadata-only-{index}"),
                    ScheduleMutation::Edit(ScheduleEdit {
                        title: Some(format!("Version one task {index}")),
                        rrule,
                        ..update(&current)
                    }),
                )
                .await;
                let after = f
                    .manager
                    .schedule_get(&session.id, &session.active_node, current.id.clone())
                    .await
                    .unwrap()
                    .unwrap();
                assert_eq!(after.target, original.target);
                assert_eq!(
                    after.pinned_workflow_version, original.pinned_workflow_version,
                    "name and timing changes retain the complete V1 descriptor"
                );
                assert_eq!(after.title, format!("Version one task {index}"));
            }
            let retargeted = apply(
                &f,
                "target-only",
                ScheduleMutation::Edit(ScheduleEdit {
                    target: Some(SessionTarget::NewOnce),
                    ..update(&current)
                }),
            )
            .await;
            assert!(matches!(retargeted.target, ScheduleTarget::NewOnce { .. }));
            assert_eq!(
                retargeted.pinned_workflow_version,
                original.pinned_workflow_version
            );
            assert_eq!(retargeted.workflow_arguments, original.workflow_arguments);
            let edited = apply(
                &f,
                "arguments-only",
                ScheduleMutation::Edit(ScheduleEdit {
                    workflow_arguments: Some(serde_json::json!({"answer":"edited"})),
                    ..update(&retargeted)
                }),
            )
            .await;
            assert_eq!(
                edited.workflow_arguments,
                Some(serde_json::json!({"answer":"edited"}))
            );
            assert_eq!(edited.target, retargeted.target);
            assert_eq!(
                edited.pinned_workflow_version,
                original.pinned_workflow_version
            );
            assert_eq!(
                f.manager
                    .probe(&conversation)
                    .compositions
                    .load(Ordering::SeqCst),
                compositions,
                "metadata and arguments use the stored pin without composing execution"
            );
            if !cold {
                let repinned = apply(
                    &f,
                    "explicit-repin",
                    ScheduleMutation::Edit(ScheduleEdit {
                        workflow_id: original.workflow_id.clone(),
                        ..update(&edited)
                    }),
                )
                .await;
                assert_eq!(repinned.pinned_workflow_version, v2.pinned_workflow_version);
                assert_eq!(repinned.workflow_arguments, Some(serde_json::json!({})));
            }
            f.close().await;
        }
    })
    .await;
}
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn scheduler85_cold_recovery_reads_and_cancellation_do_not_activate_or_refire() {
    bounded(async {
        let mut f = Fixture::with_session_count(None, 1).await;
        f.install_scheduled_workflow("Cold native execution");
        let clock = Clock::new();
        f.manager.schedule_clock = clock.clone();
        let resident = f.load(0).await.unwrap().unwrap();
        let created = scheduled(&f).await;
        drop(resident);
        let conversation = f.id(0).await;
        f.manager.unload(&conversation).await.unwrap();
        let composed = f
            .manager
            .probe(&conversation)
            .compositions
            .load(Ordering::SeqCst);
        clock.add(60);
        let operation = due(&f, &created);
        let ScheduleOperationResult::Admission(ScheduleAdmission::WorkflowAdmitted {
            start, ..
        }) = f
            .manager
            .schedule_operation(
                &f.sessions[0].id,
                &f.sessions[0].active_node,
                operation.clone(),
            )
            .await
            .unwrap()
        else {
            panic!("cold Workflow acceptance")
        };
        let before = f
            .manager
            .scheduled_workflow_recovery(
                &f.sessions[0].id,
                &f.sessions[0].active_node,
                start.id.clone(),
                0,
                100,
            )
            .await
            .unwrap()
            .unwrap();
        assert!(matches!(
            before.start.state,
            ScheduledWorkflowState::Accepted { .. }
        ));
        let cancelled = f
            .manager
            .cancel_scheduled_workflow(
                &f.sessions[0].id,
                &f.sessions[0].active_node,
                start.id.clone(),
            )
            .await
            .unwrap()
            .unwrap();
        assert!(matches!(
            cancelled.start.state,
            ScheduledWorkflowState::Settled {
                outcome: ScheduledWorkflowOutcome::Cancelled,
                ..
            }
        ));
        let repeated = f
            .manager
            .reconcile_scheduled_workflow(
                &f.sessions[0].id,
                &f.sessions[0].active_node,
                start.id.clone(),
                0,
                100,
            )
            .await
            .unwrap()
            .unwrap();
        assert_eq!(repeated.start, cancelled.start);
        assert_eq!(
            f.manager
                .probe(&conversation)
                .compositions
                .load(Ordering::SeqCst),
            composed
        );
        assert!(matches!(
            f.manager
                .schedule_operation(&f.sessions[0].id, &f.sessions[0].active_node, operation)
                .await
                .unwrap(),
            ScheduleOperationResult::Admission(ScheduleAdmission::Confirmed { .. })
        ));
        f.close().await;
    })
    .await;
}

fn review_definition(timeout: u64) -> serde_json::Value {
    serde_json::json!({"description":"Native Scheduled Review","timeout_seconds":timeout,"block":{"input":{"type":"object","properties":{},"additionalProperties":false},"nodes": {"workflow_start":{"type":"start"},"human":{"type":"review","content":[{"type":"literal","value":"Approve?"}],"actions":[{"id":"approve","title":"Approve"}],"timeout_seconds":3600},"done":{"type":"return","outputs":[{"variable":"action","value_selector":["human","action"]},{"variable":"content","value_selector":["human","content"]}]}},"edges": [{"from":"workflow_start","to":"human"},{"from":"human","to":"done","port":"approve"},{"from":"human","to":"done","port":"timeout"}],}})
}
async fn scheduled_review(mode: u8) {
    bounded(async {
        let mut f=Fixture::with_session_count(None,1).await;
        f.install_scheduled_workflow_definition(&review_definition(if mode==2 {1} else {30}));
        let clock=Clock::new();f.manager.schedule_clock=clock.clone();
        let resident=f.load(0).await.unwrap().unwrap();let runtime=resident.inspect_runtime().unwrap();
        let owner=runtime.interaction_test_owner();owner.set_provider_available(true);
        let published=owner.pending_published.notified();
        tokio::pin!(published);published.as_mut().enable();
        let created=scheduled(&f).await;clock.add(60);
        let ScheduleOperationResult::Admission(ScheduleAdmission::WorkflowAdmitted{start,..})=f.manager.schedule_operation(&f.sessions[0].id,&f.sessions[0].active_node,due(&f,&created)).await.unwrap() else {panic!("Scheduled Review admission")};
        published.await;let request=owner.pending_snapshot().into_iter().next().expect("native pending Review");
        assert!(matches!(&request.execution,rustx_events::runtime::interaction::InteractionExecution::Scheduled{run} if run==&start.run_id));
        assert!(request.id.as_str().starts_with(&format!("scheduled:{}:",start.id)));
        assert!(!runtime.is_quiescent());
        if mode==0 {
            let rustx_events::runtime::interaction::InteractionKind::Review{review,..}=&request.kind else {panic!("native Review")};
            owner.respond_async(&request.id,rustx_events::runtime::interaction::InteractionResponse::Review{response:review.choose(0)}).await.unwrap();
        } else if mode==1 {
            let cancelled=f.manager.cancel_scheduled_workflow(&f.sessions[0].id,&f.sessions[0].active_node,start.id.clone()).await.unwrap().unwrap();
            assert!(cancelled.start.cancellation_requested_at.is_some());
        }
        let view=finished(&f,&runtime,&start.id).await;
        let ScheduledWorkflowState::Settled{outcome,..}=view.start.state else {panic!("native physical settlement")};
        match mode {0=>assert_eq!(outcome,ScheduledWorkflowOutcome::Completed),1=>assert_eq!(outcome,ScheduledWorkflowOutcome::Cancelled),_=>assert_eq!(outcome,ScheduledWorkflowOutcome::TimedOut)}
        assert_eq!(view.effects.len(),1);assert!(view.effects[0].physical_settlement_proven);
        assert_eq!(owner.pending_snapshot(), [] as [rustx_events::runtime::interaction::InteractionRequest; 0]);
        assert!(events(&runtime).iter().all(|event|!matches!(event,RuntimeEvent::AttemptStarted{..})));
        f.close().await;
    }).await;
}
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn scheduler85_scheduled_review_has_native_identity_and_committed_return() {
    scheduled_review(0).await;
}
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn scheduler85_live_scheduled_cancel_closes_review_before_releasing_ownership() {
    scheduled_review(1).await;
}
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn scheduler85_total_deadline_settles_scheduled_review_without_an_attempt() {
    scheduled_review(2).await;
}

async fn reopened_workflow(claim_before_reopen: bool) {
    bounded(async {
        let mut f = Fixture::with_session_count(None, 1).await;
        f.install_scheduled_workflow("Before interruption");
        let clock = Clock::new();
        f.manager.schedule_clock = clock.clone();
        let resident = f.load(0).await.unwrap().unwrap();
        let created = scheduled(&f).await;
        drop(resident);
        let conversation = f.id(0).await;
        f.manager.unload(&conversation).await.unwrap();
        clock.add(60);
        let ScheduleOperationResult::Admission(ScheduleAdmission::WorkflowAdmitted {
            start, ..
        }) = f
            .manager
            .schedule_operation(
                &f.sessions[0].id,
                &f.sessions[0].active_node,
                due(&f, &created),
            )
            .await
            .unwrap()
        else {
            panic!("cold acceptance")
        };
        if claim_before_reopen {
            let access = f
                .manager
                .sessions
                .acquire_session(&f.sessions[0].id, None)
                .await
                .unwrap();
            let controller = f
                .manager
                .sessions
                .catalog
                .lock()
                .await
                .controller()
                .unwrap();
            let store = rustx_session::Session::recover_existing(
                conversation.clone(),
                &access.database_path,
                std::sync::Arc::new(
                    crate::runtime::local_storage::ConversationAccess::existing_for_controller(
                        controller.clone(),
                        &access.allocation_path,
                    )
                    .unwrap(),
                ),
            )
            .unwrap();
            let accepted = store.scheduled_workflow_get(&start.id).unwrap().unwrap();
            let claim = store
                .scheduled_workflow_claim(
                    &start.id,
                    accepted.contract.as_ref().unwrap(),
                    "interrupted-native-owner",
                    clock.now(),
                )
                .unwrap()
                .unwrap();
            drop(claim);
            drop(store);
            drop(access);
        } else {
            let mut changed = review_definition(30);
            changed["description"] = serde_json::json!("Changed after acceptance");
            f.install_scheduled_workflow_definition(&changed);
            f.manager
                .reconcile_configuration(
                    &crate::local_runtime::configuration::settings::SourceTarget::Workspace {
                        directory: f.workspaces[0].clone(),
                    },
                )
                .await
                .unwrap();
            *f.manager.applications.lock() =
                crate::local_runtime::configuration::application::ApplicationState::default();
            f.manager
                .sessions
                .configuration_bindings
                .lock()
                .unwrap()
                .remove(&f.sessions[0].id);
        }
        let resident = f.load(0).await.unwrap().unwrap();
        let runtime = resident.inspect_runtime().unwrap();
        let view = finished(&f, &runtime, &start.id).await;
        assert_eq!(
            matches!(
                view.start.state,
                ScheduledWorkflowState::Settled {
                    outcome: ScheduledWorkflowOutcome::OutcomeUnknown { .. },
                    ..
                }
            ),
            claim_before_reopen
        );
        if !claim_before_reopen {
            assert!(
                matches!(
                    view.start.state,
                    ScheduledWorkflowState::Settled {
                        outcome: ScheduledWorkflowOutcome::RejectedBeforeStart { .. },
                        ..
                    }
                ),
                "{:?}",
                view.start.state
            );
        }
        assert_eq!(
            view.effects,
            [] as [crate::runtime::workflow::scheduled::lifecycle::ScheduledWorkflowEffect; 0]
        );
        assert!(!view.capacity_blocked && !view.deletion_blocked);
        assert!(events(&runtime).iter().all(|event| !matches!(
            event,
            RuntimeEvent::AttemptStarted { .. } | RuntimeEvent::WorkflowStarted { .. }
        )));
        f.close().await;
    })
    .await;
}
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn scheduler85_reopened_claim_retires_without_executing_the_graph() {
    reopened_workflow(true).await;
}
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn scheduler85_changed_accepted_program_is_durably_rejected_before_execution() {
    reopened_workflow(false).await;
}

async fn scheduled_native_effect(kind: ScheduledEffectKind) {
    bounded(async {
        let mut f=Fixture::with_session_count(if kind==ScheduledEffectKind::Agent {Some("review")} else {None},1).await;
        f.gates[0].release();
        let empty=serde_json::json!({"type":"object","properties":{},"additionalProperties":false});
        let part = format!("{}\"🦀\n", "t".repeat(4096));
        let input = if kind == ScheduledEffectKind::Agent {
            serde_json::json!({"type":"object","properties":{"part":{"type":"string","default":part}},"additionalProperties":false})
        } else {
            empty.clone()
        };
        let (node,_)=match kind {
            ScheduledEffectKind::Tool=>(serde_json::json!({"type":"tool","selector":{"origin":"builtin","name":"read"},"arguments":{"type":"literal","value":{"path":"rustx.toml"}},"result":{"type":"text"}}),serde_json::json!({"type":"string"})),
            ScheduledEffectKind::Model=>(serde_json::json!({"type":"model","model":{"mode":"session"},"messages":[{"role":"system","content":[{"type":"literal","value":"Return done"}]},{"role":"user","content":[{"type":"literal","value":"Go."}]}],"output":{"type":"text"}}),serde_json::json!({"type":"string"})),
            ScheduledEffectKind::Agent=>(serde_json::json!({"type":"agent","profile":"reviewer","task":vec![serde_json::json!({"type":"reference","path":["args","part"]}); 9],"output":{"type":"json_schema","schema":empty}}),empty.clone()),
            ScheduledEffectKind::Review=>unreachable!("Review has dedicated response/cancel/deadline tests"),
        };
        let returned=if kind==ScheduledEffectKind::Agent {serde_json::json!([])} else {serde_json::json!([{"variable":"value","value_selector":["work","text"]}])};
        f.install_scheduled_workflow_definition(&serde_json::json!({"description":"Native scheduled effect","block":{"input":input,"nodes": {"workflow_start":{"type":"start"},"work":node,"done":{"type":"return","outputs":returned}},"edges": [{"from":"workflow_start","to":"work"},{"from":"work","to":"done"}],}}));
        if kind==ScheduledEffectKind::Agent {
            let path=f.workspaces[0].join(".agents/agents/reviewer.md");std::fs::create_dir_all(path.parent().unwrap()).unwrap();std::fs::write(path,"---\ndescription: Review\ncapabilities: []\n---\n\nReturn the Workflow output\n").unwrap();
        }
        let mut execution=if kind==ScheduledEffectKind::Tool {Some(f.start_execution(0).await)} else {None};
        let clock=Clock::new();f.manager.schedule_clock=clock.clone();let resident=f.load(0).await.unwrap().unwrap();let runtime=resident.inspect_runtime().unwrap();let created=scheduled(&f).await;clock.add(60);
        let ScheduleOperationResult::Admission(ScheduleAdmission::WorkflowAdmitted{start,..})=f.manager.schedule_operation(&f.sessions[0].id,&f.sessions[0].active_node,due(&f,&created)).await.unwrap() else {panic!("native effect acceptance")};
        let view=finished(&f,&runtime,&start.id).await;assert!(matches!(view.start.state,ScheduledWorkflowState::Settled{outcome:ScheduledWorkflowOutcome::Completed,..}),"{:?}",view.start.state);
        assert_eq!(view.effects.len(),1);assert_eq!(view.effects[0].kind,kind);assert!(view.effects[0].physical_settlement_proven);
        match (kind,&view.effects[0].owner) {(ScheduledEffectKind::Tool,ScheduledEffectOwner::Tool{..})|(ScheduledEffectKind::Model,ScheduledEffectOwner::Model{..})|(ScheduledEffectKind::Agent,ScheduledEffectOwner::Agent{..})=>{},_=>panic!("missing exact native effect owner")}
        match kind {ScheduledEffectKind::Tool=>assert!(view.result.unwrap()["value"].as_str().unwrap().contains("RESIDENCY_SESSION")),ScheduledEffectKind::Model=>assert_eq!(view.result,Some(serde_json::json!({"value":"done"}))),ScheduledEffectKind::Agent=>assert_eq!(view.result,Some(serde_json::json!({}))),ScheduledEffectKind::Review=>unreachable!()}
        assert!(events(&runtime).iter().all(|event|!matches!(event,RuntimeEvent::AttemptStarted{..})));
        if kind == ScheduledEffectKind::Agent {
            let request: serde_json::Value = serde_json::from_str(&f.provider.request_body(0)).unwrap();
            let expected = part.repeat(9);
            let actual = request["messages"].as_array().unwrap().iter()
                .filter(|message| message["role"] == "user")
                .find_map(|message| {
                    let content = &message["content"];
                    content.as_str().or_else(|| content.as_array()?.iter().find_map(|item| item["text"].as_str()))
                }).expect("scheduled child received task text");
            assert_eq!(actual, expected, "the reviewer has no Read tool");
        }
        f.close().await;
        if let Some(execution)=execution.as_mut() {assert!(execution.wait().await.unwrap().success());}
    }).await;
}
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn scheduler85_scheduled_tool_uses_native_invocation_and_physical_settlement() {
    scheduled_native_effect(ScheduledEffectKind::Tool).await;
}
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn scheduler85_scheduled_model_uses_auxiliary_owner_without_a_root_attempt() {
    scheduled_native_effect(ScheduledEffectKind::Model).await;
}
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn scheduler85_scheduled_agent_uses_native_child_owner_without_a_root_attempt() {
    scheduled_native_effect(ScheduledEffectKind::Agent).await;
}

use sha2::Digest as _;
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn scheduler85_review_invalid_workflow_does_not_fence_valid_commands_or_admission() {
    bounded(async {
        for denied in [false, true] {
            let mut f = Fixture::with_session_count(None, 1).await;
            f.install_scheduled_workflow("Validation refusal");
            if denied {
                std::fs::remove_file(f.workspaces[0].join(".agents/workflows/scheduled.yaml"))
                    .unwrap();
            }
            let clock = Clock::new();
            f.manager.schedule_clock = clock.clone();
            let _resident = f.load(0).await.unwrap().unwrap();
            let session = &f.sessions[0];
            let invalid = f
                .manager
                .schedule_command(
                    &session.id,
                    &session.active_node,
                    ScheduleCommand {
                        command_id: "invalid-workflow".into(),
                        mutation: ScheduleMutation::Create(ScheduleCreate {
                            workflow_arguments: Some(serde_json::json!({"extra":true})),
                            ..workflow_create(&f)
                        }),
                    },
                )
                .await;
            assert!(
                matches!(invalid, Ok(ScheduleCommandResult::Invalid { .. })),
                "{invalid:?}"
            );
            if !denied {
                let created = scheduled(&f).await;
                let invalid_update = f
                    .manager
                    .schedule_command(
                        &session.id,
                        &session.active_node,
                        ScheduleCommand {
                            command_id: "invalid-update".into(),
                            mutation: ScheduleMutation::Edit(ScheduleEdit {
                                workflow_arguments: Some(serde_json::json!({"extra":true})),
                                ..update(&created)
                            }),
                        },
                    )
                    .await
                    .unwrap();
                assert!(matches!(
                    invalid_update,
                    ScheduleCommandResult::Invalid { .. }
                ));
            }
            assert_eq!(
                f.manager.diagnostics().schedule_write_fenced,
                [] as [crate::runtime::identity::ConversationId; 0]
            );
            let valid = apply(
                &f,
                "valid-after-refusal",
                ScheduleMutation::Create(ScheduleCreate {
                    title: "Check".into(),
                    rrule: once(&f, 30),
                    target: SessionTarget::ThisSession,
                    prompt: Some("check result".into()),
                    workflow_id: None,
                    workflow_arguments: None,
                }),
            )
            .await;
            clock.add(30);
            assert!(matches!(
                f.manager
                    .schedule_operation(&session.id, &session.active_node, due(&f, &valid))
                    .await
                    .unwrap(),
                ScheduleOperationResult::Admission(ScheduleAdmission::Admitted { .. })
            ));
            f.close().await;
        }
    })
    .await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn scheduler85_review_reconcile_preserves_live_completed_return_and_digest() {
    bounded(async {
        let mut f = Fixture::with_session_count(None, 1).await;
        f.install_scheduled_workflow("Live owner publication");
        let clock = Clock::new();
        f.manager.schedule_clock = clock.clone();
        let resident = f.load(0).await.unwrap().unwrap();
        let runtime = resident.inspect_runtime().unwrap();
        let gate = Arc::new(crate::runtime::driver::Gate::default());
        let release = gate.arm_scoped();
        runtime.install_scheduled_settlement_gate(gate.clone());
        let created = scheduled(&f).await;
        clock.add(60);
        let ScheduleOperationResult::Admission(ScheduleAdmission::WorkflowAdmitted {
            start, ..
        }) = f
            .manager
            .schedule_operation(
                &f.sessions[0].id,
                &f.sessions[0].active_node,
                due(&f, &created),
            )
            .await
            .unwrap()
        else {
            panic!("native admission")
        };
        tokio::task::spawn_blocking(move || gate.wait_entered())
            .await
            .unwrap();
        let before = f
            .manager
            .reconcile_scheduled_workflow(
                &f.sessions[0].id,
                &f.sessions[0].active_node,
                start.id.clone(),
                0,
                100,
            )
            .await
            .unwrap()
            .unwrap();
        let still_claimed = matches!(before.start.state, ScheduledWorkflowState::Claimed { .. });
        drop(release);
        let result = finished(&f, &runtime, &start.id).await;
        assert!(
            still_claimed,
            "reconcile settled a registered live owner: {:?}",
            before.start.state
        );
        assert!(matches!(
            result.start.state,
            ScheduledWorkflowState::Settled {
                outcome: ScheduledWorkflowOutcome::Completed,
                ..
            }
        ));
        let expected = serde_json::json!({"answer":"native durable return"});
        assert_eq!(result.result, Some(expected.clone()));
        assert_eq!(
            result.start.result_digest.as_deref(),
            Some(
                format!(
                    "{:x}",
                    sha2::Sha256::digest(serde_json::to_vec(&expected).unwrap())
                )
                .as_str()
            )
        );
        f.close().await;
    })
    .await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_scheduler_cold_start_recovers_the_configuration_application() {
    bounded(async {
        use crate::local_runtime::configuration::application::UnitApplication;
        use crate::local_runtime::configuration::settings::{SourceMutation, SourceTarget};
        let mut f = Fixture::with_session_count(None, 1).await;
        f.install_scheduled_workflow("Cold configuration owner");
        let clock = Clock::new();
        f.manager.schedule_clock = clock.clone();
        let id = f.sessions[0].id.clone();
        let resident = f.load(0).await.unwrap().unwrap();
        scheduled(&f).await;
        let runtime = f.manager.configuration_runtime(&id).unwrap();
        runtime.fail_next_configuration_record();
        let source = f
            .manager
            .source_settings(&SourceTarget::User)
            .await
            .unwrap();
        let mut changed = f.manager.configuration_changes();
        f.manager
            .write_source_settings(
                &SourceTarget::User,
                source.global_guidance.unwrap().revision,
                SourceMutation::GlobalGuidance {
                    document: "published, not recorded".into(),
                },
            )
            .await
            .unwrap();
        let uncertain = |f: &Fixture| {
            f.manager
                .configuration_application(&id)
                .is_some_and(|view| {
                    view.units
                        .values()
                        .any(|unit| matches!(unit, UnitApplication::Uncertain { .. }))
                })
        };
        while !uncertain(&f) {
            changed.changed().await.unwrap();
        }
        while !f.manager.applications.lock().worker_idle() {
            tokio::task::yield_now().await;
        }
        drop((resident, runtime));
        let conversation = f.id(0).await;
        let _ = f.manager.unload(&conversation).await;
        assert!(uncertain(&f), "the unloaded allocation stays uncertain");
        changed.mark_unchanged();
        clock.add(60);
        let driver = {
            let manager = f.manager.clone();
            tokio::spawn(async move { manager.run_schedule_driver().await })
        };
        changed.changed().await.unwrap();
        let replacement = f.manager.configuration_runtime(&id).unwrap();
        assert!(replacement.durability_failure().is_none());
        assert!(
            !uncertain(&f),
            "{:?}",
            f.manager.configuration_application(&id)
        );
        let view = f.manager.configuration_application(&id).unwrap();
        assert!(*changed.borrow_and_update() >= view.version, "{view:?}");
        driver.abort();
        f.close().await;
    })
    .await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn scheduler85_prep_completes_before_the_claim_critical_section() {
    bounded(async {
        let mut f = Fixture::with_session_count(None, 1).await;
        f.install_scheduled_workflow("Prep-before-Claim");
        let clock = Clock::new();
        f.manager.schedule_clock = clock.clone();
        let resident = f.load(0).await.unwrap().unwrap();
        let runtime = resident.inspect_runtime().unwrap();
        let gate = Arc::new(crate::runtime::driver::Gate::default());
        let release = gate.arm_scoped();
        runtime.install_scheduled_prep_gate(gate.clone());
        let created = scheduled(&f).await;
        clock.add(60);
        let ScheduleOperationResult::Admission(ScheduleAdmission::WorkflowAdmitted {
            start, ..
        }) = f
            .manager
            .schedule_operation(
                &f.sessions[0].id,
                &f.sessions[0].active_node,
                due(&f, &created),
            )
            .await
            .unwrap()
        else {
            panic!("native admission")
        };
        tokio::task::spawn_blocking(move || gate.wait_entered())
            .await
            .unwrap();
        let before = f
            .manager
            .scheduled_workflow_recovery(
                &f.sessions[0].id,
                &f.sessions[0].active_node,
                start.id.clone(),
                0,
                100,
            )
            .await
            .unwrap()
            .unwrap();
        assert!(
            !matches!(
                before.start.state,
                ScheduledWorkflowState::Claimed { .. } | ScheduledWorkflowState::Settled { .. }
            ),
            "prep finished but no durable Claim exists yet: {:?}",
            before.start.state
        );
        drop(release);
        let result = finished(&f, &runtime, &start.id).await;
        assert!(matches!(
            result.start.state,
            ScheduledWorkflowState::Settled {
                outcome: ScheduledWorkflowOutcome::Completed,
                ..
            }
        ));
        f.close().await;
    })
    .await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn scheduled_write_requires_a_live_decision_when_review_is_invalid() {
    use rustx_events::runtime::interaction::{
        ApprovalDecision, InteractionExecution, InteractionKind, InteractionResponse,
    };

    bounded(async {
        for available in [false, true] {
            let mut f = Fixture::with_session_count(Some("scheduled_automatic"), 1).await;
            let destination = f.workspaces[0].join(".env.scheduled");
            let arguments = serde_json::json!({"path":".env.scheduled","content":"confirmed"});
            f.install_scheduled_workflow_definition(&serde_json::json!({
                "description":"Write a configuration file", "timeout_seconds":30,
                "block":{
                    "input":{"type":"object","properties":{},"additionalProperties":false},
                    "nodes":{
                        "start_run":{"type":"start"},
                        "persist":{"type":"tool","selector":{"origin":"builtin","name":"write"},"arguments":{"type":"literal","value":arguments},"result":{"type":"text"}},
                        "done":{"type":"return","outputs":[]}
                    },
                    "edges":[{"from":"start_run","to":"persist"},{"from":"persist","to":"done"}]
                }
            }));
            let mut execution = f.start_execution(0).await;
            let clock = Clock::new();
            f.manager.schedule_clock = clock.clone();
            let resident = f.load(0).await.unwrap().unwrap();
            let runtime = resident.inspect_runtime().unwrap();
            assert_eq!(runtime.approval_mode(), rustx_declarations::runtime::permission::mode::ExecutionPermissionMode::Automatic);
            let owner = runtime.interaction_test_owner();
            owner.set_provider_available(available);
            let pending = owner.pending_published.notified();
            tokio::pin!(pending);
            pending.as_mut().enable();
            f.gates[0].release();
            let created = scheduled(&f).await;
            clock.add(60);
            let admission = f.manager.schedule_operation(
                &f.sessions[0].id, &f.sessions[0].active_node, due(&f, &created),
            ).await.unwrap();
            let ScheduleOperationResult::Admission(ScheduleAdmission::WorkflowAdmitted { start, .. }) = admission else {
                panic!("scheduled write admission")
            };
            if available {
                tokio::select! {
                    () = pending => {},
                    state = finished(&f, &runtime, &start.id) => panic!("settled before approval: {:?}",state.start.state)
                }
                let request = owner.pending_snapshot().pop().unwrap();
                assert!(matches!(request.execution, InteractionExecution::Scheduled { run } if run == start.run_id));
                let InteractionKind::Approval { arguments: shown, reason, .. } = request.kind else {
                    panic!("scheduled approval")
                };
                assert_eq!(shown, arguments);
                assert!(reason.contains("review unavailable"), "{reason}");
                assert!(!destination.exists());
                owner.respond_async(
                    &request.id, InteractionResponse::Approval { decision: ApprovalDecision::Allow },
                ).await.unwrap();
            }
            let view = finished(&f, &runtime, &start.id).await;
            let ScheduledWorkflowState::Settled { outcome, .. } = view.start.state else {
                panic!("scheduled write settlement")
            };
            assert_eq!(f.provider.attempt_count(), 1, "{outcome:?}");
            assert_eq!(owner.pending_snapshot().len(), 0);
            if available {
                assert_eq!(outcome, ScheduledWorkflowOutcome::Completed);
                assert_eq!(std::fs::read_to_string(destination).unwrap(), "confirmed");
            } else {
                assert!(matches!(outcome, ScheduledWorkflowOutcome::Failed { .. }), "{outcome:?}");
                assert!(!destination.exists());
            }
            f.close().await;
            assert!(execution.wait().await.unwrap().success());
        }
    }).await;
}
