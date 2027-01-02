use std::sync::Arc;

use super::super::support::domain_controls::{background_invocation, json_content};
use super::super::{common, support};
use rustx::tools::background::BackgroundDispatchOutcome;
use rustx::tools::executor::ToolExecutor;
use rustx_transcript::runtime::cancellation::CancellationSignal;
use rustx_transcript::tools::types::{ToolExecutionPolicy, ToolExecutionStatus};

fn job_fixture() -> common::NativeFixture {
    let fixture = common::native_fixture();
    fixture
        .runtime
        .background()
        .bind_job_owner(
            rustx::runtime::identity::AgentId::new("jobs-owner"),
            Vec::new,
        )
        .unwrap();
    fixture
}

fn direct_observation(fixture: &common::NativeFixture) -> crate::runtime::wait::NativeWait {
    use rustx::runtime::identity::{AttemptId, MessageId, ToolCallId};
    use rustx_transcript::message::types::{ContentBlockIndex, ToolCallOccurrenceRef};
    crate::runtime::wait::NativeWait::direct(
        fixture.store.clone(),
        AttemptId::new("job-tool"),
        rustx_transcript::tools::types::ToolInvocationId::Agent {
            call_id: ToolCallId::new("call-m5"),
        },
        &ToolCallOccurrenceRef::new(MessageId::new("job-observer"), ContentBlockIndex::new(0)),
    )
}

struct GatedSettlement {
    started: tokio::sync::watch::Sender<bool>,
    release: tokio::sync::watch::Receiver<bool>,
}
impl ToolExecutor for GatedSettlement {
    fn progress_capability(&self) -> rustx_transcript::tools::deadline::ToolProgressCapability {
        rustx_transcript::tools::deadline::ToolProgressCapability::None
    }

    fn start<'a>(
        &'a self,
        _invocation: rustx_transcript::tools::types::ToolInvocation,
        context: rustx::tools::executor::ToolExecutionContext<'a>,
    ) -> rustx_host::tools::ToolExecutionHandle<'a> {
        let mut release = self.release.clone();
        let cancellation = context.cancellation.clone();
        rustx_host::tools::ToolExecutionHandle::settled_by_operation(
            Box::pin(async move {
                self.started.send_replace(true);
                release.wait_for(|released| *released).await.unwrap();
                let mut result = support::fake::success_result("settled");
                result.status = ToolExecutionStatus::Cancelled {
                    reason: cancellation.reason(),
                    phase: rustx_transcript::tools::types::ToolCancellationPhase::DuringExecution,
                };
                result
            }),
            context.cancellation,
        )
    }
}

