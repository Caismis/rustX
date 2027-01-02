//! Frozen provider-independent Request Snapshots (Issue #55).
//!
//! A Request Snapshot owns the ordered frozen input of one actually started
//! primary [`ModelRequest`]. Original input uses immutable scoped Ledger references;
//! request-time Derived values and selected image bytes are frozen by value. A terminally unresolved publication may contribute one
//! explicitly request-only carryover value, also frozen here by value and
//! without a canonical `MessageId`. Reconstruction never consults live model
//! configuration, Skills, contributors, filesystem state, pending carryover,
//! Publication Audit state, or runtime status.

use serde::{Deserialize, Serialize};

use crate::working_set::{WorkingSet, WorkingSetError};
use rustx_identity::{CapabilityRevision, MessageId, PublicationStreamId, RequestId};
use rustx_model::input::{
    ModelInputMessage, RenderedUnresolvedOutputCarryover, RequestOnlyInsertionAnchor,
};
use rustx_model::invocation_config::ModelInvocationConfig;
use rustx_model::snapshot::RequestIdentity;
use rustx_model::types::ModelRequest;
use rustx_transcript::context::assembly::{AcceptedSystemSection, ContextGeneration};
use rustx_transcript::runtime::continuation::ProviderContinuationState;
use rustx_transcript::tools::types::ModelToolDefinition;

use rustx_model::context::contribution::ContributionStart;

/// Directory at the leading prompt and after committed Agent Status updates.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CodeModeState {
    pub initial: rustx_transcript::context::code_mode::CodeModeDirectory,
    pub communicated: rustx_transcript::context::code_mode::CodeModeDirectory,
}

/// Ordered presentation only. Execution still requires a live registry binding.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct DirectDeclarations {
    pub mode: rustx_declarations::capabilities::selection::CodeMode,
    pub tools: Vec<ModelToolDefinition>,
}

