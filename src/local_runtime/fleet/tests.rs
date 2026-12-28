mod spawn;

use super::*;
use crate::local_runtime::session_runtime_manager::status::FleetObserver;
use FleetAction::{Create, Disband, Join, Remove, SetEdge, SetLimit};

fn run(root: &ProductRoot, id: &str, action: FleetAction) -> Result<FleetOutcome, String> {
    execute(
        FleetContext::without_catalog(root),
        &FleetCommand {
            command_id: id.to_owned(),
            action,
        },
        || Ok(()),
    )
}

#[test]
fn receipt_read_never_dispatches_an_uncommitted_command() {
    let dir = tempfile::tempdir().unwrap();
    let root = ProductRoot::create(dir.path()).unwrap();
    let mut command = FleetCommand {
        command_id: "once".into(),
        action: Create {
            name: "first".into(),
            max_active_members: 2,
        },
    };
    assert_eq!(command_receipt(&root, &command).unwrap(), None);
    assert_eq!(list(&root).unwrap(), []);
    let committed = execute(FleetContext::without_catalog(&root), &command, || Ok(())).unwrap();
    assert_eq!(command_receipt(&root, &command).unwrap(), Some(committed));
    command.action = Create {
        name: "second".into(),
        max_active_members: 2,
    };
    assert!(command_receipt(&root, &command).is_err());
    assert_eq!(list(&root).unwrap().len(), 1);
}

fn create(root: &ProductRoot, id: &str) -> String {
    run(
        root,
        id,
        Create {
            name: id.to_owned(),
            max_active_members: 3,
        },
    )
    .unwrap()
    .fleet_id
}

#[test]
fn unsupported_fleet_schema_is_rejected_before_any_mutation() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("fleet.sqlite3");
    let db = Connection::open(&path).unwrap();
    db.execute_batch("PRAGMA user_version=1;").unwrap();
    assert!(
        open(&path)
            .unwrap_err()
            .contains("Unsupported Fleet database version 1")
    );
    assert_eq!(
        db.query_row("PRAGMA user_version", [], |row| row.get::<_, i32>(0))
            .unwrap(),
        1
    );
}

fn start_run(root: &ProductRoot, id: &str) -> String {
    let team = list(root).unwrap().remove(0);
    run(
        root,
        id,
        FleetAction::Start {
            fleet_id: team.fleet_id,
            expected_revision: team.revision,
        },
    )
    .unwrap()
    .run_id
    .unwrap()
}

