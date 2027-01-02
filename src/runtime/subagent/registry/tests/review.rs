use super::*;

use crate::runtime::ToolCallId;

#[tokio::test]
async fn admitting_generation_is_interruptible_and_waitable_before_owner_task_runs() {
    let plane = plane(4);
    let child = stage_exit0(&plane);
    let first = start(&plane, &start_spec("first")).await;
    child
        .complete(ChildResultStatus::Succeeded, Some("done"))
        .await;
    plane
        .registry
        .wait_until_settled(&first.subagent_id)
        .await
        .unwrap();
    let mut send = Box::pin(plane.registry.send_message(
        &first.child_agent_id,
        "next",
        AgentActivationOrigin::ClientControl,
        crate::runtime::subagent::ActivationPermissions::new(
            rustx_declarations::runtime::permission::mode::ExecutionPermissionMode::FullAccess,
            &std::collections::BTreeMap::new(),
        ),
        CancellationSignal::new(),
    ));
    assert!(futures_util::poll!(&mut send).is_pending());
    let snapshot = plane
        .registry
        .agent_snapshot(&first.child_agent_id)
        .unwrap();
    assert_eq!(snapshot.state, AgentState::Admitting);
    assert!(
        snapshot.current_activation.is_none(),
        "unpersisted ID is not externally authoritative"
    );
    let generation = plane.registry.state.lock().unwrap().agents[&first.child_agent_id]
        .resuming
        .as_ref()
        .unwrap()
        .activation_id
        .clone();
    let mut wait = Box::pin(plane.registry.wait_agent(&first.child_agent_id));
    assert!(futures_util::poll!(&mut wait).is_pending());
    let mut interrupt = Box::pin(plane.registry.interrupt_agent(&first.child_agent_id));
    assert!(futures_util::poll!(&mut interrupt).is_pending());
    assert!(matches!(
        send.await,
        Err(AgentControlError::Start(SubagentStartError::Cancelled))
    ));
    for result in [wait.await.unwrap(), interrupt.await.unwrap()] {
        assert_eq!(result.activation_id, Some(generation.clone()));
        assert!(result.outcome.is_none(), "no execution committed");
    }
    assert_eq!(plane.registry.all_snapshots().len(), 1);
    assert_eq!(
        plane
            .registry
            .agent_snapshot(&first.child_agent_id)
            .unwrap()
            .state,
        AgentState::Inactive
    );
}

#[tokio::test]
async fn resume_success_requires_exact_child_canonical_input_acknowledgement() {
    for acknowledge in [false, true] {
        let plane = plane(4);
        let first_child = stage_exit0(&plane);
        let first = start(&plane, &start_spec("creation")).await;
        first_child
            .complete(ChildResultStatus::Succeeded, Some("first"))
            .await;
        plane
            .registry
            .wait_until_settled(&first.subagent_id)
            .await
            .unwrap();
        let mut child = stage_exit0(&plane);
        let message_origin = AgentActivationOrigin::MessageTool {
            delivery: None,
            invocation_id: rustx_transcript::tools::types::ToolInvocationId::Agent {
                call_id: ToolCallId::new("send-call"),
            },
        };
        let mut send = Box::pin(plane.registry.send_message(
            &first.child_agent_id,
            "resume input",
            message_origin.clone(),
            crate::runtime::subagent::ActivationPermissions::new(
                rustx_declarations::runtime::permission::mode::ExecutionPermissionMode::FullAccess,
                &std::collections::BTreeMap::new(),
            ),
            CancellationSignal::new(),
        ));
        assert!(futures_util::poll!(&mut send).is_pending());
        let ParentFrame::Delegate(delegate) = child.read_frame().await else {
            panic!("delegate");
        };
        assert_eq!(delegate.task, WireText::Inline("resume input".into()));
        assert!(
            futures_util::poll!(&mut send).is_pending(),
            "ownership and Delegate write are not input acceptance"
        );
        let current = plane
            .registry
            .agent_snapshot(&first.child_agent_id)
            .unwrap();
        assert_eq!(
            plane
                .registry
                .snapshot(&current.latest_activation)
                .unwrap()
                .origin,
            message_origin
        );
        if acknowledge {
            super::super::super::ipc::write_child_frame(
                &mut child.peer,
                &ChildFrame::DelegateAccepted(crate::runtime::identity::MessageId::new(
                    "delegated-message",
                )),
            )
            .await
            .unwrap();
            let accepted = send.await.unwrap();
            assert_eq!(accepted.activation_id, current.latest_activation);
            child
                .send_result(ChildResultStatus::Succeeded, Some("done"))
                .await;
        } else {
            drop(child);
            assert!(matches!(
                send.await,
                Err(AgentControlError::DeliveryUnknown)
            ));
        }
        let settled = plane.registry.wait_agent(&first.child_agent_id).await;
        if acknowledge {
            assert!(settled.unwrap().outcome.unwrap().is_settled());
        } else {
            assert!(matches!(settled, Err(AgentControlError::Settlement)));
        }
    }
}

