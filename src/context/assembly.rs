//! The single rustX-owned Context Assembly contract (Issue #55).
//!
//! Contributors only produce transient, bounded proposals against one finite
//! immutable invocation snapshot.  This module assigns semantic lanes,
//! stable contributor identities, trusted provenance, deterministic order,
//! and the exact system-section family.  It never owns canonical history,
//! Surface mutation, admission, cancellation, or provider dispatch.

use rustx_model::context::contribution::{
    ContributionOpportunities, ContributionPresentation, ContributionStart,
};
use std::path::PathBuf;
use std::sync::Arc;

use futures_util::future::BoxFuture;
use rustx_transcript::context::assembly::{
    AcceptedSystemSection, ContextGeneration, ContributorGeneration, SystemSectionLane,
};
use rustx_transcript::context::code_mode::CodeModeDirectory;
use serde::{Deserialize, Serialize};

use crate::runtime::identity::{
    AttemptId, CapabilityRevision, CertifiedExtensionIdentity, ContextContributorIdentity,
    ConversationId, NativeContextContributor,
};
use rustx_session::working_set::SurfaceRevision;
use rustx_transcript::message::types::{ContextKind, MessageBlock, UserContentBlock, UserSource};

/// The ABI version of the native context contribution contract.
pub const CONTEXT_COMPATIBILITY_ABI_VERSION: u32 = 7;

/// The kind of transient proposal a contributor may return.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ContextProposalKind {
    /// A bounded model-visible canonical User context fact.
    UserMessage,
}

impl ContextProposalKind {
    /// Every proposal kind accepted by the core assembly contract.
    pub const ALL: [Self; 1] = [Self::UserMessage];
}

/// The finite immutable input visible to one contributor invocation.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ContributorInputSnapshot {
    pub(crate) restoring: bool,
    pub(crate) pending_direct: Vec<String>,
    pub(crate) code_mode: Option<(CodeModeDirectory, CodeModeDirectory)>,
    /// Finite canonical read facts, captured once before contributor evaluation.
    pub surface: rustx_session::working_set::HistorySnapshot,
    pub opportunities: ContributionOpportunities,
    pub post_tool_batch_anchor: Option<rustx_transcript::durable::canonical::TranscriptCursor>,
    /// The admitted attempt identity.
    pub attempt_id: AttemptId,
    /// The owning conversation identity.
    pub conversation_id: ConversationId,
    /// The primary model turn number.
    pub turn: u32,
    /// The exact current Surface revision/reference.
    pub surface_revision: SurfaceRevision,
    /// The claimed inbound batch, already committed by the host and copied
    /// into this immutable invocation value.
    pub claimed_inbound: Vec<MessageBlock>,
    /// The canonical workspace identity where a contributor needs it.
    pub workspace_root: PathBuf,
    /// The immutable capability generation observed by this attempt.
    pub capability_revision: CapabilityRevision,
}

/// Native values already sampled by rustX before assembly.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NativeContextInput {
    pub tool_mode: rustx_declarations::capabilities::selection::CodeMode,
    pub code_mode: Option<CodeModeDirectory>,
    /// Effective exposure for history-recall guidance in compaction retrieval cues.
    pub history_guidance: rustx_declarations::capabilities::selection::SourceExposure,
    /// Workspace/project instructions, when the native workspace owner has
    /// one for this request.
    pub workspace_instructions: Option<String>,
    /// Native Skill/capability guidance rendered from the attempt's immutable
    /// capability snapshot for the request-time Effective System Prompt.
    pub skill_guidance: Option<String>,
    /// Core runtime/system identity content for the effective system prompt.
    pub core_runtime_identity: Option<String>,
    /// Agent profile/persona content for the effective system prompt.
    pub agent_profile: Option<String>,
    /// Sparse permission-mode reminder, admitted as conversational User context.
    pub permission_reminder: Option<String>,
}

impl Default for NativeContextInput {
    fn default() -> Self {
        Self {
            tool_mode: rustx_declarations::capabilities::selection::CodeMode::default(),
            code_mode: None,
            history_guidance: rustx_declarations::capabilities::selection::SourceExposure::Disabled,
            workspace_instructions: None,
            skill_guidance: None,
            core_runtime_identity: None,
            agent_profile: None,
            permission_reminder: None,
        }
    }
}

/// The semantic owner a deferred proposal is produced *for*.
///
/// # This is a reference, not a credential
///
/// A lifecycle observer is *bound* to a semantic owner; it never *establishes*
/// one. Registering an observer under a [`CertifiedExtensionIdentity`] proves
/// nothing about that extension: the identity is a plain validated string any
/// caller can construct. [`ContextAssembly`] resolves this reference against
/// its own registered extensions — the single semantic admission authority —
/// and rejects a producer it does not know. Certification, attestation, and
/// provenance therefore keep exactly one source of truth, and the lifecycle
/// seam cannot become a second extension registry.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(tag = "producer", rename_all = "snake_case")]
pub enum DeferredContextProducer {
    /// Native owner resolved against the same frozen contribution registry.
    Native { identity: NativeContextContributor },
    /// A certified extension, named by its logical key. The key is only a
    /// reference: Context Assembly must find a matching registered extension
    /// or the proposal is rejected.
    CertifiedExtension {
        /// The logical key of the extension this observer speaks for.
        identity: CertifiedExtensionIdentity,
    },
}

/// One deferred transient proposal staged by the Agent Loop before this
/// step's assembly (Issue #56).
///
/// # Timing is not provenance
///
/// A deferred proposal is one whose *eligibility* was established earlier —
/// by the immutable observation of a structurally settled tool batch — rather
/// than during this step's contributor invocation. That is a **lifecycle
/// timing** fact owned by the Agent Loop.
///
/// It says nothing about **semantic ownership**. The `producer` below is the
/// owner reference the Agent Loop stamped from the observer's *registration*,
/// never from anything the observer returned, and Context Assembly resolves it
/// to an authoritative registration before deriving the lane, the trusted
/// [`UserSource`], and the [`ContextKind`]. A certified extension therefore
/// keeps its extension provenance and its own lane when it produces deferred
/// context; nothing is rewritten into native runtime context because of when
/// it was produced, and nothing gains extension provenance without being a
/// registered extension.
///
/// The proposal uses the same bounded [`ContextProposal`] vocabulary as request time. A settled tool
/// batch is a conversational fact, so the deferred seam publishes
/// conversational context; the Effective System Prompt stays owned by the
/// request-time contributor path.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct DeferredContextProposal {
    /// The semantic owner this proposal is produced for, pending resolution
    /// against the authoritative Context Assembly registration.
    pub producer: DeferredContextProducer,
    /// The transient bounded User context exactly as the producer returned it.
    pub proposal: ContextProposal,
}

/// Whether a contribution's eligibility was established before this step or
/// during it.
///
/// The phase is only an ordering tiebreak *inside* one `(lane, contributor)`
/// bucket: a deferred fact describes the tool batch that precedes the step, so
/// it precedes the same owner's request-time fact. It never selects a lane, a
/// provenance, or a semantic family.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum ContributionPhase {
    /// Staged before this step by a settled tool-batch observation.
    Deferred,
    /// Produced by this step's own assembly invocation.
    RequestTime,
}

fn user_lane_of(
    identity: &ContextContributorIdentity,
) -> (UserContextLane, UserSource, ContextKind) {
    match identity {
        ContextContributorIdentity::Native(NativeContextContributor::RuntimeToolObservation) => (
            rustx_transcript::context::assembly::UserContextLane::RuntimeToolObservation,
            UserSource::Runtime,
            ContextKind::RuntimeToolObservation,
        ),
        ContextContributorIdentity::Native(NativeContextContributor::HookContinuation) => (
            rustx_transcript::context::assembly::UserContextLane::TaskData,
            UserSource::Runtime,
            ContextKind::HookContinuation,
        ),
        ContextContributorIdentity::Native(_) => (
            rustx_transcript::context::assembly::UserContextLane::TaskData,
            UserSource::Runtime,
            ContextKind::NativeEnvironment,
        ),
        ContextContributorIdentity::CertifiedExtension(extension) => (
            rustx_transcript::context::assembly::UserContextLane::ExtensionEnvironment,
            UserSource::Extension {
                contributor: extension.clone(),
            },
            ContextKind::ExtensionEnvironment,
        ),
    }
}

/// A transient User context proposal. It contains no id, source, kind, lane,
/// or mutable runtime handle; rustX supplies all of those at admission.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct UserMessageProposal {
    /// Complete bounded User content.
    pub content: Vec<UserContentBlock>,
}

/// One transient proposal returned by a contributor.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum ContextProposal {
    /// A normal model-visible canonical User context fact.
    UserMessage(UserMessageProposal),
    /// Typed native task data. Registration, not the proposal, grants provenance.
    NativeUserMessage {
        /// Complete bounded model content, rendered by its domain owner.
        message: UserMessageProposal,
        /// Typed domain presentation validated against the registered owner.
        metadata: ContextKind,
        presentation: Option<ContributionPresentation>,
        emissions: Vec<rustx_transcript::message::types::ContributionEmission>,
    },
}

impl ContextProposal {
    /// Complete bounded content, regardless of producer domain.
    #[must_use]
    pub fn message(&self) -> &UserMessageProposal {
        match self {
            Self::UserMessage(message) | Self::NativeUserMessage { message, .. } => message,
        }
    }

    /// The proposal kind.
    #[must_use]
    pub const fn kind(&self) -> ContextProposalKind {
        match self {
            Self::UserMessage(_) | Self::NativeUserMessage { .. } => {
                ContextProposalKind::UserMessage
            }
        }
    }
}

/// Capability requirement, independent of domain identity.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ContributionRequirement {
    /// Acquisition and the full text budget must succeed for this contributor.
    Mandatory,
    /// Acquisition failure or insufficient remaining bytes produces an omission.
    Optional,
}

/// A skipped optional contribution. Never retains proposal content or error details.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ContributionOmission {
    pub source: ContextContributorIdentity,
    pub reason: ContributionOmissionReason,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ContributionOmissionReason {
    AcquisitionFailed,
    BudgetExceeded {
        phase: ContributionPhase,
        /// Zero-based position in the deferred batch or contributor response.
        sequence: usize,
    },
}

/// The contributor API. Implementations receive only a finite immutable
/// snapshot and return transient typed proposals.
pub trait ContextContributor: Send + Sync {
    /// Whether acquisition may fail without failing the logical step.
    fn requirement(&self) -> ContributionRequirement {
        ContributionRequirement::Mandatory
    }

    /// Produce bounded proposals for one primary model step.
    ///
    /// # Errors
    ///
    /// Returns a context assembly error when the contributor cannot produce
    /// a bounded proposal batch.
    fn contribute<'a>(
        &'a self,
        input: &'a ContributorInputSnapshot,
    ) -> BoxFuture<'a, Result<Vec<ContextProposal>, ContextAssemblyError>>;
}

