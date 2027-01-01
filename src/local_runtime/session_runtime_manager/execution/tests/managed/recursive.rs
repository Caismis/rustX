use super::*;
use crate::local_runtime::{
    fleet::{
        self, FleetAction, FleetCommand, FleetEdge, FleetManagement, FleetTaskRequest as Task,
        FleetTaskResult,
    },
    session_runtime_manager::{SpawnRequest, SpawnReview},
};
use rustx_declarations::runtime::permission::mode::ExecutionPermissionMode::{
    Automatic, FullAccess, Plan,
};
use serde_json::json;

async fn verify_retained_origins(
    manager: &SessionRuntimeManager,
    destination: &Path,
    a: &FleetAuthority,
    b: &FleetAuthority,
    reader: &SpawnResult,
    writer: &SpawnResult,
    revision: String,
) {
    {
        let catalog = manager.sessions.catalog.lock().await;
        let source = manager.require_registered_workspace(destination).unwrap();
        for session in [&reader.session_id, &writer.session_id] {
            assert_eq!(catalog.workspace_id(session), Some(source.id));
        }
        let origin = catalog.spawn_origin(&writer.session_id).unwrap();
        assert_eq!(origin.creator_session, reader.session_id);
        assert_eq!(origin.creator_id, b.membership);
        assert_eq!(origin.template_id, None);
    }
    manager
        .sessions
        .catalog
        .lock()
        .await
        .rename(&reader.session_id, "New name")
        .unwrap();
    manager
        .fleet_command(FleetCommand {
            command_id: "disband".into(),
            action: FleetAction::Disband {
                fleet_id: a.fleet.clone(),
                expected_revision: revision,
            },
        })
        .await
        .unwrap();
    let inventory = manager.resource_page(None).await.unwrap();
    let row = |id: &SessionId| {
        inventory
            .items
            .iter()
            .find(|item| item.id == id.as_str())
            .unwrap()
    };
    let direct = row(&reader.session_id);
    let nested = row(&writer.session_id);
    assert_eq!(direct.name, "New name");
    assert!(direct.current_fleet_id.is_none() && nested.current_fleet_id.is_none());
    assert_eq!(direct.origin.as_ref().unwrap().creator_id, a.membership);
    let origin = nested.origin.as_ref().unwrap();
    assert_eq!(origin.creator_session, reader.session_id);
    assert_eq!(origin.creator_name, "Reader");
    assert_eq!(origin.fleet_id, a.fleet);
    assert_eq!(origin.fleet_name, "Reviewers");
    assert!(direct.workspace_id.is_some());
    assert_eq!(direct.workspace_id, nested.workspace_id);
}

fn assert_initial_edges(
    bound: &fleet::Fleet,
    a: &FleetAuthority,
    b: &FleetAuthority,
    c: &FleetAuthority,
) {
    let edge = |source: &FleetAuthority, target: &FleetAuthority| FleetEdge {
        source: source.membership.clone(),
        target: target.membership.clone(),
    };
    assert_eq!(bound.edges.len(), 5);
    for expected in [edge(a, b), edge(b, a), edge(b, c), edge(c, b), edge(a, c)] {
        assert!(bound.edges.contains(&expected));
    }
}

