use super::*;
use crate::message::content::UploadedFileRef;
use crate::runtime::subagent::MAX_GUIDANCE_BYTES;

const FILE_COUNT: usize = 32;

fn attachments(count: usize) -> Vec<UploadedFileRef> {
    (0..count)
        .map(|index| UploadedFileRef {
            batch_id: "trusted-domain-fixture".into(),
            name: format!("attachment-{index}.txt"),
        })
        .collect()
}

async fn reject_without_effects(plane: &TestPlane, agent: &AgentId) {
    let before = plane.registry.agent_snapshot(agent).unwrap();
    let journal = serde_json::to_value(events(plane)).unwrap();
    let admission = || {
        let state = plane.registry.state.lock().unwrap();
        (
            state.next_ordinal,
            state.records.len(),
            state.prepared_policies.len(),
            state.staged_overrides.len(),
        )
    };
    let before_admission = admission();
    let oversized = "x".repeat(MAX_GUIDANCE_BYTES + 1);
    // This must return before reserving an activation, preparing a child or
    // scheduling a guidance write. There is no executor yield to hide a task.
    let mut rejected = Box::pin(plane.registry.send_message_with_attachments(
        agent,
        &oversized,
        &[],
        AgentActivationOrigin::ClientControl,
        crate::runtime::subagent::ActivationPermissions::new(
            crate::runtime::types::ApprovalMode::FullAccess,
            &std::collections::BTreeMap::new(),
        ),
        CancellationSignal::new(),
    ));
    assert!(matches!(
        futures_util::poll!(&mut rejected),
        std::task::Poll::Ready(Err(AgentControlError::Message(_)))
    ));
    assert_eq!(plane.registry.agent_snapshot(agent).unwrap(), before);
    assert_eq!(admission(), before_admission);
    assert_eq!(serde_json::to_value(events(plane)).unwrap(), journal);
    assert_eq!(
        plane
            .registry
            .outstanding_guidance_tickets(&before.latest_activation),
        0
    );
}

#[tokio::test]
async fn active_guidance_preserves_text_budget_and_accepts_many_files() {
    let plane = plane(4);
    let mut child = stage_exit0(&plane);
    let accepted = start(&plane, &start_spec("initial")).await;
    assert!(matches!(child.read_frame().await, ParentFrame::Delegate(_)));
    reject_without_effects(&plane, &accepted.child_agent_id).await;
    let files = attachments(FILE_COUNT);
    let mut send = Box::pin(plane.registry.send_message_with_attachments(
        &accepted.child_agent_id,
        "",
        &files,
        AgentActivationOrigin::ClientControl,
        crate::runtime::subagent::ActivationPermissions::new(
            crate::runtime::types::ApprovalMode::FullAccess,
            &std::collections::BTreeMap::new(),
        ),
        CancellationSignal::new(),
    ));
    assert!(futures_util::poll!(&mut send).is_pending());
    let ParentFrame::Guidance(guidance) = child.read_frame().await else {
        panic!("guidance")
    };
    // The first and only envelope after rejection is the valid input; no
    // rejected input can reach the child inbox or cause a model request.
    assert_eq!(guidance.attachments, files);
    assert_eq!(guidance.message, "");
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
    let receipt = send.await.unwrap();
    assert!(!receipt.resumed);
    assert_eq!(receipt.message_id.as_str(), "guidance-message");
    child
        .send_result(ChildResultStatus::Succeeded, Some("done"))
        .await;
    drop(child);
    plane
        .registry
        .wait_until_settled(&accepted.subagent_id)
        .await
        .unwrap();
}

