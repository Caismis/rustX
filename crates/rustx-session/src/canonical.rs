//! Message Ledger, Conversation Surface, and transcript spine.

use crate::AdoptedBatch;
use crate::stream::PublicationFrame;
use crate::stream::PublicationStreamStart;
use crate::working_set::{SurfaceOp, SurfaceRevision};
use rustx_events::types::RuntimeEventEnvelope;
use rustx_identity::ConversationId;
use rustx_identity::MessageId;
use rustx_transcript::message::types::{MessageBlock, UserMessageBlock};
use serde::{Deserialize, Serialize};

use crate::StoreError;

/// The default bounded page used when a session view first attaches.
pub const TRANSCRIPT_BOOTSTRAP_PAGE_LIMIT: usize = 64;

/// The largest page a transcript reader may request in one response.
pub const TRANSCRIPT_PAGE_LIMIT_MAX: usize = 256;

use rustx_transcript::durable::canonical::TranscriptCursor;

/// The transcript position allocated by one durable canonical-message
/// transition.  A `None` receipt is intentional for durable context messages,
/// which remain model history but are hidden from the ordinary transcript.
#[derive(Debug, Clone, PartialEq)]
pub struct TranscriptCommitReceipt {
    pub transcript_cursor: Option<TranscriptCursor>,
    pub ledger_position: u64,
    pub ordinal: u64,
    /// Live readers share one batch. Detached commits return positions only.
    pub observation: Option<std::sync::Arc<CanonicalObservationBatch>>,
}

/// One accepted model output and its optional no-tool inbox boundary.
/// The native store commits these facts together before any receipt is released.
pub struct ModelTurnSettlement<'a> {
    /// Calls authorized to start with canonical acceptance.
    pub start_tools: &'a [crate::work::ToolStart],
    pub batch: crate::work::BatchPolicy<'a>,
    pub stop_hooks: Option<&'a crate::hooks::HookOccurrence>,
    /// Exact request generation, admitted with its first durable output.
    pub start: &'a PublicationStreamStart,
    /// Structurally validated completion of that stream's request.
    pub provider: RuntimeEventEnvelope,
    /// Final pending frames, including a terminal-only frame when empty.
    pub frames: &'a [PublicationFrame],
    /// Prepared canonical Assistant.
    pub assistant: &'a MessageBlock,
    /// Canonical acceptance event for that Assistant.
    pub canonical: RuntimeEventEnvelope,
}

/// The latest committed Code Mode snapshot on the selected Session branch.
#[derive(Debug, Default, PartialEq)]
pub struct CodeModeStore {
    /// Immutable Ledger entry from which these values were read.
    pub position: Option<u64>,
    pub values: std::collections::BTreeMap<String, serde_json::Value>,
}

/// Retain snapshot JSON by one-based canonical ordinal. Ordinals survive
/// destination identity remapping and let a subsequent fork cut earlier again.
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct CodeModeStoreHistory(pub(crate) std::collections::BTreeMap<usize, std::sync::Arc<str>>);

pub(crate) fn store_owner(
    message: &MessageBlock,
) -> Option<&rustx_transcript::message::types::ToolCallOccurrenceRef> {
    match message {
        MessageBlock::Tool(tool)
            if tool.tool_id.as_str() == rustx_transcript::tools::types::CODE_MODE_TOOL_ID
                && matches!(
                    tool.result.status,
                    rustx_transcript::tools::types::ToolExecutionStatus::Success
                ) =>
        {
            Some(&tool.occurrence)
        }
        _ => None,
    }
}

/// One bounded snapshot for the entire atomic batch, attached to the last
/// successful script that changed it. No value enters model-facing content.
pub struct CodeModeStoreCommit {
    pub owner: rustx_transcript::message::types::ToolCallOccurrenceRef,
    pub snapshot: CodeModeStore,
}

