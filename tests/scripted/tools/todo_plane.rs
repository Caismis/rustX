use super::super::{common, support::todo::TodoPlane};
use rustx::runtime::identity::{AttemptId, MessageId, ToolId};
use rustx_transcript::message::types::{ContentBlockIndex, MessageBlock, ToolCallOccurrenceRef};
use rustx_transcript::runtime::types::CancellationReason;
use rustx_transcript::tools::types::{
    ToolCancellationPhase, ToolExecutionPolicy, ToolExecutionStatus, ToolInvocationId, ToolOrigin,
    ToolResultContent,
};
use serde_json::json;
use {
    rustx::tools::todo::{ConversationTodoList, TodoMutationError},
    rustx_transcript::tools::todo::{
        TODO_TOOL_ID, TodoRebuildError, TodoSnapshot, TodoSnapshotError, TodoStatus, TodoTask,
        last_snapshot, published_snapshot,
    },
};

#[test]
fn todo_write_accepts_only_a_complete_list_of_content_and_status() {
    let definition = rustx::tools::native::todo_tool_definition();
    assert_eq!(definition.name, "todo_write");
    assert_eq!(definition.id.as_str(), TODO_TOOL_ID);
    assert_eq!(definition.origin, ToolOrigin::Builtin);
    assert_eq!(
        definition.execution_policy,
        ToolExecutionPolicy::ForegroundOnly
    );
    let schema = &definition.input_schema;
    assert_eq!(schema["required"], json!(["todos"]));
    assert_eq!(schema["properties"].as_object().unwrap().len(), 1);
    for arguments in [
        json!({"action":"create", "subject":"Old"}),
        json!({"todos":[], "action":"clear"}),
        json!({"todos":[{"content":"Task"}]}),
        json!({"todos":[{"content":"Task", "status":"deleted"}]}),
        json!({"todos":[{"content":"Task", "status":"pending", "id":1}]}),
    ] {
        assert!(
            rustx_tool_schema::schema::validate_business_arguments(schema, &arguments).is_err()
        );
    }
}

#[tokio::test]
async fn writes_replace_in_order_and_only_counts_reach_the_model() {
    let mut plane = TodoPlane::open();
    let result = plane
        .run(json!({"todos":[
            {"content":"  Parse  ","status":"in_progress"},
            {"content":"Test","status":"in_progress"},
            {"content":"Document","status":"pending"},
            {"content":"Plan","status":"completed"}
        ]}))
        .await;
    assert_eq!(result.status, ToolExecutionStatus::Success);
    assert_eq!(
        result.model_facing_projection().as_text(),
        "1 pending, 2 in progress, 1 completed"
    );
    assert_eq!(result.todo_effects.len(), 1);
    let effect = &result.todo_effects[0];
    assert!(effect.child.is_none());
    assert_eq!(
        serde_json::to_value(&effect.snapshot).unwrap(),
        json!({
            "todos":[
                {"content":"Parse","status":"in_progress"},
                {"content":"Test","status":"in_progress"},
                {"content":"Document","status":"pending"},
                {"content":"Plan","status":"completed"}
            ],
            "counts":{"pending":1,"inProgress":2,"completed":1}
        })
    );
    let status = effect.snapshot.status_presentation();
    assert_eq!(status.current.unwrap().content, "Parse");
    assert_eq!(status.tasks[0].content, "Test");
    assert_eq!(status.tasks[1].content, "Document");
    assert_eq!(plane.working(), *effect.snapshot);
    assert_eq!(plane.committed(), TodoSnapshot::empty());

    let new = plane
        .run(json!({"todos":[{"content":"Ship","status":"pending"}]}))
        .await;
    assert_eq!(new.todo_effects[0].snapshot.todos.len(), 1);
    assert_eq!(plane.working().todos[0].content, "Ship");
    let cleared = plane.run(json!({"todos":[]})).await;
    assert_eq!(*cleared.todo_effects[0].snapshot, TodoSnapshot::empty());
    assert_eq!(plane.working(), TodoSnapshot::empty());
    assert!(plane.has_staged());
    plane.abandon();
    assert!(!plane.has_staged());
    let refused = plane.run(json!({"todos":[]})).await;
    assert!(matches!(refused.status, ToolExecutionStatus::Failed { .. }));
    assert_eq!(refused.todo_effects.len(), 0);
}

#[tokio::test]
async fn invalid_replacements_leave_the_whole_previous_list_untouched() {
    let plane = TodoPlane::open();
    let accepted = plane
        .run(json!({"todos":[{"content":"Keep","status":"pending"}]}))
        .await;
    let before = &accepted.todo_effects[0].snapshot;
    for invalid in ["  ", "\u{3000}First  ", "unsafe\u{001b}label", "a\u{202e}b"] {
        let rejected = plane
            .run(json!({"todos":[
                {"content":"First","status":"pending"},
                {"content":invalid,"status":"completed"}
            ]}))
            .await;
        assert!(matches!(
            rejected.status,
            ToolExecutionStatus::Failed { .. }
        ));
        assert_eq!(rejected.todo_effects.len(), 0);
        assert_eq!(&plane.working(), before.as_ref());
    }
}

fn task(content: &str) -> Vec<TodoTask> {
    vec![TodoTask {
        content: content.into(),
        status: TodoStatus::Pending,
    }]
}

