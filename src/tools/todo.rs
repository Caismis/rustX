//! Todo authority for one conversation. Each outer call gets its own writer.
//! Children share that writer, so their effects survive a failed outer script.
//! Only the Agent Loop's committed batch can advance the conversation list.

use std::collections::BTreeMap;
use std::sync::{Arc, Mutex};

use crate::runtime::identity::ConversationId;
use rustx_transcript::message::types::{MessageBlock, ToolCallOccurrenceRef};
use rustx_transcript::tools::types::{ToolExecutionResult, ToolInvocationId};

use rustx_transcript::tools::todo::{
    TodoChild, TodoEffect, TodoRebuildError, TodoSnapshot, TodoSnapshotError,
    TodoStatusPresentation, TodoTask, last_snapshot, published_snapshot,
};

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum TodoMutationError {
    BatchClosed,
    WrongOccurrence,
    DuplicateInvocation,
    Invalid(TodoSnapshotError),
}

impl core::fmt::Display for TodoMutationError {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        match self {
            Self::BatchClosed => f.write_str("the task list is not open for this call"),
            Self::WrongOccurrence => {
                f.write_str("Todo invocation does not belong to this occurrence")
            }
            Self::DuplicateInvocation => f.write_str("this Todo invocation already wrote a list"),
            Self::Invalid(error) => error.fmt(f),
        }
    }
}

/// Consumers may inspect committed snapshots. Only the Agent Loop may open a
/// batch and publish the effects of a canonical tool result.
///
/// ```compile_fail,E0624
/// use rustx::tools::runtime::ConversationToolRuntime;
///
/// fn bypass_ledger(runtime: &ConversationToolRuntime) {
///     let _ = runtime.todos().unwrap().open_batch();
/// }
/// ```
///
/// ```
/// use rustx::tools::runtime::ConversationToolRuntime;
/// use rustx_transcript::tools::todo::TodoSnapshot;
///
/// fn inspect(runtime: &ConversationToolRuntime) -> Option<TodoSnapshot> {
///     runtime.todo_snapshot()
/// }
/// ```
#[derive(Clone)]
pub(crate) struct ConversationTodoList {
    conversation_id: ConversationId,
    inner: Arc<Mutex<TodoListState>>,
}

impl core::fmt::Debug for ConversationTodoList {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.debug_struct("ConversationTodoList")
            .field("conversation_id", &self.conversation_id)
            .finish_non_exhaustive()
    }
}

struct TodoListState {
    committed: TodoSnapshot,
    presentation: TodoStatusPresentation,
    next_batch: u64,
    open: Option<u64>,
    staged: BTreeMap<ToolCallOccurrenceRef, StagedWrites>,
}

#[derive(Default)]
struct StagedWrites {
    effects: BTreeMap<Option<u32>, TodoEffect>,
    sealed: bool,
}

impl ConversationTodoList {
    #[cfg(test)]
    pub fn new(conversation_id: ConversationId) -> Self {
        Self::rebuilt(conversation_id, &[]).expect("empty Todo history")
    }

    pub fn rebuilt(
        conversation_id: ConversationId,
        history: &[MessageBlock],
    ) -> Result<Self, TodoRebuildError> {
        let committed = last_snapshot(history).transpose()?.unwrap_or_default();
        Ok(Self {
            conversation_id,
            inner: Arc::new(Mutex::new(TodoListState {
                presentation: committed.status_presentation(),
                committed,
                next_batch: 1,
                open: None,
                staged: BTreeMap::new(),
            })),
        })
    }

    pub(crate) fn status_presentation(&self) -> TodoStatusPresentation {
        self.state().presentation.clone()
    }

    pub fn committed(&self) -> TodoSnapshot {
        self.state().committed.clone()
    }

    #[cfg(test)]
    pub fn snapshot(&self) -> TodoSnapshot {
        let state = self.state();
        state
            .staged
            .values()
            .rev()
            .find_map(|writes| writes.effects.last_key_value())
            .map_or_else(
                || state.committed.clone(),
                |(_, effect)| (*effect.snapshot).clone(),
            )
    }

    #[cfg(test)]
    pub fn has_staged(&self) -> bool {
        self.state()
            .staged
            .values()
            .any(|writes| !writes.effects.is_empty())
    }

    pub fn open_batch(&self) -> Option<TodoBatch> {
        let mut state = self.state();
        if state.open.is_some() {
            return None;
        }
        let id = state.next_batch;
        state.next_batch = id.checked_add(1)?;
        state.open = Some(id);
        Some(TodoBatch {
            list: self.clone(),
            id,
        })
    }

