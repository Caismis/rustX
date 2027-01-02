//! Appending a canonical message updates its position and status metadata
//! in the same persistent selection. Derived model input stays outside it.
use super::bodies::CanonicalRecord;
use std::sync::Arc;

use chrono::{DateTime, Utc};
use serde::{Deserialize, Deserializer, Serialize, Serializer, ser::SerializeSeq};

use rustx_identity::MessageId;
use rustx_transcript::message::types::{AgentStatusModuleId, AssistantContentBlock, MessageBlock};

/// A persistent ordered selection of immutable canonical bodies.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct CanonicalSelection {
    records: imbl::Vector<CanonicalRecord>,
    positions: imbl::HashMap<MessageId, usize>,
    todo: TodoProgress,
    reminders: imbl::HashMap<
        rustx_identity::JobId,
        (
            DateTime<Utc>,
            rustx_transcript::context::status::JobReminder,
        ),
    >,
    todo_batch: Option<(MessageId, [u8; 32])>,
    latest_status: [Option<(MessageId, DateTime<Utc>)>; 4],
}

/// Rebuilt from the same committed messages on resume and lineage cuts.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct TodoProgress {
    publication: Option<[u8; 32]>,
    /// Substantive assistant messages since a change or admitted reminder.
    pub messages: usize,
    /// Generation of the latest reminder for the current list.
    pub reminded: Option<u64>,
    pub fresh_result: bool,
}

impl TodoProgress {
    #[must_use]
    pub fn has_publication(&self) -> bool {
        self.publication.is_some()
    }

    fn observe(&mut self, body: &MessageBlock) {
        if let MessageBlock::Assistant(message) = body {
            self.fresh_result = false;
            if !message.aborted
                && message.content.iter().any(|block| match block {
                    AssistantContentBlock::Text(text) => !text.text.trim().is_empty(),
                    AssistantContentBlock::Refusal(refusal) => !refusal.text.trim().is_empty(),
                    AssistantContentBlock::ToolCall(_) | AssistantContentBlock::Image(_) => true,
                    AssistantContentBlock::Reasoning(_) => false,
                })
            {
                self.messages += 1;
            }
        }
        if let Some(metadata) = body.agent_status_metadata()
            && metadata.contains(AgentStatusModuleId::Todo)
        {
            self.messages = 0;
            self.publication = metadata.todo_progress_key();
            self.fresh_result = false;
            self.reminded = Some(metadata.compaction_generation());
        }
    }
}

impl CanonicalSelection {
    #[must_use]
    pub fn job_reminder(
        &self,
        id: rustx_identity::JobId,
    ) -> Option<&(
        DateTime<Utc>,
        rustx_transcript::context::status::JobReminder,
    )> {
        self.reminders.get(&id)
    }

    #[must_use]
    pub fn todo_progress(&self) -> TodoProgress {
        let mut progress = self.todo.clone();
        if let Some((_, key)) = &self.todo_batch {
            progress.fresh_result = true;
            if progress.publication != Some(*key) {
                progress.publication = Some(*key);
                progress.messages = 0;
                progress.reminded = None;
            }
        }
        progress
    }

    /// Number of selected canonical messages.
    #[must_use]
    pub fn len(&self) -> usize {
        self.records.len()
    }
    /// Whether the selection is empty.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.records.is_empty()
    }
    /// Explicit borrowed access may pin spilled bodies for the lifetime of this head.
    /// # Panics
    /// Panics if the private canonical-body invariant is violated.
    pub fn iter(&self) -> impl DoubleEndedIterator<Item = &MessageBlock> + ExactSizeIterator {
        self.records.iter().map(CanonicalRecord::message)
    }
    /// Explicitly materialize ordered identities at an external read boundary.
    #[must_use]
    pub fn ids(&self) -> Vec<MessageId> {
        self.prefix_ids(self.len())
    }

    pub(super) fn prefix_ids(&self, count: usize) -> Vec<MessageId> {
        let mut ids = vec![None; count];
        for (id, &position) in &self.positions {
            if position < count {
                ids[position] = Some(id.clone());
            }
        }
        ids.into_iter()
            .map(|id| id.expect("contiguous canonical ranks"))
            .collect()
    }

    pub(super) fn record(&self, id: &MessageId) -> Option<&CanonicalRecord> {
        self.position(id).map(|position| &self.records[position])
    }

    pub(super) fn admit_recent(&self, bodies: &super::bodies::CanonicalBodies) {
        for record in self.records.iter().rev().take(64) {
            if let CanonicalRecord::Live(body) = record {
                bodies.admit(Arc::clone(body));
            }
        }
    }
    pub(super) fn owned_messages(&self) -> Vec<MessageBlock> {
        self.records
            .iter()
            .map(|record| {
                record
                    .lease()
                    .expect("read canonical message")
                    .as_canonical()
                    .expect("canonical message")
                    .clone()
            })
            .collect()
    }

    #[must_use]
    pub fn position(&self, id: &MessageId) -> Option<usize> {
        self.positions.get(id).copied()
    }
    /// Resolve a body from this selection, never from a different historical cut.
    #[must_use]
    ///
    /// # Panics
    /// Panics if the private canonical-body invariant is violated.
    pub fn get(&self, id: &MessageId) -> Option<&MessageBlock> {
        self.locate(id).map(|(_, message)| message)
    }
    pub(crate) fn locate(&self, id: &MessageId) -> Option<(usize, &MessageBlock)> {
        self.position(id)
            .map(|position| (position, self.records[position].message()))
    }
    /// Most recent typed status generation for a module.
    #[must_use]
    pub fn latest_status(
        &self,
        module: AgentStatusModuleId,
    ) -> Option<&(MessageId, DateTime<Utc>)> {
        self.latest_status[module_index(module)].as_ref()
    }
    pub fn append(&mut self, message: Arc<rustx_model::input::ModelInputMessage>) {
        self.index(message.as_canonical().expect("canonical selection body"));
        self.records.push_back(CanonicalRecord::Live(message));
    }
    pub(crate) fn append_record(&mut self, message: CanonicalRecord, body: &MessageBlock) {
        self.index(body);
        self.records.push_back(message);
    }
    fn observe_todo_batch(&mut self, body: &MessageBlock) {
        if let Some((owner, _)) = &self.todo_batch
            && !matches!(body, MessageBlock::Tool(tool) if &tool.occurrence.assistant_message_id == owner)
        {
            self.todo = self.todo_progress();
            self.todo_batch = None;
        }
        if let MessageBlock::Tool(tool) = body
            && let Some(effect) = tool.result.todo_effects.last()
        {
            self.todo_batch = Some((
                tool.occurrence.assistant_message_id.clone(),
                effect.snapshot.progress_key(),
            ));
        }
        self.todo.observe(body);
    }

    fn index(&mut self, body: &MessageBlock) {
        self.observe_todo_batch(body);
        let id = body.id().clone();
        assert!(
            !self.positions.contains_key(&id),
            "duplicate canonical selection identity"
        );
        if let Some(metadata) = body.agent_status_metadata() {
            if let Some(work) = &metadata.work {
                for job in &work.jobs {
                    self.reminders
                        .insert(job.job_id, (metadata.generated_at(), job.clone()));
                }
            }
            for module in metadata.modules() {
                self.latest_status[module_index(*module)] =
                    Some((id.clone(), metadata.generated_at()));
            }
        }
        self.positions.insert(id, self.records.len());
    }
}

