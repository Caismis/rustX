#![allow(clippy::large_futures)]
use super::*;

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn queued_edit_hook_checks_native_eligibility_and_deduplicates_requests() {
    use rustx_session::{InboundDraft, PendingInboundRef, PendingMutationOutcome as Outcome};
    use rustx_transcript::message::types::{InboundKind, UserContentBlock, UserSource};
    use std::sync::Arc;

    Box::pin(bounded(async {
        let fixture = Fixture::with_session_count(None, 1).await;
        let directory = fixture.manager.configuration.source_bindings().home_directory
            .join("rustx/.agents/hooks");
        std::fs::create_dir_all(&directory).unwrap();
        std::fs::write(directory.join("edit-gate.toml"), r#"
phase = "user_prompt_submit"
deadline_seconds = 5
[handler]
type = "command"
argv = ["/bin/sh", "-c", '''cat >/dev/null && echo ran >> edit-hook-runs && printf '%s' '{"version":1,"result":{"decision":"deny","reason":"fixture veto"}}' ''']
"#).unwrap();
        let mut client = fixture.start_execution(0).await;
        let connection = AppServerConnection::new(fixture.host.clone());
        initialize(&connection).await;
        let target = attach(&connection, &fixture, 0).await;
        let runtime = fixture.manager.configuration_runtime(&fixture.sessions[0].id).unwrap();
        let store = runtime.store();
        let accept = |content| {
            let item = store.accept_inbound(InboundDraft {
                message_id: None,
                source: UserSource::Human,
                kind: InboundKind::QueuedMessage,
                content,
                timestamp: chrono::Utc::now(),
                correlation: None,
            }).unwrap();
            PendingInboundRef { sequence: item.sequence, revision: 0 }
        };
        let expected = accept(input("original"));
        let image = rustx_transcript::message::content::ImageReference {
            artifact_id: runtime.tool_runtime().artifacts().put_bounded(b"fixture image bytes").unwrap(),
            alt: None,
        };
        let with_image = accept(vec![UserContentBlock::Image(image)]);
        let before = store.load_pending().unwrap();
        let marker = fixture.workspaces[0].join("edit-hook-runs");
        let edit = |edit_id: &str, expected: &PendingInboundRef, text: &str| Method::InboundEdit {
            target: target.clone(), edit_id: edit_id.into(), expected: expected.clone(), text: text.into(),
        };

        for (id, reference, text) in [
            ("blank-edit", &expected, " \n\t "),
            ("image-edit", &with_image, "replace image"),
        ] {
            assert!(matches!(
                call(&connection, 710, edit(id, reference, text)).await,
                MethodResult::InboundMutation { outcome: Outcome::InvalidItem }
            ));
        }
        assert!(!marker.exists());
        assert_eq!(store.load_pending().unwrap(), before);

        let original = || edit("rejected-edit", &expected, "replacement");
        let denial = rejected_with_id(&connection, 713, original()).await;
        assert_eq!(rejected_with_id(&connection, 714, original()).await, denial);
        assert_eq!(std::fs::read_to_string(&marker).unwrap(), "ran\n");
        assert_eq!(store.load_pending().unwrap(), before);

        let tools = runtime.tool_runtime();
        let hooks = tools.hooks.as_ref().unwrap();
        let mut policy = (*hooks.policy()).clone();
        policy.hooks.clear();
        std::fs::remove_file(directory.join("edit-gate.toml")).unwrap();
        hooks.publish(Arc::new(policy));
        assert_eq!(rejected_with_id(&connection, 715, original()).await, denial);
        assert!(matches!(
            call(&connection, 711, edit("fresh-edit", &expected, "replacement")).await,
            MethodResult::InboundMutation { outcome: Outcome::Applied { .. } }
        ));
        let after = store.load_pending().unwrap();
        assert_eq!(after[0].revision, 1);
        assert_eq!(after[0].message.content, input("replacement"));
        assert!(matches!(
            call(&connection, 712, edit("stale-edit", &expected, "stale replacement")).await,
            MethodResult::InboundMutation { outcome: Outcome::Conflict }
        ));
        assert_eq!(store.load_pending().unwrap(), after);
        assert_eq!(std::fs::read_to_string(&marker).unwrap(), "ran\n");
        fixture.close().await;
        let _ = client.kill().await;
    })).await;
}

#[tokio::test]
async fn hosted_uploads_share_the_normal_request_id_association() {
    use crate::app_server::host_upload::{HostUploadRefusal, fixtures};

    bounded(async {
        let fixture = Fixture::with_session_count(None, 1).await;
        let connection = AppServerConnection::new(fixture.host.clone());
        initialize(&connection).await;
        let mut upload = fixtures().remove(0);
        let mut notification = serde_json::to_value(&upload).unwrap();
        notification.as_object_mut().unwrap().remove("id");
        assert!(
            connection
                .handle_json(&notification.to_string())
                .await
                .is_none()
        );
        notification["id"] = serde_json::Value::Null;
        let Some(Response::Failure(invalid_id)) =
            connection.handle_json(&notification.to_string()).await
        else {
            panic!("null ID is an invalid request");
        };
        assert_eq!(invalid_id.error.code, -32600);
        upload.id = RequestId::Integer(60);
        let record = serde_json::to_string(&upload).unwrap();
        let ordinary = connection.admitted_request_for_test(Request {
            jsonrpc: JsonRpcVersion::V2,
            id: upload.id,
            call: Method::ServerInfo {},
        });
        let Response::Failure(duplicate) = connection.handle_json(&record).await.unwrap() else {
            panic!("duplicate request ID")
        };
        assert_eq!(duplicate.error.data, Some(ErrorData::DuplicateRequestId));
        drop(ordinary.await);
        let Response::Failure(late) = connection.handle_json(&record).await.unwrap() else {
            panic!("upload for a resolved callback")
        };
        assert_eq!(
            late.error.data,
            Some(ErrorData::HostUploadRejected {
                reason: HostUploadRefusal::Late
            })
        );
        drop(connection);
        fixture.close().await;
    })
    .await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 6)]