/// A provider-independent frozen request boundary.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct RequestSnapshot {
    pub tool_mode: rustx_declarations::capabilities::selection::CodeMode,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub code_mode: Option<CodeModeState>,
    /// Native execution mode frozen at this committed request start. Together
    /// with `history_cut.activation` this reconstructs sparse reminder consumption.
    pub permission_mode: rustx_declarations::runtime::permission::mode::ExecutionPermissionMode,
    /// Exact canonical task input retained across continuation/reconstruction.
    /// Its original source is loaded by identity, never inferred from history.
    pub permission_task_message: Option<MessageId>,
    /// Exact prepared structured output, omitted from routine observations.
    pub response_schema: Option<rustx_model::structured::PreparedResponseSchema>,
    /// Associations in actual-request coordinates, distinct from checkpoint and physical call coordinates.
    pub tool_associations: crate::model::occurrence::FrozenToolAssociations,
    pub history_cut: rustx_model::context::resources::RequestHistoryCut,
    /// Ordered frozen input. Reconstruction never selects history or transforms it.
    pub input: rustx_model::selected_input::SelectedInputManifest,
    /// Image bytes selected before start, retained for exact reconstruction.
    pub images: rustx_model::images::ResolvedImages,
    /// Semantic input identity, independent of actual-request identities.
    pub semantic_input_fingerprint: String,
    /// Stable durable identity of this actual request.
    pub request_id: RequestId,
    /// Request identity.
    pub identity: RequestIdentity,
    /// The provisional Assistant message identity frozen with this request.
    /// Publication opening and canonical acceptance must use this exact value.
    pub provisional_message_id: MessageId,
    /// Canonical dependency frontier captured with request-start Context admission.
    /// Historical selection is independently frozen by `history_cut`.
    pub canonical_frontier: rustx_model::context::resources::LedgerFrontier,
    /// The exact request-time rendered Effective System Prompt.
    pub effective_system_prompt: String,
    /// Exact ordered System-section result from which the prompt was
    /// rendered. No historical discovery or extension logic is rerun.
    pub system_sections: Vec<AcceptedSystemSection>,
    /// Process-local resource generation observed by the admitted attempt.
    pub runtime_resource_revision: rustx_identity::RuntimeResourceRevision,
    /// The effective provider-neutral model invocation values.
    pub invocation: ModelInvocationConfig,
    /// Provider binding selected for this request.
    pub provider_id: Option<rustx_declarations::model::catalog::ProviderId>,
    /// Transient retry limit for the logical step.
    pub max_retries: Option<u32>,
    /// Transient retries already consumed by this request.
    pub transient_retries: u32,
    /// Overflow corrections already consumed by this request.
    pub overflow_retries: u32,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub workflow_feedback: Option<String>,
    /// Scheduled backoff before this actual request, when one was required.
    pub retry_delay_ms: Option<u64>,
    /// The model context limit frozen for this request.
    pub context_window_tokens: u64,
    /// The selected Model Profile identity, when any.
    pub profile: Option<rustx_declarations::model::catalog::ModelProfileId>,
    /// The exact effective tool definitions/capability view used by this
    /// request. The capability revision is retained for audit, while the
    /// definitions are frozen by value because capability revision metadata
    /// is not a separate historical definition lookup authority.
    pub tool_definitions: Vec<ModelToolDefinition>,
    /// The immutable capability generation observed at admission.
    pub capability_revision: CapabilityRevision,
    /// The accepted context contributor generation that explains assembly.
    pub context_generation: ContextGeneration,
    /// Provider continuation state, if this request used one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub continuation: Option<ProviderContinuationState>,
    pub continuation_source: Option<rustx_model::accepted::AcceptedOutputContinuationSource>,
    /// The exact ordered request-scoped context `MessageId`s this request
    /// commits atomically with its start (Issue #12, M9b). Frozen so an
    /// idempotent retry of `commit_model_turn_start` proves exact ordered
    /// context equality — the complete ordered set, never just "every
    /// supplied message exists and matches".
    pub request_context_ids: Vec<MessageId>,
    /// The source identity frozen when this logical step was prepared. This
    /// remains present even when fit degradation omits the request-only body.
    /// It is provenance, not a canonical message identity.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub unresolved_output_carryover_source: Option<PublicationStreamId>,
    /// The exact admitted request-only carryover representation, if the
    /// degradation ladder retained one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub unresolved_output_carryover: Option<RenderedUnresolvedOutputCarryover>,
    /// The exact canonical insertion anchor of the frozen carryover.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub unresolved_output_carryover_anchor: Option<RequestOnlyInsertionAnchor>,
    /// Frozen accepted contributions visible in this actual request.
    pub contributions: Vec<ContributionStart>,
}

/// A historical reconstruction failure.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RequestReconstructionError {
    /// Surface or Ledger reconstruction failed.
    Conversation(String),
}

impl core::fmt::Display for RequestReconstructionError {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        match self {
            Self::Conversation(detail) => {
                write!(
                    f,
                    "historical request conversation reconstruction failed: {detail}"
                )
            }
        }
    }
}

impl std::error::Error for RequestReconstructionError {}

impl From<WorkingSetError> for RequestReconstructionError {
    fn from(error: WorkingSetError) -> Self {
        Self::Conversation(error.to_string())
    }
}

#[derive(Default)]
struct SnapshotInput {
    manifest: rustx_model::selected_input::SelectedInputManifest,
    images: rustx_model::images::ResolvedImages,
    fingerprint: String,
    response_schema: Option<rustx_model::structured::PreparedResponseSchema>,
    continuation_source: Option<rustx_model::accepted::AcceptedOutputContinuationSource>,
}

impl SnapshotInput {
    fn capture(
        request: &ModelRequest,
        selected: &rustx_model::selected_input::SelectedInputManifest,
    ) -> Result<Self, String> {
        #[cfg(any(test, feature = "test-hooks"))]
        let _stage = crate::sqlite::query_work::time_stage("freeze");
        #[cfg(test)]
        let _reads = rustx_model::selected_input::PreparationReads::new();
        if !selected.messages().same_input(&request.messages) {
            return Err("native selected input count disagrees with request".into());
        }
        request.continuation_boundary()?;
        rustx_model::images::validate_request_images(request)?;
        Ok(Self {
            manifest: selected.clone(),
            images: request.images.clone(),
            fingerprint: selected.semantic_digest().map_or_else(
                || request.semantic_input_fingerprint(),
                |messages| request.semantic_input_fingerprint_with_messages(&messages),
            ),
            response_schema: request.response_schema.clone(),
            continuation_source: request.continuation_source.clone(),
        })
    }
}

