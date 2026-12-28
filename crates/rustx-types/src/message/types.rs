//! The canonical conversation model.
//!
//! The canonical conversation contains exactly three top-level message roles:
//! [`MessageBlock::User`], [`MessageBlock::Assistant`], and
//! [`MessageBlock::Tool`]. These three semantics are frozen; provider
//! roles such as `OpenAI`'s `developer` are adapter concerns, not canonical
//! roles, and are never mapped to a fifth role.
//!
//! Role and provenance are separate: a `UserMessageBlock` means inbound
//! information supplied to the current agent, regardless of whether a human,
//! another agent, the fleet, an external system, or the runtime produced it.
//! Streaming deltas are `ModelEvent` facts and never become message blocks;
//! only completed generations are committed as `AssistantMessageBlock` values.

use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};

use crate::context::status::{TimeReminderReason, TodoReminderReason};
use crate::message::content::{FileReference, ImageReference, TextBlock};
use crate::runtime::continuation::ProviderContinuationState;
use crate::runtime::identity::{
    AgentId, CertifiedExtensionIdentity, MessageId, ToolCallId, ToolId,
};
use crate::tools::types::{ToolCall, ToolExecutionResult};

/// The canonical conversation message.
///
/// The `role` discriminator is stable: `user`, `assistant`, `tool`.
/// No additional top-level role exists.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "role", rename_all = "snake_case")]
#[derive(schemars::JsonSchema)]
pub enum MessageBlock {
    /// Inbound information supplied to the current agent.
    User(UserMessageBlock),
    /// One completed model generation produced by the current agent.
    Assistant(AssistantMessageBlock),
    /// The result of one tool call produced by the current agent.
    Tool(ToolMessageBlock),
}

impl MessageBlock {
    #[must_use]
    pub const fn is_aborted_assistant(&self) -> bool {
        matches!(self, Self::Assistant(assistant) if assistant.aborted)
    }

    /// The durable identity of this canonical message.
    ///
    /// Canonical messages are immutable Ledger facts keyed by this identity,
    /// so equal identities imply equal content: comparing identities is a
    /// sound and cheap way to decide whether two projections share a prefix.
    #[must_use]
    pub const fn id(&self) -> &MessageId {
        match self {
            Self::User(user) => &user.id,
            Self::Assistant(assistant) => &assistant.id,
            Self::Tool(tool) => &tool.id,
        }
    }

    /// Returns the structured generation descriptor when this is a canonical
    /// Agent Status message.
    #[must_use]
    pub fn agent_status_metadata(&self) -> Option<&AgentStatusGenerationMetadata> {
        match self {
            Self::User(user) => match &user.kind {
                InboundKind::Context(kind) => kind.agent_status_metadata(),
                InboundKind::Message
                | InboundKind::Inject
                | InboundKind::Actionable
                | InboundKind::RequiredResult
                | InboundKind::QueuedMessage
                | InboundKind::GoalContinuation(_) => None,
            },
            Self::Assistant(_) | Self::Tool(_) => None,
        }
    }

    /// Whether this canonical message belongs to the Agent Status context
    /// family.
    #[must_use]
    pub fn is_agent_status(&self) -> bool {
        matches!(
            self,
            Self::User(UserMessageBlock {
                kind: InboundKind::Context(ContextKind::AgentStatus(_)),
                ..
            })
        )
    }
}

/// A stable index identifying one content block within the ordered content
/// list of the canonical message being assembled.
///
/// Streaming facts (text deltas, reasoning deltas, provider continuation
/// state, tool-call content) reference the block they belong to by this
/// index, so interleaved and multiple blocks remain unambiguous without
/// exposing any provider-specific block id type.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(transparent)]
#[derive(schemars::JsonSchema)]
pub struct ContentBlockIndex(u32);

impl ContentBlockIndex {
    /// Creates an index from a raw value.
    #[must_use]
    pub const fn new(index: u32) -> Self {
        Self(index)
    }

    /// Returns the raw index value.
    #[must_use]
    pub const fn get(self) -> u32 {
        self.0
    }
}

impl core::fmt::Display for ContentBlockIndex {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        write!(f, "{}", self.0)
    }
}

/// Inbound information supplied to the current agent.
///
/// A `UserMessageBlock` does not necessarily mean a human spoke: it is the
/// canonical home for anything inbound, including messages from other agents
/// (with [`UserSource::Agent`] provenance). Compaction summaries instead belong
/// to immutable model-context checkpoints. An inbound block
/// must never become `AssistantMessageBlock` or `ToolMessageBlock`, which are
/// reserved for output and actions of the current agent.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema)]
pub struct UserMessageBlock {
    /// Durable message identity.
    pub id: MessageId,
    /// The inbound content.
    pub content: Vec<UserContentBlock>,
    /// Provenance: who supplied the inbound information.
    pub source: UserSource,
    /// Typed kind of inbound information.
    #[serde(default)]
    pub kind: InboundKind,
    /// The persisted UTC instant associated with the inbound message, when
    /// the producer supplied one.
    ///
    /// An ordinary asynchronously delivered inbound message
    /// ([`InboundKind::Message`]) carries the persisted instant of its
    /// delivery; the producer supplies the original timestamp explicitly and
    /// no wall-clock time is fabricated. Messages without a producer timestamp
    /// remain representable: the field
    /// defaults to `None` on deserialization and is omitted from the
    /// canonical encoding while absent.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub timestamp: Option<DateTime<Utc>>,
}

