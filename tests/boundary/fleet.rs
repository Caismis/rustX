use crate::durable::{InboundDraft, InboxStore, SqliteConversationStore};
use crate::local_runtime::fleet::{
    self, BoardPost, BoardTarget, Closing, FleetAction, FleetCommand, FleetOutcome,
};
use crate::message::{
    content::TextBlock,
    types::{InboundKind, UserContentBlock, UserSource},
};
use crate::runtime::{
    identity::{AttemptId, ConversationId, SessionId},
    local_storage::ProductRoot,
};
use std::{os::unix::process::ExitStatusExt, process::Command};

fn execute(root: &ProductRoot, id: &str, action: FleetAction) -> FleetOutcome {
    fleet::execute(
        fleet::FleetContext::without_catalog(root),
        &FleetCommand {
            command_id: id.into(),
            action,
        },
        || Ok(()),
    )
    .unwrap()
}

fn cut(stage: &str) {
    if std::env::var("RUSTX_FLEET_CUT").unwrap() == stage {
        Command::new("kill")
            .args(["-KILL", &std::process::id().to_string()])
            .status()
            .unwrap();
        panic!("SIGKILL did not terminate the writer");
    }
}

fn deliver(
    root: &ProductRoot,
    p: &BoardPost,
    index: usize,
    immediate: bool,
) -> crate::durable::AcceptedInbound {
    let m = &p.recipients[index];
    let store = SqliteConversationStore::open(
        m.conversation_id.clone(),
        &root.root().join(&m.membership_id),
    )
    .unwrap();
    let draft = InboundDraft {
        message_id: None,
        source: UserSource::Fleet,
        kind: InboundKind::Message,
        content: vec![UserContentBlock::Text(TextBlock { text: p.text(m) })],
        timestamp: chrono::Utc::now(),
        correlation: Some(p.key(m)),
    };
    store
        .accept_fleet(
            draft,
            immediate.then(|| AttemptId::for_conversation(&m.conversation_id, 1)),
        )
        .unwrap()
        .0
}

#[test]
fn fleet_writer_child() {
    let Some(dir) = std::env::var_os("RUSTX_FLEET_DEATH_ROOT") else {
        return;
    };
    let root = ProductRoot::create(std::path::Path::new(&dir)).unwrap();
    let fleet_id = execute(
        &root,
        "team",
        FleetAction::Create {
            name: "Flight".into(),
            max_active_members: 2,
        },
    )
    .fleet_id;
    for id in ["one", "two"] {
        execute(
            &root,
            id,
            FleetAction::Join {
                fleet_id: fleet_id.clone(),
                session_id: SessionId::generate(),
                conversation_id: ConversationId::generate(),
            },
        );
    }
    let revision = || fleet::list(&root).unwrap()[0].revision.clone();
    let run_id = execute(
        &root,
        "start",
        FleetAction::Start {
            fleet_id: fleet_id.clone(),
            expected_revision: revision(),
        },
    )
    .run_id
    .unwrap();
    cut("before");
    execute(
        &root,
        "post",
        FleetAction::Post {
            fleet_id: fleet_id.clone(),
            run_id,
            target: BoardTarget::All,
            files: vec![],
            body: "work".into(),
        },
    );
    cut("published");
    let p = fleet::pending(&root, 0, i64::MAX).unwrap().remove(0).1;
    assert!(fleet::eligible(&root, &p, &p.recipients[0]).unwrap());
    cut("authorized");
    deliver(&root, &p, 0, false);
    cut("queued");
    deliver(&root, &p, 1, true);
    cut("immediate");
    let m = &p.recipients[0];
    let store = SqliteConversationStore::open(
        m.conversation_id.clone(),
        &root.root().join(&m.membership_id),
    )
    .unwrap();
    let receipt = store.lookup_fleet(&p.key(m), &p.text(m)).unwrap().unwrap();
    store
        .adopt_pending_batch(receipt.inbound_sequence, None)
        .unwrap();
    cut("adopted");
    let intent = Closing {
        agent_payload: None,
        command: FleetCommand {
            command_id: "stop".into(),
            action: FleetAction::Stop {
                fleet_id: fleet_id.clone(),
                expected_revision: revision(),
                interrupt: false,
            },
        },
        members: p.recipients.clone(),
        interruptions: vec![],
    };
    assert!(fleet::begin_close(&root, &intent, &revision()).unwrap());
    cut("closing");
    fleet::execute_prepared(
        fleet::FleetContext::without_catalog(&root),
        &intent.command,
        || Ok(()),
        Some(vec![]),
    )
    .unwrap();
    execute(
        &root,
        "restart",
        FleetAction::Start {
            fleet_id: fleet_id.clone(),
            expected_revision: revision(),
        },
    );
    cut("restart");
    let deletion = Closing {
        agent_payload: None,
        command: FleetCommand {
            command_id: "delete".into(),
            action: FleetAction::Disband {
                fleet_id,
                expected_revision: revision(),
            },
        },
        members: p.recipients.clone(),
        interruptions: vec![],
    };
    std::fs::write(
        root.root().join("expected.json"),
        serde_json::to_vec(&p).unwrap(),
    )
    .unwrap();
    assert!(fleet::begin_close(&root, &deletion, &revision()).unwrap());
    fleet::execute_prepared(
        fleet::FleetContext::without_catalog(&root),
        &deletion.command,
        || Ok(()),
        Some(vec![]),
    )
    .unwrap();
    cut("deleted");
}