impl RequestSnapshot {
    /// Builds the frozen snapshot from the exact effective values used to
    /// create a primary request.
    #[must_use]
    #[allow(clippy::too_many_arguments)]
    pub fn new(
        permission_mode: rustx_declarations::runtime::permission::mode::ExecutionPermissionMode,
        identity: RequestIdentity,
        canonical_frontier: rustx_model::context::resources::LedgerFrontier,
        effective_system_prompt: String,
        system_sections: Vec<AcceptedSystemSection>,
        runtime_resource_revision: rustx_identity::RuntimeResourceRevision,
        invocation: ModelInvocationConfig,
        context_window_tokens: u64,
        profile: Option<rustx_declarations::model::catalog::ModelProfileId>,
        tool_definitions: Vec<ModelToolDefinition>,
        capability_revision: CapabilityRevision,
        context_generation: ContextGeneration,
        continuation: Option<ProviderContinuationState>,
        request_context_ids: Vec<MessageId>,
    ) -> Self {
        let messages =
            rustx_model::selected_input::SelectedModelInput::default().semantic_fingerprint();
        let images = rustx_model::images::ResolvedImages::new();
        let fingerprint = rustx_model::types::fingerprint_metadata(&(
            messages,
            rustx_model::images::image_digests(&images),
            &effective_system_prompt,
            &tool_definitions,
            &invocation,
            &continuation,
            None::<rustx_model::structured::PreparedResponseSchema>,
        ));
        Self::with_input(
            permission_mode,
            identity,
            canonical_frontier,
            effective_system_prompt,
            system_sections,
            runtime_resource_revision,
            invocation,
            context_window_tokens,
            profile,
            tool_definitions,
            capability_revision,
            context_generation,
            continuation,
            request_context_ids,
            SnapshotInput {
                images,
                fingerprint,
                ..SnapshotInput::default()
            },
        )
    }

    #[allow(clippy::too_many_arguments)]
    pub fn from_selected(
        permission_mode: rustx_declarations::runtime::permission::mode::ExecutionPermissionMode,
        identity: RequestIdentity,
        canonical_frontier: rustx_model::context::resources::LedgerFrontier,
        system_sections: Vec<AcceptedSystemSection>,
        runtime_resource_revision: rustx_identity::RuntimeResourceRevision,
        context_window_tokens: u64,
        profile: Option<rustx_declarations::model::catalog::ModelProfileId>,
        capability_revision: CapabilityRevision,
        context_generation: ContextGeneration,
        request_context_ids: Vec<MessageId>,
        request: &ModelRequest,
        selected: &rustx_model::selected_input::SelectedInputManifest,
    ) -> Result<Self, String> {
        let input = SnapshotInput::capture(request, selected)?;
        Ok(Self::with_input(
            permission_mode,
            identity,
            canonical_frontier,
            request.effective_system_prompt.clone(),
            system_sections,
            runtime_resource_revision,
            request.invocation.clone(),
            context_window_tokens,
            profile,
            request.tools.clone(),
            capability_revision,
            context_generation,
            request.continuation.clone(),
            request_context_ids,
            input,
        ))
    }