/// Provenance of inbound information.
///
/// Provenance is metadata; it never changes the message role.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
#[derive(schemars::JsonSchema)]
pub enum UserSource {
    /// A human user.
    Human,
    /// Another agent.
    Agent {
        /// Identity of the sending agent.
        agent_id: AgentId,
    },
    /// An ordinary peer. The address identifies the sender, never authority.
    Session { session_id: String, name: String },
    /// The fleet/control plane.
    Fleet,
    /// An external system.
    ExternalSystem,
    /// The runtime itself.
    Runtime,
    /// A certified extension. The identity is assigned by rustX during
    /// context admission; contributors never supply this provenance.
    Extension {
        /// The rustX-derived logical extension identity.
        contributor: CertifiedExtensionIdentity,
    },
}

impl UserSource {
    /// The provenance namespaces the canonical message contract exposes.
    /// Context Assembly can derive only `runtime` and `certified_extension`;
    /// the remaining namespaces belong to other core-owned inbound paths.
    pub const PROVENANCE_NAMESPACES: [&'static str; 7] = [
        "human",
        "agent",
        "session",
        "fleet",
        "external_system",
        "runtime",
        "certified_extension",
    ];
}

/// The cumulative native file-operation metadata of a typed projection summary
/// (Issue #140).
///
/// This is the trusted checkpoint metadata for *which files the retired history
/// read and which files it modified*. It is derived deterministically from
/// the canonical tool calls of the selected retired span — native
/// `read(path)` contributes a read, native `edit(path)` and `write(path)`
/// contribute a modification — merged with the metadata of every earlier
/// compaction summary inside that same span. It records conversation facts,
/// never current filesystem state: a path stays listed even when the file has
/// since been deleted, and the rendered `<read-files>`/`<modified-files>`
/// sections of the summary text are a model-visible projection of this value,
/// never its source.
///
/// The fields are private so every value, including one decoded from durable
/// JSON, satisfies the canonical invariants: both lists are unique and in
/// ascending byte order, and `read_files ∩ modified_files = ∅` (modification
/// wins over read).
///
/// ```compile_fail
/// use rustx_types::message::types::CompactionSummaryMetadata;
///
/// fn mutate(metadata: &mut CompactionSummaryMetadata) {
///     metadata.read_files = Vec::new();
/// }
/// ```
///
/// ```rust
/// use rustx_types::message::types::CompactionSummaryMetadata;
///
/// let metadata = CompactionSummaryMetadata::new(
///     vec!["a.rs".to_owned()],
///     vec!["b.rs".to_owned()],
/// )
/// .expect("canonical compaction metadata");
/// assert_eq!(metadata.read_files(), ["a.rs"]);
/// assert_eq!(metadata.modified_files(), ["b.rs"]);
/// ```
#[derive(Debug, Clone, PartialEq, Eq, Serialize, schemars::JsonSchema)]
pub struct CompactionSummaryMetadata {
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    read_files: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    modified_files: Vec<String>,
}

#[derive(Debug, Deserialize)]
struct CompactionSummaryMetadataRepr {
    #[serde(default)]
    read_files: Vec<String>,
    #[serde(default)]
    modified_files: Vec<String>,
}

impl<'de> Deserialize<'de> for CompactionSummaryMetadata {
    fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
    where
        D: serde::Deserializer<'de>,
    {
        let repr = CompactionSummaryMetadataRepr::deserialize(deserializer)?;
        Self::new(repr.read_files, repr.modified_files).map_err(serde::de::Error::custom)
    }
}

/// An invalid trusted cumulative compaction metadata value.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CompactionSummaryMetadataError {
    /// One path appeared more than once within a single list.
    DuplicatePath(String),
    /// A list was not in the canonical ascending byte order.
    NonCanonicalOrder {
        /// The path that appeared first.
        previous: String,
        /// The path that appeared after it.
        next: String,
    },
    /// One path appeared in both lists. Modification wins over read, so an
    /// overlapping value is never canonical.
    ReadModifiedOverlap(String),
}

impl core::fmt::Display for CompactionSummaryMetadataError {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        match self {
            Self::DuplicatePath(path) => {
                write!(f, "compaction summary metadata lists the path {path} twice")
            }
            Self::NonCanonicalOrder { previous, next } => write!(
                f,
                "compaction summary metadata paths are not in ascending order: \
                 {previous} precedes {next}"
            ),
            Self::ReadModifiedOverlap(path) => write!(
                f,
                "compaction summary metadata lists {path} as both read and modified"
            ),
        }
    }
}

impl std::error::Error for CompactionSummaryMetadataError {}

impl CompactionSummaryMetadata {
    /// Creates canonical metadata from already-canonical lists.
    ///
    /// The constructor validates, it never normalizes: both lists must be
    /// duplicate-free, in ascending byte order, and disjoint. Builders that
    /// hold unordered observations use
    /// [`CompactionSummaryMetadata::accumulate`].
    ///
    /// # Errors
    ///
    /// Returns the [`CompactionSummaryMetadataError`] of the first violated
    /// invariant.
    pub fn new(
        read_files: Vec<String>,
        modified_files: Vec<String>,
    ) -> Result<Self, CompactionSummaryMetadataError> {
        validate_ordered_unique(&read_files)?;
        validate_ordered_unique(&modified_files)?;
        for path in &modified_files {
            if read_files.binary_search(path).is_ok() {
                return Err(CompactionSummaryMetadataError::ReadModifiedOverlap(
                    path.clone(),
                ));
            }
        }
        Ok(Self {
            read_files,
            modified_files,
        })
    }

