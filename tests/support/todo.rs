use super::super::common::{self, NativeFixture};

use rustx_transcript::tools::types::ToolExecutionResult;
use {rustx::tools::todo::TodoBatch, rustx_transcript::tools::todo::TodoSnapshot};

pub(crate) fn has_staged(fixture: &NativeFixture) -> bool {
    todos(fixture).has_staged()
}

pub(crate) fn todos(fixture: &NativeFixture) -> &rustx::tools::todo::ConversationTodoList {
    fixture
        .runtime
        .todos()
        .expect("this fixture composes the Todo extension")
}

pub(crate) struct TodoPlane {
    pub(crate) fixture: NativeFixture,
    batch: Option<TodoBatch>,
    next_block: std::cell::Cell<u32>,
}

impl TodoPlane {
    pub(crate) fn open() -> Self {
        let fixture = common::native_fixture();
        let batch = todos(&fixture)
            .open_batch()
            .expect("a fresh list opens one batch");
        Self {
            fixture,
            batch: Some(batch),
            next_block: std::cell::Cell::new(0),
        }
    }

    pub(crate) async fn run(&self, arguments: serde_json::Value) -> ToolExecutionResult {
        use rustx::runtime::identity::ToolCallId;
        use rustx::tools::executor::{PreflightOutcome, ToolExecutionContext};
        use rustx_transcript::tools::types::ToolCall;

        let definition = self
            .fixture
            .registry
            .definitions()
            .into_iter()
            .find(|definition| definition.name == "todo_write")
            .expect("todo is registered");
        let call = ToolCall {
            id: ToolCallId::new("call-todo"),
            tool_id: definition.id,
            name: "todo_write".to_owned(),
            arguments,
            arguments_error: None,
        };
        let PreflightOutcome::Ready(prepared) =
            self.fixture.registry.preflight(&call).expect("preflight")
        else {
            panic!("direct todo calls preflight as ready");
        };
        let executor = self.fixture.registry.executor(&prepared.invocation.tool_id);
        let reporter = common::NoopProgress;
        let context = ToolExecutionContext::new(
            self.fixture.runtime.conversation_id(),
            None,
            rustx_transcript::runtime::cancellation::ExecutionCancellation::detached(
                rustx_transcript::runtime::cancellation::CancellationSignal::new(),
                rustx_transcript::runtime::types::CancellationReason::UserRequested,
            ),
            self.fixture.runtime.workspace(),
            &reporter,
            self.fixture.runtime.artifacts(),
            self.fixture.runtime.tool_output(),
            self.fixture.runtime.environment(),
        );
        let context = match &self.batch {
            Some(batch) => {
                let index = self.next_block.get();
                self.next_block.set(index + 1);
                context.with_todos(batch.writer(
                    rustx_transcript::message::types::ToolCallOccurrenceRef::new(
                        rustx::runtime::identity::MessageId::new("assistant"),
                        rustx_transcript::message::types::ContentBlockIndex::new(index),
                    ),
                ))
            }
            None => context,
        };
        executor
            .start(prepared.invocation, context)
            .completion
            .await
    }

    pub(crate) fn abandon(&mut self) {
        self.batch = None;
    }

    pub(crate) fn committed(&self) -> TodoSnapshot {
        self.fixture
            .runtime
            .todo_snapshot()
            .expect("this fixture composes the Todo extension")
    }

    pub(crate) fn working(&self) -> TodoSnapshot {
        todos(&self.fixture).snapshot()
    }

    pub(crate) fn has_staged(&self) -> bool {
        todos(&self.fixture).has_staged()
    }
}