const fn module_index(module: AgentStatusModuleId) -> usize {
    match module {
        AgentStatusModuleId::Time => 0,
        AgentStatusModuleId::Background => 1,
        AgentStatusModuleId::Todo => 2,
        AgentStatusModuleId::CodeMode => 3,
    }
}

impl Serialize for CanonicalSelection {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut seq = serializer.serialize_seq(Some(self.len()))?;
        for record in &self.records {
            let message = record.lease().map_err(serde::ser::Error::custom)?;
            seq.serialize_element(message.as_canonical().expect("canonical selection body"))?;
        }
        seq.end()
    }
}
impl<'de> Deserialize<'de> for CanonicalSelection {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let messages = Vec::<MessageBlock>::deserialize(deserializer)?;
        let mut selection = Self::default();
        for message in messages {
            if selection.position(message.id()).is_some() {
                return Err(serde::de::Error::custom(
                    "duplicate canonical selection identity",
                ));
            }
            selection.append(Arc::new(message.into()));
        }
        Ok(selection)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::working_set::{SurfaceRevision, WorkingSet};
    use rustx_transcript::message::types::{InboundKind, UserMessageBlock, UserSource};

    fn user(id: &str) -> MessageBlock {
        MessageBlock::User(UserMessageBlock {
            id: MessageId::new(id),
            content: Vec::new(),
            source: UserSource::Human,
            kind: InboundKind::Message,
            timestamp: None,
        })
    }

    #[test]
    fn canonical_freezes_share_old_bodies_and_preserve_the_exact_selection_at_100_300_1000() {
        let mut state = WorkingSet::new();
        for count in 1..=1000 {
            state.commit(user(&format!("canonical-{count}"))).unwrap();
            if ![100, 300, 1000].contains(&count) {
                continue;
            }
            state.reads.reset();
            let before = state.snapshot();
            let same = state.snapshot();
            assert!(before.messages.records.ptr_eq(&same.messages.records));
            assert_eq!(state.reads.keyed_reads(), 0);
            assert_eq!(state.reads.enumerations(), 0);
            let first = MessageId::new("canonical-1");
            assert!(std::ptr::eq(
                before.messages.get(&first).unwrap(),
                state.get(&first).unwrap()
            ));
            let mut appended = before.messages.clone();
            appended.append(Arc::new(user("next-independent-snapshot").into()));
            assert_eq!(before.messages.len(), count);
            assert_eq!(appended.len(), count + 1);
            assert!(std::ptr::eq(
                before.messages.get(&first).unwrap(),
                appended.get(&first).unwrap()
            ));
            let next = MessageId::new("next-independent-snapshot");
            assert_eq!(before.messages.position(&next), None);
            assert_eq!(appended.position(&next), Some(count));
            let bytes = serde_json::to_vec(&before.messages).unwrap();
            let reopened: CanonicalSelection = serde_json::from_slice(&bytes).unwrap();
            assert_eq!(reopened, before.messages);
        }
    }

    #[test]
    fn canonical_durable_selection_does_not_substitute_ledger_order_or_model_projection() {
        let mut state = WorkingSet::from_durable_head(
            [user("a"), user("b"), user("c")],
            vec![MessageId::new("c"), MessageId::new("a")],
            SurfaceRevision::new(20),
            3,
        )
        .unwrap();
        let selected = state.snapshot();
        assert_eq!(
            selected.messages.ids(),
            [MessageId::new("c"), MessageId::new("a")]
        );
        assert!(selected.messages.get(&MessageId::new("b")).is_none());
        assert!(state.get(&MessageId::new("b")).is_some());
        assert_eq!(selected.messages.position(&MessageId::new("a")), Some(1));
        assert_eq!(selected.compaction_generation, 3);
        assert_eq!(state.unselected.len(), 1);
        assert!(state.commit(user("b")).is_err());
        assert_eq!(state.snapshot(), selected);
    }
}
