use super::super::{
    Closing, ConversationId, FleetAction, FleetCommand, FleetOutcome, SessionId, begin_close,
    execute, execute_prepared, list,
};
use super::*;
use serde_json::{Value, json};
use std::sync::Barrier;

fn command(root: &ProductRoot, action: FleetAction) -> FleetOutcome {
    let command = FleetCommand {
        command_id: uuid::Uuid::now_v7().to_string(),
        action,
    };
    if matches!(
        command.action,
        FleetAction::Stop { .. } | FleetAction::Remove { .. }
    ) {
        let team = list(root).unwrap().remove(0);
        let close = Closing {
            agent_payload: None,
            command,
            members: team.members,
            interruptions: vec![],
        };
        assert!(begin_close(root, &close, &team.revision).unwrap());
        return execute_prepared(
            crate::local_runtime::fleet::FleetContext::without_catalog(root),
            &close.command,
            || Ok(()),
            Some(vec![]),
        )
        .unwrap();
    }
    execute(
        crate::local_runtime::fleet::FleetContext::without_catalog(root),
        &command,
        || Ok(()),
    )
    .unwrap()
}

struct Team {
    _dir: tempfile::TempDir,
    root: ProductRoot,
    fleet: String,
    members: Vec<FleetAuthority>,
}

impl Team {
    fn new() -> Self {
        let dir = tempfile::tempdir().unwrap();
        let root = ProductRoot::create(dir.path()).unwrap();
        let fleet = command(
            &root,
            FleetAction::Create {
                name: "team".into(),
                max_active_members: 3,
            },
        )
        .fleet_id;
        let mut team = Self {
            _dir: dir,
            root,
            fleet,
            members: vec![],
        };
        for _ in 0..3 {
            let membership = command(
                &team.root,
                FleetAction::Join {
                    fleet_id: team.fleet.clone(),
                    session_id: SessionId::generate(),
                    conversation_id: ConversationId::generate(),
                },
            )
            .membership_id
            .unwrap();
            team.members.push(FleetAuthority {
                fleet: team.fleet.clone(),
                membership,
                run: String::new(),
            });
        }
        team.start();
        team
    }
    fn revision(&self) -> String {
        list(&self.root).unwrap().remove(0).revision
    }
    fn start(&mut self) {
        let run = command(
            &self.root,
            FleetAction::Start {
                fleet_id: self.fleet.clone(),
                expected_revision: self.revision(),
            },
        )
        .run_id
        .unwrap();
        for member in &mut self.members {
            member.run.clone_from(&run);
        }
    }
    fn stop(&self) {
        command(
            &self.root,
            FleetAction::Stop {
                fleet_id: self.fleet.clone(),
                expected_revision: self.revision(),
                interrupt: false,
            },
        );
    }
    fn edge(&self, from: usize, to: usize, enabled: bool) {
        command(
            &self.root,
            FleetAction::SetEdge {
                fleet_id: self.fleet.clone(),
                expected_revision: self.revision(),
                source: self.members[from].membership.clone(),
                target: self.members[to].membership.clone(),
                enabled,
            },
        );
    }
    fn remove(&self, i: usize) {
        command(
            &self.root,
            FleetAction::Remove {
                fleet_id: self.fleet.clone(),
                expected_revision: self.revision(),
                membership_id: self.members[i].membership.clone(),
            },
        );
    }
    fn call(&self, member: Option<usize>, args: Value) -> Result<FleetTaskResult, String> {
        request(
            &self.root,
            &self.fleet,
            member.map(|i| &self.members[i]),
            serde_json::from_value(args).unwrap(),
        )
        .map_err(Into::into)
    }
    fn task(&self, member: Option<usize>, args: Value) -> FleetTask {
        let FleetTaskResult::Task { task } = self.call(member, args).unwrap() else {
            panic!("unexpected conflict")
        };
        task
    }
    fn create(&self) -> FleetTask {
        self.task(
            Some(0),
            json!({"kind":"create","title":"plan","operation_id":uuid::Uuid::now_v7().to_string()}),
        )
    }
    fn inspect(&self, task: &FleetTask) -> FleetTask {
        self.task(None, json!({"kind":"inspect","task_id":task.task_id}))
    }
    fn assign(&self, i: usize) -> Value {
        json!({"kind":"assign","membership_id":self.members[i].membership})
    }
}

