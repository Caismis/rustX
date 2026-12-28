use super::*;
use crate::runtime::ApprovalMode;
use crate::runtime::conversation_runtime::NativeAttemptOutcome;
use crate::runtime::interaction::{ApprovalDecision, InteractionResponse};
use serde_json::{Value, json};
use std::sync::Arc;

pub(super) async fn turn(client: &AppServerConnection, target: &AttachmentTarget, text: &str) {
    call(
        client,
        70,
        Method::TurnStart {
            input_id: uuid::Uuid::new_v4().to_string(),
            target: target.clone(),
            content: wire_text(text),
        },
    )
    .await;
}

pub(super) fn offers(request: &Value, name: &str) -> bool {
    request["tools"]
        .as_array()
        .unwrap()
        .iter()
        .any(|tool| tool["function"]["name"] == name)
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn fleet_tools_follow_root_routes_and_never_enter_child_catalogs() {
    use crate::runtime::conversation_runtime::ConversationRole;
    use crate::tools::native::{fleet::NAMES, session};
    bounded(async {
        let f = Fixture::new().await;
        let client = AppServerConnection::new(f.host.clone());
        initialize(&client).await;
        let runtime = f.load(0).await.unwrap().unwrap().inspect_runtime().unwrap();
        let base = runtime.capability().current_snapshot();
        let attempt = crate::runtime::identity::AttemptId::new("test-attempt");
        let capture = |role| {
            base.with_collaboration(&role, runtime.tool_runtime(), &attempt)
                .unwrap()
        };
        let check_routes = |independent: bool| {
            for role in [
                ConversationRole::SubagentChild,
                ConversationRole::WorkflowAgentRun { output: None },
            ] {
                assert!(capture(role).is_none());
            }
            let snapshot = capture(ConversationRole::Root).unwrap();
            let directory = crate::tools::code_mode::Directory::from_snapshot(
                &snapshot,
                Arc::new(tokio::sync::Semaphore::new(1)),
            );
            let visible = directory.review_capabilities();
            for name in NAMES
                .into_iter()
                .chain(session::NAMES)
                .chain(["fleet_create"])
            {
                let eligible = if independent {
                    session::NAMES.contains(&name)
                } else {
                    NAMES.contains(&name)
                };
                assert_eq!(
                    visible["tools"].as_array().unwrap().contains(&json!(name)),
                    eligible
                );
                assert_eq!(directory.correction(name).is_some(), eligible);
                let has = |registry: &crate::tools::executor::ToolRegistry| {
                    registry.definition_refs().any(|tool| tool.name == name)
                };
                assert!(!has(base.tool_registry()) && !has(base.script_registry()));
                assert!(!has(snapshot.tool_registry()));
                assert_eq!(has(snapshot.script_registry()), eligible);
            }
            directory
        };
        let ordinary = check_routes(true);
        let fleet = running(&f, &client).await;
        for name in session::NAMES {
            assert!(ordinary.correction(name).is_none());
            assert!(ordinary.resolve_plan(&[name.into()]).unwrap().is_none());
        }
        let pinned = check_routes(false);
        command(
            &client,
            "stop",
            FleetAction::Stop {
                fleet_id: fleet.fleet_id,
                expected_revision: fleet.revision,
                interrupt: false,
            },
        )
        .await;
        assert!(capture(ConversationRole::Root).is_none());
        for name in NAMES {
            assert!(pinned.correction(name).is_none());
            assert!(pinned.resolve_plan(&[name.into()]).unwrap().is_none());
        }
        assert!(!pinned.review_capabilities().to_string().contains("fleet_"));
        drop(runtime);
        f.close().await;
    })
    .await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn fleet_blocked_user_lane_does_not_stall_member_fifo_to_the_same_recipient() {
    for first_user in 0..3 {
        for second_user in first_user + 1..4 {
            assert_lane_delivery([first_user, second_user]).await;
        }
    }
}

async fn assert_lane_delivery(user_positions: [usize; 2]) {
    bounded(async {
        let f = Fixture::new().await;
        let client = AppServerConnection::new(f.host.clone());
        initialize(&client).await;
        let team = running(&f, &client).await;
        let [a, b] = team.members.as_slice() else {
            panic!("expected two members")
        };
        command(
            &client,
            "ab",
            FleetAction::SetEdge {
                fleet_id: team.fleet_id.clone(),
                expected_revision: team.revision.clone(),
                source: a.membership_id.clone(),
                target: b.membership_id.clone(),
                enabled: true,
            },
        )
        .await;
        let root = ProductRoot::existing(&f.archive_root).unwrap();
        let grant = fleet::authority(&root, &a.session_id, &a.conversation_id)
            .unwrap()
            .unwrap();
        let mut members = Vec::new();
        for (position, id) in ["first", "second", "third", "fourth"]
            .into_iter()
            .enumerate()
        {
            if user_positions.contains(&position) {
                command(&client, id, post(&team, id)).await;
                continue;
            }
            members.push(position);
            fleet::collaborate(
                fleet::FleetContext::without_catalog(&root),
                root.root(),
                &f.manager.fleet_observer(),
                &grant,
                id,
                "fleet_post",
                json!({"body":id,"target":BoardTarget::All}),
            )
            .unwrap();
        }
        let mut posts = history(&client, &team).await;
        posts.reverse();
        let runtime = f.load(1).await.unwrap().unwrap().inspect_runtime().unwrap();
        runtime
            .accept_fleet(&posts[user_positions[0]].key(b), "conflicting payload")
            .unwrap();
        let stop = CancellationToken::new();
        let guard = stop.clone().drop_guard();
        let manager = f.manager.clone();
        let driver = tokio::spawn(async move { manager.run_fleet_driver(stop).await });
        let last = loop {
            if let Some(accepted) = receipt(&f, &posts[members[1]], 0).await {
                break accepted;
            }
            tokio::time::sleep(std::time::Duration::from_millis(20)).await;
        };
        let first = receipt(&f, &posts[members[0]], 0).await.unwrap();
        assert!(
            first.inbound_sequence < last.inbound_sequence,
            "{user_positions:?}"
        );
        drop(guard);
        driver.await.unwrap();
        assert!(
            receipt(&f, &posts[user_positions[1]], 1).await.is_none(),
            "{user_positions:?}"
        );
        drop(runtime);
        f.gates[0].release();
        f.close().await;
    })
    .await;
}

async fn collaborate(deny_reply: bool) {
    let f = Fixture::with_tool(Some("fleet")).await;
    let client = AppServerConnection::new(f.host.clone());
    initialize(&client).await;
    let mut fleet = running(&f, &client).await;
    for (id, source, target) in [("delegate", 0, 1), ("reply", 1, 0)] {
        command(
            &client,
            id,
            FleetAction::SetEdge {
                fleet_id: fleet.fleet_id.clone(),
                expected_revision: fleet.revision.clone(),
                source: fleet.members[source].membership_id.clone(),
                target: fleet.members[target].membership_id.clone(),
                enabled: true,
            },
        )
        .await;
        fleet = team(&f).await;
    }
    let a = attach(&client, &f, 0).await;
    let b = attach(&client, &f, 1).await;
    let sender = f.manager.configuration_runtime(&a.session_id).unwrap();
    let receiver = f.manager.configuration_runtime(&b.session_id).unwrap();
    assert_eq!(sender.approval_mode(), ApprovalMode::Plan);
    assert_eq!(receiver.approval_mode(), ApprovalMode::FullAccess);
    if deny_reply {
        receiver.install_test_pre_tool_policy(Arc::new(AskPolicy));
    }
    f.gates[0].release();
    turn(&client, &a, "Delegate the review").await;
    let first = sender.attempt_settlement(0).await;
    assert!(matches!(first.outcome, NativeAttemptOutcome::Completed));
    let posts = history(&client, &fleet).await;
    assert_eq!(posts.len(), 1);
    assert_eq!(posts[0].sender.id(), fleet.members[0].membership_id);
    assert_eq!(posts[0].recipients, fleet.members[1..]);
    assert_eq!(posts[0].body, "Review the manifest");
    let tools = [
        "fleet_info",
        "fleet_peers",
        "fleet_post",
        "fleet_board_read",
        "fleet_task",
    ];
    let initial: Value = serde_json::from_str(&f.provider.request_bodies()[0]).unwrap();
    for tool in tools {
        assert!(!offers(&initial, tool), "direct {tool}");
    }

    let cancel = CancellationToken::new();
    let _guard = cancel.clone().drop_guard();
    let manager = f.manager.clone();
    let stop = cancel.clone();
    let driver = tokio::spawn(async move { manager.run_fleet_driver(stop).await });
    if deny_reply {
        let owner = receiver.interaction_test_owner();
        while owner.pending_count() == 0 {
            owner.pending_published.notified().await;
        }
        let MethodResult::Checkpoint { checkpoint } = call(
            &client,
            71,
            Method::SessionCheckpoint {
                target: b.clone(),
                trace_records: vec![],
            },
        )
        .await
        else {
            panic!("receiver checkpoint")
        };
        call(
            &client,
            72,
            Method::SessionSubscribe {
                target: b.clone(),
                after_cursor: checkpoint.cursor,
            },
        )
        .await;
        let ServerMessage::Request(request) = client.next_server_message().await.unwrap() else {
            panic!("receiver approval")
        };
        let result = InteractionResponse::Approval {
            decision: ApprovalDecision::Deny {
                reason: "Withhold the review".into(),
            },
        };
        let response = json!({"jsonrpc":"2.0", "id":request.id, "result":result});
        assert!(client.handle_json(&response.to_string()).await.is_none());
    }
    let settlement = receiver.attempt_settlement(0).await;
    assert!(matches!(
        settlement.outcome,
        NativeAttemptOutcome::Completed
    ));
    let board = history(&client, &fleet).await;
    if deny_reply {
        assert_eq!(board, posts);
    } else {
        assert_eq!(board.len(), 2);
        assert_eq!(board[0].sender.id(), fleet.members[1].membership_id);
        assert_eq!(board[0].recipients, fleet.members[..1]);
        assert_eq!(board[0].body, "Manifest approved");
        let reply = sender.attempt_settlement(first.ordinal).await;
        assert_ne!(reply.attempt_id, first.attempt_id);
        assert!(matches!(reply.outcome, NativeAttemptOutcome::Completed));
        assert!(f.provider.request_bodies().iter().any(|body| {
            let request: Value = serde_json::from_str(body).unwrap();
            request["messages"]
                .as_array()
                .unwrap()
                .iter()
                .any(|message| {
                    let content = message["content"].to_string();
                    message["role"] == "tool"
                        && content.contains("Review the manifest")
                        && content.contains("Manifest approved")
                })
        }));
    }
    cancel.cancel();
    driver.await.unwrap();
    command(
        &client,
        "disband",
        FleetAction::Disband {
            fleet_id: fleet.fleet_id,
            expected_revision: team(&f).await.revision,
        },
    )
    .await;
    for (target, runtime, text, other) in [
        (
            &a,
            &sender,
            "Continue independently A",
            "Continue independently B",
        ),
        (
            &b,
            &receiver,
            "Continue independently B",
            "Continue independently A",
        ),
    ] {
        let after = runtime.settlement_ordinal_for_test();
        turn(&client, target, text).await;
        let continued = runtime.attempt_settlement(after).await;
        assert!(matches!(continued.outcome, NativeAttemptOutcome::Completed));
        let requests = f.provider.request_bodies();
        let body = requests.last().unwrap();
        assert!(body.contains(text) && !body.contains(other));
        let request: Value = serde_json::from_str(body).unwrap();
        assert!(!offers(&request, "fleet_create"));
        assert!(!offers(&request, "fleet_manage"));
        for tool in tools {
            assert!(!offers(&request, tool), "still offering {tool}");
        }
    }
    drop((sender, receiver));
    f.close().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn fleet_roots_delegate_reply_then_continue_independently_after_disband() {
    bounded(collaborate(false)).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn fleet_delegation_respects_receiver_approval_denial() {
    bounded(collaborate(true)).await;
}