#[test]
fn board_pages_freeze_the_roster_and_reject_expired_runs() {
    let dir = tempfile::tempdir().unwrap();
    let root = ProductRoot::create(dir.path()).unwrap();
    let fleet_id = create(&root, "team");
    let roster = || list(&root).unwrap().remove(0);
    let join = || Join {
        fleet_id: fleet_id.clone(),
        session_id: SessionId::generate(),
        conversation_id: ConversationId::generate(),
    };
    run(&root, "one", join()).unwrap();
    let member = roster().members.remove(0);
    let active = || authority(&root, &member.session_id, &member.conversation_id).unwrap();
    assert_eq!(active(), None);
    let publish = |run_id: String, target| FleetAction::Post {
        fleet_id: fleet_id.clone(),
        run_id,
        target,
        files: vec![],
        body: "note".into(),
    };
    for (id, target) in [
        (
            "note",
            BoardTarget::Members {
                membership_ids: vec![],
            },
        ),
        ("all", BoardTarget::All),
    ] {
        assert!(run(&root, id, publish("stale".into(), target)).is_err());
    }
    let run_id = start_run(&root, "start");
    let grant = active().unwrap();
    assert_eq!(
        authority(&root, &SessionId::generate(), &member.conversation_id).unwrap(),
        None
    );
    let post = publish(run_id.clone(), BoardTarget::All);
    let first = run(&root, "first", post.clone()).unwrap();
    run(&root, "two", join()).unwrap();
    assert_eq!(run(&root, "first", post.clone()).unwrap(), first);
    for i in 0..32 {
        run(&root, &format!("post-{i}"), post.clone()).unwrap();
    }
    let newest = page(&root, &fleet_id, None).unwrap();
    assert_eq!(newest.posts.len(), 32);
    assert!(newest.posts.iter().all(|post| post.recipients.len() == 2));
    let oldest = page(&root, &fleet_id, newest.before.as_deref()).unwrap();
    assert_eq!(oldest.posts.len(), 1);
    assert_eq!(oldest.posts[0].recipients.len(), 1);
    assert_eq!(Some(&oldest.posts[0].message_id), first.message_id.as_ref());
    assert!(oldest.before.is_none());
    let read = |grant: &FleetAuthority, args| {
        collaborate(
            FleetContext::without_catalog(&root),
            root.root(),
            &FleetObserver::default(),
            grant,
            "",
            "fleet_board_read",
            args,
        )
    };
    assert_eq!(
        read(&grant, serde_json::json!({"before":newest.before})).unwrap(),
        serde_json::json!(oldest)
    );
    let team = roster();
    let close = Closing {
        agent_payload: None,
        command: FleetCommand {
            command_id: "stop".into(),
            action: FleetAction::Stop {
                fleet_id: fleet_id.clone(),
                expected_revision: team.revision.clone(),
                interrupt: false,
            },
        },
        members: team.members,
        interruptions: vec![],
    };
    assert!(begin_close(&root, &close, &team.revision).unwrap());
    assert_eq!(active(), None);
    assert!(read(&grant, serde_json::json!({})).is_err());
    assert!(run(&root, "late", post.clone()).is_err());
    finish_intent(&root, close).unwrap();
    assert_eq!(pending(&root, 0, i64::MAX).unwrap(), []);
    start_run(&root, "restart");
    let fresh = active().unwrap();
    assert_ne!(fresh.run, grant.run);
    assert!(read(&grant, serde_json::json!({})).is_err());
    assert_eq!(
        read(&fresh, serde_json::json!({})).unwrap(),
        serde_json::json!(newest)
    );
    assert!(run(&root, "expired", post.clone()).is_err());
    assert_eq!(page(&root, &fleet_id, None).unwrap(), newest);
    assert_eq!(run(&root, "first", post).unwrap(), first);
}

fn running_team(root: &ProductRoot) -> Fleet {
    let fleet_id = create(root, "team");
    for id in ["a", "b", "c"] {
        run(
            root,
            id,
            Join {
                fleet_id: fleet_id.clone(),
                session_id: SessionId::generate(),
                conversation_id: ConversationId::generate(),
            },
        )
        .unwrap();
    }
    start_run(root, "start");
    list(root).unwrap().remove(0)
}

fn reject_capacity_changes(root: &ProductRoot, actor: &FleetAuthority, revision: &str) {
    let change = |id, action| manage(root, actor, id, revision, action, Ok(()));
    assert!(
        change(
            "limit",
            FleetManagement::SetLimit {
                max_active_members: 2
            }
        )
        .is_err()
    );
    assert!(
        change(
            "full",
            FleetManagement::Invite {
                session_id: SessionId::generate(),
                conversation_id: ConversationId::generate()
            }
        )
        .is_err()
    );
}