fn change(task: &FleetTask, mut args: Value) -> Value {
    args["task_id"] = json!(task.task_id);
    args["expected_revision"] = json!(task.revision);
    args["operation_id"] = json!(uuid::Uuid::now_v7().to_string());
    args
}

fn race<T: Send, U>(a: impl FnOnce() -> T + Send, b: impl FnOnce() -> U) -> (T, U) {
    let barrier = Barrier::new(2);
    std::thread::scope(|scope| {
        let thread = scope.spawn(|| {
            barrier.wait();
            a()
        });
        barrier.wait();
        let second = b();
        (thread.join().unwrap(), second)
    })
}

#[test]
fn one_writer_per_revision_returns_winner_to_loser() {
    let team = Team::new();
    team.edge(0, 1, true);
    for (member, other) in [
        (Some(1), json!({"kind":"claim"})),
        (Some(0), team.assign(1)),
        (
            None,
            json!({"kind":"edit","title":"review","description":"new"}),
        ),
        (None, json!({"kind":"release"})),
    ] {
        let mut task = team.create();
        let mut first = json!({"kind":"claim"});
        if other["kind"] == "release" {
            task = team.task(Some(2), change(&task, first));
            first = json!({"kind":"complete"});
        }
        let a = change(&task, first);
        let b = change(&task, other);
        let (left, right) = race(
            || team.call(Some(2), a.clone()).unwrap(),
            || team.call(member, b.clone()).unwrap(),
        );
        let current = team.inspect(&task);
        assert_eq!(current.revision, task.revision + 1);
        assert!(current.updated_at > task.updated_at);
        let winner = FleetTaskResult::Task {
            task: current.clone(),
        };
        let loser = FleetTaskResult::Conflict { task: current };
        assert!((left == winner && right == loser) || (right == winner && left == loser));
        assert_eq!(team.call(Some(2), a).unwrap(), left);
        assert_eq!(team.call(member, b).unwrap(), right);
    }
}

#[test]
fn assignment_serializes_with_edge_revocation_and_departure() {
    for remove in [false, true] {
        let team = Team::new();
        team.edge(0, 1, true);
        let task = team.create();
        let (result, ()) = race(
            || team.call(Some(0), change(&task, team.assign(1))),
            || {
                if remove {
                    team.remove(1);
                } else {
                    team.edge(0, 1, false);
                }
            },
        );
        let current = team.inspect(&task);
        match result {
            Ok(FleetTaskResult::Task { task: assigned }) => {
                assert_eq!(
                    assigned.assignee.as_ref(),
                    Some(&team.members[1].membership)
                );
                if remove {
                    assert_eq!(current.revision, 3);
                    assert_eq!(current.assignee, None);
                    assert_eq!(current.status, FleetTaskStatus::Pending);
                } else {
                    assert_eq!(current, assigned);
                }
            }
            Err(reason) => {
                assert!(
                    reason == "Fleet task target unavailable"
                        || (remove && reason == "Fleet authority expired")
                );
                assert_eq!(current, task);
            }
            _ => panic!("unexpected assignment conflict"),
        }
        let another = team.create();
        assert!(
            team.call(Some(0), change(&another, team.assign(1)))
                .is_err()
        );
    }
}

#[test]
fn completion_racing_departure_preserves_only_finished_attribution() {
    let team = Team::new();
    let task = team.task(Some(1), change(&team.create(), json!({"kind":"claim"})));
    let complete = change(&task, json!({"kind":"complete"}));
    let (result, ()) = race(|| team.call(Some(1), complete.clone()), || team.remove(1));
    let current = team.inspect(&task);
    assert_eq!(current.revision, 3);
    if let Err(reason) = result {
        assert_eq!(reason, "Fleet authority expired");
        assert_eq!(current.status, FleetTaskStatus::Pending);
        assert_eq!(current.assignee, None);
        team.task(Some(2), change(&current, json!({"kind":"claim"})));
    } else {
        assert_eq!(current.status, FleetTaskStatus::Completed);
        assert_eq!(current.assignee, task.assignee);
    }
    assert!(team.call(Some(1), complete).is_err());
}

