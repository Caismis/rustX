use super::*;
use crate::durable::ConversationInboundCapability;
use crate::durable::JournalStore;
use crate::durable::ObservationStore;
use crate::runtime::ToolCallId;

#[tokio::test]
async fn initial_uncommitted_physical_authority_consumes_activation_identity_on_restart() {
    let mut plane = plane(1);
    let orphaned_conversation = ConversationId::from_uuid(uuid::Uuid::now_v7()).unwrap();
    let consumed = SubagentId::for_conversation(&plane.conversation_id, 1);
    let spawn = &plane.registry.config.spawn;
    let owner = super::super::super::physical_recovery::ParentPhysicalLease::reserve(
        &spawn.product_root,
        &spawn.session_id,
        &orphaned_conversation,
        &consumed,
    )
    .unwrap();
    assert!(events(&plane).is_empty(), "ownership has not committed");

    // No ownership event names this child Conversation. The positive durable
    // allocation fact must still prevent reuse in the parent's ordinal domain.
    let recovered = SubagentRegistry::new(plane.registry.config.clone());
    recovered.restore_agents(plane.store.as_ref()).unwrap();
    assert_eq!(
        recovered.all_snapshots(),
        [] as [crate::runtime::subagent::registry::observation::SubagentSnapshot; 0]
    );
    assert_eq!(
        recovered.list_agents(MAX_AGENT_LIST_LIMIT).agents,
        [] as [(
            crate::runtime::subagent::registry::agents::AgentSnapshot,
            crate::runtime::subagent::registry::observation::SubagentSnapshot
        ); 0]
    );
    assert_eq!(recovered.state.lock().unwrap().next_ordinal, 2);
    assert!(
        events(&plane).is_empty(),
        "allocation invents no logical ownership"
    );
    assert!(recovered.owns_idle_work());
    assert_eq!(recovered.unproven_settlements(), vec![consumed.clone()]);
    assert_eq!(recovered.with_goal_idle(|| true), None);
    plane.registry = recovered.clone();
    assert_capacity_occupied(&plane).await;
    let spawn = &recovered.config.spawn;
    drop(owner);
    drop(
        super::super::super::physical_recovery::prove_after_release(
            &spawn.product_root,
            &spawn.session_id,
            &orphaned_conversation,
            &consumed,
        )
        .unwrap()
        .unwrap(),
    );
    recovered.wait_recovery_reconciliation().await;
    assert!(!recovered.owns_idle_work());
    assert_eq!(
        recovered.unproven_settlements(),
        [] as [crate::runtime::identity::SubagentId; 0]
    );
    assert_eq!(recovered.with_goal_idle(|| true), Some(true));
    let version = *recovered.state_version.borrow();
    recovered.reconcile_recovered_settlements();
    assert_eq!(*recovered.state_version.borrow(), version);
    assert_eq!(recovered.state.lock().unwrap().next_ordinal, 3);
    assert!(
        events(&plane).is_empty(),
        "physical proof invents no logical ownership"
    );
    assert!(
        super::super::super::physical_recovery::ParentPhysicalLease::reserve(
            &spawn.product_root,
            &spawn.session_id,
            &orphaned_conversation,
            &consumed,
        )
        .is_err(),
        "the exact consumed namespace cannot be overwritten"
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn recovered_physical_receipt_requires_owner_release_and_durable_proof() {
    let mut plane = plane(1);
    let child = stage_exit0(&plane);
    let admitted = start(&plane, &spec("crash before terminal publication")).await;
    register_agent_wait(&plane, &admitted).await;
    plane.store.arm_fail_accept_times(3);
    child
        .complete(ChildResultStatus::Succeeded, Some("unpublished answer"))
        .await;
    let terminal = plane
        .registry
        .wait_until_settled(&admitted.subagent_id)
        .await
        .unwrap();
    assert_eq!(
        terminal.settlement.publication,
        SubagentPublication::Abandoned
    );
    // The scripted driver's native reap is complete. Reproduce the exact
    // child-owned receipt/lease boundary, parking its writer with an OS lock.
    let (incarnation, lease) = quiescent_child_incarnation(&plane, &admitted);
    let evidence =
        crate::runtime::recovery::RecoveryEvidence::reconstruct(plane.store.as_ref()).unwrap();
    crate::runtime::recovery::RecoveryPlan::classify(&evidence)
        .reconcile(plane.store.as_ref(), &SystemClock)
        .unwrap();
    let recovered = SubagentRegistry::new(plane.registry.config.clone());
    recovered.restore_agents(plane.store.as_ref()).unwrap();
    assert_eq!(
        recovered.with_goal_idle(|| true),
        None,
        "receipt cannot pass a surviving incarnation's exact exclusive lease"
    );
    assert_resume_blocked(&recovered, &admitted).await;
    let (entered, entry) = tokio::sync::oneshot::channel();
    let (release, released) = std::sync::mpsc::sync_channel(0);
    recovered.state.lock().unwrap().recovery_probe_hook = Some(Box::new(move || {
        entered.send(()).unwrap();
        released.recv().unwrap();
    }));
    // The startup reconciler owns the exact claim before native proof becomes available.
    entry.await.unwrap();
    assert!(recovered.state.try_lock().is_ok());
    assert_start_joins_recovery_owner(&recovered);
    plane.registry = recovered.clone();
    assert_capacity_occupied(&plane).await;
    let spawn = &recovered.config.spawn;
    drop(lease);
    drop(
        crate::runtime::subagent::physical_recovery::prove_after_release(
            &spawn.product_root,
            &spawn.session_id,
            &admitted.child_conversation_id,
            &admitted.subagent_id,
        )
        .unwrap()
        .expect("the exact inherited lease is released"),
    );
    recovered.reconcile_recovered_settlements();
    assert_eq!(
        recovered.with_goal_idle(|| true),
        None,
        "native proof alone has not crossed the durable/in-memory settlement cut"
    );
    assert_eq!(events(&plane).iter().filter(|event| matches!(event, crate::events::types::RuntimeEvent::SubagentPhysicalSettlementProven { subagent_id, .. } if *subagent_id == admitted.subagent_id)).count(), 0);
    release.send(()).unwrap();
    recovered.wait_recovery_reconciliation().await;
    assert_eq!(recovered.with_goal_idle(|| true), Some(true));
    let (agent, activation) = recovered
        .agent_snapshot_with_activation(&admitted.child_agent_id)
        .unwrap();
    assert_eq!(agent.state, AgentState::Inactive);
    assert_eq!(activation.state, SubagentState::Interrupted);
    assert!(activation.is_settled());
    assert_interrupted_wait(&plane, &recovered, &admitted).await;
    assert!(
        incarnation.is_dir(),
        "inert physical evidence is retained until Session deletion"
    );
    assert_eq!(events(&plane).iter().filter(|event| matches!(event, crate::events::types::RuntimeEvent::SubagentPhysicalSettlementProven { subagent_id, .. } if *subagent_id == admitted.subagent_id)).count(), 1);
    assert_admission_reopens(&plane, &admitted).await;
    assert_physical_receipt_retry_is_idempotent(&plane, &admitted);
    let reopened = SubagentRegistry::new(plane.registry.config.clone());
    reopened.restore_agents(plane.store.as_ref()).unwrap();
    assert_eq!(reopened.with_goal_idle(|| true), Some(true));
    assert_eq!(
        reopened.agent_snapshot(&admitted.child_agent_id).unwrap(),
        agent
    );
}

async fn register_agent_wait(plane: &TestPlane, admitted: &SubagentAccepted) {
    let mut pending = Box::pin(super::wait::observe(
        plane,
        &plane.registry,
        Some(&admitted.child_agent_id),
        1,
    ));
    assert!(futures_util::poll!(&mut pending).is_pending());
}

async fn assert_interrupted_wait(
    plane: &TestPlane,
    recovered: &SubagentRegistry,
    admitted: &SubagentAccepted,
) {
    let observation =
        super::wait::observe(plane, recovered, Some(&admitted.child_agent_id), 1).await;
    assert!(
        matches!(&observation.content[..],[crate::tools::types::ToolResultContent::Json{value}] if value["status"]=="interrupted" && value["activation_id"]==plane.registry.activation_ref(&admitted.subagent_id))
    );

    assert!(
        matches!(recovered.wait_agent_event(Some(&admitted.child_agent_id), std::time::Duration::from_secs(30)).await.unwrap(), AgentWaitEvent::NoActivation(id) if id == admitted.child_agent_id)
    );
}

async fn assert_resume_blocked(recovered: &SubagentRegistry, admitted: &SubagentAccepted) {
    assert!(matches!(
        recovered
            .send_message(
                &admitted.child_agent_id,
                "cannot overlap",
                AgentActivationOrigin::ClientControl,
                crate::runtime::subagent::ActivationPermissions::new(
                    crate::runtime::types::ApprovalMode::FullAccess,
                    &std::collections::BTreeMap::new()
                ),
                CancellationSignal::new()
            )
            .await,
        Err(AgentControlError::Settlement)
    ));
    assert_eq!(recovered.all_snapshots().len(), 1);
}

async fn assert_admission_reopens(plane: &TestPlane, admitted: &SubagentAccepted) {
    let child = stage_exit0(plane);
    let next = start(plane, &spec("different agent after proof")).await;
    assert_ne!(next.child_agent_id, admitted.child_agent_id);
    child
        .complete(ChildResultStatus::Succeeded, Some("done"))
        .await;
    assert!(
        plane
            .registry
            .wait_until_settled(&next.subagent_id)
            .await
            .unwrap()
            .is_settled()
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn agent411_recovery_never_reopens_unproven_physical_containment() {
    {
        let plane = plane(4);
        let child = stage_with_unresolved_anchor(&plane);
        let authority = spec("recover unresolved durable Agent");
        let accepted = start(&plane, &authority).await;
        child
            .complete(ChildResultStatus::Succeeded, Some("unproven answer"))
            .await;
        let terminal = plane
            .registry
            .wait_until_settled(&accepted.subagent_id)
            .await
            .unwrap();
        assert_eq!(terminal.state, SubagentState::Failed);
        assert!(!terminal.is_settled());
        assert!(
            terminal.settlement.publication != SubagentPublication::Abandoned,
            "a shared containment failure must publish a valid terminal"
        );
        let recovered = SubagentRegistry::new(plane.registry.config.clone());
        recovered.restore_agents(plane.store.as_ref()).unwrap();
        let restored = recovered.agent_snapshot(&accepted.child_agent_id).unwrap();
        assert_eq!(
            restored.state,
            super::super::agents::AgentState::Unavailable
        );
        let refused = recovered
            .send_message(
                &accepted.child_agent_id,
                "must not restart",
                crate::runtime::subagent::AgentActivationOrigin::ClientControl,
                crate::runtime::subagent::ActivationPermissions::new(
                    crate::runtime::types::ApprovalMode::FullAccess,
                    &std::collections::BTreeMap::new(),
                ),
                CancellationSignal::new(),
            )
            .await;
        let error = refused.unwrap_err();
        assert!(
            matches!(error, super::super::agents::AgentControlError::Settlement),
            "{error}"
        );
        assert_eq!(recovered.list_agents(MAX_AGENT_LIST_LIMIT).agents.len(), 1);
        assert_eq!(
            recovered.all_snapshots().len(),
            1,
            "no second activation commits"
        );
        assert_eq!(
            recovered
                .agent_snapshot(&accepted.child_agent_id)
                .unwrap()
                .latest_activation,
            accepted.subagent_id
        );
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn agent411_unreconciled_orphan_cannot_recover_resume_authority() {
    let plane = plane(4);
    let child = stage_exit0(&plane);
    let accepted = start(&plane, &spec("owned orphan frontier")).await;
    // The admitted child has not completed. This intentionally bypasses the
    // normal RecoveryPlan reconciliation to prove restore fails closed.
    let recovered = SubagentRegistry::new(plane.registry.config.clone());
    recovered.restore_agents(plane.store.as_ref()).unwrap();
    let refused = recovered
        .send_message(
            &accepted.child_agent_id,
            "must not overlap",
            crate::runtime::subagent::AgentActivationOrigin::ClientControl,
            crate::runtime::subagent::ActivationPermissions::new(
                crate::runtime::types::ApprovalMode::FullAccess,
                &std::collections::BTreeMap::new(),
            ),
            CancellationSignal::new(),
        )
        .await;
    let error = refused.unwrap_err();
    assert!(
        matches!(error, super::super::agents::AgentControlError::Settlement),
        "{error}"
    );
    assert_eq!(recovered.all_snapshots().len(), 1);
    child
        .complete(ChildResultStatus::Succeeded, Some("settled original"))
        .await;
    plane
        .registry
        .wait_until_settled(&accepted.subagent_id)
        .await
        .unwrap();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn agent411_crash_reconciliation_cannot_invent_physical_resume_proof() {
    {
        let plane = plane(4);
        let child = stage_exit0(&plane);
        let authority = spec("unpublished terminal at crash boundary");
        let accepted = start(&plane, &authority).await;
        // Physically settle the staged process without a committed terminal
        // fact. Recovery is intentionally given only the durable orphan
        // evidence, exactly as after a crash, not this fixture's extra proof.
        plane.store.arm_fail_accept_times(3);
        child
            .complete(ChildResultStatus::Succeeded, Some("not durably reported"))
            .await;
        let abandoned = plane
            .registry
            .wait_until_settled(&accepted.subagent_id)
            .await
            .unwrap();
        assert_eq!(
            abandoned.settlement.publication,
            SubagentPublication::Abandoned
        );
        let evidence =
            crate::runtime::recovery::RecoveryEvidence::reconstruct(plane.store.as_ref()).unwrap();
        crate::runtime::recovery::RecoveryPlan::classify(&evidence)
            .reconcile(plane.store.as_ref(), &SystemClock)
            .unwrap();
        let recovered = SubagentRegistry::new(plane.registry.config.clone());
        recovered.restore_agents(plane.store.as_ref()).unwrap();
        let restored = recovered
            .agent_snapshot_with_activation(&accepted.child_agent_id)
            .unwrap();
        assert_eq!(
            restored.0.state,
            super::super::agents::AgentState::Unavailable
        );
        assert_eq!(restored.1.state, SubagentState::Interrupted);
        assert_eq!(restored.0.conversation_id, accepted.child_conversation_id);
        let error = recovered
            .send_message(
                &accepted.child_agent_id,
                "no replacement process",
                crate::runtime::subagent::AgentActivationOrigin::ClientControl,
                crate::runtime::subagent::ActivationPermissions::new(
                    crate::runtime::types::ApprovalMode::FullAccess,
                    &std::collections::BTreeMap::new(),
                ),
                CancellationSignal::new(),
            )
            .await
            .unwrap_err();
        assert!(
            matches!(error, super::super::agents::AgentControlError::Settlement),
            "{error}"
        );
        assert_eq!(recovered.all_snapshots().len(), 1);
    }
}

#[tokio::test]
#[allow(clippy::too_many_lines)] // One ordered durable prefix proves all rollback outcomes.
async fn agent411_resume_reservation_recovery_requires_rollback_containment_proof() {
    use crate::events::types::AgentActivationAdmissionPhase;
    for proof in [None, Some(false), Some(true)] {
        let plane = plane_with_storage(4, true);
        let child = stage_exit0(&plane);
        let admitted = start(&plane, &spec("settled before resume staging")).await;
        child
            .complete(ChildResultStatus::Succeeded, Some("prior report"))
            .await;
        plane
            .registry
            .wait_until_settled(&admitted.subagent_id)
            .await
            .unwrap();
        let reserved = SubagentId::for_conversation(&plane.conversation_id, 2);
        let origin = AgentActivationOrigin::ClientControl;
        let ownership = plane
            .registry
            .config
            .spawn
            .product_root
            .runtime_ownership_admission()
            .await
            .unwrap();
        plane
            .registry
            .config
            .mailbox
            .commit_agent_activation_admission(
                &ownership,
                super::super::super::admission_event(
                    &plane.conversation_id,
                    &admitted.child_agent_id,
                    &reserved,
                    &origin,
                    AgentActivationAdmissionPhase::Reserved,
                    Utc::now(),
                ),
            )
            .unwrap();
        let wrong_origin = AgentActivationOrigin::MessageTool {
            invocation_id: rustx_types::tools::types::ToolInvocationId::Agent {
                call_id: ToolCallId::new("different-origin"),
            },
        };
        assert!(
            plane
                .registry
                .config
                .mailbox
                .commit_agent_activation_admission(
                    &ownership,
                    super::super::super::admission_event(
                        &plane.conversation_id,
                        &admitted.child_agent_id,
                        &reserved,
                        &wrong_origin,
                        AgentActivationAdmissionPhase::RolledBack {
                            physical_settlement_proven: true,
                        },
                        Utc::now()
                    ),
                )
                .is_err(),
            "rollback cannot retarget the reserved origin"
        );
        if let Some(physical_settlement_proven) = proof {
            plane
                .registry
                .config
                .mailbox
                .commit_agent_activation_admission(
                    &ownership,
                    super::super::super::admission_event(
                        &plane.conversation_id,
                        &admitted.child_agent_id,
                        &reserved,
                        &origin,
                        AgentActivationAdmissionPhase::RolledBack {
                            physical_settlement_proven,
                        },
                        Utc::now(),
                    ),
                )
                .unwrap();
        }
        let evidence =
            crate::runtime::recovery::RecoveryEvidence::reconstruct(plane.store.as_ref()).unwrap();
        let report = crate::runtime::recovery::RecoveryPlan::classify(&evidence)
            .reconcile(plane.store.as_ref(), &SystemClock)
            .unwrap();
        assert_eq!(
            report.highest_subagent_ordinal(),
            2,
            "reserved IDs cannot be reused after restart"
        );
        let recovered = SubagentRegistry::new(plane.registry.config.clone());
        recovered.restore_agents(plane.store.as_ref()).unwrap();
        let snapshot = recovered.agent_snapshot(&admitted.child_agent_id).unwrap();
        if proof == Some(true) {
            assert_eq!(snapshot.state, super::super::agents::AgentState::Inactive);
            assert!(snapshot.current_activation.is_none());
        } else {
            assert_eq!(
                snapshot.state,
                super::super::agents::AgentState::Unavailable
            );
            assert_eq!(snapshot.current_activation, Some(reserved.clone()));
            assert!(matches!(
                recovered.wait_agent(&admitted.child_agent_id).await,
                Err(super::super::agents::AgentControlError::Settlement)
            ));
        }
        assert_eq!(
            !recovered
                .state
                .lock()
                .unwrap()
                .has_recovery_obligation_for(&admitted.child_agent_id),
            proof == Some(true),
            "rollback proof {proof:?} gates the exact reserved activation"
        );
        assert_eq!(
            recovered.all_snapshots().len(),
            1,
            "reservation is not a committed activation"
        );
        if proof != Some(true) {
            let spawn = &plane.registry.config.spawn;
            let incarnation = crate::runtime::subagent::child_conversation_allocation_path(
                spawn.product_root.root(),
                &spawn.session_id,
                &admitted.child_conversation_id,
            )
            .join("physical-settlement")
            .join(reserved.as_str());
            std::fs::create_dir_all(&incarnation).unwrap();
            let lease = crate::runtime::subagent::physical_recovery::ChildPhysicalLease::for_test(
                incarnation,
                reserved.clone(),
                admitted.child_conversation_id.clone(),
            )
            .unwrap();
            lease.publish_quiescent().unwrap();
            assert_eq!(recovered.with_goal_idle(|| true), None);
            drop(lease);
            let proof = crate::runtime::subagent::physical_recovery::prove_after_release(
                &spawn.product_root,
                &spawn.session_id,
                &admitted.child_conversation_id,
                &reserved,
            )
            .unwrap()
            .expect("the exact inherited lease is released");
            // Retain only the exact proof descriptors, without inheriting any
            // unrelated descriptors from concurrently executing tests.
            let duplicate = proof.duplicate_for_test().unwrap();
            drop(proof);
            assert!(
                crate::runtime::subagent::physical_recovery::prove(
                    &spawn.product_root,
                    &spawn.session_id,
                    &admitted.child_conversation_id,
                    &reserved,
                )
                .unwrap()
                .is_none(),
                "the duplicated proof still owns the exact proof locks"
            );
            recovered.reconcile_recovered_settlements();
            {
                let state = recovered.state.lock().unwrap();
                assert!(state.recovery_pending.contains(&reserved));
                assert!(
                    state.recovery_inflight.is_empty(),
                    "the failed probe released its claim"
                );
                let agent = &state.agents[&admitted.child_agent_id];
                assert_eq!(agent.resuming.as_ref().unwrap().activation_id, reserved);
                assert!(state.has_recovery_obligation_for(&admitted.child_agent_id));
                assert!(!state.goal_idle_committing);
                assert!(state.ownership_committing.is_empty());
            }
            assert!(
                recovered.all_snapshots()[0].is_settled(),
                "the old activation is not the idle blocker"
            );
            assert!(!events(&plane).iter().any(|event| matches!(event,
                crate::events::types::RuntimeEvent::AgentActivationAdmission {
                    activation_id, phase: AgentActivationAdmissionPhase::RolledBack { physical_settlement_proven: true }, ..
                } if activation_id == &reserved)), "child release and an external proof are not durable rollback");
            assert_eq!(recovered.with_goal_idle(|| true), None);
            drop(duplicate);
            // Descriptor release is not the registry's durable settlement cut.
            // Join the existing recovery owner; never require its next Try probe
            // to win against a concurrent fork inheriting a CLOEXEC descriptor.
            recovered.wait_recovery_reconciliation().await;
            assert_eq!(
                recovered.unproven_settlements(),
                [] as [crate::runtime::identity::SubagentId; 0]
            );
            {
                let state = recovered.state.lock().unwrap();
                assert!(state.recovery_inflight.is_empty());
                assert!(state.agents[&admitted.child_agent_id].resuming.is_none());
            }
            assert!(
                !recovered
                    .state
                    .lock()
                    .unwrap()
                    .has_recovery_obligation_for(&admitted.child_agent_id)
            );
            assert_eq!(events(&plane).iter().filter(|event| matches!(event,
                crate::events::types::RuntimeEvent::AgentActivationAdmission {
                    activation_id, phase: AgentActivationAdmissionPhase::RolledBack { physical_settlement_proven: true }, ..
                } if activation_id == &reserved)).count(), 1);
            assert_eq!(recovered.with_goal_idle(|| true), Some(true));
            assert_eq!(
                recovered
                    .agent_snapshot(&admitted.child_agent_id)
                    .unwrap()
                    .state,
                AgentState::Inactive
            );
            let rollback = events(&plane).into_iter().find(|event| matches!(event, crate::events::types::RuntimeEvent::AgentActivationAdmission { activation_id, phase: AgentActivationAdmissionPhase::RolledBack { physical_settlement_proven: true }, .. } if activation_id == &reserved)).expect("the recovery owner commits exact proven rollback");
            assert!(matches!(
                rollback,
                crate::events::types::RuntimeEvent::AgentActivationAdmission {
                    origin: AgentActivationOrigin::ClientControl,
                    ..
                }
            ));
            let reopened_store = Arc::new(
                crate::durable::SqliteConversationStore::open(
                    plane.conversation_id.clone(),
                    &plane.dir.path().join("parent.sqlite"),
                )
                .unwrap(),
            );
            let mut config = plane.registry.config.clone();
            config.mailbox = ConversationInboundMailbox::over_store(reopened_store.clone());
            let reopened = SubagentRegistry::new(config);
            reopened.restore_agents(reopened_store.as_ref()).unwrap();
            assert_eq!(
                reopened.unproven_settlements(),
                [] as [crate::runtime::identity::SubagentId; 0]
            );
            assert_eq!(reopened.with_goal_idle(|| true), Some(true));
            let agent = reopened.agent_snapshot(&admitted.child_agent_id).unwrap();
            assert_eq!(agent.state, AgentState::Inactive);
            assert!(agent.current_activation.is_none());
            assert_eq!(reopened.state.lock().unwrap().next_ordinal, 3);
            assert_eq!(
                reopened.all_snapshots().len(),
                1,
                "reserved activation is never reattached or replayed"
            );
            let evidence =
                crate::runtime::recovery::RecoveryEvidence::reconstruct(plane.store.as_ref())
                    .unwrap();
            assert_eq!(
                crate::runtime::recovery::RecoveryPlan::classify(&evidence)
                    .reconcile(plane.store.as_ref(), &SystemClock)
                    .unwrap()
                    .highest_subagent_ordinal(),
                2
            );
        }
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn interrupted_authority_publication_reopens_without_logical_facts() {
    use super::super::super::physical_recovery::{AllocationBoundary, ParentPhysicalLease};
    for boundary in [
        AllocationBoundary::Created,
        AllocationBoundary::LeaseCreated,
        AllocationBoundary::Initialized,
        AllocationBoundary::Published,
    ] {
        let plane = plane_with_storage(4, true);
        let spawn = &plane.registry.config.spawn;
        let child = ConversationId::generate();
        let activation = SubagentId::for_conversation(&plane.conversation_id, 1);
        let result = ParentPhysicalLease::reserve_at_boundaries(
            &spawn.product_root,
            &spawn.session_id,
            &child,
            &activation,
            |at| {
                if at == boundary {
                    Err(std::io::Error::other("injected initialization failure"))
                } else {
                    Ok(())
                }
            },
        );
        assert!(
            result.is_err(),
            "no child/helper authority escaped at {boundary:?}"
        );
        for _ in 0..2 {
            let store = Arc::new(
                crate::durable::SqliteConversationStore::open(
                    plane.conversation_id.clone(),
                    &plane.dir.path().join("parent.sqlite"),
                )
                .unwrap(),
            );
            let mut config = plane.registry.config.clone();
            config.mailbox = ConversationInboundMailbox::over_store(store.clone());
            let recovered = SubagentRegistry::new(config);
            recovered.restore_agents(store.as_ref()).unwrap();
            recovered.wait_recovery_reconciliation().await;
            assert_eq!(recovered.state.lock().unwrap().next_ordinal, 2);
            assert_eq!(
                recovered.list_agents(MAX_AGENT_LIST_LIMIT).agents,
                [] as [(
                    crate::runtime::subagent::registry::agents::AgentSnapshot,
                    crate::runtime::subagent::registry::observation::SubagentSnapshot
                ); 0]
            );
            assert_eq!(
                recovered.all_snapshots(),
                [] as [crate::runtime::subagent::registry::observation::SubagentSnapshot; 0]
            );
            assert!(!recovered.owns_idle_work());
            assert_eq!(
                recovered.unproven_settlements(),
                [] as [crate::runtime::identity::SubagentId; 0]
            );
            assert_eq!(recovered.with_goal_idle(|| true), Some(true));
            assert_eq!(
                store.read_events(None, 128).unwrap().events,
                [] as [crate::events::types::RuntimeEventEnvelope; 0]
            );
            let version = *recovered.state_version.borrow();
            recovered.reconcile_recovered_settlements();
            assert_eq!(*recovered.state_version.borrow(), version);
            let (runtime, _) =
                crate::runtime::conversation_runtime::runtime_with_recovered_registry_for_test(
                    &plane.dir,
                    &plane.conversation_id,
                    &plane.registry.config.agent_id,
                    store,
                    recovered,
                )
                .await;
            runtime
                .rollback_preparation_outcome()
                .await
                .expect("drain outcome")
                .physical
                .unwrap();
            runtime.shutdown().await.unwrap();
            assert!(runtime.is_quiescent());
        }
        assert!(
            ParentPhysicalLease::reserve(
                &spawn.product_root,
                &spawn.session_id,
                &child,
                &activation
            )
            .is_err()
        );
        let next = SubagentId::for_conversation(&plane.conversation_id, 2);
        drop(
            ParentPhysicalLease::reserve(&spawn.product_root, &spawn.session_id, &child, &next)
                .unwrap(),
        );
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn persistent_child_result_belongs_to_concluding_terminal_attempt() {
    use crate::local_runtime::subagent_child::tests::persistent_answer_activation;
    for mode in ["refusal", "B", "narration", "guidance"] {
        let plane = plane_with_storage(4, true);
        let first_child = stage_exit0(&plane);
        let first = start(&plane, &start_spec("first activation")).await;
        let first_result =
            persistent_answer_activation(&plane.dir, first.child_conversation_id.clone(), "A")
                .await;
        assert_eq!(first_result.status, ChildResultStatus::Succeeded);
        assert_eq!(first_result.content.as_deref(), Some("A"));
        first_child
            .complete(first_result.status, first_result.content.as_deref())
            .await;
        plane
            .registry
            .wait_until_settled(&first.subagent_id)
            .await
            .unwrap();
        let mut child = stage_exit0(&plane);
        let (resumed, _) = tokio::join!(
            plane.registry.send_message(
                &first.child_agent_id,
                "later task",
                AgentActivationOrigin::ClientControl,
                crate::runtime::subagent::ActivationPermissions::new(
                    crate::runtime::types::ApprovalMode::FullAccess,
                    &std::collections::BTreeMap::new()
                ),
                CancellationSignal::new()
            ),
            child.accept_delegate()
        );
        let resumed = resumed.unwrap();
        assert_eq!(resumed.agent_id, first.child_agent_id);
        assert_ne!(resumed.activation_id, first.subagent_id);
        let current = plane.registry.snapshot(&resumed.activation_id).unwrap();
        assert_eq!(current.child_conversation_id, first.child_conversation_id);
        let result =
            persistent_answer_activation(&plane.dir, current.child_conversation_id, mode).await;
        let expected = match mode {
            "B" => Some("B"),
            "guidance" => Some("Concluding answer"),
            _ => None,
        };
        assert_eq!(result.content.as_deref(), expected);
        assert_eq!(
            result.status,
            if expected.is_some() {
                ChildResultStatus::Succeeded
            } else {
                ChildResultStatus::Failed
            }
        );
        if expected.is_none() {
            assert_eq!(
                result.diagnostic.as_deref(),
                Some("the attempt completed without a final answer")
            );
        }
        super::super::super::ipc::write_child_frame(&mut child.peer, &ChildFrame::Result(result))
            .await
            .unwrap();
        let terminal = plane
            .registry
            .wait_until_settled(&resumed.activation_id)
            .await
            .unwrap();
        assert_eq!(
            terminal.state,
            if expected.is_some() {
                SubagentState::Succeeded
            } else {
                SubagentState::Failed
            }
        );
        let pending = plane.store.select_pending_batch().unwrap().unwrap();
        let report = pending
            .items
            .iter()
            .find(|item| {
                item.correlation.as_deref()
                    == Some(
                        super::super::super::terminal_correlation(&resumed.activation_id).as_str(),
                    )
            })
            .unwrap();
        let text = report
            .message
            .content
            .iter()
            .filter_map(|block| match block {
                crate::message::types::UserContentBlock::Text(text) => Some(text.text.as_str()),
                _ => None,
            })
            .collect::<String>();
        assert!(text.contains(expected.unwrap_or("the attempt completed without a final answer")));
        assert_eq!(events(&plane).iter().filter(|event| matches!(event, crate::events::types::RuntimeEvent::SubagentTerminalPublished { subagent_id, .. } if *subagent_id == resumed.activation_id)).count(), 1);
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn published_initialization_error_retains_live_registry_obligation_until_exact_proof() {
    use super::super::super::physical_recovery::{AllocationBoundary, ParentPhysicalLease};
    let plane = plane_with_storage(4, true);
    let spawn = &plane.registry.config.spawn;
    let child = ConversationId::generate();
    let activation = SubagentId::for_conversation(&plane.conversation_id, 1);
    let path = super::super::super::child_conversation_allocation_path(
        spawn.product_root.root(),
        &spawn.session_id,
        &child,
    )
    .join("physical-settlement")
    .join(activation.as_str())
    .join("physical-settlement.json");
    let receipt = std::sync::Mutex::new(Vec::new());
    let allocation = ParentPhysicalLease::reserve_at_boundaries(
        &spawn.product_root,
        &spawn.session_id,
        &child,
        &activation,
        |at| {
            if at != AllocationBoundary::Published {
                return Ok(());
            }
            *receipt.lock().unwrap() = std::fs::read(&path)?;
            std::fs::write(&path, b"corrupt published evidence")?;
            Err(std::io::Error::other("failure after publication"))
        },
    );
    assert!(
        plane
            .registry
            .finish_physical_reservation(&child, &activation, allocation)
            .is_err()
    );
    assert!(plane.registry.owns_idle_work());
    assert_eq!(plane.registry.with_goal_idle(|| true), None);
    assert_eq!(
        plane.registry.unproven_settlements(),
        vec![activation.clone()]
    );
    assert_eq!(
        events(&plane),
        [] as [crate::events::types::RuntimeEvent; 0]
    );
    let reopened = SubagentRegistry::new(plane.registry.config.clone());
    reopened.restore_agents(plane.store.as_ref()).unwrap();
    assert_eq!(reopened.unproven_settlements(), vec![activation]);
    // The failed live publication has a reconciliation owner before the
    // original authority receipt is restored.
    let reconciled = plane.registry.wait_recovery_reconciliation();
    tokio::pin!(reconciled);
    assert!(futures_util::poll!(&mut reconciled).is_pending());
    std::fs::write(path, &*receipt.lock().unwrap()).unwrap();
    reconciled.await;
    reopened.wait_recovery_reconciliation().await;
    assert_eq!(plane.registry.with_goal_idle(|| true), Some(true));
    assert_eq!(reopened.with_goal_idle(|| true), Some(true));
    assert_eq!(
        events(&plane),
        [] as [crate::events::types::RuntimeEvent; 0]
    );
}

fn quiescent_child_incarnation(
    plane: &TestPlane,
    admitted: &SubagentAccepted,
) -> (
    std::path::PathBuf,
    crate::runtime::subagent::physical_recovery::ChildPhysicalLease,
) {
    let spawn = &plane.registry.config.spawn;
    let incarnation = crate::runtime::subagent::child_conversation_allocation_path(
        spawn.product_root.root(),
        &spawn.session_id,
        &admitted.child_conversation_id,
    )
    .join("physical-settlement")
    .join(admitted.subagent_id.as_str());
    std::fs::create_dir_all(&incarnation).unwrap();
    let lease = crate::runtime::subagent::physical_recovery::ChildPhysicalLease::for_test(
        incarnation.clone(),
        admitted.subagent_id.clone(),
        admitted.child_conversation_id.clone(),
    )
    .unwrap();
    lease.publish_quiescent().unwrap();
    (incarnation, lease)
}

fn assert_physical_receipt_retry_is_idempotent(plane: &TestPlane, admitted: &SubagentAccepted) {
    let retry = crate::runtime::subagent::physical_settlement_event(
        &plane.conversation_id,
        &admitted.subagent_id,
        &admitted.child_agent_id,
        Utc::now(),
    );
    let first_receipt = plane.store.append_event(retry.clone()).unwrap();
    let mut later = retry;
    later.timestamp += chrono::Duration::seconds(1);
    assert_eq!(
        plane.store.append_event(later).unwrap(),
        first_receipt,
        "a lost durable acknowledgement retries the exact committed receipt"
    );
}

fn assert_start_joins_recovery_owner(registry: &SubagentRegistry) {
    let completion = registry.recovery_reconciliation.subscribe();
    assert!(!*completion.borrow());
    registry.start_recovery_reconciliation();
    assert!(
        !completion.has_changed().unwrap(),
        "joining a parked owner must not start another completion publisher"
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
#[allow(clippy::too_many_lines)] // Two exact allocations and one causally parked shared owner.
async fn pre_reserved_wait_settles_independently_of_another_agents_recovery() {
    use crate::runtime::subagent::physical_recovery::ParentPhysicalLease;
    let plane = plane(4);
    let mut agents = Vec::new();
    for task in ["Agent A", "Agent B"] {
        let child = stage_exit0(&plane);
        let admitted = start(&plane, &spec(task)).await;
        child
            .complete(ChildResultStatus::Succeeded, Some("done"))
            .await;
        plane
            .registry
            .wait_until_settled(&admitted.subagent_id)
            .await
            .unwrap();
        agents.push(admitted);
    }
    let registry = &plane.registry;
    let spawn = &registry.config.spawn;
    let x = {
        let mut state = registry.state.lock().unwrap();
        let id = SubagentId::for_conversation(&plane.conversation_id, state.next_ordinal);
        state.next_ordinal += 1;
        id
    };
    let x_owner = ParentPhysicalLease::reserve(
        &spawn.product_root,
        &spawn.session_id,
        &agents[0].child_conversation_id,
        &x,
    )
    .unwrap();
    let x_lock = x_owner.duplicate_lock_for_test().unwrap();
    registry.retain_unreserved_allocation(&agents[0].child_conversation_id, &x);
    registry
        .state
        .lock()
        .unwrap()
        .recovery_proof_wait
        .insert(x.clone());
    drop(x_owner);
    let (entered, entry) = tokio::sync::oneshot::channel();
    let (release, released) = std::sync::mpsc::channel();
    registry.state.lock().unwrap().recovery_probe_hook = Some(Box::new(move || {
        entered.send(()).unwrap();
        released.recv().unwrap();
    }));
    registry.start_recovery_reconciliation();
    entry.await.unwrap(); // X's exact claim parks the shared worker off-lock.

    let gate = Arc::new(CommitBoundaryHook::default());
    registry.state.lock().unwrap().authority_install_hook = Some(gate.clone());
    let (retained, retained_lock) = tokio::sync::oneshot::channel();
    registry.state.lock().unwrap().resume_cleanup_hook = Some(Box::new(move |owner| {
        retained
            .send(owner.duplicate_lock_for_test().unwrap())
            .unwrap();
    }));
    let mut send = Box::pin(registry.send_message(
        &agents[1].child_agent_id,
        "cancel before Reserved",
        AgentActivationOrigin::ClientControl,
        crate::runtime::subagent::ActivationPermissions::new(
            crate::runtime::types::ApprovalMode::FullAccess,
            &std::collections::BTreeMap::new(),
        ),
        CancellationSignal::new(),
    ));
    assert!(futures_util::poll!(&mut send).is_pending());
    gate.wait_until_entered();
    let mut wait = Box::pin(registry.wait_agent(&agents[1].child_agent_id));
    assert!(futures_util::poll!(&mut wait).is_pending());
    let mut interrupt = Box::pin(registry.interrupt_agent(&agents[1].child_agent_id));
    assert!(futures_util::poll!(&mut interrupt).is_pending());
    let y = registry.state.lock().unwrap().agents[&agents[1].child_agent_id]
        .resuming
        .as_ref()
        .unwrap()
        .activation_id
        .clone();
    // Arm exact blocking proof acquisition before admission can publish Y.
    registry
        .state
        .lock()
        .unwrap()
        .recovery_proof_wait
        .insert(y.clone());
    gate.release();
    let y_lock = retained_lock.await.unwrap();
    let mut changes = registry.state_version.subscribe();
    tokio::time::timeout(std::time::Duration::from_secs(5), async {
        loop {
            changes.borrow_and_update();
            {
                let state = registry.state.lock().unwrap();
                if state.recovery_pending.contains(&y)
                    && state.recovery_inflight.contains(&y)
                    && !state.recovery_proof_wait.contains(&y)
                {
                    break;
                }
            }
            changes.changed().await.unwrap();
        }
    })
    .await
    .unwrap();
    assert!(futures_util::poll!(&mut wait).is_pending());
    // Explicit unlock releases this test-owned description even if an unrelated
    // spawn transiently inherited a duplicate. No drop=>next-Try assumption.
    y_lock.unlock().unwrap();
    drop(y_lock);
    // The positive proof and its retained locks flow through the real exact
    // obligation settlement while X's independent worker remains parked.
    // Observe the admission owner's exact completion, never start a competing
    // pass (which correctly skips obligations already claimed by that owner).
    tokio::time::timeout(std::time::Duration::from_secs(5), async {
        loop {
            changes.borrow_and_update();
            {
                let state = registry.state.lock().unwrap();
                if !state.recovery_pending.contains(&y) && !state.recovery_inflight.contains(&y) {
                    break;
                }
            }
            changes.changed().await.unwrap();
        }
    })
    .await
    .unwrap();
    {
        let state = registry.state.lock().unwrap();
        assert!(!state.recovery_pending.contains(&y));
        assert!(!state.recovery_inflight.contains(&y));
        assert!(state.recovery_pending.contains(&x));
    }
    let result = tokio::time::timeout(std::time::Duration::from_secs(5), &mut wait)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(result.activation_id, Some(y.clone()));
    assert!(result.outcome.is_none());
    assert!(interrupt.await.unwrap().outcome.is_none());
    assert!(send.await.is_err());
    assert!(
        !*registry.recovery_reconciliation.borrow(),
        "X's worker is still parked"
    );
    assert_eq!(registry.unproven_settlements(), vec![x.clone()]);
    assert_eq!(
        registry
            .agent_snapshot(&agents[1].child_agent_id)
            .unwrap()
            .state,
        AgentState::Inactive
    );
    assert_eq!(registry.with_goal_idle(|| true), None);
    assert!(!events(&plane).iter().any(|event| matches!(event,
        crate::events::types::RuntimeEvent::AgentActivationAdmission { activation_id, .. }
        if activation_id == &y)));
    x_lock.unlock().unwrap();
    drop(x_lock);
    release.send(()).unwrap();
    registry.wait_recovery_reconciliation().await;
    assert_eq!(
        registry.unproven_settlements(),
        [] as [crate::runtime::identity::SubagentId; 0]
    );
    assert_eq!(registry.with_goal_idle(|| true), Some(true));
}

#[tokio::test]
async fn t15_t20_recovered_agent_installs_its_selected_source_before_any_publication() {
    let plane = plane(4);
    let child = stage_exit0(&plane);
    let admitted = start(&plane, &spec("recovered source ownership")).await;
    child
        .complete(ChildResultStatus::Succeeded, Some("done"))
        .await;
    plane
        .registry
        .wait_until_settled(&admitted.subagent_id)
        .await
        .unwrap();
    let original_cut = plane.store.observation_read_cut().unwrap();
    let original_journal = plane.store.read_events(None, 32).unwrap();
    assert_eq!(
        original_journal.events.last().unwrap().sequence,
        original_cut.read.journal
    );
    let recovered = recovered_registry(&plane);
    let expected = recovered.agent_snapshot(&admitted.child_agent_id).unwrap();
    assert_eq!(expected.state, AgentState::Inactive);
    assert_eq!(expected.latest_activation, admitted.subagent_id);
    let cut = recovered.observation_cut();
    assert_eq!(cut.total, 1);
    let page = recovered.observation_sources_page(cut, 0, 32).unwrap();
    assert_eq!(page.items.len(), 1);
    assert!(page.next_offset.is_none());
    let source = &page.items[0];
    source.with_value(|view| {
        assert!(
            recovered.state.try_lock().is_ok(),
            "source reads release native owner lock"
        );
        assert_eq!(view.agent_id, &admitted.child_agent_id);
        assert_eq!(view.child_conversation_id, &admitted.child_conversation_id);
        assert_eq!(view.activation_id, &admitted.subagent_id);
        assert_eq!(view.state, expected.state);
        assert!(view.current_activation.is_none());
    });
    let selected = source
        .indexed()
        .unwrap()
        .read(&["activation_id".into()], 0, 256)
        .unwrap();
    assert!(selected.next_offset.is_none());
    assert_eq!(
        serde_json::from_slice::<SubagentId>(&selected.bytes).unwrap(),
        admitted.subagent_id
    );
    recovered
        .with_observation_source_by_id(cut, &admitted.child_agent_id, |same| {
            assert!(Arc::ptr_eq(&same.layout, &source.layout));
            assert_eq!(
                same.direct_text(&["agent_id".into()]),
                Some(admitted.child_agent_id.as_str())
            );
        })
        .unwrap();
    assert_eq!(
        recovered.observation_cut(),
        cut,
        "selected reads cannot publish a new cut"
    );
    assert_eq!(plane.store.observation_read_cut().unwrap(), original_cut);
    assert_eq!(plane.store.read_events(None, 32).unwrap(), original_journal);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn indexed_restoration_checks_selected_metadata_and_preserves_journal_order() {
    use crate::durable::{CanonicalStore, ConversationStoreError, presentation::all_facts};
    use rusqlite::Connection;

    let plane = plane_with_storage(4, true);
    plane.store.initialize(&[]).unwrap();
    for index in 0..3 {
        crate::durable::sqlite::append_completed_turns(&plane.store, index * 2, 1, false);
        let child = stage_exit0(&plane);
        let accepted = start(&plane, &spec(&format!("indexed child {index}"))).await;
        child
            .complete(ChildResultStatus::Succeeded, Some("done"))
            .await;
        plane
            .registry
            .wait_until_settled(&accepted.subagent_id)
            .await
            .unwrap();
        crate::durable::sqlite::append_completed_turns(&plane.store, index * 2 + 1, 1, true);
    }

    let kinds = super::super::agents::SUBAGENT_LIFECYCLE_KINDS;
    let indexed = all_facts(plane.store.as_ref(), kinds).unwrap();
    let mut cursor = None;
    let mut full = Vec::new();
    loop {
        let page = plane.store.read_events(cursor, 7).unwrap();
        if page.events.is_empty() {
            break;
        }
        cursor = page.next_sequence;
        full.extend(page.events.into_iter().filter(|event| {
            let value = serde_json::to_value(&event.event).unwrap();
            kinds.contains(&value["type"].as_str().unwrap())
        }));
    }
    assert!(indexed.len() >= 6);
    assert_eq!(indexed, full);
    let expected = recovered_registry(&plane).all_snapshots();
    assert_eq!(expected.len(), 3);
    assert_eq!(recovered_registry(&plane).all_snapshots(), expected);

    let db = Connection::open(plane.dir.path().join("parent.sqlite")).unwrap();
    db.pragma_update(None, "foreign_keys", false).unwrap();
    let sequence = indexed
        .iter()
        .find(|event| {
            matches!(
                event.event,
                crate::events::types::RuntimeEvent::SubagentOwnershipCommitted { .. }
            )
        })
        .unwrap()
        .sequence;
    for (column, replacement) in [
        ("wire_sequence", "wire_sequence + 1000000"),
        ("event_id", "'tampered-event'"),
        ("wire_conversation_id", "'tampered-conversation'"),
        ("attempt_id", "'tampered-attempt'"),
        ("turn_id", "'tampered-turn'"),
    ] {
        let original: rusqlite::types::Value = db
            .query_row(
                &format!("SELECT {column} FROM entries WHERE wire_sequence = ?1"),
                [sequence],
                |row| row.get(0),
            )
            .unwrap();
        db.execute(
            &format!("UPDATE entries SET {column} = {replacement} WHERE wire_sequence = ?1"),
            [sequence],
        )
        .unwrap();
        let old_error = plane.store.read_events(None, 10000).unwrap_err();
        let restored = SubagentRegistry::new(plane.registry.config.clone());
        let new_error = restored.restore_agents(plane.store.as_ref()).unwrap_err();
        assert!(
            matches!(old_error, ConversationStoreError::InvalidReference(_)),
            "{column}: {old_error:?}"
        );
        assert!(
            matches!(new_error, ConversationStoreError::InvalidReference(_)),
            "{column}: {new_error:?}"
        );
        let changed_sequence = if column == "wire_sequence" {
            sequence + 1_000_000
        } else {
            sequence
        };
        db.execute(
            &format!("UPDATE entries SET {column} = ?1 WHERE wire_sequence = ?2"),
            rusqlite::params![original, changed_sequence],
        )
        .unwrap();
    }
    assert_eq!(recovered_registry(&plane).all_snapshots(), expected);
}