impl<F> ContextContributor for F
where
    F: Fn(&ContributorInputSnapshot) -> Result<Vec<ContextProposal>, ContextAssemblyError>
        + Send
        + Sync,
{
    fn contribute<'a>(
        &'a self,
        input: &'a ContributorInputSnapshot,
    ) -> BoxFuture<'a, Result<Vec<ContextProposal>, ContextAssemblyError>> {
        Box::pin(async move { self(input) })
    }
}

/// A canonical User message draft after assembly validation. It still has no
/// `MessageId`; the conversation admission owner allocates one exactly once.
#[derive(Debug, Clone, PartialEq)]
pub struct AcceptedUserContext {
    pub producer: ContextContributorIdentity,
    pub message_id: Option<crate::runtime::identity::MessageId>,
    pub presentation: Option<ContributionPresentation>,
    pub emissions: Vec<rustx_transcript::message::types::ContributionEmission>,
    /// Trusted provenance assigned by rustX.
    pub source: UserSource,
    /// Trusted semantic family assigned by rustX.
    pub kind: ContextKind,
    /// Complete User content.
    pub content: Vec<UserContentBlock>,
}

/// The validated result of one assembly invocation. This value is transient
/// until the Agent Loop crosses its admission boundary.
#[derive(Debug, Clone, PartialEq)]
pub struct AcceptedContext {
    pub(crate) tools: Vec<rustx_transcript::tools::types::ModelToolDefinition>,
    pub(crate) code_mode: Option<rustx_session::CodeModeState>,
    pub opportunities: ContributionOpportunities,
    pub post_tool_batch_anchor: Option<rustx_transcript::durable::canonical::TranscriptCursor>,
    /// Canonical User context facts awaiting core `MessageId` allocation.
    pub user_messages: Vec<AcceptedUserContext>,
    /// Acquisition failures in identity order, then budget exclusions in proposal order.
    pub omissions: Vec<ContributionOmission>,
    /// Additional omissions beyond `MAX_CONTRIBUTION_OMISSIONS`.
    pub omission_overflow: usize,
    status_omitted: bool,
    /// Request-time system sections awaiting effective-prompt rendering.
    pub system_sections: Vec<AcceptedSystemSection>,
    /// The identity/generation explanation of the accepted assembly.
    pub generation: ContextGeneration,
}

impl AcceptedContext {
    /// Start already installed the user contributions. A rebuild only stages
    /// new ones, for example a status refreshed by overflow compaction.
    pub(crate) fn from_request(snapshot: &rustx_session::model::snapshot::RequestSnapshot) -> Self {
        let contribution = snapshot.contributions.first();
        Self {
            tools: snapshot.tool_definitions.clone(),
            code_mode: snapshot.code_mode.clone(),
            generation: snapshot.context_generation.clone(),
            system_sections: snapshot.system_sections.clone(),
            opportunities: contribution.map_or_else(ContributionOpportunities::default, |c| {
                c.opportunities.clone()
            }),
            post_tool_batch_anchor: contribution.and_then(|c| c.post_tool_batch_anchor),
            user_messages: Vec::new(),
            omissions: Vec::new(),
            omission_overflow: 0,
            status_omitted: false,
        }
    }

    pub(crate) fn refresh_permission_reminder(
        &mut self,
        text: &str,
    ) -> Result<(), ContextAssemblyError> {
        self.append_native_entry(
            permission_reminder_entry(text)?,
            NativeContextContributor::PermissionReminder,
        )
    }

    pub(crate) fn add_hook_continuation(
        &mut self,
        reason: &str,
    ) -> Result<(), ContextAssemblyError> {
        let owner = NativeContextContributor::HookContinuation;
        let entry = contribution_entry(
            &ContextContributorIdentity::Native(owner),
            ContextProposal::UserMessage(UserMessageProposal {
                content: vec![UserContentBlock::Text(
                    rustx_transcript::message::content::TextBlock {
                        text: reason.into(),
                    },
                )],
            }),
            ContributionPhase::RequestTime,
            0,
        )?;
        self.append_native_entry(entry, owner)
    }

    fn append_native_entry(
        &mut self,
        entry: ContributionEntry,
        native: NativeContextContributor,
    ) -> Result<(), ContextAssemblyError> {
        let bytes = self
            .user_messages
            .iter()
            .flat_map(|entry| &entry.content)
            .chain(entry.content.iter())
            .map(|block| match block {
                UserContentBlock::Text(text) | UserContentBlock::RuntimeArchive(text) => {
                    text.text.len()
                }
                _ => 0,
            })
            .sum::<usize>();
        if bytes > MAX_CONTEXT_TEXT_BYTES {
            if native == NativeContextContributor::AgentStatus {
                self.status_omitted = true;
                if self.omissions.len() < MAX_CONTRIBUTION_OMISSIONS {
                    self.omissions.push(ContributionOmission {
                        source: entry.identity,
                        reason: ContributionOmissionReason::BudgetExceeded {
                            phase: entry.phase,
                            sequence: entry.sequence,
                        },
                    });
                } else {
                    self.omission_overflow += 1;
                }
                return Ok(());
            }
            return Err(ContextAssemblyError::InvalidProposal(
                "mandatory context exceeds the total contribution budget".to_owned(),
            ));
        }
        let owner = entry.identity.clone();
        self.user_messages.push(entry.into_accepted());
        if !self
            .generation
            .contributors
            .iter()
            .any(|generation| generation.identity == owner)
        {
            self.generation.contributors.push(native_generation(native));
            self.generation
                .contributors
                .sort_by(|left, right| left.identity.cmp(&right.identity));
        }
        Ok(())
    }

    pub(crate) fn request_contributions(&self, active: &[MessageBlock]) -> Vec<ContributionStart> {
        self.user_messages
            .iter()
            .filter_map(|entry| {
                let id = entry.message_id.as_ref()?;
                active
                    .iter()
                    .any(|message| message.id() == id)
                    .then(|| ContributionStart {
                        message_id: id.clone(),
                        producer: entry.producer.clone(),
                        metadata: entry.kind.clone(),
                        presentation: entry.presentation.clone(),
                        emissions: entry.emissions.clone(),
                        opportunities: self.opportunities.clone(),
                        post_tool_batch_anchor: self.post_tool_batch_anchor,
                    })
            })
            .collect()
    }
}

/// A machine-readable projection of the real native contract.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ContextCompatibilityManifest {
    /// Compatibility ABI version.
    pub abi_version: u32,
    /// All user context lanes in their canonical order.
    pub user_context_lanes: Vec<UserContextLane>,
    /// All system-section lanes in their canonical order.
    pub system_section_lanes: Vec<SystemSectionLane>,
    /// Native-reserved single-owner slots.
    pub reserved_native_slots: Vec<String>,
    /// Multi-extension lanes.
    pub multi_extension_slots: Vec<String>,
    /// Trusted provenance namespaces.
    pub provenance_namespaces: Vec<String>,
    /// Proposal kinds accepted by the core contract.
    pub allowed_proposal_kinds: Vec<ContextProposalKind>,
}

impl ContextCompatibilityManifest {
    /// Derives the manifest directly from the finite lane/provenance
    /// contract constants used by assembly validation.
    #[must_use]
    pub fn native() -> Self {
        Self {
            abi_version: CONTEXT_COMPATIBILITY_ABI_VERSION,
            user_context_lanes: rustx_transcript::context::assembly::UserContextLane::ALL.to_vec(),
            system_section_lanes: rustx_transcript::context::assembly::SystemSectionLane::ALL
                .to_vec(),
            reserved_native_slots: NativeContextContributor::ALL
                .into_iter()
                .map(|owner| owner.manifest_name().to_owned())
                .collect(),
            multi_extension_slots: vec![
                rustx_transcript::context::assembly::UserContextLane::ExtensionEnvironment
                    .manifest_name()
                    .to_owned(),
                rustx_transcript::context::assembly::SystemSectionLane::CertifiedExtension
                    .manifest_name()
                    .to_owned(),
            ],
            provenance_namespaces:
                rustx_transcript::message::types::UserSource::PROVENANCE_NAMESPACES
                    .into_iter()
                    .map(str::to_owned)
                    .collect(),
            allowed_proposal_kinds: ContextProposalKind::ALL.to_vec(),
        }
    }
}

/// Assembly failures are explicit and transactional: no proposal is
/// partially accepted.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ContextAssemblyError {
    /// A logical extension identity failed canonicalization.
    InvalidContributorIdentity(String),
    /// An extension attempted to use a native-reserved logical key.
    ReservedNativeIdentity(String),
    /// A second single-owner contributor was registered.
    DuplicateSingleOwner(String),
    /// A contributor returned too many proposals.
    ProposalLimitExceeded,
    /// A proposal body was empty or too large.
    InvalidProposal(String),
    /// A contributor failed while producing proposals.
    ContributorFailed(String),
    /// Optional acquisition failure; integrity/validation errors are never isolated.
    AcquisitionFailed(String),
    /// A deferred proposal named a semantic owner this assembly never
    /// registered.
    ///
    /// Lifecycle registration binds an observer to an owner; it does not
    /// establish one. Only [`ContextAssembly::register_extension`] admits a
    /// certified extension, so an unknown producer is rejected outright rather
    /// than being given synthesized provenance.
    UnregisteredContributor(String),
}

impl core::fmt::Display for ContextAssemblyError {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        match self {
            Self::InvalidContributorIdentity(detail) => {
                write!(f, "invalid contributor identity: {detail}")
            }
            Self::ReservedNativeIdentity(identity) => {
                write!(f, "extension identity {identity:?} is native-reserved")
            }
            Self::DuplicateSingleOwner(slot) => {
                write!(f, "semantic slot {slot:?} already has an owner")
            }
            Self::ProposalLimitExceeded => {
                f.write_str("context contributor proposal limit exceeded")
            }
            Self::InvalidProposal(detail) => write!(f, "invalid context proposal: {detail}"),
            Self::ContributorFailed(detail) => write!(f, "context contributor failed: {detail}"),
            Self::AcquisitionFailed(detail) => write!(f, "context acquisition failed: {detail}"),
            Self::UnregisteredContributor(identity) => write!(
                f,
                "deferred context names contributor {identity:?}, which is not a registered \
                 certified extension of this attempt"
            ),
        }
    }
}

impl std::error::Error for ContextAssemblyError {}

/// The bounded number of transient proposals one contributor may return for
/// one primary step.
pub const MAX_PROPOSALS_PER_CONTRIBUTOR: usize = 128;

/// The bounded number of deferred proposals one primary step may carry, over
/// all producers together.
///
/// The Agent Loop enforces this same bound at its observer transaction
/// boundary, so an unbounded observation pass is rejected before anything is
/// staged; assembly re-checks it because assembly never trusts its input.
pub const MAX_DEFERRED_CONTEXT_PROPOSALS: usize = 128;

