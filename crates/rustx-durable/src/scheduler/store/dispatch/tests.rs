use crate::scheduler::*;
use crate::{CanonicalStore, InboxStore, SqliteConversationStore};
use chrono::{DateTime, Duration, TimeZone, Utc};
use rustx_types::runtime::identity::{
    AttemptId, ConversationId, MessageId, SessionId, SessionNodeId,
};
use rustx_types::runtime::types::RuntimeClock;
use serde_json::{Value, json};

mod workflow;

struct Minute(i64);
impl RuntimeClock for Minute {
    fn now(&self) -> DateTime<Utc> {
        Utc.with_ymd_and_hms(2026, 10, 23, 10, 0, 0).unwrap() + Duration::minutes(self.0)
    }
}

fn binding(session_id: SessionId) -> ScheduleBinding {
    ScheduleBinding {
        session_id,
        node_id: SessionNodeId::generate(),
        conversation_id: ConversationId::generate(),
    }
}

fn context() -> ScheduleContext {
    ScheduleContext {
        binding: binding(SessionId::generate()),
        settings: json!({
            "cwd": "/original",
            "session_config": "[agent]\nagents=['reviewer']\n",
            "session_resources": {"agents": {
                "reviewer": "description='Review'\ninstructions='Review changes'\nskills=[]\n"
            }}
        }),
        workspace_id: Some(uuid::Uuid::now_v7().to_string()),
    }
}

fn create(key: &str, target: SessionTarget) -> ScheduleCommand {
    ScheduleCommand {
        command_id: key.into(),
        mutation: ScheduleMutation::Create(ScheduleCreate {
            title: "Review".into(),
            rrule: "DTSTART:20261023T100100Z\nRRULE:FREQ=MINUTELY".into(),
            target,
            prompt: Some("Check the results".into()),
            workflow_id: None,
            workflow_arguments: None,
        }),
    }
}

fn edit(key: &str, value: &ScheduleValue, mut patch: Value) -> ScheduleCommand {
    patch["id"] = json!(value.id);
    patch["revision"] = json!(value.revision);
    if patch.get("action").is_none() {
        patch["action"] = json!("update");
    }
    ScheduleCommand {
        command_id: key.into(),
        mutation: ScheduleMutation::Edit(serde_json::from_value(patch).unwrap()),
    }
}

fn applied(result: ScheduleCommandResult) -> ScheduleValue {
    let ScheduleCommandResult::Applied { receipt } = result else {
        panic!("{result:?}");
    };
    *receipt
}

#[test]
fn fixed_targets_page_distinct_sessions_across_definitions_and_dispatches() {
    let dir = tempfile::tempdir().unwrap();
    let store = SchedulerStore::open(&dir.path().join("scheduler.sqlite3")).unwrap();
    let run = |source: &ScheduleContext, command: ScheduleCommand| {
        applied(
            store
                .command(
                    source,
                    &command,
                    &Minute(0),
                    &ScheduleCommandAuthority::RuntimeControl,
                    None,
                    None,
                )
                .unwrap(),
        )
    };
    let shared = context();
    let missing = context();
    let paused = context();
    run(&shared, create("first", SessionTarget::ThisSession));
    run(&shared, create("second", SessionTarget::ThisSession));
    run(&missing, create("missing", SessionTarget::ThisSession));
    let value = run(&paused, create("paused", SessionTarget::ThisSession));
    run(&paused, edit("pause", &value, json!({"active":false})));
    run(&shared, create("new", SessionTarget::New));
    assert!(
        store
            .target_deleted(&missing.binding.session_id, Minute(0).now())
            .unwrap()
    );

    let mut expected = vec![shared.binding.session_id, paused.binding.session_id];
    for _ in 0..3 {
        let claim = store.claim_due(Minute(1).now(), || false).unwrap().unwrap();
        if claim.target == ScheduleTarget::New {
            expected.push(claim.target_session_id);
        }
    }
    assert_eq!(expected.len(), 3);
    expected.sort_by(|a, b| a.as_str().cmp(b.as_str()));
    assert_eq!(store.fixed_targets("", 0).unwrap(), [] as [SessionId; 0]);
    let first = store.fixed_targets("", 2).unwrap();
    assert_eq!(first, expected[..2]);
    let second = store.fixed_targets(first[1].as_str(), 2).unwrap();
    assert_eq!(second, expected[2..]);
    assert_eq!(
        store.fixed_targets(second[0].as_str(), 2).unwrap(),
        [] as [SessionId; 0]
    );
}