#[test]
fn approved_changes_bind_the_revision_and_recover_only_the_original_closure() {
    use FleetManagement::*;
    let dir = tempfile::tempdir().unwrap();
    let root = ProductRoot::create(dir.path()).unwrap();
    let team = running_team(&root);
    let caller = &team.members[0];
    let peer = &team.members[1];
    let grant = |m: &FleetMember| authority(&root, &m.session_id, &m.conversation_id).unwrap();
    let actor = grant(caller).unwrap();
    let peer_grant = grant(peer).unwrap();
    let current = || list(&root).unwrap().remove(0);
    let change =
        |id: &str, revision: &str, action| manage(&root, &actor, id, revision, action, Ok(()));
    reject_capacity_changes(&root, &actor, &team.revision);
    let duties = SetDuties {
        membership_id: peer.membership_id.clone(),
        duties: "Review".into(),
    };
    change("duties", &team.revision, duties.clone()).unwrap();
    let edited = current();
    assert_ne!(edited.revision, team.revision);
    change("duties", &team.revision, duties).unwrap();
    assert_eq!(current(), edited);
    assert!(change("stale", &team.revision, Stop).is_err());
    let info = card::info(&root, &FleetObserver::default(), &peer_grant).unwrap();
    assert_eq!(info["card"]["claims"]["duties"], "Review");
    change(
        "edge",
        &edited.revision,
        SetEdge {
            source: actor.membership.clone(),
            target: peer.membership_id.clone(),
            enabled: true,
        },
    )
    .unwrap();
    let revision = current().revision;
    let retire = Retire {
        membership_id: peer.membership_id.clone(),
    };
    assert!(matches!(
        change("remove", &revision, retire.clone()),
        Ok(ManagementResult::Closing(_))
    ));
    assert!(grant(peer).is_none());
    assert!(grant(caller).is_none());
    assert!(card::info(&root, &FleetObserver::default(), &actor).is_err());
    assert!(card::info(&root, &FleetObserver::default(), &peer_grant).is_err());
    let publish = |operation, target| {
        collaborate(
            FleetContext::without_catalog(&root),
            root.root(),
            &FleetObserver::default(),
            &actor,
            operation,
            "fleet_post",
            serde_json::json!({"target":target,"body":"Update"}),
        )
    };
    assert!(
        publish(
            "direct",
            serde_json::json!({"kind":"members","membership_ids":[peer.membership_id]})
        )
        .is_err()
    );
    assert!(publish("broadcast", serde_json::json!({"kind":"all"})).is_err());
    assert_eq!(page(&root, &actor.fleet, None).unwrap().posts, []);
    assert!(change("remove", &revision, Leave).is_err());
    assert!(matches!(
        change("remove", &revision, retire.clone()),
        Ok(ManagementResult::Closing(_))
    ));
    let recovered = closing(&root).unwrap().remove(0);
    assert_eq!(recovered.members, vec![peer.clone()]);
    let outcome = finish_intent(&root, recovered).unwrap();
    assert_eq!(grant(caller).as_ref(), Some(&actor));
    assert_eq!(outcome.interruptions, []);
    assert_eq!(current().edges, []);
    assert!(
        matches!(change("remove", &revision, retire), Ok(ManagementResult::Committed(prior)) if prior == outcome)
    );
    let revision = current().revision;
    assert!(manage(&root, &peer_grant, "expired", &revision, Stop, Ok(())).is_err());
    change("stop", &revision, Stop).unwrap();
    assert!(grant(caller).is_none());
    let stop = finish_intent(&root, closing(&root).unwrap().remove(0)).unwrap();
    assert_eq!(stop.interruptions, []);
    assert!(current().run_id.is_none());
    assert_eq!(current().members.len(), 2);
    assert!(
        matches!(change("stop", &revision, Stop), Ok(ManagementResult::Committed(prior)) if prior == stop)
    );
    start_run(&root, "restart");
    assert!(change("expired-run", &current().revision, Stop).is_err());
}

fn assert_peer_discovery(
    root: &ProductRoot,
    sender: &FleetAuthority,
    a: &FleetMember,
    b: &FleetMember,
    c: &FleetMember,
) {
    let info = collaborate(
        FleetContext::without_catalog(root),
        root.root(),
        &FleetObserver::default(),
        sender,
        "",
        "fleet_info",
        serde_json::json!({}),
    )
    .unwrap();
    assert_eq!(info["membership_id"], a.membership_id);
    let peers = collaborate(
        FleetContext::without_catalog(root),
        root.root(),
        &FleetObserver::default(),
        sender,
        "",
        "fleet_peers",
        serde_json::json!({}),
    )
    .unwrap();
    assert_eq!(peers["peers"][0]["membership_id"], b.membership_id);
    assert_eq!(peers["peers"][0]["can_send"], true);
    assert_eq!(peers["peers"][0]["can_receive"], false);
    assert_eq!(peers["peers"][1]["membership_id"], c.membership_id);
    assert_eq!(peers["peers"][1]["can_send"], false);
}