pub struct ToolOutput {
    pub message: rustx_transcript::message::types::ToolMessageBlock,
    /// Executor facts to publish with a new result. A sibling may have already committed.
    pub completion: Option<Vec<rustx_events::types::RuntimeEvent>>,
}

/// In-memory call coordinates issued with the model commit or opened by its task.
pub struct ToolOrder {
    pub(crate) conversation: ConversationId,
    pub(crate) attempt: rustx_identity::AttemptId,
    pub(crate) turn: rustx_identity::TurnId,
    pub(crate) ledger_position: u64,
    pub(crate) calls: Vec<IssuedCall>,
}

pub(crate) struct IssuedCall {
    pub occurrence: rustx_transcript::message::types::ToolCallOccurrenceRef,
    pub id: rustx_identity::ToolCallId,
    pub tool: rustx_identity::ToolId,
    pub published: Option<crate::work::PublishedResult>,
}

impl ToolOrder {
    #[must_use]
    pub fn occurrence(
        &self,
        index: usize,
    ) -> &rustx_transcript::message::types::ToolCallOccurrenceRef {
        &self.calls[index].occurrence
    }

    #[must_use]
    pub fn call_count(&self) -> usize {
        self.calls.len()
    }
}

pub struct ToolRound {
    pub order: ToolOrder,
    pub outputs: Vec<ToolOutput>,
    pub code_mode_store: Option<CodeModeStoreCommit>,
    pub advance: bool,
}

/// Receipts from one successful native model-output COMMIT.
pub struct CommittedModelTurn {
    pub outcome: TurnOutcome,
    /// Ordered provider completion fact.
    pub provider: RuntimeEventEnvelope,
    /// Ordered canonical acceptance fact.
    pub canonical: RuntimeEventEnvelope,
    /// Exact canonical content receipt.
    pub canonical_receipt: TranscriptCommitReceipt,
}

pub enum TurnOutcome {
    Text(Box<CommittedModelTurnBoundary>),
    Tools {
        order: ToolOrder,
        intents: Vec<RuntimeEventEnvelope>,
    },
}

pub struct CommittedModelTurnBoundary {
    pub turn_completed: RuntimeEventEnvelope,
    pub next: TextOutcome,
}

pub enum TextOutcome {
    Complete(Box<RuntimeEventEnvelope>),
    Stop(rustx_transcript::hooks::StopBoundary),
    Adopted(Box<AdoptedBatch>),
    Staged(crate::PendingBatch),
}

#[derive(Debug, Clone, PartialEq)]
pub struct CanonicalObservationBatch {
    pub tool_results: Vec<crate::observation::NativeToolResultCommit>,
    pub source_unavailable: bool,
    pub todos: Option<NativeTodoObservation>,
    pub read_cut: crate::observation::ObservationReadCut,
    pub first_position: u64,
    pub last_position: u64,
    pub count: u64,
    /// At most eight new descriptors, ordered by ledger position within this commit.
    pub head: Vec<crate::observation::MessageHeader>,
    pub human_activity_at: Option<chrono::DateTime<chrono::Utc>>,
    pub has_opening_user: bool,
    pub first_human_position: Option<u64>,
    pub opening_preview: Option<String>,
}

/// The first committed ordinary Human occurrence, read from native canonical metadata.
/// A missing text outcome is permanent for this occurrence; later messages never replace it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FirstHumanSource {
    pub conversation_id: ConversationId,
    pub message_id: MessageId,
    pub position: u64,
    pub text: Option<String>,
    pub local: bool,
    pub eligible: bool,
}

/// Finite display head of one canonical Todo publication; the original list
/// remains in its immutable native tool-result source.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct NativeTodoObservation {
    pub source_ledger_position: u64,
    pub snapshot: rustx_transcript::tools::todo::TodoSnapshot,
    pub total: u64,
    pub loaded: u64,
    pub next_offset: Option<u64>,
}

