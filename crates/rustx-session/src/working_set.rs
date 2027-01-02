//! Canonical messages retained by a running conversation. Durable checkpoints
//! choose the prefix. Appends extend the same selection consumed by the model.
pub mod bodies;
pub mod selection;

use std::collections::{BTreeSet, HashMap};
use std::sync::Arc;
#[cfg(test)]
use std::sync::atomic::{AtomicU64, Ordering};

use bodies::{CanonicalBodies, CanonicalRecord};
use rustx_identity::{MessageId, ToolCallId};
use rustx_model::input::ModelInputMessage;
use rustx_transcript::message::types::{AssistantContentBlock, MessageBlock};
use selection::CanonicalSelection;
use serde::{Deserialize, Serialize};

/// The durable append frontier, including history outside this working set.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(transparent)]
#[derive(schemars::JsonSchema)]
pub struct SurfaceRevision(u64);

impl SurfaceRevision {
    /// The revision of an empty Conversation Surface.
    pub const INITIAL: Self = Self(0);

    /// Creates a revision from a raw counter value.
    #[must_use]
    pub const fn new(revision: u64) -> Self {
        Self(revision)
    }

    /// The raw counter value.
    #[must_use]
    pub const fn get(self) -> u64 {
        self.0
    }

    /// The deterministic next revision.
    ///
    /// # Panics
    ///
    /// Panics only when the revision domain is exhausted, which is
    /// unreachable for an in-process conversation.
    #[must_use]
    pub const fn next(self) -> Self {
        match self.0.checked_add(1) {
            Some(next) => Self(next),
            None => panic!("the surface revision domain is exhausted"),
        }
    }
}

impl Default for SurfaceRevision {
    fn default() -> Self {
        Self::INITIAL
    }
}

impl core::fmt::Display for SurfaceRevision {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        write!(f, "{}", self.0)
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "op", rename_all = "snake_case")]
pub enum SurfaceOp {
    /// Appends one canonical message at the end of the active order.
    Append {
        /// The appended message identity.
        message_id: MessageId,
    },
}

#[must_use]
pub fn message_id_of(message: &MessageBlock) -> MessageId {
    message.id().clone()
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum WorkingSetError {
    DuplicateMessageId(MessageId),
    UnknownMessage(MessageId),
    UnknownRevision(SurfaceRevision),
}

impl core::fmt::Display for WorkingSetError {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        match self {
            Self::DuplicateMessageId(id) => write!(f, "message {id} is already committed"),
            Self::UnknownMessage(id) => write!(f, "message {id} is missing from the durable head"),
            Self::UnknownRevision(revision) => {
                write!(f, "revision {revision} is outside the retained history")
            }
        }
    }
}

impl std::error::Error for WorkingSetError {}

#[derive(Default)]
pub struct PreparedCanonicalBatch(pub(crate) Vec<MessageBlock>);

impl PreparedCanonicalBatch {
    #[must_use]
    pub fn messages(&self) -> &[MessageBlock] {
        &self.0
    }
    pub fn into_commits(self) -> impl Iterator<Item = PreparedCanonicalCommit> {
        self.0.into_iter().map(PreparedCanonicalCommit)
    }
}

impl crate::AdoptedBatch {
    /// The adoption transaction has already committed these identities in ledger order.
    pub fn into_commits(
        self,
    ) -> impl Iterator<Item = (PreparedCanonicalCommit, crate::TranscriptCommitReceipt)> {
        self.items
            .into_iter()
            .map(|item| PreparedCanonicalCommit(crate::canonical_block(item.message)))
            .zip(self.canonical_receipts)
    }
}

/// A message validated against the current head under exclusive ownership.
#[derive(Debug, Clone, PartialEq)]
pub struct PreparedCanonicalCommit(MessageBlock);
impl PreparedCanonicalCommit {
    #[must_use]
    pub fn message(&self) -> &MessageBlock {
        &self.0
    }
    #[must_use]
    pub fn message_id(&self) -> &MessageId {
        self.0.id()
    }
}

