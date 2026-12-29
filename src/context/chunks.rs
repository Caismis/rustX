//! Bounded, ordered fragments of one captured historical projection.
//!
//! Each occurrence is rendered once. Its offsets address that rendering,
//! independently of the separators used when several occurrences are sent.
//! Only an accepted request can move the cursor.

mod index;
use index::SourceIndex;

use std::collections::{BTreeMap, BTreeSet};
use std::io::{Read, Seek, SeekFrom};
use std::sync::Mutex;

use serde::{Deserialize, Serialize};

use super::checkpoint::SummaryGenerationRef;
use super::error::{ContextError, ContextErrorKind};
use super::resources::ResourceLimits;
use super::summarizer::{SummaryGeneration, SummaryRequest, write_summary_message};
use super::summary_content::SummaryCueProvenance;
use crate::capabilities::selection::SourceExposure;
use crate::message::types::{
    AssistantContentBlock, ContextKind, InboundKind, MessageBlock, UserSource,
};
use crate::model::SelectedModelInput;
use crate::model::auxiliary::{AuxiliarySourceRange, AuxiliarySourceRole};
use crate::model::projected::{
    ModelMessageView, ProjectedMessage, ProjectedUserKind, SemanticTransformation,
};
use crate::runtime::identity::MessageId;

/// Detached, ordered portions of captured projected sources.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct SummaryFragment {
    pub text: String,
    pub ranges: std::sync::Arc<[AuxiliarySourceRange]>,
    /// Provenance for each range, in the same order.
    pub sources: Vec<SummarySource>,
    /// Exact `[#N]` -> canonical `MessageId` mapping for canonical messages in this fragment.
    pub chunk_refs: BTreeMap<u32, MessageId>,
    /// Canonical `[#N]` tag when `ranges[0]` continues an earlier fragment of that message.
    pub continued_ref: Option<u32>,
}

/// Typed provenance of a fragment's projected occurrence.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum SummarySource {
    User {
        source: UserSource,
        kind: SummarySourceKind,
        earlier_summary: bool,
    },
    Assistant,
    Tool,
}

/// Payload-free classification of a projected User occurrence.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum SummarySourceKind {
    Message,
    QueuedMessage,
    Inject,
    RequiredResult,
    GoalContinuation,
    CompactionContext,
    Context(SummaryContextKind),
}

/// The kind of a projected context, without its potentially large payload.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum SummaryContextKind {
    HookContinuation,
    NativeEnvironment,
    GoalStatus,
    RuntimeToolObservation,
    ExtensionEnvironment,
    AgentStatus,
}

impl From<&ProjectedUserKind> for SummarySourceKind {
    fn from(kind: &ProjectedUserKind) -> Self {
        match kind {
            ProjectedUserKind::Message => Self::Message,
            ProjectedUserKind::GoalContinuation(_) => Self::GoalContinuation,
            ProjectedUserKind::CompactionContext => Self::CompactionContext,
            ProjectedUserKind::Context(context) => Self::Context(context.into()),
        }
    }
}

impl From<&InboundKind> for SummarySourceKind {
    fn from(kind: &InboundKind) -> Self {
        match kind {
            InboundKind::Actionable | InboundKind::Message => Self::Message,
            InboundKind::QueuedMessage => Self::QueuedMessage,
            InboundKind::Inject => Self::Inject,
            InboundKind::RequiredResult => Self::RequiredResult,
            InboundKind::GoalContinuation(_) => Self::GoalContinuation,
            InboundKind::Context(context) => Self::Context(context.into()),
        }
    }
}

impl From<&ContextKind> for SummaryContextKind {
    fn from(kind: &ContextKind) -> Self {
        match kind {
            ContextKind::HookContinuation => Self::HookContinuation,
            ContextKind::NativeEnvironment => Self::NativeEnvironment,
            ContextKind::GoalStatus(_) => Self::GoalStatus,
            ContextKind::RuntimeToolObservation => Self::RuntimeToolObservation,
            ContextKind::ExtensionEnvironment => Self::ExtensionEnvironment,
            ContextKind::AgentStatus(_) => Self::AgentStatus,
        }
    }
}

/// The separately attributed accepted result of the preceding Summary Call.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct SummaryCarryover {
    pub text: String,
    pub generation: Option<SummaryGenerationRef>,
    pub validated_refs: BTreeSet<MessageId>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct CompletedSourceCoverage {
    source_count: u32,
    rendered_bytes: u64,
    rendered_digest: String,
    capture_digest: String,
}

impl CompletedSourceCoverage {
    pub(crate) fn source_count(&self) -> u32 {
        self.source_count
    }
    pub(crate) fn rendered_bytes(&self) -> u64 {
        self.rendered_bytes
    }
    pub(crate) fn rendered_digest(&self) -> &str {
        &self.rendered_digest
    }
    pub(crate) fn capture_digest(&self) -> &str {
        &self.capture_digest
    }
}

#[derive(Debug, Serialize, Deserialize)]
struct Source {
    offset: u64,
    len: usize,
    role: AuxiliarySourceRole,
    identity: SummarySource,
    cue_ref: Option<(u32, MessageId)>,
    group_end: bool,
}

pub(super) fn source_identity(message: &crate::model::ModelInputMessage) -> SummarySource {
    match message {
        crate::model::ModelInputMessage::Canonical(MessageBlock::User(user)) => {
            SummarySource::User {
                source: user.source.clone(),
                kind: SummarySourceKind::from(&user.kind),
                earlier_summary: false,
            }
        }
        crate::model::ModelInputMessage::Derived(derived) => match &derived.message {
            ProjectedMessage::User { source, kind, .. } => SummarySource::User {
                source: source.clone(),
                kind: SummarySourceKind::from(kind),
                earlier_summary: derived
                    .transformations
                    .contains(&SemanticTransformation::Summary),
            },
            ProjectedMessage::Assistant { .. } => SummarySource::Assistant,
            ProjectedMessage::Tool { .. } => SummarySource::Tool,
        },
        crate::model::ModelInputMessage::Canonical(MessageBlock::Assistant(_)) => {
            SummarySource::Assistant
        }
        crate::model::ModelInputMessage::Canonical(MessageBlock::Tool(_)) => SummarySource::Tool,
        crate::model::ModelInputMessage::RequestOnly(_) => {
            unreachable!("request-only input was rejected")
        }
    }
}

#[derive(Clone, Copy)]
struct Endpoint {
    index: usize,
    end: usize,
}

pub(crate) struct ChunkPlan {
    sources: SourceIndex,
    bodies: Mutex<tempfile::SpooledTempFile>,
    index: usize,
    offset: usize,
    bound: usize,
    accepted: usize,
    capture_digest: Option<String>,
    carried_over_ids: BTreeSet<MessageId>,
    history_guidance: SourceExposure,
}