    /// The empty metadata of a compaction whose retired span performed no
    /// native file operation.
    #[must_use]
    pub const fn empty() -> Self {
        Self {
            read_files: Vec::new(),
            modified_files: Vec::new(),
        }
    }

    /// Accumulates the cumulative metadata of one new compaction.
    ///
    /// `inherited` carries the metadata of the earlier compaction summaries
    /// that are inside the selected retired span — and only those; a summary
    /// outside the selected span contributes nothing. The merge is set
    /// semantics over the lineage:
    ///
    /// ```text
    /// read     = inherited_read ∪ new_read
    /// modified = inherited_modified ∪ new_modified
    /// read    -= modified
    /// ```
    ///
    /// The result is canonical by construction: unique, ascending, disjoint.
    #[must_use]
    pub fn accumulate<'a>(
        inherited: impl IntoIterator<Item = &'a Self>,
        new_read: impl IntoIterator<Item = String>,
        new_modified: impl IntoIterator<Item = String>,
    ) -> Self {
        let mut read = std::collections::BTreeSet::new();
        let mut modified = std::collections::BTreeSet::new();
        for summary in inherited {
            read.extend(summary.read_files.iter().cloned());
            modified.extend(summary.modified_files.iter().cloned());
        }
        read.extend(new_read);
        modified.extend(new_modified);
        for path in &modified {
            read.remove(path);
        }
        Self {
            read_files: read.into_iter().collect(),
            modified_files: modified.into_iter().collect(),
        }
    }

    /// The files the retired lineage read without later modifying, in
    /// canonical ascending order.
    #[must_use]
    pub fn read_files(&self) -> &[String] {
        &self.read_files
    }

    /// The files the retired lineage modified, in canonical ascending order.
    #[must_use]
    pub fn modified_files(&self) -> &[String] {
        &self.modified_files
    }
}

fn validate_ordered_unique(paths: &[String]) -> Result<(), CompactionSummaryMetadataError> {
    for pair in paths.windows(2) {
        let [previous, next] = pair else {
            unreachable!("windows(2) yields exactly two elements");
        };
        if previous == next {
            return Err(CompactionSummaryMetadataError::DuplicatePath(
                previous.clone(),
            ));
        }
        if previous > next {
            return Err(CompactionSummaryMetadataError::NonCanonicalOrder {
                previous: previous.clone(),
                next: next.clone(),
            });
        }
    }
    Ok(())
}

/// Durable native trigger and its producer-local retry identity.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ProducerDelivery {
    pub trigger: ProducerTrigger,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub correlation: Option<String>,
}

/// Why a native producer submitted an input, independent of the receiver's lane.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum ProducerTrigger {
    Continuation,
    Actionable,
    Information,
    ScheduledPrompt,
}

impl ProducerTrigger {
    #[must_use]
    pub const fn inbound_kind(self) -> InboundKind {
        match self {
            Self::Continuation => InboundKind::RequiredResult,
            Self::Actionable => InboundKind::Actionable,
            Self::Information => InboundKind::Inject,
            Self::ScheduledPrompt => InboundKind::QueuedMessage,
        }
    }
}

/// Typed kind of inbound information.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
#[derive(schemars::JsonSchema)]
pub enum InboundKind {
    /// A producer result that steers a busy receiver or queues an independent turn.
    Actionable,
    /// Passive input for the next request. Never starts a turn by itself.
    Inject,
    /// Inline result with an outstanding obligation to continue at settlement.
    RequiredResult,
    /// Independent followup from a queue submission or an unconsumed result.
    /// Promotion and canonical adoption normalize this intent to `Message`.
    QueuedMessage,
    /// Ordinary autonomous inbound, tied to the pre-admission Goal revision.
    GoalContinuation(crate::goal::GoalRef),
    /// Steer the next safe step or start a turn when idle.
    #[default]
    Message,
    /// A model-visible context fact admitted through the rustX Context
    /// Assembly path.
    Context(ContextKind),
}

/// The stable identity of one code-owned Agent Status module.
///
/// This identity belongs to the canonical message layer because an active
/// Agent Status message must carry enough durable information for a later
/// Surface scan to identify the modules it contains. It is intentionally a
/// closed enum rather than extension metadata or a generic key/value field.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
#[derive(schemars::JsonSchema)]
pub enum AgentStatusModuleId {
    /// The Time module.
    Time,
    /// The Background module.
    Background,
    /// The conversation-owned Todo module.
    Todo,
    /// Visible Code Mode directory changes.
    CodeMode,
}

impl AgentStatusModuleId {
    /// The stable diagnostic and durable-storage name of this module.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Time => "time",
            Self::Background => "background",
            Self::Todo => "todo",
            Self::CodeMode => "code_mode",
        }
    }
}

/// One producer-local semantic receipt carried by an accepted contribution.
///
/// `key` identifies the reminder meaning (for example, the active Todo
/// reminder), while `fingerprint` identifies the bounded relevant state that
/// was actually presented. They are deliberately separate so a changed Todo
/// state does not become a different reminder kind.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ContributionEmission {
    /// Stable key for the reminder meaning.
    pub key: String,
    /// Fingerprint of the exact bounded relevant content.
    pub fingerprint: String,
}

