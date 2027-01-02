use super::*;
use crate::local_runtime::{
    peer::{self, Kind},
    session::{SessionSnapshot, threads::ThreadUpdate},
    session_runtime_manager::{FleetManager, PeerAuthority},
};
use serde_json::json;

async fn actor(manager: &SessionRuntimeManager, root: &Path, name: &str) -> SessionSnapshot {
    let workspace = root.join(name);
    std::fs::create_dir_all(&workspace).unwrap();
    manager.seed_workspaces(from_ref(&workspace)).await.unwrap();
    let session = manager
        .create_session(SessionPersistentState::from_input(
            &SessionConfigInput::new(workspace),
        ))
        .await
        .unwrap()
        .session;
    manager
        .sessions
        .catalog
        .lock()
        .await
        .rename(&session.id, "Kernel review")
        .unwrap()
}

async fn address(agent: &FleetManager, actor: &SessionSnapshot) -> String {
    agent
        .peer_status(&actor.id, vec![])
        .await
        .unwrap()
        .unwrap()
        .address
}

fn authority(agent: &FleetManager, actor: &SessionSnapshot) -> PeerAuthority {
    let Some(peer::Grant::Session(grant)) = agent
        .collaboration_grant(&actor.id, &actor.active_conversation_id)
        .unwrap()
    else {
        panic!("expected session grant")
    };
    grant
}

#[tokio::test]
async fn peer_directory_filters_before_paging_and_rechecks_inbox() {
    let root = tempfile::tempdir().unwrap();
    let manager = spawn_manager(root.path());
    let (stop, driver) = paused_driver(&manager).await;
    let agent = manager.fleet_manager();
    let owner = actor(&manager, root.path(), "first").await;
    let contact = actor(&manager, root.path(), "second").await;
    let caller = authority(&agent, &owner);
    let second = authority(&agent, &contact);
    let state =
        SessionPersistentState::from_input(&SessionConfigInput::new(root.path().join("first")));
    let mut catalog = agent.catalog.lock().await;
    let rows = catalog.seed_benchmark_sessions(&state, &[], 150).unwrap();
    let db = peer::open(&catalog.product).unwrap();
    for (hidden, _) in &rows[50..] {
        peer::set_inbox(&db, &hidden.id, true).unwrap();
    }
    drop(catalog);
    let opens = rustx_session::conversation_store_opens_on_this_thread();
    let first = agent.peer_list(&caller, None).await.unwrap();
    assert_eq!(first["sessions"].as_array().unwrap().len(), 50);
    let cursor = first["next"].as_str().unwrap().to_owned();
    assert!(
        agent
            .peer_list(&second, Some(cursor.clone()))
            .await
            .is_err()
    );
    let last = agent
        .peer_list(&caller, Some(cursor.clone()))
        .await
        .unwrap();
    assert_eq!(last["sessions"].as_array().unwrap().len(), 1);
    assert!(last.get("next").is_none());
    let destination = address(&agent, &contact).await;
    assert_eq!(last["sessions"][0]["session_id"], destination);
    assert_eq!(last["sessions"][0]["name"], "second / Kernel review");
    assert_eq!(
        opens,
        rustx_session::conversation_store_opens_on_this_thread()
    );
    assert!(manager.configuration_runtime(&contact.id).is_none());
    assert_eq!(
        agent
            .peer_answer(&caller, destination.clone(), 100)
            .await
            .unwrap(),
        json!({"state":"idle","answers":[]})
    );
    assert!(manager.configuration_runtime(&contact.id).is_none());
    agent
        .set_inbox(&contact.id, &destination, true)
        .await
        .unwrap();
    assert!(agent.peer_answer(&caller, destination, 1).await.is_err());
    assert_eq!(
        agent.peer_list(&caller, Some(cursor)).await.unwrap(),
        json!({"sessions":[]})
    );
    stop.cancel();
    driver.await;
    manager.shutdown_workspace_machine().await.unwrap();
}