/// A canonical physical Tool call lacking its committed result.
///
/// This pure predicate accepts canonical execution facts only. Runtime admission
/// and recovery use the existing durable occurrence index, independently of
/// historical projection selection.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RecoverySafetyError {
    /// An Assistant message issued a tool call whose `ToolResult` sibling is
    /// not yet committed: resuming admission here would let asynchronous
    /// inbound cross the incomplete tool-call/result structure.
    IncompleteToolTurn {
        /// The tool call without a committed result.
        tool_call_id: ToolCallId,
    },
}

impl core::fmt::Display for RecoverySafetyError {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        match self {
            Self::IncompleteToolTurn { tool_call_id } => write!(
                f,
                "the durable canonical prefix ends inside an incomplete tool turn: tool call {tool_call_id} has no committed ToolResult"
            ),
        }
    }
}

impl std::error::Error for RecoverySafetyError {}

/// The first committed tool call with no committed `ToolResult` sibling.
///
/// This is the live-admission half of the recovery gate: an active Surface
/// (or a reconstructed prefix) that ends inside an incomplete tool turn must
/// not admit asynchronous inbound, which would cross the tool-call/result
/// structure.
#[must_use]
///
/// # Panics
///
/// Panics if an Assistant contains more blocks than `ContentBlockIndex` can represent.
pub fn pending_tool_call(messages: &[MessageBlock]) -> Option<ToolCallId> {
    let results: BTreeSet<_> = messages
        .iter()
        .filter_map(|message| match message {
            MessageBlock::Tool(tool) => Some(&tool.occurrence),
            _ => None,
        })
        .collect();
    for message in messages {
        if let MessageBlock::Assistant(assistant) = message
            && !assistant.aborted
        {
            for (index, block) in assistant.content.iter().enumerate() {
                if let AssistantContentBlock::ToolCall(call) = block {
                    let occurrence = rustx_transcript::message::types::ToolCallOccurrenceRef::new(
                        assistant.id.clone(),
                        rustx_transcript::message::types::ContentBlockIndex::new(
                            u32::try_from(index).expect("canonical block index"),
                        ),
                    );
                    if !results.contains(&occurrence) {
                        return Some(call.id.clone());
                    }
                }
            }
        }
    }
    None
}

/// Whether a complete canonical working set may be resumed without crossing an
/// incomplete tool turn. Historical compaction state is validated and
/// reconstructed by the durable store before this predicate is called; it is
/// no longer a reason to reject a restart.
///
/// # Errors
///
/// Returns [`RecoverySafetyError::IncompleteToolTurn`] for an `Assistant` tool
/// call without its committed `ToolResult` sibling.
pub fn recovery_safety(messages: &[MessageBlock]) -> Result<(), RecoverySafetyError> {
    if let Some(tool_call_id) = pending_tool_call(messages) {
        return Err(RecoverySafetyError::IncompleteToolTurn { tool_call_id });
    }
    Ok(())
}

/// A persistent selection shares immutable records and positions across reads.
#[derive(Debug, Default, Clone, PartialEq, Serialize, Deserialize)]
pub struct HistorySnapshot {
    pub revision: SurfaceRevision,
    pub compaction_generation: u64,
    pub messages: CanonicalSelection,
}

#[cfg(test)]
#[derive(Debug, Default)]
pub(crate) struct Reads {
    keyed: AtomicU64,
    enumerated: AtomicU64,
    history: AtomicU64,
}

#[cfg(test)]
impl Reads {
    fn keyed_reads(&self) -> u64 {
        self.keyed.load(Ordering::Relaxed)
    }
    pub(crate) fn enumerations(&self) -> u64 {
        self.enumerated.load(Ordering::Relaxed)
    }
    pub(crate) fn history_enumerations(&self) -> u64 {
        self.history.load(Ordering::Relaxed)
    }
    fn reset(&self) {
        self.keyed.store(0, Ordering::Relaxed);
        self.enumerated.store(0, Ordering::Relaxed);
        self.history.store(0, Ordering::Relaxed);
    }
}

