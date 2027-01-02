use super::super::{Fixture, app_server_conformance::AppServerConformanceDriver, bounded};
use super::{call, connected, initialize};
use crate::app_server::protocol::*;
use crate::session_view::{ViewCursor, checkpoint::ViewCheckpoint};

struct Following {
    target: AttachmentTarget,
    registration: String,
    received: ViewCursor,
    checkpoint: std::sync::Arc<ViewCheckpoint>,
}

async fn checkpoint(
    client: &impl AppServerConformanceDriver,
    target: &AttachmentTarget,
    id: i64,
) -> Box<crate::session_view::checkpoint::ViewCheckpoint> {
    let MethodResult::Checkpoint { checkpoint } = call(
        client,
        id,
        Method::SessionCheckpoint {
            target: target.clone(),
            trace_records: vec![],
        },
    )
    .await
    else {
        panic!("bounded authoritative checkpoint")
    };
    checkpoint
}

async fn subscribe(
    client: &impl AppServerConformanceDriver,
    target: AttachmentTarget,
    initial: std::sync::Arc<ViewCheckpoint>,
    id: i64,
) -> Following {
    let after_cursor = initial.cursor;
    let MethodResult::Subscribed {
        registration_id,
        target: confirmed,
        after_cursor: confirmed_cursor,
        ..
    } = call(
        client,
        id,
        Method::SessionSubscribe {
            target: target.clone(),
            after_cursor,
        },
    )
    .await
    else {
        panic!("subscription receipt")
    };
    assert_eq!(confirmed, target);
    assert_eq!(confirmed_cursor, after_cursor);
    Following {
        target,
        registration: registration_id,
        received: after_cursor,
        checkpoint: initial,
    }
}

async fn attach(
    client: &impl AppServerConformanceDriver,
    fixture: &Fixture,
    index: usize,
    id: i64,
) -> Following {
    let MethodResult::Attached { target, .. } = call(
        client,
        id,
        Method::SessionAttach {
            thread_id: fixture.sessions[index].active_conversation_id.clone(),
        },
    )
    .await
    else {
        panic!("identity attachment")
    };
    let initial = checkpoint(client, &target, id + 1).await;
    subscribe(client, target, std::sync::Arc::from(*initial), id + 2).await
}

async fn start(
    client: &impl AppServerConformanceDriver,
    target: &AttachmentTarget,
    text: &str,
    id: i64,
) -> crate::runtime::identity::MessageId {
    let MethodResult::TurnInputAccepted { message_id, .. } = call(
        client,
        id,
        Method::TurnStart {
            input_id: uuid::Uuid::new_v4().to_string(),
            target: target.input_target(),
            content: vec![UserInputBlock::Text(
                rustx_transcript::message::content::TextBlock { text: text.into() },
            )],
        },
    )
    .await
    else {
        panic!("native inbound accepted")
    };
    message_id
}

fn complete_view(
    following: &mut Following,
    target: &AttachmentTarget,
    registration: &str,
    view: std::sync::Arc<ViewCheckpoint>,
) {
    assert_eq!(target, &following.target);
    assert_eq!(registration, following.registration);
    assert!(view.cursor > following.received);
    following.received = view.cursor;
    following.checkpoint = view;
}

fn complete_delta(
    following: &mut Following,
    target: &AttachmentTarget,
    registration: &str,
    delta: &crate::session_view::delta::ViewDelta,
) {
    assert_eq!(target, &following.target);
    assert_eq!(registration, following.registration);
    let view = std::sync::Arc::new(
        delta
            .apply(&following.checkpoint)
            .expect("lossless ViewDelta"),
    );
    assert!(view.cursor > following.received);
    following.received = view.cursor;
    following.checkpoint = view;
}

async fn await_overflow(
    client: &impl AppServerConformanceDriver,
    following: &mut Following,
    sibling: &mut Following,
) {
    loop {
        match client.next_notification().await.notification {
            NotificationMethod::View {
                target,
                registration_id,
                view,
            } if target == following.target => {
                complete_view(following, &target, &registration_id, view);
            }
            NotificationMethod::ViewDelta {
                target,
                registration_id,
                delta,
            } if target == following.target => {
                complete_delta(following, &target, &registration_id, &delta);
            }
            NotificationMethod::View {
                target,
                registration_id,
                view,
            } if target == sibling.target => {
                complete_view(sibling, &target, &registration_id, view);
            }
            NotificationMethod::ViewDelta {
                target,
                registration_id,
                delta,
            } if target == sibling.target => {
                complete_delta(sibling, &target, &registration_id, &delta);
            }
            NotificationMethod::ObservationUnavailable {
                target,
                registration_id,
                message,
            } if target == following.target => {
                assert_eq!(registration_id, following.registration);
                assert!(message.contains("frame limit"), "{message}");
                return;
            }
            _ => {}
        }
    }
}