/// Maximum omission records retained per assembly across all contributors.
pub const MAX_CONTRIBUTION_OMISSIONS: usize = 128;

const MAX_CONTEXT_TEXT_BYTES: usize = 1024 * 1024;

/// Validates one transient User context proposal against the bounded content
/// contract.
///
/// This is the exact content validation [`ContextAssembly::assemble`] applies.
/// It is public so the Agent Loop can run it at its observer transaction
/// boundary and reject an oversized or empty deferred proposal *before* it is
/// staged, instead of discovering it one step later.
///
/// # Errors
///
/// Returns [`ContextAssemblyError::InvalidProposal`] when the proposal body is
/// empty or exceeds the bounded context size.
pub fn validate_user_message_proposal(
    proposal: &UserMessageProposal,
) -> Result<(), ContextAssemblyError> {
    validated_text_bytes(&proposal.content).map(|_| ())
}

#[derive(Clone)]
struct RegisteredExtension {
    identity: ContextContributorIdentity,
    generation: ContributorGeneration,
    system_sections: Vec<String>,
    contributor: Arc<dyn ContextContributor>,
}

/// The rustX-owned Context Assembly registry and validator.
#[derive(Clone)]
pub struct ContextAssembly {
    status: Option<Arc<super::status::StatusContextContributor>>,
    extensions: Vec<RegisteredExtension>,
}

impl Default for ContextAssembly {
    fn default() -> Self {
        Self::new()
    }
}

impl core::fmt::Debug for ContextAssembly {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.debug_struct("ContextAssembly")
            .field("status", &self.status.is_some())
            .field(
                "extensions",
                &self
                    .extensions
                    .iter()
                    .map(|extension| &extension.identity)
                    .collect::<Vec<_>>(),
            )
            .finish()
    }
}

impl ContextAssembly {
    /// Creates an empty assembly with only native core owners available.
    #[must_use]
    pub fn new() -> Self {
        let identity = NativeContextContributor::RuntimeToolObservation;
        let generation = native_generation(identity);
        Self {
            status: None,
            extensions: vec![RegisteredExtension {
                identity: generation.identity.clone(),
                generation,
                system_sections: Vec::new(),
                contributor: Arc::new(|_: &ContributorInputSnapshot| Ok(Vec::new())),
            }],
        }
    }

    /// Registers one certified extension. The logical key is canonicalized
    /// and is the sole ordering identity; attestation is recorded separately.
    ///
    /// # Errors
    ///
    /// Returns an error when the logical identity is invalid, native-reserved,
    /// or already registered.
    pub fn register_extension(
        &mut self,
        logical_key: impl Into<String>,
        attestation: Option<String>,
        contributor: Arc<dyn ContextContributor>,
    ) -> Result<CertifiedExtensionIdentity, ContextAssemblyError> {
        let identity = CertifiedExtensionIdentity::new(logical_key)
            .map_err(ContextAssemblyError::InvalidContributorIdentity)?;
        if is_reserved_extension_key(identity.as_str()) {
            return Err(ContextAssemblyError::ReservedNativeIdentity(
                identity.as_str().to_owned(),
            ));
        }
        if self.extensions.iter().any(|registered| {
            registered.identity == ContextContributorIdentity::CertifiedExtension(identity.clone())
        }) {
            return Err(ContextAssemblyError::DuplicateSingleOwner(format!(
                "extension:{}",
                identity.as_str()
            )));
        }
        let generation = ContributorGeneration {
            identity: ContextContributorIdentity::CertifiedExtension(identity.clone()),
            attestation,
        };
        self.extensions.push(RegisteredExtension {
            identity: generation.identity.clone(),
            generation,
            system_sections: Vec::new(),
            contributor,
        });
        Ok(identity)
    }

    pub(crate) fn register_status(
        &mut self,
        status: Arc<super::status::StatusContextContributor>,
    ) -> Result<(), ContextAssemblyError> {
        self.register_native(NativeContextContributor::AgentStatus, status.clone())?;
        self.status = Some(status);
        Ok(())
    }

    pub(crate) fn status_expired(
        &self,
        conversation: &rustx_session::working_set::WorkingSet,
        staged: &[MessageBlock],
        accepted: Option<&AcceptedContext>,
    ) -> bool {
        if accepted.is_some_and(|context| context.status_omitted) {
            return false;
        }
        self.status
            .as_ref()
            .is_some_and(|status| status.status_expired(&conversation.snapshot(), staged))
    }

    pub(crate) fn refresh_compacted_status(
        &self,
        context: &mut AcceptedContext,
        conversation: &rustx_session::working_set::WorkingSet,
    ) -> Result<(), ContextAssemblyError> {
        let mut surface = conversation.snapshot();
        surface.compaction_generation =
            surface
                .compaction_generation
                .checked_add(1)
                .ok_or_else(|| {
                    ContextAssemblyError::InvalidProposal("projection activation exhausted".into())
                })?;
        self.restore_status(context, surface)
    }

    pub(crate) fn restore_status(
        &self,
        context: &mut AcceptedContext,
        surface: rustx_session::working_set::HistorySnapshot,
    ) -> Result<(), ContextAssemblyError> {
        let Some(status) = &self.status else {
            return Ok(());
        };
        let native = NativeContextContributor::AgentStatus;
        let owner = ContextContributorIdentity::Native(native);
        if context.status_omitted {
            let count = context.omissions.len();
            context
                .omissions
                .retain(|omission| omission.source != owner);
            if context.omissions.len() == count {
                context.omission_overflow -= 1;
            }
            context.status_omitted = false;
        }
        context
            .user_messages
            .retain(|entry| entry.producer != owner);
        context
            .generation
            .contributors
            .retain(|item| item.identity != owner);
        if let Some(proposal) = status.after_compaction(&context.opportunities, surface)? {
            let entry = contribution_entry(&owner, proposal, ContributionPhase::RequestTime, 0)?;
            context.append_native_entry(entry, native)?;
        }
        Ok(())
    }

    pub(crate) fn register_native(
        &mut self,
        identity: NativeContextContributor,
        contributor: Arc<dyn ContextContributor>,
    ) -> Result<(), ContextAssemblyError> {
        let generation = native_generation(identity);
        if self
            .extensions
            .iter()
            .any(|registered| registered.identity == generation.identity)
        {
            return Err(ContextAssemblyError::DuplicateSingleOwner(format!(
                "{:?}",
                generation.identity
            )));
        }
        self.extensions.push(RegisteredExtension {
            identity: generation.identity.clone(),
            generation,
            system_sections: Vec::new(),
            contributor,
        });
        Ok(())
    }

    /// Adds one immutable System section to a registered extension resource.
    /// The section is copied into every [`ContextAssembly`] clone and is
    /// therefore frozen by the owning Runtime Resource Snapshot. Dynamic
    /// request-time contributors can publish only conversational User facts.
    ///
    /// # Errors
    ///
    /// Returns an error for an unknown extension, empty/oversized content, or
    /// more than the bounded number of sections.
    pub fn register_extension_system_section(
        &mut self,
        identity: &CertifiedExtensionIdentity,
        content: impl Into<String>,
    ) -> Result<(), ContextAssemblyError> {
        let content = content.into();
        validate_text(&content, "extension system section")?;
        let registered = self
            .extensions
            .iter_mut()
            .find(|registered| {
                registered.identity
                    == ContextContributorIdentity::CertifiedExtension(identity.clone())
            })
            .ok_or_else(|| {
                ContextAssemblyError::UnregisteredContributor(identity.as_str().to_owned())
            })?;
        if registered.system_sections.len() >= MAX_PROPOSALS_PER_CONTRIBUTOR {
            return Err(ContextAssemblyError::ProposalLimitExceeded);
        }
        registered.system_sections.push(content);
        Ok(())
    }

    /// The mechanically derived native compatibility manifest.
    #[must_use]
    pub fn compatibility_manifest() -> ContextCompatibilityManifest {
        ContextCompatibilityManifest::native()
    }

    pub(crate) fn system_sections(
        &self,
        native: &NativeContextInput,
    ) -> Result<Vec<AcceptedSystemSection>, ContextAssemblyError> {
        let mut sections = native_system_sections(native)?;
        for registered in &self.extensions {
            for content in &registered.system_sections {
                sections.push(AcceptedSystemSection {
                    lane:
                        rustx_transcript::context::assembly::SystemSectionLane::CertifiedExtension,
                    contributor: registered.generation.identity.clone(),
                    content: content.clone(),
                });
            }
        }
        sections.sort_by(|left, right| {
            left.lane
                .cmp(&right.lane)
                .then_with(|| left.contributor.cmp(&right.contributor))
        });
        Ok(sections)
    }

    fn resolve_deferred_producer(
        &self,
        producer: &DeferredContextProducer,
    ) -> Result<ContributorGeneration, ContextAssemblyError> {
        let identity = match producer {
            DeferredContextProducer::Native { identity } => {
                ContextContributorIdentity::Native(*identity)
            }
            DeferredContextProducer::CertifiedExtension { identity } => {
                ContextContributorIdentity::CertifiedExtension(identity.clone())
            }
        };
        self.extensions
            .iter()
            .find(|entry| entry.identity == identity)
            .map(|entry| entry.generation.clone())
            .ok_or_else(|| {
                ContextAssemblyError::UnregisteredContributor(match &identity {
                    ContextContributorIdentity::Native(owner) => owner.logical_key().to_owned(),
                    ContextContributorIdentity::CertifiedExtension(owner) => {
                        owner.as_str().to_owned()
                    }
                })
            })
    }