#[test]
fn creator_assignee_and_unrelated_member_have_distinct_rights() {
    let team = Team::new();
    team.edge(1, 0, true);
    team.edge(0, 2, true);
    team.edge(2, 1, true);
    let task = team.create();
    let edit = json!({"kind":"edit","title":"new","description":"details"});
    let mut forged = change(&task, edit.clone());
    forged["assignee"] = json!(team.members[1].membership);
    assert!(serde_json::from_value::<FleetTaskRequest>(forged).is_err());
    assert!(team.call(Some(0), change(&task, team.assign(1))).is_err());
    assert!(
        team.call(None, change(&task, json!({"kind":"claim"})))
            .is_err()
    );
    assert!(
        team.call(
            None,
            change(&task, json!({"kind":"assign","membership_id":"user"}))
        )
        .is_err()
    );
    for action in [
        edit.clone(),
        json!({"kind":"cancel"}),
        json!({"kind":"complete"}),
        json!({"kind":"release"}),
    ] {
        assert!(team.call(Some(1), change(&task, action)).is_err());
    }
    let task = team.task(Some(0), change(&task, edit.clone()));
    assert_eq!(task.title, "new");
    let assigned = team.task(Some(0), change(&task, team.assign(2)));
    for actor in [Some(0), Some(1), Some(2)] {
        for action in [edit.clone(), team.assign(1), json!({"kind":"claim"})] {
            assert!(team.call(actor, change(&assigned, action)).is_err());
        }
        if actor != Some(2) {
            for action in [
                json!({"kind":"cancel"}),
                json!({"kind":"complete"}),
                json!({"kind":"release"}),
                json!({"kind":"progress","progress":"test"}),
            ] {
                assert!(team.call(actor, change(&assigned, action)).is_err());
            }
        }
    }
    let edited = team.task(None, change(&assigned, edit));
    let released = team.task(Some(2), change(&edited, json!({"kind":"release"})));
    let cancelled = team.task(Some(0), change(&released, json!({"kind":"cancel"})));
    assert_eq!(cancelled.status, FleetTaskStatus::Cancelled);
    assert!(team.call(None, change(&cancelled, team.assign(0))).is_err());
}

#[test]
fn progress_survives_stop_user_overrides_departure_and_terminal_history() {
    let mut team = Team::new();
    let mut task = team.task(Some(1), change(&team.create(), json!({"kind":"claim"})));
    assert_eq!(task.progress, None);
    for report in ["started", "latest"] {
        let args = change(&task, json!({"kind":"progress","progress":report}));
        assert!(team.call(None, args.clone()).is_err());
        let next = team.task(Some(1), args);
        assert_eq!(next.status, FleetTaskStatus::InProgress);
        assert_eq!(next.revision, task.revision + 1);
        assert!(next.updated_at > task.updated_at);
        task = next;
    }
    assert!(
        team.call(
            Some(1),
            change(
                &task,
                json!({"kind":"progress","progress":"x".repeat(4097)})
            )
        )
        .is_err()
    );
    let old = team.members[1].clone();
    team.stop();
    assert_eq!(team.inspect(&task), task);
    assert!(team.call(Some(1), json!({"kind":"list"})).is_err());
    let assigned = team.task(None, change(&task, team.assign(2)));
    let released = team.task(None, change(&assigned, json!({"kind":"release"})));
    let assigned = team.task(None, change(&released, team.assign(1)));
    let other = team.task(
        None,
        change(
            &team.task(
                None,
                json!({"kind":"create","title":"other","operation_id":"other"}),
            ),
            team.assign(1),
        ),
    );
    let done = team.task(None, change(&other, json!({"kind":"complete"})));
    team.start();
    assert!(
        request(
            &team.root,
            &team.fleet,
            Some(&old),
            FleetTaskRequest::List { after: None }
        )
        .is_err()
    );
    assert_eq!(team.inspect(&assigned), assigned);
    team.remove(1);
    assert_eq!(team.inspect(&done), done);
    let pending = team.inspect(&assigned);
    assert_eq!(pending.revision, assigned.revision + 1);
    assert!(pending.updated_at > assigned.updated_at);
    assert_eq!(pending.assignee, None);
    let claimed = team.task(Some(2), change(&pending, json!({"kind":"claim"})));
    assert_eq!(
        team.call(None, change(&assigned, json!({"kind":"complete"})))
            .unwrap(),
        FleetTaskResult::Conflict {
            task: claimed.clone()
        }
    );
    let cancelled = team.task(Some(2), change(&claimed, json!({"kind":"cancel"})));
    assert_eq!(cancelled.progress.as_deref(), Some("latest"));
    assert_eq!(cancelled.assignee, claimed.assignee);
    assert_eq!(
        team.task(
            Some(0),
            json!({"kind":"inspect","task_id":cancelled.task_id})
        ),
        cancelled
    );
    assert_eq!(super::super::board::head(&team.root).unwrap(), 0);
}