#[tokio::test]
async fn seal_open_restores_same_activation_before_admitting_another_message() {
    let plane = plane(4);
    let mut child = stage_exit0(&plane);
    let first = start(&plane, &start_spec("seal")).await;
    child.accept_delegate().await;
    super::super::super::ipc::write_child_frame(&mut child.peer, &ChildFrame::SealRequested)
        .await
        .unwrap();
    assert!(matches!(child.read_frame().await, ParentFrame::SealGranted));
    assert_eq!(
        plane
            .registry
            .agent_snapshot(&first.child_agent_id)
            .unwrap()
            .state,
        AgentState::Stopping
    );
    assert!(
        plane
            .registry
            .admit_guidance(&first.subagent_id, "late", &[])
            .is_err()
    );
    super::super::super::ipc::write_child_frame(&mut child.peer, &ChildFrame::SealOpen)
        .await
        .unwrap();
    assert!(matches!(
        child.read_frame().await,
        ParentFrame::AdmissionReopened
    ));
    assert_eq!(
        plane
            .registry
            .agent_snapshot(&first.child_agent_id)
            .unwrap()
            .state,
        AgentState::Active
    );
    let (_, answer, _ticket) = plane
        .registry
        .admit_guidance(&first.subagent_id, "same activation", &[])
        .unwrap();
    let ParentFrame::Guidance(guidance) = child.read_frame().await else {
        panic!("guidance");
    };
    super::super::super::ipc::write_child_frame(
        &mut child.peer,
        &ChildFrame::GuidanceResult(super::super::super::ipc::GuidanceResultFrame {
            guidance_id: guidance.guidance_id,
            outcome: super::super::super::ipc::ChildGuidanceOutcome::Accepted(
                crate::runtime::identity::MessageId::new("guidance-message"),
            ),
        }),
    )
    .await
    .unwrap();
    assert!(matches!(
        answer.await.unwrap(),
        super::super::super::ipc::ChildGuidanceOutcome::Accepted(_)
    ));
    super::super::super::ipc::write_child_frame(&mut child.peer, &ChildFrame::SealRequested)
        .await
        .unwrap();
    assert!(matches!(child.read_frame().await, ParentFrame::SealGranted));
    child
        .send_result(ChildResultStatus::Succeeded, Some("final"))
        .await;
    let settled = plane
        .registry
        .wait_agent(&first.child_agent_id)
        .await
        .unwrap();
    assert_eq!(settled.activation_id, Some(first.subagent_id));
}

async fn create_inactive_agent(plane: &TestPlane, task: &str) -> SubagentAccepted {
    let child = stage_exit0(plane);
    let accepted = start(plane, &start_spec(task)).await;
    child
        .complete(ChildResultStatus::Succeeded, Some("done"))
        .await;
    plane
        .registry
        .wait_until_settled(&accepted.subagent_id)
        .await
        .unwrap();
    accepted
}

async fn create_listed_agent(plane: &TestPlane) -> AgentId {
    create_inactive_agent(plane, "listed Agent")
        .await
        .child_agent_id
}

