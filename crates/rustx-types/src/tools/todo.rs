//! Conversation-owned Todo replacements and the canonical result reducer.

use std::collections::HashSet;
use std::sync::Arc;

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::message::types::MessageBlock;
use crate::runtime::identity::AttemptId;

pub const TODO_TOOL_ID: &str = "tool-todo-write";
pub const MAX_TODO_STATUS_TASKS: usize = 6;
pub const MAX_TODO_STATUS_TEXT_BYTES: usize = 256;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum TodoStatus {
    Pending,
    InProgress,
    Completed,
}

impl core::fmt::Display for TodoStatus {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.write_str(match self {
            Self::Pending => "pending",
            Self::InProgress => "in_progress",
            Self::Completed => "completed",
        })
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct TodoTask {
    /// Nonempty and unique in the list after trimming.
    pub content: String,
    pub status: TodoStatus,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct TodoCounts {
    pub pending: usize,
    pub in_progress: usize,
    pub completed: usize,
}

impl TodoCounts {
    fn for_tasks(todos: &[TodoTask]) -> Self {
        let mut counts = Self::default();
        for task in todos {
            match task.status {
                TodoStatus::Pending => counts.pending += 1,
                TodoStatus::InProgress => counts.in_progress += 1,
                TodoStatus::Completed => counts.completed += 1,
            }
        }
        counts
    }
}

/// The business result and the snapshot persisted for each accepted replacement.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct TodoSnapshot {
    pub todos: Vec<TodoTask>,
    pub counts: TodoCounts,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TodoSnapshotError {
    Blank,
    Duplicate,
    Untrimmed,
    ControlCharacter(char),
    Counts,
}

impl core::fmt::Display for TodoSnapshotError {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        match self {
            Self::Blank => f.write_str("Todo content cannot be blank"),
            Self::Duplicate => f.write_str("Todo content must be unique after trimming"),
            Self::Untrimmed => f.write_str("Todo content is not trimmed"),
            Self::ControlCharacter(ch) => write!(
                f,
                "Todo content contains control character U+{:04X}",
                *ch as u32
            ),
            Self::Counts => f.write_str("Todo counts disagree with the list"),
        }
    }
}

impl std::error::Error for TodoSnapshotError {}

impl TodoSnapshot {
    /// Includes tasks outside the bounded status presentation.
    #[must_use]
    pub fn progress_key(&self) -> [u8; 32] {
        use sha2::{Digest, Sha256};
        let mut digest = Sha256::new();
        for task in &self.todos {
            digest.update([task.status as u8]);
            digest.update((task.content.len() as u64).to_le_bytes());
            digest.update(task.content.as_bytes());
        }
        digest.finalize().into()
    }

    #[must_use]
    pub fn empty() -> Self {
        Self::default()
    }

    /// Normalize the whole candidate before making any of it visible.
    ///
    /// # Errors
    /// Rejects an invalid task or a duplicate normalized label.
    pub fn new(mut todos: Vec<TodoTask>) -> Result<Self, TodoSnapshotError> {
        for task in &mut todos {
            let trimmed = task.content.trim();
            if trimmed.len() != task.content.len() {
                task.content = trimmed.to_owned();
            }
        }
        let counts = TodoCounts::for_tasks(&todos);
        let snapshot = Self { todos, counts };
        snapshot.validate()?;
        Ok(snapshot)
    }

    /// # Errors
    /// Rejects noncanonical task text or counts on a complete snapshot.
    pub fn validate(&self) -> Result<(), TodoSnapshotError> {
        let mut seen = HashSet::with_capacity(self.todos.len());
        for task in &self.todos {
            let content = task.content.as_str();
            if content.trim().is_empty() {
                return Err(TodoSnapshotError::Blank);
            }
            if content != content.trim() {
                return Err(TodoSnapshotError::Untrimmed);
            }
            if let Some(ch) = content.chars().find(|ch| ch.is_control() || matches!(ch,
                '\u{061c}' | '\u{200e}' | '\u{200f}' | '\u{202a}'..='\u{202e}' | '\u{2066}'..='\u{2069}')) {
                return Err(TodoSnapshotError::ControlCharacter(ch));
            }
            if !seen.insert(content) {
                return Err(TodoSnapshotError::Duplicate);
            }
        }
        if self.counts != TodoCounts::for_tasks(&self.todos) {
            return Err(TodoSnapshotError::Counts);
        }
        Ok(())
    }

