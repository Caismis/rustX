//! Immutable historical context content and its structural compiler.
//!
//! A checkpoint decides all eligible history through its base Ledger frontier.
//! Its occurrence coordinates are separate from physical canonical Tool calls,
//! actual-request coordinates and provider wire correlation strings.
mod items;
pub use items::CheckpointItems;
use std::collections::{BTreeMap, BTreeSet};

use serde::{Deserialize, Serialize};

use super::resources::{LedgerFrontier, ResourceReadCut};
use crate::message::types::{
    AssistantContentBlock, ContentBlockIndex, MessageBlock, ToolCallOccurrenceRef,
};
use crate::model::input::ModelInputMessage;
use crate::model::projected::{
    CanonicalMessageRef, DerivedModelMessage, ModelMessageView, ProjectedMessage,
};
use crate::model::selected_input::{SelectedInputManifest, SelectedModelInput};
use crate::runtime::identity::{
    AuxiliaryCallId, CheckpointId, ConversationId, RequestId, ToolCallId, ToolId,
};

/// Checkpoint activation order, independent of the Ledger and Journal domains.
#[derive(
    Debug,
    Default,
    Clone,
    Copy,
    PartialEq,
    Eq,
    PartialOrd,
    Ord,
    Serialize,
    Deserialize,
    schemars::JsonSchema,
)]
#[serde(transparent)]
pub struct ProjectionActivationId(pub u64);

#[derive(
    Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize, schemars::JsonSchema,
)]
pub struct CheckpointMessageOccurrence {
    pub checkpoint_id: CheckpointId,
    pub item_index: u32,
}
#[derive(
    Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize, schemars::JsonSchema,
)]
pub struct RequestMessageOccurrence {
    pub request_id: RequestId,
    pub item_index: u32,
}

/// A projected block coordinate. It cannot be substituted for a canonical block index.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(transparent)]
pub struct CheckpointBlockIndex(pub u32);
#[derive(
    Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize, schemars::JsonSchema,
)]
#[serde(transparent)]
pub struct RequestBlockIndex(pub u32);

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
pub struct CheckpointCallCoordinate {
    pub message: CheckpointMessageOccurrence,
    pub block: CheckpointBlockIndex,
}

/// Explicit physical source for a Derived call block, including the original coordinate.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProjectedCallSource {
    pub block: CheckpointBlockIndex,
    pub assistant: CanonicalMessageRef,
    pub canonical_block: ContentBlockIndex,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(tag = "type", rename_all = "snake_case", deny_unknown_fields)]
pub enum CheckpointMessage {
    Original(CanonicalMessageRef),
    Derived(Box<DerivedModelMessage>),
}

// Checkpoint writers emit the discriminator first. Serde's internally tagged
// decoder otherwise buffers the entire proof before entering DerivedModelMessage.
impl<'de> Deserialize<'de> for CheckpointMessage {
    fn deserialize<D: serde::Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        use serde::de::{self, value::MapAccessDeserializer};
        struct Message;
        impl<'de> de::Visitor<'de> for Message {
            type Value = CheckpointMessage;
            fn expecting(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
                f.write_str("tagged checkpoint message")
            }
            fn visit_map<A: de::MapAccess<'de>>(self, mut map: A) -> Result<Self::Value, A::Error> {
                if map.next_key::<String>()?.as_deref() != Some("type") {
                    return Err(de::Error::missing_field("type"));
                }
                let tag = map.next_value::<String>()?;
                let fields = MapAccessDeserializer::new(map);
                match tag.as_str() {
                    "original" => Deserialize::deserialize(fields).map(CheckpointMessage::Original),
                    "derived" => Deserialize::deserialize(fields).map(CheckpointMessage::Derived),
                    _ => Err(de::Error::unknown_variant(&tag, &["original", "derived"])),
                }
            }
        }
        d.deserialize_map(Message)
    }
}

/// Tool associations are algorithm-authored coordinates validated against typed source facts.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CheckpointItem {
    pub message: CheckpointMessage,
    pub call_sources: Vec<ProjectedCallSource>,
    /// Required for Derived `ToolResults`. Originals may explicitly disambiguate repeated copies.
    pub result_call: Option<CheckpointCallCoordinate>,
}

/// Exact auxiliary Summary Call that generated one retained checkpoint.
///
/// This is source execution provenance, not an input-identity inference. The
/// source Conversation and original inclusive Journal cut remain stable across
/// repeated Clone/Fork operations.
#[derive(
    Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize, schemars::JsonSchema,
)]
#[serde(deny_unknown_fields)]
pub struct SummaryGenerationRef {
    pub conversation_id: ConversationId,
    pub call_id: AuxiliaryCallId,
    pub through_journal: u64,
}

/// Complete historical inclusion/exclusion decision. No current execution state is stored here.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CheckpointCandidate {
    pub checkpoint_id: CheckpointId,
    pub expected_head: Option<CheckpointId>,
    pub read_cut: ResourceReadCut,
    pub base_frontier: LedgerFrontier,
    pub items: CheckpointItems,
    /// Authenticated continuous-prefix coverage, only for native Summary projections.
    pub prefix_coverage: Option<super::coverage::PrefixCoverage>,
    /// Trusted cumulative file facts, validated from canonical sources and earlier checkpoints.
    pub summary_metadata: Option<crate::message::types::CompactionSummaryMetadata>,
    /// The explicitly named Summary-generation dependency, when one exists.
    pub summary_generation: Option<SummaryGenerationRef>,
}