#[test]
fn fleet_workers_confirm_delivery_after_unavailable_lookup() {
    let dir = tempfile::tempdir().unwrap();
    let status = Command::new(std::env::current_exe().unwrap())
        .args(["--exact", "boundary_suites::fleet::fleet_writer_child"])
        .env("RUSTX_FLEET_CUT", "published")
        .env("RUSTX_FLEET_DEATH_ROOT", dir.path())
        .status()
        .unwrap();
    assert_eq!(status.signal(), Some(9));
    let root = ProductRoot::existing(dir.path()).unwrap();
    let post = fleet::pending(&root, 0, i64::MAX).unwrap().remove(0).1;
    crate::trace_observation("post", &post);
    let work = |index: usize| {
        let member = &post.recipients[index];
        let path = root.root().join(&member.membership_id);
        let key = post.key(member);
        let worker = format!("{:?}", std::thread::current().id());
        let lookup = || {
            let eligible = fleet::eligible(&root, &post, member).unwrap();
            let receipt =
                SqliteConversationStore::open_existing(member.conversation_id.clone(), &path)
                    .and_then(|store| store.lookup_fleet(&key, &post.text(member)));
            crate::trace_observation(
                "lookup",
                (
                    &worker,
                    &key,
                    eligible,
                    receipt.as_ref().ok().map(Option::is_some),
                ),
            );
            assert!(eligible);
            receipt
        };
        if index == 1 {
            assert!(lookup().is_err());
        }
        let store = SqliteConversationStore::open(member.conversation_id.clone(), &path).unwrap();
        assert!(lookup().unwrap().is_none());
        let accepted = deliver(&root, &post, index, false);
        let receipt = store
            .lookup_fleet(&key, &post.text(member))
            .unwrap()
            .unwrap();
        assert_eq!(accepted.message_id, receipt.message_id);
        assert_eq!(accepted.sequence, receipt.inbound_sequence);
        assert!(!accepted.retried);
        crate::trace_observation(
            "accepted",
            (&worker, &key, accepted.message_id, receipt.message_id),
        );
    };
    std::thread::scope(|scope| {
        scope.spawn(|| work(0)).join().unwrap();
        scope.spawn(|| work(1)).join().unwrap();
    });
}

#[test]
fn fleet_process_death_preserves_publication_and_exact_native_receipts() {
    for stage in [
        "before",
        "published",
        "authorized",
        "queued",
        "immediate",
        "adopted",
        "closing",
        "restart",
        "deleted",
    ] {
        let dir = tempfile::tempdir().unwrap();
        let status = Command::new(std::env::current_exe().unwrap())
            .args(["--exact", "boundary_suites::fleet::fleet_writer_child"])
            .env("RUSTX_FLEET_CUT", stage)
            .env("RUSTX_FLEET_DEATH_ROOT", dir.path())
            .status()
            .unwrap();
        assert_eq!(status.signal(), Some(9), "cut {stage}");
        let root = ProductRoot::existing(dir.path()).unwrap();
        let teams = fleet::list(&root).unwrap();
        if stage == "deleted" {
            assert_eq!(teams, []);
            assert_eq!(fleet::pending(&root, 0, i64::MAX).unwrap(), []);
            let post: BoardPost =
                serde_json::from_slice(&std::fs::read(root.root().join("expected.json")).unwrap())
                    .unwrap();
            for member in &post.recipients {
                let store = SqliteConversationStore::open_existing(
                    member.conversation_id.clone(),
                    &root.root().join(&member.membership_id),
                )
                .unwrap();
                assert!(
                    store
                        .lookup_fleet(&post.key(member), &post.text(member))
                        .unwrap()
                        .is_some()
                );
            }
            continue;
        }
        let team = &teams[0];
        let mut posts = fleet::page(&root, &team.fleet_id, None).unwrap().posts;
        if stage == "before" {
            assert_eq!(posts, []);
            continue;
        }
        assert_eq!(posts.len(), 1);
        let p = posts.remove(0);
        if stage == "closing" {
            let intent = fleet::closing(&root).unwrap().remove(0);
            assert!(fleet::eligible(&root, &p, &p.recipients[0]).is_err());
            fleet::execute_prepared(
                fleet::FleetContext::without_catalog(&root),
                &intent.command,
                || Ok(()),
                Some(vec![]),
            )
            .unwrap();
        }
        for (index, m) in p.recipients.iter().enumerate() {
            let store = SqliteConversationStore::open(
                m.conversation_id.clone(),
                &root.root().join(&m.membership_id),
            )
            .unwrap();
            let original = store.lookup_fleet(&p.key(m), &p.text(m)).unwrap();
            assert_eq!(
                original.is_some(),
                match stage {
                    "published" | "authorized" => false,
                    "queued" => index == 0,
                    _ => true,
                }
            );
            if matches!(stage, "restart" | "closing") {
                assert!(!fleet::eligible(&root, &p, m).unwrap());
                continue;
            }
            let retry = deliver(&root, &p, index, false);
            assert_eq!(retry.retried, original.is_some());
            if let Some(first) = original {
                assert_eq!(first.message_id, retry.message_id);
                assert_eq!(first.inbound_sequence, retry.sequence);
            }
        }
    }
}