/// Original provider JSON bytes retained for a canonical Tool call through lineage.
/// This is transient representation-copy input, not a second history owner.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CanonicalRawToolArguments {
    pub message_id: MessageId,
    pub block_index: rustx_transcript::message::types::ContentBlockIndex,
    pub bytes: Vec<u8>,
}

/// Immutable canonical history and native lineage provenance for a new conversation.
/// Canonical append operations preserve historical boundaries. Checkpoint content
/// and activation provenance are carried independently, together with original
/// raw Tool argument bytes; compaction never manufactures canonical messages.
#[derive(Debug, Clone, PartialEq)]
pub struct LineageSeed {
    addresses: crate::reading::InheritedAddresses,
    inbound_receipts: crate::reading::InboundReceipts,
    child_reports: crate::reading::ChildReports,
    code_mode_history: CodeModeStoreHistory,
    raw_tool_arguments: Vec<CanonicalRawToolArguments>,
    projections: crate::projection::LineageProjections,
    canonical: Vec<MessageBlock>,
    completed_responses: Vec<crate::response::CompletedResponseProvenance>,
    turns: Vec<crate::reading::TurnReadingProvenance>,
    adopted_batches: Vec<std::ops::RangeInclusive<usize>>,
}

impl LineageSeed {
    #[must_use]
    pub fn with_addresses(mut self, addresses: &crate::reading::InheritedAddresses) -> Self {
        self.addresses.clone_from(addresses);
        self
    }

    #[must_use]
    pub fn addresses(&self) -> &crate::reading::InheritedAddresses {
        &self.addresses
    }
    pub fn with_inbound_receipts(
        mut self,
        receipts: &crate::reading::InboundReceipts,
    ) -> Result<Self, StoreError> {
        for (&ordinal, &receipt) in receipts.range(..=self.canonical.len()) {
            if !matches!(ordinal.checked_sub(1).and_then(|i| self.canonical.get(i)),
                Some(MessageBlock::User(user)) if user.source != rustx_transcript::message::types::UserSource::Human)
            {
                return Err(StoreError::InvalidReference(
                    "producer receipt without inbound message".into(),
                ));
            }
            self.inbound_receipts.insert(ordinal, receipt);
        }
        Ok(self)
    }

    #[must_use]
    pub fn inbound_receipts(&self) -> &crate::reading::InboundReceipts {
        &self.inbound_receipts
    }

    /// Retain archived child results by ordinal, which survives ID remapping.
    pub fn with_child_reports(
        mut self,
        reports: &crate::reading::ChildReports,
    ) -> Result<Self, StoreError> {
        for (&ordinal, report) in reports.range(..=self.canonical.len()) {
            if report.archive.is_none()
                || !matches!(ordinal.checked_sub(1).and_then(|i| self.canonical.get(i)),
                Some(MessageBlock::User(user)) if matches!(user.source, rustx_transcript::message::types::UserSource::Agent { .. }))
            {
                return Err(StoreError::InvalidReference(
                    "missing archived child publication".into(),
                ));
            }
            self.child_reports.insert(ordinal, report.clone());
        }
        Ok(self)
    }

    #[must_use]
    pub fn child_reports(&self) -> &crate::reading::ChildReports {
        &self.child_reports
    }

    /// Retain private snapshots only for successful scripts in this prefix.
    ///
    /// # Errors
    /// Rejects a snapshot without a matching successful Code Mode result.
    pub fn with_code_mode_history(
        mut self,
        history: &CodeModeStoreHistory,
    ) -> Result<Self, StoreError> {
        let mut retained = CodeModeStoreHistory::default();
        for (&ordinal, json) in history.0.range(..=self.canonical.len()) {
            if ordinal
                .checked_sub(1)
                .and_then(|index| self.canonical.get(index))
                .and_then(store_owner)
                .is_none()
            {
                return Err(StoreError::InvalidReference(
                    "Code Mode snapshot has no successful canonical result".into(),
                ));
            }
            retained.0.insert(ordinal, json.clone());
        }
        self.code_mode_history = retained;
        Ok(self)
    }