    /// Assembles deferred, native, and certified-extension proposals against
    /// one finite immutable input snapshot. Returned User messages have
    /// trusted source/kind but no `MessageId`; the Agent Loop allocates and
    /// commits ids at its one admission boundary. Request-time native system
    /// sections, including Skill capability guidance, are returned separately
    /// and never enter that User-message admission path.
    ///
    /// `deferred` carries the proposals whose eligibility the Agent Loop
    /// established earlier, at the observer transaction boundary of a settled
    /// tool batch. They are validated, laned, and given provenance here by the
    /// *same* rules as request-time proposals of the same semantic owner:
    /// assembly reads their producer identity and nothing else about their
    /// timing.
    ///
    /// # Errors
    ///
    /// Returns an error when native values, deferred proposals, or contributor
    /// proposals violate the bounded assembly contract.
    #[allow(clippy::too_many_lines)]
    pub async fn assemble(
        &self,
        input: &ContributorInputSnapshot,
        native: &NativeContextInput,
        deferred: &[DeferredContextProposal],
    ) -> Result<AcceptedContext, ContextAssemblyError> {
        let mut entries = Vec::new();
        let mut native_sections = self.system_sections(native)?;
        if let Some(text) = &native.permission_reminder {
            entries.push(permission_reminder_entry(text)?);
        }

        if deferred.len() > MAX_DEFERRED_CONTEXT_PROPOSALS {
            return Err(ContextAssemblyError::ProposalLimitExceeded);
        }
        for (sequence, staged) in deferred.iter().enumerate() {
            let generation = self.resolve_deferred_producer(&staged.producer)?;
            entries.push(contribution_entry(
                &generation.identity,
                staged.proposal.clone(),
                ContributionPhase::Deferred,
                sequence,
            )?);
        }

        let mut extensions = self.extensions.clone();
        extensions.sort_by(|left, right| left.identity.cmp(&right.identity));
        let mut omissions = Vec::new();
        let mut omission_overflow = 0;
        let mut status_omitted = false;
        let mut omit = |source: &ContextContributorIdentity, reason| {
            status_omitted |= *source
                == ContextContributorIdentity::Native(NativeContextContributor::AgentStatus);
            if omissions.len() < MAX_CONTRIBUTION_OMISSIONS {
                omissions.push(ContributionOmission {
                    source: source.clone(),
                    reason,
                });
            } else {
                omission_overflow += 1;
            }
        };
        let mut optional = std::collections::BTreeSet::new();
        for registered in extensions {
            let requirement = registered.contributor.requirement();
            if requirement == ContributionRequirement::Optional {
                optional.insert(registered.identity.clone());
            }
            let proposals = match registered.contributor.contribute(input).await {
                Ok(proposals) => proposals,
                Err(ContextAssemblyError::AcquisitionFailed(detail))
                    if requirement == ContributionRequirement::Optional =>
                {
                    omit(
                        &registered.identity,
                        ContributionOmissionReason::AcquisitionFailed,
                    );
                    tracing::warn!(producer = ?registered.identity, %detail, "optional contribution acquisition failed");
                    continue;
                }
                Err(error) => return Err(error),
            };
            if proposals.len() > MAX_PROPOSALS_PER_CONTRIBUTOR {
                return Err(ContextAssemblyError::ProposalLimitExceeded);
            }
            for (sequence, proposal) in proposals.into_iter().enumerate() {
                entries.push(contribution_entry(
                    &registered.identity,
                    proposal,
                    ContributionPhase::RequestTime,
                    sequence,
                )?);
            }
        }

        let mut receipt_keys = std::collections::BTreeSet::new();
        for entry in &entries {
            for emission in &entry.emissions {
                emission
                    .validate()
                    .map_err(ContextAssemblyError::InvalidProposal)?;
                if !receipt_keys.insert((&entry.identity, &emission.key)) {
                    return Err(ContextAssemblyError::InvalidProposal(
                        "duplicate producer-scoped contribution key".into(),
                    ));
                }
            }
        }
        entries.sort_by(|left, right| {
            left.lane
                .cmp(&right.lane)
                .then_with(|| left.identity.cmp(&right.identity))
                .then_with(|| left.phase.cmp(&right.phase))
                .then_with(|| left.sequence.cmp(&right.sequence))
        });
        let mut remaining = MAX_CONTEXT_TEXT_BYTES;
        for entry in &entries {
            if !optional.contains(&entry.identity) {
                remaining = remaining.checked_sub(entry.text_bytes).ok_or_else(|| {
                    ContextAssemblyError::InvalidProposal(
                        "mandatory context exceeds the total contribution budget".to_owned(),
                    )
                })?;
            }
        }
        entries.retain(|entry| {
            if !optional.contains(&entry.identity) {
                return true;
            }
            if entry.text_bytes > remaining {
                omit(
                    &entry.identity,
                    ContributionOmissionReason::BudgetExceeded {
                        phase: entry.phase,
                        sequence: entry.sequence,
                    },
                );
                return false;
            }
            remaining -= entry.text_bytes;
            true
        });
        native_sections.sort_by(|left, right| {
            left.lane
                .cmp(&right.lane)
                .then_with(|| left.contributor.cmp(&right.contributor))
        });
        let owners = entries
            .iter()
            .map(|entry| &entry.identity)
            .chain(native_sections.iter().map(|section| &section.contributor))
            .collect::<std::collections::BTreeSet<_>>();
        let generations = owners
            .into_iter()
            .map(|identity| {
                if let Some(registered) = self
                    .extensions
                    .iter()
                    .find(|entry| &entry.identity == identity)
                {
                    return Ok(registered.generation.clone());
                }
                match identity {
                    ContextContributorIdentity::Native(
                        owner @ (NativeContextContributor::WorkspaceInstructions
                        | NativeContextContributor::SkillGuidance
                        | NativeContextContributor::CoreSystemIdentity
                        | NativeContextContributor::AgentProfile
                        | NativeContextContributor::PermissionReminder),
                    ) => Ok(native_generation(*owner)),
                    _ => Err(ContextAssemblyError::InvalidProposal(
                        "accepted context has no authoritative producer generation".to_owned(),
                    )),
                }
            })
            .collect::<Result<Vec<_>, _>>()?;

        Ok(AcceptedContext {
            tools: Vec::new(),
            code_mode: None,
            opportunities: input.opportunities.clone(),
            post_tool_batch_anchor: input.post_tool_batch_anchor,
            user_messages: entries
                .into_iter()
                .map(ContributionEntry::into_accepted)
                .collect(),
            omissions,
            omission_overflow,
            status_omitted,
            system_sections: native_sections,
            generation: ContextGeneration {
                id: 0,
                contributors: generations,
            },
        })
    }
}

use rustx_transcript::context::assembly::permission_reminder_content;

fn permission_reminder_entry(text: &str) -> Result<ContributionEntry, ContextAssemblyError> {
    validate_text(text, "permission reminder")?;
    contribution_entry(
        &ContextContributorIdentity::Native(NativeContextContributor::PermissionReminder),
        ContextProposal::NativeUserMessage {
            message: UserMessageProposal {
                content: permission_reminder_content(text),
            },
            metadata: ContextKind::NativeEnvironment,
            presentation: None,
            emissions: Vec::new(),
        },
        ContributionPhase::RequestTime,
        0,
    )
}

fn contribution_entry(
    identity: &ContextContributorIdentity,
    proposal: ContextProposal,
    phase: ContributionPhase,
    sequence: usize,
) -> Result<ContributionEntry, ContextAssemblyError> {
    let (lane, source, kind, message, presentation, emissions) = match proposal {
        ContextProposal::UserMessage(message) => {
            let (lane, source, kind) = user_lane_of(identity);
            (lane, source, kind, message, None, Vec::new())
        }
        ContextProposal::NativeUserMessage {
            message,
            metadata,
            presentation,
            emissions,
        } => {
            let (owner, lane) = match metadata.native_contribution_owner() {
                Some(binding) => binding,
                None if metadata == ContextKind::NativeEnvironment => {
                    let ContextContributorIdentity::Native(owner) = identity else {
                        return Err(ContextAssemblyError::InvalidProposal(
                            "native metadata has a non-native producer".to_owned(),
                        ));
                    };
                    (
                        *owner,
                        rustx_transcript::context::assembly::UserContextLane::TaskData,
                    )
                }
                None => {
                    return Err(ContextAssemblyError::InvalidProposal(
                        "metadata has no native producer".to_owned(),
                    ));
                }
            };
            if *identity != ContextContributorIdentity::Native(owner) {
                return Err(ContextAssemblyError::InvalidProposal(
                    "metadata does not belong to the registered producer".to_owned(),
                ));
            }
            (
                lane,
                UserSource::Runtime,
                metadata,
                message,
                presentation,
                emissions,
            )
        }
    };
    let content = message.content;
    let text_bytes = validated_text_bytes(&content)?;
    let check_id = crate::runtime::identity::MessageId::new("uncommitted-contribution");
    let check = ContributionStart {
        message_id: check_id.clone(),
        producer: identity.clone(),
        metadata: kind.clone(),
        presentation: presentation.clone(),
        emissions: emissions.clone(),
        opportunities: ContributionOpportunities::default(),
        post_tool_batch_anchor: None,
    };
    rustx_session::contribution::validate_contribution_message(
        &check,
        &MessageBlock::User(rustx_transcript::message::types::UserMessageBlock {
            id: check_id,
            content: content.clone(),
            source: source.clone(),
            kind: rustx_transcript::message::types::InboundKind::Context(kind.clone()),
            timestamp: None,
        }),
    )
    .map_err(|error| ContextAssemblyError::InvalidProposal(error.to_string()))?;
    Ok(ContributionEntry {
        lane,
        identity: identity.clone(),
        source,
        kind,
        content,
        text_bytes,
        presentation,
        emissions,
        phase,
        sequence,
    })
}

#[derive(Debug)]
struct ContributionEntry {
    presentation: Option<ContributionPresentation>,
    emissions: Vec<rustx_transcript::message::types::ContributionEmission>,
    lane: UserContextLane,
    identity: ContextContributorIdentity,
    source: UserSource,
    kind: ContextKind,
    content: Vec<UserContentBlock>,
    text_bytes: usize,
    phase: ContributionPhase,
    sequence: usize,
}

impl ContributionEntry {
    fn into_accepted(self) -> AcceptedUserContext {
        AcceptedUserContext {
            producer: self.identity,
            message_id: None,
            presentation: self.presentation,
            emissions: self.emissions,
            source: self.source,
            kind: self.kind,
            content: self.content,
        }
    }
}

fn native_section(
    lane: SystemSectionLane,
    contributor: NativeContextContributor,
    content: String,
) -> AcceptedSystemSection {
    AcceptedSystemSection {
        lane,
        contributor: ContextContributorIdentity::Native(contributor),
        content,
    }
}

pub(crate) fn native_system_sections(
    native: &NativeContextInput,
) -> Result<Vec<AcceptedSystemSection>, ContextAssemblyError> {
    let mut sections = Vec::new();
    if let Some(text) = &native.workspace_instructions {
        validate_text(text, "workspace instructions")?;
        sections.push(native_section(
            rustx_transcript::context::assembly::SystemSectionLane::WorkspaceInstructions,
            NativeContextContributor::WorkspaceInstructions,
            text.clone(),
        ));
    }
    let history_recall_guidance = match native.history_guidance {
        rustx_declarations::capabilities::selection::SourceExposure::Direct => Some(
            "Earlier compacted conversation history can be searched with `conversation_search` \
             and read verbatim as quoted evidence with `conversation_read`.",
        ),
        rustx_declarations::capabilities::selection::SourceExposure::CodeMode => Some(
            "Earlier compacted conversation history can be searched and read in `codemode` via \
             `tools.conversation_search` and `tools.conversation_read` (discoverable via \
             `tool_search`).",
        ),
        rustx_declarations::capabilities::selection::SourceExposure::Disabled => None,
    };
    let guidance = native
        .skill_guidance
        .iter()
        .cloned()
        .chain(
            native
                .code_mode
                .as_ref()
                .filter(|d| !d.direct_only)
                .map(CodeModeDirectory::render),
        )
        .collect::<Vec<_>>();
    let mut text = guidance.join("\n");
    if let Some(recall) = history_recall_guidance {
        if !text.is_empty() {
            text.push_str("\n\n");
        }
        text.push_str(recall);
    }
    if !text.is_empty() {
        validate_text(&text, "native Skill capability guidance")?;
        sections.push(native_section(
            rustx_transcript::context::assembly::SystemSectionLane::NativeCapabilityGuidance,
            NativeContextContributor::SkillGuidance,
            text,
        ));
    }
    if let Some(text) = &native.core_runtime_identity {
        validate_text(text, "core runtime identity")?;
        sections.push(native_section(
            rustx_transcript::context::assembly::SystemSectionLane::CoreRuntimeIdentity,
            NativeContextContributor::CoreSystemIdentity,
            text.clone(),
        ));
    }
    if let Some(text) = &native.agent_profile {
        validate_text(text, "agent profile")?;
        sections.push(native_section(
            rustx_transcript::context::assembly::SystemSectionLane::AgentProfile,
            NativeContextContributor::AgentProfile,
            text.clone(),
        ));
    }
    sections.sort_by(|left, right| {
        left.lane
            .cmp(&right.lane)
            .then_with(|| left.contributor.cmp(&right.contributor))
    });
    Ok(sections)
}

