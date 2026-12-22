mod collaboration;
mod frozen;
mod management;
mod workspace;
use super::*;
use crate::local_runtime::fleet::{self, BoardPost, BoardTarget, Fleet, InterruptStatus};
use crate::runtime::local_storage::ProductRoot;
use tokio_util::sync::CancellationToken;

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn fleet_closure_drains_the_authorized_writer_after_caller_cancellation() {
    for operation in ["stop", "stop_all", "remove", "disband"] {
        bounded(async {
            let f = Fixture::new().await;
            let a = AppServerConnection::new(f.host.clone());
            initialize(&a).await;
            let fleet = running(&f, &a).await;
            let blocked = &fleet.members[0];
            let gate = f
                .manager
                .probe(&blocked.conversation_id)
                .fleet_writer
                .clone();
            let release = gate.arm_scoped();
            command(&a, "broadcast", post(&fleet, "first")).await;
            let first = history(&a, &fleet).await.remove(0);
            let cancel = CancellationToken::new();
            let manager = f.manager.clone();
            let stop = cancel.clone();
            let driver = tokio::spawn(async move { manager.run_fleet_driver(stop).await });
            gate.wait_entered_async().await;
            for i in 0..33 {
                command(
                    &a,
                    &format!("blocked-{i}"),
                    FleetAction::Post {
                        fleet_id: fleet.fleet_id.clone(),
                        run_id: fleet.run_id.clone().unwrap(),
                        target: BoardTarget::Members {
                            membership_ids: vec![blocked.membership_id.clone()],
                        },
                        files: vec![],
                        body: format!("later {i}"),
                    },
                )
                .await;
            }
            command(&a, "overlap", post(&fleet, "independent")).await;
            let later = history(&a, &fleet).await.remove(0);
            while receipt(&f, &later, 1).await.is_none() {
                tokio::time::sleep(std::time::Duration::from_millis(15)).await;
            }
            assert!(receipt(&f, &first, 0).await.is_none());
            assert!(receipt(&f, &later, 0).await.is_none());
            let fleet_id = fleet.fleet_id.clone();
            let expected_revision = fleet.revision.clone();
            let action = match operation {
                "stop" | "stop_all" => FleetAction::Stop {
                    fleet_id,
                    expected_revision,
                    interrupt: operation == "stop_all",
                },
                "remove" => FleetAction::Remove {
                    fleet_id,
                    expected_revision,
                    membership_id: blocked.membership_id.clone(),
                },
                _ => FleetAction::Disband {
                    fleet_id,
                    expected_revision,
                },
            };
            let manager = f.manager.clone();
            let close = FleetCommand {
                command_id: "close".into(),
                action,
            };
            let retry = close.clone();
            let caller = tokio::spawn(async move { manager.fleet_command(close).await });
            while !team(&f).await.closing {
                tokio::task::yield_now().await;
            }
            assert!(!caller.is_finished());
            caller.abort();
            let _ = caller.await;
            drop(release);
            let result = f.manager.fleet_command(retry).await.unwrap();
            if operation == "stop_all" {
                assert!(result.interruptions[0].attempt_id.is_some());
            }
            assert!(receipt(&f, &first, 0).await.is_some());
            assert!(receipt(&f, &later, 0).await.is_none());
            if operation == "remove" {
                let rejoined = command(
                    &a,
                    "rejoin",
                    FleetAction::Join {
                        fleet_id: fleet.fleet_id.clone(),
                        session_id: blocked.session_id.clone(),
                        conversation_id: blocked.conversation_id.clone(),
                    },
                )
                .await;
                assert_ne!(
                    rejoined.membership_id.as_ref(),
                    Some(&blocked.membership_id)
                );
                let root = ProductRoot::existing(&f.archive_root).unwrap();
                assert!(!fleet::eligible(&root, &later, blocked).unwrap());
            }
            cancel.cancel();
            driver.await.unwrap();
            f.gates[0].release();
            f.close().await;
        })
        .await;
    }
}

async fn team(f: &Fixture) -> Fleet {
    f.manager.fleet_list().await.unwrap().remove(0)
}

async fn running(f: &Fixture, a: &AppServerConnection) -> Fleet {
    let fleet_id = command(
        a,
        "create",
        FleetAction::Create {
            name: "Flight".into(),
            max_active_members: 4,
        },
    )
    .await
    .fleet_id;
    for session in &f.sessions {
        command(
            a,
            session.id.as_str(),
            FleetAction::Join {
                fleet_id: fleet_id.clone(),
                session_id: session.id.clone(),
                conversation_id: session.active_conversation_id.clone(),
            },
        )
        .await;
    }
    command(
        a,
        "start",
        FleetAction::Start {
            fleet_id,
            expected_revision: team(f).await.revision,
        },
    )
    .await;
    team(f).await
}

fn post(fleet: &Fleet, body: &str) -> FleetAction {
    FleetAction::Post {
        fleet_id: fleet.fleet_id.clone(),
        run_id: fleet.run_id.clone().unwrap(),
        target: BoardTarget::All,
        files: vec![],
        body: body.into(),
    }
}

async fn history(a: &AppServerConnection, fleet: &Fleet) -> Vec<BoardPost> {
    let MethodResult::FleetBoard { page } = call(
        a,
        21,
        Method::FleetBoard {
            fleet_id: fleet.fleet_id.clone(),
            before: None,
        },
    )
    .await
    else {
        panic!("Board history")
    };
    page.posts
}

