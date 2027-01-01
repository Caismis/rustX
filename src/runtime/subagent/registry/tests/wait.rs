use super::*;
use crate::runtime::identity::MessageId;
use rustx_transcript::message::content::TextBlock;
use rustx_transcript::message::types::{
    InboundKind, UserContentBlock, UserMessageBlock, UserSource,
};
use std::time::Duration;

const TIMEOUT: Duration = Duration::from_secs(30);

fn enqueue(registry: &SubagentRegistry, id: &str, source: UserSource) {
    registry
        .config
        .mailbox
        .enqueue(UserMessageBlock {
            id: MessageId::new(id),
            source,
            kind: InboundKind::Message,
            content: vec![UserContentBlock::Text(TextBlock { text: id.into() })],
            timestamp: Some(chrono::Utc::now()),
        })
        .unwrap();
}

#[tokio::test(start_paused = true)]
async fn pending_messages_wake_once_without_adoption_or_stealing_the_coordinator_permit() {
    let plane = plane(4);
    let registry = &plane.registry;
    let sender = AgentId::new("sender");
    enqueue(
        registry,
        "first",
        UserSource::Agent {
            agent_id: sender.clone(),
        },
    );
    assert!(
        matches!(registry.wait_agent_event(None, TIMEOUT).await.unwrap(),
        AgentWaitEvent::Message { agent_id: Some(id), summary } if id == sender && summary == "first")
    );
    let wake = registry.config.mailbox.wake();
    let mut permit = Box::pin(wake.notified());
    assert!(futures_util::poll!(&mut permit).is_ready());
    let mut wait = Box::pin(registry.wait_agent_event(None, TIMEOUT));
    assert!(futures_util::poll!(&mut wait).is_pending());
    enqueue(registry, "second", UserSource::Human);
    assert!(matches!(
        wait.await.unwrap(),
        AgentWaitEvent::UserInput(None)
    ));
    let mut idle = Box::pin(registry.wait_agent_event(None, Duration::from_millis(1)));
    assert!(futures_util::poll!(&mut idle).is_pending());
    tokio::time::advance(Duration::from_millis(1)).await;
    assert!(matches!(
        idle.await.unwrap(),
        AgentWaitEvent::TimedOut(None)
    ));
    assert_eq!(
        registry
            .config
            .mailbox
            .select_pending_batch()
            .unwrap()
            .unwrap()
            .items
            .len(),
        2
    );
}

#[tokio::test]
async fn a_new_steer_cannot_hide_earlier_queued_input_or_wake_a_dropped_waiter() {
    let plane = plane(4);
    let registry = &plane.registry;
    let mut cancelled = Box::pin(registry.wait_agent_event(None, TIMEOUT));
    assert!(futures_util::poll!(&mut cancelled).is_pending());
    drop(cancelled);
    registry
        .config
        .mailbox
        .enqueue(UserMessageBlock {
            id: MessageId::new("queued"),
            source: UserSource::Human,
            kind: InboundKind::QueuedMessage,
            content: vec![UserContentBlock::Text(TextBlock {
                text: "queued".into(),
            })],
            timestamp: Some(chrono::Utc::now()),
        })
        .unwrap();
    enqueue(registry, "steer", UserSource::Human);
    for _ in 0..2 {
        let mut wait = Box::pin(registry.wait_agent_event(None, TIMEOUT));
        assert!(matches!(
            futures_util::poll!(&mut wait),
            std::task::Poll::Ready(Ok(AgentWaitEvent::UserInput(None)))
        ));
    }
    let mut wait = Box::pin(registry.wait_agent_event(None, TIMEOUT));
    assert!(futures_util::poll!(&mut wait).is_pending());
}

