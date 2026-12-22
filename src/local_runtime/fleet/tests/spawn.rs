use super::super::spawn::{bind, recover, release, reserve, review};
use super::*;

fn setup(root: &ProductRoot) -> (Fleet, FleetAuthority) {
    let team = running_team(root);
    run(
        root,
        "expand",
        SetLimit {
            expected_revision: team.revision,
            fleet_id: team.fleet_id,
            max_active_members: 4,
        },
    )
    .unwrap();
    let team = list(root).unwrap().remove(0);
    let caller = &team.members[0];
    let grant = authority(root, &caller.session_id, &caller.conversation_id)
        .unwrap()
        .unwrap();
    (team, grant)
}

#[test]
fn retry_fences_old_leases_and_replays_one_direct_brief() {
    let dir = tempfile::tempdir().unwrap();
    let root = ProductRoot::create(dir.path()).unwrap();
    let (team, grant) = setup(&root);
    let reserve = |env| {
        reserve(
            &root,
            &grant,
            "op",
            &team.revision,
            "request",
            env,
            ("A", "Team"),
        )
    };
    let review = |payload| review(&root, &grant, "op", &team.revision, payload);
    assert_eq!(review("request").unwrap().unwrap(), team);
    let first = reserve("env").unwrap();
    assert!(reserve("env").is_err());
    release(&root, &first).unwrap();
    assert!(reserve("different").is_err());
    let second = reserve("env").unwrap();
    recover(&root).unwrap();
    let third = reserve("env").unwrap();
    assert_eq!(first.id, second.id);
    assert_eq!(second.id, third.id);
    release(&root, &second).unwrap();
    let session = SessionId::generate();
    let conversation = ConversationId::generate();
    let bind = |reservation, brief| {
        bind(
            crate::local_runtime::fleet::FleetContext::without_catalog(&root),
            &grant,
            reservation,
            &session,
            &conversation,
            brief,
            std::slice::from_ref(&team.members[1].membership_id),
            std::slice::from_ref(&team.members[2].membership_id),
        )
    };
    assert!(bind(&second, "late").is_err());
    assert!(bind(&third, "").is_err());
    assert_eq!(list(&root).unwrap(), vec![team.clone()]);
    let result = bind(&reserve("env").unwrap(), "brief").unwrap();
    recover(&root).unwrap();
    assert_eq!(review("request").unwrap().unwrap_err(), result);
    assert!(review("changed").is_err());
    let current = list(&root).unwrap().remove(0);
    let recruit = current.members.last().unwrap();
    assert_eq!(recruit.session_id, session);
    assert_eq!(recruit.conversation_id, conversation);
    assert_eq!(recruit.membership_id, result.membership_id);
    assert_eq!(current.edges.len(), 4);
    for (source, target) in [
        (&grant.membership, &result.membership_id),
        (&result.membership_id, &grant.membership),
        (&team.members[1].membership_id, &result.membership_id),
        (&result.membership_id, &team.members[2].membership_id),
    ] {
        assert!(current.edges.contains(&FleetEdge {
            source: source.clone(),
            target: target.clone()
        }));
    }
    let posts = page(&root, &team.fleet_id, None).unwrap().posts;
    assert_eq!(posts.len(), 1);
    assert_eq!(posts[0].message_id, result.message_id);
    assert_eq!(posts[0].body, "brief");
    assert_eq!(posts[0].sender.id(), grant.membership);
    assert_eq!(posts[0].recipients, vec![recruit.clone()]);
}

#[test]
fn invite_and_spawn_compete_for_one_slot() {
    let dir = tempfile::tempdir().unwrap();
    let root = ProductRoot::create(dir.path()).unwrap();
    let (team, grant) = setup(&root);
    review(&root, &grant, "op", &team.revision, "request")
        .unwrap()
        .unwrap();
    let barrier = std::sync::Barrier::new(2);
    std::thread::scope(|scope| {
        let invite = scope.spawn(|| {
            barrier.wait();
            manage(
                &root,
                &grant,
                "invite",
                &team.revision,
                FleetManagement::Invite {
                    session_id: SessionId::generate(),
                    conversation_id: ConversationId::generate(),
                },
                Ok(()),
            )
        });
        barrier.wait();
        let slot = reserve(
            &root,
            &grant,
            "op",
            &team.revision,
            "request",
            "env",
            ("A", "Team"),
        );
        assert_ne!(slot.is_ok(), invite.join().unwrap().is_ok());
        if let Ok(slot) = slot {
            bind(
                crate::local_runtime::fleet::FleetContext::without_catalog(&root),
                &grant,
                &slot,
                &SessionId::generate(),
                &ConversationId::generate(),
                "brief",
                &[],
                &[],
            )
            .unwrap();
        }
    });
    assert_eq!(list(&root).unwrap()[0].members.len(), 4);
}

#[test]
fn stop_and_departure_revoke_capacity_and_late_binding() {
    for stop in [false, true] {
        let dir = tempfile::tempdir().unwrap();
        let root = ProductRoot::create(dir.path()).unwrap();
        let (team, grant) = setup(&root);
        let slot = reserve(
            &root,
            &grant,
            "op",
            &team.revision,
            "request",
            "env",
            ("A", "Team"),
        )
        .unwrap();
        let limit = SetLimit {
            expected_revision: team.revision.clone(),
            fleet_id: team.fleet_id.clone(),
            max_active_members: 3,
        };
        assert!(run(&root, "before", limit.clone()).is_err());
        let revision = team.revision.clone();
        let action = if stop {
            FleetAction::Stop {
                fleet_id: team.fleet_id.clone(),
                expected_revision: team.revision,
                interrupt: false,
            }
        } else {
            Remove {
                fleet_id: team.fleet_id.clone(),
                expected_revision: team.revision,
                membership_id: grant.membership.clone(),
            }
        };
        let intent = Closing {
            agent_payload: None,
            command: FleetCommand {
                command_id: "close".into(),
                action,
            },
            members: team.members,
            interruptions: vec![],
        };
        assert!(begin_close(&root, &intent, &revision).unwrap());
        finish_intent(&root, intent).unwrap();
        run(
            &root,
            "after",
            SetLimit {
                fleet_id: team.fleet_id,
                expected_revision: list(&root).unwrap()[0].revision.clone(),
                max_active_members: if stop { 3 } else { 2 },
            },
        )
        .unwrap();
        assert!(
            bind(
                crate::local_runtime::fleet::FleetContext::without_catalog(&root),
                &grant,
                &slot,
                &SessionId::generate(),
                &ConversationId::generate(),
                "late",
                &[],
                &[]
            )
            .is_err()
        );
    }
}