fn native_generation(contributor: NativeContextContributor) -> ContributorGeneration {
    ContributorGeneration {
        identity: ContextContributorIdentity::Native(contributor),
        attestation: None,
    }
}

fn is_reserved_extension_key(key: &str) -> bool {
    NativeContextContributor::ALL
        .into_iter()
        .any(|owner| owner.logical_key() == key)
}

fn validate_text(text: &str, label: &str) -> Result<(), ContextAssemblyError> {
    if text.trim().is_empty() {
        return Err(ContextAssemblyError::InvalidProposal(format!(
            "{label} must not be empty"
        )));
    }
    if text.len() > MAX_CONTEXT_TEXT_BYTES {
        return Err(ContextAssemblyError::InvalidProposal(format!(
            "{label} exceeds the bounded context size"
        )));
    }
    Ok(())
}

fn validated_text_bytes(content: &[UserContentBlock]) -> Result<usize, ContextAssemblyError> {
    if content.is_empty() {
        return Err(ContextAssemblyError::InvalidProposal(
            "a User context proposal must contain content".to_owned(),
        ));
    }
    let bytes = content
        .iter()
        .map(|block| match block {
            UserContentBlock::Text(text) | UserContentBlock::RuntimeArchive(text) => {
                text.text.len()
            }
            UserContentBlock::UploadedFile(_)
            | UserContentBlock::Image(_)
            | UserContentBlock::File(_) => 0,
        })
        .sum::<usize>();
    if bytes == 0 || bytes > MAX_CONTEXT_TEXT_BYTES {
        return Err(ContextAssemblyError::InvalidProposal(
            "a User context proposal must contain bounded text content".to_owned(),
        ));
    }
    Ok(bytes)
}

/// Renders the exact provider-neutral Effective System Prompt from the
/// already-admitted request-time sections. Canonical history has no System
/// role and therefore cannot become executable instruction authority.
#[must_use]
pub fn render_effective_system_prompt(sections: &[AcceptedSystemSection]) -> String {
    sections
        .iter()
        .map(|section| section.content.as_str())
        .collect::<Vec<_>>()
        .join("\n\n")
}

use rustx_transcript::context::assembly::UserContextLane;

#[cfg(test)]
pub(super) mod tests {
    use super::*;
    use rustx_transcript::message::content::TextBlock;
    use rustx_transcript::message::types::AgentStatusGenerationMetadata;

    pub(crate) fn input() -> ContributorInputSnapshot {
        ContributorInputSnapshot {
            restoring: false,
            pending_direct: Vec::new(),
            code_mode: None,
            attempt_id: AttemptId::new("attempt-1"),
            conversation_id: ConversationId::new("conv_413055e0-cb3a-7c6d-89b6-b446a98e0ad1"),
            turn: 1,
            surface_revision: SurfaceRevision::INITIAL,
            surface: rustx_session::working_set::HistorySnapshot {
                revision: SurfaceRevision::INITIAL,
                compaction_generation: 0,
                messages: rustx_session::working_set::selection::CanonicalSelection::default(),
            },
            opportunities: ContributionOpportunities::default(),
            post_tool_batch_anchor: None,
            claimed_inbound: Vec::new(),
            workspace_root: PathBuf::from("/workspace"),
            capability_revision: CapabilityRevision::new(3),
        }
    }

    fn native_status_proposal() -> ContextProposal {
        ContextProposal::NativeUserMessage {
            presentation: None,
            emissions: vec![],
            message: UserMessageProposal {
                content: vec![UserContentBlock::Text(TextBlock {
                    text: "registered native context".to_owned(),
                })],
            },
            metadata: ContextKind::AgentStatus(
                AgentStatusGenerationMetadata::new(
                    chrono::DateTime::from_timestamp(0, 0).expect("epoch"),
                    vec![rustx_transcript::message::types::AgentStatusModuleId::Time],
                )
                .expect("valid metadata"),
            ),
        }
    }

    #[tokio::test]
    async fn permission_reminder_is_native_user_context_with_stable_system_authority() {
        let assembly = ContextAssembly::new();
        let native = NativeContextInput {
            core_runtime_identity: Some("core identity".into()),
            permission_reminder: Some("Execution permission mode: plan.".into()),
            ..NativeContextInput::default()
        };
        let accepted = assembly.assemble(&input(), &native, &[]).await.unwrap();
        assert_eq!(
            render_effective_system_prompt(&accepted.system_sections),
            "core identity"
        );
        assert_eq!(accepted.user_messages.len(), 1);
        let reminder = &accepted.user_messages[0];
        assert_eq!(reminder.source, UserSource::Runtime);
        assert_eq!(reminder.kind, ContextKind::NativeEnvironment);
        assert_eq!(
            reminder.producer,
            ContextContributorIdentity::Native(NativeContextContributor::PermissionReminder)
        );
        assert_eq!(
            reminder.content,
            vec![UserContentBlock::Text(TextBlock {
                text: "<system-reminder>\nExecution permission mode: plan.\n</system-reminder>"
                    .into(),
            })]
        );
        let quiet = assembly
            .assemble(
                &input(),
                &NativeContextInput {
                    permission_reminder: None,
                    ..native
                },
                &[],
            )
            .await
            .unwrap();
        assert_eq!(quiet.system_sections, accepted.system_sections);
        assert_eq!(quiet.user_messages, [] as [AcceptedUserContext; 0]);
    }

    #[tokio::test]
    async fn registered_native_metadata_is_bound_to_its_producer() {
        let contributor =
            Arc::new(|_: &ContributorInputSnapshot| Ok(vec![native_status_proposal()]));
        let mut assembly = ContextAssembly::new();
        assembly
            .register_native(NativeContextContributor::AgentStatus, contributor.clone())
            .unwrap();
        let accepted = assembly
            .assemble(&input(), &NativeContextInput::default(), &[])
            .await
            .unwrap();
        assert_eq!(accepted.user_messages.len(), 1);
        assert_eq!(accepted.user_messages[0].source, UserSource::Runtime);
        assert_eq!(
            accepted.generation.contributors,
            vec![native_generation(NativeContextContributor::AgentStatus)]
        );
        assert!(matches!(
            assembly.register_native(NativeContextContributor::AgentStatus, contributor.clone()),
            Err(ContextAssemblyError::DuplicateSingleOwner(_))
        ));

        let mut invalid = ContextAssembly::new();
        invalid
            .register_native(NativeContextContributor::GoalStatus, contributor)
            .unwrap();
        assert!(matches!(
            invalid
                .assemble(&input(), &NativeContextInput::default(), &[])
                .await,
            Err(ContextAssemblyError::InvalidProposal(_))
        ));
    }

    struct OptionalProposals(Result<Vec<ContextProposal>, ContextAssemblyError>);

    impl ContextContributor for OptionalProposals {
        fn requirement(&self) -> ContributionRequirement {
            ContributionRequirement::Optional
        }