#[tokio::test]
async fn peer_membership_and_archive_invalidate_addresses() {
    use crate::local_runtime::fleet::{self, FleetCreation};
    let root = tempfile::tempdir().unwrap();
    let manager = spawn_manager(root.path());
    let agent = manager.fleet_manager();
    let target = actor(&manager, root.path(), "first").await;
    let product = agent.catalog.lock().await.product.clone();
    let before = authority(&agent, &target);
    let old = address(&agent, &target).await;
    assert_eq!(old, before.address);
    assert_eq!(fleet::list(&product).unwrap().len(), 0);
    assert!(!product.root().join("fleet.sqlite3").exists());
    assert_eq!(authority(&agent, &target).address, old);
    let id = &target.active_conversation_id;
    agent
        .catalog
        .lock()
        .await
        .rename(&target.id, "renamed")
        .unwrap();
    assert_eq!(address(&agent, &target).await, old);
    agent
        .catalog
        .lock()
        .await
        .update_thread(id, ThreadUpdate::Archive(true))
        .unwrap();
    assert!(
        agent
            .peer_status(&target.id, vec![])
            .await
            .unwrap()
            .is_none()
    );
    assert_eq!(agent.collaboration_grant(&target.id, id).unwrap(), None);
    agent
        .catalog
        .lock()
        .await
        .update_thread(id, ThreadUpdate::Archive(false))
        .unwrap();
    let current = address(&agent, &target).await;
    assert_ne!(current, old);
    assert_eq!(authority(&agent, &target).address, current);
    let grant = authority(&agent, &target);
    agent
        .create(
            &target.id,
            id,
            "bind",
            FleetCreation {
                name: "Reviewers".into(),
                max_active_members: 3,
            },
        )
        .await
        .unwrap();
    assert!(
        agent
            .peer_status(&target.id, vec![])
            .await
            .unwrap()
            .is_none()
    );
    assert!(agent.collaboration_grant(&target.id, id).unwrap().is_none());
    let db = peer::open(&product).unwrap();
    assert_eq!(fleet::list(&product).unwrap().len(), 1);
    db.execute("UPDATE memberships SET departed=1", []).unwrap();
    assert_ne!(address(&agent, &target).await, current);
    assert_ne!(authority(&agent, &target), grant);
    manager.shutdown_workspace_machine().await.unwrap();
}