#[tokio::test]
async fn targeted_wait_ignores_other_agents_and_keeps_the_captured_identity_on_early_wake() {
    let plane = plane(4);
    let registry = &plane.registry;
    let mut child = stage_exit0(&plane);
    let admitted = start(&plane, &spec("first")).await;
    child.accept_delegate().await;
    let id = &admitted.child_agent_id;
    let mut targeted = Box::pin(registry.wait_agent_event(Some(id), TIMEOUT));
    assert!(futures_util::poll!(&mut targeted).is_pending());
    let other = stage_exit0(&plane);
    let second = start(&plane, &spec("other")).await;
    other
        .complete(ChildResultStatus::Succeeded, Some("second report"))
        .await;
    registry
        .wait_until_settled(&second.subagent_id)
        .await
        .unwrap();
    assert!(futures_util::poll!(&mut targeted).is_pending());
    enqueue(registry, "steer", UserSource::Human);
    assert!(
        matches!(targeted.await.unwrap(), AgentWaitEvent::UserInput(Some((agent, activation, AgentState::Active)))
        if &agent == id && activation == admitted.subagent_id)
    );
    assert!(
        matches!(registry.wait_agent_event(None, TIMEOUT).await.unwrap(), AgentWaitEvent::Completed(snapshot)
        if snapshot.subagent_id == second.subagent_id && snapshot.state == SubagentState::Succeeded)
    );
    let mut waiting = Box::pin(registry.wait_agent_event(None, TIMEOUT));
    assert!(futures_util::poll!(&mut waiting).is_pending());
    assert!(
        matches!(registry.wait_agent_event(Some(id), Duration::from_millis(1)).await.unwrap(),
        AgentWaitEvent::TimedOut(Some((agent, activation, AgentState::Active))) if &agent == id && activation == admitted.subagent_id)
    );
    child
        .send_result(ChildResultStatus::Succeeded, Some("first report"))
        .await;
    drop(child);
    assert!(
        matches!(waiting.await.unwrap(), AgentWaitEvent::Completed(snapshot)
        if snapshot.subagent_id == admitted.subagent_id && snapshot.is_settled())
    );
    assert!(
        matches!(registry.wait_agent_event(Some(id), TIMEOUT).await.unwrap(), AgentWaitEvent::Completed(snapshot)
        if snapshot.subagent_id == admitted.subagent_id && snapshot.is_settled())
    );
}

#[tokio::test]
async fn attempt_budget_outcomes_survive_terminal_publication_and_reopen() {
    for (outcome, expected) in [
        (ChildResultStatus::TimedOut, SubagentState::TimedOut),
        (
            ChildResultStatus::LimitExceeded,
            SubagentState::LimitExceeded,
        ),
    ] {
        let plane = plane(4);
        let child = stage_exit0(&plane);
        let admitted = start(&plane, &spec("bounded activation")).await;
        child.complete(outcome, None).await;
        let settled = plane
            .registry
            .wait_until_settled(&admitted.subagent_id)
            .await
            .unwrap();
        assert!(settled.is_settled());
        assert_eq!(settled.state, expected);
        let restored = recovered_registry(&plane);
        assert!(
            matches!(restored.wait_agent_event(Some(&admitted.child_agent_id), TIMEOUT).await.unwrap(),
            AgentWaitEvent::Completed(snapshot) if snapshot.state == expected && snapshot.subagent_id == admitted.subagent_id)
        );
    }
}

fn native_wait(plane: &TestPlane, sequence: u32) -> crate::runtime::wait::NativeWait {
    use crate::runtime::identity::AttemptId;
    use rustx_transcript::message::types::{ContentBlockIndex, ToolCallOccurrenceRef};
    use rustx_transcript::tools::types::ToolInvocationId;
    let attempt = AttemptId::new("agent-wait");
    crate::runtime::wait::NativeWait::new(
        plane.store.clone(),
        attempt.clone(),
        ToolInvocationId::Programmatic {
            attempt_id: attempt,
            parent: ToolCallOccurrenceRef::new(
                MessageId::new("agent-parent"),
                ContentBlockIndex::new(0),
            ),
            child_sequence: sequence,
        },
        Arc::new(|_| {}),
    )
}

pub(super) async fn observe(
    plane: &TestPlane,
    registry: &SubagentRegistry,
    target: Option<&AgentId>,
    sequence: u32,
) -> rustx_transcript::tools::types::ToolExecutionResult {
    let cancellation =
        rustx_host::cancellation::AgentCancellation::new(CancellationReason::UserRequested);
    let bound = target.map(|id| {
        registry
            .bind_agent(
                registry.agent_task_name(id).unwrap().as_str(),
                crate::runtime::subagent::AgentOperation::Wait,
            )
            .unwrap()
    });
    registry
        .observe_agent(
            bound.as_ref(),
            TIMEOUT,
            native_wait(plane, sequence),
            &cancellation.execution_cancellation(),
            crate::tools::native::agents::wait_outcome,
        )
        .await
}

