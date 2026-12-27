use super::*;
use fleet::{FleetCardRequest, FleetTaskRequest, FleetTaskResult};

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn fleet_history_pages_fit_the_wire_with_escaped_paths_and_bodies() {
    bounded(async {
        let f = Fixture::new().await;
        let client = AppServerConnection::new(f.host.clone());
        initialize(&client).await;
        let team = running(&f, &client).await;
        let mut expected = Vec::new();
        for index in 0..8 {
            let action = FleetAction::Post {
                fleet_id: team.fleet_id.clone(),
                run_id: team.run_id.clone().unwrap(),
                target: BoardTarget::Members {
                    membership_ids: vec![],
                },
                body: format!("{index}{}", "\u{0001}".repeat(65535)),
                files: vec![fleet::BoardFile {
                    path: f.archive_root.join("a\"b").to_str().unwrap().into(),
                    description: Some("\n".repeat(1024)),
                }],
            };
            expected.push(
                command(&client, &format!("post-{index}"), action)
                    .await
                    .message_id
                    .unwrap(),
            );
        }
        let mut before = None;
        loop {
            let MethodResult::FleetBoard { page } = call(
                &client,
                25,
                Method::FleetBoard {
                    fleet_id: team.fleet_id.clone(),
                    before,
                },
            )
            .await
            else {
                panic!("Board page")
            };
            assert_ne!(page.posts, [] as [BoardPost; 0]);
            for published in page.posts {
                assert_eq!(Some(published.message_id), expected.pop());
            }
            before = page.before;
            if before.is_none() {
                break;
            }
        }
        assert_eq!(expected, Vec::<String>::new());
        f.close().await;
    })
    .await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn fleet_workspace_reads_resident_facts_and_shares_the_task_revision_with_tools() {
    bounded(async {
        let f = Fixture::new().await;
        let client = AppServerConnection::new(f.host.clone());
        initialize(&client).await;
        let team = running(&f, &client).await;
        let member = &team.members[0];
        let describe = || Method::FleetCard {
            fleet_id: team.fleet_id.clone(),
            request: FleetCardRequest::Describe { membership_id: member.membership_id.clone() },
        };
        let MethodResult::FleetCard { result } = call(&client, 30, describe()).await else { panic!() };
        assert!(result.peers[0].effective.is_none());
        let index = f.sessions.iter().position(|session| session.id == member.session_id).unwrap();
        let target = attach(&client, &f, index).await;
        assert_eq!(target.conversation_id, member.conversation_id);
        // The card's nonblocking status probe may coincide with startup.
        loop {
            let MethodResult::FleetCard { result } = call(&client, 31, describe()).await else { panic!() };
            if result.peers[0].effective.is_some() {
                break;
            }
            tokio::task::yield_now().await;
        }
        let task = |request| Method::FleetTask { fleet_id: team.fleet_id.clone(), request };
        let create = FleetTaskRequest::Create {
            operation_id: "create".into(), title: "Review".into(), description: String::new(),
        };
        let MethodResult::FleetTask { result: FleetTaskResult::Task { task: created } } = call(&client, 32, task(create)).await else { panic!() };
        let root = ProductRoot::existing(&f.archive_root).unwrap();
        let grant = fleet::authority(&root, &member.session_id, &member.conversation_id).unwrap().unwrap();
        let claimed = fleet::collaborate(fleet::FleetContext::without_catalog(&root), root.root(), &f.manager.fleet_observer(), &grant, "call", "fleet_task", serde_json::json!({
            "kind":"claim", "operation_id":"claim", "task_id":created.task_id, "expected_revision":created.revision,
        })).unwrap();
        assert_eq!(claimed["task"]["assignee"], member.membership_id);
        let stale = FleetTaskRequest::Cancel {
            operation_id: "cancel".into(), task_id: created.task_id, expected_revision: created.revision,
        };
        let MethodResult::FleetTask { result: FleetTaskResult::Conflict { task: current } } = call(&client, 33, task(stale)).await else { panic!() };
        assert_eq!(current.assignee.as_ref(), Some(&member.membership_id));
        assert_eq!(history(&client, &team).await, Vec::<BoardPost>::new());
        f.close().await;
    }).await;
}