    #[must_use]
    pub fn code_mode_history(&self) -> &CodeModeStoreHistory {
        &self.code_mode_history
    }

    /// Validates exact original JSON against its immutable canonical Tool payload.
    /// # Errors
    /// Rejects absent/repeated sources, invalid UTF-8 and mismatched settled JSON.
    pub fn with_raw_tool_arguments(
        mut self,
        raw: Vec<CanonicalRawToolArguments>,
    ) -> Result<Self, StoreError> {
        let mut seen = std::collections::BTreeSet::new();
        for item in &raw {
            let canonical = self
                .canonical
                .iter()
                .find(|message| message.id() == &item.message_id);
            let Some(MessageBlock::Assistant(assistant)) = canonical else {
                return Err(StoreError::InvalidReference(
                    "raw Tool source is not canonical Assistant".into(),
                ));
            };
            let Some(rustx_transcript::message::types::AssistantContentBlock::ToolCall(call)) =
                assistant.content.get(item.block_index.get() as usize)
            else {
                return Err(StoreError::InvalidReference(
                    "raw Tool source block unavailable".into(),
                ));
            };
            let interrupted =
                assistant.aborted && call.arguments.is_null() && call.arguments_error.is_none();
            let matches = if interrupted {
                !item.bytes.is_empty() && std::str::from_utf8(&item.bytes).is_ok()
            } else {
                serde_json::from_slice::<serde_json::Value>(&item.bytes)
                    .as_ref()
                    .ok()
                    == Some(&call.arguments)
            };
            if !matches || !seen.insert((item.message_id.clone(), item.block_index)) {
                return Err(StoreError::InvalidReference(
                    "raw Tool representation differs from canonical arguments".into(),
                ));
            }
        }
        self.raw_tool_arguments = raw;
        Ok(self)
    }
    #[must_use]
    pub fn raw_tool_arguments(&self) -> &[CanonicalRawToolArguments] {
        &self.raw_tool_arguments
    }

    /// The canonical log in append order, including retired messages.
    #[must_use]
    pub fn history(canonical: Vec<MessageBlock>) -> Self {
        Self {
            addresses: crate::reading::InheritedAddresses::default(),
            inbound_receipts: crate::reading::InboundReceipts::new(),
            child_reports: crate::reading::ChildReports::new(),
            code_mode_history: CodeModeStoreHistory::default(),
            projections: crate::projection::LineageProjections::default(),
            canonical,
            completed_responses: Vec::new(),
            turns: Vec::new(),
            raw_tool_arguments: Vec::new(),
            adopted_batches: Vec::new(),
        }
    }

    /// Replay append-only Surface operations in canonical commit order.
    ///
    /// # Errors
    /// Rejects missing, reordered, or repeated canonical identities.
    pub fn replayed(
        canonical: Vec<MessageBlock>,
        surface_history: Vec<SurfaceOp>,
    ) -> Result<Self, StoreError> {
        if canonical.len() != surface_history.len() {
            return Err(StoreError::InvalidReference(
                "seeded Surface and Ledger lengths differ".into(),
            ));
        }
        let mut seen = std::collections::HashSet::with_capacity(canonical.len());
        for (message, SurfaceOp::Append { message_id }) in canonical.iter().zip(surface_history) {
            if message.id() != &message_id || !seen.insert(message.id()) {
                return Err(StoreError::InvalidReference(format!(
                    "invalid or repeated seeded Surface identity {message_id}"
                )));
            }
        }
        Ok(Self::history(canonical))
    }

