use super::*;
use crate::sqlite::tree::{BranchCommit, TreeHead, TreeUpdate};
use rustx_identity::{SessionId, SessionNodeId};
use std::{os::unix::process::ExitStatusExt, path::Path, process::Command};

const POINT: &str = "RUSTX_TEST_BRANCH_CRASH";

thread_local! {
    static IN_BRANCH: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

pub(in crate::sqlite) fn checkpoint(point: &str) {
    if point == "child" {
        IN_BRANCH.set(true);
    }
    if IN_BRANCH.get() && std::env::var(POINT).as_deref() == Ok(point) {
        Command::new("kill")
            .arg("-KILL")
            .arg(std::process::id().to_string())
            .status()
            .unwrap();
        panic!("SIGKILL failed");
    }
    if point == "after" {
        IN_BRANCH.set(false);
    }
}

fn parent(path: &Path) -> Session {
    Session::open_existing(
        ConversationId::new("conv_019514b7-7777-7777-8777-777777777777"),
        path,
    )
    .unwrap()
}

fn session_id() -> SessionId {
    SessionId::new("ses_019514b7-7777-7777-8777-777777777777")
}

fn node(revision: u64) -> SessionNodeId {
    SessionNodeId::new(format!("node_019514b7-7777-7777-8777-{revision:012}"))
}

fn update(revision: u64, conversation: &ConversationId) -> TreeUpdate {
    let id = node(revision);
    let body = serde_json::json!({"id": id,"conversation_id": conversation});
    TreeUpdate::new(
        session_id(),
        TreeHead {
            revision,
            ownership_generation: revision,
            active: id.clone(),
            selected_at: Utc::now(),
        },
        [(&id, &body)],
    )
    .unwrap()
}

fn submit(path: &Path, text: &str) -> Result<crate::AcceptedInbound, StoreError> {
    let source = parent(path);
    let cut = source.observation_read_cut().unwrap();
    let anchor = source
        .read_branch_anchor(cut.surface_revision, user_message("m2", "two").id(), false)
        .unwrap();
    let mut input = draft(text);
    input.correlation = Some("edit".into());
    let child = ConversationId::generate();
    Session::commit_branch(
        path,
        &child,
        &anchor,
        BranchCommit::Publish {
            update: update(2, &child),
            input: Some(Box::new(input)),
        },
    )
    .map(Option::unwrap)
}

fn verify(
    path: &Path,
    expected: i64,
) -> Option<(ConversationId, MessageId, crate::inbound::InboundSequence)> {
    let db = rusqlite::Connection::open(path).unwrap();
    for query in [
        "SELECT count(*) FROM conversations WHERE parent_id IS NOT NULL",
        "SELECT count(*) FROM session_records WHERE kind='branch_operation'",
        "SELECT count(*) FROM submissions WHERE correlation='edit'",
        "SELECT count(*) FROM submissions s JOIN conversations c ON s.conversation_id=c.id
         WHERE s.status='queued' AND s.channel='inbound' AND s.inbound_sequence=1
         AND s.record LIKE '%edited%' AND c.record->>'$.pending_count'=1",
    ] {
        assert_eq!(
            db.query_row(query, [], |r| r.get::<_, i64>(0)).unwrap(),
            expected,
            "{query}"
        );
    }
    drop(db);
    let source = parent(path);
    let cut = source.observation_read_cut().unwrap();
    for (id, retained) in [("m1", 0), ("m2", 1)] {
        assert_eq!(
            source
                .read_branch_anchor(cut.surface_revision, user_message(id, "").id(), false)
                .unwrap()
                .retained,
            retained
        );
    }
    let receipt = source.branch_child("edit").unwrap();
    assert_eq!(receipt.is_some(), expected == 1);
    let tree = SessionReader::read_tree::<serde_json::Value>(path, &session_id()).unwrap();
    let revision = 1 + u64::try_from(expected).unwrap();
    assert_eq!(tree.head.revision, revision);
    assert_eq!(tree.head.ownership_generation, revision);
    assert_eq!(tree.head.active, node(revision));
    assert_eq!(tree.nodes.len(), usize::try_from(revision).unwrap());
    let selected = tree
        .nodes
        .iter()
        .find(|body| body["id"] == tree.head.active.as_str())
        .unwrap();
    let active = receipt
        .as_ref()
        .map_or("conv_019514b7-7777-7777-8777-777777777777", |r| {
            r.0.as_str()
        });
    assert_eq!(selected["conversation_id"], active);
    receipt
}

#[test]
fn branch_survives_sigkill() {
    if std::env::var_os(POINT).is_some() {
        submit(Path::new("store.sqlite"), "edited").unwrap();
        panic!("missed kill point");
    }
    for point in ["child", "input", "before", "after"] {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("store.sqlite");
        let id = ConversationId::new("conv_019514b7-7777-7777-8777-777777777777");
        let store = Session::open(id.clone(), &path).unwrap();
        store
            .initialize(&[user_message("m1", "one"), user_message("m2", "two")])
            .unwrap();
        store.publish_tree(update(1, &id), None).unwrap();
        drop(store);
        let status = Command::new(std::env::current_exe().unwrap())
            .arg("branch_survives_sigkill")
            .current_dir(dir.path())
            .env(POINT, point)
            .status()
            .unwrap();
        assert_eq!(status.signal(), Some(9), "{point}");
        let committed = i64::from(point == "after");
        let original = verify(&path, committed);
        assert_eq!(verify(&path, committed), original);
        let results = {
            let start = std::sync::Barrier::new(2);
            let run = || {
                start.wait();
                submit(&path, "edited")
            };
            std::thread::scope(|workers| {
                let other = workers.spawn(run);
                [run(), other.join().unwrap()]
            })
        };
        let receipt = verify(&path, 1).unwrap();
        assert_eq!(
            results.iter().filter(|r| r.is_ok()).count(),
            1 - usize::try_from(committed).unwrap()
        );
        for result in results {
            match result {
                Ok(value) => assert_eq!(
                    (value.message_id, value.sequence),
                    (receipt.1.clone(), receipt.2)
                ),
                Err(StoreError::CorrelationConflict { .. }) => {
                    assert_eq!(verify(&path, 1).unwrap(), receipt);
                }
                Err(e) => panic!("{e:?}"),
            }
        }
        if let Some(previous) = original {
            assert_eq!(previous, receipt);
        }
        assert!(matches!(
            submit(&path, "changed"),
            Err(StoreError::CorrelationConflict { .. })
        ));
        assert_eq!(verify(&path, 1).unwrap(), receipt);
    }
}