#[test]
fn invalid_input_and_retried_sibling_creates_leave_two_human_request_receipts() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("scheduler.sqlite3");
    let source = context();
    let authority = ScheduleCommandAuthority::HumanRequest {
        message_id: MessageId::new("request"),
        original_attempt_id: AttemptId::new("original"),
    };
    let run = |store: &SchedulerStore, command: &ScheduleCommand, minute| {
        store
            .command(&source, command, &Minute(minute), &authority, None, None)
            .unwrap()
    };
    let first = create("child-1", SessionTarget::NewOnce);
    let second = create("child-2", SessionTarget::NewOnce);
    let store = SchedulerStore::open(&path).unwrap();
    let mut invalid = first.clone();
    let ScheduleMutation::Create(input) = &mut invalid.mutation else {
        unreachable!();
    };
    input.rrule = "invalid".into();
    assert!(matches!(
        run(&store, &invalid, 0),
        ScheduleCommandResult::Invalid { .. }
    ));
    let a = applied(run(&store, &first, 0));
    let b = applied(run(&store, &second, 0));
    assert_ne!(a.id, b.id);
    assert_ne!(a.target, b.target);
    assert_eq!(applied(run(&store, &first, 1)), a);
    drop(store);

    let store = SchedulerStore::open(&path).unwrap();
    assert_eq!(applied(run(&store, &first, 5)), a);
    let page = store.list(None, 0, 10, None, None).unwrap();
    assert_eq!(page.total, 2);
    assert!(page.items.contains(&a) && page.items.contains(&b));
    let receipts: u64 = store
        .lock()
        .unwrap()
        .query_row("SELECT count(*) FROM commands", [], |r| r.get(0))
        .unwrap();
    assert_eq!(receipts, 2);
}

#[test]
fn frozen_prompt_survives_edit_reopen_and_delivery() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("scheduler.sqlite3");
    let source = context();
    let run = |command: &ScheduleCommand| {
        applied(
            SchedulerStore::open(&path)
                .unwrap()
                .command(
                    &source,
                    command,
                    &Minute(0),
                    &ScheduleCommandAuthority::RuntimeControl,
                    None,
                    None,
                )
                .unwrap(),
        )
    };
    let mut command = create("create", SessionTarget::ThisSession);
    let ScheduleMutation::Create(input) = &mut command.mutation else {
        unreachable!()
    };
    input.prompt = Some("a".repeat(16385));
    let first = run(&command);
    assert!(first.prompt.is_none());
    let file = dir.path().join("task.txt");
    std::fs::write(&file, "😃".repeat(20000)).unwrap();
    let text = std::fs::read_to_string(&file).unwrap() + "Énd";
    let updated = run(&edit("update", &first, json!({"prompt":text})));
    std::fs::write(&file, "replacement").unwrap();
    let reference = updated.prompt_ref.as_ref().unwrap();
    assert_eq!(reference.bytes, text.len() as u64);
    assert_eq!(reference.blake3, blake3::hash(text.as_bytes()).to_string());
    assert_eq!(run(&command), first);
    let store = SchedulerStore::open(&path).unwrap();
    assert_eq!(store.get(&first.id).unwrap().unwrap(), updated);
    assert_eq!(
        store.prompt_page(&first.id, first.revision, 0).unwrap(),
        None
    );
    let page = |ordinal| store.prompt_page(&updated.id, updated.revision, ordinal);
    let head = page(0).unwrap().unwrap();
    assert_eq!(head.len(), 64 * 1024);
    assert_eq!([head, page(1).unwrap().unwrap()].concat(), text.as_bytes());
    assert!(page(2).is_err());
    assert_eq!(
        store.list(None, 0, 1, None, Some("😃énd")).unwrap().items,
        std::slice::from_ref(&updated)
    );
    let claim = store.claim_due(Minute(1).now(), || false).unwrap().unwrap();
    drop(store);
    let store = SchedulerStore::open(&path).unwrap();
    assert_eq!(
        store.dispatches("", 1).unwrap(),
        vec![(claim.clone(), None)]
    );
    let target = SqliteConversationStore::open(
        source.binding.conversation_id.clone(),
        &dir.path().join("target.sqlite3"),
    )
    .unwrap();
    let ScheduleAdmission::Admitted { inbound, .. } = target
        .admit_scheduled_target(&source.binding, &claim, &Minute(1))
        .unwrap()
    else {
        panic!()
    };
    assert!(
        matches!(inbound.message.content.as_slice(), [rustx_types::message::types::UserContentBlock::Text(block)] if block.text == text)
    );
    rusqlite::Connection::open(&path)
        .unwrap()
        .execute(
            "UPDATE scheduler_pages SET body=zeroblob(length(body)) WHERE digest=?1 AND ordinal=1",
            [&reference.blake3],
        )
        .unwrap();
    assert!(matches!(
        store.dispatches("", 1),
        Err(SchedulerStoreError::CorruptContent)
    ));
}