    /// Keep the shared placement boundaries of the retained canonical messages.
    ///
    /// # Errors
    /// Rejects unordered, overlapping, or out-of-range batches.
    pub fn with_adopted_batches(
        mut self,
        batches: Vec<std::ops::RangeInclusive<usize>>,
    ) -> Result<Self, StoreError> {
        let mut prior = 0;
        for batch in &batches {
            if *batch.start() <= prior
                || batch.start() >= batch.end()
                || *batch.end() > self.canonical.len()
            {
                return Err(StoreError::InvalidReference(
                    "invalid inherited adoption boundary".into(),
                ));
            }
            prior = *batch.end();
        }
        self.adopted_batches = batches;
        Ok(self)
    }

    #[must_use]
    pub fn adopted_batches(&self) -> &[std::ops::RangeInclusive<usize>] {
        &self.adopted_batches
    }

    /// Immutable destination-owned checkpoint timeline for future forks of this seed.
    /// # Errors
    /// Rejects incompatible source boundaries, scopes, ordering or checkpoint integrity.
    pub fn with_projections(
        mut self,
        projections: crate::projection::LineageProjections,
    ) -> Result<Self, StoreError> {
        let mut previous = rustx_model::context::checkpoint::ProjectionActivationId(0);
        for checkpoint in projections.iter() {
            let checkpoint = checkpoint?;
            checkpoint.candidate.validate_budget()?;
            if checkpoint.activation.activation <= previous
                || checkpoint.activation.destination_installation.is_none()
            {
                return Err(StoreError::InvalidReference(
                    "invalid inherited projection timeline".into(),
                ));
            }
            previous = checkpoint.activation.activation;
        }
        self.projections = projections;
        Ok(self)
    }
    #[must_use]
    pub fn projections(&self) -> &crate::projection::LineageProjections {
        &self.projections
    }

    /// Attach immutable response provenance to this seed's exact canonical identities.
    /// # Errors
    /// Rejects duplicate/non-final Assistant anchors or invalid preceding input.
    pub fn with_completed_responses(
        mut self,
        responses: Vec<crate::response::CompletedResponseProvenance>,
    ) -> Result<Self, StoreError> {
        let mut seen = std::collections::BTreeSet::new();
        let mut process_members = std::collections::BTreeSet::new();
        for response in &responses {
            let closing = self.canonical.iter().position(|message| matches!(message,
                MessageBlock::Assistant(assistant) if assistant.id == response.closing_message_id
                && !assistant.content.iter().any(|block| matches!(block, rustx_transcript::message::types::AssistantContentBlock::ToolCall(_)))));
            let Some(closing) = closing.filter(|_| seen.insert(&response.closing_message_id))
            else {
                return Err(StoreError::InvalidReference(
                    "invalid or duplicate inherited response anchor".into(),
                ));
            };
            if !response
                .process_message_ids
                .contains(&response.closing_message_id)
                || response.process_message_ids.iter().any(|id| {
                    !process_members.insert(id)
                        || !self.canonical[..=closing].iter().any(|message| {
                            matches!(message,
                        MessageBlock::Assistant(assistant) if &assistant.id == id)
                        })
                })
            {
                return Err(StoreError::InvalidReference(
                    "invalid inherited process membership".into(),
                ));
            }
            if let Some(input) = &response.retry_message_id
                && !self.canonical[..closing].iter().any(|message| matches!(message,
                    MessageBlock::User(user) if user.id == *input && user.kind == rustx_transcript::message::types::InboundKind::Message)) {
                return Err(StoreError::InvalidReference("inherited Retry input is not a retained preceding User".into()));
            }
        }
        self.completed_responses = responses;
        Ok(self)
    }

