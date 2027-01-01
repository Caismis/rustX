use super::*;
use crate::runtime::driver::NativeAttemptOutcome;
use rustx_declarations::runtime::permission::mode::ExecutionPermissionMode as ApprovalMode;
use serde_json::Value;
use tokio_util::sync::CancellationToken;

async fn start_driver(fixture: &Fixture) -> (CancellationToken, impl Future<Output = ()>) {
    let stop = CancellationToken::new();
    let mut driver = Box::pin(fixture.manager.run_fleet_driver(stop.clone()));
    tokio::select! {
        biased;
        () = &mut driver => panic!("driver stopped"),
        () = tokio::task::yield_now() => {}
    }
    (stop, driver)
}

async fn turn(client: &AppServerConnection, target: &AttachmentTarget, text: &str) {
    call(
        client,
        70,
        Method::TurnStart {
            input_id: uuid::Uuid::new_v4().to_string(),
            target: target.input_target(),
            content: wire_text(text),
        },
    )
    .await;
}

fn tool_results(request: &str) -> String {
    let request: Value = serde_json::from_str(request).unwrap();
    request["messages"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|message| message["role"] == "tool")
        .map(|message| message["content"].to_string())
        .collect::<Vec<_>>()
        .join("\n")
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn session_methods_are_script_only_and_keep_the_receipt_after_a_throw() {
    bounded(async {
        let f = Fixture::with_tool(Some("session")).await;
        let (stop, driver) = start_driver(&f).await;
        let client = AppServerConnection::new(f.host.clone());
        initialize(&client).await;
        let a = attach(&client, &f, 0).await;
        let sender = f.manager.configuration_runtime(&a.session_id).unwrap();
        assert_eq!(sender.approval_mode(), ApprovalMode::Plan);
        f.gates[0].release();
        f.gates[1].release();
        turn(&client, &a, "Consult the other conversation").await;
        let first = sender.attempt_settlement(0).await;
        assert!(matches!(first.outcome, NativeAttemptOutcome::Completed));
        let receiver = f.manager.configuration_runtime(&f.sessions[1].id).unwrap();
        let delivery = receiver.attempt_settlement(0).await;
        assert!(matches!(delivery.outcome, NativeAttemptOutcome::Completed));
        let requests = f.provider.request_bodies();
        assert_eq!(requests.len(), 4, "{requests:?}");
        let initial: Value = serde_json::from_str(&requests[0]).unwrap();
        assert_eq!(initial["tools"].as_array().unwrap().len(), 8);
        for tool in [
            "ask_user_question",
            "bash",
            "codemode",
            "edit",
            "present",
            "read",
            "tool_search",
            "write",
        ] {
            assert!(
                initial["tools"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .any(|entry| entry["function"]["name"] == tool)
            );
        }
        assert!(requests[0].contains("Find local sessions"));
        assert!(!requests[0].contains("fleet_"));
        assert!(!requests[0].contains("session__"));
        let discovery = &requests[1];
        for method in crate::tools::native::session::NAMES {
            assert!(
                discovery.contains(&format!("tools.{method}(args:")),
                "{discovery}"
            );
        }
        assert!(!discovery.contains("Promise<unknown>"));
        let sender_final = requests
            .iter()
            .map(|r| tool_results(r))
            .find(|r| r.contains("native_receipts"))
            .unwrap();
        for token in [
            "native.session__send",
            "message_id",
            "delivery",
            "after durable acceptance",
        ] {
            assert!(sender_final.contains(token), "{sender_final}");
        }
        let receiver_request = requests
            .iter()
            .find(|r| !r.contains("Consult the other conversation"))
            .unwrap();
        assert!(receiver_request.contains("request-B"));
        assert!(receiver_request.contains("session__send"));
        stop.cancel();
        driver.await;
        f.close().await;
    })
    .await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn session_methods_allow_one_explicit_return_without_read_or_steering() {
    bounded(async {
        let f = Fixture::with_tool(Some("session")).await;
        let (stop, driver) = start_driver(&f).await;
        let client = AppServerConnection::new(f.host.clone());
        initialize(&client).await;
        let a = attach(&client, &f, 0).await;
        let b = attach(&client, &f, 1).await;
        let sender = f.manager.configuration_runtime(&a.session_id).unwrap();
        let receiver = f.manager.configuration_runtime(&b.session_id).unwrap();
        let MethodResult::PeerStatus {
            status: Some(status),
        } = call(
            &client,
            71,
            Method::PeerStatus {
                session_id: a.session_id.clone(),
                addresses: vec![],
            },
        )
        .await
        else {
            panic!("ordinary sender")
        };
        assert!(!status.replies_only);
        let MethodResult::PeerInbox { status } = call(
            &client,
            72,
            Method::PeerSetInbox {
                session_id: a.session_id.clone(),
                address: status.address,
                replies_only: true,
            },
        )
        .await
        else {
            panic!("inbox update")
        };
        assert!(status.replies_only);
        f.gates[0].release();
        f.gates[1].release();
        turn(&client, &a, "Ask for an explicit reply").await;
        let reply = receiver.attempt_settlement(0).await;
        assert!(matches!(reply.outcome, NativeAttemptOutcome::Completed));
        let observed = f.provider.request_bodies();
        assert!(
            observed
                .iter()
                .any(|r| tool_results(r).contains("one permitted reply")),
            "reverse script did not complete: {:?}",
            observed.iter().map(|r| tool_results(r)).collect::<Vec<_>>()
        );
        let response = sender.attempt_settlement(1).await;
        assert!(matches!(response.outcome, NativeAttemptOutcome::Completed));
        let requests = f.provider.request_bodies();
        assert_eq!(requests.len(), 5, "{requests:?}");
        assert!(requests.iter().any(
            |r| r.contains("Ask for an explicit reply") && r.contains("Verified the manifest")
        ));
        stop.cancel();
        driver.await;
        f.close().await;
    })
    .await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn peer_answer_withholds_observation_after_transient_revocation() {
    bounded(async {
        let f = Fixture::with_tool(Some("session")).await;
        let (stop, driver) = start_driver(&f).await;
        let agent = f.manager.fleet_manager();
        let owner = &f.sessions[0];
        let other = &f.sessions[1];
        let Some(crate::local_runtime::peer::Grant::Session(caller)) = agent
            .collaboration_grant(&owner.id, &owner.active_conversation_id)
            .unwrap()
        else {
            panic!("expected session grant")
        };
        let address = agent
            .peer_status(&other.id, vec![])
            .await
            .unwrap()
            .unwrap()
            .address;
        let probe = f.manager.probe(&other.active_conversation_id);
        probe.peer_answer_ready.arm();
        let read = agent.peer_answer(&caller, address.clone(), 1);
        let change = async {
            probe.peer_answer_ready.entered().await;
            for only in [true, false] {
                agent.set_inbox(&other.id, &address, only).await.unwrap();
            }
            probe.peer_answer_ready.release();
        };
        let (result, ()) = tokio::join!(read, change);
        assert!(result.is_err());
        assert_eq!(
            agent.peer_answer(&caller, address, 1).await.unwrap(),
            serde_json::json!({"state":"idle","answers":[]})
        );
        assert_eq!(f.provider.request_bodies(), Vec::<String>::new());
        stop.cancel();
        driver.await;
        f.close().await;
    })
    .await;
}