/// The coordinator or the running attempt owns the writable selection.
/// Readers can retain immutable snapshots across appends.
///
/// ```compile_fail
/// use rustx_session::working_set::WorkingSet;
/// let state = WorkingSet::new();
/// let _competing_authority = state.clone();
/// ```
///
/// ```rust
/// use rustx_session::working_set::{WorkingSet, SurfaceRevision};
/// let state = WorkingSet::new();
/// assert_eq!(state.revision(), SurfaceRevision::INITIAL);
/// assert_eq!(state.snapshot().revision, SurfaceRevision::INITIAL);
/// assert!(state.is_empty());
/// ```
#[derive(Debug, Default)]
pub struct WorkingSet {
    head: HistorySnapshot,
    /// Records visible at bootstrap. Only later appends can be undone locally.
    retained: usize,
    /// Only explicitly supplied, unselected facts. Projected heads leave this empty.
    unselected: HashMap<MessageId, Arc<ModelInputMessage>>,
    bodies: Arc<CanonicalBodies>,
    #[cfg(test)]
    pub(crate) reads: Reads,
}

impl PartialEq for WorkingSet {
    fn eq(&self, other: &Self) -> bool {
        self.head == other.head
            && self.retained == other.retained
            && self.unselected == other.unselected
    }
}

impl WorkingSet {
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    pub fn from_messages(
        messages: impl IntoIterator<Item = MessageBlock>,
    ) -> Result<Self, WorkingSetError> {
        let mut state = Self::new();
        for message in messages {
            state.commit(message)?;
        }
        Ok(state)
    }

    fn at_head(
        messages: CanonicalSelection,
        revision: SurfaceRevision,
        compaction_generation: u64,
    ) -> Self {
        Self {
            retained: messages.len(),
            head: HistorySnapshot {
                revision,
                compaction_generation,
                messages,
            },
            ..Self::default()
        }
    }

    pub fn from_projected_head(
        messages: rustx_model::selected_input::SelectedModelInput,
        revision: SurfaceRevision,
        compaction_generation: u64,
    ) -> Result<Self, String> {
        let input = Arc::new(messages);
        let mut selected = CanonicalSelection::default();
        for (index, message) in input.try_shared_iter().enumerate() {
            let message = message.map_err(|e| e.to_string())?;
            let Some(body) = message.as_canonical() else {
                continue;
            };
            if let Some(prior) = selected.record(body.id()) {
                if prior.lease().map_err(|e| e.to_string())? != message {
                    return Err(WorkingSetError::DuplicateMessageId(body.id().clone()).to_string());
                }
                continue;
            }
            selected.append_record(
                CanonicalRecord::Projected {
                    input: input.clone(),
                    index,
                },
                body,
            );
        }
        Ok(Self::at_head(selected, revision, compaction_generation))
    }

    pub fn from_durable_head(
        messages: impl IntoIterator<Item = MessageBlock>,
        active_ids: Vec<MessageId>,
        revision: SurfaceRevision,
        compaction_generation: u64,
    ) -> Result<Self, WorkingSetError> {
        Self::from_shared_durable_head(
            messages.into_iter().map(|m| Arc::new(m.into())),
            active_ids,
            revision,
            compaction_generation,
        )
    }

    pub fn from_shared_durable_head(
        messages: impl IntoIterator<Item = Arc<ModelInputMessage>>,
        active_ids: Vec<MessageId>,
        revision: SurfaceRevision,
        compaction_generation: u64,
    ) -> Result<Self, WorkingSetError> {
        // The durable reader may supply records outside the selected prefix or
        // in physical order. Moving each selected body leaves a disjoint remainder.
        let mut available = HashMap::new();
        for shared in messages {
            let id = shared
                .as_canonical()
                .expect("canonical head body")
                .id()
                .clone();
            if let Some(prior) = available.insert(id.clone(), shared.clone())
                && prior != shared
            {
                return Err(WorkingSetError::DuplicateMessageId(id));
            }
        }
        let mut selected = CanonicalSelection::default();
        for id in active_ids {
            if selected.position(&id).is_some() {
                continue;
            }
            selected.append(
                available
                    .remove(&id)
                    .ok_or(WorkingSetError::UnknownMessage(id))?,
            );
        }
        available.shrink_to_fit();
        Ok(Self {
            unselected: available,
            ..Self::at_head(selected, revision, compaction_generation)
        })
    }