#[tokio::test]
async fn concurrent_waits_claim_human_input_once_without_adopting_messages_on_replay() {
    use rustx_transcript::tools::types::ToolResultContent;
    let plane = plane(4);
    let child = stage_exit0(&plane);
    let admitted = start(&plane, &spec("wait")).await;
    let registry = &plane.registry;
    let mut targeted = Box::pin(observe(&plane, registry, Some(&admitted.child_agent_id), 1));
    let mut other = Box::pin(observe(&plane, registry, None, 2));
    assert!(futures_util::poll!(&mut targeted).is_pending());
    assert!(futures_util::poll!(&mut other).is_pending());
    enqueue(registry, "first", UserSource::Human);
    let first = targeted.await;
    assert!(
        matches!(&first.content[..],[ToolResultContent::Json{value}] if value["reason"]=="user_input" && value["activation_id"]==plane.registry.activation_ref(&admitted.subagent_id))
    );
    assert!(futures_util::poll!(&mut other).is_pending());
    enqueue(registry, "second", UserSource::Human);
    let second = other.await;
    assert!(
        matches!(&second.content[..],[ToolResultContent::Json{value}] if value["reason"]=="user_input" && value.get("activation_id").is_none())
    );
    let claims = plane.store.observation_claims().unwrap();
    assert_eq!(claims.human_input, 2);
    assert_eq!(
        registry
            .config
            .mailbox
            .select_pending_batch()
            .unwrap()
            .unwrap()
            .items
            .len(),
        2
    );
    child.complete(ChildResultStatus::Succeeded, None).await;
    registry
        .wait_until_settled(&admitted.subagent_id)
        .await
        .unwrap();
    let recovered = recovered_registry(&plane);
    assert_eq!(
        observe(&plane, &recovered, Some(&admitted.child_agent_id), 1).await,
        first
    );
    assert_eq!(observe(&plane, &recovered, None, 2).await, second);
    assert_eq!(plane.store.observation_claims().unwrap(), claims);
}

#[tokio::test]
async fn competing_waits_collect_one_report_and_replay_only_the_winning_receipt() {
    use rustx_transcript::tools::types::ToolResultContent;
    let plane = plane(4);
    let registry = &plane.registry;
    let child = stage_exit0(&plane);
    let admitted = start(&plane, &spec("collect")).await;
    let target = Some(&admitted.child_agent_id);
    let mut targeted = Box::pin(observe(&plane, registry, target, 1));
    let mut any = Box::pin(observe(&plane, registry, None, 2));
    assert!(futures_util::poll!(&mut targeted).is_pending());
    assert!(futures_util::poll!(&mut any).is_pending());
    child
        .complete(ChildResultStatus::Succeeded, Some("collected report"))
        .await;
    let winner = any.await;
    assert!(
        matches!(&winner.content[..], [ToolResultContent::Json { value }] if value["report"] == "collected report")
    );
    let status = targeted.await;
    assert!(
        matches!(&status.content[..], [ToolResultContent::Json { value }] if value["status"] == "completed" && value.get("report").is_none())
    );
    assert!(
        registry
            .config
            .mailbox
            .select_pending_batch()
            .unwrap()
            .is_none()
    );
    let recovered = recovered_registry(&plane);
    assert_eq!(observe(&plane, &recovered, None, 2).await, winner);
    assert_eq!(observe(&plane, &recovered, target, 1).await, status);
    assert!(
        recovered
            .config
            .mailbox
            .select_pending_batch()
            .unwrap()
            .is_none()
    );
}

#[tokio::test]
async fn timed_out_wait_does_not_collect_a_later_terminal_report() {
    use rustx_transcript::tools::types::ToolResultContent;
    let plane = plane(4);
    let registry = &plane.registry;
    let child = stage_exit0(&plane);
    let admitted = start(&plane, &spec("timeout")).await;
    let cancellation =
        rustx_host::cancellation::AgentCancellation::new(CancellationReason::UserRequested);
    let timeout = registry
        .observe_agent(
            None,
            Duration::from_millis(1),
            native_wait(&plane, 1),
            &cancellation.execution_cancellation(),
            crate::tools::native::agents::wait_outcome,
        )
        .await;
    assert!(
        matches!(&timeout.content[..], [ToolResultContent::Json { value }] if value["reason"] == "timed_out")
    );
    child
        .complete(ChildResultStatus::Succeeded, Some("later report"))
        .await;
    registry
        .wait_until_settled(&admitted.subagent_id)
        .await
        .unwrap();
    let pending = registry
        .config
        .mailbox
        .select_pending_batch()
        .unwrap()
        .unwrap();
    assert_eq!(pending.items.len(), 1);
    assert!(
        matches!(&pending.items[0].message.content[..], [UserContentBlock::Text(text)] if text.text == "later report")
    );
}