#[tokio::test]
async fn list_agents_reports_all_identities_and_isolates_unavailable_stores() {
    use crate::runtime::subagent::{child_conversation_allocation_path, session_store_path};
    let plane = plane(4);
    let registry = &plane.registry;
    let oldest = create_listed_agent(&plane).await;
    let mut child = stage_exit0(&plane);
    let current = start(&plane, &start_spec("running")).await;
    child.accept_delegate().await;
    let session = &registry.config.spawn.session_id;
    std::fs::create_dir_all(child_conversation_allocation_path(
        &plane.runtime_root,
        session,
        &current.child_conversation_id,
    ))
    .unwrap();
    rustx_session::Session::open(
        current.child_conversation_id.clone(),
        &session_store_path(&plane.runtime_root, session),
    )
    .unwrap()
    .initialize(&[])
    .unwrap();
    let list = || {
        let value =
            crate::tools::native::agents::list_agents(registry, &serde_json::json!({})).unwrap();
        assert!(value.get("next_cursor").is_none());
        assert_eq!(value["agents"].as_array().unwrap().len(), 2);
        assert_eq!(
            value["agents"][0]["agent_id"],
            current.task_name.as_ref().unwrap().as_str()
        );
        assert_eq!(value["agents"][1]["agent_id"], "explore_1");
        assert!(value["agents"][1]["status"].is_string());
        assert_eq!(value["agents"][1]["error"]["code"], "agent_unavailable");
        value
    };
    let running = list();
    assert_eq!(running["agents"][0]["status"], "running");
    assert_eq!(
        running["agents"][0]["activation_id"],
        registry.activation_ref(&current.subagent_id)
    );
    assert!(running["agents"][0].get("last_result").is_none());
    child
        .send_result(ChildResultStatus::Succeeded, Some("done"))
        .await;
    drop(child);
    registry
        .wait_until_settled(&current.subagent_id)
        .await
        .unwrap();
    let done = list();
    assert_eq!(done["agents"][0]["status"], "completed");
    assert_eq!(
        done["agents"][0]["activation_id"],
        registry.activation_ref(&current.subagent_id)
    );
    assert_eq!(
        done["agents"][0]["instance_id"],
        serde_json::json!(current.child_agent_id)
    );
    let restored = recovered_registry(&plane).list_agents(usize::MAX);
    assert_eq!(restored.agents[0].0.agent_id, current.child_agent_id);
    assert_eq!(restored.agents[1].0.agent_id, oldest);
}

#[tokio::test]
async fn list_agents_breaks_sequence_ties_by_identity() {
    use std::cmp::Reverse;
    let plane = plane(4);
    let mut ids = [
        create_listed_agent(&plane).await,
        create_listed_agent(&plane).await,
    ];
    ids.sort();
    plane.registry.state.lock().unwrap().agent_creation_order =
        ids.iter().map(|id| (Reverse(10), id.clone())).collect();
    let listed = plane.registry.list_agents(usize::MAX);
    assert_eq!(listed.agents[0].0.agent_id, ids[0]);
    assert_eq!(listed.agents[1].0.agent_id, ids[1]);
    assert_eq!(plane.registry.list_agents(0).matched, 2);
    assert_eq!(plane.registry.list_agents(0).agents.len(), 0);
}

#[tokio::test]
async fn fixed_resume_identity_conflict_attempts_exactly_once() {
    let plane = plane(4);
    let first_child = stage_exit0(&plane);
    let first = start(&plane, &start_spec("initial")).await;
    first_child
        .complete(ChildResultStatus::Succeeded, Some("done"))
        .await;
    plane
        .registry
        .wait_until_settled(&first.subagent_id)
        .await
        .unwrap();
    {
        let mut state = plane.registry.state.lock().unwrap();
        state.allocation_failure = Some(
            super::super::super::process::SpawnError::ConversationIdentityInUse {
                conversation_id: first.child_conversation_id.clone(),
                path: plane.runtime_root.clone(),
            },
        );
    }
    let result = plane
        .registry
        .send_message(
            &first.child_agent_id,
            "resume",
            AgentActivationOrigin::ClientControl,
            crate::runtime::subagent::ActivationPermissions::new(
                rustx_declarations::runtime::permission::mode::ExecutionPermissionMode::FullAccess,
                &std::collections::BTreeMap::new(),
            ),
            CancellationSignal::new(),
        )
        .await;
    assert!(
        matches!(result, Err(AgentControlError::Start(SubagentStartError::Spawn { detail })) if detail == "reserved activation identity conflicts with existing allocation")
    );
    let state = plane.registry.state.lock().unwrap();
    assert_eq!(
        state.allocation_attempts, 1,
        "fixed identity is never retried"
    );
    assert_eq!(state.records.len(), 1);
    assert!(state.agents[&first.child_agent_id].resuming.is_none());
}