#[tokio::test]
async fn job_output_wait_is_finite_repeatable_and_does_not_cancel() {
    let fixture = job_fixture();
    let registry = fixture.runtime.background();
    let mut ids = Vec::new();
    let mut handles = Vec::new();
    let mut releases = Vec::new();
    for _ in 0..2 {
        let (tool, release) = support::fake::FakeTool::parking(
            common::tool_policies("bash", "tool-bash", ToolExecutionPolicy::BackgroundOnly),
            support::fake::success_result("done"),
        );
        let mut started = tool.started();
        let executor: Arc<dyn ToolExecutor> = Arc::new(tool);
        let prepared = registry
            .prepare_dispatch(
                &background_invocation("bash"),
                &executor,
                rustx::tools::environment::ToolEnvironment::new(),
            )
            .unwrap();
        let BackgroundDispatchOutcome::Accepted {
            execution_id,
            job_id,
            ..
        } = registry
            .commit_dispatch(prepared, &CancellationSignal::new())
            .unwrap()
        else {
            panic!("admission must commit")
        };
        started.wait_for(|started| *started).await.unwrap();
        ids.push(execution_id);
        handles.push(job_id);
        releases.push(release);
    }

    let target = serde_json::json!({"job_id": handles[0]});
    let immediate = json_content(&common::run_tool(&fixture, "job_output", target.clone()).await);
    assert_eq!(immediate["job"]["status"], "running");
    assert!(immediate["job"]["started_at"].is_string());
    assert!(immediate["job"].get("finished_at").is_none());
    assert_eq!(immediate["timed_out"], false);
    let timed = common::run_tool(
        &fixture,
        "job_output",
        serde_json::json!({
            "job_id": handles[0], "wait": true, "timeout_seconds": 0.001,
        }),
    )
    .await;
    let timed = json_content(&timed);
    assert_eq!(timed["timed_out"], true);
    assert_eq!(timed["job"], immediate["job"]);

    let wait = common::run_tool(
        &fixture,
        "job_output",
        serde_json::json!({"job_id":handles[0],"wait":true}),
    );
    tokio::pin!(wait);
    assert!(futures_util::poll!(&mut wait).is_pending());
    releases[1].send_replace(true);
    registry.wait_until_terminal(&ids[1]).await.unwrap();
    assert!(
        futures_util::poll!(&mut wait).is_pending(),
        "a sibling cannot satisfy this wait"
    );
    releases[0].send_replace(true);
    let terminal = json_content(&wait.await);
    assert_eq!(terminal["job"]["id"], handles[0].to_string());
    assert_eq!(terminal["job"]["status"], "completed");
    assert!(terminal["job"]["finished_at"].is_string());
    assert_eq!(terminal["output"], "done");
    assert_eq!(terminal["timed_out"], false);
    let pending = fixture.store.load_pending().unwrap();
    assert_eq!(pending.len(), 1);
    assert_eq!(
        pending[0].correlation,
        Some(format!("background-terminal:{}", ids[1]))
    );
    assert_eq!(
        terminal,
        json_content(&common::run_tool(&fixture, "job_output", target.clone()).await)
    );
    let receipt = json_content(&common::run_tool(&fixture, "job_kill", target).await);
    assert_eq!(receipt["job"], terminal["job"]);
    assert_eq!(receipt["outcome"], "already_finished");
    let list = json_content(&common::run_tool(&fixture, "job_list", serde_json::json!({})).await);
    assert_eq!(list["jobs"][0]["id"], handles[1].to_string());
    assert_eq!(list["jobs"][1], terminal["job"]);
    assert_eq!(list["jobs"][0]["owner_agent_id"], "/root");
    assert!(list["jobs"][0].get("result").is_none());

    let foreign = job_fixture();
    for name in ["job_output", "job_kill"] {
        let result =
            common::run_tool(&foreign, name, serde_json::json!({"job_id": handles[0]})).await;
        assert_eq!(failure_json(&result)["error"]["kind"], "unknown_job");
    }
}