    #[allow(clippy::too_many_arguments)]
    fn with_input(
        permission_mode: rustx_declarations::runtime::permission::mode::ExecutionPermissionMode,
        identity: RequestIdentity,
        canonical_frontier: rustx_model::context::resources::LedgerFrontier,
        effective_system_prompt: String,
        system_sections: Vec<AcceptedSystemSection>,
        runtime_resource_revision: rustx_identity::RuntimeResourceRevision,
        invocation: ModelInvocationConfig,
        context_window_tokens: u64,
        profile: Option<rustx_declarations::model::catalog::ModelProfileId>,
        tool_definitions: Vec<ModelToolDefinition>,
        capability_revision: CapabilityRevision,
        context_generation: ContextGeneration,
        continuation: Option<ProviderContinuationState>,
        request_context_ids: Vec<MessageId>,
        input: SnapshotInput,
    ) -> Self {
        let provisional_message_id = identity.provisional_message_id();
        Self {
            permission_mode,
            tool_mode: rustx_declarations::capabilities::selection::CodeMode::default(),
            code_mode: None,
            permission_task_message: None,
            response_schema: input.response_schema,
            tool_associations: Vec::new().into(),
            history_cut: rustx_model::context::resources::RequestHistoryCut {
                ledger: rustx_model::context::resources::LedgerFrontier(
                    canonical_frontier
                        .0
                        .saturating_sub(request_context_ids.len() as u64),
                ),
                checkpoint_id: None,
                activation: rustx_model::context::checkpoint::ProjectionActivationId(0),
                base_frontier: rustx_model::context::resources::LedgerFrontier(0),
            },
            input: input.manifest,
            images: input.images,
            semantic_input_fingerprint: input.fingerprint,
            request_id: identity.request_id(),
            identity,
            provisional_message_id,
            canonical_frontier,
            effective_system_prompt,
            system_sections,
            runtime_resource_revision,
            invocation,
            provider_id: None,
            max_retries: None,
            transient_retries: 0,
            overflow_retries: 0,
            workflow_feedback: None,
            retry_delay_ms: None,
            context_window_tokens,
            profile,
            tool_definitions,
            capability_revision,
            context_generation,
            continuation,
            continuation_source: input.continuation_source,
            request_context_ids,
            unresolved_output_carryover_source: None,
            unresolved_output_carryover: None,
            unresolved_output_carryover_anchor: None,
            contributions: Vec::new(),
        }
    }

    /// Reconstruct from the immutable dependency set retained by the hot conversation.
    /// # Errors
    /// Missing Original bytes fail explicitly.
    pub fn reconstruct(
        &self,
        conversation: &WorkingSet,
    ) -> Result<ModelRequest, RequestReconstructionError> {
        self.reconstruct_with(|source| {
            conversation
                .get(&source.message_id)
                .cloned()
                .ok_or_else(|| {
                    RequestReconstructionError::Conversation(format!(
                        "missing frozen input {}",
                        source.message_id
                    ))
                })
        })
    }

    /// Freeze the final provider-neutral request, after all semantic transformations.
    /// # Errors
    /// Rejects invalid continuation boundaries and image bindings.
    pub fn freeze_input(
        &mut self,
        conversation: &rustx_identity::ConversationId,
        request: &ModelRequest,
    ) -> Result<(), String> {
        let selected = request.messages.freeze(conversation);
        self.freeze_selected_input(conversation, request, &selected)?;
        self.tool_associations = crate::model::occurrence::canonical_associations(
            conversation,
            &self.request_id,
            request,
        )
        .unwrap_or_default()
        .into();
        Ok(())
    }

    /// Freeze the exact immutable selection carried by native request assembly.
    /// The native producer updates this handle at the same insertion/media edit
    /// boundary as the request. External callers use `freeze_input`.
    pub fn freeze_selected_input(
        &mut self,
        _conversation: &rustx_identity::ConversationId,
        request: &ModelRequest,
        selected: &rustx_model::selected_input::SelectedInputManifest,
    ) -> Result<(), String> {
        let input = SnapshotInput::capture(request, selected)?;
        self.input = input.manifest;
        self.images = input.images;
        self.response_schema = input.response_schema;
        self.continuation_source = input.continuation_source;
        self.semantic_input_fingerprint = input.fingerprint;
        Ok(())
    }

