use super::*;
use crate::message::content::TextBlock;
use crate::message::types::{InboundKind, UserContentBlock, UserMessageBlock, UserSource};
use crate::runtime::identity::MessageId;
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
    use crate::message::types::{ContentBlockIndex, ToolCallOccurrenceRef};
    use crate::runtime::identity::AttemptId;
    use crate::tools::types::ToolInvocationId;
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
) -> crate::tools::types::ToolExecutionResult {
    let cancellation =
        crate::agent::cancellation::AgentCancellation::new(CancellationReason::UserRequested);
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
    use crate::durable::wait::NativeWaitStore;
    use crate::tools::types::ToolResultContent;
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
    use crate::tools::types::ToolResultContent;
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
    use crate::tools::types::ToolResultContent;
    let plane = plane(4);
    let registry = &plane.registry;
    let child = stage_exit0(&plane);
    let admitted = start(&plane, &spec("timeout")).await;
    let cancellation =
        crate::agent::cancellation::AgentCancellation::new(CancellationReason::UserRequested);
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
    use crate::tools::types::ToolResultContent;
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
        "\n".repeat(crate::runtime::subagent::REPORT_INLINE_BYTES / 2)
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