#[test]
fn member_publication_freezes_direct_edges_and_replays_only_for_the_original_sender() {
    use serde_json::json;
    let dir = tempfile::tempdir().unwrap();
    let root = ProductRoot::create(dir.path()).unwrap();
    let team = running_team(&root);
    let fleet_id = team.fleet_id;
    let roster = || list(&root).unwrap().remove(0);
    let [a, b, c]: [FleetMember; 3] = team.members.try_into().unwrap();
    let grant = |m: &FleetMember| {
        authority(&root, &m.session_id, &m.conversation_id)
            .unwrap()
            .unwrap()
    };
    let sender = grant(&a);
    let edge = |id: &str, from: &FleetMember, to: &FleetMember, enabled| {
        run(
            &root,
            id,
            SetEdge {
                fleet_id: fleet_id.clone(),
                expected_revision: roster().revision,
                source: from.membership_id.clone(),
                target: to.membership_id.clone(),
                enabled,
            },
        )
        .unwrap();
    };
    edge("ab", &a, &b, true);
    edge("bc", &b, &c, true);
    assert_peer_discovery(&root, &sender, &a, &b, &c);
    let observer = FleetObserver::default();
    let context = FleetContext::without_catalog(&root);
    let call = |who: &FleetAuthority, id: &str, tool: &str, args| {
        collaborate(context, root.root(), &observer, who, id, tool, args)
    };
    let post = |who: &FleetAuthority, id: &str, target, body: &str| {
        call(who, id, "fleet_post", json!({"target":target,"body":body}))
    };
    let both = json!({"kind":"members","membership_ids":[b.membership_id,c.membership_id]});
    let all = json!({"kind":"all"});
    assert!(post(&sender, "mixed", both.clone(), "note").is_err());
    assert_eq!(head(&root).unwrap(), 0);
    let db = open(&root.root().join("fleet.sqlite3")).unwrap();
    db.execute_batch(
        "CREATE TRIGGER fail_receipt BEFORE INSERT ON commands
         BEGIN SELECT RAISE(ABORT, 'lost receipt'); END;",
    )
    .unwrap();
    assert!(post(&sender, "send", all.clone(), "note").is_err());
    assert_eq!(head(&root).unwrap(), 0);
    db.execute_batch("DROP TRIGGER fail_receipt").unwrap();
    let sent = post(&sender, "send", all.clone(), "note").unwrap();
    edge("ac", &a, &c, true);
    assert!(post(&sender, "mixed", both, "note").is_err());
    edge("unlink", &a, &b, false);
    assert_eq!(post(&sender, "send", all.clone(), "note").unwrap(), sent);
    assert!(post(&sender, "send", all.clone(), "changed").is_err());
    let history = call(&grant(&c), "", "fleet_board_read", json!({})).unwrap();
    assert_eq!(history["posts"][0]["message_id"], sent["message_id"]);
    let original = page(&root, &fleet_id, None).unwrap().posts;
    assert_eq!(original.len(), 1);
    assert_eq!(original[0].recipients, std::slice::from_ref(&b));
    assert_eq!(original[0].sender.id(), a.membership_id);
    edge("ba", &b, &a, true);
    let reply = json!({"kind":"members","membership_ids":[a.membership_id]});
    assert_ne!(post(&grant(&b), "send", reply, "done").unwrap(), sent);
    let team = roster();
    let close = Closing {
        agent_payload: None,
        command: FleetCommand {
            command_id: "leave".into(),
            action: Remove {
                fleet_id: fleet_id.clone(),
                expected_revision: team.revision.clone(),
                membership_id: a.membership_id.clone(),
            },
        },
        members: vec![a.clone()],
        interruptions: vec![],
    };
    assert!(begin_close(&root, &close, &team.revision).unwrap());
    finish_intent(&root, close).unwrap();
    assert!(eligible(&root, &original[0], &b).unwrap());
    run(
        &root,
        "rejoin",
        Join {
            fleet_id: fleet_id.clone(),
            session_id: a.session_id.clone(),
            conversation_id: a.conversation_id.clone(),
        },
    )
    .unwrap();
    assert_ne!(grant(&a), sender);
    assert!(post(&sender, "send", all, "note").is_err());
    let posts = page(&root, &fleet_id, None).unwrap().posts;
    assert_eq!(posts.len(), 2);
    assert!(!eligible(&root, &posts[0], &a).unwrap());
    assert_eq!(posts[0].recipients, vec![a]);
}