async fn await_view(
    client: &impl AppServerConformanceDriver,
    following: &mut Following,
    selected: impl Fn(&ViewCheckpoint) -> bool,
) {
    loop {
        match client.next_notification().await.notification {
            NotificationMethod::View {
                target,
                registration_id,
                view,
            } if target == following.target => {
                complete_view(following, &target, &registration_id, view);
                if selected(&following.checkpoint) {
                    return;
                }
            }
            NotificationMethod::ViewDelta {
                target,
                registration_id,
                delta,
            } if target == following.target => {
                complete_delta(following, &target, &registration_id, &delta);
                if selected(&following.checkpoint) {
                    return;
                }
            }
            NotificationMethod::ObservationUnavailable { target, .. }
                if target == following.target =>
            {
                panic!("a repaired native cut must not loop on the same oversized candidate")
            }
            _ => {}
        }
    }
}

async fn await_both_settlements(
    client: &impl AppServerConformanceDriver,
    affected: &mut Following,
    sibling: &mut Following,
) {
    let mut completed = [false; 2];
    while completed != [true, true] {
        match client.next_notification().await.notification {
            NotificationMethod::View {
                target,
                registration_id,
                view,
            } => {
                let index = if target == affected.target {
                    0
                } else if target == sibling.target {
                    1
                } else {
                    continue;
                };
                let following = if index == 0 {
                    &mut *affected
                } else {
                    &mut *sibling
                };
                complete_view(following, &target, &registration_id, view);
                if let Some(crate::session_view::ViewAttemptPhase::Settled { outcome }) =
                    following
                        .checkpoint
                        .snapshot
                        .attempt
                        .as_ref()
                        .map(|attempt| &attempt.phase)
                {
                    assert!(matches!(
                        outcome,
                        crate::session_view::event::ViewOutcome::Completed { .. }
                    ));

                    completed[index] = true;
                }
            }
            NotificationMethod::ViewDelta {
                target,
                registration_id,
                delta,
            } => {
                let index = if target == affected.target {
                    0
                } else if target == sibling.target {
                    1
                } else {
                    continue;
                };
                let following = if index == 0 {
                    &mut *affected
                } else {
                    &mut *sibling
                };
                complete_delta(following, &target, &registration_id, &delta);
                if let Some(crate::session_view::ViewAttemptPhase::Settled { outcome }) =
                    following
                        .checkpoint
                        .snapshot
                        .attempt
                        .as_ref()
                        .map(|attempt| &attempt.phase)
                {
                    assert!(matches!(
                        outcome,
                        crate::session_view::event::ViewOutcome::Completed { .. }
                    ));

                    completed[index] = true;
                }
            }
            NotificationMethod::ObservationUnavailable { target, .. }
                if target == affected.target || target == sibling.target =>
            {
                panic!("recovery must resume the current view");
            }
            _ => {}
        }
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn t06_native_notification_overflow_repairs_at_checkpoint_without_applying_failed_cursor() {
    bounded(Box::pin(async {
        let fixture = Fixture::new().await;
        let (client, serving) = connected(&fixture, true).await;
        initialize(&client).await;
        let mut affected = attach(&client, &fixture, 0, 10).await;
        let mut sibling = attach(&client, &fixture, 1, 20).await;
        let fault =
            crate::app_server::transport::notification_fault::once(&affected.registration, 128);
        let message = start(
            &client,
            &affected.target,
            "request-A oversize native effect",
            30,
        )
        .await;
        fixture.gates[0].wait_entered().await;
        await_overflow(&client, &mut affected, &mut sibling).await;
        assert!(fault.fired());

        let native = fixture
            .manager
            .load(&affected.target.session_id, None)
            .await
            .unwrap();
        assert!(native.inspect_runtime().unwrap().has_current_attempt());
        assert_eq!(native.incarnation_id(), affected.target.runtime_incarnation);
        let sibling_message =
            start(&client, &sibling.target, "request-B healthy sibling", 40).await;
        fixture.gates[1].wait_entered().await;
        await_view(&client, &mut sibling, |view| {
            view.snapshot
                .message_descriptors
                .iter()
                .any(|descriptor| descriptor.identity.as_ref() == Some(&sibling_message))
        })
        .await;
        let recovered = checkpoint(&client, &affected.target, 50).await;
        assert!(recovered.cursor > affected.received);
        assert!(
            recovered
                .snapshot
                .message_descriptors
                .iter()
                .any(|header| header.identity.as_ref() == Some(&message))
        );
        assert!(
            recovered
                .snapshot
                .messages
                .iter()
                .any(|entry| entry.id() == &message)
        );
        let mut resumed = subscribe(
            &client,
            affected.target.clone(),
            std::sync::Arc::from(*recovered.clone()),
            51,
        )
        .await;
        assert_ne!(resumed.registration, affected.registration);
        fixture.gates[0].release();
        fixture.gates[1].release();
        await_both_settlements(&client, &mut resumed, &mut sibling).await;
        assert!(resumed.received > recovered.cursor);
        assert!(
            fault.fired(),
            "the one-shot error did not rewrite native history"
        );
        assert!(
            !serving.is_finished(),
            "the healthy socket remains connected after recovery"
        );
        // Driver.close aborts its pumps; fixture teardown may reset the socket
        // without a WebSocket close handshake after every functional assertion.
        client.close().await;
        let _ = serving.await.unwrap();
        fixture.close().await;
    }))
    .await;
}