#[tokio::test]
async fn supervised_programmatic_job_keeps_its_exact_owner_and_caller() {
    use rustx::runtime::identity::{AgentId, AttemptId, MessageId};
    use rustx_transcript::message::types::{ContentBlockIndex, ToolCallOccurrenceRef};
    use rustx_transcript::tools::types::ToolInvocationId;
    use {
        rustx::tools::background::JobControlError,
        rustx_transcript::tools::background::JobKillOutcome,
    };

    let root = common::native_fixture();
    let child = job_fixture();
    let sibling = common::native_fixture();
    let owner = child.runtime.background();
    let peer = sibling.runtime.background();
    peer.bind_job_owner(AgentId::new("sibling"), Vec::new)
        .unwrap();
    owner.bind_supervisor(root.mailbox.clone(), "/root/worker".into());
    let descendants = [owner.clone(), peer.clone()];
    let parent = root.runtime.background();
    parent
        .bind_job_owner(AgentId::new("root"), move || descendants.to_vec())
        .unwrap();
    assert!(
        owner
            .bind_job_owner(AgentId::new("another"), Vec::new)
            .is_err()
    );

    let (started, mut starts) = tokio::sync::watch::channel(false);
    let (release, released) = tokio::sync::watch::channel(false);
    let executor: Arc<dyn ToolExecutor> = Arc::new(GatedSettlement {
        started,
        release: released,
    });
    let mut invocation = background_invocation("bash");
    invocation.id = ToolInvocationId::Programmatic {
        attempt_id: AttemptId::new("attempt-script"),
        parent: ToolCallOccurrenceRef::new(
            MessageId::new("assistant-script"),
            ContentBlockIndex::new(1),
        ),
        child_sequence: 7,
    };
    let prepared = owner
        .prepare_dispatch(
            &invocation,
            &executor,
            rustx::tools::environment::ToolEnvironment::new(),
        )
        .unwrap();
    let BackgroundDispatchOutcome::Accepted { job_id, result, .. } = owner
        .commit_dispatch(prepared, &CancellationSignal::new())
        .unwrap()
    else {
        panic!("accepted")
    };
    let launch = json_content(&result);
    let note = launch["note"].as_str().unwrap();
    assert!(note.contains("await tools.job_output("));
    assert!(note.contains("await tools.job_kill("));
    starts.wait_for(|started| *started).await.unwrap();
    let events = child.store.read_events(None, 10).unwrap().events;
    assert!(events.iter().any(|entry| matches!(&entry.event,
        rustx_events::types::RuntimeEvent::BackgroundExecutionCommitted { invocation_id, .. } if invocation_id == &invocation.id)));
    assert_eq!(peer.job_list().unwrap().jobs.len(), 0);
    assert_eq!(
        peer.job_output(job_id, None).await,
        Err(JobControlError::UnknownJob)
    );
    assert_eq!(
        peer.job_kill(job_id, None).await,
        Err(JobControlError::UnknownJob)
    );
    let list = parent.job_list().unwrap();
    assert_eq!(list, owner.job_list().unwrap());
    assert_eq!(list.jobs[0].owner_agent_id, AgentId::new("jobs-owner"));
    assert_eq!(
        parent.job_output(job_id, None).await.unwrap().job,
        list.jobs[0]
    );
    let kill = parent.job_kill(job_id, None);
    tokio::pin!(kill);
    assert!(futures_util::poll!(&mut kill).is_pending());
    release.send_replace(true);
    assert_eq!(kill.await.unwrap().outcome, JobKillOutcome::Stopped);
    let pending = root.store.load_pending().unwrap();
    assert_eq!(pending.len(), 1);
    assert_eq!(
        pending[0].message.kind,
        rustx_transcript::message::types::InboundKind::Inject
    );
    let wait = direct_observation(&root);
    let read = || common::run_tool(&root, "job_output", serde_json::json!({"job_id":job_id}));
    let collected = wait.clone().scope(read()).await;
    assert_eq!(json_content(&collected)["job"]["status"], "cancelled");
    assert_eq!(wait.scope(read()).await, collected);
    assert_eq!(root.store.load_pending().unwrap(), []);
    assert_eq!(child.store.load_pending().unwrap().len(), 1);
}

#[tokio::test]
async fn unknown_job_wait_returns_without_subscribing_forever() {
    let fixture = job_fixture();
    let id =
        rustx::runtime::identity::ToolExecutionId::new("exec_215a03ee-2332-70b6-8e2d-634da8066f98");
    let wait = fixture.runtime.background().wait_until_terminal(&id);
    tokio::pin!(wait);
    assert!(matches!(
        futures_util::poll!(&mut wait),
        std::task::Poll::Ready(Err(
            rustx::tools::background::BackgroundWaitError::UnknownJob
        ))
    ));
}