fn child(parent: &ToolCallOccurrenceRef, child_sequence: u32) -> ToolInvocationId {
    ToolInvocationId::Programmatic {
        attempt_id: AttemptId::new("attempt-todo"),
        parent: parent.clone(),
        child_sequence,
    }
}

#[test]
fn failed_outer_call_keeps_only_successful_children_in_admission_order() {
    let fixture = common::native_fixture();
    let list = fixture.runtime.todos().unwrap();
    for status in [
        ToolExecutionStatus::Failed {
            error: "script threw".into(),
        },
        ToolExecutionStatus::Cancelled {
            reason: CancellationReason::UserRequested,
            phase: ToolCancellationPhase::DuringExecution,
        },
        ToolExecutionStatus::TimedOut,
    ] {
        let mut message = common::todo_result_message("outer", &TodoSnapshot::empty());
        let MessageBlock::Tool(tool) = &mut message else {
            unreachable!()
        };
        tool.tool_id = ToolId::new(rustx_transcript::tools::types::CODE_MODE_TOOL_ID);
        let batch = list.open_batch().unwrap();
        let writer = batch.writer(tool.occurrence.clone());
        let first = child(&tool.occurrence, 1);
        let fourth = child(&tool.occurrence, 4);
        let accepted = writer.replace(&fourth, task("last")).unwrap();
        writer.replace(&first, task("first")).unwrap();
        assert_eq!(writer.replace(&fourth, task("last")).unwrap(), accepted);
        assert_eq!(
            writer.replace(&fourth, task("changed")),
            Err(TodoMutationError::DuplicateInvocation)
        );
        assert!(
            writer
                .replace(&child(&tool.occurrence, 5), task(" "))
                .is_err()
        );
        let other =
            ToolCallOccurrenceRef::new(MessageId::new("assistant"), ContentBlockIndex::new(1));
        assert_eq!(
            writer.replace(&child(&other, 6), task("wrong")),
            Err(TodoMutationError::WrongOccurrence)
        );
        let result = std::sync::Arc::make_mut(&mut tool.result);
        result.status = status;
        result.content = vec![ToolResultContent::Json {
            value: json!({"todos":[]}),
        }];
        writer.finish(result);
        assert_eq!(
            result
                .todo_effects
                .iter()
                .map(|effect| effect.child.as_ref().unwrap().child_sequence)
                .collect::<Vec<_>>(),
            [1, 4]
        );
        assert_eq!(
            writer.replace(&child(&tool.occurrence, 7), task("late")),
            Err(TodoMutationError::BatchClosed)
        );
        let restored: MessageBlock =
            serde_json::from_slice(&serde_json::to_vec(&message).unwrap()).unwrap();
        batch.settle([&restored]);
        assert_eq!(list.committed(), *accepted.snapshot);
        let rebuilt =
            ConversationTodoList::rebuilt(fixture.runtime.conversation_id().clone(), &[restored])
                .unwrap();
        assert_eq!(rebuilt.committed(), list.committed());
        let MessageBlock::Tool(tool) = &mut message else {
            unreachable!()
        };
        std::sync::Arc::make_mut(&mut tool.result)
            .todo_effects
            .reverse();
        assert_eq!(
            published_snapshot(&message),
            Some(Err(TodoRebuildError::InvalidOrder))
        );
    }
}

#[test]
fn an_empty_or_invalid_latest_publication_never_revives_an_older_list() {
    let initial = TodoSnapshot::new(task("old")).unwrap();
    let first = common::todo_result_message("first", &initial);
    let cleared = common::todo_result_message("clear", &TodoSnapshot::empty());
    assert_eq!(
        last_snapshot(&[first.clone(), cleared]),
        Some(Ok(TodoSnapshot::empty()))
    );

    let mut broken = initial;
    broken.counts.pending = 0;
    let corrupt = common::todo_result_message("corrupt", &broken);
    assert_eq!(
        last_snapshot(&[first, corrupt]),
        Some(Err(TodoRebuildError::Invalid(TodoSnapshotError::Counts)))
    );
}

#[test]
fn json_text_and_abandoned_batches_cannot_publish_or_resurrect_a_list() {
    let fixture = common::native_fixture();
    let list = fixture.runtime.todos().unwrap();
    let batch = list.open_batch().unwrap();
    let writer = batch.test_writer();
    let snapshot = writer.replace_direct(task("stranded"));
    let mut message = common::todo_result_message("rejected", &snapshot);
    let MessageBlock::Tool(tool) = &mut message else {
        unreachable!()
    };
    let result = std::sync::Arc::make_mut(&mut tool.result);
    result.todo_effects.clear();
    result.content.push(ToolResultContent::Json {
        value: serde_json::to_value(&snapshot).unwrap(),
    });
    assert!(published_snapshot(&message).is_none());
    drop(batch);
    let next = list.open_batch().unwrap();
    let id = ToolInvocationId::Agent {
        call_id: rustx::runtime::identity::ToolCallId::new("replay"),
    };
    assert_eq!(
        writer.replace(&id, task("late")),
        Err(TodoMutationError::BatchClosed)
    );
    next.settle([&message]);
    assert_eq!(list.committed(), TodoSnapshot::empty());
}