impl ContributionEmission {
    /// Validates the bounded producer-local receipt before acceptance or commit.
    pub fn validate(&self) -> Result<(), String> {
        if self.key.is_empty()
            || self.key.len() > 128
            || self.fingerprint.is_empty()
            || self.fingerprint.len() > 128
        {
            return Err(
                "contribution key and fingerprint must be non-empty and at most 128 bytes".into(),
            );
        }
        Ok(())
    }
}

/// An invalid canonical Agent Status module membership.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AgentStatusMetadataError {
    /// A generation must contain at least one admitted module.
    EmptyModules,
    InconsistentEvidence,
    /// A module appeared more than once in the membership list.
    DuplicateModule(AgentStatusModuleId),
    /// Modules must use the closed semantic order (`Time`, `Background`, then
    /// `Todo`).
    NonCanonicalOrder {
        /// The module that appeared first.
        previous: AgentStatusModuleId,
        /// The module that appeared after it.
        next: AgentStatusModuleId,
    },
}

impl core::fmt::Display for AgentStatusMetadataError {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        match self {
            Self::InconsistentEvidence => f.write_str("invalid Agent Status reminder evidence"),
            Self::EmptyModules => f.write_str("an Agent Status generation must contain a module"),
            Self::DuplicateModule(module) => {
                write!(f, "Agent Status module {module:?} is duplicated")
            }
            Self::NonCanonicalOrder { previous, next } => write!(
                f,
                "Agent Status modules are not in semantic order: {previous:?} precedes {next:?}"
            ),
        }
    }
}

impl std::error::Error for AgentStatusMetadataError {}

/// The structured durable identity of one canonical Agent Status generation.
///
/// The descriptor is attached to [`ContextKind::AgentStatus`] itself. Its
/// timestamp is the single Agent Status clock sample used to produce the
/// generation, and its typed module list is the source of truth for active
/// Surface visibility. Renderer text is never consulted for either fact.
///
/// The fields are private so every value, including one decoded from durable
/// JSON, has non-empty, duplicate-free membership in deterministic semantic
/// order.
///
/// ```compile_fail
/// use rustx_types::message::types::AgentStatusGenerationMetadata;
///
/// fn mutate(metadata: &mut AgentStatusGenerationMetadata) {
///     metadata.modules = Vec::new();
/// }
/// ```
///
/// ```rust
/// use chrono::Utc;
/// use rustx_types::message::types::{AgentStatusGenerationMetadata, AgentStatusModuleId};
///
/// let metadata = AgentStatusGenerationMetadata::new(
///     Utc::now(),
///     [AgentStatusModuleId::Time, AgentStatusModuleId::Todo],
/// )
/// .expect("canonical status metadata");
/// assert_eq!(
///     metadata.modules(),
///     &[AgentStatusModuleId::Time, AgentStatusModuleId::Todo]
/// );
/// assert!(metadata.contains(AgentStatusModuleId::Time));
/// ```
#[derive(Debug, Clone, PartialEq, Eq, Serialize, schemars::JsonSchema)]
pub struct AgentStatusGenerationMetadata {
    generated_at: DateTime<Utc>,
    modules: Vec<AgentStatusModuleId>,
    compaction_generation: u64,
    #[schemars(with = "Option<String>")]
    timezone: Option<chrono_tz::Tz>,
    time_reasons: Vec<TimeReminderReason>,
    todo_reason: Option<TodoReminderReason>,
    todo_progress_key: Option<[u8; 32]>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub work: Option<Box<crate::context::status::WorkEvidence>>,
}

#[derive(Debug, Deserialize)]
struct AgentStatusGenerationMetadataRepr {
    generated_at: DateTime<Utc>,
    modules: Vec<AgentStatusModuleId>,
    compaction_generation: u64,
    timezone: Option<chrono_tz::Tz>,
    time_reasons: Vec<TimeReminderReason>,
    todo_reason: Option<TodoReminderReason>,
    todo_progress_key: Option<[u8; 32]>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub work: Option<Box<crate::context::status::WorkEvidence>>,
}

impl<'de> Deserialize<'de> for AgentStatusGenerationMetadata {
    fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
    where
        D: serde::Deserializer<'de>,
    {
        let repr = AgentStatusGenerationMetadataRepr::deserialize(deserializer)?;
        Self::from_sections(
            repr.generated_at,
            repr.modules,
            repr.compaction_generation,
            repr.timezone,
            repr.time_reasons,
            repr.todo_reason,
            repr.todo_progress_key,
        )
        .map(|mut metadata| {
            metadata.work = repr.work;
            metadata
        })
        .map_err(serde::de::Error::custom)
    }
}

impl AgentStatusGenerationMetadata {
    /// Creates initial-window metadata with UTC Time and restored Todo when present.
    ///
    /// # Errors
    ///
    /// Returns an error when membership is empty, contains a duplicate module,
    /// or is not in the closed semantic order.
    pub fn new(
        generated_at: DateTime<Utc>,
        modules: impl IntoIterator<Item = AgentStatusModuleId>,
    ) -> Result<Self, AgentStatusMetadataError> {
        let modules = modules.into_iter().collect::<Vec<_>>();
        let time = modules.contains(&AgentStatusModuleId::Time);
        let todo = modules.contains(&AgentStatusModuleId::Todo);
        Self::from_sections(
            generated_at,
            modules,
            0,
            time.then_some(chrono_tz::UTC),
            time.then_some(TimeReminderReason::FirstRequest)
                .into_iter()
                .collect(),
            todo.then_some(TodoReminderReason::Restore),
            todo.then_some([0; 32]),
        )
    }