#[tokio::test]
async fn job_kill_waits_for_physical_settlement_and_preserves_one_notification() {
    let fixture = job_fixture();
    let registry = fixture.runtime.background();
    let (started, mut starts) = tokio::sync::watch::channel(false);
    let (release, released) = tokio::sync::watch::channel(false);
    let executor: Arc<dyn ToolExecutor> = Arc::new(GatedSettlement {
        started,
        release: released,
    });
    let prepared = registry
        .prepare_dispatch(
            &background_invocation("bash"),
            &executor,
            rustx::tools::environment::ToolEnvironment::new(),
        )
        .unwrap();
    let BackgroundDispatchOutcome::Accepted {
        execution_id,
        job_id,
        ..
    } = registry
        .commit_dispatch(prepared, &CancellationSignal::new())
        .unwrap()
    else {
        panic!("admission must commit")
    };
    starts.wait_for(|started| *started).await.unwrap();
    let target = serde_json::json!({"job_id":job_id,"reason":"stop after validation"});
    {
        let cancel = common::run_tool(&fixture, "job_kill", target.clone());
        tokio::pin!(cancel);
        assert!(futures_util::poll!(&mut cancel).is_pending());
        assert_eq!(
            registry.snapshot(&execution_id).unwrap().state,
            rustx_transcript::tools::background::BackgroundLifecycle::Cancelling
        );
    }
    assert!(
        fixture
            .runtime
            .mailbox()
            .select_pending_batch()
            .unwrap()
            .is_none()
    );
    let wait = direct_observation(&fixture);
    let second = wait
        .clone()
        .scope(common::run_tool(&fixture, "job_kill", target.clone()));
    tokio::pin!(second);
    assert!(futures_util::poll!(&mut second).is_pending());
    release.send_replace(true);
    let receipt = json_content(&second.await);
    assert_eq!(receipt["job"]["status"], "cancelled");
    assert_eq!(receipt["outcome"], "stopped");
    let replay = wait
        .scope(common::run_tool(&fixture, "job_kill", target))
        .await;
    assert_eq!(json_content(&replay), receipt);
    let mailbox = fixture.runtime.mailbox();
    assert!(mailbox.select_pending_batch().unwrap().is_none());
    assert_eq!(
        fixture
            .store
            .read_events(None, 100)
            .unwrap()
            .events
            .iter()
            .filter(|event| matches!(
                event.event,
                rustx_events::types::RuntimeEvent::BackgroundTerminalPublished { .. }
            ))
            .count(),
        1
    );
    let repeated =
        common::run_tool(&fixture, "job_kill", serde_json::json!({"job_id": job_id})).await;
    assert_eq!(json_content(&repeated)["job"], receipt["job"]);
    assert_eq!(json_content(&repeated)["outcome"], "already_finished");
    assert!(mailbox.select_pending_batch().unwrap().is_none());
}