/// A candidate may exceed a materialization bound even when its source is healthy.
#[derive(Debug, thiserror::Error)]
pub enum CheckpointError {
    #[error("{0}")]
    Invalid(String),
    #[error("{0}")]
    Capacity(&'static str),
}

impl From<String> for CheckpointError {
    fn from(error: String) -> Self {
        Self::Invalid(error)
    }
}

impl From<&str> for CheckpointError {
    fn from(error: &str) -> Self {
        Self::Invalid(error.to_owned())
    }
}

impl CheckpointCandidate {
    /// Candidate identity is distinct from a final semantic model-request fingerprint.
    /// # Panics
    /// Only a non-serializable runtime value could violate this contract.
    #[must_use]
    pub fn fingerprint(&self) -> String {
        self.encoded_identity().1
    }

    /// Size and SHA-256 of the canonical stream used for durable checkpoint pages.
    /// # Panics
    /// Only a non-serializable runtime value could violate this contract.
    #[must_use]
    pub fn encoded_identity(&self) -> (usize, String) {
        let mut hash = crate::model::projected::DigestWriter::default();
        serde_json::to_writer(&mut hash, self).expect("checkpoint content serializes");
        let (bytes, digest) = hash.finish();
        (bytes, format!("{digest:x}"))
    }

    /// Validate the cut and representable occurrence coordinates before resolving bodies.
    /// # Errors
    /// Rejects an invalid cut, coverage shape or occurrence count.
    pub fn validate_budget(&self) -> Result<(), CheckpointError> {
        if self.base_frontier > self.read_cut.ledger {
            return Err("checkpoint base frontier exceeds authority".into());
        }
        if let Some(coverage) = &self.prefix_coverage {
            coverage.validate_shape().map_err(str::to_owned)?;
            if coverage.capture_cut.conversation_id != self.read_cut.conversation_id {
                return Err("coverage capture belongs to another conversation".into());
            }
        }
        u32::try_from(self.items.len())
            .map(|_| ())
            .map_err(|_| CheckpointError::Capacity("checkpoint occurrence count overflow"))
    }
}

/// No Tool execution is inferred from this association; it only compiles model input.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CompiledToolAssociation {
    pub call: CheckpointCallCoordinate,
    pub result: CheckpointMessageOccurrence,
    pub canonical_source: ToolCallOccurrenceRef,
    pub wire_id: ToolCallId,
}

#[derive(Debug, Clone, PartialEq)]
pub struct CompiledCheckpoint {
    pub messages: SelectedModelInput,
    pub tools: Vec<CompiledToolAssociation>,
}

struct Call {
    source: ToolCallOccurrenceRef,
    wire_id: ToolCallId,
    tool_id: ToolId,
}

/// Detached integrity header with an optional body. Provenance-only reads do
/// not hydrate retired facts; visible Originals and native Tool/reasoning
/// validation explicitly require their immutable bodies.
#[derive(Debug, Clone, serde::Serialize)]
pub struct CanonicalDependency {
    pub frontier: LedgerFrontier,
    pub reference: CanonicalMessageRef,
    pub body: Option<MessageBlock>,
}

/// Resolve immutable dependencies and compile all Original/Derived pairings.
/// # Errors
/// Rejects missing dependencies, forged provenance, changed opaque reasoning,
/// orphan/ambiguous results, split batches and invalid projected protocol order.
pub fn compile_checkpoint<E: From<CheckpointError>>(
    candidate: &CheckpointCandidate,
    mut resolve: impl FnMut(&CanonicalMessageRef, bool) -> Result<CanonicalDependency, E>,
) -> Result<CompiledCheckpoint, E> {
    let mut compiler = CheckpointCompiler::new(candidate, None)?;
    for item in candidate.items.iter() {
        compiler.push(item?.as_ref(), &mut resolve)?;
    }
    Ok(compiler.finish()?)
}

/// Compiles each occurrence into the selected manifest, retaining only explicit
/// tool coordinates for the cross-message checks at the end of the stream.
pub struct CheckpointCompiler<'a> {
    candidate: &'a CheckpointCandidate,
    fingerprint: std::cell::OnceCell<String>,
    messages: SelectedModelInput,
    call_owners: BTreeMap<(usize, CheckpointBlockIndex), ToolId>,
    call_sources: BTreeMap<usize, Vec<ProjectedCallSource>>,
    results: BTreeMap<usize, CheckpointCallCoordinate>,
}

impl<'a> CheckpointCompiler<'a> {
    /// # Errors
    /// Rejects a malformed checkpoint cut or coverage proof.
    pub fn new(
        candidate: &'a CheckpointCandidate,
        fingerprint: Option<String>,
    ) -> Result<Self, CheckpointError> {
        candidate.validate_budget()?;
        Ok(Self {
            candidate,
            fingerprint: fingerprint
                .map_or_else(std::cell::OnceCell::new, std::cell::OnceCell::from),
            messages: SelectedInputManifest::from_messages(
                &candidate.read_cut.conversation_id,
                std::iter::empty(),
            )
            .messages(),
            call_owners: BTreeMap::new(),
            call_sources: BTreeMap::new(),
            results: BTreeMap::new(),
        })
    }