    pub(crate) fn from_sections(
        generated_at: DateTime<Utc>,
        modules: Vec<AgentStatusModuleId>,
        compaction_generation: u64,
        timezone: Option<chrono_tz::Tz>,
        time_reasons: Vec<TimeReminderReason>,
        todo_reason: Option<TodoReminderReason>,
        todo_progress_key: Option<[u8; 32]>,
    ) -> Result<Self, AgentStatusMetadataError> {
        if modules.is_empty() {
            return Err(AgentStatusMetadataError::EmptyModules);
        }
        for (index, &module) in modules.iter().enumerate() {
            let preceding = &modules[..index];
            if preceding.contains(&module) {
                return Err(AgentStatusMetadataError::DuplicateModule(module));
            }
            if let Some(&previous) = preceding.last()
                && module < previous
            {
                return Err(AgentStatusMetadataError::NonCanonicalOrder {
                    previous,
                    next: module,
                });
            }
        }
        let time = modules.contains(&AgentStatusModuleId::Time);
        if time != timezone.is_some()
            || time == time_reasons.is_empty()
            || modules.contains(&AgentStatusModuleId::Todo) != todo_reason.is_some()
            || todo_reason.is_some() != todo_progress_key.is_some()
            || time_reasons
                .iter()
                .enumerate()
                .any(|(i, reason)| time_reasons[..i].contains(reason))
        {
            return Err(AgentStatusMetadataError::InconsistentEvidence);
        }
        Ok(Self {
            generated_at,
            modules,
            compaction_generation,
            timezone,
            time_reasons,
            todo_reason,
            todo_progress_key,
            work: None,
        })
    }

    pub(crate) fn remove_code_mode(&mut self) {
        self.modules
            .retain(|module| *module != AgentStatusModuleId::CodeMode);
    }

    #[must_use]
    pub fn compaction_generation(&self) -> u64 {
        self.compaction_generation
    }

    #[must_use]
    pub fn timezone(&self) -> Option<chrono_tz::Tz> {
        self.timezone
    }

    #[must_use]
    pub fn time_reasons(&self) -> &[TimeReminderReason] {
        &self.time_reasons
    }

    #[must_use]
    pub fn todo_progress_key(&self) -> Option<[u8; 32]> {
        self.todo_progress_key
    }

    #[must_use]
    pub fn todo_reason(&self) -> Option<TodoReminderReason> {
        self.todo_reason
    }

    /// The UTC instant at which this generation was produced.
    #[must_use]
    pub fn generated_at(&self) -> DateTime<Utc> {
        self.generated_at
    }

    /// The admitted modules in deterministic semantic order.
    #[must_use]
    pub fn modules(&self) -> &[AgentStatusModuleId] {
        &self.modules
    }

    /// Whether this generation contains `module`.
    #[must_use]
    pub fn contains(&self, module: AgentStatusModuleId) -> bool {
        self.modules.contains(&module)
    }
}

/// The semantic family of one admitted model-visible context fact.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
#[derive(schemars::JsonSchema)]
pub enum ContextKind {
    /// Runtime-owned reason for the one additional Stop step.
    HookContinuation,
    /// Bounded task data from a composition-bound native producer.
    NativeEnvironment,
    /// Frozen current Goal observation; objective text remains user data.
    GoalStatus(Box<crate::goal::GoalSnapshot>),
    /// The rustX runtime's own observation of a structurally settled tool
    /// batch (Issue #56).
    ///
    /// This family names the native runtime owner, not the timing that made
    /// the fact eligible: a certified extension observing the same batch
    /// produces `ExtensionEnvironment`. The fact is admitted through the
    /// ordinary Context Assembly / pre-step policy / admission path; the
    /// observer never commits it.
    RuntimeToolObservation,
    /// Generic certified-extension/environment context.
    ExtensionEnvironment,
    /// Native runtime/Agent Status and its durable generation identity.
    AgentStatus(AgentStatusGenerationMetadata),
}

impl ContextKind {
    #[must_use]
    pub fn native_contribution_owner(
        &self,
    ) -> Option<(
        crate::runtime::identity::NativeContextContributor,
        crate::context::assembly::UserContextLane,
    )> {
        use crate::context::assembly::UserContextLane;
        use crate::runtime::identity::NativeContextContributor;
        match self {
            Self::GoalStatus(_) => Some((
                NativeContextContributor::GoalStatus,
                UserContextLane::TaskData,
            )),
            Self::AgentStatus(_) => Some((
                NativeContextContributor::AgentStatus,
                UserContextLane::TaskData,
            )),
            Self::RuntimeToolObservation => Some((
                NativeContextContributor::RuntimeToolObservation,
                UserContextLane::RuntimeToolObservation,
            )),
            Self::HookContinuation => Some((
                NativeContextContributor::HookContinuation,
                UserContextLane::TaskData,
            )),
            Self::ExtensionEnvironment | Self::NativeEnvironment => None,
        }
    }

    /// Returns the durable Agent Status generation metadata when this is an
    /// Agent Status context fact.
    #[must_use]
    pub fn agent_status_metadata(&self) -> Option<&AgentStatusGenerationMetadata> {
        match self {
            Self::AgentStatus(metadata) => Some(metadata),
            _ => None,
        }
    }
}