    pub fn bind_bodies(&mut self, bodies: Arc<CanonicalBodies>) {
        if !Arc::ptr_eq(&self.bodies, &bodies) {
            self.head.messages.admit_recent(&bodies);
            self.bodies = bodies;
        }
    }

    #[must_use]
    pub fn revision(&self) -> SurfaceRevision {
        self.head.revision
    }
    #[must_use]
    pub fn compaction_generation(&self) -> u64 {
        self.head.compaction_generation
    }
    #[must_use]
    pub fn len(&self) -> usize {
        self.head.messages.len()
    }
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.head.messages.is_empty()
    }
    #[must_use]
    pub fn get(&self, id: &MessageId) -> Option<&MessageBlock> {
        #[cfg(test)]
        self.reads.keyed.fetch_add(1, Ordering::Relaxed);
        self.head
            .messages
            .get(id)
            .or_else(|| self.unselected.get(id)?.as_canonical())
    }

    #[must_use]
    pub fn contains(&self, id: &MessageId) -> bool {
        #[cfg(test)]
        self.reads.keyed.fetch_add(1, Ordering::Relaxed);
        self.head.messages.position(id).is_some() || self.unselected.contains_key(id)
    }

    #[must_use]
    pub fn snapshot(&self) -> HistorySnapshot {
        self.head.clone()
    }

    #[must_use]
    pub fn active_ids(&self) -> Vec<MessageId> {
        self.head.messages.ids()
    }

    #[must_use]
    pub fn active_messages(&self) -> Vec<MessageBlock> {
        #[cfg(test)]
        self.reads.enumerated.fetch_add(1, Ordering::Relaxed);
        self.head.messages.owned_messages()
    }

    pub fn ids_at(&self, revision: SurfaceRevision) -> Result<Vec<MessageId>, WorkingSetError> {
        let end = self
            .revision()
            .get()
            .checked_sub(revision.get())
            .and_then(|delta| usize::try_from(delta).ok())
            .and_then(|delta| self.len().checked_sub(delta))
            .filter(|len| *len >= self.retained)
            .ok_or(WorkingSetError::UnknownRevision(revision))?;
        #[cfg(test)]
        self.reads.history.fetch_add(1, Ordering::Relaxed);
        Ok(self.head.messages.prefix_ids(end))
    }

    pub fn commit(&mut self, message: MessageBlock) -> Result<MessageId, WorkingSetError> {
        let prepared = self.prepare_owned_commit(message)?;
        let id = prepared.message_id().clone();
        self.install_prepared(prepared);
        Ok(id)
    }

    fn validate_commit(&self, id: &MessageId) -> Result<(), WorkingSetError> {
        if self.contains(id) {
            return Err(WorkingSetError::DuplicateMessageId(id.clone()));
        }
        Ok(())
    }

    pub fn prepare_commit(
        &self,
        message: &MessageBlock,
    ) -> Result<PreparedCanonicalCommit, WorkingSetError> {
        self.validate_commit(message.id())?;
        Ok(PreparedCanonicalCommit(message.clone()))
    }

    pub fn prepare_owned_commit(
        &self,
        message: MessageBlock,
    ) -> Result<PreparedCanonicalCommit, WorkingSetError> {
        self.validate_commit(message.id())?;
        Ok(PreparedCanonicalCommit(message))
    }

    pub fn prepare_owned_batch(
        &self,
        messages: Vec<MessageBlock>,
    ) -> Result<PreparedCanonicalBatch, WorkingSetError> {
        let mut ids = std::collections::HashSet::with_capacity(messages.len());
        for message in &messages {
            self.validate_commit(message.id())?;
            if !ids.insert(message.id()) {
                return Err(WorkingSetError::DuplicateMessageId(message.id().clone()));
            }
        }
        Ok(PreparedCanonicalBatch(messages))
    }

    pub fn install_prepared(&mut self, prepared: PreparedCanonicalCommit) {
        let next = self.head.revision.next();
        self.head.messages.append(self.bodies.share(prepared.0));
        self.head.revision = next;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use rustx_transcript::message::content::TextBlock;
    use rustx_transcript::message::types::{
        InboundKind, UserContentBlock, UserMessageBlock, UserSource,
    };
    fn user(id: &str, text: &str) -> MessageBlock {
        MessageBlock::User(UserMessageBlock {
            id: MessageId::new(id),
            content: vec![UserContentBlock::Text(TextBlock { text: text.into() })],
            source: UserSource::Human,
            kind: InboundKind::Message,
            timestamp: None,
        })
    }
    #[test]
    fn ordinary_commit_appends_immutable_canonical_fact_once() {
        let mut state = WorkingSet::new();
        let message = user("a", "A");
        state.commit(message.clone()).unwrap();
        assert_eq!(state.active_messages(), std::slice::from_ref(&message));
        assert_eq!(state.get(message.id()), Some(&message));
        assert_eq!(state.revision(), SurfaceRevision::new(1));
        assert!(state.commit(message.clone()).is_err());
        assert_eq!(state.active_messages(), [message]);
    }
    #[test]
    fn owned_assistant_commit_moves_the_original_text_and_reasoning_into_the_ledger() {
        use rustx_transcript::message::types::{
            AssistantContentBlock, AssistantMessageBlock, ReasoningBlock,
        };

        fn owners(message: &MessageBlock) -> [*const u8; 2] {
            let MessageBlock::Assistant(message) = message else {
                panic!("Assistant message");
            };
            let [
                AssistantContentBlock::Text(text),
                AssistantContentBlock::Reasoning(reasoning),
            ] = message.content.as_slice()
            else {
                panic!("text and reasoning");
            };
            [
                text.text.as_ptr(),
                reasoning.text.as_ref().unwrap().as_ptr(),
            ]
        }

        let mut state = WorkingSet::new();
        let message = MessageBlock::Assistant(AssistantMessageBlock {
            aborted: false,
            id: MessageId::new("assistant"),
            content: vec![
                AssistantContentBlock::Text(TextBlock {
                    text: "text".repeat(32_768),
                }),
                AssistantContentBlock::Reasoning(ReasoningBlock {
                    origin: None,
                    text: Some("reasoning".repeat(16_384)),
                    provider_state: None,
                }),
            ],
        });
        let original = owners(&message);
        let prepared = state.prepare_owned_commit(message).unwrap();
        assert_eq!(owners(prepared.message()), original);
        assert!(state.get(prepared.message_id()).is_none());
        let id = prepared.message_id().clone();
        state.install_prepared(prepared);
        let committed = state.get(&id).unwrap();
        assert_eq!(owners(committed), original);
        assert!(std::ptr::eq(
            state.snapshot().messages.get(&id).unwrap(),
            committed
        ));
    }

    #[test]
    fn equal_content_preserves_distinct_canonical_identities() {
        let state = WorkingSet::from_messages([user("a", "same"), user("b", "same")]).unwrap();
        assert_eq!(
            state.active_ids(),
            [MessageId::new("a"), MessageId::new("b")]
        );
        assert_eq!(
            state.ids_at(SurfaceRevision::new(1)).unwrap(),
            [MessageId::new("a")]
        );
    }
    #[test]
    fn frozen_canonical_surface_shares_bodies_without_rehydration() {
        let state = WorkingSet::from_messages([user("a", "A"), user("b", "B")]).unwrap();
        state.reads.reset();
        let snapshot = state.snapshot();
        assert_eq!(snapshot.messages.len(), 2);
        assert_eq!(state.reads.enumerations(), 0);
        assert_eq!(state.reads.keyed_reads(), 0);
        assert!(std::ptr::eq(
            snapshot.messages.get(&MessageId::new("a")).unwrap(),
            state.get(&MessageId::new("a")).unwrap()
        ));
    }
    #[test]
    fn durable_working_set_keeps_global_commit_frontier_without_historical_hydration() {
        let message = user("retained", "visible");
        let mut state = WorkingSet::from_durable_head(
            [message.clone()],
            vec![message.id().clone()],
            SurfaceRevision::new(100),
            2,
        )
        .unwrap();
        state.commit(user("next", "new")).unwrap();
        assert_eq!(state.revision(), SurfaceRevision::new(101));
        assert_eq!(state.active_messages().len(), 2);
    }
}
#[cfg(test)]
mod lookup_tests {
    use super::{WorkingSet, WorkingSetError, message_id_of};
    use rustx_identity::MessageId;
    use rustx_transcript::message::content::TextBlock;
    use rustx_transcript::message::types::{
        InboundKind, MessageBlock, UserContentBlock, UserMessageBlock, UserSource,
    };