    /// # Errors
    /// Rejects unresolved or inconsistent canonical dependencies.
    pub fn push<E: From<CheckpointError>>(
        &mut self,
        item: &CheckpointItem,
        mut resolve: impl FnMut(&CanonicalMessageRef, bool) -> Result<CanonicalDependency, E>,
    ) -> Result<(), E> {
        let candidate = self.candidate;
        let index = self.messages.len();
        let scope = &candidate.read_cut.conversation_id;
        let message = match &item.message {
            CheckpointMessage::Original(reference) => {
                ModelInputMessage::Canonical(original(candidate, reference, &mut resolve)?)
            }
            CheckpointMessage::Derived(derived) => {
                if derived.sources.is_empty() && derived.checkpoint_sources.is_empty() {
                    return Err(CheckpointError::from(
                        "historical Derived message requires immutable provenance",
                    )
                    .into());
                }
                for source in derived.checkpoint_sources.try_iter() {
                    let source = source.map_err(|e| CheckpointError::Invalid(e.to_string()))?;
                    if source.conversation_id != candidate.read_cut.conversation_id
                        || source.checkpoint_id == candidate.checkpoint_id
                    {
                        return Err(CheckpointError::from(
                            "foreign or self-referential checkpoint provenance",
                        )
                        .into());
                    }
                }
                let summary = is_compaction_summary(derived)?;
                let mut replay = NativeReplay::new(&derived.message);
                for source in derived.sources.try_iter() {
                    let source = &source.map_err(|e| CheckpointError::Invalid(e.to_string()))?;
                    if let Some(replay) = &mut replay {
                        replay.observe(&original(candidate, source, &mut resolve)?);
                    } else {
                        let dependency = resolve(source, false)?;
                        verify_dependency(candidate, source, &dependency)
                            .map_err(CheckpointError::from)?;
                    }
                }
                if let Some(replay) = replay {
                    replay.validate()?;
                }
                let selected = if summary {
                    DerivedModelMessage {
                        message: derived.message.clone(),
                        transformations: derived.transformations.clone(),
                        sources: [].into(),
                        checkpoint_sources: [crate::model::projected::CheckpointSourceRef {
                            conversation_id: scope.clone(),
                            checkpoint_id: candidate.checkpoint_id.clone(),
                            content_digest: self
                                .fingerprint
                                .get_or_init(|| candidate.fingerprint())
                                .clone(),
                        }]
                        .into(),
                    }
                } else {
                    derived.as_ref().clone()
                };
                ModelInputMessage::Derived(selected)
            }
        };
        for source in &item.call_sources {
            let MessageBlock::Assistant(assistant) =
                original(candidate, &source.assistant, &mut resolve)?
            else {
                return Err(CheckpointError::from("Derived call source is not Assistant").into());
            };
            let Some(AssistantContentBlock::ToolCall(native)) =
                assistant.content.get(source.canonical_block.get() as usize)
            else {
                return Err(CheckpointError::from(
                    "Derived call source is not a canonical ToolCall",
                )
                .into());
            };
            self.call_owners
                .insert((index, source.block), native.tool_id.clone());
        }
        if !item.call_sources.is_empty() {
            self.call_sources.insert(index, item.call_sources.clone());
        }
        if let Some(target) = &item.result_call {
            self.results.insert(index, target.clone());
        }
        self.messages
            .0
            .append_history(scope, std::sync::Arc::new(message))
            .map_err(|_| CheckpointError::Capacity("cannot store compiled checkpoint body"))?;
        Ok(())
    }

    /// # Errors
    /// Rejects ambiguous calls, orphan results and incomplete batches.
    pub fn finish(self) -> Result<CompiledCheckpoint, CheckpointError> {
        let calls = collect_calls(
            self.candidate,
            &self.messages,
            &self.call_owners,
            &self.call_sources,
        )?;
        let tools = pair_results(self.candidate, &self.messages, &calls, &self.results)?;
        Ok(CompiledCheckpoint {
            messages: self.messages,
            tools,
        })
    }
}

fn is_compaction_summary(derived: &DerivedModelMessage) -> Result<bool, CheckpointError> {
    let ProjectedMessage::User {
        kind: crate::model::projected::ProjectedUserKind::CompactionContext,
        source,
        ..
    } = &derived.message
    else {
        return Ok(false);
    };
    if *source != crate::message::types::UserSource::Runtime
        || !derived
            .transformations
            .contains(&crate::model::projected::SemanticTransformation::Summary)
    {
        return Err(CheckpointError::from(
            "compaction context requires Runtime origin and Summary provenance",
        ));
    }
    Ok(true)
}

fn original<E: From<CheckpointError>>(
    candidate: &CheckpointCandidate,
    source: &CanonicalMessageRef,
    resolve: &mut impl FnMut(&CanonicalMessageRef, bool) -> Result<CanonicalDependency, E>,
) -> Result<MessageBlock, E> {
    if source.conversation_id != candidate.read_cut.conversation_id {
        return Err(CheckpointError::from("foreign checkpoint Original source").into());
    }
    let dependency = resolve(source, true)?;
    verify_dependency(candidate, source, &dependency).map_err(CheckpointError::from)?;
    let message = dependency
        .body
        .ok_or_else(|| CheckpointError::from("missing required immutable Original body"))?;
    if !source.matches(&message) {
        return Err(CheckpointError::from("checkpoint Original body integrity mismatch").into());
    }
    Ok(message)
}

fn verify_dependency(
    candidate: &CheckpointCandidate,
    expected: &CanonicalMessageRef,
    dependency: &CanonicalDependency,
) -> Result<(), String> {
    if dependency.frontier.0 == 0
        || dependency.frontier > candidate.base_frontier
        || dependency.reference != *expected
        || expected.conversation_id != candidate.read_cut.conversation_id
    {
        return Err("checkpoint Original is outside base or changed".into());
    }
    Ok(())
}