    /// Select the first in-progress item and retain other active items in list order.
    #[must_use]
    pub fn status_presentation(&self) -> TodoStatusPresentation {
        let current = self
            .todos
            .iter()
            .position(|task| task.status == TodoStatus::InProgress);
        let tasks: Vec<_> = self
            .todos
            .iter()
            .enumerate()
            .filter(|(index, task)| Some(*index) != current && task.status != TodoStatus::Completed)
            .take(MAX_TODO_STATUS_TASKS - usize::from(current.is_some()))
            .map(|(_, task)| bounded_task(task))
            .collect();
        let active_count = self.counts.pending + self.counts.in_progress;
        TodoStatusPresentation {
            progress_key: self.progress_key(),
            current: current.map(|index| bounded_task(&self.todos[index])),
            omitted_count: active_count
                .saturating_sub(tasks.len() + usize::from(current.is_some())),
            tasks,
            active_count,
            completed_count: self.counts.completed,
        }
    }
}

fn bounded_task(task: &TodoTask) -> TodoTask {
    let content = if task.content.len() <= MAX_TODO_STATUS_TEXT_BYTES {
        task.content.clone()
    } else {
        let end = task
            .content
            .floor_char_boundary(MAX_TODO_STATUS_TEXT_BYTES - "…".len());
        format!("{}…", &task.content[..end])
    };
    TodoTask {
        content,
        status: task.status,
    }
}

/// Read-only, bounded input to Agent Status. Counts cover the whole list.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TodoStatusPresentation {
    pub progress_key: [u8; 32],
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub current: Option<TodoTask>,
    pub tasks: Vec<TodoTask>,
    pub active_count: usize,
    pub completed_count: usize,
    pub omitted_count: usize,
}

impl TodoStatusPresentation {
    #[must_use]
    pub const fn is_actionable(&self) -> bool {
        self.active_count > 0
    }

    /// # Panics
    /// Only if serialization of this presentation fails.
    #[must_use]
    pub fn fingerprint(&self) -> String {
        let encoded = serde_json::to_vec(self).expect("Todo status presentation is serializable");
        let digest = <sha2::Sha256 as sha2::Digest>::digest(encoded);
        format!("{digest:x}")
    }
}

/// The enclosing Tool message supplies the parent occurrence, including after
/// lineage remaps the Assistant id. Direct replacements have no child identity.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct TodoChild {
    pub attempt_id: AttemptId,
    pub child_sequence: u32,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct TodoEffect {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub child: Option<TodoChild>,
    pub snapshot: Arc<TodoSnapshot>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TodoRebuildError {
    InvalidOrder,
    Invalid(TodoSnapshotError),
}

impl core::fmt::Display for TodoRebuildError {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        match self {
            Self::InvalidOrder => f.write_str("inconsistent Todo child identity or order"),
            Self::Invalid(error) => write!(f, "invalid committed Todo snapshot: {error}"),
        }
    }
}

impl std::error::Error for TodoRebuildError {}

/// Only runtime-owned effects publish a list. Outer failure or cancellation
/// cannot undo a child that already returned an accepted replacement.
#[must_use]
pub fn is_publication(message: &MessageBlock) -> bool {
    matches!(message, MessageBlock::Tool(tool) if !tool.result.todo_effects.is_empty())
}

#[must_use]
pub fn published_snapshot(
    message: &MessageBlock,
) -> Option<Result<TodoSnapshot, TodoRebuildError>> {
    let MessageBlock::Tool(tool) = message else {
        return None;
    };
    let effects = &tool.result.todo_effects;
    let latest = effects.last()?;
    for pair in effects.windows(2) {
        match (&pair[0].child, &pair[1].child) {
            (Some(a), Some(b))
                if a.attempt_id == b.attempt_id && a.child_sequence < b.child_sequence => {}
            _ => return Some(Err(TodoRebuildError::InvalidOrder)),
        }
    }
    Some(
        latest
            .snapshot
            .validate()
            .map(|()| (*latest.snapshot).clone())
            .map_err(TodoRebuildError::Invalid),
    )
}

/// An invalid latest publication must never revive a superseded list.
#[must_use]
pub fn last_snapshot(history: &[MessageBlock]) -> Option<Result<TodoSnapshot, TodoRebuildError>> {
    history.iter().rev().find_map(published_snapshot)
}
