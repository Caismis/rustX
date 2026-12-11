use super::*;
use crate::observation::model_recovery::{
    AbortedDraftProvenance, ModelRecoveryView, ModelRetryState,
};
use crate::observation::transcript::RuntimeClientTranscriptItem;
use crate::runtime::types::CancellationReason;
use crate::runtime_client::RuntimeClientOutcome;

fn retry_page(event: &RuntimeClientProtocolEvent) -> Option<&ModelRecoveryView> {
    let RuntimeClientEvent::ReadDomainsUpdated { transcript, .. } = event.event.as_ref() else {
        return None;
    };
    transcript.model_recovery.as_deref()
}

fn timeout(delay: u64) -> GatedStep {
    let mut error =
        crate::model::error::ModelError::timeout(crate::model::ModelTimeoutPhase::StreamIdle);
    error.retry_after_ms = Some(delay);
    GatedStep::Emit(ModelEvent::Failed { error })
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn retry_during_backoff_matches_snapshot_replay_and_history_then_closes_on_cancel() {
    let (adapter, fixture) = host_fixture(
        vec![vec![GatedStep::Emit(ModelEvent::Started), timeout(60_000)]],
        ToolRegistry::new(),
        status_engine(),
    )
    .await;
    let (attachment, _) = fixture
        .host
        .attach(crate::runtime_client::RUNTIME_CLIENT_PROTOCOL_VERSION)
        .unwrap();
    let cursor = fixture.host.checkpoint().unwrap().cursor;
    let subscription = attachment.subscribe_events(cursor).unwrap();
    fixture
        .runtime
        .submit_inbound(submit_content("retry once"))
        .await
        .unwrap();
    receive_until(&subscription, |event| retry_page(event).is_some()).await;
    let (replay_attachment, _) = fixture
        .host
        .attach(crate::runtime_client::RUNTIME_CLIENT_PROTOCOL_VERSION)
        .unwrap();
    let replay_subscription = replay_attachment.subscribe_events(cursor).unwrap();
    let replay = receive_until(&replay_subscription, |event| retry_page(event).is_some()).await;
    let replay = replay.last().unwrap();
    let RuntimeClientEvent::ReadDomainsUpdated { transcript, .. } = complete_transition(&replay.event).facts().iter().find(|event| {
        matches!(event, RuntimeClientEvent::ReadDomainsUpdated { transcript, .. } if transcript.model_recovery.is_some())
    }).unwrap() else { unreachable!() };
    let snapshot = fixture.host.checkpoint().unwrap().snapshot;
    assert_eq!(
        snapshot.transcript.model_recovery,
        transcript.model_recovery
    );
    let cut = snapshot.transcript.source_cut.as_ref().unwrap();
    let history = fixture
        .store
        .as_ref()
        .unwrap()
        .transcript_header_page(cut, None, 32)
        .unwrap();
    assert_eq!(history.model_recovery, transcript.model_recovery);
    let retry = &transcript.model_recovery.as_ref().unwrap().chains[0].entries[0];
    assert_eq!(retry.state, ModelRetryState::Scheduled);
    assert_eq!(retry.retry_delay_ms, Some(60_000));
    assert_eq!((retry.retry_index, retry.retry_max), (1, 3));
    assert_eq!(retry.failure_kind, crate::model::ModelErrorKind::Timeout);
    assert_eq!(retry.started_request_id, None);

    let response = attachment.handle_request(RuntimeClientRequest::CancelCurrentAttempt {
        id: crate::runtime_client::RequestId::new(1),
    });
    assert!(response.error.is_none(), "{response:?}");
    receive_until(&subscription, |event| {
        retry_page(event).is_some_and(|view| {
            view.chains
                .first()
                .is_some_and(|chain| chain.entries[0].state == ModelRetryState::Closed)
        })
    })
    .await;
    let snapshot = fixture.host.checkpoint().unwrap().snapshot;
    let retry = &snapshot.transcript.model_recovery.as_ref().unwrap().chains[0].entries[0];
    assert_eq!(retry.state, ModelRetryState::Closed);
    assert!(retry.started_request_id.is_none());
    assert_eq!(adapter.requests().len(), 1);
    assert!(snapshot.transcript.entries.iter().any(|entry| matches!(
        &entry.item,
        RuntimeClientTranscriptItem::AttemptTerminal { turn } if turn.cancellation_reason == Some(CancellationReason::UserRequested)
    )));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn successful_retry_closes_while_foreground_tool_is_still_running() {
    let (tool, mut started, release) = ParkingBackgroundTool::new();
    let definition = ToolDefinition {
        execution_policy: ToolExecutionPolicy::ForegroundOnly,
        ..tool.definition.clone()
    };
    let mut tools = ToolRegistry::new();
    tools.register(definition.clone(), Arc::new(tool)).unwrap();
    let (_, fixture) = host_fixture(
        vec![
            vec![GatedStep::Emit(ModelEvent::Started), timeout(0)],
            super::turn_work_tests::tool_call_step(1, &definition),
            one_turn_stop(),
        ],
        tools,
        status_engine(),
    )
    .await;
    let (attachment, _) = fixture
        .host
        .attach(crate::runtime_client::RUNTIME_CLIENT_PROTOCOL_VERSION)
        .unwrap();
    let subscription = attachment
        .subscribe_events(fixture.host.checkpoint().unwrap().cursor)
        .unwrap();
    fixture
        .runtime
        .submit_inbound(submit_content("retry before calling a tool"))
        .await
        .unwrap();
    await_background_started(&mut started, "the recovered request's tool started").await;
    let events = receive_until(&subscription, |event| {
        retry_page(event).is_some_and(|view| {
            let entry = &view.chains[0].entries[0];
            entry.state == ModelRetryState::Closed && entry.started_request_id.is_some()
        })
    })
    .await;
    let live = complete_transition(&events.last().unwrap().event)
        .facts()
        .iter()
        .find_map(|fact| match fact {
            RuntimeClientEvent::ReadDomainsUpdated { transcript, .. } => {
                transcript.model_recovery.as_deref()
            }
            _ => None,
        })
        .unwrap();
    let snapshot = fixture.host.checkpoint().unwrap().snapshot;
    assert!(matches!(
        snapshot.attempt.unwrap().phase,
        RuntimeClientAttemptPhase::Running
    ));
    assert_eq!(snapshot.transcript.model_recovery.as_deref(), Some(live));
    let history = fixture
        .store
        .as_ref()
        .unwrap()
        .transcript_header_page(snapshot.transcript.source_cut.as_ref().unwrap(), None, 32)
        .unwrap();
    assert_eq!(history.model_recovery.as_deref(), Some(live));
    assert_ne!(
        live.chains[0].entries[0]
            .started_request_id
            .as_ref()
            .unwrap(),
        &live.chains[0].entries[0].failed_request_id
    );
    release.send(true).unwrap();
    receive_until(&subscription, |event| {
        matches!(
            event.event.as_ref(),
            RuntimeClientEvent::AttemptSettled { .. }
        )
    })
    .await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn visible_timeout_draft_is_superseded_after_the_retry_succeeds() {
    let (release, gate) = model_release();
    let (_, fixture) = host_fixture(
        vec![
            vec![
                GatedStep::Emit(ModelEvent::Started),
                GatedStep::Emit(ModelEvent::TextDelta {
                    block_index: ContentBlockIndex::new(0),
                    text: "visible draft".into(),
                }),
                GatedStep::ParkUntilReleased(gate),
                timeout(0),
            ],
            one_turn_stop(),
        ],
        ToolRegistry::new(),
        status_engine(),
    )
    .await;
    let (attachment, _) = fixture
        .host
        .attach(crate::runtime_client::RUNTIME_CLIENT_PROTOCOL_VERSION)
        .unwrap();
    let subscription = attachment
        .subscribe_events(fixture.host.checkpoint().unwrap().cursor)
        .unwrap();
    fixture
        .runtime
        .submit_inbound(submit_content("retry the draft"))
        .await
        .unwrap();
    receive_until(&subscription, |event| matches!(event.event.as_ref(), RuntimeClientEvent::BlockContentAdvanced { kind, .. } if kind == "text")).await;
    release.send(true).unwrap();
    receive_until(&subscription, |event| {
        matches!(
            event.event.as_ref(),
            RuntimeClientEvent::AttemptSettled { .. }
        )
    })
    .await;
    let snapshot = fixture.host.checkpoint().unwrap().snapshot;
    let attempt = snapshot.attempt.unwrap();
    assert!(matches!(
        attempt.phase,
        RuntimeClientAttemptPhase::Settled {
            outcome: RuntimeClientOutcome::Completed { .. }
        }
    ));
    let recovery = snapshot.transcript.model_recovery.unwrap();
    let [draft] = recovery.drafts.as_slice() else {
        panic!("expected one draft: {recovery:?}")
    };
    let chain = &recovery.chains[0];
    assert_eq!(draft.step, chain.step);
    assert_eq!(draft.provenance, Some(AbortedDraftProvenance::Superseded));
    assert_eq!(draft.request_id, chain.entries[0].failed_request_id);
    assert!(chain.entries[0].started_request_id.is_some());
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn manually_cancelled_visible_draft_has_user_cancelled_provenance() {
    let (_release, gate) = model_release();
    let (_, fixture) = host_fixture(
        vec![vec![
            GatedStep::Emit(ModelEvent::Started),
            GatedStep::Emit(ModelEvent::TextDelta {
                block_index: ContentBlockIndex::new(0),
                text: "cancel this draft".into(),
            }),
            GatedStep::ParkUntilReleased(gate),
        ]],
        ToolRegistry::new(),
        status_engine(),
    )
    .await;
    let (attachment, _) = fixture
        .host
        .attach(crate::runtime_client::RUNTIME_CLIENT_PROTOCOL_VERSION)
        .unwrap();
    let subscription = attachment
        .subscribe_events(fixture.host.checkpoint().unwrap().cursor)
        .unwrap();
    fixture
        .runtime
        .submit_inbound(submit_content("produce a draft"))
        .await
        .unwrap();
    receive_until(&subscription, |event| matches!(event.event.as_ref(), RuntimeClientEvent::BlockContentAdvanced { kind, .. } if kind == "text")).await;
    let response = attachment.handle_request(RuntimeClientRequest::CancelCurrentAttempt {
        id: crate::runtime_client::RequestId::new(1),
    });
    assert!(response.error.is_none(), "{response:?}");
    receive_until(&subscription, |event| {
        retry_page(event).is_some_and(|view| {
            view.drafts
                .iter()
                .any(|draft| draft.provenance == Some(AbortedDraftProvenance::UserCancelled))
        })
    })
    .await;
    let (snapshot, _) = checkpoint_state(&fixture.host);
    let view = snapshot.transcript.model_recovery.unwrap();
    assert_eq!(view.chains, []);
    assert_eq!(view.drafts.len(), 1);
    assert_eq!(
        view.drafts[0].provenance,
        Some(AbortedDraftProvenance::UserCancelled)
    );
}