    fn user(id: &str, text: &str) -> MessageBlock {
        MessageBlock::User(UserMessageBlock {
            id: MessageId::new(id),
            content: vec![UserContentBlock::Text(TextBlock {
                text: text.to_owned(),
            })],
            source: UserSource::Human,
            kind: InboundKind::Message,
            timestamp: None,
        })
    }

    #[test]
    fn appends_preserve_order_and_keyed_lookup() {
        let mut ledger = WorkingSet::new();
        assert!(ledger.is_empty());
        ledger.commit(user("a", "one")).expect("append a");
        ledger.commit(user("b", "two")).expect("append b");
        assert_eq!(ledger.len(), 2);
        assert_eq!(
            ledger.get(&MessageId::new("a")).map(message_id_of),
            Some(MessageId::new("a"))
        );
        assert_eq!(
            ledger
                .active_messages()
                .iter()
                .map(message_id_of)
                .collect::<Vec<_>>(),
            vec![MessageId::new("a"), MessageId::new("b")]
        );
        assert!(ledger.get(&MessageId::new("ghost")).is_none());
    }

    #[test]
    fn duplicate_message_ids_are_rejected() {
        let mut ledger = WorkingSet::new();
        ledger.commit(user("a", "one")).expect("append");
        assert_eq!(
            ledger.commit(user("a", "again")).expect_err("duplicate"),
            WorkingSetError::DuplicateMessageId(MessageId::new("a"))
        );
        assert_eq!(ledger.len(), 1);
    }

