use super::*;
use crate::runtime::conversation_runtime::NativeAttemptOutcome;
use serde_json::Value;

#[derive(Clone, Copy)]
enum Change {
    Join,
    Rejoin,
    Restart,
}

use super::collaboration::{offers, turn};

fn offers_fleet_namespace(body: &str) -> bool {
    let request: Value = serde_json::from_str(body).unwrap();
    for name in crate::tools::native::fleet::NAMES
        .into_iter()
        .chain(["fleet_create"])
    {
        assert!(!offers(&request, name));
    }
    body.contains("Collaborate with peers in this active Run")
}

async fn frozen_retry(change: Change) {
    let f = Fixture::with_tool(Some("fleet")).await;
    let client = AppServerConnection::new(f.host.clone());
    initialize(&client).await;
    if !matches!(change, Change::Join) {
        running(&f, &client).await;
    }
    let target = attach(&client, &f, 0).await;
    let runtime = f.manager.configuration_runtime(&target.session_id).unwrap();
    turn(&client, &target, "Retry the frozen post").await;
    f.gates[0].wait_entered().await;
    let original = f.provider.request_bodies().remove(0);
    assert_eq!(
        offers_fleet_namespace(&original),
        !matches!(change, Change::Join)
    );

    match change {
        Change::Join => {
            running(&f, &client).await;
        }
        Change::Rejoin => {
            let fleet = team(&f).await;
            let member = &fleet.members[0];
            command(
                &client,
                "remove",
                FleetAction::Remove {
                    fleet_id: fleet.fleet_id.clone(),
                    expected_revision: fleet.revision,
                    membership_id: member.membership_id.clone(),
                },
            )
            .await;
            let joined = command(
                &client,
                "rejoin",
                FleetAction::Join {
                    fleet_id: fleet.fleet_id,
                    session_id: target.session_id.clone(),
                    conversation_id: target.conversation_id.clone(),
                },
            )
            .await;
            assert_ne!(joined.membership_id.unwrap(), member.membership_id);
        }
        Change::Restart => {
            let fleet = team(&f).await;
            command(
                &client,
                "stop",
                FleetAction::Stop {
                    fleet_id: fleet.fleet_id.clone(),
                    expected_revision: fleet.revision,
                    interrupt: false,
                },
            )
            .await;
            command(
                &client,
                "restart",
                FleetAction::Start {
                    fleet_id: fleet.fleet_id,
                    expected_revision: team(&f).await.revision,
                },
            )
            .await;
            assert_ne!(team(&f).await.run_id, fleet.run_id);
        }
    }
    let current = team(&f).await;
    f.gates[0].release();
    let first = runtime.attempt_settlement(0).await;
    assert!(matches!(first.outcome, NativeAttemptOutcome::Completed));
    let requests = f.provider.request_bodies();
    assert_eq!(requests[1], original);
    let followup: Value = serde_json::from_str(&requests[2]).unwrap();
    assert!(
        followup["messages"]
            .as_array()
            .unwrap()
            .iter()
            .any(|message| {
                message["role"] == "tool" && message["tool_call_id"] == "frozen-call"
            })
    );
    assert_eq!(history(&client, &current).await, []);

    turn(&client, &target, "Delegate the review").await;
    let next = runtime.attempt_settlement(first.ordinal).await;
    assert_ne!(next.attempt_id, first.attempt_id);
    assert!(matches!(next.outcome, NativeAttemptOutcome::Completed));
    assert!(offers_fleet_namespace(
        &f.provider.request_bodies()[requests.len()]
    ));
    let posts = history(&client, &current).await;
    assert_eq!(posts.len(), 1);
    let sender = current
        .members
        .iter()
        .find(|member| member.session_id == target.session_id)
        .unwrap();
    assert_eq!(posts[0].sender.id(), sender.membership_id);
    assert_eq!(posts[0].run_id, current.run_id.unwrap());
    assert_eq!(posts[0].body, "Review the manifest");
    f.close().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn frozen_retry_before_join_cannot_gain_membership() {
    bounded(frozen_retry(Change::Join)).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn frozen_retry_after_remove_and_rejoin_cannot_use_new_membership() {
    bounded(frozen_retry(Change::Rejoin)).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn frozen_retry_after_stop_and_restart_cannot_use_new_run() {
    bounded(frozen_retry(Change::Restart)).await;
}