async fn receipt(
    f: &Fixture,
    p: &BoardPost,
    index: usize,
) -> Option<crate::durable::inbox::InboundAcceptance> {
    use crate::durable::{InboxStore, SqliteConversationStore};
    let m = &p.recipients[index];
    let access = f
        .manager
        .session_controller()
        .acquire_read(&m.session_id, None)
        .await
        .unwrap();
    let store =
        SqliteConversationStore::open_existing(access.conversation_id, &access.database_path)
            .unwrap()
            .with_lifecycle(access.allocation);
    store.lookup_fleet(&p.key(m), &p.text(m)).unwrap()
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn fleet_receipt_conflict_keeps_closure_pending_and_preserves_the_binding() {
    bounded(async {
        let f = Fixture::new().await;
        let a = AppServerConnection::new(f.host.clone());
        initialize(&a).await;
        let fleet = running(&f, &a).await;
        command(&a, "broadcast", post(&fleet, "expected")).await;
        let publication = history(&a, &fleet).await.remove(0);
        let member = &publication.recipients[0];
        let runtime = f.load(0).await.unwrap().unwrap().inspect_runtime().unwrap();
        runtime
            .accept_fleet(&publication.key(member), "conflicting payload")
            .unwrap();
        let close = FleetCommand {
            command_id: "remove".into(),
            action: FleetAction::Remove {
                fleet_id: fleet.fleet_id.clone(),
                expected_revision: fleet.revision,
                membership_id: member.membership_id.clone(),
            },
        };
        for _ in 0..2 {
            assert!(f.manager.fleet_command(close.clone()).await.is_err());
            let pending = team(&f).await;
            assert!(pending.closing);
            assert!(pending.members.contains(member));
        }
        drop(runtime);
        f.gates[0].release();
        f.close().await;
    })
    .await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn fleet_board_recovers_idle_cold_and_busy_targets_without_replay() {
    bounded(async {
        let f = Fixture::new().await;
        let a = AppServerConnection::new(f.host.clone());
        initialize(&a).await;
        let fleet = running(&f, &a).await;
        f.load(0).await.unwrap().unwrap();
        let file = f.archive_root.join("review.json");
        std::fs::write(&file, "private payload").unwrap();
        let mut first = post(&fleet, "first");
        let FleetAction::Post { files, .. } = &mut first else {
            unreachable!()
        };
        files.push(fleet::BoardFile {
            path: file.to_str().unwrap().into(),
            description: Some("Review input".into()),
        });
        let published = command(&a, "p1", first.clone()).await;
        std::fs::write(&file, "updated payload").unwrap();
        assert_eq!(command(&a, "p1", first.clone()).await, published);
        std::fs::remove_file(&file).unwrap();
        assert_eq!(command(&a, "p1", first).await, published);
        let cancel = CancellationToken::new();
        let manager = f.manager.clone();
        let stop = cancel.clone();
        let driver = tokio::spawn(async move { manager.run_fleet_driver(stop).await });
        f.gates[0].wait_entered().await;
        command(&a, "p2", post(&fleet, "second")).await;
        let posts = history(&a, &fleet).await;
        assert_eq!(posts.len(), 2);
        let message = posts[1].text(&posts[1].recipients[0]);
        assert!(message.contains("review.json") && message.contains("Review input"));
        assert!(!message.contains("payload"));
        let root = ProductRoot::existing(&f.archive_root).unwrap();
        while !fleet::pending(&root, 0, i64::MAX).unwrap().is_empty() {
            tokio::time::sleep(std::time::Duration::from_millis(10)).await;
        }
        for index in 0..2 {
            let first = receipt(&f, &posts[1], index).await.unwrap();
            let second = receipt(&f, &posts[0], index).await.unwrap();
            assert!(first.inbound_sequence < second.inbound_sequence);
        }
        let stop = FleetAction::Stop {
            fleet_id: fleet.fleet_id.clone(),
            expected_revision: fleet.revision.clone(),
            interrupt: true,
        };
        let outcome = command(&a, "stop", stop.clone()).await;
        assert_eq!(outcome.interruptions.len(), 2);
        assert!(
            outcome
                .interruptions
                .iter()
                .all(|i| i.attempt_id.is_some() && i.status == InterruptStatus::Pending)
        );
        assert_eq!(history(&a, &fleet).await, posts);
        assert!(
            f.manager
                .fleet_command(FleetCommand {
                    command_id: "stale".into(),
                    action: post(&fleet, "late")
                })
                .await
                .is_err()
        );
        let restart = command(
            &a,
            "restart",
            FleetAction::Start {
                fleet_id: fleet.fleet_id.clone(),
                expected_revision: team(&f).await.revision,
            },
        )
        .await;
        assert_ne!(restart.run_id, fleet.run_id);
        assert_eq!(command(&a, "stop", stop).await, outcome);
        assert_eq!(team(&f).await.run_id, restart.run_id);
        command(
            &a,
            "delete",
            FleetAction::Disband {
                fleet_id: fleet.fleet_id,
                expected_revision: team(&f).await.revision,
            },
        )
        .await;
        assert_eq!(f.manager.fleet_list().await.unwrap(), []);
        for p in &posts {
            for index in 0..2 {
                assert!(receipt(&f, p, index).await.is_some());
            }
        }
        cancel.cancel();
        driver.await.unwrap();
        f.gates[0].release();
        f.close().await;
    })
    .await;
}