    #[test]
    fn read_instrumentation_separates_keyed_reads_from_enumerations() {
        let mut ledger = WorkingSet::new();
        ledger.commit(user("a", "one")).expect("append");
        ledger.reads.reset();
        assert_eq!(ledger.reads.keyed_reads(), 0);
        assert_eq!(ledger.reads.enumerations(), 0);
        let _ = ledger.get(&MessageId::new("a"));
        let _ = ledger.contains(&MessageId::new("a"));
        assert_eq!(ledger.reads.keyed_reads(), 2);
        assert_eq!(ledger.reads.enumerations(), 0);
        let _ = ledger.active_messages();
        assert_eq!(ledger.reads.enumerations(), 1);
    }
}
#[cfg(test)]
mod prefix_tests {
    use super::*;
    fn id(s: &str) -> MessageId {
        MessageId::new(s)
    }
    fn body(s: &str) -> MessageBlock {
        use rustx_transcript::message::types::{InboundKind, UserMessageBlock, UserSource};

        MessageBlock::User(UserMessageBlock {
            id: id(s),
            content: Vec::new(),
            source: UserSource::Human,
            kind: InboundKind::Message,
            timestamp: None,
        })
    }
    fn selected(s: &str) -> CanonicalSelection {
        let mut result = CanonicalSelection::default();
        result.append(Arc::new(body(s).into()));
        result
    }
    #[test]
    fn append_order_and_contiguous_revision_are_exact() {
        let mut cache = WorkingSet::new();
        assert_eq!(cache.revision(), SurfaceRevision::INITIAL);
        for (i, s) in ["a", "b", "c"].into_iter().enumerate() {
            assert_eq!(
                {
                    cache.commit(body(s)).unwrap();
                    cache.revision()
                },
                SurfaceRevision::new(i as u64 + 1)
            );
        }
        assert_eq!(cache.active_ids(), [id("a"), id("b"), id("c")]);
        assert_eq!(cache.ids_at(cache.revision()).unwrap(), cache.active_ids());
    }
    #[test]
    fn rejected_duplicate_never_advances_cache_or_history() {
        let mut cache = WorkingSet::new();
        cache.commit(body("a")).unwrap();
        let head = cache.snapshot();
        assert_eq!(
            cache.commit(body("a")),
            Err(WorkingSetError::DuplicateMessageId(id("a")))
        );
        assert_eq!(cache.snapshot(), head);
        assert_eq!(cache.len(), 1);
    }
    #[test]
    fn append_reconstruction_preserves_earlier_canonical_prefix() {
        let mut cache = WorkingSet::new();
        cache.commit(body("a")).unwrap();
        let before = cache.revision();
        cache.commit(body("b")).unwrap();
        assert_eq!(cache.ids_at(before).unwrap(), [id("a")]);
        assert_eq!(
            cache.ids_at(SurfaceRevision::INITIAL).unwrap(),
            Vec::<MessageId>::new()
        );
        assert!(cache.ids_at(SurfaceRevision::new(3)).is_err());
    }
    #[test]
    fn hydrated_cache_reads_only_retained_hot_append_suffix() {
        let mut cache = WorkingSet::at_head(selected("retained"), SurfaceRevision::new(100), 7);
        cache.commit(body("new")).unwrap();
        assert_eq!(
            cache.ids_at(SurfaceRevision::new(100)).unwrap(),
            [id("retained")]
        );
        assert_eq!(
            cache.ids_at(SurfaceRevision::new(101)).unwrap(),
            [id("retained"), id("new")]
        );
        assert!(cache.ids_at(SurfaceRevision::new(99)).is_err());
        cache.reads.reset();
        let _ = cache.snapshot();
        assert_eq!(cache.reads.history_enumerations(), 0);
    }