#[test]
fn file_references_use_the_sending_workspace_without_opening_the_file() {
    use serde_json::json;
    let dir = tempfile::tempdir().unwrap();
    let root = ProductRoot::create(dir.path()).unwrap();
    let team = running_team(&root);
    let sender = &team.members[0];
    let grant = authority(&root, &sender.session_id, &sender.conversation_id)
        .unwrap()
        .unwrap();
    let workspace = dir.path().join("sender");
    let args = json!({"target":{"kind":"all"}, "body":"Review", "files":[{"path":"missing.json"}]});
    let post = |cwd: &std::path::Path, args| {
        collaborate(
            FleetContext::without_catalog(&root),
            cwd,
            &FleetObserver::default(),
            &grant,
            "publish",
            "fleet_post",
            args,
        )
    };
    let sent = post(&workspace, args.clone()).unwrap();
    assert_eq!(post(&dir.path().join("other"), args.clone()).unwrap(), sent);
    let mut changed = args;
    changed["files"][0]["path"] = json!("different.json");
    assert!(post(&workspace, changed).is_err());
    let user = FleetAction::Post {
        fleet_id: team.fleet_id.clone(),
        run_id: grant.run,
        target: BoardTarget::All,
        body: "Review".into(),
        files: vec![BoardFile {
            path: "relative".into(),
            description: None,
        }],
    };
    assert!(run(&root, "user-post", user).is_err());
    let history = page(&root, &team.fleet_id, None).unwrap();
    assert_eq!(history.posts.len(), 1);
    assert_eq!(
        history.posts[0].files[0].path,
        workspace.join("missing.json").to_str().unwrap()
    );
    assert!(!workspace.exists());
}

#[test]
fn departure_is_local_and_rejoin_does_not_revive_edges() {
    let dir = tempfile::tempdir().unwrap();
    let root = ProductRoot::create(dir.path()).unwrap();
    let fleet_id = create(&root, "team");
    let join = |session_id| Join {
        fleet_id: fleet_id.clone(),
        session_id,
        conversation_id: ConversationId::generate(),
    };
    let session = SessionId::generate();
    let first = join(session.clone());
    let a = run(&root, "a", first.clone())
        .unwrap()
        .membership_id
        .unwrap();
    let b = run(&root, "b", join(SessionId::generate()))
        .unwrap()
        .membership_id
        .unwrap();
    let c = run(&root, "c", join(SessionId::generate()))
        .unwrap()
        .membership_id
        .unwrap();
    let root = ProductRoot::existing(dir.path()).unwrap();
    assert!(run(&root, "full", join(SessionId::generate())).is_err());
    assert!(
        run(
            &root,
            "shrink",
            SetLimit {
                expected_revision: list(&root).unwrap()[0].revision.clone(),
                fleet_id: fleet_id.clone(),
                max_active_members: 2
            }
        )
        .is_err()
    );
    let edge = |source: &String, target: &String| SetEdge {
        expected_revision: list(&root).unwrap()[0].revision.clone(),
        fleet_id: fleet_id.clone(),
        source: source.clone(),
        target: target.clone(),
        enabled: true,
    };
    let stale = edge(&a, &b);
    run(&root, "ab", stale.clone()).unwrap();
    assert_stale_edits_rejected(&root, &fleet_id, &a, stale);
    run(&root, "ca", edge(&c, &a)).unwrap();
    run(&root, "bc", edge(&b, &c)).unwrap();
    run(
        &root,
        "remove",
        Remove {
            expected_revision: list(&root).unwrap()[0].revision.clone(),
            fleet_id: fleet_id.clone(),
            membership_id: a.clone(),
        },
    )
    .unwrap();
    assert_eq!(binding(&root, &session).unwrap(), None);
    assert!(run(&root, "stale", edge(&a, &b)).is_err());
    assert_eq!(
        run(&root, "a", first.clone())
            .unwrap()
            .membership_id
            .as_ref(),
        Some(&a)
    );
    assert_eq!(list(&root).unwrap()[0].members.len(), 2);
    assert_ne!(run(&root, "again", first).unwrap().membership_id, Some(a));
    assert_eq!(
        list(&root).unwrap()[0].edges,
        [FleetEdge {
            source: b,
            target: c
        }]
    );
}

