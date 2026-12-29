use super::*;
use crate::durable::observation::WorkflowNodeTraceState;
use crate::runtime::workflow::read_model::{WorkflowRunView, WorkflowState, WorkflowWait};

fn append(inner: &Arc<super::super::ClientInner>, event: RuntimeEvent, ordinal: u64) -> u64 {
    let envelope = RuntimeEventEnvelope {
        tool_occurrence: None,
        observation: None,
        event_id: EventId::new(format!("workflow-live-{ordinal}")),
        sequence: 0,
        conversation_id: inner.conversation_id.clone(),
        attempt_id: None,
        turn_id: None,
        timestamp: chrono::DateTime::UNIX_EPOCH,
        event,
    };
    let committed = match &envelope.event {
        RuntimeEvent::WorkflowStarted { workflow_id, .. } => {
            let snapshot =
                crate::runtime::workflow::snapshot::test_run_snapshot(workflow_id.clone());
            inner
                .store
                .publish_workflow_start(envelope, &snapshot)
                .unwrap()
        }
        _ => inner.store.append_event(envelope).unwrap(),
    };
    committed.sequence
}

async fn settle(host: &RuntimeClientHost) {
    tokio::time::timeout(BACKGROUND_LIVENESS_GUARD, host.projection_settled())
        .await
        .unwrap_or_else(|error| {
            panic!(
                "Workflow source worker: {error}; {}",
                host.inner.projection_source_debug()
            )
        });
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn workflow_delivery_refreshes_live_transcript_and_replays_without_a_turn_boundary() {
    for scheduled in [false, true] {
        assert_workflow_delivery(scheduled).await;
    }
}

async fn assert_workflow_delivery(scheduled: bool) {
    use crate::observation::transcript::RuntimeClientTranscriptItem;
    use crate::runtime::workflow::WorkflowRunOrigin;
    use rustx_types::events::types::workflow_delivery_event_id;
    use rustx_types::tools::session_files::{
        DeliverySnapshot, SessionFileReference, SessionFileScope,
    };
    use rustx_types::tools::types::ToolInvocationId;

    let (_adapter, fixture) = host_fixture(Vec::new(), ToolRegistry::new(), status_engine()).await;
    let inner = fixture.host.weak_inner().upgrade().unwrap();
    let owner = fixture.runtime.tool_runtime().workflows();
    let mut node = crate::runtime::workflow::test_instance("delivery", "present");
    node.block.run.conversation_id = inner.conversation_id.clone();
    if scheduled {
        node.block.run.origin = WorkflowRunOrigin::Scheduled {
            start_id: format!("swf_{:064x}", 1).try_into().unwrap(),
        };
    }
    let start = append(
        &inner,
        RuntimeEvent::WorkflowStarted {
            deadline: None,
            tool_call_id: None,
            workflow_id: node.block.definition.workflow_id.clone(),
            run_id: node.block.run.clone(),
        },
        1,
    );
    owner.publish_committed(start);
    settle(&fixture.host).await;
    let (attachment, _) = fixture
        .host
        .attach(crate::runtime_client::RUNTIME_CLIENT_PROTOCOL_VERSION)
        .unwrap();
    let before = fixture.host.checkpoint().unwrap();
    let live = attachment.subscribe_events(before.cursor).unwrap();
    let attempt_id = node.block.run.origin.attempt_id().cloned();
    let invocation = ToolInvocationId::Workflow {
        node: Box::new(node),
        retry: 1,
    };
    let file = SessionFileReference {
        scope: SessionFileScope {
            conversation_id: inner.conversation_id.clone(),
            device: "1".into(),
            inode: "2".into(),
        },
        snapshot: Some(Box::new(DeliverySnapshot {
            artifact_id: crate::runtime::identity::ArtifactId::new("artifact_1"),
            invocation: invocation.clone(),
        })),
        path: "report.txt".into(),
        name: "report.txt".into(),
        description: None,
        mime_type: "text/plain".into(),
    };
    let delivery = RuntimeEventEnvelope {
        event_id: workflow_delivery_event_id(&invocation),
        sequence: 0,
        conversation_id: inner.conversation_id.clone(),
        attempt_id,
        turn_id: None,
        timestamp: chrono::DateTime::UNIX_EPOCH,
        tool_occurrence: None,
        observation: None,
        event: RuntimeEvent::WorkflowDeliveryCommitted {
            invocation: invocation.clone(),
            after_nodes: 3,
            files: vec![file.clone()],
        },
    };
    let saved = inner
        .store
        .commit_workflow_delivery(delivery, Box::new(|| false))
        .unwrap();
    owner.publish_committed(saved.sequence);
    let refreshed = |record: &RuntimeClientProtocolEvent| {
        matches!(record.event.as_ref(), RuntimeClientEvent::ReadDomainsUpdated { transcript, .. }
            if transcript.entries.iter().any(|entry| matches!(&entry.item,
                RuntimeClientTranscriptItem::WorkflowDelivery { sequence, .. } if *sequence == saved.sequence)))
    };
    let received = receive_until(&live, refreshed).await;
    let replay = attachment.subscribe_events(before.cursor).unwrap();
    assert_eq!(receive_until(&replay, refreshed).await, received);
    let after = fixture.host.checkpoint().unwrap();
    assert_eq!(after.snapshot.transcript.entries.len(), 1);
    assert!(matches!(&after.snapshot.transcript.entries[0].item,
        RuntimeClientTranscriptItem::WorkflowDelivery { sequence, invocation: id, after_nodes: 3, head }
            if *sequence == saved.sequence && id == &invocation && head.items[0].file.as_ref() == Some(&file)));
    fixture.runtime.shutdown().await.unwrap();
}

fn read(
    inner: &super::super::ClientInner,
    cut: &crate::observation::cut::CheckpointReadCut,
    start: u64,
) -> WorkflowNodeTraceState {
    let page = inner
        .checkpoint_page(cut, &format!("trace.records.{start}.workflow.nodes"), 0, 32)
        .unwrap();
    assert_eq!(page.items.len(), 1);
    serde_json::from_value(page.items[0].value.as_ref().unwrap()["state"].clone()).unwrap()
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn workflow_node_live_overlay_requires_a_resident_owner_and_its_current_published_cut() {
    assert_live_overlay(0, "review").await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn workflow_node_live_overlay_reads_beyond_the_display_instance_prefix() {
    assert_live_overlay(33, "review").await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn workflow_node_live_overlay_reads_instances_omitted_by_the_display_byte_limit() {
    assert_live_overlay(0, &"review".repeat(400)).await;
}

#[allow(clippy::too_many_lines)]
async fn assert_live_overlay(prior_instances: usize, node_name: &str) {
    use crate::runtime::workflow::WorkflowExecutionOutcome as Outcome;
    let (_adapter, fixture) = host_fixture(Vec::new(), ToolRegistry::new(), status_engine()).await;
    let inner = fixture.host.weak_inner().upgrade().unwrap();
    let mut instance = crate::runtime::workflow::test_instance("host_trace", node_name);
    instance.block.run.conversation_id = inner.conversation_id.clone();
    let mut live: WorkflowRunView = serde_json::from_value(serde_json::json!({
        "id": instance.block.run, "workflow_id": "host_trace", "program_digest": "digest",
        "resource_revision": 1, "state": { "type": "running" },
        "instances": [{ "block": instance.block, "node": instance.node, "visit": instance.visit,
            "kind": "review", "state": { "type": "running" } }],
        "omitted_instances": 0, "steps_consumed": 1, "steps_max": 10,
        "agents_consumed": 0, "model_calls_consumed": 0
    }))
    .unwrap();
    let owner = fixture.runtime.tool_runtime().workflows();
    let node = live.instances.pop().unwrap();
    live.instances = (0..prior_instances)
        .map(|ordinal| {
            let mut prior = node.clone();
            prior.node = Some(format!("prior-{ordinal}"));
            prior.state = WorkflowState::Settled {
                outcome: Outcome::Completed,
            };
            prior
        })
        .collect();
    let start = append(
        &inner,
        RuntimeEvent::WorkflowStarted {
            deadline: None,
            tool_call_id: None,
            workflow_id: crate::runtime::workflow::WorkflowId::parse("host_trace").unwrap(),
            run_id: instance.block.run.clone(),
        },
        1,
    );
    owner.publish_run_for_test(live.clone(), start);
    let admission = append(
        &inner,
        RuntimeEvent::WorkflowNodeStarted {
            instance: instance.clone(),
        },
        2,
    );
    live.instances.push(node);
    owner.publish_run_for_test(live.clone(), admission);
    settle(&fixture.host).await;
    let old = fixture.host.checkpoint().unwrap().read_cut;
    assert_eq!(old.through, admission);
    assert_eq!(
        old.source_cut.as_ref().unwrap().read.through,
        inner.store.conversation_read_cut().unwrap().through
    );
    assert_eq!(read(&inner, &old, start), WorkflowNodeTraceState::Running);
    let wait = append(
        &inner,
        RuntimeEvent::WorkflowNodeWaiting {
            instance: instance.clone(),
            reason: WorkflowWait::Review,
            auxiliary_call_id: None,
        },
        3,
    );
    live.instances[prior_instances].state = WorkflowState::Waiting {
        reason: WorkflowWait::Review,
    };
    owner.publish_run_for_test(live.clone(), wait);
    settle(&fixture.host).await;
    let checkpoint = fixture.host.checkpoint().unwrap();
    let current = checkpoint.read_cut;
    let source =
        crate::observation::workflow_source::WorkflowReadSource::new(Arc::new(owner.snapshot()));
    source.prepare();
    let source_header = source.header();
    let header = &source_header.runs[0].instances;
    assert!(
        header.len() <= 32,
        "display header keeps its finite count limit"
    );
    assert_eq!(
        header
            .iter()
            .any(|row| row.node.as_deref() == Some(node_name)),
        prior_instances == 0 && node_name.len() < 2048,
        "the regression target must be absent from truncated display headers"
    );
    assert_eq!(
        owner.snapshot().runs[0].instances.len(),
        prior_instances + 1
    );
    assert!(
        checkpoint
            .snapshot
            .workflows
            .runs
            .iter()
            .all(|run| run.instances.len() <= 32)
    );
    assert_ne!(old, current);
    assert!(matches!(
        read(&inner, &current, start),
        WorkflowNodeTraceState::Waiting { .. }
    ));
    assert_eq!(
        inner
            .workflow_trace_node(&current, &instance)
            .unwrap()
            .unwrap()
            .state,
        WorkflowNodeTraceState::Waiting {
            reason: WorkflowWait::Review
        }
    );
    assert_eq!(
        inner
            .workflow_trace_node(&old, &instance)
            .unwrap()
            .unwrap()
            .state,
        WorkflowNodeTraceState::Incomplete
    );
    assert_eq!(
        read(&inner, &old, start),
        WorkflowNodeTraceState::Incomplete
    );

    let cold = RuntimeClientHost::new_durable(inner.store.clone(), None).unwrap();
    let sink = super::super::NativePublicationProjection {
        inner: Arc::downgrade(&cold.inner),
    };
    assert!(
        crate::runtime::observation::PublicationProjectionCommit::native_actor(
            &sink,
            &ConversationObservation::Workflow(vec![source]),
        )
        .unwrap()
        .is_installed()
    );
    let cold_cut = cold.checkpoint().unwrap().read_cut;
    assert_eq!(
        cold.checkpoint().unwrap().snapshot.workflows,
        checkpoint.snapshot.workflows
    );
    assert_eq!(
        read(&cold.inner, &cold_cut, start),
        WorkflowNodeTraceState::Incomplete
    );
    assert_eq!(
        cold.inner
            .workflow_trace_node(&cold_cut, &instance)
            .unwrap()
            .unwrap()
            .state,
        WorkflowNodeTraceState::Incomplete
    );

    let end = append(
        &inner,
        RuntimeEvent::WorkflowNodeSettled {
            instance: instance.clone(),
            outcome: Outcome::Completed,
        },
        4,
    );
    owner.publish_run_for_test(live, end);
    settle(&fixture.host).await;
    let terminal = fixture.host.checkpoint().unwrap().read_cut;
    assert_eq!(
        read(&inner, &terminal, start),
        WorkflowNodeTraceState::Settled {
            outcome: Outcome::Completed
        }
    );
    assert_eq!(
        inner
            .workflow_trace_node(&terminal, &instance)
            .unwrap()
            .unwrap()
            .state,
        WorkflowNodeTraceState::Settled {
            outcome: Outcome::Completed
        }
    );
    assert_eq!(
        read(&inner, &current, start),
        WorkflowNodeTraceState::Incomplete
    );
    assert_eq!(
        inner
            .workflow_trace_node(&current, &instance)
            .unwrap()
            .unwrap()
            .state,
        WorkflowNodeTraceState::Incomplete
    );
    let mut foreign = instance;
    foreign.block.run.conversation_id = ConversationId::generate();
    assert!(matches!(
        inner.workflow_trace_node(&terminal, &foreign),
        Err(RuntimeClientError::InvalidRequest { .. })
    ));
    fixture.runtime.shutdown().await.unwrap();
}