    #[test]
    fn surface_history_does_not_retain_duplicate_identity_owners() {
        use rustx_transcript::message::types::{
            InboundKind, MessageBlock, UserMessageBlock, UserSource,
        };
        use std::sync::Arc;

        let first = MessageId::new("surface-owner-first");
        let mut surface = WorkingSet::new();
        let mut identities = Vec::new();
        for count in 1..=4096 {
            let id = if count == 1 {
                first.clone()
            } else {
                MessageId::new(format!("surface-owner-{count}"))
            };
            identities.push(Arc::downgrade(&id.0));
            surface
                .commit(MessageBlock::User(UserMessageBlock {
                    id,
                    content: Vec::new(),
                    source: UserSource::Human,
                    kind: InboundKind::Message,
                    timestamp: None,
                }))
                .unwrap();
            if ![32, 512, 4096].contains(&count) {
                continue;
            }
            assert_eq!(Arc::strong_count(&first.0), 3, "history={count}");
            assert_eq!(
                identities
                    .iter()
                    .map(std::sync::Weak::strong_count)
                    .sum::<usize>(),
                2 * count + 1,
                "only the body and selection index retain each historical identity"
            );
            let operations = surface.active_ids();
            assert_eq!(operations.len(), count);
            assert_eq!(
                Arc::strong_count(&first.0),
                4,
                "explicit audit owns its result"
            );
            drop(operations);
            assert_eq!(Arc::strong_count(&first.0), 3);
            assert_eq!(
                surface.ids_at(SurfaceRevision::new(1)).unwrap().as_slice(),
                std::slice::from_ref(&first)
            );
        }
        let revision = surface.revision();
        let hydrated = WorkingSet::at_head(surface.snapshot().messages, revision, 7);
        drop(surface);
        assert_eq!(
            Arc::strong_count(&first.0),
            3,
            "bootstrap stores a prefix length, not copied IDs"
        );
        assert_eq!(
            identities
                .iter()
                .map(std::sync::Weak::strong_count)
                .sum::<usize>(),
            2 * 4096 + 1
        );
        assert_eq!(hydrated.retained, hydrated.len());
        assert_eq!(hydrated.ids_at(revision).unwrap().len(), 4096);
        assert!(
            hydrated
                .ids_at(SurfaceRevision::new(revision.get() - 1))
                .is_err()
        );
    }
}