async fn crash_sender(root: &Path) {
    let manager = spawn_manager(root);
    let (_stop, _driver) = paused_driver(&manager).await;
    let agent = manager.fleet_manager();
    let origin = actor(&manager, root, "first").await;
    let recipient = actor(&manager, root, "second").await;
    let protected = address(&agent, &origin).await;
    let open = address(&agent, &recipient).await;
    agent.set_inbox(&origin.id, &protected, true).await.unwrap();
    let send = || {
        agent.peer_reply(
            &origin.id,
            protected.clone(),
            open.clone(),
            "question".into(),
            "first".into(),
        )
    };
    let receipt = send().await.unwrap();
    assert_eq!(receipt.r#as, Kind::Message);
    assert_eq!(send().await.unwrap(), receipt);
    let reply = agent
        .peer_reply(
            &recipient.id,
            open,
            protected,
            "answer".into(),
            "reply".into(),
        )
        .await;
    panic!("expected process death, got {reply:?}")
}

#[tokio::test(flavor = "multi_thread", worker_threads = 3)]
async fn peer_reply_grants_and_lost_ack_survive_process_exit() {
    if let Some(root) = std::env::var_os("RUSTX_TEST_PEER_ROOT") {
        crash_sender(Path::new(&root)).await;
    }
    for stage in ["reserved", "accepted"] {
        let root = tempfile::tempdir().unwrap();
        let child = std::process::Command::new(std::env::current_exe().unwrap())
            .arg("peer_reply_grants_and_lost_ack_survive_process_exit")
            .env("RUSTX_TEST_PEER_ROOT", root.path())
            .env("RUSTX_TEST_PEER_STOP", stage)
            .output()
            .unwrap();
        assert_eq!(child.status.code(), Some(79), "{stage} {child:?}");
        let manager = spawn_manager(root.path());
        let agent = manager.fleet_manager();
        let catalog = agent.catalog.lock().await;
        let ids = catalog.persisted_session_ids();
        let owner = catalog.snapshot(&ids[0]).unwrap();
        let other = catalog.snapshot(&ids[1]).unwrap();
        let db = peer::open(&catalog.product).unwrap();
        drop(catalog);
        let protected = address(&agent, &owner).await;
        let open = address(&agent, &other).await;
        assert!(
            peer::grants(&db, &open).unwrap().is_empty(),
            "pending spend was released without evidence"
        );
        manager.recover_peer_sends().await;
        let (stop, driver) = paused_driver(&manager).await;
        let caller = authority(&agent, &other);
        assert!(
            agent
                .peer_answer(&caller, protected.clone(), 1)
                .await
                .is_err(),
            "reply grants cannot read"
        );
        let send = |id: &str| {
            agent.peer_reply(
                &other.id,
                open.clone(),
                protected.clone(),
                "answer".into(),
                id.to_owned(),
            )
        };
        let recovered = send("reply").await;
        assert_eq!(recovered.is_ok(), stage == "accepted");
        let (left, right) = tokio::join!(send("retry1"), send("retry2"));
        assert_eq!(
            usize::from(left.is_ok()) + usize::from(right.is_ok()),
            usize::from(stage == "reserved")
        );
        assert!(peer::grants(&db, &protected).unwrap().is_empty());
        let count: i64 = db
            .query_row(
                "SELECT count(*) FROM peer_sends WHERE state='accepted' AND reply_to IS NOT NULL",
                [],
                |row| row.get(0),
            )
            .unwrap();
        assert_eq!(count, 1);
        stop.cancel();
        driver.await;
        manager.shutdown_workspace_machine().await.unwrap();
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 3)]
async fn peer_reply_only_hides_answers_and_spends_oldest_first() {
    let root = tempfile::tempdir().unwrap();
    let manager = spawn_manager(root.path());
    let (stop, driver) = paused_driver(&manager).await;
    let agent = manager.fleet_manager();
    let owner = actor(&manager, root.path(), "first").await;
    let contact = actor(&manager, root.path(), "first").await;
    let third = actor(&manager, root.path(), "second").await;
    let protected = address(&agent, &owner).await;
    let open = address(&agent, &contact).await;
    let caller = authority(&agent, &contact);
    let observer = authority(&agent, &third);
    let send = |id: &str, text: &str| {
        agent.peer_reply(
            &owner.id,
            protected.clone(),
            open.clone(),
            text.to_owned(),
            id.to_owned(),
        )
    };
    let first = send("first", "question").await.unwrap();
    let db = peer::open(&agent.catalog.lock().await.product).unwrap();
    db.execute("UPDATE peer_sends SET receipt=json_set(receipt,'$.delivery','steered') WHERE state='accepted'",[]).unwrap();
    assert_eq!(
        send("first", "question").await.unwrap(),
        first,
        "replay uses the target disposition after steering falls back"
    );
    assert!(send("first", "different").await.is_err());
    assert_ne!(
        send("second", "question").await.unwrap().message_id,
        first.message_id
    );
    let back = |id: &str| {
        agent.peer_reply(
            &contact.id,
            open.clone(),
            protected.clone(),
            "answer".into(),
            id.to_owned(),
        )
    };
    assert_eq!(
        agent
            .peer_answer(&caller, protected.clone(), 1)
            .await
            .unwrap(),
        json!({"state":"idle","answers":[]})
    );
    agent.set_inbox(&owner.id, &protected, true).await.unwrap();
    let oldest = peer::grants(&db, &open).unwrap()[&protected];
    assert_eq!(
        agent
            .peer_status(&contact.id, vec![protected.clone()])
            .await
            .unwrap()
            .unwrap()
            .peers[0]
            .may,
        peer::Access::Reply
    );
    assert!(
        agent
            .peer_answer(&caller, protected.clone(), 1)
            .await
            .is_err(),
        "a return opportunity cannot reveal protected answers"
    );
    assert!(
        agent
            .peer_answer(&observer, protected.clone(), 1)
            .await
            .is_err()
    );
    agent.set_inbox(&owner.id, &protected, false).await.unwrap();
    assert_eq!(back("normal").await.unwrap().r#as, Kind::Message);
    agent.set_inbox(&owner.id, &protected, true).await.unwrap();
    assert_eq!(back("one").await.unwrap().r#as, Kind::Reply);
    assert!(peer::grants(&db, &open).unwrap()[&protected] > oldest);
    assert_eq!(back("two").await.unwrap().r#as, Kind::Reply);
    assert!(back("three").await.is_err());
    stop.cancel();
    driver.await;
    manager.shutdown_workspace_machine().await.unwrap();
}