#[tokio::test]
async fn inactive_activation_preserves_text_budget_and_accepts_many_files() {
    let plane = plane(4);
    let child = stage_exit0(&plane);
    let accepted = start(&plane, &start_spec("initial")).await;
    child
        .complete(ChildResultStatus::Succeeded, Some("done"))
        .await;
    plane
        .registry
        .wait_until_settled(&accepted.subagent_id)
        .await
        .unwrap();
    let mut resumed = stage_exit0(&plane);
    reject_without_effects(&plane, &accepted.child_agent_id).await;
    assert_eq!(
        plane
            .registry
            .agent_snapshot(&accepted.child_agent_id)
            .unwrap()
            .state,
        AgentState::Inactive
    );
    let files = attachments(FILE_COUNT);
    let mut send = Box::pin(plane.registry.send_message_with_attachments(
        &accepted.child_agent_id,
        "",
        &files,
        AgentActivationOrigin::ClientControl,
        crate::runtime::subagent::ActivationPermissions::new(
            crate::runtime::types::ApprovalMode::FullAccess,
            &std::collections::BTreeMap::new(),
        ),
        CancellationSignal::new(),
    ));
    assert!(futures_util::poll!(&mut send).is_pending());
    let delegate = resumed.accept_delegate().await;
    assert_eq!(delegate.attachments, files);
    let receipt = send.await.unwrap();
    assert!(receipt.resumed);
    assert_eq!(receipt.message_id.as_str(), "delegated-message");
    assert_ne!(receipt.activation_id, accepted.subagent_id);
    assert_eq!(plane.registry.all_snapshots().len(), 2);
    resumed
        .send_result(ChildResultStatus::Succeeded, Some("done"))
        .await;
    drop(resumed);
    plane
        .registry
        .wait_until_settled(&receipt.activation_id)
        .await
        .unwrap();
}

#[tokio::test]
async fn failed_input_staging_reaps_the_private_child_without_publishing_ownership() {
    let plane = plane(4);
    let child = stage_exit0(&plane);
    let root = plane.runtime_root.join(format!("test-child-{}", child.pid));
    // An existing entry must never be reused as an input store.
    std::fs::write(root.join("delegation"), b"unrelated").unwrap();
    let before = serde_json::to_value(events(&plane)).unwrap();
    let spec = start_spec(&"t".repeat(32 * 1024 + 1));
    let error = plane
        .registry
        .prepare(&spec, &CancellationSignal::new())
        .await
        .unwrap_err();
    assert!(matches!(error, SubagentStartError::DelegationInput { .. }));
    assert!(!root.exists());
    assert_eq!(plane.registry.all_snapshots().len(), 0);
    assert_eq!(serde_json::to_value(events(&plane)).unwrap(), before);
}

#[tokio::test]
async fn direct_preparation_validates_content_before_any_admission_effect() {
    let plane = plane(4);
    let counters = || {
        let state = plane.registry.state.lock().unwrap();
        (
            state.next_ordinal,
            state.records.len(),
            state.prepared_policies.len(),
            state.staged_overrides.len(),
        )
    };
    for text in ["", "  \n"] {
        let spec = start_spec(text);
        let before = counters();
        let journal = serde_json::to_value(events(&plane)).unwrap();
        let snapshots = plane.registry.all_snapshots();
        let cancellation = CancellationSignal::new();
        let mut prepare = Box::pin(plane.registry.prepare(&spec, &cancellation));
        assert!(matches!(
            futures_util::poll!(&mut prepare),
            std::task::Poll::Ready(Err(SubagentStartError::InvalidTask { .. }))
        ));
        assert_eq!(counters(), before);
        assert_eq!(plane.registry.all_snapshots(), snapshots);
        assert_eq!(serde_json::to_value(events(&plane)).unwrap(), journal);
    }
    let mut cancelled_spec = start_spec("");
    cancelled_spec.admission.attachments = attachments(FILE_COUNT);
    let cancellation = CancellationSignal::new();
    cancellation.cancel();
    let before = counters();
    assert!(matches!(
        plane.registry.prepare(&cancelled_spec, &cancellation).await,
        Err(SubagentStartError::Cancelled)
    ));
    assert_eq!(counters(), before);
    for (text, count) in [("task", 0), ("", FILE_COUNT), ("task", FILE_COUNT)] {
        let mut child = stage_exit0(&plane);
        let mut spec = start_spec(text);
        spec.admission.attachments = attachments(count);
        let accepted = start(&plane, &spec).await;
        let delegate = child.accept_delegate().await;
        assert_eq!(delegate.attachments, spec.admission.attachments);
        assert_eq!(delegate.task, WireText::Inline(text.into()));
        child
            .send_result(ChildResultStatus::Succeeded, Some("done"))
            .await;
        drop(child);
        plane
            .registry
            .wait_until_settled(&accepted.subagent_id)
            .await
            .unwrap();
    }
}