#[tokio::test]
async fn abandoned_publication_fails_job_output_and_kill_with_typed_failure() {
    let fixture = job_fixture();
    let registry = fixture.runtime.background();
    let (started, mut starts) = tokio::sync::watch::channel(false);
    let (release, released) = tokio::sync::watch::channel(false);
    let executor: Arc<dyn ToolExecutor> = Arc::new(GatedSettlement {
        started,
        release: released,
    });
    let prepared = registry
        .prepare_dispatch(
            &background_invocation("bash"),
            &executor,
            rustx::tools::environment::ToolEnvironment::new(),
        )
        .unwrap();
    let BackgroundDispatchOutcome::Accepted {
        execution_id,
        job_id,
        ..
    } = registry
        .commit_dispatch(prepared, &CancellationSignal::new())
        .unwrap()
    else {
        panic!("accepted")
    };
    starts.wait_for(|started| *started).await.unwrap();

    let input = serde_json::json!({ "job_id": job_id });
    let wait = common::run_tool(
        &fixture,
        "job_output",
        serde_json::json!({ "job_id": job_id, "wait": true }),
    );
    let cancel = common::run_tool(&fixture, "job_kill", input.clone());
    tokio::pin!(wait, cancel);
    assert!(futures_util::poll!(&mut wait).is_pending());
    assert!(futures_util::poll!(&mut cancel).is_pending());
    fixture.store.arm_fail_accept_times(2);
    release.send_replace(true);
    let results = tokio::time::timeout(std::time::Duration::from_secs(5), async {
        [wait.await, cancel.await]
    })
    .await
    .expect("abandoned Job observers must terminate");
    for result in results {
        assert!(matches!(result.status, ToolExecutionStatus::Failed { .. }));
        assert_eq!(
            failure_json(&result)["error"],
            serde_json::json!({
                "kind": "job_publication_abandoned", "job_id": job_id,
            })
        );
    }
    assert_eq!(
        registry.snapshot(&execution_id).unwrap().state,
        rustx_transcript::tools::background::BackgroundLifecycle::PublishingTerminal
    );
    assert_eq!(
        registry.wait_until_terminal(&execution_id).await,
        Err(rustx::tools::background::BackgroundWaitError::PublicationAbandoned)
    );
    assert_eq!(
        fixture.store.load_pending().unwrap(),
        [] as [rustx_session::inbox::PendingInboundItem; 0]
    );
    assert!(
        fixture
            .store
            .read_events(None, 100)
            .unwrap()
            .events
            .iter()
            .all(|event| !matches!(
                event.event,
                rustx_events::types::RuntimeEvent::BackgroundTerminalPublished { .. }
            ))
    );
    assert!(registry.snapshot(&execution_id).unwrap().result.is_none());
    let listing = registry.job_list().unwrap();
    assert_eq!(
        listing.jobs[0].status,
        rustx_transcript::tools::background::JobStatus::Settling
    );
    assert!(listing.jobs[0].finished_at.is_none());
    let repeated = common::run_tool(&fixture, "job_kill", input).await;
    assert_eq!(
        failure_json(&repeated)["error"]["kind"],
        "job_publication_abandoned"
    );
}

#[tokio::test]
async fn job_list_preserves_membership_beyond_one_native_page_and_spills() {
    let fixture = common::native_fixture_with_execution(Vec::new());
    fixture
        .runtime
        .background()
        .bind_job_owner(
            rustx::runtime::identity::AgentId::new("jobs-owner"),
            Vec::new,
        )
        .unwrap();
    let registry = fixture.runtime.background();
    let mut ids = Vec::new();
    for _ in 0..129 {
        let (tool, release) = support::fake::FakeTool::parking(
            common::tool_policies("bash", "tool-bash", ToolExecutionPolicy::BackgroundOnly),
            support::fake::success_result("done"),
        );
        let executor: Arc<dyn ToolExecutor> = Arc::new(tool);
        let prepared = registry
            .prepare_dispatch(
                &background_invocation("bash"),
                &executor,
                rustx::tools::environment::ToolEnvironment::new(),
            )
            .unwrap();
        let BackgroundDispatchOutcome::Accepted {
            execution_id,
            job_id,
            ..
        } = registry
            .commit_dispatch(prepared, &CancellationSignal::new())
            .unwrap()
        else {
            panic!("accepted")
        };
        release.send_replace(true);
        registry.wait_until_terminal(&execution_id).await.unwrap();
        ids.push(job_id);
    }
    let list = registry.job_list().unwrap();
    assert_eq!(list.jobs.len(), ids.len());
    for (job, id) in list.jobs.iter().zip(ids.iter().rev()) {
        assert_eq!(&job.id, id);
    }
    let result = common::run_tool(&fixture, "job_list", serde_json::json!({})).await;
    assert_eq!(result.status, ToolExecutionStatus::Success);
    assert!(
        result
            .truncation
            .as_ref()
            .is_some_and(|state| state.truncated)
    );
    assert!(matches!(
        result.managed_output.as_deref(),
        Some(rustx_transcript::tools::types::ManagedOutputContinuation::Complete { .. })
    ));
}

fn failure_json(
    result: &rustx_transcript::tools::types::ToolExecutionResult,
) -> &serde_json::Value {
    assert!(matches!(result.status, ToolExecutionStatus::Failed { .. }));
    let rustx_transcript::tools::types::ToolResultContent::Json { value } = &result.content[0]
    else {
        panic!("typed Job failure JSON")
    };
    value
}
