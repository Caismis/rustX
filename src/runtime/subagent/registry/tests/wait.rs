//! Model waits observe committed input and exact activation settlement independently.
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
    // The earlier notice and report are one independent wake, still unreported.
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