#[tokio::test]
async fn untargeted_wait_stays_parked_after_a_targeted_wait_collects_the_result() {
    use rustx_transcript::tools::types::ToolResultContent;
    let plane = plane(4);
    let registry = &plane.registry;
    let child = stage_exit0(&plane);
    let admitted = start(&plane, &spec("targeted")).await;
    let mut any = Box::pin(observe(&plane, registry, None, 1));
    assert!(futures_util::poll!(&mut any).is_pending());
    child
        .complete(ChildResultStatus::Succeeded, Some("targeted answer"))
        .await;
    let winner = observe(&plane, registry, Some(&admitted.child_agent_id), 2).await;
    assert!(
        matches!(&winner.content[..], [ToolResultContent::Json { value }] if value["report"] == "targeted answer")
    );
    assert!(futures_util::poll!(&mut any).is_pending());
    enqueue(registry, "next", UserSource::Human);
    assert!(
        matches!(&any.await.content[..], [ToolResultContent::Json { value }] if value["reason"] == "user_input")
    );
}

#[tokio::test]
async fn scheduled_prompt_stays_queued_without_interrupting_an_agent_wait() {
    use crate::runtime::identity::{SessionId, SessionNodeId};
    use crate::scheduler::{
        ScheduleAdmission, ScheduleBinding, ScheduleClaim, ScheduleContext, ScheduleId,
        SchedulePayload, ScheduleTarget, ScheduleTriggerId,
    };
    let plane = plane(4);
    let binding = ScheduleBinding {
        session_id: SessionId::generate(),
        node_id: SessionNodeId::new("node_01900000-0000-7000-8000-000000000001"),
        conversation_id: plane.conversation_id.clone(),
    };
    let claim = ScheduleClaim {
        trigger: ScheduleTriggerId {
            schedule_id: ScheduleId("wait-test".into()),
            admission_revision: 1,
            occurrence_utc: chrono::Utc::now(),
        },
        target_session_id: binding.session_id.clone(),
        target: ScheduleTarget::Session {
            session_id: binding.session_id.clone(),
        },
        context: ScheduleContext {
            binding: binding.clone(),
            settings: serde_json::json!({}),
            workspace_id: None,
        },
        payload: SchedulePayload::Prompt {
            prompt: "independent task".into(),
        },
    };
    assert!(matches!(
        plane
            .store
            .admit_scheduled_target(&binding, &claim, &SystemClock)
            .unwrap(),
        ScheduleAdmission::Admitted { .. }
    ));
    let mut wait = Box::pin(plane.registry.wait_agent_event(None, TIMEOUT));
    assert!(futures_util::poll!(&mut wait).is_pending());
    enqueue(&plane.registry, "human", UserSource::Human);
    assert!(matches!(
        wait.await.unwrap(),
        AgentWaitEvent::UserInput(None)
    ));
    let pending = plane
        .registry
        .config
        .mailbox
        .select_pending_batch()
        .unwrap()
        .unwrap();
    assert!(
        pending
            .items
            .iter()
            .any(|item| item.message.id == claim.trigger.message_id())
    );
}

#[tokio::test]
async fn oversized_wait_json_leaves_the_complete_child_report_in_the_inbox() {
    let plane = plane(4);
    let registry = &plane.registry;
    let child = stage_exit0(&plane);
    let admitted = start(&plane, &spec("long")).await;
    let report = format!(
        "{}end",
        "\n".repeat(rustx_events::runtime::subagent::REPORT_INLINE_BYTES / 2)
    );
    child
        .complete(ChildResultStatus::Succeeded, Some(&report))
        .await;
    registry
        .wait_until_settled(&admitted.subagent_id)
        .await
        .unwrap();
    let receipt = observe(&plane, registry, None, 1).await;
    assert!(
        receipt
            .model_facing_projection()
            .as_text()
            .contains("remains in the inbox")
    );
    let batch = registry
        .config
        .mailbox
        .select_pending_batch()
        .unwrap()
        .unwrap();
    assert_eq!(batch.items.len(), 1);
    assert!(
        matches!(&batch.items[0].message.content[..], [UserContentBlock::Text(text)] if text.text == report)
    );
    let mut another = Box::pin(observe(&plane, registry, None, 2));
    assert!(futures_util::poll!(&mut another).is_pending());
}