#[test]
fn edits_require_revision_and_cannot_cross_product_roots() {
    let dir = tempfile::tempdir().unwrap();
    let owner = SchedulerStore::open(&dir.path().join("owner.sqlite3")).unwrap();
    let other = SchedulerStore::open(&dir.path().join("other.sqlite3")).unwrap();
    let run = |store: &SchedulerStore, command: &ScheduleCommand| {
        let authority = ScheduleCommandAuthority::RuntimeControl;
        store
            .command(&context(), command, &Minute(0), &authority, None, None)
            .unwrap()
    };
    let original = applied(run(&owner, &create("create", SessionTarget::ThisSession)));
    let rename = edit("rename", &original, json!({"title":"Updated"}));
    let mut missing = serde_json::to_value(&rename).unwrap();
    let mutation = missing["mutation"].as_object_mut().unwrap();
    assert_eq!(mutation.remove("revision"), Some(json!(original.revision)));
    assert!(serde_json::from_value::<ScheduleCommand>(missing).is_err());
    assert!(other.get(&original.id).unwrap().is_none());
    assert_eq!(run(&other, &rename), ScheduleCommandResult::NotFound);
    assert_eq!(owner.get(&original.id).unwrap().unwrap(), original);
    let updated = applied(run(&owner, &rename));
    assert_eq!(updated.title, "Updated");
    assert_eq!(updated.target, original.target);
    assert_eq!(updated.revision, original.revision + 1);
}

#[test]
fn pause_and_delete_fence_unclaimed_work_but_preserve_one_claimed_delivery() {
    for patch in [json!({"active":false}), json!({"action":"delete"})] {
        for claim_first in [false, true] {
            let dir = tempfile::tempdir().unwrap();
            let path = dir.path().join("scheduler.sqlite3");
            let driver = SchedulerStore::open(&path).unwrap();
            let editor = SchedulerStore::open(&path).unwrap();
            let source = context();
            let target =
                SqliteConversationStore::in_memory(source.binding.conversation_id.clone()).unwrap();
            let authority = ScheduleCommandAuthority::RuntimeControl;
            let create = create("create", SessionTarget::ThisSession);
            let original = applied(
                driver
                    .command(&source, &create, &Minute(0), &authority, None, None)
                    .unwrap(),
            );
            let manager = context();
            let change = |value: &ScheduleValue| {
                let command = edit("control", value, patch.clone());
                editor
                    .command(&manager, &command, &Minute(1), &authority, None, None)
                    .unwrap()
            };
            let pending = edit("control", &original, patch.clone());
            assert!(matches!(
                editor
                    .prepare(&manager.binding, &pending, &authority)
                    .unwrap(),
                SchedulePreparation::Ready
            ));
            let frozen = claim_first.then(|| {
                driver
                    .claim_due(Minute(1).now(), || false)
                    .unwrap()
                    .unwrap()
            });
            let current = editor.get(&original.id).unwrap().unwrap();
            if claim_first {
                assert_eq!(
                    change(&original),
                    ScheduleCommandResult::Conflict {
                        current: Box::new(current.clone())
                    }
                );
            }
            let result = change(&current);
            if patch.get("action").is_some() {
                assert_eq!(
                    result,
                    ScheduleCommandResult::Deleted {
                        id: original.id.clone()
                    }
                );
            } else {
                assert_eq!(applied(result).status, ScheduleStatus::Paused);
            }
            drop(editor);
            drop(driver);
            let reopened = SchedulerStore::open(&path).unwrap();
            assert!(
                reopened
                    .claim_due(Minute(5).now(), || false)
                    .unwrap()
                    .is_none()
            );
            let rows = reopened.dispatches("", 10).unwrap();
            assert_eq!(rows.len(), usize::from(claim_first));
            for (claim, receipt) in rows {
                assert_eq!(Some(&claim), frozen.as_ref());
                assert!(receipt.is_none());
                let ScheduleAdmission::Admitted { receipt, .. } = target
                    .admit_scheduled_target(&source.binding, &claim, &Minute(5))
                    .unwrap()
                else {
                    panic!("expected one scheduled input");
                };
                reopened.acknowledge(&receipt, Minute(6).now()).unwrap();
            }
            assert_eq!(
                target.load_pending().unwrap().len(),
                usize::from(claim_first)
            );
            let saved = reopened.get(&original.id).unwrap();
            if patch.get("action").is_some() {
                assert!(saved.is_none());
            } else {
                let saved = saved.unwrap();
                assert_eq!(saved.status, ScheduleStatus::Paused);
                assert_eq!(saved.last_delivery.is_some(), claim_first);
            }
        }
    }
}