#[test]
fn only_a_stored_task_rejection_settles_an_operation() {
    let team = Team::new();
    let submit = |fleet: &str| {
        request(
            &team.root,
            fleet,
            None,
            serde_json::from_value(json!({
                "kind":"create", "operation_id":"invalid-title", "title":""
            }))
            .unwrap(),
        )
    };
    assert!(matches!(submit("missing"), Err(TaskError::Unconfirmed(_))));
    for _ in 0..2 {
        assert!(matches!(submit(&team.fleet), Err(TaskError::Rejected(_))));
    }
}

#[test]
fn receipts_follow_original_membership_and_replay_before_revision_checks() {
    let mut team = Team::new();
    let create = json!({"kind":"create","operation_id":"stable","title":"plan"});
    let (a, b) = race(
        || team.task(Some(0), create.clone()),
        || team.task(Some(0), create.clone()),
    );
    assert_eq!(a, b);
    let claim = change(&a, json!({"kind":"claim"}));
    let assigned = team.task(Some(0), claim.clone());
    let released = team.task(None, change(&assigned, json!({"kind":"release"})));
    assert_eq!(team.task(Some(0), claim.clone()), assigned);
    assert_eq!(team.task(Some(0), create.clone()), a);
    assert_eq!(team.inspect(&a), released);
    assert_eq!(
        team.call(Some(1), json!({"kind":"list"})).unwrap(),
        FleetTaskResult::List {
            tasks: vec![released.clone()],
            next_after: None
        }
    );
    assert_ne!(team.task(Some(1), create.clone()).task_id, a.task_id);
    assert!(
        team.call(
            Some(0),
            json!({"kind":"create","operation_id":"stable","title":"changed"})
        )
        .is_err()
    );
    let original = list(&team.root)
        .unwrap()
        .remove(0)
        .members
        .into_iter()
        .find(|m| m.membership_id == team.members[0].membership)
        .unwrap();
    team.remove(0);
    assert!(team.call(Some(0), claim).is_err());
    team.members[0].membership = command(
        &team.root,
        FleetAction::Join {
            fleet_id: team.fleet.clone(),
            session_id: original.session_id,
            conversation_id: original.conversation_id,
        },
    )
    .membership_id
    .unwrap();
    assert!(
        team.call(Some(0), change(&released, json!({"kind":"cancel"})))
            .is_err()
    );
    assert_ne!(team.task(Some(0), create).task_id, a.task_id);
}

#[test]
fn fleet_scope_applies_to_grants_targets_snapshots_and_pages() {
    let team = Team::new();
    let first = team.create();
    for _ in 0..12 {
        team.create();
    }
    let FleetTaskResult::List { tasks, next_after } =
        team.call(None, json!({"kind":"list"})).unwrap()
    else {
        panic!()
    };
    assert_eq!(tasks.len(), 12);
    let FleetTaskResult::List {
        tasks: rest,
        next_after: end,
    } = team
        .call(Some(1), json!({"kind":"list","after":next_after.unwrap()}))
        .unwrap()
    else {
        panic!()
    };
    assert_eq!(rest.len(), 1);
    assert!(!tasks.contains(&rest[0]));
    assert!(end.is_none());
    let other = command(
        &team.root,
        FleetAction::Create {
            name: "other".into(),
            max_active_members: 1,
        },
    )
    .fleet_id;
    let outsider = command(
        &team.root,
        FleetAction::Join {
            fleet_id: other.clone(),
            session_id: SessionId::generate(),
            conversation_id: ConversationId::generate(),
        },
    )
    .membership_id
    .unwrap();
    assert!(
        team.call(
            None,
            change(&first, json!({"kind":"assign","membership_id":outsider}))
        )
        .is_err()
    );
    assert!(
        request(
            &team.root,
            &other,
            None,
            FleetTaskRequest::Inspect {
                task_id: first.task_id
            }
        )
        .is_err()
    );
    assert!(
        request(
            &team.root,
            &other,
            Some(&team.members[0]),
            FleetTaskRequest::List { after: None }
        )
        .is_err()
    );
}