fn occurrence(
    candidate: &CheckpointCandidate,
    index: usize,
) -> Result<CheckpointMessageOccurrence, String> {
    Ok(CheckpointMessageOccurrence {
        checkpoint_id: candidate.checkpoint_id.clone(),
        item_index: u32::try_from(index).map_err(|_| "checkpoint coordinate overflow")?,
    })
}

fn collect_calls(
    candidate: &CheckpointCandidate,
    messages: &SelectedModelInput,
    call_owners: &BTreeMap<(usize, CheckpointBlockIndex), ToolId>,
    sources: &BTreeMap<usize, Vec<ProjectedCallSource>>,
) -> Result<BTreeMap<CheckpointCallCoordinate, Call>, String> {
    let mut calls = BTreeMap::new();
    if !messages.has_tool_relationships() && call_owners.is_empty() {
        return Ok(calls);
    }
    for (index, message) in messages.try_shared_iter().enumerate() {
        let message = message.map_err(|e| e.to_string())?;
        let message = message.as_ref();
        let call_sources = sources.get(&index).map_or(&[][..], Vec::as_slice);
        let ModelMessageView::Assistant(content) = message.view() else {
            if !call_sources.is_empty() {
                return Err("call source belongs to a non-Assistant item".into());
            }
            continue;
        };
        let mut used_sources = BTreeSet::new();
        let mut batch_ids = BTreeSet::new();
        for (block, value) in content.iter().enumerate() {
            let AssistantContentBlock::ToolCall(call) = value else {
                continue;
            };
            if !batch_ids.insert(call.id.clone()) {
                return Err("duplicate wire ID inside projected batch".into());
            }
            let block =
                CheckpointBlockIndex(u32::try_from(block).map_err(|_| "projected block overflow")?);
            let source = match message {
                ModelInputMessage::Canonical(MessageBlock::Assistant(assistant)) => {
                    if !call_sources.is_empty() {
                        return Err("Original call has rewritten block coordinates".into());
                    }
                    ToolCallOccurrenceRef::new(
                        assistant.id.clone(),
                        ContentBlockIndex::new(block.0),
                    )
                }
                ModelInputMessage::Derived(derived) => {
                    let sources = call_sources
                        .iter()
                        .filter(|source| source.block == block)
                        .collect::<Vec<_>>();
                    if sources.len() != 1 {
                        return Err("Derived call needs one explicit canonical block source".into());
                    }
                    let source = sources[0];
                    if !derived
                        .sources
                        .contains(&source.assistant)
                        .map_err(|e| e.to_string())?
                    {
                        return Err("Derived call source is absent from scoped provenance".into());
                    }
                    if call_owners.get(&(index, block)) != Some(&call.tool_id) {
                        return Err("Derived call changes canonical Tool ownership".into());
                    }
                    used_sources.insert(block);
                    ToolCallOccurrenceRef::new(
                        source.assistant.message_id.clone(),
                        source.canonical_block,
                    )
                }
                _ => unreachable!("Assistant semantic view belongs to Assistant content"),
            };
            calls.insert(
                CheckpointCallCoordinate {
                    message: occurrence(candidate, index)?,
                    block,
                },
                Call {
                    source,
                    wire_id: call.id.clone(),
                    tool_id: call.tool_id.clone(),
                },
            );
        }
        if !call_sources.is_empty() && used_sources.len() != call_sources.len() {
            return Err("unused or duplicate Derived call source".into());
        }
    }
    Ok(calls)
}

fn pair_results(
    candidate: &CheckpointCandidate,
    messages: &SelectedModelInput,
    calls: &BTreeMap<CheckpointCallCoordinate, Call>,
    results: &BTreeMap<usize, CheckpointCallCoordinate>,
) -> Result<Vec<CompiledToolAssociation>, String> {
    let mut paired = BTreeSet::new();
    let mut tools = Vec::new();
    let mut pending = BTreeSet::new();
    if !messages.has_tool_relationships() && results.is_empty() {
        return Ok(tools);
    }
    for (index, message) in messages.try_shared_iter().enumerate() {
        let message = message.map_err(|e| e.to_string())?;
        let message = message.as_ref();
        let result_call = results.get(&index);
        let here = occurrence(candidate, index)?;
        if let ModelMessageView::Tool(wire_id, _) = message.view() {
            let tool_id = match message {
                ModelInputMessage::Canonical(MessageBlock::Tool(tool)) => &tool.tool_id,
                ModelInputMessage::Derived(DerivedModelMessage {
                    message: ProjectedMessage::Tool { tool_id, .. },
                    ..
                }) => tool_id,
                _ => unreachable!("Tool view has typed Tool body"),
            };
            let coordinate = if let Some(target) = result_call {
                target.clone()
            } else {
                let ModelInputMessage::Canonical(MessageBlock::Tool(tool)) = message else {
                    return Err("Derived result needs explicit projected call coordinate".into());
                };
                let owners = calls
                    .iter()
                    .filter(|(_, call)| call.source == tool.occurrence)
                    .map(|(coordinate, _)| coordinate)
                    .collect::<Vec<_>>();
                if owners.len() != 1 {
                    return Err("orphan or ambiguous Original ToolResult".into());
                }
                owners[0].clone()
            };
            let call = calls
                .get(&coordinate)
                .ok_or("orphan projected ToolResult")?;
            if coordinate.message.item_index >= here.item_index
                || !pending.remove(&coordinate)
                || !paired.insert(coordinate.clone())
            {
                return Err(
                    "projected result is duplicate or outside its complete Tool batch".into(),
                );
            }
            if let ModelInputMessage::Canonical(MessageBlock::Tool(tool)) = message
                && tool.occurrence != call.source
            {
                return Err("Original result maps to another physical ToolCall".into());
            }
            if tool_id != &call.tool_id || wire_id != &call.wire_id {
                return Err(
                    "projected ToolResult disagrees with call correlation or Tool ownership".into(),
                );
            }
            tools.push(CompiledToolAssociation {
                call: coordinate,
                result: here,
                canonical_source: call.source.clone(),
                wire_id: call.wire_id.clone(),
            });
        } else {
            if result_call.is_some() {
                return Err("result coordinate belongs to a non-Tool item".into());
            }
            if !pending.is_empty() {
                return Err("historical projection splits an unresolved Tool batch".into());
            }
            for coordinate in calls.keys().filter(|coordinate| coordinate.message == here) {
                pending.insert(coordinate.clone());
            }
        }
    }
    if paired.len() != calls.len() {
        return Err("historical projection contains orphan ToolCalls".into());
    }
    Ok(tools)
}

