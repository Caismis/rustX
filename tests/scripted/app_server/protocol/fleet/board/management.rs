use super::collaboration::{offers, turn};
use super::*;
use crate::runtime::ApprovalMode;
use crate::runtime::conversation_runtime::NativeAttemptOutcome;
use crate::runtime::interaction::{ApprovalDecision, InteractionKind, InteractionResponse};
use crate::tools::native::fleet::NAMES;
use serde_json::{Value, json};

fn tool_result(f: &Fixture, id: &str) -> String {
    let request: Value = serde_json::from_str(f.provider.request_bodies().last().unwrap()).unwrap();
    request["messages"]
        .as_array()
        .unwrap()
        .iter()
        .rev()
        .find(|m| m["role"] == "tool" && m["tool_call_id"] == id)
        .expect("provider received the tool result")["content"]
        .as_str()
        .unwrap()
        .to_owned()
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn only_user_creation_joins_the_root_and_preserves_receipts() {
    bounded(async {
        let f = Fixture::with_tool(Some("fleet")).await;
        let client = AppServerConnection::new(f.host.clone());
        initialize(&client).await;
        let target = attach(&client, &f, 1).await;
        let runtime = f.manager.configuration_runtime(&target.session_id).unwrap();
        f.gates[0].release();
        let args = json!({"operation_id":"new-team","name":"Flight","max_active_members":3});
        turn(&client, &target, &format!("fleet_create {args}")).await;
        let created = runtime.attempt_settlement(0).await;
        assert!(matches!(created.outcome, NativeAttemptOutcome::Completed));
        let initial: Value = serde_json::from_str(&f.provider.request_bodies()[0]).unwrap();
        for name in NAMES {
            assert!(!offers(&initial, name));
        }
        assert!(!offers(&initial, "fleet_create"));
        assert_eq!(f.manager.fleet_list().await.unwrap().len(), 0);
        let create = || {
            f.manager.fleet_create(
                &target.session_id,
                &target.conversation_id,
                "new-team",
                fleet::FleetCreation {
                    name: "Flight".into(),
                    max_active_members: 3,
                },
            )
        };
        let outcome = create().await.unwrap();
        let fleet = team(&f).await;
        assert_eq!(fleet.name, "Flight");
        assert_eq!(fleet.max_active_members, 3);
        assert_eq!(fleet.run_id, None);
        let [member] = fleet.members.as_slice() else {
            panic!("only the creator joins")
        };
        assert_eq!(member.session_id, target.session_id);
        assert_eq!(member.conversation_id, target.conversation_id);
        assert_eq!(outcome.fleet_id, fleet.fleet_id);
        assert_eq!(outcome.membership_id.as_ref(), Some(&member.membership_id));
        assert_eq!(outcome.run_id, None);

        turn(&client, &target, &format!("fleet_create {args}")).await;
        let replay = runtime.attempt_settlement(created.ordinal).await;
        assert!(!tool_result(&f, "fleet_create-call").contains(&fleet.fleet_id));
        assert_eq!(create().await.unwrap(), outcome);
        let next = f.provider.request_bodies().len();
        let start = json!({"operation_id":"model-start","expected_revision":fleet.revision,
            "action":{"kind":"start"}});
        turn(&client, &target, &format!("fleet_manage {start}")).await;
        let stopped = runtime.attempt_settlement(replay.ordinal).await;
        assert!(matches!(stopped.outcome, NativeAttemptOutcome::Completed));
        let request: Value = serde_json::from_str(&f.provider.request_bodies()[next]).unwrap();
        for name in NAMES {
            assert!(!offers(&request, name));
        }
        assert_eq!(team(&f).await, fleet);
        let started = command(
            &client,
            "activate",
            FleetAction::Start {
                fleet_id: fleet.fleet_id,
                expected_revision: fleet.revision,
            },
        )
        .await;
        assert!(started.run_id.is_some());
        assert_eq!(team(&f).await.run_id, started.run_id);
        drop(runtime);
        f.close().await;
    })
    .await;
}

#[derive(Clone, Copy)]
enum Decision {
    Deny,
    Cancel,
    RestartThenAllow,
    Allow,
}

#[derive(Clone, Copy, Debug)]
enum Action {
    Invite,
    Leave,
    Retire,
    Stop,
    SetEdge,
    SetLimit,
    SetDuties,
}

async fn propose(mode: ApprovalMode, action: Action, decision: Decision) {
    let (fixture, index) = match mode {
        ApprovalMode::Plan => ("fleet", 0),
        ApprovalMode::FullAccess => ("fleet", 1),
        ApprovalMode::Automatic => ("fleet_automatic", 0),
    };
    let f = Fixture::with_tool(Some(fixture)).await;
    let client = AppServerConnection::new(f.host.clone());
    initialize(&client).await;
    let initial = running(&f, &client).await;
    let target = attach(&client, &f, index).await;
    let runtime = f.manager.configuration_runtime(&target.session_id).unwrap();
    assert_eq!(runtime.approval_mode(), mode);
    let owner = runtime.interaction_test_owner();
    let caller = initial
        .members
        .iter()
        .find(|m| m.session_id == target.session_id)
        .unwrap();
    let peer = initial
        .members
        .iter()
        .find(|m| m.session_id != target.session_id)
        .unwrap();
    let edge = fleet::FleetEdge {
        source: caller.membership_id.clone(),
        target: peer.membership_id.clone(),
    };
    let (change, groups_after) = match action {
        Action::Invite => {
            command(
                &client,
                "remove-peer",
                FleetAction::Remove {
                    fleet_id: initial.fleet_id.clone(),
                    expected_revision: initial.revision.clone(),
                    membership_id: peer.membership_id.clone(),
                },
            )
            .await;
            (
                json!({"kind":"invite","session_id":peer.session_id,"conversation_id":peer.conversation_id}),
                2,
            )
        }
        Action::Leave => (json!({"kind":"leave"}), 1),
        Action::Retire => (
            json!({"kind":"retire","membership_id":peer.membership_id}),
            1,
        ),
        Action::Stop => (json!({"kind":"stop"}), 2),
        Action::SetEdge => (
            json!({"kind":"set_edge","source":edge.source,"target":edge.target,"enabled":true}),
            1,
        ),
        Action::SetLimit => (json!({"kind":"set_limit","max_active_members":3}), 2),
        Action::SetDuties => (
            json!({"kind":"set_duties","membership_id":peer.membership_id,"duties":"Review"}),
            2,
        ),
    };
    let fleet = if matches!(action, Action::Invite) {
        team(&f).await
    } else {
        initial.clone()
    };
    let mut args =
        json!({"operation_id":"change","expected_revision":fleet.revision,"action":change});
    f.gates[0].release();
    turn(&client, &target, &format!("fleet_manage {args}")).await;
    let approve_script = || async {
        if mode == ApprovalMode::Automatic {
            owner.pending_published.notified().await;
            let pending = owner.pending_snapshot().remove(0);
            assert!(
                matches!(pending.kind, InteractionKind::Approval { tool_name, .. } if tool_name == "codemode")
            );
            owner
                .respond_async(
                    &pending.id,
                    InteractionResponse::Approval {
                        decision: ApprovalDecision::Allow,
                    },
                )
                .await
                .unwrap();
            return Some(pending.id);
        }
        None
    };
    let script_id = approve_script().await;
    tokio::select! {
        () = owner.pending_published.notified() => {}
        settlement = runtime.attempt_settlement(0) => panic!("{mode:?} {action:?} settled without approval: {settlement:?}"),
    }
    let pending = owner.pending_snapshot().remove(0);
    let InteractionKind::Approval {
        tool_name,
        invocation_id,
        approval_mode,
        arguments,
        ..
    } = pending.kind
    else {
        panic!("management approval")
    };
    assert_eq!(tool_name, "fleet_manage");
    assert!(
        matches!(invocation_id, crate::tools::types::ToolInvocationId::Programmatic { attempt_id, .. }
        if Some(&attempt_id) == pending.execution.attempt_id())
    );
    assert_eq!(approval_mode, mode);
    let affected = matches!(action, Action::SetEdge).then_some(&edge);
    args["review"] = json!({"fleet_id":fleet.fleet_id,"run_id":fleet.run_id,"name":"Flight",
        "membership_id":caller.membership_id,"affected_edges":affected.as_slice(),
        "groups_before":fleet.members.len(),"groups_after":groups_after});
    assert_eq!(arguments, args);
    assert_eq!(team(&f).await, fleet);
    let MethodResult::Checkpoint { checkpoint } = call(
        &client,
        71,
        Method::SessionCheckpoint {
            target: target.clone(),
            trace_records: vec![],
        },
    )
    .await
    else {
        panic!("checkpoint")
    };
    call(
        &client,
        72,
        Method::SessionSubscribe {
            target: target.clone(),
            after_cursor: checkpoint.cursor,
        },
    )
    .await;
    let request = loop {
        let ServerMessage::Request(request) = client.next_server_message().await.unwrap() else {
            continue;
        };
        let ServerRequestMethod::Interaction { interaction, .. } = &request.call else {
            panic!("interaction")
        };
        // Automatic mode can queue the outer request before subscription.
        // The test owner already answered that exact interaction.
        if Some(&interaction.request_id) == script_id.as_ref() {
            continue;
        }
        assert_eq!(interaction.request_id, pending.id);
        break request;
    };
    let mut expected = fleet.clone();
    if matches!(decision, Decision::RestartThenAllow) {
        command(
            &client,
            "stop",
            FleetAction::Stop {
                fleet_id: fleet.fleet_id.clone(),
                expected_revision: fleet.revision.clone(),
                interrupt: false,
            },
        )
        .await;
        command(
            &client,
            "restart",
            FleetAction::Start {
                fleet_id: fleet.fleet_id.clone(),
                expected_revision: team(&f).await.revision,
            },
        )
        .await;
        expected = team(&f).await;
        assert_ne!(expected.run_id, fleet.run_id);
    }
    if matches!(decision, Decision::Cancel) {
        let turn_id = pending.execution.attempt_id().unwrap().clone();
        assert!(
            matches!(call(&client, 73, Method::TurnCancel {target:target.clone(), turn_id:turn_id.clone()}).await,
            MethodResult::CancellationAccepted {attempt_id} if attempt_id == turn_id)
        );
    } else {
        let result = InteractionResponse::Approval {
            decision: match decision {
                Decision::Deny => ApprovalDecision::Deny {
                    reason: "Keep members separate".into(),
                },
                _ => ApprovalDecision::Allow,
            },
        };
        let response = json!({"jsonrpc":"2.0","id":request.id,"result":result});
        assert!(client.handle_json(&response.to_string()).await.is_none());
    }
    let settlement = runtime.attempt_settlement(0).await;
    assert_eq!(owner.pending_count(), 0);
    let current = team(&f).await;
    match decision {
        Decision::Cancel => {
            assert!(matches!(
                settlement.outcome,
                NativeAttemptOutcome::Cancelled
            ));
            assert_eq!(current, expected);
        }
        Decision::Deny | Decision::RestartThenAllow => {
            assert!(matches!(
                settlement.outcome,
                NativeAttemptOutcome::Completed
            ));
            assert_eq!(current, expected);
            let feedback = tool_result(&f, "fleet_manage-call");
            if matches!(decision, Decision::Deny) {
                assert!(feedback.contains("Keep members separate"), "{feedback}");
            } else {
                assert!(feedback.contains("Tool call failed"), "{feedback}");
            }
        }
        Decision::Allow => {
            assert!(matches!(
                settlement.outcome,
                NativeAttemptOutcome::Completed
            ));
            let outcome: FleetOutcome = serde_json::from_str(
                tool_result(&f, "fleet_manage-call")
                    .split_once("Output:")
                    .unwrap()
                    .1
                    .trim(),
            )
            .unwrap();
            assert_eq!(outcome.fleet_id, fleet.fleet_id);
            assert_ne!(current.revision, fleet.revision);
            if !matches!(action, Action::Stop) {
                assert_eq!(current.run_id, fleet.run_id);
            }
            match action {
                Action::Invite => {
                    assert_eq!(current.members.len(), 2);
                    assert!(
                        current
                            .members
                            .iter()
                            .any(|m| m.session_id == peer.session_id
                                && m.conversation_id == peer.conversation_id
                                && m.membership_id != peer.membership_id)
                    );
                }
                Action::Leave => assert_eq!(current.members.as_slice(), std::slice::from_ref(peer)),
                Action::Retire => {
                    assert_eq!(current.members.as_slice(), std::slice::from_ref(caller));
                }
                Action::Stop => assert_eq!(current.run_id, None),
                Action::SetEdge => {
                    assert_eq!(current.edges, [edge]);
                    args.as_object_mut().unwrap().remove("review");
                    turn(&client, &target, &format!("fleet_manage {args}")).await;
                    let _ = approve_script().await;
                    let retry = runtime.attempt_settlement(settlement.ordinal).await;
                    assert!(matches!(retry.outcome, NativeAttemptOutcome::Completed));
                    let replay: FleetOutcome = serde_json::from_str(
                        tool_result(&f, "fleet_manage-call")
                            .split_once("Output:")
                            .unwrap()
                            .1
                            .trim(),
                    )
                    .unwrap();
                    assert_eq!(replay, outcome);
                    assert_eq!(team(&f).await, current);
                }
                Action::SetLimit => assert_eq!(current.max_active_members, 3),
                Action::SetDuties => {
                    let MethodResult::FleetCard { result } = call(
                        &client,
                        74,
                        Method::FleetCard {
                            fleet_id: current.fleet_id,
                            request: fleet::FleetCardRequest::Describe {
                                membership_id: peer.membership_id.clone(),
                            },
                        },
                    )
                    .await
                    else {
                        panic!("peer card")
                    };
                    assert_eq!(result.peers[0].claims.duties.as_deref(), Some("Review"));
                }
            }
        }
    }
    drop(runtime);
    f.close().await;
}

const MODES: [ApprovalMode; 3] = [
    ApprovalMode::Plan,
    ApprovalMode::Automatic,
    ApprovalMode::FullAccess,
];

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn fleet_manage_reviews_each_action_before_commit_in_every_mode() {
    for mode in MODES {
        for action in [
            Action::Invite,
            Action::Leave,
            Action::Retire,
            Action::Stop,
            Action::SetEdge,
            Action::SetLimit,
            Action::SetDuties,
        ] {
            bounded(propose(mode, action, Decision::Allow)).await;
        }
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn fleet_manage_denial_preserves_the_fleet_in_every_mode() {
    for mode in MODES {
        bounded(propose(mode, Action::SetEdge, Decision::Deny)).await;
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn fleet_manage_cancellation_withdraws_approval_in_every_mode() {
    for mode in MODES {
        bounded(propose(mode, Action::SetEdge, Decision::Cancel)).await;
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn fleet_manage_approval_cannot_cross_a_restart() {
    for mode in MODES {
        bounded(propose(mode, Action::SetEdge, Decision::RestartThenAllow)).await;
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn fleet_spawn_reviews_elevation_and_extra_edges_before_rechecking_revision() {
    bounded(async {
        let f = Fixture::with_tool(Some("fleet")).await;
        let client = AppServerConnection::new(f.host.clone());
        initialize(&client).await;
        let fleet = running(&f, &client).await;
        let stop = CancellationToken::new();
        let _guard = stop.clone().drop_guard();
        let manager = f.manager.clone();
        let cancellation = stop.clone();
        let driver = tokio::spawn(async move { manager.run_fleet_driver(cancellation).await });
        while f.manager.fleet_delivery.driver.get().is_none() {
            tokio::task::yield_now().await;
        }
        let target = attach(&client, &f, 0).await;
        let runtime = f.manager.configuration_runtime(&target.session_id).unwrap();
        let owner = runtime.interaction_test_owner();
        let peer = fleet.members.iter().find(|m| m.session_id != target.session_id).unwrap();
        let args = json!({
            "operation_id":"recruit",
            "expected_revision":fleet.revision,
            "name":"Inspector",
            "brief":"Inspect the manifest",
            "approval_mode":"full_access",
            "outgoing":[peer.membership_id]
        });
        f.gates[0].release();
        turn(&client, &target, &format!("fleet_spawn {args}")).await;
        tokio::select! {
            () = owner.pending_published.notified() => {}
            settled = runtime.attempt_settlement(0) => panic!("missing spawn approval {settled:?}: {}",tool_result(&f,"fleet_spawn-call")),
        }
        let pending = owner.pending_snapshot().remove(0);
        let InteractionKind::Approval { invocation_id, tool_name, arguments, .. } = pending.kind else {panic!("expected approval")};
        assert_eq!(tool_name,"fleet_spawn");
        assert!(matches!(invocation_id, crate::tools::types::ToolInvocationId::Programmatic { .. }));
        assert_eq!(arguments["review"]["target_mode"],"full_access");
        assert_eq!(arguments["review"]["outgoing"],args["outgoing"]);
        assert_eq!(team(&f).await,fleet);
        command(&client,"change-limit",FleetAction::SetLimit {
            fleet_id:fleet.fleet_id.clone(),
            expected_revision:fleet.revision.clone(),
            max_active_members:5,
        }).await;
        let changed = team(&f).await;
        owner.respond_async(&pending.id, InteractionResponse::Approval { decision: ApprovalDecision::Allow }).await.unwrap();
        runtime.attempt_settlement(0).await;
        assert_eq!(team(&f).await,changed);
        let result = tool_result(&f,"fleet_spawn-call");
        assert!(result.contains("Fleet changed"), "{result}");
        stop.cancel();
        driver.await.unwrap();
        drop(runtime);
        f.close().await;
    }).await;
}