/// A content block inside a `UserMessageBlock`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
#[derive(schemars::JsonSchema)]
pub enum UserContentBlock {
    /// Session-owned workspace upload, independent of managed Tool artifacts.
    UploadedFile(crate::message::content::UploadedFileRef),
    /// Plain text.
    Text(TextBlock),
    /// Runtime-authored access instructions for the preceding child report.
    RuntimeArchive(TextBlock),
    /// A Tool-generated managed image notification, never a human upload.
    Image(ImageReference),
    /// A Tool-generated managed file notification, never a human upload.
    File(FileReference),
}

/// One completed model generation produced by the current agent.
///
/// One generation becomes one immutable `AssistantMessageBlock` containing
/// multiple content blocks. Streaming deltas are never committed here; they
/// belong to `ModelEvent` until the generation completes. `send_message`
/// results and other inbound material from other agents never appear in this
/// role.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, schemars::JsonSchema)]
pub struct AssistantMessageBlock {
    /// Durable message identity.
    pub id: MessageId,
    /// Whether this entry contains an interrupted generation’s committed prefix.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub aborted: bool,
    /// The retained generation content.
    pub content: Vec<AssistantContentBlock>,
}

/// A content block inside an `AssistantMessageBlock`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
#[derive(schemars::JsonSchema)]
pub enum AssistantContentBlock {
    /// Generated text.
    Text(TextBlock),
    /// Model reasoning, with optional provider continuation state.
    Reasoning(ReasoningBlock),
    /// A tool call emitted by the generation.
    ToolCall(ToolCall),
    /// A refusal to comply with the request.
    Refusal(RefusalBlock),
    /// An image reference produced by the generation.
    Image(ImageReference),
}

/// Model reasoning content.
///
/// Readable reasoning stays separate from provider-specific opaque state.
/// Adapters may render the readable text as ordinary assistant history when
/// the target protocol has no native replay representation. Opaque state is
/// never flattened: it survives on the [`ProviderContinuationState`] boundary
/// for native continuation.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, schemars::JsonSchema)]
pub struct ReasoningBlock {
    /// Producing invocation, when this reasoning has an attributed model owner.
    /// Unattributed reasoning is readable history, never native replay authority.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub origin: Option<crate::model::replay::ReplayOrigin>,
    /// The reasoning text, when the provider exposed it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub text: Option<String>,
    /// Provider continuation state required to continue the generation.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub provider_state: Option<ProviderContinuationState>,
}

impl ReasoningBlock {
    /// Native replay requires positive attribution on both sides.
    #[must_use]
    pub fn belongs_to(&self, origin: Option<&crate::model::replay::ReplayOrigin>) -> bool {
        self.origin
            .as_ref()
            .zip(origin)
            .is_some_and(|(source, target)| source == target)
    }
}

/// A refusal generated by the model.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema)]
pub struct RefusalBlock {
    /// The refusal explanation text.
    pub text: String,
}

/// Exact rustX canonical ownership of a Tool call, independent of provider IDs.
/// Message identity is remapped by lineage; the canonical content position stays fixed.
#[derive(
    Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize, schemars::JsonSchema,
)]
#[serde(deny_unknown_fields)]
pub struct ToolCallOccurrenceRef {
    /// The canonical Assistant that issued the call.
    pub assistant_message_id: MessageId,
    /// The `ToolCall` block within that Assistant's content.
    pub block_index: ContentBlockIndex,
}

impl ToolCallOccurrenceRef {
    /// Creates an exact canonical reference; owners validate it before commit.
    #[must_use]
    pub const fn new(assistant_message_id: MessageId, block_index: ContentBlockIndex) -> Self {
        Self {
            assistant_message_id,
            block_index,
        }
    }
}

/// The result of one tool call produced by the current agent.
///
/// This block is the canonical conversation record of an execution outcome
/// and composes [`ToolExecutionResult`] as its single source of truth. For
/// `send_message`-style platform tools, the result is only the delivery
/// acceptance/rejection acknowledgment; a later reply from the recipient
/// arrives as a `UserMessageBlock` with agent provenance and is never nested
/// here.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, schemars::JsonSchema)]
pub struct ToolMessageBlock {
    /// Durable message identity.
    pub id: MessageId,
    /// Exact native canonical owner of this result.
    pub occurrence: ToolCallOccurrenceRef,
    /// Opaque provider correlation, scoped to its request/publication, not global identity.
    pub tool_call_id: ToolCallId,
    /// Identity of the executed tool.
    pub tool_id: ToolId,
    /// The normalized execution result.
    pub result: std::sync::Arc<ToolExecutionResult>,
}

#[cfg(test)]
mod tests {
    use super::{
        AgentStatusGenerationMetadata, AgentStatusMetadataError, AgentStatusModuleId,
        AssistantContentBlock, AssistantMessageBlock, CompactionSummaryMetadata,
        CompactionSummaryMetadataError, InboundKind, MessageBlock, ToolMessageBlock,
        UserContentBlock, UserMessageBlock, UserSource,
    };
    use crate::message::content::TextBlock;
    use crate::runtime::identity::{AgentId, MessageId, ToolCallId, ToolId};
    use crate::tools::types::{ToolExecutionResult, ToolExecutionStatus};
    use chrono::{DateTime, Utc};