#[tokio::test]
async fn caller_cancellation_before_resume_commit_rolls_back_owned_reservation() {
    let plane = plane(4);
    let first_child = stage_exit0(&plane);
    let first = start(&plane, &start_spec("initial")).await;
    first_child
        .complete(ChildResultStatus::Succeeded, Some("done"))
        .await;
    plane
        .registry
        .wait_until_settled(&first.subagent_id)
        .await
        .unwrap();
    let signal = CancellationSignal::new();
    let mut send = Box::pin(plane.registry.send_message(
        &first.child_agent_id,
        "cancelled input",
        AgentActivationOrigin::ClientControl,
        crate::runtime::subagent::ActivationPermissions::new(
            rustx_declarations::runtime::permission::mode::ExecutionPermissionMode::FullAccess,
            &std::collections::BTreeMap::new(),
        ),
        signal.child(),
    ));
    assert!(futures_util::poll!(&mut send).is_pending());
    assert_eq!(
        plane.registry.with_goal_idle(|| true),
        None,
        "a durable reservation blocks autonomous Goal admission before ownership commits"
    );
    let mut wait = Box::pin(plane.registry.wait_agent(&first.child_agent_id));
    assert!(futures_util::poll!(&mut wait).is_pending());
    signal.cancel();
    drop(send);
    let settled = wait.await.unwrap();
    assert!(settled.activation_id.is_some());
    assert!(settled.outcome.is_none());
    assert_eq!(plane.registry.all_snapshots().len(), 1);
    assert_eq!(
        plane
            .registry
            .agent_snapshot(&first.child_agent_id)
            .unwrap()
            .state,
        AgentState::Inactive
    );
    assert_eq!(
        plane.registry.with_goal_idle(|| true),
        Some(true),
        "proven rollback releases the exact Goal ownership frontier"
    );
}