#[test]
fn concurrent_joins_have_one_winner_across_fleets() {
    let dir = tempfile::tempdir().unwrap();
    let root = ProductRoot::create(dir.path()).unwrap();
    let session_id = SessionId::generate();
    let conversation_id = ConversationId::generate();
    let ids = [create(&root, "one"), create(&root, "two")];
    let barrier = std::sync::Barrier::new(2);
    let join = |id: &String| {
        barrier.wait();
        run(
            &root,
            &format!("join-{id}"),
            Join {
                fleet_id: id.clone(),
                session_id: session_id.clone(),
                conversation_id: conversation_id.clone(),
            },
        )
    };
    std::thread::scope(|scope| {
        let handles = ids.each_ref().map(|id| {
            let join = &join;
            scope.spawn(move || join(id))
        });
        let results = handles.map(|handle| handle.join().unwrap());
        assert_eq!(results.iter().filter(|r| r.is_ok()).count(), 1);
        assert!(
            results
                .iter()
                .any(|r| r.as_ref().is_err_and(|e| e.contains("already belongs")))
        );
    });
    assert_eq!(
        binding(&ProductRoot::existing(dir.path()).unwrap(), &session_id).unwrap(),
        Some(conversation_id)
    );
}

#[test]
fn disband_rolls_back_before_commit_and_replays_after_lost_reply() {
    let dir = tempfile::tempdir().unwrap();
    let root = ProductRoot::create(dir.path()).unwrap();
    let fleet_id = create(&root, "team");
    let session_id = SessionId::generate();
    run(
        &root,
        "join",
        Join {
            fleet_id: fleet_id.clone(),
            session_id: session_id.clone(),
            conversation_id: ConversationId::generate(),
        },
    )
    .unwrap();
    let action = Disband {
        expected_revision: list(&root).unwrap()[0].revision.clone(),
        fleet_id: fleet_id.clone(),
    };
    assert!(run(&root, "join", action.clone()).is_err());
    {
        let mut db = open(&dir.path().join("fleet.sqlite3")).unwrap();
        let tx = db.transaction().unwrap();
        apply(&tx, &action, None).unwrap();
    }
    assert!(binding(&root, &session_id).unwrap().is_some());
    let result = run(&root, "delete", action.clone()).unwrap();
    let root = ProductRoot::existing(dir.path()).unwrap();
    assert_eq!(run(&root, "delete", action).unwrap(), result);
    assert_eq!(create(&root, "team"), fleet_id);
    assert_eq!(list(&root).unwrap(), Vec::<Fleet>::new());
    assert_eq!(binding(&root, &session_id).unwrap(), None);
}

#[test]
fn rejected_join_replays_after_validation_changes() {
    let dir = tempfile::tempdir().unwrap();
    let root = ProductRoot::create(dir.path()).unwrap();
    let command = FleetCommand {
        command_id: "join".into(),
        action: Join {
            fleet_id: create(&root, "team"),
            session_id: SessionId::generate(),
            conversation_id: ConversationId::generate(),
        },
    };
    let rejected = execute(FleetContext::without_catalog(&root), &command, || {
        Err("Busy".into())
    });
    assert_eq!(rejected, Err("Busy".into()));
    assert_eq!(
        execute(FleetContext::without_catalog(&root), &command, || Ok(())),
        rejected
    );
    assert_eq!(list(&root).unwrap()[0].members, Vec::<FleetMember>::new());
}

#[test]
fn interrupted_initialization_does_not_block_session_claims() {
    let dir = tempfile::tempdir().unwrap();
    let root = ProductRoot::create(dir.path()).unwrap();
    let db = Connection::open(dir.path().join("fleet.sqlite3")).unwrap();
    db.execute_batch(include_str!("schema.sql").split_once("COMMIT;").unwrap().0)
        .unwrap();
    drop(db);
    assert_eq!(binding(&root, &SessionId::generate()).unwrap(), None);
}

fn assert_stale_edits_rejected(
    root: &ProductRoot,
    fleet_id: &str,
    member: &str,
    stale: FleetAction,
) {
    let SetEdge {
        ref expected_revision,
        ..
    } = stale
    else {
        unreachable!()
    };
    let remove = Remove {
        fleet_id: fleet_id.into(),
        membership_id: member.into(),
        expected_revision: expected_revision.clone(),
    };
    let disband = Disband {
        fleet_id: fleet_id.into(),
        expected_revision: expected_revision.clone(),
    };
    for (id, action) in [
        (
            "stale-limit",
            SetLimit {
                fleet_id: fleet_id.to_owned(),
                expected_revision: expected_revision.clone(),
                max_active_members: 10,
            },
        ),
        ("stale-edge", stale),
        ("stale-remove", remove),
        ("stale-disband", disband),
    ] {
        assert!(run(root, id, action).unwrap_err().contains("Fleet changed"));
    }
    assert_eq!(list(root).unwrap()[0].edges.len(), 1);
}
