//! T02/T03: real Child process, Unix inspection, and authenticated TCP WebSocket.
use super::super::super::{app_server_conformance::AppServerConformanceDriver, transports};
use super::*;
use crate::session_view::agent_observation::{AgentObservation, ObservationSource};
use crate::session_view::snapshot::ViewAttemptPhase;

async fn observed(
    client: &impl AppServerConformanceDriver,
    id: i64,
    target: &AttachmentTarget,
    agent: &AgentId,
    after: Option<crate::session_view::agent_observation::AgentObservationCursor>,
) -> AgentObservation {
    let result = transports::call(
        client,
        id,
        Method::AgentObserve {
            target: target.clone(),
            agent_id: agent.clone(),
            after,
        },
    )
    .await;
    let response = Response::Success(Box::new(Success {
        jsonrpc: JsonRpcVersion::V2,
        id: RequestId::Integer(id),
        result: result.clone(),
    }));
    assert!(
        serde_json::to_vec(&response).unwrap().len()
            <= crate::app_server::transport::MAX_MESSAGE_BYTES
    );
    let MethodResult::AgentObserve { observation } = result else {
        panic!("bounded Child observation")
    };
    observation
}

async fn attach_other_session(
    client: &impl AppServerConformanceDriver,
    fixture: &Fixture,
) -> (
    AttachmentTarget,
    String,
    std::sync::Arc<crate::session_view::checkpoint::ViewCheckpoint>,
) {
    let MethodResult::Attached { target, .. } = transports::call(
        client,
        20,
        Method::SessionAttach {
            thread_id: fixture.sessions[1].active_conversation_id.clone(),
        },
    )
    .await
    else {
        panic!("unrelated Session attachment")
    };
    let MethodResult::Checkpoint { checkpoint } = transports::call(
        client,
        21,
        Method::SessionCheckpoint {
            target: target.clone(),
            trace_records: vec![],
        },
    )
    .await
    else {
        panic!("independent checkpoint")
    };
    let MethodResult::Subscribed {
        registration_id, ..
    } = transports::call(
        client,
        22,
        Method::SessionSubscribe {
            target: target.clone(),
            after_cursor: checkpoint.cursor,
        },
    )
    .await
    else {
        panic!("independent subscription")
    };
    (target, registration_id, std::sync::Arc::from(*checkpoint))
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn t02_t03_large_child_observation_keeps_parent_websocket_and_other_session_following() {
    Box::pin(bounded(async {
        let child = ChildDelivery::with_delivery(false).await;
        child.connection.close();
        let (client, serving) = transports::connected(&child.fixture, true).await;
        transports::initialize(&client).await;
        let MethodResult::Attached { target, .. } = transports::call(
            &client,
            1,
            Method::SessionAttach {
                thread_id: child.target.conversation_id.clone(),
            },
        )
        .await
        else {
            panic!("same Runtime reattachment")
        };
        assert_eq!(target.runtime_incarnation, child.target.runtime_incarnation);
        let (other, other_registration, mut other_view) =
            attach_other_session(&client, &child.fixture).await;
        let AgentObservation::Checkpoint {
            source: ObservationSource::Live,
            cursor: Some(start),
            checkpoint: first,
            ..
        } = observed(&client, 30, &target, &child.agent, None).await
        else {
            panic!("live Child checkpoint")
        };
        assert_eq!(first.read_cut.conversation_id, start.conversation_id);
        assert_eq!(
            first.read_cut.activation_id.as_ref(),
            Some(&start.activation_id)
        );
        let attempt = first.snapshot.attempt.as_ref().unwrap();
        assert!(matches!(attempt.phase, ViewAttemptPhase::Running));
        let attempt_id = attempt
            .attempt_id
            .clone()
            .expect("the live Child has its bounded native Attempt identity");
        let native_before = child.evidence();
        let guidance = "water 水🙂 ".repeat(2_100);
        assert!(guidance.len() * 40 > 1_048_576);
        for ordinal in 0..40 {
            let MethodResult::AgentMessage {
                activation_id,
                resumed,
                ..
            } = transports::call(
                &client,
                100 + ordinal,
                Method::AgentSendMessage {
                    target: target.clone(),
                    agent_id: child.agent.clone(),
                    message: guidance.clone(),
                    attachments: vec![],
                },
            )
            .await
            else {
                panic!("native guidance receipt")
            };
            assert!(!resumed);
            assert_eq!(activation_id, start.activation_id);
        }
        let AgentObservation::Checkpoint {
            source: ObservationSource::Live,
            cursor: Some(end),
            checkpoint: large,
            ..
        } = observed(&client, 200, &target, &child.agent, None).await
        else {
            panic!("bounded large Child checkpoint")
        };
        assert_eq!(large.read_cut.conversation_id, end.conversation_id);
        assert_eq!(
            large.read_cut.activation_id.as_ref(),
            Some(&end.activation_id)
        );
        assert_eq!(
            large
                .read_cut
                .source_cut
                .as_ref()
                .unwrap()
                .read
                .pending_total,
            40
        );
        assert!(large.snapshot.inbound.pending.len() <= 32);
        assert_eq!(
            large.snapshot.attempt.as_ref().unwrap().attempt_id.as_ref(),
            Some(&attempt_id)
        );
        assert!(matches!(
            large.snapshot.attempt.as_ref().unwrap().phase,
            ViewAttemptPhase::Running
        ));
        assert_eq!(
            child.evidence().1,
            native_before.1,
            "observation never starts another model request"
        );
        assert_eq!(
            child.evidence().3,
            native_before.3,
            "the activation remains the original owner"
        );
        assert!(end.cursor > start.cursor);
        let AgentObservation::Checkpoint {
            source: ObservationSource::Live,
            cursor: Some(consumed),
            checkpoint: view,
            ..
        } = observed(&client, 201, &target, &child.agent, Some(start)).await
        else {
            panic!("latest live Child view")
        };
        let applied_cut = view.read_cut.clone();
        assert_eq!(applied_cut.conversation_id, consumed.conversation_id);
        assert_eq!(
            applied_cut.activation_id.as_ref(),
            Some(&consumed.activation_id)
        );
        assert_eq!(
            applied_cut.source_cut.as_ref().unwrap().read.pending_total,
            40
        );
        assert_eq!(view.cursor, consumed.cursor);
        assert_eq!(
            view.snapshot.attempt.as_ref().unwrap().attempt_id.as_ref(),
            Some(&attempt_id)
        );
        assert_eq!(consumed.agent_id, end.agent_id);
        assert_eq!(consumed.conversation_id, end.conversation_id);
        assert_eq!(consumed.activation_id, end.activation_id);
        assert!(consumed.cursor >= end.cursor);

        let MethodResult::CheckpointPage { page } = transports::call(
            &client,
            202,
            Method::ConversationCheckpointPage {
                target: target.clone(),
                agent_id: Some(child.agent.clone()),
                cut: applied_cut.clone(),
                domain: "inbound.pending".into(),
                offset: 0,
                limit: 1,
            },
        )
        .await
        else {
            panic!("current Child pending page")
        };
        assert_eq!(page.read_cut, applied_cut);
        assert_eq!(page.items.len(), 1);
        assert_eq!(page.items[0].offset, 2);
        assert_eq!(page.next_offset, Some(2));
        let MethodResult::CheckpointPage { page: next } = transports::call(
            &client,
            203,
            Method::ConversationCheckpointPage {
                target: target.clone(),
                agent_id: Some(child.agent.clone()),
                cut: applied_cut.clone(),
                domain: "inbound.pending".into(),
                offset: page.next_offset.unwrap(),
                limit: 1,
            },
        )
        .await
        else {
            panic!("advancing bounded Child page")
        };
        assert_eq!(next.read_cut, applied_cut);
        assert_eq!(next.items.len(), 1);
        assert_eq!(next.items[0].offset, 3);
        assert_eq!(next.next_offset, Some(3));
        assert_ne!(next.items[0].identity, page.items[0].identity);
        transports::call(
            &client,
            300,
            Method::TurnStart {
                input_id: uuid::Uuid::new_v4().to_string(),
                target: other.input_target(),
                content: wire_text("request-A independent Session"),
            },
        )
        .await;
        loop {
            let notification = client.next_notification().await.notification;
            let view = match notification {
                NotificationMethod::View {
                    target,
                    registration_id,
                    view,
                } if target == other => {
                    assert_eq!(registration_id, other_registration);
                    other_view = std::sync::Arc::clone(&view);
                    Some(view)
                }
                NotificationMethod::ViewDelta {
                    target,
                    registration_id,
                    delta,
                } if target == other => {
                    assert_eq!(registration_id, other_registration);
                    let view = std::sync::Arc::new(
                        delta.apply(&other_view).expect("lossless other ViewDelta"),
                    );
                    assert!(view.cursor > other_view.cursor);
                    other_view = std::sync::Arc::clone(&view);
                    Some(view)
                }
                _ => None,
            };
            if let Some(view) = view
                && view.snapshot.attempt.as_ref().is_some_and(|attempt| {
                    matches!(
                        attempt.phase,
                        crate::session_view::snapshot::ViewAttemptPhase::Settled { .. }
                    )
                })
            {
                break;
            }
        }
        let AgentObservation::Checkpoint {
            checkpoint: unchanged,
            ..
        } = observed(&client, 301, &target, &child.agent, None).await
        else {
            panic!("same connection remains usable")
        };
        assert_eq!(
            unchanged
                .snapshot
                .attempt
                .as_ref()
                .unwrap()
                .attempt_id
                .as_ref(),
            Some(&attempt_id)
        );
        assert!(matches!(
            unchanged.snapshot.attempt.as_ref().unwrap().phase,
            ViewAttemptPhase::Running
        ));
        assert!(
            !serving.is_finished(),
            "bounded reads keep the carrier alive"
        );
        client.close().await;
        let _ = serving.await.unwrap();
        child.close().await;
    }))
    .await;
}