#[tokio::test]
async fn resume_control_loss_before_delegate_never_reports_input_accepted() {
    let plane = plane(4);
    let child = stage_exit0(&plane);
    let first = start(&plane, &start_spec("initial")).await;
    child
        .complete(ChildResultStatus::Succeeded, Some("done"))
        .await;
    plane
        .registry
        .wait_until_settled(&first.subagent_id)
        .await
        .unwrap();
    let child = stage_exit0(&plane);
    drop(child);
    let result = plane
        .registry
        .send_message(
            &first.child_agent_id,
            "never delivered",
            AgentActivationOrigin::ClientControl,
            crate::runtime::subagent::ActivationPermissions::new(
                rustx_declarations::runtime::permission::mode::ExecutionPermissionMode::FullAccess,
                &std::collections::BTreeMap::new(),
            ),
            CancellationSignal::new(),
        )
        .await;
    assert!(matches!(result, Err(AgentControlError::DeliveryUnknown)));
    assert_eq!(
        plane
            .registry
            .agent_snapshot(&first.child_agent_id)
            .unwrap()
            .state,
        AgentState::Unavailable
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn failed_resume_rollback_retains_stopping_generation_and_fails_controls_closed() {
    let plane = plane(4);
    let first_child = stage_exit0(&plane);
    let first = start(&plane, &start_spec("initial")).await;
    first_child
        .complete(ChildResultStatus::Succeeded, Some("done"))
        .await;
    plane
        .registry
        .wait_until_settled(&first.subagent_id)
        .await
        .unwrap();
    let child = stage_with_unresolved_anchor(&plane);
    let hook = Arc::new(CommitBoundaryHook::default());
    plane.registry.install_commit_boundary_hook(hook.clone());
    let signal = CancellationSignal::new();
    let send = tokio::spawn({
        let registry = plane.registry.clone();
        let id = first.child_agent_id.clone();
        let signal = signal.child();
        async move {
            registry
                .send_message(
                    &id,
                    "unproven",
                    AgentActivationOrigin::ClientControl,
                    crate::runtime::subagent::ActivationPermissions::new(
                        rustx_declarations::runtime::permission::mode::ExecutionPermissionMode::FullAccess,
                        &std::collections::BTreeMap::new(),
                    ),
                    signal,
                )
                .await
        }
    });
    tokio::task::spawn_blocking({
        let hook = hook.clone();
        move || hook.wait_until_entered()
    })
    .await
    .unwrap();
    signal.cancel();
    hook.release();
    // Pre-commit rollback physically contains the staged child; it has no
    // committed driver and therefore publishes no Agent control frame.
    drop(child);
    assert!(matches!(
        send.await.unwrap(),
        Err(AgentControlError::Settlement)
    ));
    let snapshot = plane
        .registry
        .agent_snapshot(&first.child_agent_id)
        .unwrap();
    assert_eq!(snapshot.state, AgentState::Unavailable);
    assert_eq!(
        plane.registry.with_goal_idle(|| true),
        None,
        "failed physical rollback retains the Goal ownership obligation"
    );
    assert_ne!(snapshot.current_activation, Some(first.subagent_id));
    assert!(matches!(
        plane.registry.wait_agent(&first.child_agent_id).await,
        Err(AgentControlError::Settlement)
    ));
    assert!(matches!(
        plane.registry.interrupt_agent(&first.child_agent_id).await,
        Err(AgentControlError::Settlement)
    ));
    assert!(matches!(
        plane
            .registry
            .send_message(
                &first.child_agent_id,
                "must reject",
                AgentActivationOrigin::ClientControl,
                crate::runtime::subagent::ActivationPermissions::new(
                    rustx_declarations::runtime::permission::mode::ExecutionPermissionMode::FullAccess,
                    &std::collections::BTreeMap::new()
                ),
                CancellationSignal::new()
            )
            .await,
        Err(AgentControlError::Settlement)
    ));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn unpublished_memory_reservation_never_exposes_an_unconsumed_activation_id() {
    for fail_allocation in [false, true] {
        let plane = plane(4);
        let first = create_inactive_agent(&plane, "initial").await;
        let hook = Arc::new(CommitBoundaryHook::default());
        plane.registry.state.lock().unwrap().authority_install_hook = Some(hook.clone());
        let registry = plane.registry.clone();
        let id = first.child_agent_id.clone();
        let sending = tokio::spawn(async move {
            registry
                .send_message(
                    &id,
                    "unpublished allocation",
                    AgentActivationOrigin::ClientControl,
                    crate::runtime::subagent::ActivationPermissions::new(
                        rustx_declarations::runtime::permission::mode::ExecutionPermissionMode::FullAccess,
                        &std::collections::BTreeMap::new(),
                    ),
                    CancellationSignal::new(),
                )
                .await
        });
        hook.wait_until_entered();
        let snapshot = plane
            .registry
            .agent_snapshot(&first.child_agent_id)
            .unwrap();
        assert_eq!(snapshot.state, AgentState::Admitting);
        assert!(snapshot.current_activation.is_none());
        assert!(
            plane.registry.list_agents(MAX_AGENT_LIST_LIMIT).agents[0]
                .0
                .current_activation
                .is_none()
        );
        let captured = plane.registry.state.lock().unwrap().agents[&first.child_agent_id]
            .resuming
            .as_ref()
            .unwrap()
            .activation_id
            .clone();
        let mut waiting = Box::pin(plane.registry.wait_agent(&first.child_agent_id));
        assert!(futures_util::poll!(&mut waiting).is_pending());
        let mut interrupting = Box::pin(plane.registry.interrupt_agent(&first.child_agent_id));
        assert!(futures_util::poll!(&mut interrupting).is_pending());
        if fail_allocation {
            let allocation = super::super::super::child_conversation_allocation_path(
                plane.registry.config.spawn.product_root.root(),
                &plane.registry.config.spawn.session_id,
                &first.child_conversation_id,
            );
            std::fs::create_dir_all(&allocation).unwrap();
            std::fs::write(
                allocation.join("physical-settlement"),
                b"blocked allocation",
            )
            .unwrap();
        }
        hook.release();
        assert!(sending.await.unwrap().is_err());
        if fail_allocation {
            assert!(matches!(waiting.await, Err(AgentControlError::Settlement)));
            assert!(matches!(
                interrupting.await,
                Err(AgentControlError::Settlement)
            ));
            assert!(!events(&plane).iter().any(|event| matches!(
                event,
                rustx_events::types::RuntimeEvent::AgentActivationAdmission { .. }
            )));
        } else {
            for result in [waiting.await.unwrap(), interrupting.await.unwrap()] {
                assert_eq!(result.activation_id, Some(captured.clone()));
                assert!(result.outcome.is_none());
            }
            assert!(
                super::super::super::physical_recovery::consumed_activation_ids(
                    &plane.registry.config.spawn.product_root,
                    &plane.registry.config.spawn.session_id,
                    &first.child_conversation_id,
                )
                .unwrap()
                .contains(&captured),
                "every publicly returned ID is durably consumed"
            );
        }
        assert_eq!(
            plane
                .registry
                .agent_snapshot(&first.child_agent_id)
                .unwrap()
                .state,
            AgentState::Inactive
        );
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
#[allow(clippy::too_many_lines)]
async fn active_guidance_uses_real_child_durable_acceptance_and_ack_evidence() {
    use crate::local_runtime::dispatcher::ChildControlDispatcher;
    use crate::local_runtime::subagent_child::{GUIDANCE_ACK_LOSS, serve_child_delegation};
    use crate::scripted_suites::support::fake::{FakeModel, FakeStep};
    for delivery in ["accepted", "unknown", "not_delivered"] {
        let lose_ack = delivery == "unknown";
        let plane = plane(4);
        let child = stage_exit0(&plane);
        let admitted = start(&plane, &spec("initial input")).await;
        let child_store = Arc::new(
            rustx_session::Session::in_memory(admitted.child_conversation_id.clone()).unwrap(),
        );
        let model = Arc::new(FakeModel::new(vec![vec![FakeStep::ParkUntilCancelled]]));
        let mut parked = model.parked();
        let runtime = crate::local_runtime::subagent_child::tests::child_test_runtime_full(
            &plane.dir,
            None,
            None,
            None,
            None,
            None,
            admitted.child_conversation_id.clone(),
            model,
            Some(child_store.clone()),
            None,
        )
        .await;
        let observations = Arc::new(crate::runtime::observation::PendingObservations::new());
        runtime
            .install_observation_bridge(observations.clone())
            .unwrap();
        let _original = crate::scripted_suites::support::native_journal::OriginalJournal::install(
            &runtime,
            &runtime.tool_runtime().durable_store(),
            &observations,
        );
        runtime
            .child_control()
            .expect("child runtime")
            .gate_child_turns();
        runtime.activate();
        let stop = Arc::new(tokio::sync::Notify::new());
        let input_root = plane.runtime_root.join(format!("test-child-{}", child.pid));
        let activation = admitted.subagent_id.clone();
        let serve = tokio::spawn(GUIDANCE_ACK_LOSS.scope(lose_ack, {
            let runtime = runtime.clone();
            let stop = stop.clone();
            async move {
                let (_peer, observations) = tokio::net::UnixStream::pair().unwrap();
                let mut dispatcher = ChildControlDispatcher::start(child.peer, observations);
                let handle = dispatcher.handle();
                tokio::select! {
                    result = serve_child_delegation(&mut dispatcher, &handle, crate::local_runtime::subagent_child::ParentTask {sender: AgentId::new("agent-parent"), activation},
                        &input_root, runtime, None) => {
                        assert!(lose_ack, "unexpected child result: {result:?}");
                        assert!(result.is_err());
                    }
                    () = stop.notified() => {}
                }
                dispatcher.shutdown().await;
            }
        }));
        while !*parked.borrow_and_update() {
            parked.changed().await.unwrap();
        }
        let held_control = if delivery == "not_delivered" {
            let (control, commands) = tokio::sync::mpsc::unbounded_channel();
            let mut state = plane.registry.state.lock().unwrap();
            let index = state.index[&admitted.subagent_id];
            Some((state.records[index].control.replace(control), commands))
        } else {
            None
        };
        let mut send = Box::pin(plane.registry.send_message(
            &admitted.child_agent_id,
            "exactly once guidance",
            AgentActivationOrigin::ClientControl,
            crate::runtime::subagent::ActivationPermissions::new(
                rustx_declarations::runtime::permission::mode::ExecutionPermissionMode::FullAccess,
                &std::collections::BTreeMap::new(),
            ),
            CancellationSignal::new(),
        ));
        if let Some((original, mut commands)) = held_control {
            assert!(futures_util::poll!(&mut send).is_pending());
            let command = commands.recv().await.unwrap();
            assert!(matches!(
                command,
                super::super::super::process::DriverCommand::Route(
                    super::super::super::process::ChildBoundRoute::Guidance { .. }
                )
            ));
            drop(command);
            drop(commands);
            let mut state = plane.registry.state.lock().unwrap();
            let index = state.index[&admitted.subagent_id];
            state.records[index].control = original;
        }
        let result = send.await;
        let pending = child_store.load_pending().unwrap();
        if delivery == "not_delivered" {
            assert!(matches!(result, Err(AgentControlError::NotDelivered)));
        } else if lose_ack {
            assert!(matches!(result, Err(AgentControlError::DeliveryUnknown)));
        } else {
            let accepted = result.unwrap();
            assert!(!accepted.resumed);
            assert_eq!(accepted.message_id, pending[0].message.id);
        }
        assert_eq!(
            pending.len(),
            usize::from(delivery != "not_delivered"),
            "only a written Guidance can add canonical input"
        );
        stop.notify_one();
        serve.await.unwrap();
        runtime.shutdown().await.unwrap();
        plane
            .registry
            .wait_until_settled(&admitted.subagent_id)
            .await
            .unwrap();
        let mut expected = pending;
        for item in &mut expected {
            assert_eq!(
                item.message.kind,
                rustx_transcript::message::types::InboundKind::Message
            );
            item.message.kind = rustx_transcript::message::types::InboundKind::QueuedMessage;
        }
        assert_eq!(
            child_store.load_pending().unwrap(),
            expected,
            "settlement queues the original guidance once"
        );
    }
}

#[tokio::test]
async fn explicit_guidance_refusal_remains_refusal() {
    let plane = plane(4);
    let mut child = stage_exit0(&plane);
    let admitted = start(&plane, &spec("initial")).await;
    child.accept_delegate().await;
    let mut send = Box::pin(plane.registry.send_message(
        &admitted.child_agent_id,
        "refused",
        AgentActivationOrigin::ClientControl,
        crate::runtime::subagent::ActivationPermissions::new(
            rustx_declarations::runtime::permission::mode::ExecutionPermissionMode::FullAccess,
            &std::collections::BTreeMap::new(),
        ),
        CancellationSignal::new(),
    ));
    assert!(futures_util::poll!(&mut send).is_pending());
    let ParentFrame::Guidance(guidance) = child.read_frame().await else {
        panic!("guidance");
    };
    super::super::super::ipc::write_child_frame(
        &mut child.peer,
        &ChildFrame::GuidanceResult(super::super::super::ipc::GuidanceResultFrame {
            guidance_id: guidance.guidance_id,
            outcome: super::super::super::ipc::ChildGuidanceOutcome::Refused(
                super::super::super::ipc::ChildGuidanceRefusal::Settled,
            ),
        }),
    )
    .await
    .unwrap();
    assert!(matches!(
        send.await,
        Err(AgentControlError::Message(
            SubagentSteerError::ChildRefused { .. }
        ))
    ));
    child
        .send_result(ChildResultStatus::Succeeded, Some("done"))
        .await;
    drop(child);
    plane
        .registry
        .wait_until_settled(&admitted.subagent_id)
        .await
        .unwrap();
}

#[tokio::test]
async fn guidance_control_queue_loss_before_write_is_not_delivered() {
    let plane = plane(4);
    let mut child = stage_exit0(&plane);
    let admitted = start(&plane, &spec("initial")).await;
    child.accept_delegate().await;
    let (control, mut commands) = tokio::sync::mpsc::unbounded_channel();
    let original = {
        let mut state = plane.registry.state.lock().unwrap();
        let index = state.index[&admitted.subagent_id];
        state.records[index].control.replace(control)
    };
    let mut send = Box::pin(plane.registry.send_message(
        &admitted.child_agent_id,
        "never written",
        AgentActivationOrigin::ClientControl,
        crate::runtime::subagent::ActivationPermissions::new(
            rustx_declarations::runtime::permission::mode::ExecutionPermissionMode::FullAccess,
            &std::collections::BTreeMap::new(),
        ),
        CancellationSignal::new(),
    ));
    assert!(futures_util::poll!(&mut send).is_pending());
    let command = commands.recv().await.unwrap();
    assert!(matches!(
        command,
        super::super::super::process::DriverCommand::Route(
            super::super::super::process::ChildBoundRoute::Guidance { .. }
        )
    ));
    drop(command);
    drop(commands);
    assert!(matches!(send.await, Err(AgentControlError::NotDelivered)));
    {
        let mut state = plane.registry.state.lock().unwrap();
        let index = state.index[&admitted.subagent_id];
        state.records[index].control = original;
    }
    child
        .send_result(ChildResultStatus::Succeeded, Some("done"))
        .await;
    drop(child);
    plane
        .registry
        .wait_until_settled(&admitted.subagent_id)
        .await
        .unwrap();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn reopened_history_pages_and_resumes_an_agent_outside_the_initial_window() {
    let mut plane = plane(4);
    let oldest = create_inactive_agent(&plane, "first").await;
    for _ in 0..33 {
        create_inactive_agent(&plane, "another").await;
    }
    plane.registry = recovered_registry(&plane);
    let registry = &plane.registry;
    let cut = registry.observation_cut();
    assert_eq!(cut.total, 34);
    assert_eq!(
        registry.resolve_agent("/root/explore_1").unwrap(),
        oldest.child_agent_id
    );
    let page = registry.observation_sources_page(cut, 32, 2).unwrap();
    assert_eq!(page.items.len(), 2);
    page.items[1].with_value(|source| assert_eq!(source.agent_id, &oldest.child_agent_id));
    assert_eq!(registry.observation_cut(), cut);
    let before = registry.agent_page(None, true, 33);
    let cursor = registry
        .agent_cursor(&before.agents[32].0.agent_id)
        .unwrap();
    let last = registry.agent_page(Some(cursor), true, 2);
    assert_eq!(last.matched, 34);
    assert_eq!(last.agents.len(), 1);
    assert_eq!(last.agents[0].0.agent_id, oldest.child_agent_id);
    let mut child = stage_exit0(&plane);
    let mut send = Box::pin(registry.send_message(
        &oldest.child_agent_id,
        "resume input",
        AgentActivationOrigin::ClientControl,
        crate::runtime::subagent::ActivationPermissions::new(
            rustx_declarations::runtime::permission::mode::ExecutionPermissionMode::FullAccess,
            &std::collections::BTreeMap::new(),
        ),
        CancellationSignal::new(),
    ));
    assert!(futures_util::poll!(&mut send).is_pending());
    child.accept_delegate().await;
    let resumed = send.await.unwrap();
    assert_ne!(resumed.activation_id, oldest.subagent_id);
    child
        .send_result(ChildResultStatus::Succeeded, Some("done"))
        .await;
    drop(child);
    registry
        .wait_until_settled(&resumed.activation_id)
        .await
        .unwrap();
    let reopened = recovered_registry(&plane);
    let agent = reopened.agent_snapshot(&oldest.child_agent_id).unwrap();
    assert_eq!(agent.latest_activation, resumed.activation_id);
    assert_eq!(
        reopened
            .snapshot(&oldest.subagent_id)
            .unwrap()
            .child_conversation_id,
        oldest.child_conversation_id
    );
    assert_eq!(reopened.observation_cut().total, 34);
}