    #[test]
    fn three_roles_have_stable_discriminators() {
        let user = MessageBlock::User(UserMessageBlock {
            id: MessageId::new("msg-user-1"),
            content: vec![UserContentBlock::Text(TextBlock {
                text: "hi".to_owned(),
            })],
            source: UserSource::Human,
            kind: InboundKind::Message,
            timestamp: None,
        });
        let assistant = MessageBlock::Assistant(AssistantMessageBlock {
            aborted: false,
            id: MessageId::new("msg-assistant-1"),
            content: vec![AssistantContentBlock::Text(TextBlock {
                text: "ok".to_owned(),
            })],
        });
        let tool = MessageBlock::Tool(ToolMessageBlock {
            occurrence: crate::message::types::ToolCallOccurrenceRef::new(
                crate::runtime::identity::MessageId::new("assistant"),
                crate::message::types::ContentBlockIndex::new(0),
            ),
            id: MessageId::new("msg-tool-1"),
            tool_call_id: ToolCallId::new("call_01"),
            tool_id: ToolId::new("tool-bash"),
            result: ToolExecutionResult {
                todo_effects: Vec::new(),
                deliveries: Vec::new(),
                status: ToolExecutionStatus::Success,
                content: Vec::new(),
                duration_ms: 1,
                exit_code: Some(0),
                artifacts: Vec::new(),
                truncation: None,
                workflow: None,
                managed_output: None,
            }
            .into(),
        });
        for (block, role) in [(user, "user"), (assistant, "assistant"), (tool, "tool")] {
            let value = serde_json::to_value(&block).expect("serialize block");
            assert_eq!(value["role"], role, "unexpected discriminator");
        }

        let legacy_agent = serde_json::json!({
            "role": "agent",
            "id": "msg-agent-legacy",
            "content": [{"type": "text", "text": "must reject"}],
        });
        assert!(
            serde_json::from_value::<MessageBlock>(legacy_agent).is_err(),
            "the canonical role discriminator must be assistant"
        );
    }

    #[test]
    fn canonical_message_rejects_provider_specific_roles_and_closes_schema() {
        for forbidden_role in ["system", "developer", "function", "model", "tool_result"] {
            let payload = serde_json::json!({
                "role": forbidden_role,
                "id": "msg-provider-role",
                "content": [{"type": "text", "text": "must reject"}],
            });
            assert!(
                serde_json::from_value::<MessageBlock>(payload).is_err(),
                "provider-specific role `{forbidden_role}` must never deserialize as canonical MessageBlock"
            );
        }

        let schema = serde_json::to_value(schemars::schema_for!(MessageBlock))
            .expect("serialize MessageBlock schema");
        let roles: std::collections::BTreeSet<&str> = schema["oneOf"]
            .as_array()
            .expect("MessageBlock schema must be a closed oneOf union")
            .iter()
            .map(|variant| {
                variant["properties"]["role"]["const"]
                    .as_str()
                    .expect("each MessageBlock variant pins one const role")
            })
            .collect();
        assert_eq!(
            roles,
            std::collections::BTreeSet::from(["assistant", "tool", "user"]),
            "canonical MessageBlock schema must remain closed to user/assistant/tool"
        );
    }

    #[test]
    fn agent_to_agent_inbound_remains_user_role() {
        let block = MessageBlock::User(UserMessageBlock {
            id: MessageId::new("msg-user-2"),
            content: vec![UserContentBlock::Text(TextBlock {
                text: "Task done.".to_owned(),
            })],
            source: UserSource::Agent {
                agent_id: AgentId::new("agent-b"),
            },
            kind: InboundKind::Message,
            timestamp: None,
        });
        let value = serde_json::to_value(&block).expect("serialize block");
        assert_eq!(value["role"], "user");
        assert_eq!(value["source"]["agent"]["agent_id"], "agent-b");
        assert!(matches!(
            block,
            MessageBlock::User(UserMessageBlock {
                source: UserSource::Agent { .. },
                ..
            })
        ));
        assert!(!matches!(block, MessageBlock::Assistant(_)));
        assert!(!matches!(block, MessageBlock::Tool(_)));
    }

    #[test]
    fn canonical_inbound_kind_rejects_derived_summary_authority() {
        let value = serde_json::json!({"role":"user","id":"summary","source":"runtime","kind":{"compaction_summary":{}},"content":[{"type":"text","text":"derived context"}]});
        assert!(
            serde_json::from_value::<MessageBlock>(value).is_err(),
            "a Derived Summary has no canonical Message representation"
        );
    }

    #[test]
    fn compaction_metadata_validates_the_canonical_invariants() {
        let valid = CompactionSummaryMetadata::new(
            vec!["/a".to_owned(), "/b".to_owned()],
            vec!["/c".to_owned()],
        )
        .expect("valid metadata");
        assert_eq!(valid.read_files(), &["/a".to_owned(), "/b".to_owned()]);
        assert_eq!(valid.modified_files(), &["/c".to_owned()]);
        assert_eq!(
            CompactionSummaryMetadata::empty().read_files(),
            [] as [String; 0]
        );

        assert_eq!(
            CompactionSummaryMetadata::new(vec!["/a".to_owned(), "/a".to_owned()], Vec::new()),
            Err(CompactionSummaryMetadataError::DuplicatePath(
                "/a".to_owned()
            ))
        );
        assert_eq!(
            CompactionSummaryMetadata::new(vec!["/b".to_owned(), "/a".to_owned()], Vec::new()),
            Err(CompactionSummaryMetadataError::NonCanonicalOrder {
                previous: "/b".to_owned(),
                next: "/a".to_owned(),
            })
        );
        assert_eq!(
            CompactionSummaryMetadata::new(vec!["/a".to_owned()], vec!["/a".to_owned()]),
            Err(CompactionSummaryMetadataError::ReadModifiedOverlap(
                "/a".to_owned()
            ))
        );
    }