/// Compare one native replay unit at a time. A Derived item can cite many
/// Originals, but no source body has to survive the next dependency read.
struct NativeReplay<'a> {
    content: &'a [AssistantContentBlock],
    unmatched: Vec<&'a crate::message::types::ReasoningBlock>,
    needs_complete: bool,
}
impl<'a> NativeReplay<'a> {
    fn new(message: &'a ProjectedMessage) -> Option<Self> {
        let ProjectedMessage::Assistant { content } = message else {
            return None;
        };
        let unmatched: Vec<_> = content
            .iter()
            .filter_map(|block| match block {
                AssistantContentBlock::Reasoning(reasoning)
                    if reasoning.provider_state.is_some() =>
                {
                    Some(reasoning)
                }
                _ => None,
            })
            .collect();
        let needs_complete = unmatched.iter().any(|reasoning| {
            matches!(
                reasoning.provider_state,
                Some(
                    crate::runtime::continuation::ProviderContinuationState::OpenAiResponses(
                        crate::runtime::continuation::OpenAiResponsesContinuation::Stateless { .. }
                    )
                )
            )
        });
        (!unmatched.is_empty()).then_some(Self {
            content,
            unmatched,
            needs_complete,
        })
    }
    fn observe(&mut self, source: &MessageBlock) {
        if let MessageBlock::Assistant(assistant) = source {
            if assistant.content == self.content {
                self.needs_complete = false;
            }
            self.unmatched.retain(|reasoning| {
                !assistant.content.iter().any(|block| {
                    matches!(block, AssistantContentBlock::Reasoning(native) if native == *reasoning)
                })
            });
        }
    }
    fn validate(self) -> Result<(), CheckpointError> {
        if self.needs_complete {
            return Err("changed complete native reasoning/output replay unit".into());
        }
        if !self.unmatched.is_empty() {
            return Err("changed or invented native reasoning replay unit".into());
        }
        Ok(())
    }
}

/// Explicit frozen historical Tail, never inferred from retained items or provenance maxima.
pub fn eligible_tail(
    base: LedgerFrontier,
    request_cut: LedgerFrontier,
    messages: impl IntoIterator<Item = (LedgerFrontier, MessageBlock)>,
) -> Vec<MessageBlock> {
    messages
        .into_iter()
        .filter(|(position, _)| *position > base && *position <= request_cut)
        .map(|(_, message)| message)
        .collect()
}