#[allow(clippy::too_many_lines)]
async fn delivery_race(detach: bool, late: bool) {
    use rustx_events::runtime::subagent::{AgentActivationOrigin, ReportMode};
    use rustx_session::wait::{DeliveryState, Observation};
    use rustx_transcript::tools::types::ToolResultContent;
    let plane = plane_with_storage(4, true);
    let child = stage_exit0(&plane);
    let mut request = spec("immediate completion");
    let wait = crate::runtime::wait::NativeWait::direct(
        plane.store.clone(),
        crate::runtime::identity::AttemptId::new("agent-wait"),
        request.admission.origin.invocation_id().unwrap().clone(),
        &rustx_transcript::message::types::ToolCallOccurrenceRef::new(
            MessageId::new("owner"),
            rustx_transcript::message::types::ContentBlockIndex::new(0),
        ),
    );
    request.admission.origin = AgentActivationOrigin::CreationTool {
        invocation_id: wait.owner.invocation.clone(),
        delivery: crate::tools::native::agents::delivery(
            (!late).then_some(&wait),
            ReportMode::Once,
        ),
    };
    let admitted = start(&plane, &request).await;
    let id = &admitted.subagent_id;
    let owner = &wait.owner;
    if late {
        child
            .complete(ChildResultStatus::Succeeded, Some("final evidence"))
            .await;
        plane.registry.wait_until_settled(id).await.unwrap();
        wait.observe(
            TIMEOUT,
            Observation::Delegation {
                activation: id.clone(),
                delivery: DeliveryState::Waiting,
            },
        )
        .unwrap();
        assert!(
            plane
                .registry
                .config
                .mailbox
                .select_pending_batch()
                .unwrap()
                .is_none(),
            "fast completion reached the inbox before waiter registration"
        );
        return;
    }
    assert!(
        matches!(plane.store.observation_wait(owner).unwrap().map(|w|w.subject),
        Some(Observation::Delegation {activation, delivery: DeliveryState::Waiting}) if activation == *id)
    );
    if detach {
        plane
            .store
            .detach_delegation(owner, DeliveryState::UserInput)
            .unwrap();
    }
    child
        .complete(ChildResultStatus::Succeeded, Some("final evidence"))
        .await;
    let settled = plane.registry.wait_until_settled(id).await.unwrap();
    assert!(settled.is_settled());
    let reopened = Arc::new(
        rustx_session::Session::open(
            plane.conversation_id.clone(),
            &plane.dir.path().join("parent.sqlite"),
        )
        .unwrap(),
    );
    let mut config = plane.registry.config.clone();
    config.mailbox = ConversationInboundMailbox::for_session(reopened.clone());
    let registry = SubagentRegistry::new(config);
    registry.restore_agents(reopened.as_ref()).unwrap();
    let state = if detach {
        DeliveryState::UserInput
    } else {
        DeliveryState::Collected
    };
    reopened
        .detach_delegation(owner, DeliveryState::Expired)
        .unwrap();
    assert!(
        matches!(reopened.observation_wait(owner).unwrap().unwrap().subject,
        Observation::Delegation {activation, delivery} if activation == *id && delivery == state)
    );
    let cancellation =
        rustx_host::cancellation::AgentCancellation::new(CancellationReason::UserRequested);
    let mut replay = wait.clone();
    replay.store = reopened.clone();
    let result = crate::tools::native::agents::replay(
        &registry,
        Some(&replay),
        &cancellation.execution_cancellation(),
    )
    .await
    .unwrap();
    let [ToolResultContent::Json { value }] = result.content.as_slice() else {
        panic!("{result:?}")
    };
    assert_eq!(value.get("report").is_some(), !detach);
    let original = reopened
        .agent_answer(id)
        .unwrap()
        .unwrap()
        .report
        .unwrap()
        .source
        .message_id;
    for _ in 0..2 {
        let answer = crate::tools::native::agents::answer(&registry, &admitted.child_agent_id, id)
            .await
            .unwrap();
        assert_eq!(answer["message_id"], serde_json::json!(original));
        assert_eq!(answer["report"], "final evidence");
        assert_eq!(
            registry
                .config
                .mailbox
                .select_pending_batch()
                .unwrap()
                .map_or(0, |batch| batch.items.len()),
            usize::from(detach)
        );
    }
    assert_eq!(registry.agent_page(None, false, 10).agents.len(), 0);
    assert_eq!(registry.agent_page(None, true, 10).agents.len(), 1);
    assert_eq!(
        events(&plane)
            .iter()
            .filter(|event| matches!(
                event,
                rustx_events::types::RuntimeEvent::SubagentOwnershipCommitted { .. }
            ))
            .count(),
        1
    );
    assert_eq!(
        events(&plane)
            .iter()
            .filter(|event| matches!(
                event,
                rustx_events::types::RuntimeEvent::SubagentTerminalPublished { .. }
            ))
            .count(),
        1
    );
}

#[tokio::test]
async fn inline_completion_is_collected_before_the_worker_returns() {
    delivery_race(false, false).await;
}

#[tokio::test]
async fn detached_delivery_survives_reopen_once() {
    delivery_race(true, false).await;
}

#[tokio::test]
#[should_panic(expected = "fast completion reached the inbox before waiter registration")]
async fn opening_the_start_gate_before_registration_loses_the_inline_report() {
    delivery_race(false, true).await;
}