const MAX_EXACT_SPLIT_CANDIDATES: usize = 256;

fn failure(kind: ContextErrorKind, message: &str) -> ContextError {
    ContextError::new(kind, message)
}

#[cfg(verus_only)]
use vstd::prelude::*;

#[cfg_attr(verus_only, verus_spec(next =>
    requires index < usize::MAX,
    ensures
        next.is_some() == (start == offset && end <= len && (start < end || (len == 0 && start == 0))),
        next.is_some() && end == len ==> next.unwrap().0 == index + 1 && next.unwrap().1 == 0,
        next.is_some() && end != len ==> next.unwrap().0 == index && next.unwrap().1 == end,
))]
fn fragment_cursor(
    index: usize,
    offset: usize,
    start: usize,
    end: usize,
    len: usize,
) -> Option<(usize, usize)> {
    if start != offset || end > len || end < start || (end == start && len != 0) {
        None
    } else if end == len {
        Some((index + 1, 0))
    } else {
        Some((index, end))
    }
}

fn render_source(
    message: &crate::model::ModelInputMessage,
    bodies: &mut tempfile::SpooledTempFile,
    offset: u64,
    next_cue_ref: &mut u64,
) -> Result<(usize, Option<(u32, MessageId)>), ContextError> {
    let canonical_id = message.as_canonical().map(|block| block.id().clone());
    let candidate_ref = canonical_id
        .as_ref()
        .and_then(|_| u32::try_from(*next_cue_ref).ok());
    let end = write_summary_message(message, candidate_ref, bodies, false)
        .and_then(|()| bodies.stream_position())
        .map_err(|_| failure(ContextErrorKind::Internal, "cannot store frozen source"))?;
    let len = u32::try_from(end - offset).map_err(|_| {
        failure(
            ContextErrorKind::CannotFit,
            "rendered source exceeds range coordinates",
        )
    })? as usize;
    let cue_ref = match (len > 0, candidate_ref, canonical_id) {
        (true, Some(number), Some(id)) => {
            *next_cue_ref += 1;
            Some((number, id))
        }
        _ => None,
    };
    Ok((len, cue_ref))
}

impl ChunkPlan {
    fn window(&self, source: &Source, start: usize, limit: usize) -> Result<String, ContextError> {
        let mut bodies = self.bodies.lock().expect("source spool");
        let mut bytes = vec![0; (source.len - start).min(limit)];
        bodies
            .seek(SeekFrom::Start(source.offset + start as u64))
            .and_then(|_| bodies.read_exact(&mut bytes))
            .map_err(|_| failure(ContextErrorKind::Internal, "cannot read frozen source"))?;
        match String::from_utf8(bytes) {
            Ok(text) => Ok(text),
            Err(error) if error.utf8_error().error_len().is_none() => {
                let end = error.utf8_error().valid_up_to();
                let mut bytes = error.into_bytes();
                bytes.truncate(end);
                Ok(String::from_utf8(bytes).expect("validated prefix"))
            }
            Err(_) => Err(failure(
                ContextErrorKind::Internal,
                "invalid frozen source encoding",
            )),
        }
    }

    #[cfg(test)]
    pub(crate) fn new(
        input: &SelectedModelInput,
        retired_count: usize,
    ) -> Result<Self, ContextError> {
        Self::render(input, retired_count, |_, _| Ok(()))
    }

    fn render(
        input: &SelectedModelInput,
        retired_count: usize,
        mut render: impl FnMut(
            usize,
            &mut std::sync::Arc<crate::model::ModelInputMessage>,
        ) -> Result<(), ContextError>,
    ) -> Result<Self, ContextError> {
        let limits = ResourceLimits::default();
        if retired_count > input.len() || u32::try_from(retired_count).is_err() {
            return Err(failure(
                ContextErrorKind::CannotFit,
                "compaction source count exceeds its captured bounds",
            ));
        }

        let mut sources = SourceIndex::new();
        let mut pending = BTreeMap::<String, usize>::new();
        let mut pending_count = 0_usize;
        let mut bodies = tempfile::spooled_tempfile(limits.page_bytes);
        let mut rendered_total = 0_u64;
        let mut progress_units = 0_usize;
        let mut next_cue_ref = 1_u64;
        for (index, lease) in input.try_shared_iter().take(retired_count).enumerate() {
            let mut body = lease.map_err(|_| {
                failure(ContextErrorKind::Internal, "cannot read frozen source body")
            })?;
            render(index, &mut body)?;
            let message = body.as_ref();
            if matches!(message.view(), ModelMessageView::RequestOnly(_)) {
                return Err(failure(
                    ContextErrorKind::MalformedHistory,
                    "request-only input cannot be retired as compaction history",
                ));
            }
            let role = match message.view() {
                ModelMessageView::User(_) => AuxiliarySourceRole::User,
                ModelMessageView::Assistant(content) => {
                    for block in content {
                        if let AssistantContentBlock::ToolCall(call) = block {
                            *pending.entry(call.id.to_string()).or_default() += 1;
                            pending_count += 1;
                        }
                    }
                    AuxiliarySourceRole::Assistant
                }
                ModelMessageView::Tool(call, _) => {
                    let Some(count) = pending.get_mut(call.as_str()) else {
                        return Err(failure(
                            ContextErrorKind::MalformedHistory,
                            "orphan projected Tool result in compaction source",
                        ));
                    };
                    *count -= 1;
                    pending_count -= 1;
                    if *count == 0 {
                        pending.remove(call.as_str());
                    }
                    AuxiliarySourceRole::Tool
                }
                ModelMessageView::RequestOnly(_) => unreachable!("request-only input was rejected"),
            };
            let offset = rendered_total;
            let (len, cue_ref) = render_source(message, &mut bodies, offset, &mut next_cue_ref)?;
            rendered_total += len as u64;
            progress_units = progress_units.saturating_add(len.max(1));
            sources.push(&Source {
                offset,
                len,
                role,
                identity: source_identity(message),
                cue_ref,
                group_end: pending_count == 0,
            })?;
        }
        if pending_count != 0 {
            return Err(failure(
                ContextErrorKind::MalformedHistory,
                "compaction source ends inside a Tool call/result group",
            ));
        }
        Ok(Self {
            sources,
            bodies: Mutex::new(bodies),
            index: 0,
            offset: 0,
            bound: progress_units,
            accepted: 0,
            capture_digest: None,
            carried_over_ids: BTreeSet::new(),
            history_guidance: SourceExposure::Disabled,
        })
    }

    #[cfg(test)]
    pub(crate) fn new_captured(
        original: &SelectedModelInput,
        rendered: &SelectedModelInput,
        retired_count: usize,
        cut: &super::resources::ResourceReadCut,
    ) -> Result<Self, ContextError> {
        Self::capture(original, rendered, retired_count, cut, |_, _| Ok(()))
    }