    /// Attach native reading ownership; unowned canonical content creates no turn.
    /// # Errors
    /// Rejects duplicate owners, foreign/duplicate members and invalid terminal locations.
    pub fn with_turns(
        mut self,
        turns: Vec<crate::reading::TurnReadingProvenance>,
    ) -> Result<Self, StoreError> {
        let mut owners = std::collections::BTreeSet::new();
        let mut members = std::collections::BTreeSet::new();
        for turn in &turns {
            if let Some(reading) = turn
                .execution
                .as_ref()
                .and_then(|execution| execution.occupancy.as_ref())
            {
                reading
                    .validate()
                    .map_err(|message| StoreError::InvalidReference(message.into()))?;
            }
            let unique_owner =
                owners.insert((turn.id.conversation_id.clone(), turn.id.attempt_id.clone()));
            let valid_members = turn.process_message_ids.iter().all(|id| {
                members.insert(id.clone()) && self.canonical.iter().any(|message| {
                    matches!(message, MessageBlock::Assistant(message) if &message.id == id)
                })
            });
            let valid_predecessor = turn.preceding_message_id.as_ref().is_none_or(|id| {
                self.canonical
                    .iter()
                    .any(|message| crate::working_set::message_id_of(message) == *id)
            });
            let valid_prompt = turn.prompt_message_id.as_ref().is_none_or(|id| {
                self.canonical.iter().any(
                    |message| matches!(message, MessageBlock::User(message) if &message.id == id),
                )
            });
            let valid_location = !turn.process_message_ids.is_empty()
                || !matches!(
                    turn.outcome,
                    crate::reading::InheritedTurnOutcome::IncompleteAtCut
                        | crate::reading::InheritedTurnOutcome::Completed
                );
            if !unique_owner
                || !valid_members
                || !valid_predecessor
                || !valid_prompt
                || !valid_location
            {
                return Err(StoreError::InvalidReference(
                    "invalid inherited turn provenance".into(),
                ));
            }
        }
        self.turns = turns;
        Ok(self)
    }

    #[must_use]
    pub fn turns(&self) -> &[crate::reading::TurnReadingProvenance] {
        &self.turns
    }

    /// Finalized historical responses; not destination execution evidence.
    #[must_use]
    pub fn completed_responses(&self) -> &[crate::response::CompletedResponseProvenance] {
        &self.completed_responses
    }

    /// The seeded Ledger cut, in canonical commit order.
    #[must_use]
    pub fn canonical(&self) -> &[MessageBlock] {
        &self.canonical
    }
}

/// The bounded current working set loaded from the durable Conversation
/// Surface at runtime bootstrap.
///
/// Historical Surface operations remain in the durable store. The runtime
/// only needs the current active identity order and the immutable head
/// metadata for its normal hot path.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DurableConversationHead {
    /// The current immutable Surface revision.
    pub revision: SurfaceRevision,
    /// The current compaction generation.
    pub compaction_generation: u64,
    /// Current active `MessageIds` in model-visible order.
    pub active_message_ids: Vec<MessageId>,
}

/// One retained Surface revision in which a canonical user message first
/// appears. Backends return these boundaries directly so callers do not need
/// to materialize every historical Surface revision.
#[derive(Debug, Clone, PartialEq)]
pub struct SurfaceUserMessageBoundary {
    /// The first retained Surface revision containing the message.
    pub surface_revision: SurfaceRevision,
    /// The canonical user message body.
    pub message: UserMessageBlock,
}

/// A bounded page of retained user-message boundaries.
#[derive(Debug, Clone, PartialEq)]
pub struct SurfaceUserMessageBoundaryPage {
    /// The requested boundary rows.
    pub boundaries: Vec<SurfaceUserMessageBoundary>,
    /// Offset for the next page, when more rows exist.
    pub next_offset: Option<usize>,
}

/// A page of durable canonical messages.
#[derive(Debug, Clone, PartialEq)]
pub struct CanonicalMessagePage {
    /// Messages in stable Ledger commit order.
    pub messages: Vec<MessageBlock>,
    /// The last Ledger position in this page, when non-empty.
    pub next_position: Option<u64>,
}