/// Immutable source activation. Destination installation is a different coordinate.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema)]
pub struct OriginActivation {
    pub conversation_id: ConversationId,
    pub activation: ProjectionActivationId,
    pub completed_journal: super::resources::JournalFrontier,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ProjectionActivation {
    pub activation: ProjectionActivationId,
    pub ledger: LedgerFrontier,
    pub checkpoint_id: CheckpointId,
    pub origin: OriginActivation,
    /// None for a local activation; inherited mappings retain source order separately.
    pub destination_installation: Option<crate::runtime::identity::LineageInstallationId>,
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::message::content::TextBlock;
    use crate::message::types::{
        AssistantMessageBlock, InboundKind, ToolMessageBlock, UserContentBlock, UserMessageBlock,
        UserSource,
    };
    use crate::model::projected::SemanticTransformation;
    use crate::runtime::identity::MessageId;
    use crate::tools::types::{ToolCall, ToolExecutionResult};

    fn conversation() -> ConversationId {
        ConversationId::new("conv_36524fd8-f674-7fc2-8125-06d01fee0e18")
    }
    fn candidate(items: Vec<CheckpointItem>) -> CheckpointCandidate {
        CheckpointCandidate {
            checkpoint_id: CheckpointId::new("checkpoint-one"),
            expected_head: None,
            read_cut: ResourceReadCut {
                projection_activation: ProjectionActivationId(0),
                conversation_id: conversation(),
                ledger: LedgerFrontier(100),
                journal: super::super::resources::JournalFrontier(110),
                transcript: crate::durable::canonical::TranscriptCursor::new(100),
            },
            base_frontier: LedgerFrontier(100),
            items: items.try_into().unwrap(),
            prefix_coverage: None,
            summary_metadata: None,
            summary_generation: None,
        }
    }
    fn canonical_item(message: &MessageBlock) -> CheckpointItem {
        CheckpointItem {
            message: CheckpointMessage::Original(CanonicalMessageRef::of(&conversation(), message)),
            call_sources: Vec::new(),
            result_call: None,
        }
    }
    #[test]
    fn checkpoint_suffix_is_streamed_through_reopen_and_atomic_remapping() {
        for count in [40, 1025, 8194] {
            let mut stream = CheckpointItems::default();
            for index in 0..count {
                stream
                    .push(canonical_item(&assistant(&index.to_string())))
                    .unwrap();
            }
            let bytes = serde_json::to_vec(&stream).unwrap();
            let mut reopened: CheckpointItems = serde_json::from_slice(&bytes).unwrap();
            for items in [&stream, &reopened] {
                assert_eq!(
                    items
                        .iter()
                        .filter(|item| matches!(item, Ok(std::borrow::Cow::Borrowed(_))))
                        .count(),
                    8
                );
                assert_eq!(
                    items.iter().last().unwrap().unwrap().as_ref(),
                    &canonical_item(&assistant(&(count - 1).to_string()))
                );
            }
            let mut seen = 0;
            let result = reopened.remap(
                |item| {
                    seen += 1;
                    if seen == count {
                        return Err("late failure");
                    }
                    *item = canonical_item(&assistant("changed"));
                    Ok(())
                },
                |_| "io failure",
            );
            assert_eq!(result, Err("late failure"));
            assert_eq!(reopened, stream);
            assert_eq!(serde_json::to_vec(&reopened).unwrap(), bytes);
        }
    }

    fn derived_item(message: &MessageBlock) -> CheckpointItem {
        CheckpointItem {
            message: CheckpointMessage::Derived(Box::new(DerivedModelMessage {
                message: ProjectedMessage::from(message),
                sources: [CanonicalMessageRef::of(&conversation(), message)].into(),
                checkpoint_sources: [].into(),
                transformations: vec![SemanticTransformation::Summary],
            })),
            call_sources: Vec::new(),
            result_call: None,
        }
    }
    fn call(id: &str) -> AssistantContentBlock {
        AssistantContentBlock::ToolCall(ToolCall {
            id: ToolCallId::new(id),
            tool_id: ToolId::new("tool-read"),
            name: "read".into(),
            arguments: serde_json::json!({"path":"file.rs"}),
            arguments_error: None,
        })
    }
    fn assistant(id: &str) -> MessageBlock {
        MessageBlock::Assistant(AssistantMessageBlock {
            aborted: false,
            id: MessageId::new(id),
            content: vec![
                AssistantContentBlock::Text(TextBlock {
                    text: "checking".into(),
                }),
                call("same-wire"),
                call("other-wire"),
            ],
        })
    }
    fn result(id: &str, owner: &str, block: u32, wire: &str) -> MessageBlock {
        MessageBlock::Tool(ToolMessageBlock {
            id: MessageId::new(id),
            occurrence: ToolCallOccurrenceRef::new(
                MessageId::new(owner),
                ContentBlockIndex::new(block),
            ),
            tool_call_id: ToolCallId::new(wire),
            tool_id: ToolId::new("tool-read"),
            result: ToolExecutionResult {
                workflow: None,
                status: crate::tools::types::ToolExecutionStatus::Success,
                content: vec![crate::tools::types::ToolResultContent::Text(TextBlock {
                    text: "read".into(),
                })],
                duration_ms: 0,
                exit_code: None,
                artifacts: Vec::new(),
                todo_effects: Vec::new(),
                deliveries: Vec::new(),
                truncation: None,
                managed_output: None,
            }
            .into(),
        })
    }
    fn target(item: u32, block: u32) -> CheckpointCallCoordinate {
        CheckpointCallCoordinate {
            message: CheckpointMessageOccurrence {
                checkpoint_id: CheckpointId::new("checkpoint-one"),
                item_index: item,
            },
            block: CheckpointBlockIndex(block),
        }
    }
    fn compile(
        candidate: &CheckpointCandidate,
        sources: &[MessageBlock],
    ) -> Result<CompiledCheckpoint, String> {
        compile_checkpoint(candidate, |reference, _need_body| {
            sources
                .iter()
                .find(|message| message.id() == &reference.message_id)
                .cloned()
                .map(|message| CanonicalDependency {
                    frontier: LedgerFrontier(90),
                    reference: CanonicalMessageRef::of(&reference.conversation_id, &message),
                    body: Some(message),
                })
                .ok_or_else(|| "missing immutable source".into())
        })
        .map_err(|error: CheckpointError| error.to_string())
    }

    #[test]
    fn all_four_tool_pairings_preserve_batch_and_distinct_block_coordinates() {
        let assistant = assistant("a");
        let first = result("r1", "a", 1, "same-wire");
        let second = result("r2", "a", 2, "other-wire");
        for derived_call in [false, true] {
            for derived_result in [false, true] {
                let mut call_item = if derived_call {
                    derived_item(&assistant)
                } else {
                    canonical_item(&assistant)
                };
                let (first_block, second_block) = if derived_call {
                    let CheckpointMessage::Derived(body) = &mut call_item.message else {
                        unreachable!()
                    };
                    let ProjectedMessage::Assistant { content } = &mut body.message else {
                        unreachable!()
                    };
                    content.swap(0, 2); // canonical block 2 is now projected block 0.
                    call_item.call_sources = vec![
                        ProjectedCallSource {
                            block: CheckpointBlockIndex(1),
                            assistant: CanonicalMessageRef::of(&conversation(), &assistant),
                            canonical_block: ContentBlockIndex::new(1),
                        },
                        ProjectedCallSource {
                            block: CheckpointBlockIndex(0),
                            assistant: CanonicalMessageRef::of(&conversation(), &assistant),
                            canonical_block: ContentBlockIndex::new(2),
                        },
                    ];
                    (1, 0)
                } else {
                    (1, 2)
                };
                let mut first_item = if derived_result {
                    derived_item(&first)
                } else {
                    canonical_item(&first)
                };
                let mut second_item = if derived_result {
                    derived_item(&second)
                } else {
                    canonical_item(&second)
                };
                if derived_result {
                    first_item.result_call = Some(target(0, first_block));
                    second_item.result_call = Some(target(0, second_block));
                }
                // Results may reorder within a complete legitimate batch.
                let projection = candidate(vec![call_item, second_item, first_item]);
                let compiled = compile(
                    &projection,
                    &[assistant.clone(), first.clone(), second.clone()],
                )
                .unwrap();
                assert_eq!(compiled.tools.len(), 2);
                assert_eq!(
                    compiled.tools[0].call.block,
                    CheckpointBlockIndex(second_block)
                );
                assert_eq!(
                    compiled.tools[0].canonical_source.block_index,
                    ContentBlockIndex::new(2)
                );
                assert_eq!(
                    compiled.tools[1].canonical_source.block_index,
                    ContentBlockIndex::new(1)
                );
                if derived_call {
                    assert!(compiled.messages[0].canonical_id().is_none());
                }
            }
        }
    }

    #[test]
    fn repeated_wire_strings_are_separate_occurrences_and_ambiguous_copies_fail() {
        let a1 = assistant("a1");
        let a2 = assistant("a2");
        let r1 = result("r1", "a1", 1, "same-wire");
        let r2 = result("r2", "a1", 2, "other-wire");
        let r3 = result("r3", "a2", 1, "same-wire");
        let r4 = result("r4", "a2", 2, "other-wire");
        let sources = vec![
            a1.clone(),
            r1.clone(),
            r2.clone(),
            a2.clone(),
            r3.clone(),
            r4.clone(),
        ];
        let projection = candidate(sources.iter().map(canonical_item).collect());
        let compiled = compile(&projection, &sources).unwrap();
        assert_eq!(compiled.tools[0].wire_id, compiled.tools[2].wire_id);
        assert_ne!(compiled.tools[0].call, compiled.tools[2].call);
        assert_ne!(
            compiled.tools[0].canonical_source,
            compiled.tools[2].canonical_source
        );
        let orphan = candidate(vec![canonical_item(&r1)]);
        assert!(compile(&orphan, &sources).unwrap_err().contains("orphan"));
        let ambiguous = candidate(vec![
            canonical_item(&a1),
            canonical_item(&r1),
            canonical_item(&r2),
            canonical_item(&a1),
            canonical_item(&r1),
            canonical_item(&r2),
        ]);
        assert!(
            compile(&ambiguous, &sources)
                .unwrap_err()
                .contains("ambiguous")
        );
        let split = candidate(vec![
            canonical_item(&a1),
            canonical_item(&a2),
            canonical_item(&r1),
            canonical_item(&r2),
            canonical_item(&r3),
            canonical_item(&r4),
        ]);
        assert!(compile(&split, &sources).unwrap_err().contains("splits"));
    }

    #[test]
    fn checkpoint_tail_uses_complete_base_decision_not_last_original_or_provenance() {
        let messages = (1..=101)
            .map(|n| {
                (
                    LedgerFrontier(n),
                    MessageBlock::User(UserMessageBlock {
                        id: MessageId::new(format!("m{n}")),
                        content: vec![UserContentBlock::Text(TextBlock {
                            text: format!("message {n}"),
                        })],
                        source: UserSource::Human,
                        kind: InboundKind::Message,
                        timestamp: None,
                    }),
                )
            })
            .collect::<Vec<_>>();
        let p = candidate(vec![
            derived_item(&messages[69].1),
            canonical_item(&messages[89].1),
            canonical_item(&messages[94].1),
        ]);
        let tail = eligible_tail(p.base_frontier, LedgerFrontier(101), messages);
        assert_eq!(tail.len(), 1);
        assert_eq!(tail[0].id(), &MessageId::new("m101"));
        assert_eq!(p.base_frontier, LedgerFrontier(100));
    }

    #[test]
    fn changed_native_reasoning_does_not_inherit_signed_or_encrypted_state() {
        use crate::message::types::ReasoningBlock;
        use crate::runtime::continuation::{
            AnthropicContinuation, OpenAiResponsesContinuation, ProviderContinuationState,
        };
        for native in [
            ProviderContinuationState::Anthropic(AnthropicContinuation {
                opaque: serde_json::json!({"signature":"signed"}).into(),
            }),
            ProviderContinuationState::OpenAiResponses(OpenAiResponsesContinuation::Stateless {
                items: vec![serde_json::json!({"type":"reasoning","encrypted_content":"opaque"})]
                    .into(),
            }),
        ] {
            let source = MessageBlock::Assistant(AssistantMessageBlock {
                aborted: false,
                id: MessageId::new("reasoning-source"),
                content: vec![AssistantContentBlock::Reasoning(ReasoningBlock {
                    origin: None,
                    text: Some("original thinking".into()),
                    provider_state: Some(native),
                })],
            });
            let mut p = candidate(vec![derived_item(&source)]);
            compile(&p, std::slice::from_ref(&source)).unwrap();
            let unrelated = MessageBlock::User(UserMessageBlock {
                id: MessageId::new("other"),
                content: vec![],
                source: UserSource::Human,
                kind: InboundKind::Message,
                timestamp: None,
            });
            let mut borrowed = candidate(vec![canonical_item(&source), derived_item(&source)]);
            borrowed.items.edit_fixture(|items| {
                let CheckpointMessage::Derived(body) = &mut items[1].message else {
                    unreachable!()
                };
                body.sources = vec![CanonicalMessageRef::of(&conversation(), &unrelated)].into();
            });
            assert!(
                compile(&borrowed, &[source.clone(), unrelated])
                    .unwrap_err()
                    .contains("native reasoning")
            );
            let CheckpointMessage::Derived(body) = &mut p.items.first_mut().unwrap().message else {
                unreachable!()
            };
            let ProjectedMessage::Assistant { content } = &mut body.message else {
                unreachable!()
            };
            let AssistantContentBlock::Reasoning(reasoning) = &mut content[0] else {
                unreachable!()
            };
            reasoning.text = Some("edited thinking".into());
            assert!(
                compile(&p, std::slice::from_ref(&source))
                    .unwrap_err()
                    .contains("native reasoning")
            );
        }
    }
    #[test]
    fn summary_freezes_the_verified_checkpoint_instead_of_copying_its_proof() {
        let user = MessageBlock::User(UserMessageBlock {
            id: MessageId::new("source"),
            content: vec![],
            source: UserSource::Human,
            kind: InboundKind::Message,
            timestamp: None,
        });
        let mut item = derived_item(&user);
        let CheckpointMessage::Derived(body) = &mut item.message else {
            unreachable!()
        };
        body.message = ProjectedMessage::User {
            source: UserSource::Runtime,
            kind: crate::model::projected::ProjectedUserKind::CompactionContext,
            content: vec![UserContentBlock::Text(TextBlock {
                text: "short".into(),
            })],
            timestamp: None,
        };
        let original = body.sources.single().unwrap().clone();
        body.sources = std::iter::repeat_n(original, 50_000).collect();
        let mut checkpoint = candidate(vec![item]);
        let (bytes, digest) = checkpoint.encoded_identity();
        assert!(bytes > 8 * 1024 * 1024);
        let compiled = compile(&checkpoint, std::slice::from_ref(&user)).unwrap();
        let manifest = compiled.messages.into_manifest();
        assert!(serde_json::to_vec(&manifest).unwrap().len() < 1024);
        let Some(crate::model::projected::FrozenModelInput::Derived(summary)) = manifest.get(0)
        else {
            unreachable!()
        };
        assert!(summary.sources.is_empty());
        assert_eq!(summary.checkpoint_sources.len(), 1);
        assert_eq!(
            summary.checkpoint_sources.single().unwrap().checkpoint_id,
            checkpoint.checkpoint_id
        );
        assert_eq!(
            summary.checkpoint_sources.single().unwrap().content_digest,
            digest
        );
        let CheckpointMessage::Derived(body) = &mut checkpoint.items.first_mut().unwrap().message
        else {
            unreachable!()
        };
        body.sources = body
            .sources
            .iter()
            .enumerate()
            .map(|(i, mut source)| {
                if i == 49_999 {
                    source.content_digest.clear();
                }
                source
            })
            .collect();
        assert!(compile(&checkpoint, &[user]).is_err());
    }

    #[test]
    fn historical_derived_requires_a_real_source_even_with_summary_label() {
        let user = MessageBlock::User(UserMessageBlock {
            id: MessageId::new("u"),
            content: vec![],
            source: UserSource::Human,
            kind: InboundKind::Message,
            timestamp: None,
        });
        for original in [user, assistant("a"), result("r", "a", 1, "same-wire")] {
            for label in [false, true] {
                let mut item = derived_item(&original);
                let CheckpointMessage::Derived(body) = &mut item.message else {
                    unreachable!()
                };
                body.sources.fixture_mut().clear();
                if !label {
                    body.transformations.clear();
                }
                let error = compile(&candidate(vec![item]), &[]).unwrap_err();
                assert!(error.contains("immutable provenance"), "{error}");
            }
        }
    }
    #[test]
    fn historical_derived_compiler_accepts_canonical_and_parent_only_sources_but_rejects_wrong_scope()
     {
        use crate::model::projected::CheckpointSourceRef;
        let user = MessageBlock::User(UserMessageBlock {
            id: MessageId::new("u"),
            content: vec![],
            source: UserSource::Human,
            kind: InboundKind::Message,
            timestamp: None,
        });
        let canonical = candidate(vec![derived_item(&user)]);
        assert!(compile(&canonical, std::slice::from_ref(&user)).is_ok());
        let mut parent_only = canonical;
        let CheckpointMessage::Derived(body) = &mut parent_only.items.first_mut().unwrap().message
        else {
            unreachable!()
        };
        body.sources.fixture_mut().clear();
        body.checkpoint_sources
            .fixture_mut()
            .push(CheckpointSourceRef {
                conversation_id: conversation(),
                checkpoint_id: CheckpointId::new("parent"),
                content_digest: "checked by durable owner".into(),
            });
        assert!(compile(&parent_only, &[]).is_ok());
        for foreign in [true, false] {
            let mut invalid = parent_only.clone();
            let CheckpointMessage::Derived(body) = &mut invalid.items.first_mut().unwrap().message
            else {
                unreachable!()
            };
            if foreign {
                body.checkpoint_sources.fixture_mut()[0].conversation_id =
                    ConversationId::generate();
            } else {
                body.checkpoint_sources.fixture_mut()[0].checkpoint_id =
                    invalid.checkpoint_id.clone();
            }
            assert!(
                compile(&invalid, &[])
                    .unwrap_err()
                    .contains("checkpoint provenance")
            );
        }
    }
}