    #[test]
    fn compaction_metadata_accumulates_over_the_lineage() {
        let inherited = CompactionSummaryMetadata::new(
            vec!["/a".to_owned(), "/b".to_owned()],
            vec!["/c".to_owned()],
        )
        .expect("valid metadata");
        let merged = CompactionSummaryMetadata::accumulate(
            [&inherited],
            ["/d".to_owned(), "/a".to_owned()],
            ["/a".to_owned()],
        );
        assert_eq!(merged.read_files(), &["/b".to_owned(), "/d".to_owned()]);
        assert_eq!(merged.modified_files(), &["/a".to_owned(), "/c".to_owned()]);
    }

    #[test]
    fn compaction_metadata_serde_rejects_invalid_values() {
        for value in [
            serde_json::json!({"read_files": ["/a", "/a"], "modified_files": []}),
            serde_json::json!({"read_files": ["/b", "/a"], "modified_files": []}),
            serde_json::json!({"read_files": ["/a"], "modified_files": ["/a"]}),
        ] {
            assert!(
                serde_json::from_value::<CompactionSummaryMetadata>(value).is_err(),
                "invalid metadata must fail closed"
            );
        }
        let metadata =
            CompactionSummaryMetadata::new(vec![], vec!["/a".to_owned()]).expect("valid metadata");
        let value = serde_json::to_value(&metadata).expect("serialize");
        assert_eq!(value, serde_json::json!({"modified_files": ["/a"]}));
        assert_eq!(
            serde_json::from_value::<CompactionSummaryMetadata>(value).expect("decode"),
            metadata,
            "a durable round trip preserves the validated value exactly"
        );
    }

    fn status_timestamp() -> DateTime<Utc> {
        DateTime::from_timestamp(1_754_000_000, 0).expect("timestamp")
    }

    #[test]
    fn agent_status_metadata_accepts_each_valid_closed_membership() {
        for modules in [
            vec![AgentStatusModuleId::Time],
            vec![AgentStatusModuleId::Background],
            vec![AgentStatusModuleId::Todo],
            vec![AgentStatusModuleId::Time, AgentStatusModuleId::Background],
            vec![
                AgentStatusModuleId::Time,
                AgentStatusModuleId::Background,
                AgentStatusModuleId::Todo,
            ],
        ] {
            let metadata = AgentStatusGenerationMetadata::new(status_timestamp(), modules.clone())
                .expect("valid Agent Status module membership");
            assert_eq!(metadata.modules(), modules.as_slice());
            assert_eq!(metadata.generated_at(), status_timestamp());
        }
    }

    #[test]
    fn agent_status_metadata_rejects_invalid_membership_without_normalizing() {
        assert_eq!(
            AgentStatusGenerationMetadata::new(status_timestamp(), Vec::new()),
            Err(AgentStatusMetadataError::EmptyModules)
        );
        assert_eq!(
            AgentStatusGenerationMetadata::new(
                status_timestamp(),
                [AgentStatusModuleId::Time, AgentStatusModuleId::Time]
            ),
            Err(AgentStatusMetadataError::DuplicateModule(
                AgentStatusModuleId::Time
            ))
        );
        assert_eq!(
            AgentStatusGenerationMetadata::new(
                status_timestamp(),
                [AgentStatusModuleId::Background, AgentStatusModuleId::Time]
            ),
            Err(AgentStatusMetadataError::NonCanonicalOrder {
                previous: AgentStatusModuleId::Background,
                next: AgentStatusModuleId::Time,
            })
        );
    }

    #[test]
    fn agent_status_metadata_serde_rejects_invalid_membership() {
        let invalid_memberships = [
            serde_json::json!([]),
            serde_json::json!(["time", "time"]),
            serde_json::json!(["background", "time"]),
            serde_json::json!(["unknown"]),
        ];
        for modules in invalid_memberships {
            let value = serde_json::json!({
                "generated_at": status_timestamp(),
                "compaction_generation": 0,
                "timezone": "UTC",
                "time_reasons": ["first_request"],
                "todo_reason": null,
                "todo_progress_key": null,
                "modules": modules,
            });
            assert!(
                serde_json::from_value::<AgentStatusGenerationMetadata>(value).is_err(),
                "invalid membership must fail closed"
            );
        }
    }

    #[test]
    fn agent_status_metadata_records_time_evidence() {
        let metadata = AgentStatusGenerationMetadata::new(
            status_timestamp(),
            [AgentStatusModuleId::Time, AgentStatusModuleId::Background],
        )
        .expect("valid metadata");
        assert_eq!(
            serde_json::to_value(metadata).expect("serialize metadata"),
            serde_json::json!({
                "generated_at": status_timestamp(),
                "compaction_generation": 0,
                "timezone": "UTC",
                "time_reasons": ["first_request"],
                "todo_reason": null,
                "todo_progress_key": null,
                "modules": ["time", "background"],
            })
        );
    }
}