    pub(super) fn capture(
        original: &SelectedModelInput,
        rendered: &SelectedModelInput,
        retired_count: usize,
        cut: &super::resources::ResourceReadCut,
        render: impl FnMut(
            usize,
            &mut std::sync::Arc<crate::model::ModelInputMessage>,
        ) -> Result<(), ContextError>,
    ) -> Result<Self, ContextError> {
        if original.len() != rendered.len() {
            return Err(failure(
                ContextErrorKind::MalformedHistory,
                "frozen source rendering changed the projection occurrence count",
            ));
        }
        let identity = super::coverage::capture_digest(cut, original, retired_count)?;
        let mut plan = Self::render(rendered, retired_count, render)?;
        plan.capture_digest = Some(identity);
        Ok(plan)
    }

    pub(crate) fn completed_coverage(&self) -> Result<CompletedSourceCoverage, ContextError> {
        if !self.is_complete() || self.accepted == 0 {
            return Err(failure(
                ContextErrorKind::NoProgress,
                "the frozen source cursor has not accepted complete coverage",
            ));
        }
        let capture_digest = self.capture_digest.as_ref().ok_or_else(|| {
            failure(
                ContextErrorKind::AuxiliaryNotStarted,
                "unbound source planning cannot authorize prefix retirement",
            )
        })?;
        let mut digest = crate::model::projected::DigestWriter::default();
        let mut rendered_bytes = 0_u64;
        let mut bodies = self.bodies.lock().expect("source spool");
        let digest_error = || failure(ContextErrorKind::Internal, "frozen source digest failed");
        bodies.rewind().map_err(|_| digest_error())?;
        for index in 0..self.sources.len() {
            let source = self.sources.get(index)?;
            // Length-frame the raw UTF-8 so hashing never needs a complete JSON string.
            serde_json::to_writer(&mut digest, &(index, &source.role, source.len))
                .map_err(|_| digest_error())?;
            let copied = std::io::copy(&mut (&mut *bodies).take(source.len as u64), &mut digest)
                .map_err(|_| digest_error())?;
            if copied != source.len as u64 {
                return Err(digest_error());
            }
            rendered_bytes += copied;
        }
        Ok(CompletedSourceCoverage {
            source_count: u32::try_from(self.sources.len()).map_err(|_| {
                failure(ContextErrorKind::Internal, "captured source count overflow")
            })?,
            rendered_bytes,
            rendered_digest: format!("{:x}", digest.finish().1),
            capture_digest: capture_digest.clone(),
        })
    }

    pub(crate) fn configure_retrieval_cues(
        &mut self,
        carried_over_ids: BTreeSet<MessageId>,
        history_guidance: SourceExposure,
    ) {
        self.carried_over_ids = carried_over_ids;
        self.history_guidance = history_guidance;
    }

    pub(crate) fn add_carried_over_refs(&mut self, refs: &BTreeSet<MessageId>) {
        self.carried_over_ids.extend(refs.iter().cloned());
    }

    #[must_use]
    pub(crate) fn carried_over_ids(&self) -> &BTreeSet<MessageId> {
        &self.carried_over_ids
    }

    #[must_use]
    pub(crate) fn planned_bound(&self) -> usize {
        self.bound
    }

    #[must_use]
    pub(crate) fn is_complete(&self) -> bool {
        self.index == self.sources.len()
    }

    /// Selects a complete-message/group boundary first, then a UTF-8-safe
    /// source prefix when no complete boundary fits. `monotone` is a promise
    /// from the estimator that extending this exact request cannot lower cost.
    /// Unknown estimators are searched exactly within a finite query budget.
    #[allow(clippy::too_many_arguments, clippy::too_many_lines)] // Keep ordered boundary and UTF-8 fallback search together.
    pub(crate) fn next(
        &self,
        previous: Option<&SummaryGeneration>,
        focus: Option<&str>,
        output_tokens: Option<u32>,
        input_limit: u64,
        monotone: bool,
        estimate: impl Fn(&SummaryRequest) -> Result<u64, ContextError>,
    ) -> Result<SummaryRequest, ContextError> {
        if self.is_complete() {
            return Err(failure(
                ContextErrorKind::NoProgress,
                "compaction source is already complete",
            ));
        }
        if self.accepted >= self.bound {
            return Err(failure(
                ContextErrorKind::CompactionBudgetExceeded,
                "compaction source chunk limit exhausted",
            ));
        }
        let limits = ResourceLimits::default();
        if previous.is_some_and(|value| {
            value.text.len() > super::summary_content::RENDERED_SUMMARY_BYTES_MAX
        }) || focus.is_some_and(|value| value.len() > limits.record_bytes)
        {
            return Err(failure(
                ContextErrorKind::CannotFit,
                "compaction carryover or focus exceeds its captured body bound",
            ));
        }
        let first = self.sources.get(self.index)?;
        let window_start = first.offset + self.offset as u64;
        let window_end = window_start + limits.page_bytes as u64;
        let end_index = self.sources.partition_point(self.index, window_end)?;
        let endpoint = |index: usize| -> Result<Endpoint, ContextError> {
            Ok(Endpoint {
                index,
                end: self.sources.get(index)?.len,
            })
        };
        let request = |end: Endpoint| self.request(end, previous, focus, output_tokens);
        let remaining = std::cell::Cell::new(MAX_EXACT_SPLIT_CANDIDATES);
        let visits = std::cell::Cell::new(65_536usize);
        let bytes = std::cell::Cell::new(64 * 1024 * 1024usize);
        let fits = |end: Endpoint| -> Result<bool, ContextError> {
            if !monotone {
                let exhausted = || {
                    failure(
                        ContextErrorKind::SearchIncomplete,
                        "compaction fragment exact-search budget exhausted",
                    )
                };
                remaining.set(remaining.get().checked_sub(1).ok_or_else(exhausted)?);
                visits.set(
                    visits
                        .get()
                        .checked_sub(end.index - self.index + 1)
                        .ok_or_else(exhausted)?,
                );
                let size = self.sources.get(end.index)?.offset + end.end as u64 - window_start;
                bytes.set(
                    bytes
                        .get()
                        .checked_sub(usize::try_from(size).map_err(|_| exhausted())?)
                        .ok_or_else(exhausted)?,
                );
            }
            Ok(estimate(&request(end)?)? <= input_limit)
        };

        if monotone {
            let mut low = 0;
            let remaining = end_index - self.index;
            let mut high = 1.min(remaining);
            while high < remaining && fits(endpoint(self.index + high - 1)?)? {
                low = high;
                high = high.saturating_mul(2).min(remaining);
            }
            while low < high {
                let middle = low + (high - low) / 2;
                if fits(endpoint(self.index + middle)?)? {
                    low = middle + 1;
                } else {
                    high = middle;
                }
            }
            if low > 0 {
                let last = self.index + low - 1;
                for index in (self.index..=last).rev() {
                    let source = self.sources.get(index)?;
                    if source.group_end {
                        return request(Endpoint {
                            index,
                            end: source.len,
                        });
                    }
                }
                return request(endpoint(last)?);
            }

            let source = self.window(&first, self.offset, limits.page_bytes)?;
            let mut low = 0;
            let mut high = source.len();
            while low < high {
                let middle = source.ceil_char_boundary(low + (high - low).div_ceil(2));
                if fits(Endpoint {
                    index: self.index,
                    end: self.offset + middle,
                })? {
                    low = middle;
                } else {
                    high = source.floor_char_boundary(middle - 1);
                }
            }
            if low > 0 {
                return request(Endpoint {
                    index: self.index,
                    end: self.offset + low,
                });
            }
        } else {
            for group_end in [true, false] {
                for index in (self.index..end_index).rev() {
                    let source = self.sources.get(index)?;
                    let end = Endpoint {
                        index,
                        end: source.len,
                    };
                    if source.group_end == group_end && fits(end)? {
                        return request(end);
                    }
                }
            }
            let end_index = (end_index + 1).min(self.sources.len());
            for index in (self.index..end_index).rev() {
                let start = if index == self.index { self.offset } else { 0 };
                let metadata = self.sources.get(index)?;
                let limit =
                    usize::try_from(window_end - metadata.offset).unwrap_or(limits.page_bytes);
                let source = self.window(&metadata, start, limit)?;
                for end in source.char_indices().map(|(i, c)| i + c.len_utf8()).rev() {
                    if start + end == metadata.len {
                        continue;
                    }
                    let end = Endpoint {
                        index,
                        end: start + end,
                    };
                    if fits(end)? {
                        return request(end);
                    }
                }
            }
        }
        Err(failure(
            ContextErrorKind::CannotFit,
            "no positive compaction source range fits the complete summary request",
        ))
    }