async fn headless_interactions_broadcast_survive_disconnect_and_select_one_response() {
    bounded(async {
        use {rustx_events::runtime::interaction::{ApprovalDecision, InteractionResponse}, crate::runtime::interaction::InteractionSettleGate, rustx_events::interaction::QuestionnaireResponse};
        use std::sync::Arc;
        struct ReleaseSettlement(Arc<InteractionSettleGate>);
        impl Drop for ReleaseSettlement {fn drop(&mut self){self.0.release();}}
        for tool in ["read", "ask_user_question"] {
            for first in ["response", "error", "invalid"] {
                let f = Fixture::with_session_count(Some(tool), 1).await;
                let connection = Arc::new(AppServerConnection::new(f.host.clone()));
                initialize(&connection).await;
                let initial = attach(&connection, &f, 0).await;
                let identity = f.manager.load(&initial.session_id, None).await.unwrap();
                let runtime = identity.inspect_runtime().unwrap();
                if tool == "read" { runtime.install_test_pre_tool_policy(Arc::new(AskPolicy)); }
                let coordinator = runtime.interaction_test_owner();
                call(&connection, 60, Method::TurnStart { input_id: uuid::Uuid::new_v4().to_string(),
                    target: initial.input_target(), content: vec![UserInputBlock::Text(rustx_transcript::message::content::TextBlock { text:"request-A".into() })],
                }).await;
                f.gates[0].wait_entered().await;
                call(&connection, 61, Method::SessionDetach { target:initial.clone() }).await;
                f.gates[0].release();
                coordinator.pending_published.notified().await;
                assert_eq!(coordinator.pending_count(), 1);
                let waiting = crate::app_server::thread_status::ThreadStatus::Active { active_flags: vec![if tool == "read" {crate::app_server::thread_status::ThreadActiveFlag::WaitingOnApproval} else {crate::app_server::thread_status::ThreadActiveFlag::WaitingOnUserInput}] };
                assert_eq!(super::status::read(&connection, &initial.conversation_id).await.status, waiting);
                let target = attach(&connection, &f, 0).await;
                let MethodResult::Checkpoint { checkpoint } = call(&connection, 62, Method::SessionCheckpoint { trace_records:vec![],target:target.clone() }).await else { panic!("checkpoint") };
                let interaction = checkpoint.snapshot.pending_interactions[0].interaction.clone();
                call(&connection, 63, Method::SessionSubscribe {target:target.clone(),after_cursor:checkpoint.cursor}).await;
                let ServerMessage::Request(request) = connection.next_server_message().await.unwrap() else { panic!("request") };
                let rival = AppServerConnection::new(f.host.clone()); initialize(&rival).await;
                let target = attach(&rival, &f, 0).await;
                let MethodResult::Checkpoint { checkpoint } = call(&rival, 62, Method::SessionCheckpoint {trace_records:vec![],target:target.clone()}).await else { panic!("checkpoint") };
                call(&rival, 63, Method::SessionSubscribe {target,after_cursor:checkpoint.cursor}).await;
                let ServerMessage::Request(replayed) = rival.next_server_message().await.unwrap() else { panic!("request replay") };
                assert_eq!(request, replayed);
                let third = AppServerConnection::new(f.host.clone()); initialize(&third).await;
                let third_target = attach(&third, &f, 0).await;
                let MethodResult::Checkpoint {checkpoint:third_checkpoint}=call(&third,64,Method::SessionCheckpoint{target:third_target.clone(),trace_records:vec![]}).await else {panic!("third checkpoint")};
                call(&third,65,Method::SessionSubscribe{target:third_target,after_cursor:third_checkpoint.cursor}).await;
                let ServerMessage::Request(third_request)=third.next_server_message().await.unwrap() else {panic!("third subscriber")};
                assert_eq!(third_request,request);
                assert_eq!(coordinator.pending_count(),1);
                assert_eq!(super::status::read(&third,&initial.conversation_id).await.status,waiting);
                connection.close(); assert_eq!(coordinator.pending_count(),1);
                let response = if tool == "read" { InteractionResponse::Approval {decision:ApprovalDecision::Allow} }
                    else { InteractionResponse::Questionnaire {response:QuestionnaireResponse::Declined} };
                let result = serde_json::to_value(response).unwrap();
                let winner = match first {
                    "response" => serde_json::json!({"jsonrpc":"2.0","id":request.id,"result":result}),
                    "invalid" => serde_json::json!({"jsonrpc":"2.0","id":request.id,"result":"invalid domain payload"}),
                    _ => serde_json::json!({"jsonrpc":"2.0","id":request.id,"error":{"code":-32000,"message":"declined"}}),
                };
                let gate = Arc::new(InteractionSettleGate::default()); gate.arm();let _release=ReleaseSettlement(gate.clone()); coordinator.install_before_settle_gate(gate.clone());
                assert!(rival.handle_json(&winner.to_string()).await.is_none());
                let entered = gate.clone(); tokio::task::spawn_blocking(move || entered.wait_entered()).await.unwrap();
                let loser = serde_json::json!({"jsonrpc":"2.0","id":request.id,"result":result});
                assert!(rival.handle_json(&loser.to_string()).await.is_none());
                let ServerMessage::Resolved {params,..} = rival.next_server_message().await.unwrap() else { panic!("resolved") };
                assert_eq!(params.request_id, request.id);
                assert_eq!(super::status::read(&rival,&initial.conversation_id).await.status,waiting,"claiming the transport reply does not settle the native wait");
                gate.release();
                loop {
                    if let NotificationMethod::View { view, .. } =
                        rival.next_notification().await.notification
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
                assert_eq!(coordinator.pending_count(),0);
                assert!(runtime.with_pending_interaction_header(&interaction, |_| ()).is_none());
                super::status::next_status(&third,&initial.conversation_id,&crate::app_server::thread_status::ThreadStatus::Idle).await;
                drop(coordinator); drop(runtime); drop(connection); drop(rival); drop(third); f.close().await;
            }
        }
    }).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn exact_pending_mutations_are_routed_cas_bound_and_do_not_cancel_attempts() {
    use rustx_session::{PendingInboundRef, PendingMutationOutcome as Outcome};
    bounded(async {
        let f = Fixture::new().await;
        let connection = AppServerConnection::new(f.host.clone());
        initialize(&connection).await;
        let a = attach(&connection, &f, 0).await;
        let b = attach(&connection, &f, 1).await;
        let content = |text: &str| {
            vec![UserInputBlock::Text(rustx_transcript::message::content::TextBlock {
                text: text.into(),
            })]
        };
        call(
            &connection,
            700,
            Method::TurnStart { input_id: uuid::Uuid::new_v4().to_string(),
                target: a.input_target(),
                content: content("request-A"),
            },
        )
        .await;
        f.gates[0].wait_entered().await;
        let MethodResult::InboundAccepted {
            message_id,
            inbound_sequence,
        } = call(
            &connection,
            701,
            Method::InboundQueue { input_id: uuid::Uuid::new_v4().to_string(),
                target: a.input_target(),
                content: content("pending original"),
            },
        )
        .await
        else {
            panic!("accepted")
        };
        let expected = PendingInboundRef {
            sequence: inbound_sequence,
            revision: 0,
        };
        assert!(matches!(
            call(
                &connection,
                702,
                Method::InboundRemove {
                    target: b,
                    expected: expected.clone()
                }
            )
            .await,
            MethodResult::InboundMutation {
                outcome: Outcome::NotPending
            }
        ));
        let mut wrong = a.clone();
        wrong.conversation_id = crate::runtime::identity::ConversationId::new(
            "conv_8810ad58-1e59-72bc-8928-b261707a7130",
        );
        assert_eq!(
            rejected(
                &connection,
                Method::InboundRemove {
                    target: wrong,
                    expected: expected.clone()
                }
            )
            .await,
            ErrorData::StaleAttachment
        );
        let mut wrong_incarnation = a.clone();
        wrong_incarnation.runtime_incarnation = serde_json::from_str("0").unwrap();
        let mut wrong_attachment = a.clone();
        wrong_attachment.attachment_id = crate::session_view::AttachmentId::new("obsolete");
        let mut wrong_session = a.clone();
        wrong_session.session_id = f.sessions[1].id.clone();
        for target in [wrong_incarnation, wrong_attachment, wrong_session] {
            assert_eq!(
                rejected(
                    &connection,
                    Method::InboundEdit {
                        target,
                        edit_id: "stale-attachment-edit".into(),
                        expected: expected.clone(),
                        text: "must not commit".into(),
                    }
                )
                .await,
                ErrorData::StaleAttachment
            );
        }
        assert!(matches!(
            call(
                &connection,
                703,
                Method::InboundEdit {
                    target: a.clone(),
                    edit_id: "queued-text-edit".into(),
                    expected: expected.clone(),
                    text: "edited pending".into()
                }
            )
            .await,
            MethodResult::InboundMutation {
                outcome: Outcome::Applied { .. }
            }
        ));
        assert!(matches!(
            call(
                &connection,
                704,
                Method::InboundRemove {
                    target: a.clone(),
                    expected: expected.clone()
                }
            )
            .await,
            MethodResult::InboundMutation {
                outcome: Outcome::Conflict
            }
        ));
        let MethodResult::Checkpoint {
            checkpoint: checkpoint_11,
        } = call(
            &connection,
            705,
            Method::SessionCheckpoint {
                target: a.clone(),
                trace_records: vec![],
            },
        )
        .await
        else {
            panic!("snapshot")
        };
        let snapshot = Box::new(checkpoint_11.snapshot);
        assert_eq!(snapshot.inbound.pending.len(), 1);
        assert_eq!(snapshot.inbound.pending[0].revision, 1);
        assert_eq!(snapshot.inbound.pending[0].message.id, message_id,
            "native edit retains the authoritative Message identity without requiring it in the bounded CAS locator");
        assert_eq!(
            snapshot.inbound.pending[0].message.content,
            input("edited pending")
        );
        let expected = PendingInboundRef {
            revision: 1,
            ..expected
        };
        assert!(matches!(
            call(
                &connection,
                706,
                Method::InboundRemove {
                    target: a.clone(),
                    expected: expected.clone()
                }
            )
            .await,
            MethodResult::InboundMutation {
                outcome: Outcome::Applied { .. }
            }
        ));
        assert!(matches!(
            call(
                &connection,
                707,
                Method::InboundRemove {
                    target: a.clone(),
                    expected
                }
            )
            .await,
            MethodResult::InboundMutation {
                outcome: Outcome::NotPending
            }
        ));
        let MethodResult::Checkpoint {
            checkpoint: checkpoint_12,
        } = call(
            &connection,
            708,
            Method::SessionCheckpoint {
                target: a.clone(),
                trace_records: vec![],
            },
        )
        .await
        else {
            panic!("snapshot")
        };
        let snapshot = Box::new(checkpoint_12.snapshot);
        assert_eq!(snapshot.inbound.pending, [] as [crate::session_view::snapshot::InboundItemView; 0]);
        assert!(
            f.manager
                .load(&a.session_id, None)
                .await
                .unwrap()
                .inspect_runtime()
                .unwrap()
                .has_current_attempt()
        );
        assert_eq!(f.provider.request_bodies().len(), 1);
        f.close().await;
    })
    .await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn direct_turn_steer_reports_steer_unavailable_non_admission_while_inbound_steer_stays_strict()
 {
    use crate::runtime::driver::Gate;
    use rustx_session::{PendingInboundRef, PendingMutationOutcome, PendingSteerScope};
    use std::sync::Arc;
    bounded(async {
        let f = Fixture::new().await;
        let connection = AppServerConnection::new(f.host.clone());
        initialize(&connection).await;
        let target = attach(&connection, &f, 0).await;
        let stale_turn = crate::runtime::identity::AttemptId::new("missing-attempt");
        let reusable_input_id = uuid::Uuid::new_v4().to_string();
        let text_input = |text: &str| {
            vec![UserInputBlock::Text(
                rustx_transcript::message::content::TextBlock { text: text.into() },
            )]
        };

        assert_eq!(
            rejected(
                &connection,
                Method::TurnSteer {
                    target: target.input_target(),
                    input_id: reusable_input_id.clone(),
                    expected_turn_id: stale_turn.clone(),
                    content: text_input("fall back to queue"),
                },
            )
            .await,
            ErrorData::SteerUnavailable,
        );
        let runtime = f.load(0).await.unwrap().unwrap().inspect_runtime().unwrap();
        let closing = Arc::new(Gate::default());
        let settled = Arc::new(Gate::default());
        let _closing_release = closing.arm_scoped();
        let _settled_release = settled.arm_scoped();
        runtime.install_before_restore_gate(closing.clone());
        runtime.install_residency_probe(None, Some(settled.clone()));
        let MethodResult::TurnInputAccepted {
            turn_id: active_turn,
            disposition: TurnInputDisposition::Started,
            ..
        } = call(
            &connection,
            801,
            Method::TurnStart {
                target: target.input_target(),
                input_id: uuid::Uuid::new_v4().to_string(),
                content: text_input("active-attempt"),
            },
        )
        .await
        else {
            panic!("started attempt")
        };
        f.gates[0].wait_entered().await;

        let MethodResult::InboundAccepted {
            inbound_sequence, ..
        } = call(
            &connection,
            802,
            Method::InboundQueue {
                target: target.input_target(),
                input_id: reusable_input_id,
                content: text_input("fall back to queue"),
            },
        )
        .await
        else {
            panic!("same inputId must succeed after steer_unavailable non-admission");
        };
        let pending = PendingInboundRef {
            sequence: inbound_sequence,
            revision: 0,
        };

        assert_eq!(
            rejected(
                &connection,
                Method::InboundSteer {
                    target: target.clone(),
                    expected_turn_id: stale_turn,
                    scope: PendingSteerScope::Row {
                        expected: pending.clone(),
                    },
                },
            )
            .await,
            ErrorData::InvalidState,
        );

        assert!(matches!(
            call(
                &connection,
                803,
                Method::TurnCancel {
                    target: target.clone(),
                    turn_id: active_turn.clone(),
                },
            )
            .await,
            MethodResult::CancellationAccepted { attempt_id } if attempt_id == active_turn
        ));
        closing.wait_entered_async().await;

        let cancelled_steer_input_id = uuid::Uuid::new_v4().to_string();
        let cancelled_steer = Method::TurnSteer {
            target: target.input_target(),
            input_id: cancelled_steer_input_id.clone(),
            expected_turn_id: active_turn.clone(),
            content: text_input("steered-after-cancel"),
        };
        assert_eq!(
            rejected(&connection, cancelled_steer.clone()).await,
            ErrorData::SteerUnavailable,
        );
        let start_next_turn = Method::TurnStart {
            target: target.input_target(),
            input_id: uuid::Uuid::new_v4().to_string(),
            content: text_input("start-next-turn"),
        };
        assert_eq!(
            rejected(&connection, start_next_turn.clone()).await,
            ErrorData::InvalidState,
        );
        assert_eq!(
            rejected(
                &connection,
                Method::InboundSteer {
                    target: target.clone(),
                    expected_turn_id: active_turn.clone(),
                    scope: PendingSteerScope::Row {
                        expected: pending.clone(),
                    },
                },
            )
            .await,
            ErrorData::InvalidState,
        );

        assert!(matches!(
            call(
                &connection,
                804,
                Method::InboundRemove {
                    target: target.clone(),
                    expected: pending,
                },
            )
            .await,
            MethodResult::InboundMutation {
                outcome: PendingMutationOutcome::Applied { .. },
            }
        ));
        closing.release();
        settled.wait_entered_async().await;
        assert_eq!(
            rejected(&connection, cancelled_steer).await,
            ErrorData::SteerUnavailable,
        );
        let MethodResult::TurnInputAccepted {
            turn_id,
            disposition: TurnInputDisposition::Started,
            ..
        } = call(&connection, 805, start_next_turn).await
        else {
            panic!("a settled cancellation allows a new Turn to start")
        };
        assert_ne!(turn_id, active_turn);
        settled.release();
        assert!(matches!(
            call(
                &connection,
                806,
                Method::InboundQueue {
                    target: target.input_target(),
                    input_id: cancelled_steer_input_id,
                    content: text_input("steered-after-cancel"),
                },
            )
            .await,
            MethodResult::InboundAccepted { .. }
        ));
        f.gates[0].release();
        f.close().await;
    })
    .await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_committed_attempt_accepts_the_next_input_before_slot_release() {
    use crate::runtime::driver::Gate;
    use std::sync::Arc;

    bounded(async {
        let f = Fixture::new().await;
        let connection = AppServerConnection::new(f.host.clone());
        initialize(&connection).await;
        let target = attach(&connection, &f, 0).await;
        let runtime = f.load(0).await.unwrap().unwrap().inspect_runtime().unwrap();
        let closing = Arc::new(Gate::default());
        let _release = closing.arm_scoped();
        runtime.install_before_restore_gate(closing.clone());
        let first = runtime
            .start_or_steer_vetted(
                input("first"),
                None,
                rustx_session::inbox::input_correlation(&uuid::Uuid::new_v4().to_string()).unwrap(),
                None,
            )
            .unwrap()
            .attempt
            .await
            .unwrap();
        f.gates[0].wait_entered().await;
        f.gates[0].release();
        closing.wait_entered_async().await;
        let id = uuid::Uuid::new_v4().to_string();
        assert_eq!(
            rejected(
                &connection,
                Method::TurnSteer {
                    target: target.input_target(),
                    input_id: id.clone(),
                    expected_turn_id: first.clone(),
                    content: vec![UserInputBlock::Text(
                        rustx_transcript::message::content::TextBlock {
                            text: "next".into()
                        }
                    )],
                }
            )
            .await,
            ErrorData::SteerUnavailable,
        );
        let mut next = runtime
            .start_or_steer_vetted(
                input("next"),
                None,
                rustx_session::inbox::input_correlation(&id).unwrap(),
                None,
            )
            .unwrap();
        assert!(next.started);
        assert_eq!(
            next.attempt.try_recv(),
            Err(tokio::sync::oneshot::error::TryRecvError::Empty)
        );
        closing.release();
        assert_ne!(first, next.attempt.await.unwrap());
        f.close().await;
    })
    .await;
}