async fn recruit_nested_writer(
    manager: &SessionRuntimeManager,
    a: &FleetAuthority,
    b: &FleetAuthority,
    revision: String,
) -> (SpawnRequest, SpawnResult) {
    let agent = manager.fleet_manager();
    let request: SpawnRequest = serde_json::from_value(json!({
        "operation_id":"existing", "expected_revision":revision,
        "name":"Writer", "brief":"Summarize findings", "approval_mode":Automatic,
        "incoming":[a.membership]
    }))
    .unwrap();
    let SpawnReview::Pending { review, required } =
        agent.review_spawn(b, &request, FullAccess).await.unwrap()
    else {
        panic!("B has its own operation IDs")
    };
    assert!(required);
    assert_eq!(review["target_mode"], json!(Automatic));
    let writer: SpawnResult = serde_json::from_value(
        agent
            .spawn(b, request.clone(), FullAccess, review)
            .await
            .unwrap(),
    )
    .unwrap();
    (request, writer)
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn fleet_spawn_recursive_leave_preserves_peers_and_delegated_work() {
    let dir = tempfile::tempdir().unwrap();
    let manager = spawn_manager(dir.path());
    let (stop, driver) = paused_driver(&manager).await;
    let destination = dir.path().join("destination");
    let (a, reader, _) = recruit_reader(&manager, dir.path().join("base"), &destination).await;
    let root = manager.sessions.catalog.lock().await.product.clone();
    let agent = manager.fleet_manager();
    let team = || fleet::list(&root).unwrap().remove(0);
    let authority = |result: &SpawnResult| {
        fleet::authority(&root, &result.session_id, &result.conversation_id).unwrap()
    };
    let b = authority(&reader).unwrap();
    let (request, writer) = recruit_nested_writer(&manager, &a, &b, team().revision).await;
    let c = authority(&writer).unwrap();
    let bound = team();
    assert_initial_edges(&bound, &a, &b, &c);
    let task = |grant, request| {
        let FleetTaskResult::Task { task } =
            fleet::task_request(&root, &a.fleet, grant, request).unwrap()
        else {
            panic!("expected task")
        };
        task
    };
    let created = task(
        Some(&b),
        Task::Create {
            operation_id: "create".into(),
            title: "Summary".into(),
            description: String::new(),
        },
    );
    let assigned = task(
        Some(&b),
        Task::Assign {
            operation_id: "assign".into(),
            task_id: created.task_id,
            expected_revision: created.revision,
            membership_id: c.membership.clone(),
        },
    );
    agent
        .manage(&b, "leave", &bound.revision, FleetManagement::Leave)
        .await
        .unwrap();
    assert!(authority(&reader).is_none());
    assert!(agent.review_spawn(&b, &request, FullAccess).await.is_err());
    let survivors = team();
    assert_eq!(
        survivors.members,
        [bound.members[0].clone(), bound.members[2].clone()]
    );
    assert_eq!(
        survivors.edges,
        [FleetEdge {
            source: a.membership.clone(),
            target: c.membership.clone()
        }]
    );
    assert_eq!(authority(&writer).as_ref(), Some(&c));
    let completed = task(
        Some(&c),
        Task::Complete {
            operation_id: "finish".into(),
            task_id: assigned.task_id,
            expected_revision: assigned.revision,
        },
    );
    assert_eq!(
        task(
            Some(&a),
            Task::Inspect {
                task_id: completed.task_id.clone()
            }
        ),
        completed
    );
    verify_retained_origins(
        &manager,
        &destination,
        &a,
        &b,
        &reader,
        &writer,
        survivors.revision,
    )
    .await;
    stop.cancel();
    driver.await;
    manager.shutdown_workspace_machine().await.unwrap();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn fleet_spawn_recursive_restart_fences_review_and_last_slot_is_shared() {
    let dir = tempfile::tempdir().unwrap();
    let manager = spawn_manager(dir.path());
    let (stop, driver) = paused_driver(&manager).await;
    let (a, reader, _) = recruit_reader(
        &manager,
        dir.path().join("base"),
        &dir.path().join("destination"),
    )
    .await;
    let root = manager.sessions.catalog.lock().await.product.clone();
    let agent = manager.fleet_manager();
    let team = || fleet::list(&root).unwrap().remove(0);
    let grant = |member: &fleet::FleetMember| {
        fleet::authority(&root, &member.session_id, &member.conversation_id)
            .unwrap()
            .unwrap()
    };
    let b = grant(&team().members[1]);
    let request = |id: &str| -> SpawnRequest {
        serde_json::from_value(json!({
            "operation_id":id, "expected_revision":team().revision,
            "name":"Writer", "brief":"Summarize findings", "approval_mode":Plan
        }))
        .unwrap()
    };
    let stale = request("interrupted");
    let SpawnReview::Pending { review, .. } =
        agent.review_spawn(&b, &stale, FullAccess).await.unwrap()
    else {
        panic!()
    };
    manager
        .fleet_command(FleetCommand {
            command_id: "stop".into(),
            action: FleetAction::Stop {
                fleet_id: a.fleet.clone(),
                expected_revision: team().revision,
                interrupt: false,
            },
        })
        .await
        .unwrap();
    manager
        .fleet_command(FleetCommand {
            command_id: "restart".into(),
            action: FleetAction::Start {
                fleet_id: a.fleet.clone(),
                expected_revision: team().revision,
            },
        })
        .await
        .unwrap();
    assert!(agent.spawn(&b, stale, FullAccess, review).await.is_err());
    let restarted = team();
    assert_eq!(restarted.members.len(), 2);
    let first = request("first");
    assert!(agent.review_spawn(&b, &first, FullAccess).await.is_err());
    let a = grant(&restarted.members[0]);
    let b = grant(&restarted.members[1]);
    assert_eq!(b.membership, reader.membership_id);
    let second = request("second");
    let SpawnReview::Pending { review: left, .. } =
        agent.review_spawn(&a, &first, Plan).await.unwrap()
    else {
        panic!()
    };
    let SpawnReview::Pending { review: right, .. } =
        agent.review_spawn(&b, &second, FullAccess).await.unwrap()
    else {
        panic!()
    };
    let (left, right) = tokio::join!(
        agent.spawn(&a, first, Plan, left),
        agent.spawn(&b, second, FullAccess, right)
    );
    assert_ne!(left.is_ok(), right.is_ok(), "{left:?} {right:?}");
    let winner: SpawnResult = serde_json::from_value(left.or(right).unwrap()).unwrap();
    let full = team();
    assert_eq!(full.members.len(), 3);
    assert_eq!(full.members[2].session_id, winner.session_id);
    let overflow = request("overflow");
    let SpawnReview::Pending { review, .. } =
        agent.review_spawn(&b, &overflow, FullAccess).await.unwrap()
    else {
        panic!("new operation")
    };
    assert_eq!(
        agent
            .spawn(&b, overflow, FullAccess, review)
            .await
            .unwrap_err(),
        "Fleet member limit reached"
    );
    assert_eq!(team(), full);
    assert_eq!(fleet::page(&root, &a.fleet, None).unwrap().posts.len(), 2);
    stop.cancel();
    driver.await;
    manager.shutdown_workspace_machine().await.unwrap();
}