    fn state(&self) -> std::sync::MutexGuard<'_, TodoListState> {
        self.inner
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }
}

#[must_use = "an opened batch settles the list or discards it"]
#[derive(Debug)]
pub(crate) struct TodoBatch {
    list: ConversationTodoList,
    id: u64,
}

impl TodoBatch {
    pub fn writer(&self, occurrence: ToolCallOccurrenceRef) -> TodoWriter {
        TodoWriter {
            list: self.list.clone(),
            batch: self.id,
            occurrence,
        }
    }

    #[cfg(test)]
    pub fn test_writer(&self) -> TodoWriter {
        self.writer(ToolCallOccurrenceRef::new(
            crate::runtime::identity::MessageId::new("assistant"),
            rustx_transcript::message::types::ContentBlockIndex::new(0),
        ))
    }

    /// Called only after the complete batch is durable. The canonical order of
    /// the outer results decides which replacement wins across siblings.
    pub fn settle<'a>(
        self,
        blocks: impl IntoIterator<Item = &'a MessageBlock, IntoIter: DoubleEndedIterator>,
    ) {
        let published = blocks.into_iter().rev().find_map(published_snapshot);
        let mut state = self.list.state();
        debug_assert_eq!(state.open, Some(self.id));
        if let Some(Ok(snapshot)) = published {
            state.presentation = snapshot.status_presentation();
            state.committed = snapshot;
        }
        state.open = None;
        state.staged.clear();
    }
}

impl Drop for TodoBatch {
    fn drop(&mut self) {
        let mut state = self.list.state();
        if state.open == Some(self.id) {
            state.open = None;
            state.staged.clear();
        }
    }
}

#[derive(Debug, Clone)]
pub(crate) struct TodoWriter {
    list: ConversationTodoList,
    batch: u64,
    occurrence: ToolCallOccurrenceRef,
}

impl TodoWriter {
    pub fn replace(
        &self,
        id: &ToolInvocationId,
        todos: Vec<TodoTask>,
    ) -> Result<TodoEffect, TodoMutationError> {
        let child = match id {
            ToolInvocationId::Agent { .. } => None,
            ToolInvocationId::Programmatic {
                attempt_id,
                parent,
                child_sequence,
            } if parent == &self.occurrence => Some(TodoChild {
                attempt_id: attempt_id.clone(),
                child_sequence: *child_sequence,
            }),
            _ => return Err(TodoMutationError::WrongOccurrence),
        };
        let key = child.as_ref().map(|child| child.child_sequence);
        let snapshot = rustx_transcript::tools::todo::TodoSnapshot::new(todos)
            .map_err(TodoMutationError::Invalid)?;
        let mut state = self.list.state();
        if state.open != Some(self.batch) {
            return Err(TodoMutationError::BatchClosed);
        }
        let writes = state.staged.entry(self.occurrence.clone()).or_default();
        if writes.sealed {
            return Err(TodoMutationError::BatchClosed);
        }
        if let Some((_, first)) = writes.effects.first_key_value()
            && first.child.as_ref().map(|c| &c.attempt_id) != child.as_ref().map(|c| &c.attempt_id)
        {
            return Err(TodoMutationError::WrongOccurrence);
        }
        if let Some(accepted) = writes.effects.get(&key) {
            return if *accepted.snapshot == snapshot {
                Ok(accepted.clone())
            } else {
                Err(TodoMutationError::DuplicateInvocation)
            };
        }
        let effect = TodoEffect {
            child,
            snapshot: Arc::new(snapshot),
        };
        writes.effects.insert(key, effect.clone());
        Ok(effect)
    }

    /// Seal before recording the execution completion. Recovery can then use
    /// that exact result if the process dies before canonical batch settlement.
    pub fn finish(&self, result: &mut ToolExecutionResult) {
        let mut state = self.list.state();
        result.todo_effects.clear();
        if state.open == Some(self.batch) {
            let writes = state.staged.entry(self.occurrence.clone()).or_default();
            writes.sealed = true;
            result.todo_effects.extend(writes.effects.values().cloned());
        }
    }

    #[cfg(test)]
    pub fn replace_direct(&self, todos: Vec<TodoTask>) -> TodoSnapshot {
        let id = ToolInvocationId::Agent {
            call_id: crate::runtime::identity::ToolCallId::new("call-todo"),
        };
        let accepted = self
            .replace(&id, todos)
            .expect("valid direct Todo replacement");
        (*accepted.snapshot).clone()
    }
}