/// One item in the derived durable transcript read model.
///
/// The item carries bodies only in the bounded read result. Durable storage
/// keeps the body in its owning Message Ledger, publication-audit, or Event
/// Journal domain and stores only a reference in the transcript ordering
/// spine.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case", deny_unknown_fields)]
pub enum TranscriptItem {
    /// Minimal retained lineage terminal, not a copied Event Journal.
    InheritedTurn {
        provenance: crate::reading::TurnReadingProvenance,
    },
    /// Terminal execution fact, resolved from its Event Journal owner.
    AttemptTerminal { event: RuntimeEventEnvelope },
    /// A user, Assistant, or Tool message resolved from the canonical owner.
    Message {
        /// The canonical or durably accepted message body.
        message: MessageBlock,
    },
    /// A historical requested interaction audit fact.
    InteractionRequested {
        /// The Event Journal envelope that owns the audit body.
        event: RuntimeEventEnvelope,
    },
    /// A historical settled interaction audit fact.
    InteractionSettled {
        /// The Event Journal envelope that owns the audit body.
        event: RuntimeEventEnvelope,
    },
    /// A direct Workflow present commit with its own journal address.
    WorkflowDelivery { event: RuntimeEventEnvelope },
    /// A Session-level configuration commit between Attempts.
    ConfigurationApplied {
        /// The Event Journal envelope that owns the change summary.
        event: RuntimeEventEnvelope,
    },
}

/// One ordered item in a bounded transcript page.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct TranscriptEntry {
    /// Native call/result association resolved from the canonical ledger.
    pub tool_calls: Vec<TranscriptTool>,
    /// The stable exclusive cursor for this item.
    pub cursor: TranscriptCursor,
    /// The resolved read-model item.
    pub item: TranscriptItem,
}

/// One canonical call and its optional committed result, never client-assembled.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct TranscriptTool {
    /// Canonical Assistant identity; provider call IDs can repeat across history.
    pub message_id: MessageId,
    /// Exact content position inside that Assistant.
    pub block_index: rustx_transcript::message::types::ContentBlockIndex,
    pub call: rustx_transcript::tools::types::ToolCall,
    pub result: Option<rustx_transcript::tools::types::ToolExecutionResult>,
}

/// A bounded page of the derived durable transcript.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct TranscriptPage {
    /// Last position of the immutable lineage seed, including terminal-only turns.
    /// Zero denotes an empty inherited prefix.
    pub inherited_through: TranscriptCursor,
    /// Items in chronological order within this page.
    pub entries: Vec<TranscriptEntry>,
    /// The cursor to pass as `before` for the next older page.
    pub next_cursor: Option<TranscriptCursor>,
}

/// One finite durable inspection seed, copied from a single database read cut.
/// Journal folding and decorations happen later through this fixed frontier.
pub struct InspectionSeed {
    pub messages: Vec<MessageBlock>,
    pub canonical: Vec<MessageBlock>,
    pub transcript: TranscriptPage,
    pub journal_through: u64,
}

/// Immutable membership evidence captured by the semantic projection. Mutable
/// pending bodies are copied; canonical/audit bodies retain their durable owner.
#[derive(Debug, Clone)]
pub struct TranscriptSnapshotCut {
    pub bootstrap_through: u64,
    pub journal_through: u64,
    pub messages: Vec<MessageId>,
    pub pending: Vec<(TranscriptCursor, UserMessageBlock)>,
}

impl crate::Session {
    /// Commits a structurally atomic canonical batch and all corresponding
    /// committed-message events in one `SQLite` transaction.
    pub fn append_canonical_batch_with_events(
        &self,
        messages: &[MessageBlock],
        events: &[RuntimeEventEnvelope],
    ) -> Result<(Vec<RuntimeEventEnvelope>, Vec<TranscriptCommitReceipt>), StoreError> {
        self.append_tool_messages(messages, events, crate::hooks::ToolBatchHooks::None)
    }
}

/// Primary ownership of one exact canonical tool result.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CanonicalToolResultOwner {
    /// The immutable canonical Assistant identity.
    pub assistant_message_id: MessageId,
    /// The exact primary Attempt that committed that Assistant.
    pub attempt_id: rustx_identity::AttemptId,
}