        fn contribute<'a>(
            &'a self,
            _: &'a ContributorInputSnapshot,
        ) -> BoxFuture<'a, Result<Vec<ContextProposal>, ContextAssemblyError>> {
            Box::pin(async { self.0.clone() })
        }
    }

    #[tokio::test]
    async fn omitted_time_cannot_displace_mandatory_context_after_compaction() {
        for mut assembly in [
            ContextAssembly::new(),
            ContextAssembly::with_overflowing_optional_failures(),
        ] {
            assembly
                .register_status(Arc::new(crate::context::status::StatusContextContributor {
                    engine: std::sync::Mutex::new(crate::context::AgentStatusEngine::default()),
                    background: Arc::new(Vec::new),
                    delegates: Arc::new(Vec::new),
                    todo: Arc::new(|| None),
                }))
                .unwrap();
            let required = "x".repeat(MAX_CONTEXT_TEXT_BYTES);
            let message = user_message(&required);
            assembly
                .register_extension(
                    "required",
                    None,
                    Arc::new(move |_: &ContributorInputSnapshot| {
                        Ok(vec![ContextProposal::UserMessage(message.clone())])
                    }),
                )
                .unwrap();
            let mut accepted = assembly
                .assemble(&input(), &NativeContextInput::default(), &[])
                .await
                .unwrap();
            let conversation = rustx_session::working_set::WorkingSet::new();
            for _ in 0..2 {
                assembly
                    .refresh_compacted_status(&mut accepted, &conversation)
                    .unwrap();
                assert_eq!(texts(&accepted), [required.as_str()]);
                assert!(accepted.status_omitted);
                if accepted.omission_overflow == 0 {
                    assert_eq!(accepted.omissions.len(), 1);
                    assert_eq!(
                        accepted.omissions[0].source,
                        ContextContributorIdentity::Native(NativeContextContributor::AgentStatus)
                    );
                } else {
                    assert_eq!(accepted.omission_overflow, 2);
                }
                assert!(!assembly.status_expired(&conversation, &[], Some(&accepted)));
            }
        }
    }

    #[tokio::test]
    async fn optional_omissions_reserve_mandatory_bytes_and_preserve_order() {
        let required = "r".repeat(MAX_CONTEXT_TEXT_BYTES - 2);
        for reverse in [false, true] {
            let mut assembly = ContextAssembly::new();
            let mut registrations = [("alpha", ["big", "é"]), ("beta", ["x", "y"])];
            if reverse {
                registrations.reverse();
            }
            for (key, values) in registrations {
                let proposals = values.map(user).to_vec();
                assembly
                    .register_extension(key, None, Arc::new(OptionalProposals(Ok(proposals))))
                    .unwrap();
            }
            let message = user_message(&required);
            assembly
                .register_extension(
                    "zeta",
                    None,
                    Arc::new(move |_: &ContributorInputSnapshot| {
                        Ok(vec![ContextProposal::UserMessage(message.clone())])
                    }),
                )
                .unwrap();
            let accepted = assembly
                .assemble(&input(), &NativeContextInput::default(), &[])
                .await
                .unwrap();
            assert_eq!(texts(&accepted), ["é", required.as_str()]);
            assert_eq!(
                accepted.omissions,
                [("alpha", 0), ("beta", 0), ("beta", 1)].map(|(key, sequence)| {
                    ContributionOmission {
                        source: extension_identity(key),
                        reason: ContributionOmissionReason::BudgetExceeded {
                            phase: ContributionPhase::RequestTime,
                            sequence,
                        },
                    }
                })
            );
            assert_eq!(accepted.omission_overflow, 0);
        }
    }

    impl ContextAssembly {
        pub(crate) fn with_overflowing_optional_failures() -> Self {
            let mut assembly = ContextAssembly::new();
            for index in (0..=MAX_CONTRIBUTION_OMISSIONS).rev() {
                assembly
                    .register_extension(
                        format!("source-{index:04}"),
                        None,
                        Arc::new(OptionalProposals(Err(
                            ContextAssemblyError::AcquisitionFailed("unavailable".into()),
                        ))),
                    )
                    .unwrap();
            }
            assembly
        }
    }

    #[tokio::test]
    async fn optional_omissions_bound_acquisition_failures() {
        let assembly = ContextAssembly::with_overflowing_optional_failures();
        let accepted = assembly
            .assemble(&input(), &NativeContextInput::default(), &[])
            .await
            .unwrap();
        assert_eq!(accepted.user_messages.len(), 0);
        assert_eq!(accepted.omissions.len(), MAX_CONTRIBUTION_OMISSIONS);
        assert_eq!(accepted.omission_overflow, 1);
        for (index, omission) in accepted.omissions.iter().enumerate() {
            assert_eq!(
                omission.source,
                extension_identity(&format!("source-{index:04}"))
            );
            assert_eq!(
                omission.reason,
                ContributionOmissionReason::AcquisitionFailed
            );
        }
    }

    #[tokio::test]
    async fn optional_omissions_cannot_hide_mandatory_overflow() {
        let assembly = assembly_with_extension("required", None, Some("x"));
        let deferred = native_deferred(&"r".repeat(MAX_CONTEXT_TEXT_BYTES));
        assert!(matches!(
            assembly
                .assemble(&input(), &NativeContextInput::default(), &[deferred])
                .await,
            Err(ContextAssemblyError::InvalidProposal(_))
        ));
    }

    #[tokio::test]
    async fn accepted_generation_retains_system_only_owners_and_registered_attestation() {
        for acquisition in [
            Ok(Vec::new()),
            Err(ContextAssemblyError::AcquisitionFailed(
                "unavailable".into(),
            )),
        ] {
            let mut assembly = ContextAssembly::new();
            let identity = assembly
                .register_extension(
                    "system.only",
                    Some("package-7".into()),
                    Arc::new(OptionalProposals(acquisition)),
                )
                .unwrap();
            assembly
                .register_extension_system_section(&identity, "extension system")
                .unwrap();
            let native = NativeContextInput {
                workspace_instructions: Some("workspace".into()),
                skill_guidance: Some("skills".into()),
                tool_mode: rustx_declarations::capabilities::selection::CodeMode::default(),
                code_mode: None,
                history_guidance:
                    rustx_declarations::capabilities::selection::SourceExposure::Disabled,
                core_runtime_identity: Some("core".into()),
                agent_profile: Some("profile".into()),
                permission_reminder: None,
            };
            let accepted = assembly.assemble(&input(), &native, &[]).await.unwrap();
            assert_eq!(
                accepted.user_messages,
                [] as [crate::context::assembly::AcceptedUserContext; 0]
            );
            assert_eq!(
                render_effective_system_prompt(&accepted.system_sections),
                "core\n\nprofile\n\nworkspace\n\nextension system\n\nskills"
            );
            let mut expected = vec![
                native_generation(NativeContextContributor::WorkspaceInstructions),
                native_generation(NativeContextContributor::SkillGuidance),
                native_generation(NativeContextContributor::CoreSystemIdentity),
                native_generation(NativeContextContributor::AgentProfile),
                ContributorGeneration {
                    identity: ContextContributorIdentity::CertifiedExtension(identity),
                    attestation: Some("package-7".into()),
                },
            ];
            expected.sort_by(|left, right| left.identity.cmp(&right.identity));
            assert_eq!(accepted.generation.contributors, expected);
        }
    }

    #[tokio::test]
    async fn accepted_generation_retains_partial_survivors_and_system_only_budget_exclusions() {
        for reverse in [false, true] {
            let mut assembly = ContextAssembly::new();
            let mut registrations = [
                ("alpha", vec!["a".repeat(600_000), "b".repeat(600_000)]),
                ("beta", vec!["c".repeat(600_000)]),
                ("gamma", vec!["d".repeat(600_000)]),
            ];
            if reverse {
                registrations.reverse();
            }
            for (key, texts) in registrations {
                let identity = assembly
                    .register_extension(
                        key,
                        Some(format!("{key}-package")),
                        Arc::new(OptionalProposals(Ok(texts
                            .into_iter()
                            .map(|text| ContextProposal::UserMessage(user_message(&text)))
                            .collect()))),
                    )
                    .unwrap();
                if key == "gamma" {
                    assembly
                        .register_extension_system_section(&identity, "surviving system")
                        .unwrap();
                }
            }
            let accepted = assembly
                .assemble(&input(), &NativeContextInput::default(), &[])
                .await
                .unwrap();
            assert_eq!(accepted.user_messages.len(), 1);
            assert_eq!(
                accepted.user_messages[0].producer,
                extension_identity("alpha")
            );
            assert_eq!(accepted.system_sections.len(), 1);
            assert_eq!(
                accepted.generation.contributors,
                ["alpha", "gamma"].map(|key| ContributorGeneration {
                    identity: extension_identity(key),
                    attestation: Some(format!("{key}-package")),
                })
            );
        }
    }

    #[tokio::test]
    async fn extension_order_uses_logical_identity_not_registration_order() {
        let first = Arc::new(|_: &ContributorInputSnapshot| {
            Ok(vec![ContextProposal::UserMessage(UserMessageProposal {
                content: vec![UserContentBlock::Text(TextBlock {
                    text: "z".to_owned(),
                })],
            })])
        });
        let second = Arc::new(|_: &ContributorInputSnapshot| {
            Ok(vec![ContextProposal::UserMessage(UserMessageProposal {
                content: vec![UserContentBlock::Text(TextBlock {
                    text: "a".to_owned(),
                })],
            })])
        });
        let mut left = ContextAssembly::new();
        left.register_extension("zeta", Some("v1".to_owned()), first)
            .expect("zeta");
        left.register_extension("alpha", Some("v1".to_owned()), second)
            .expect("alpha");
        let mut right = ContextAssembly::new();
        right
            .register_extension(
                "alpha",
                Some("v2".to_owned()),
                Arc::new(|_: &ContributorInputSnapshot| {
                    Ok(vec![ContextProposal::UserMessage(UserMessageProposal {
                        content: vec![UserContentBlock::Text(TextBlock {
                            text: "a".to_owned(),
                        })],
                    })])
                }),
            )
            .expect("alpha");
        right
            .register_extension(
                "zeta",
                Some("v9".to_owned()),
                Arc::new(|_: &ContributorInputSnapshot| {
                    Ok(vec![ContextProposal::UserMessage(UserMessageProposal {
                        content: vec![UserContentBlock::Text(TextBlock {
                            text: "z".to_owned(),
                        })],
                    })])
                }),
            )
            .expect("zeta");
        let a = left
            .assemble(&input(), &NativeContextInput::default(), &[])
            .await
            .expect("left");
        let b = right
            .assemble(&input(), &NativeContextInput::default(), &[])
            .await
            .expect("right");
        assert_eq!(a.user_messages, b.user_messages);
        assert_eq!(
            a.generation.contributors[0].identity,
            b.generation.contributors[0].identity
        );
        assert_ne!(
            a.generation.contributors[0].attestation,
            b.generation.contributors[0].attestation
        );
    }

    #[test]
    fn extension_cannot_claim_native_identity() {
        let mut assembly = ContextAssembly::new();
        for owner in NativeContextContributor::ALL {
            for key in [
                owner.logical_key().to_owned(),
                owner.logical_key().to_ascii_uppercase(),
            ] {
                let error = assembly
                    .register_extension(
                        key,
                        None,
                        Arc::new(|_: &ContributorInputSnapshot| Ok(Vec::new())),
                    )
                    .expect_err("reserved identity must reject");
                assert!(matches!(
                    error,
                    ContextAssemblyError::ReservedNativeIdentity(_)
                ));
            }
        }
    }

    #[tokio::test]
    async fn extension_provenance_and_identity_are_core_assigned() {
        let mut assembly = ContextAssembly::new();
        assembly
            .register_extension(
                "Example.Extension",
                Some("package-generation-1".to_owned()),
                Arc::new(|_: &ContributorInputSnapshot| {
                    Ok(vec![ContextProposal::UserMessage(UserMessageProposal {
                        content: vec![UserContentBlock::Text(TextBlock {
                            text: "extension context".to_owned(),
                        })],
                    })])
                }),
            )
            .expect("register extension");
        let accepted = assembly
            .assemble(&input(), &NativeContextInput::default(), &[])
            .await
            .expect("assemble extension");
        assert_eq!(accepted.user_messages.len(), 1);
        assert_eq!(
            accepted.user_messages[0].source,
            UserSource::Extension {
                contributor: CertifiedExtensionIdentity::new("example.extension")
                    .expect("identity")
            }
        );
        assert_eq!(
            accepted.user_messages[0].kind,
            ContextKind::ExtensionEnvironment
        );
        let identity = &accepted.generation.contributors[0].identity;
        let encoded = serde_json::to_string(identity).expect("serialize identity");
        let decoded: ContextContributorIdentity =
            serde_json::from_str(&encoded).expect("deserialize identity");
        assert_eq!(&decoded, identity);
    }

    #[tokio::test]
    async fn native_provenance_is_assigned_by_core() {
        let mut assembly = ContextAssembly::new();
        assembly
            .register_native(
                NativeContextContributor::AgentStatus,
                Arc::new(|_: &ContributorInputSnapshot| Ok(vec![native_status_proposal()])),
            )
            .unwrap();
        let accepted = assembly
            .assemble(
                &input(),
                &NativeContextInput {
                    ..NativeContextInput::default()
                },
                &[],
            )
            .await
            .expect("native proposal");
        assert_eq!(accepted.user_messages[0].source, UserSource::Runtime);
        assert!(matches!(
            &accepted.user_messages[0].kind,
            ContextKind::AgentStatus(_)
        ));
    }

    #[tokio::test]
    async fn system_sections_use_native_slots_and_stable_extension_order() {
        let mut assembly = ContextAssembly::new();
        let zeta = assembly
            .register_extension(
                "zeta.extension",
                Some("package-v2".to_owned()),
                Arc::new(|_: &ContributorInputSnapshot| Ok(Vec::<ContextProposal>::new())),
            )
            .expect("zeta extension");
        assembly
            .register_extension_system_section(&zeta, "zeta section")
            .expect("zeta section");
        let alpha = assembly
            .register_extension(
                "alpha.extension",
                Some("package-v1".to_owned()),
                Arc::new(|_: &ContributorInputSnapshot| Ok(Vec::<ContextProposal>::new())),
            )
            .expect("alpha extension");
        assembly
            .register_extension_system_section(&alpha, "alpha section")
            .expect("alpha section");

        let accepted = assembly
            .assemble(
                &input(),
                &NativeContextInput {
                    core_runtime_identity: Some("core identity".to_owned()),
                    agent_profile: Some("agent profile".to_owned()),
                    workspace_instructions: Some("workspace".to_owned()),
                    skill_guidance: Some("skill catalog".to_owned()),
                    tool_mode: rustx_declarations::capabilities::selection::CodeMode::default(),
                    code_mode: None,
                    history_guidance:
                        rustx_declarations::capabilities::selection::SourceExposure::Disabled,
                    permission_reminder: None,
                },
                &[],
            )
            .await
            .expect("system sections assemble");
        assert_eq!(
            accepted
                .system_sections
                .iter()
                .map(|section| section.content.as_str())
                .collect::<Vec<_>>(),
            vec![
                "core identity",
                "agent profile",
                "workspace",
                "alpha section",
                "zeta section",
                "skill catalog"
            ]
        );
        assert_eq!(
            accepted.system_sections[0].contributor,
            ContextContributorIdentity::Native(NativeContextContributor::CoreSystemIdentity)
        );
        assert_eq!(
            accepted.user_messages,
            [] as [crate::context::assembly::AcceptedUserContext; 0]
        );
        assert_eq!(
            accepted.system_sections[5].contributor,
            ContextContributorIdentity::Native(NativeContextContributor::SkillGuidance)
        );
        assert_eq!(
            render_effective_system_prompt(&accepted.system_sections),
            "core identity\n\nagent profile\n\nworkspace\n\nalpha section\n\nzeta section\n\nskill catalog"
        );
    }

    #[tokio::test]
    async fn absent_skill_catalog_adds_no_system_section() {
        let accepted = ContextAssembly::new()
            .assemble(&input(), &NativeContextInput::default(), &[])
            .await
            .expect("empty native context assembles");
        assert_eq!(
            accepted.user_messages,
            [] as [crate::context::assembly::AcceptedUserContext; 0]
        );
        assert_eq!(
            accepted.system_sections,
            [] as [rustx_transcript::context::assembly::AcceptedSystemSection; 0]
        );
        assert_eq!(
            render_effective_system_prompt(&accepted.system_sections),
            ""
        );
    }

    #[tokio::test]
    async fn history_guidance_is_gated_by_source_exposure() {
        use rustx_declarations::capabilities::selection::SourceExposure;
        let assembly = ContextAssembly::new();

        let disabled = assembly
            .assemble(
                &input(),
                &NativeContextInput {
                    history_guidance: SourceExposure::Disabled,
                    ..NativeContextInput::default()
                },
                &[],
            )
            .await
            .expect("disabled guidance");
        assert_eq!(disabled.system_sections, [] as [AcceptedSystemSection; 0]);

        let direct = assembly
            .assemble(
                &input(),
                &NativeContextInput {
                    skill_guidance: Some("skills".to_owned()),
                    history_guidance: SourceExposure::Direct,
                    ..NativeContextInput::default()
                },
                &[],
            )
            .await
            .expect("direct guidance");
        assert_eq!(direct.system_sections.len(), 1);
        assert_eq!(
            direct.system_sections[0].lane,
            rustx_transcript::context::assembly::SystemSectionLane::NativeCapabilityGuidance
        );
        assert!(
            direct.system_sections[0]
                .content
                .contains("conversation_search")
        );
        assert!(
            direct.system_sections[0]
                .content
                .contains("conversation_read")
        );
        assert!(
            !direct.system_sections[0]
                .content
                .contains("tools.conversation_search")
        );
        assert!(direct.system_sections[0].content.starts_with("skills\n\n"));

        let code_mode = assembly
            .assemble(
                &input(),
                &NativeContextInput {
                    history_guidance: SourceExposure::CodeMode,
                    ..NativeContextInput::default()
                },
                &[],
            )
            .await
            .expect("code mode guidance");
        assert_eq!(code_mode.system_sections.len(), 1);
        assert_eq!(
            code_mode.system_sections[0].lane,
            rustx_transcript::context::assembly::SystemSectionLane::NativeCapabilityGuidance
        );
        assert!(code_mode.system_sections[0].content.contains("codemode"));
        assert!(
            code_mode.system_sections[0]
                .content
                .contains("tools.conversation_search")
        );
        assert!(
            code_mode.system_sections[0]
                .content
                .contains("tools.conversation_read")
        );
        assert!(code_mode.system_sections[0].content.contains("tool_search"));
    }

    fn user_message(text: &str) -> UserMessageProposal {
        UserMessageProposal {
            content: vec![UserContentBlock::Text(TextBlock {
                text: text.to_owned(),
            })],
        }
    }

    fn user(text: &str) -> ContextProposal {
        ContextProposal::UserMessage(user_message(text))
    }

    fn native_deferred(text: &str) -> DeferredContextProposal {
        DeferredContextProposal {
            producer: DeferredContextProducer::Native {
                identity:
                    crate::runtime::identity::NativeContextContributor::RuntimeToolObservation,
            },
            proposal: ContextProposal::UserMessage(user_message(text)),
        }
    }

    fn extension_deferred(key: &str, text: &str) -> DeferredContextProposal {
        DeferredContextProposal {
            producer: DeferredContextProducer::CertifiedExtension {
                identity: CertifiedExtensionIdentity::new(key).expect("identity"),
            },
            proposal: ContextProposal::UserMessage(user_message(text)),
        }
    }

    fn extension_identity(key: &str) -> ContextContributorIdentity {
        ContextContributorIdentity::CertifiedExtension(
            CertifiedExtensionIdentity::new(key).expect("identity"),
        )
    }

    fn extension_source(key: &str) -> UserSource {
        UserSource::Extension {
            contributor: CertifiedExtensionIdentity::new(key).expect("identity"),
        }
    }

    fn assembly_with_extension(
        key: &'static str,
        attestation: Option<String>,
        request_time: Option<&'static str>,
    ) -> ContextAssembly {
        let mut assembly = ContextAssembly::new();
        assembly
            .register_extension(
                key,
                attestation,
                Arc::new(move |_: &ContributorInputSnapshot| {
                    Ok(request_time.map_or_else(Vec::new, |text| vec![user(text)]))
                }),
            )
            .expect("register extension");
        assembly
    }

    fn texts(accepted: &AcceptedContext) -> Vec<String> {
        accepted
            .user_messages
            .iter()
            .map(|message| match &message.content[0] {
                UserContentBlock::Text(text) => text.text.clone(),
                _ => unreachable!("text proposals"),
            })
            .collect()
    }

    #[tokio::test]
    async fn native_deferred_proposals_receive_native_provenance() {
        let assembly = ContextAssembly::new();
        let accepted = assembly
            .assemble(
                &input(),
                &NativeContextInput::default(),
                &[native_deferred("A1"), native_deferred("A2")],
            )
            .await
            .expect("assemble native deferred context");
        assert_eq!(
            accepted
                .user_messages
                .iter()
                .map(|message| (message.source.clone(), message.kind.clone()))
                .collect::<Vec<_>>(),
            vec![
                (UserSource::Runtime, ContextKind::RuntimeToolObservation),
                (UserSource::Runtime, ContextKind::RuntimeToolObservation),
            ]
        );
        assert_eq!(texts(&accepted), vec!["A1".to_owned(), "A2".to_owned()]);
        assert_eq!(
            accepted.generation.contributors,
            vec![ContributorGeneration {
                identity: ContextContributorIdentity::Native(
                    NativeContextContributor::RuntimeToolObservation,
                ),
                attestation: None,
            }],
            "the accepted generation explains the deferred-context owner exactly once"
        );
    }

    #[tokio::test]
    async fn registered_extension_deferred_context_uses_the_registered_generation() {
        let assembly =
            assembly_with_extension("example.extension", Some("package-7".to_owned()), None);
        let accepted = assembly
            .assemble(
                &input(),
                &NativeContextInput::default(),
                &[extension_deferred("example.extension", "deferred")],
            )
            .await
            .expect("assemble extension deferred context");
        assert_eq!(accepted.user_messages.len(), 1);
        assert_eq!(
            accepted.user_messages[0].source,
            extension_source("example.extension"),
            "extension provenance survives deferred timing"
        );
        assert_eq!(
            accepted.user_messages[0].kind,
            ContextKind::ExtensionEnvironment,
            "the semantic family follows the owner, not the timing"
        );
        assert_eq!(
            accepted.generation.contributors,
            vec![ContributorGeneration {
                identity: extension_identity("example.extension"),
                attestation: Some("package-7".to_owned()),
            }],
            "the authoritative registered attestation is used, not a synthesized one"
        );
    }

    #[tokio::test]
    async fn a_post_tool_only_registered_extension_still_uses_its_registration() {
        let assembly = assembly_with_extension("observer.only", Some("package-3".to_owned()), None);
        let accepted = assembly
            .assemble(
                &input(),
                &NativeContextInput::default(),
                &[extension_deferred("observer.only", "post-tool only")],
            )
            .await
            .expect("assemble post-tool-only extension context");
        assert_eq!(texts(&accepted), vec!["post-tool only".to_owned()]);
        assert_eq!(
            accepted.user_messages[0].source,
            extension_source("observer.only")
        );
        assert_eq!(
            accepted.generation.contributors,
            vec![ContributorGeneration {
                identity: extension_identity("observer.only"),
                attestation: Some("package-3".to_owned()),
            }],
            "a producer that only defers is still explained by its registration"
        );
    }

    #[tokio::test]
    async fn an_unregistered_extension_producer_is_rejected() {
        let assembly = assembly_with_extension("known.extension", None, Some("request-time"));
        let error = assembly
            .assemble(
                &input(),
                &NativeContextInput::default(),
                &[extension_deferred("unknown.extension", "unauthorized")],
            )
            .await
            .expect_err("an unregistered producer cannot mint extension provenance");
        assert_eq!(
            error,
            ContextAssemblyError::UnregisteredContributor("unknown.extension".to_owned())
        );

        let error = assembly
            .assemble(
                &input(),
                &NativeContextInput::default(),
                &[
                    native_deferred("native fact"),
                    extension_deferred("unknown.extension", "unauthorized"),
                ],
            )
            .await
            .expect_err("the whole deferred batch is rejected");
        assert_eq!(
            error,
            ContextAssemblyError::UnregisteredContributor("unknown.extension".to_owned())
        );
    }

    #[tokio::test]
    async fn a_producer_cannot_claim_a_native_reserved_identity() {
        let mut assembly = ContextAssembly::new();
        let error = assembly
            .register_extension(
                NativeContextContributor::RuntimeToolObservation.logical_key(),
                None,
                Arc::new(|_: &ContributorInputSnapshot| Ok(Vec::new())),
            )
            .expect_err("the native key is reserved");
        assert!(matches!(
            error,
            ContextAssemblyError::ReservedNativeIdentity(_)
        ));

        let error = assembly
            .assemble(
                &input(),
                &NativeContextInput::default(),
                &[extension_deferred(
                    NativeContextContributor::RuntimeToolObservation.logical_key(),
                    "impersonation",
                )],
            )
            .await
            .expect_err("a reserved key is never a registered extension");
        assert_eq!(
            error,
            ContextAssemblyError::UnregisteredContributor(
                NativeContextContributor::RuntimeToolObservation
                    .logical_key()
                    .to_owned()
            )
        );
    }

    #[tokio::test]
    async fn deferred_and_request_time_context_of_one_owner_agree_on_semantics() {
        let assembly = assembly_with_extension(
            "example.extension",
            Some("package-1".to_owned()),
            Some("request-time"),
        );
        let accepted = assembly
            .assemble(
                &input(),
                &NativeContextInput::default(),
                &[extension_deferred("example.extension", "deferred")],
            )
            .await
            .expect("assemble mixed-phase extension context");
        assert_eq!(
            texts(&accepted),
            vec!["deferred".to_owned(), "request-time".to_owned()],
            "the deferred fact describes the preceding tool batch and precedes it"
        );
        assert_eq!(
            accepted.user_messages[0].source, accepted.user_messages[1].source,
            "one owner has one provenance regardless of timing"
        );
        assert_eq!(
            accepted.user_messages[0].kind,
            accepted.user_messages[1].kind
        );
        assert_eq!(
            accepted.generation.contributors,
            vec![ContributorGeneration {
                identity: extension_identity("example.extension"),
                attestation: Some("package-1".to_owned()),
            }],
            "one owner appears once, with its registered attestation"
        );
    }

    #[tokio::test]
    async fn deferred_producers_keep_deterministic_identity_order() {
        let mut assembly = ContextAssembly::new();
        for key in ["zeta.extension", "alpha.extension"] {
            assembly
                .register_extension(
                    key,
                    None,
                    Arc::new(|_: &ContributorInputSnapshot| Ok(Vec::new())),
                )
                .expect("register extension");
        }
        let staged = [
            extension_deferred("zeta.extension", "z1"),
            native_deferred("n1"),
            extension_deferred("alpha.extension", "a1"),
            extension_deferred("zeta.extension", "z2"),
            native_deferred("n2"),
            extension_deferred("alpha.extension", "a2"),
        ];
        let mut reversed = staged.clone();
        reversed.reverse();

        let forward = assembly
            .assemble(&input(), &NativeContextInput::default(), &staged)
            .await
            .expect("forward staging");
        let owners = |accepted: &AcceptedContext| {
            accepted
                .user_messages
                .iter()
                .map(|message| (message.source.clone(), message.kind.clone()))
                .collect::<Vec<_>>()
        };
        assert_eq!(
            owners(&forward),
            vec![
                (UserSource::Runtime, ContextKind::RuntimeToolObservation),
                (UserSource::Runtime, ContextKind::RuntimeToolObservation),
                (
                    extension_source("alpha.extension"),
                    ContextKind::ExtensionEnvironment
                ),
                (
                    extension_source("alpha.extension"),
                    ContextKind::ExtensionEnvironment
                ),
                (
                    extension_source("zeta.extension"),
                    ContextKind::ExtensionEnvironment
                ),
                (
                    extension_source("zeta.extension"),
                    ContextKind::ExtensionEnvironment
                ),
            ],
            "owners are grouped by lane then logical identity"
        );
        assert_eq!(
            texts(&forward),
            vec![
                "n1".to_owned(),
                "n2".to_owned(),
                "a1".to_owned(),
                "a2".to_owned(),
                "z1".to_owned(),
                "z2".to_owned()
            ],
            "each owner keeps its own FIFO order"
        );

        let backward = assembly
            .assemble(&input(), &NativeContextInput::default(), &reversed)
            .await
            .expect("reversed staging");
        assert_eq!(
            owners(&backward),
            owners(&forward),
            "the owner order never depends on staging/registration order"
        );
        assert_eq!(
            texts(&backward),
            vec![
                "n2".to_owned(),
                "n1".to_owned(),
                "a2".to_owned(),
                "a1".to_owned(),
                "z2".to_owned(),
                "z1".to_owned()
            ],
            "only each owner's own FIFO order follows the buffer"
        );
    }

    #[tokio::test]
    async fn deferred_context_uses_the_one_total_lane_order() {
        let mut assembly =
            assembly_with_extension("example.extension", None, Some("extension context"));
        assembly
            .register_native(
                NativeContextContributor::AgentStatus,
                Arc::new(|_: &ContributorInputSnapshot| Ok(vec![native_status_proposal()])),
            )
            .unwrap();
        let accepted = assembly
            .assemble(
                &input(),
                &NativeContextInput {
                    workspace_instructions: Some("workspace".to_owned()),
                    ..NativeContextInput::default()
                },
                &[
                    native_deferred("A1"),
                    native_deferred("A2"),
                    extension_deferred("example.extension", "deferred extension"),
                ],
            )
            .await
            .expect("assemble deferred context");
        assert_eq!(
            accepted
                .user_messages
                .iter()
                .map(|message| (message.kind.clone(), message.source.clone()))
                .collect::<Vec<_>>(),
            vec![
                (ContextKind::RuntimeToolObservation, UserSource::Runtime),
                (ContextKind::RuntimeToolObservation, UserSource::Runtime),
                (
                    ContextKind::ExtensionEnvironment,
                    extension_source("example.extension")
                ),
                (
                    ContextKind::ExtensionEnvironment,
                    extension_source("example.extension")
                ),
                (
                    ContextKind::AgentStatus(
                        AgentStatusGenerationMetadata::new(
                            chrono::DateTime::from_timestamp(0, 0).expect("timestamp"),
                            vec![rustx_transcript::message::types::AgentStatusModuleId::Time],
                        )
                        .expect("valid Agent Status metadata"),
                    ),
                    UserSource::Runtime,
                ),
            ],
            "the native observation lane is early; an extension's deferred fact stays in its own lane"
        );
        assert_eq!(
            texts(&accepted),
            vec![
                "A1".to_owned(),
                "A2".to_owned(),
                "deferred extension".to_owned(),
                "extension context".to_owned(),
                "registered native context".to_owned(),
            ]
        );
        assert_eq!(
            accepted
                .system_sections
                .iter()
                .map(|section| section.content.as_str())
                .collect::<Vec<_>>(),
            vec!["workspace"]
        );
    }

    #[tokio::test]
    async fn deferred_context_never_reaches_the_effective_system_prompt() {
        let mut assembly = ContextAssembly::new();
        let identity = assembly
            .register_extension(
                "example.extension",
                None,
                Arc::new(|_: &ContributorInputSnapshot| Ok(Vec::<ContextProposal>::new())),
            )
            .expect("register extension");
        assembly
            .register_extension_system_section(&identity, "resource section")
            .expect("resource section");
        let accepted = assembly
            .assemble(
                &input(),
                &NativeContextInput {
                    core_runtime_identity: Some("core identity".to_owned()),
                    ..NativeContextInput::default()
                },
                &[
                    native_deferred("deferred user fact"),
                    extension_deferred("example.extension", "deferred extension fact"),
                ],
            )
            .await
            .expect("assemble deferred context");
        assert_eq!(
            accepted
                .system_sections
                .iter()
                .map(|section| section.content.as_str())
                .collect::<Vec<_>>(),
            vec!["core identity", "resource section"],
            "the extension section came from its immutable resource generation"
        );
        assert_eq!(
            render_effective_system_prompt(&accepted.system_sections),
            "core identity\n\nresource section",
            "no deferred text reaches the Effective System Prompt"
        );
        assert_eq!(
            texts(&accepted),
            vec![
                "deferred user fact".to_owned(),
                "deferred extension fact".to_owned()
            ],
            "the deferred facts are User context"
        );
    }

    #[tokio::test]
    async fn deferred_context_is_bounded() {
        let assembly = ContextAssembly::new();
        let error = assembly
            .assemble(
                &input(),
                &NativeContextInput::default(),
                &(0..=MAX_DEFERRED_CONTEXT_PROPOSALS)
                    .map(|index| native_deferred(&format!("proposal {index}")))
                    .collect::<Vec<_>>(),
            )
            .await
            .expect_err("an unbounded deferred batch is rejected");
        assert_eq!(error, ContextAssemblyError::ProposalLimitExceeded);
    }

    #[tokio::test]
    async fn deferred_content_is_validated() {
        let assembly = ContextAssembly::new();
        let error = assembly
            .assemble(
                &input(),
                &NativeContextInput::default(),
                &[native_deferred("")],
            )
            .await
            .expect_err("an empty deferred proposal is rejected");
        assert!(matches!(error, ContextAssemblyError::InvalidProposal(_)));
        assert!(validate_user_message_proposal(&user_message("")).is_err());
        assert!(validate_user_message_proposal(&user_message("bounded")).is_ok());
    }

    #[test]
    fn manifest_is_derived_from_contract_constants() {
        let manifest = ContextAssembly::compatibility_manifest();
        assert_eq!(
            CONTEXT_COMPATIBILITY_ABI_VERSION, 7,
            "permission reminders are canonical User context in v7"
        );
        assert_eq!(
            manifest.user_context_lanes,
            rustx_transcript::context::assembly::UserContextLane::ALL
        );
        assert_eq!(
            manifest.system_section_lanes,
            rustx_transcript::context::assembly::SystemSectionLane::ALL
        );
        assert_eq!(manifest.abi_version, CONTEXT_COMPATIBILITY_ABI_VERSION);
        assert_eq!(
            manifest.reserved_native_slots,
            NativeContextContributor::ALL
                .into_iter()
                .map(|owner| owner.manifest_name().to_owned())
                .collect::<Vec<_>>()
        );
        assert_eq!(manifest.allowed_proposal_kinds, ContextProposalKind::ALL);
        assert_eq!(
            manifest.provenance_namespaces,
            rustx_transcript::message::types::UserSource::PROVENANCE_NAMESPACES
                .into_iter()
                .map(str::to_owned)
                .collect::<Vec<_>>()
        );
    }
}