    fn request(
        &self,
        endpoint: Endpoint,
        previous: Option<&SummaryGeneration>,
        focus: Option<&str>,
        output_tokens: Option<u32>,
    ) -> Result<SummaryRequest, ContextError> {
        let mut ranges = Vec::with_capacity(endpoint.index - self.index + 1);
        let mut sources = Vec::with_capacity(endpoint.index - self.index + 1);
        let mut chunk_refs = BTreeMap::new();
        let mut continued_ref = None;
        let mut text = String::new();
        for index in self.index..=endpoint.index {
            let source = self.sources.get(index)?;
            let start = if index == self.index { self.offset } else { 0 };
            let end = if index == endpoint.index {
                endpoint.end
            } else {
                source.len
            };
            let slice = self.window(&source, start, end - start)?;
            if !slice.is_empty() {
                if !text.is_empty() {
                    text.push_str("\n\n");
                }
                text.push_str(&slice);
                if let Some((number, ref id)) = source.cue_ref {
                    chunk_refs.insert(number, id.clone());
                    if index == self.index && start != 0 {
                        continued_ref = Some(number);
                    }
                }
            }
            ranges.push(AuxiliarySourceRange {
                projection_index: u32::try_from(index).expect("source count is bounded"),
                role: source.role,
                byte_start: u32::try_from(start).expect("source body is bounded"),
                byte_end: u32::try_from(end).expect("source body is bounded"),
            });
            sources.push(source.identity);
        }
        let mut carried_over_ids = self.carried_over_ids.clone();
        if let Some(previous) = previous {
            carried_over_ids.extend(previous.validated_refs.iter().cloned());
        }
        Ok(SummaryRequest {
            retired: Vec::new(),
            fragment: Some(SummaryFragment {
                text,
                ranges: ranges.into(),
                sources,
                chunk_refs: chunk_refs.clone(),
                continued_ref,
            }),
            previous: previous.map(|value| SummaryCarryover {
                text: value.text.clone(),
                generation: value.generation.clone(),
                validated_refs: value.validated_refs.clone(),
            }),
            focus: focus.map(str::to_owned),
            output_tokens,
            cue_provenance: SummaryCueProvenance {
                chunk_refs,
                carried_over_ids,
            },
            history_guidance: self.history_guidance,
        })
    }