    pub(crate) fn resolve_input(
        item: &rustx_model::projected::FrozenModelInput,
        mut load: impl FnMut(
            &rustx_model::projected::CanonicalMessageRef,
        ) -> Result<
            rustx_transcript::message::types::MessageBlock,
            RequestReconstructionError,
        >,
    ) -> Result<ModelInputMessage, RequestReconstructionError> {
        use rustx_model::projected::FrozenModelInput;
        match item {
            FrozenModelInput::Original(source) => {
                let message = load(source)?;
                if !source.matches(&message) {
                    return Err(RequestReconstructionError::Conversation(
                        "frozen Original identity or content integrity mismatch".into(),
                    ));
                }
                Ok(ModelInputMessage::Canonical(message))
            }
            FrozenModelInput::Derived(message) => {
                Ok(ModelInputMessage::Derived(message.as_ref().clone()))
            }
            FrozenModelInput::RequestOnly(message) => {
                Ok(ModelInputMessage::RequestOnly(message.clone()))
            }
        }
    }

    /// Resolve exactly the frozen immutable references. No current-state reads.
    /// # Errors
    /// Missing, corrupted, or incorrectly scoped input is explicitly non-reconstructible.
    pub fn reconstruct_with(
        &self,
        mut load: impl FnMut(
            &rustx_model::projected::CanonicalMessageRef,
        ) -> Result<
            rustx_transcript::message::types::MessageBlock,
            RequestReconstructionError,
        >,
    ) -> Result<ModelRequest, RequestReconstructionError> {
        let messages = self
            .input
            .iter()
            .map(|item| Self::resolve_input(item, &mut load))
            .collect::<Result<Vec<_>, RequestReconstructionError>>()?;
        self.verify_resolved(messages.into())
    }

    pub(crate) fn verify_resolved(
        &self,
        messages: rustx_model::selected_input::SelectedModelInput,
    ) -> Result<ModelRequest, RequestReconstructionError> {
        let request = ModelRequest {
            prompt_fallback_authorization: rustx_model::types::PromptFallbackAuthorization::default(
            ),
            response_schema: self.response_schema.clone(),
            response_byte_limit: None,
            images: self.images.clone(),
            invocation: self.invocation.clone(),
            messages,
            tools: self.tool_definitions.clone(),
            effective_system_prompt: self.effective_system_prompt.clone(),
            continuation: self.continuation.clone(),
            continuation_source: self.continuation_source.clone(),
        };
        rustx_model::images::validate_request_images(&request)
            .map_err(RequestReconstructionError::Conversation)?;
        crate::model::occurrence::validate_associations(
            &self.request_id,
            &request,
            &self.tool_associations,
        )
        .map_err(RequestReconstructionError::Conversation)?;
        if request.semantic_input_fingerprint() != self.semantic_input_fingerprint {
            return Err(RequestReconstructionError::Conversation(
                "frozen input fingerprint mismatch or missing input bytes".into(),
            ));
        }
        request
            .continuation_boundary()
            .map_err(RequestReconstructionError::Conversation)?;
        Ok(request)
    }

    /// Checks native scalar metadata against the certified unfinished flat SHA.
    #[must_use]
    pub fn selected_fingerprint_matches(&self) -> bool {
        let Some(messages) = self.input.semantic_digest() else {
            return false;
        };
        rustx_model::types::fingerprint_metadata(&(
            messages,
            rustx_model::images::image_digests(&self.images),
            &self.effective_system_prompt,
            &self.tool_definitions,
            &self.invocation,
            &self.continuation,
            &self.response_schema,
        )) == self.semantic_input_fingerprint
    }

    /// Reconstruct with an already retained finite set of immutable dependencies.
    /// # Errors
    /// Reject missing dependency bytes rather than selecting another history.
    pub fn reconstruct_from_canonical(
        &self,
        canonical: &[rustx_transcript::message::types::MessageBlock],
    ) -> Result<ModelRequest, RequestReconstructionError> {
        self.reconstruct_with(|source| {
            canonical
                .iter()
                .find(|m| m.id() == &source.message_id)
                .cloned()
                .ok_or_else(|| {
                    RequestReconstructionError::Conversation(format!(
                        "missing frozen input {}",
                        source.message_id
                    ))
                })
        })
    }
}