    pub(crate) fn accept(&mut self, request: &SummaryRequest) -> Result<(), ContextError> {
        let invalid = || {
            failure(
                ContextErrorKind::NoProgress,
                "accepted compaction fragment does not match the next contiguous source ranges",
            )
        };
        let fragment = request.fragment.as_ref().ok_or_else(invalid)?;
        if !request.retired.is_empty()
            || fragment.ranges.is_empty()
            || fragment.sources.len() != fragment.ranges.len()
            || self.is_complete()
            || self.accepted >= self.bound
        {
            return Err(invalid());
        }
        let mut index = self.index;
        let mut offset = self.offset;
        let mut text = fragment.text.as_str();
        let mut separated = false;
        let mut expected_chunk_refs = BTreeMap::new();
        let mut expected_continued_ref = None;
        let mut remaining = ResourceLimits::default().page_bytes;
        for (position, range) in fragment.ranges.iter().enumerate() {
            if index >= self.sources.len() {
                return Err(invalid());
            }
            let source = self.sources.get(index)?;
            let start = range.byte_start as usize;
            let end = range.byte_end as usize;
            if range.projection_index as usize != index
                || range.role != source.role
                || fragment.sources[position] != source.identity
            {
                return Err(invalid());
            }
            let next =
                fragment_cursor(index, offset, start, end, source.len).ok_or_else(invalid)?;
            remaining = remaining.checked_sub(end - start).ok_or_else(invalid)?;
            let slice = self.window(&source, start, end - start)?;
            if slice.len() != end - start {
                return Err(invalid());
            }
            if !slice.is_empty() {
                if separated {
                    text = text.strip_prefix("\n\n").ok_or_else(invalid)?;
                }
                text = text.strip_prefix(&slice).ok_or_else(invalid)?;
                separated = true;
                if let Some((number, ref id)) = source.cue_ref {
                    expected_chunk_refs.insert(number, id.clone());
                    if position == 0 && start != 0 {
                        expected_continued_ref = Some(number);
                    }
                }
            }
            if end != source.len && position + 1 != fragment.ranges.len() {
                return Err(invalid());
            }
            (index, offset) = next;
        }
        if !text.is_empty()
            || fragment.chunk_refs != expected_chunk_refs
            || fragment.continued_ref != expected_continued_ref
        {
            return Err(invalid());
        }
        self.index = index;
        self.offset = offset;
        self.accepted += 1;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::message::content::TextBlock;
    use crate::message::types::{
        AssistantMessageBlock, ContentBlockIndex, InboundKind, MessageBlock, ToolCallOccurrenceRef,
        ToolMessageBlock, UserContentBlock, UserMessageBlock, UserSource,
    };
    use crate::runtime::identity::{MessageId, ToolCallId, ToolId};
    use crate::tools::types::{
        ToolCall, ToolExecutionResult, ToolExecutionStatus, ToolResultContent,
    };

    fn user(text: &str) -> MessageBlock {
        MessageBlock::User(UserMessageBlock {
            id: MessageId::new("user"),
            content: vec![UserContentBlock::Text(TextBlock { text: text.into() })],
            source: UserSource::Human,
            kind: InboundKind::Message,
            timestamp: None,
        })
    }

    fn input(messages: Vec<MessageBlock>) -> SelectedModelInput {
        let mut input = SelectedModelInput::default();
        for message in messages {
            input.push(message.into());
        }
        input
    }

    #[allow(clippy::unnecessary_wraps)]
    fn cost(request: &SummaryRequest) -> Result<u64, ContextError> {
        Ok(request.fragment.as_ref().unwrap().text.len() as u64)
    }

    #[test]
    fn queued_message_fragment_retains_and_validates_its_provenance() {
        let mut queued = user("queued request");
        let MessageBlock::User(message) = &mut queued else {
            unreachable!()
        };
        message.kind = InboundKind::QueuedMessage;
        let messages = input(vec![queued]);
        let mut plan = ChunkPlan::new(&messages, 1).unwrap();
        let request = plan.next(None, None, None, u64::MAX, true, cost).unwrap();
        assert_eq!(
            request.fragment.as_ref().unwrap().sources,
            [SummarySource::User {
                source: UserSource::Human,
                kind: SummarySourceKind::QueuedMessage,
                earlier_summary: false,
            }]
        );
        let mut altered = request.clone();
        let SummarySource::User { kind, .. } = &mut altered.fragment.as_mut().unwrap().sources[0]
        else {
            unreachable!()
        };
        *kind = SummarySourceKind::Message;
        assert!(plan.accept(&altered).is_err());
        plan.accept(&request).unwrap();
        assert!(plan.is_complete());
    }

    #[test]
    fn oversized_unicode_source_has_exact_contiguous_coverage() {
        let messages = input(vec![user(&"x界🦀".repeat(400)), user("last")]);
        let mut plan = ChunkPlan::new(&messages, 2).unwrap();
        let expected: Vec<_> = (0..plan.sources.len())
            .map(|index| plan.sources.get(index).unwrap())
            .map(|source| plan.window(&source, 0, source.len).unwrap())
            .collect();
        let mut rendered = vec![String::new(); expected.len()];
        let mut calls = 0;
        while !plan.is_complete() {
            let request = plan.next(None, None, None, 113, true, cost).unwrap();
            let fragment = request.fragment.as_ref().unwrap();
            assert!(fragment.text.len() <= 113);
            let last = fragment.ranges.last().unwrap();
            let last_source = &expected[last.projection_index as usize];
            if (last.byte_end as usize) < last_source.len() {
                let following = last_source[last.byte_end as usize..]
                    .chars()
                    .next()
                    .unwrap();
                assert!(fragment.text.len() + following.len_utf8() > 113);
            }
            for range in fragment.ranges.iter() {
                let index = range.projection_index as usize;
                assert_eq!(range.byte_start as usize, rendered[index].len());
                let slice = &expected[index][range.byte_start as usize..range.byte_end as usize];
                rendered[index].push_str(slice);
            }
            plan.accept(&request).unwrap();
            calls += 1;
            assert!(calls <= plan.planned_bound());
        }
        assert_eq!(rendered, expected);
        assert!(calls > 1);
    }

    fn tool_pair() -> (MessageBlock, MessageBlock) {
        let assistant = MessageBlock::Assistant(AssistantMessageBlock {
            aborted: false,
            id: MessageId::new("assistant"),
            content: vec![AssistantContentBlock::ToolCall(ToolCall {
                id: ToolCallId::new("call"),
                tool_id: ToolId::new("tool"),
                name: "read".into(),
                arguments: serde_json::json!({}),
                arguments_error: None,
            })],
        });
        let tool = MessageBlock::Tool(ToolMessageBlock {
            id: MessageId::new("result"),
            occurrence: ToolCallOccurrenceRef::new(
                MessageId::new("assistant"),
                ContentBlockIndex::new(0),
            ),
            tool_call_id: ToolCallId::new("call"),
            tool_id: ToolId::new("tool"),
            result: ToolExecutionResult {
                todo_effects: Vec::new(),
                deliveries: Vec::new(),
                status: ToolExecutionStatus::Success,
                content: vec![ToolResultContent::Text(TextBlock { text: "ok".into() })],
                duration_ms: 0,
                exit_code: Some(0),
                artifacts: Vec::new(),
                truncation: None,
                workflow: None,
                managed_output: None,
            }
            .into(),
        });
        (assistant, tool)
    }

    #[test]
    fn fixed_window_probes_stay_bounded_across_growing_tool_groups() {
        for (count, spilled) in [
            (16, (false, false)),
            (256, (false, true)),
            (1024, (true, true)),
        ] {
            let (assistant, tool) = tool_pair();
            let mut messages = vec![assistant; count];
            messages.extend(vec![tool; count]);
            let messages = input(messages);
            let mut plan =
                ChunkPlan::new_captured(&messages, &messages, count * 2, &capture_cut()).unwrap();
            assert_eq!(plan.sources.spilled(), spilled);
            let mut next = 0;
            while !plan.is_complete() {
                let request = plan
                    .next(None, None, None, 4, true, |request| {
                        let size = request.fragment.as_ref().unwrap().ranges.len();
                        assert!(size <= 8, "four-source window probed {size} sources");
                        Ok(size as u64)
                    })
                    .unwrap();
                for range in request.fragment.as_ref().unwrap().ranges.iter() {
                    assert_eq!(range.projection_index as usize, next);
                    next += 1;
                }
                plan.accept(&request).unwrap();
            }
            assert_eq!(next, count * 2);
            assert_eq!(
                plan.completed_coverage().unwrap().source_count() as usize,
                next
            );
        }
    }

    #[test]
    fn tool_call_and_result_stay_together_when_the_group_fits() {
        let (assistant, tool) = tool_pair();
        let messages = input(vec![user("first"), assistant, tool, user("last")]);
        let mut plan = ChunkPlan::new(&messages, 4).unwrap();
        let estimator = |request: &SummaryRequest| {
            Ok(if request.fragment.as_ref().unwrap().ranges.len() <= 2 {
                1
            } else {
                2
            })
        };
        let first = plan.next(None, None, None, 1, true, estimator).unwrap();
        assert_eq!(first.fragment.as_ref().unwrap().ranges.len(), 1);
        plan.accept(&first).unwrap();
        let second = plan.next(None, None, None, 1, true, estimator).unwrap();
        let ranges = &second.fragment.as_ref().unwrap().ranges;
        assert_eq!(ranges.len(), 2);
        assert_eq!(ranges[0].role, AuxiliarySourceRole::Assistant);
        assert_eq!(ranges[1].role, AuxiliarySourceRole::Tool);
    }

    #[test]
    fn acceptance_rejects_altered_or_stale_fragments_and_covers_empty_occurrences() {
        let empty = MessageBlock::Assistant(AssistantMessageBlock {
            aborted: false,
            id: MessageId::new("empty"),
            content: Vec::new(),
        });
        let messages = input(vec![empty, user("body")]);
        let mut plan = ChunkPlan::new(&messages, 2).unwrap();
        let previous = SummaryGeneration {
            text: "prior summary".into(),
            generation: None,
            validated_refs: BTreeSet::new(),
        };
        let request = plan
            .next(Some(&previous), Some("focus"), Some(50), 1000, true, cost)
            .unwrap();
        assert_eq!(request.previous.as_ref().unwrap().text, "prior summary");
        assert_eq!(request.focus.as_deref(), Some("focus"));
        assert_eq!(request.output_tokens, Some(50));
        let first = &request.fragment.as_ref().unwrap().ranges[0];
        assert_eq!((first.byte_start, first.byte_end), (0, 0));

        let mut altered = request.clone();
        altered.fragment.as_mut().unwrap().text.push('!');
        assert!(plan.accept(&altered).is_err());
        let mut skipped = request.clone();
        let ranges = &mut skipped.fragment.as_mut().unwrap().ranges;
        *ranges = ranges[1..].into();
        assert!(plan.accept(&skipped).is_err());
        plan.accept(&request).unwrap();
        assert!(plan.is_complete());
        assert!(plan.accept(&request).is_err());
    }

    fn capture_cut() -> super::super::resources::ResourceReadCut {
        super::super::resources::ResourceReadCut {
            conversation_id: crate::runtime::identity::ConversationId::new(
                "conv_019a0000-0000-7000-8000-000000000003",
            ),
            ledger: super::super::resources::LedgerFrontier(2),
            journal: super::super::resources::JournalFrontier(7),
            transcript: crate::durable::TranscriptCursor::new(2),
            projection_activation: super::super::checkpoint::ProjectionActivationId(0),
        }
    }

    #[test]
    fn completed_source_witness_requires_every_exact_accepted_fragment() {
        use std::io::Write as _;
        let messages = input(vec![user(&"雪🦀payload".repeat(30)), user("last")]);
        let cut = capture_cut();
        let mut plan = ChunkPlan::new_captured(&messages, &messages, 2, &cut).unwrap();
        assert!(plan.completed_coverage().is_err());
        let first = plan.next(None, None, None, 30, true, cost).unwrap();
        let mut wrong_range = first.clone();
        std::sync::Arc::make_mut(&mut wrong_range.fragment.as_mut().unwrap().ranges)[0]
            .byte_start += 1;
        assert!(plan.accept(&wrong_range).is_err());
        let mut wrong_text = first.clone();
        wrong_text.fragment.as_mut().unwrap().text.push('x');
        assert!(plan.accept(&wrong_text).is_err());
        assert!(plan.completed_coverage().is_err());
        plan.accept(&first).unwrap();
        assert!(!plan.is_complete());
        assert!(plan.completed_coverage().is_err());
        assert!(
            plan.accept(&first).is_err(),
            "a stale fragment cannot advance again"
        );

        let mut accepted = 1;
        while !plan.is_complete() {
            let request = plan.next(None, None, None, 30, true, cost).unwrap();
            plan.accept(&request).unwrap();
            accepted += 1;
            assert!(accepted <= plan.planned_bound());
        }
        assert!(accepted > 1);
        let witness = plan.completed_coverage().unwrap();
        assert_eq!(witness.source_count(), 2);
        assert_eq!(
            witness.capture_digest(),
            super::super::coverage::capture_digest(&cut, &messages, 2).unwrap()
        );
        assert_eq!(
            witness.rendered_bytes(),
            (0..plan.sources.len())
                .map(|index| plan.sources.get(index).unwrap().len as u64)
                .sum::<u64>()
        );
        let mut digest = crate::model::projected::DigestWriter::default();
        for index in 0..plan.sources.len() {
            let source = plan.sources.get(index).unwrap();
            serde_json::to_writer(&mut digest, &(index, &source.role, source.len)).unwrap();
            digest
                .write_all(plan.window(&source, 0, source.len).unwrap().as_bytes())
                .unwrap();
        }
        assert_eq!(
            witness.rendered_digest(),
            format!("{:x}", digest.finish().1)
        );
    }

    #[test]
    fn completed_witness_separately_binds_capture_cut_and_rendered_sources() {
        fn complete(
            original: &SelectedModelInput,
            rendered: &SelectedModelInput,
            cut: &super::super::resources::ResourceReadCut,
        ) -> CompletedSourceCoverage {
            let mut plan = ChunkPlan::new_captured(original, rendered, 1, cut).unwrap();
            let request = plan.next(None, None, None, u64::MAX, true, cost).unwrap();
            plan.accept(&request).unwrap();
            plan.completed_coverage().unwrap()
        }
        let original = input(vec![user("original upload identity")]);
        let rendered = input(vec![user("resolved /frozen/upload-a.txt")]);
        let different_rendering = input(vec![user("resolved /frozen/upload-b.txt")]);
        let different_original = input(vec![user("different original identity")]);
        let cut = capture_cut();
        let first = complete(&original, &rendered, &cut);
        let changed_render = complete(&original, &different_rendering, &cut);
        assert_eq!(first.capture_digest(), changed_render.capture_digest());
        assert_ne!(first.rendered_digest(), changed_render.rendered_digest());
        let changed_source = complete(&different_original, &rendered, &cut);
        assert_ne!(first.capture_digest(), changed_source.capture_digest());
        assert_eq!(first.rendered_digest(), changed_source.rendered_digest());
        let mut later = cut.clone();
        later.ledger = super::super::resources::LedgerFrontier(3);
        assert_ne!(
            first.capture_digest(),
            complete(&original, &rendered, &later).capture_digest()
        );
        let too_many = input(vec![user("first"), user("second")]);
        assert!(matches!(
            ChunkPlan::new_captured(&too_many, &rendered, 1, &cut),
            Err(ContextError {
                kind: ContextErrorKind::MalformedHistory,
                ..
            })
        ));

        let mut unbound = ChunkPlan::new(&rendered, 1).unwrap();
        let request = unbound
            .next(None, None, None, u64::MAX, true, cost)
            .unwrap();
        unbound.accept(&request).unwrap();
        assert!(unbound.is_complete());
        assert_eq!(
            unbound.completed_coverage().unwrap_err().kind,
            ContextErrorKind::AuxiliaryNotStarted
        );
    }

    #[test]
    fn arbitrary_estimates_search_exactly_or_report_incomplete() {
        let messages = input(vec![user("abcdefghijklmnop")]);
        let plan = ChunkPlan::new(&messages, 1).unwrap();
        let target = plan.sources.get(0).unwrap().len - 5;
        let request = plan
            .next(None, None, None, 1, false, |request| {
                Ok(if request.fragment.as_ref().unwrap().text.len() == target {
                    1
                } else {
                    2
                })
            })
            .unwrap();
        assert_eq!(request.fragment.unwrap().text.len(), target);

        let large = input(vec![user(&"x".repeat(1000))]);
        let plan = ChunkPlan::new(&large, 1).unwrap();
        let error = plan
            .next(None, None, None, 1, false, |request| {
                Ok(if request.fragment.as_ref().unwrap().text.len() <= 1 {
                    1
                } else {
                    2
                })
            })
            .unwrap_err();
        assert_eq!(error.kind, ContextErrorKind::SearchIncomplete);
    }

    #[test]
    fn arbitrary_estimates_bound_whole_source_probes_too() {
        let messages = input((0..1025).map(|_| user("x")).collect());
        let plan = ChunkPlan::new(&messages, 1025).unwrap();
        let calls = std::cell::Cell::new(0);
        let error = plan
            .next(None, None, None, 1, false, |_| {
                calls.set(calls.get() + 1);
                Ok(2)
            })
            .unwrap_err();
        assert_eq!(error.kind, ContextErrorKind::SearchIncomplete);
        assert!((1..=256).contains(&calls.get()));
    }

    #[test]
    fn complete_sources_share_one_request_when_they_fit() {
        for count in [40, 100, 1025] {
            let messages = input((0..count).map(|_| user("x")).collect());
            let mut plan = ChunkPlan::new(&messages, count).unwrap();
            let first = plan.next(None, None, None, u64::MAX, true, cost).unwrap();
            let fragment = first.fragment.as_ref().unwrap();
            let exact = plan.next(None, None, None, u64::MAX, false, cost).unwrap();
            assert_eq!(exact.fragment, first.fragment);
            assert_eq!(fragment.ranges.len(), count);
            assert_eq!(first.render_transcript(), fragment.text);
            plan.accept(&first).unwrap();
            assert!(plan.is_complete());
        }
    }

    #[test]
    fn short_summary_keeps_large_provenance_out_of_the_fragment() {
        use crate::model::projected::{CanonicalMessageRef, DerivedModelMessage};
        let cut = capture_cut();
        let mut reference = CanonicalMessageRef::of(&cut.conversation_id, &user("source"));
        let sources = (0..10_000)
            .map(|i| {
                reference.message_id = MessageId::new(format!("source-{i}"));
                reference.clone()
            })
            .collect();
        let mut derived = DerivedModelMessage {
            message: ProjectedMessage::from(&user("short")),
            sources,
            checkpoint_sources: [].into(),
            transformations: vec![SemanticTransformation::Summary],
        };
        assert!(
            serde_json::to_vec(&derived.sources).unwrap().len()
                > ResourceLimits::default().record_bytes
        );
        let messages = SelectedModelInput::from(vec![crate::model::ModelInputMessage::Derived(
            derived.clone(),
        )]);
        let mut plan = ChunkPlan::new_captured(&messages, &messages, 1, &cut).unwrap();
        let request = plan.next(None, None, None, 64, true, cost).unwrap();
        assert_eq!(
            request.fragment.as_ref().unwrap().text,
            "[Earlier summary]: short"
        );
        plan.accept(&request).unwrap();
        let witness = plan.completed_coverage().unwrap();
        derived.sources = derived
            .sources
            .iter()
            .take(derived.sources.len() - 1)
            .collect();
        let input =
            SelectedModelInput::from(vec![crate::model::ModelInputMessage::Derived(derived)]);
        assert_ne!(
            witness.capture_digest(),
            super::super::coverage::capture_digest(&cut, &input, 1).unwrap()
        );
    }

    #[test]
    fn oversized_source_spills_and_preserves_exact_utf8_ranges() {
        let text = format!("!{}", "x界🦀".repeat(600_000));
        let messages = input(vec![user(&text)]);
        let mut plan = ChunkPlan::new_captured(&messages, &messages, 1, &capture_cut()).unwrap();
        assert!(plan.bodies.lock().unwrap().is_rolled());
        let expected = format!("[#1 User]: {text}");
        let mut offset = 0;
        let page = ResourceLimits::default().page_bytes;
        while !plan.is_complete() {
            let limit = if offset == 0 { page } else { 131_071 };
            let request = plan
                .next(None, None, None, limit as u64, true, |request| {
                    assert!(request.fragment.as_ref().unwrap().text.len() <= page);
                    cost(request)
                })
                .unwrap();
            let fragment = request.fragment.as_ref().unwrap();
            assert_eq!(
                fragment.text.len() + offset,
                expected.floor_char_boundary(offset + limit)
            );
            let [range] = fragment.ranges.as_ref() else {
                panic!()
            };
            assert_eq!(range.projection_index, 0);
            assert_eq!(range.byte_start as usize, offset);
            assert_eq!(fragment.text, expected[offset..range.byte_end as usize]);
            offset = range.byte_end as usize;
            plan.accept(&request).unwrap();
        }
        assert_eq!(offset, expected.len());
        assert_eq!(
            plan.completed_coverage().unwrap().rendered_bytes(),
            offset as u64
        );
    }

    #[test]
    fn ordered_renderings_spill_and_cross_the_old_total_budget() {
        let messages = input(
            (0..34)
                .map(|i| user(&format!("{i}{}", "界".repeat(170_000))))
                .collect(),
        );
        let mut plan = ChunkPlan::new_captured(&messages, &messages, 34, &capture_cut()).unwrap();
        assert!(plan.bodies.lock().unwrap().is_rolled());
        while !plan.is_complete() {
            let request = plan.next(None, None, None, 1_100_000, true, cost).unwrap();
            assert_eq!(request.fragment.as_ref().unwrap().ranges.len(), 2);
            plan.accept(&request).unwrap();
        }
        let witness = plan.completed_coverage().unwrap();
        assert!(witness.rendered_bytes() > ResourceLimits::default().total_bytes as u64);
        assert_eq!(witness.source_count(), 34);
    }

    #[test]
    fn request_only_context_cannot_be_retired() {
        let mut input = SelectedModelInput::default();
        input.push(crate::model::ModelInputMessage::RequestOnly(
            crate::model::input::RequestOnlyModelContext::AuxiliaryQuestion {
                text: "protected".into(),
            },
        ));
        assert!(matches!(
            ChunkPlan::new(&input, 1),
            Err(ContextError {
                kind: ContextErrorKind::MalformedHistory,
                ..
            })
        ));
    }

    #[test]
    fn render_once_and_accept_more_than_256_fragments() {
        super::super::summarizer::take_summary_rendered_messages();
        let messages = input(vec![user(&"x".repeat(300))]);
        let mut plan = ChunkPlan::new(&messages, 1).unwrap();
        assert_eq!(
            super::super::summarizer::take_summary_rendered_messages(),
            1
        );
        for _ in 0..plan.planned_bound() {
            let request = plan.next(None, None, None, 1, true, cost).unwrap();
            plan.accept(&request).unwrap();
        }
        assert!(plan.is_complete());
        assert!(plan.accepted > 256);
        assert_eq!(
            super::super::summarizer::take_summary_rendered_messages(),
            0
        );
    }

    #[test]
    fn chunk_refs_tag_only_nonempty_canonical_messages_and_enforce_acceptance() {
        fn user_with_id(id: &str, text: &str) -> crate::model::ModelInputMessage {
            MessageBlock::User(UserMessageBlock {
                id: MessageId::new(id),
                content: vec![UserContentBlock::Text(TextBlock { text: text.into() })],
                source: UserSource::Human,
                kind: InboundKind::Message,
                timestamp: None,
            })
            .into()
        }

        let derived_summary = crate::model::ModelInputMessage::Derived(
            crate::model::projected::DerivedModelMessage {
                message: ProjectedMessage::from(&user("earlier summary body")),
                sources: [].into(),
                checkpoint_sources: [].into(),
                transformations: vec![SemanticTransformation::Summary],
            },
        );
        let empty = crate::model::ModelInputMessage::Canonical(MessageBlock::Assistant(
            AssistantMessageBlock {
                aborted: false,
                id: MessageId::new("empty"),
                content: Vec::new(),
            },
        ));
        let messages = SelectedModelInput::from(vec![
            derived_summary,
            empty,
            user_with_id("canon-1", "first canonical body"),
            user_with_id("canon-2", "second canonical body"),
        ]);
        let mut plan = ChunkPlan::new(&messages, 4).unwrap();
        plan.configure_retrieval_cues(
            BTreeSet::from([MessageId::new("prior-verified")]),
            SourceExposure::CodeMode,
        );

        let one_msg =
            |request: &SummaryRequest| Ok(request.fragment.as_ref().unwrap().ranges.len() as u64);
        let first = plan.next(None, None, None, 1, true, one_msg).unwrap();
        assert_eq!(
            first.fragment.as_ref().unwrap().text,
            "[Earlier summary]: earlier summary body"
        );
        assert!(first.fragment.as_ref().unwrap().chunk_refs.is_empty());
        assert_eq!(first.history_guidance, SourceExposure::CodeMode);
        assert_eq!(
            first.cue_provenance.carried_over_ids,
            BTreeSet::from([MessageId::new("prior-verified")])
        );
        plan.accept(&first).unwrap();

        let empty_req = plan.next(None, None, None, 1, true, one_msg).unwrap();
        assert!(empty_req.fragment.as_ref().unwrap().chunk_refs.is_empty());
        plan.accept(&empty_req).unwrap();

        let canon_one = plan.next(None, None, None, 1, true, one_msg).unwrap();
        let frag_one = canon_one.fragment.as_ref().unwrap();
        assert_eq!(frag_one.text, "[#1 User]: first canonical body");
        assert_eq!(
            frag_one.chunk_refs,
            BTreeMap::from([(1, MessageId::new("canon-1"))])
        );
        let mut tampered = canon_one.clone();
        tampered
            .fragment
            .as_mut()
            .unwrap()
            .chunk_refs
            .insert(2, MessageId::new("forged"));
        assert!(plan.accept(&tampered).is_err());
        plan.accept(&canon_one).unwrap();
        plan.add_carried_over_refs(&BTreeSet::from([MessageId::new("canon-1")]));

        let canon_two = plan.next(None, None, None, 1, true, one_msg).unwrap();
        let frag_two = canon_two.fragment.as_ref().unwrap();
        assert_eq!(frag_two.text, "[#2 User]: second canonical body");
        assert_eq!(
            frag_two.chunk_refs,
            BTreeMap::from([(2, MessageId::new("canon-2"))])
        );
        assert!(
            !canon_two.cue_provenance.chunk_refs.contains_key(&1),
            "chunk 2 must not resolve chunk 1's local #1 ref"
        );
        assert_eq!(
            canon_two.cue_provenance.carried_over_ids,
            BTreeSet::from([MessageId::new("prior-verified"), MessageId::new("canon-1")])
        );
        plan.accept(&canon_two).unwrap();
        assert!(plan.is_complete());
    }

    #[test]
    fn continued_fragment_tags_only_canonical_continuations() {
        let derived = crate::model::ModelInputMessage::Derived(
            crate::model::projected::DerivedModelMessage {
                message: ProjectedMessage::from(&user(&"x".repeat(80))),
                sources: [].into(),
                checkpoint_sources: [].into(),
                transformations: vec![SemanticTransformation::Summary],
            },
        );
        let canonical =
            crate::model::ModelInputMessage::Canonical(MessageBlock::User(UserMessageBlock {
                id: MessageId::new("canon-long"),
                content: vec![UserContentBlock::Text(TextBlock {
                    text: "y".repeat(80),
                })],
                source: UserSource::Human,
                kind: InboundKind::Message,
                timestamp: None,
            }));
        let messages = SelectedModelInput::from(vec![derived, canonical]);
        let mut plan = ChunkPlan::new(&messages, 2).unwrap();

        let d1 = plan.next(None, None, None, 30, true, cost).unwrap();
        assert!(d1.fragment.as_ref().unwrap().chunk_refs.is_empty());
        plan.accept(&d1).unwrap();
        let d2 = plan.next(None, None, None, 100, true, cost).unwrap();
        assert!(
            d2.render_transcript()
                .starts_with("[Earlier summary continued]\n")
        );
        assert_eq!(d2.fragment.as_ref().unwrap().continued_ref, None);
        plan.accept(&d2).unwrap();

        let c1 = plan.next(None, None, None, 30, true, cost).unwrap();
        assert_eq!(
            c1.fragment.as_ref().unwrap().chunk_refs,
            BTreeMap::from([(1, MessageId::new("canon-long"))])
        );
        plan.accept(&c1).unwrap();
        let c2 = plan.next(None, None, None, 100, true, cost).unwrap();
        assert!(c2.render_transcript().starts_with("[#1 User continued]\n"));
        assert_eq!(c2.fragment.as_ref().unwrap().continued_ref, Some(1));
        assert_eq!(
            c2.fragment.as_ref().unwrap().chunk_refs,
            BTreeMap::from([(1, MessageId::new("canon-long"))])
        );
        let mut bad_continued = c2.clone();
        bad_continued.fragment.as_mut().unwrap().continued_ref = Some(9);
        assert!(plan.accept(&bad_continued).is_err());
        plan.accept(&c2).unwrap();
        assert!(plan.is_complete());
    }
}
