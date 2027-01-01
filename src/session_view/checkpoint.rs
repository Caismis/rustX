//! Bounded native observation cuts. Capture copies finite display descriptors;
//! source-owned bytes are materialized only after releasing the Projection lock.
use super::snapshot::ViewSnapshot;
use super::types::ViewCursor;
#[cfg(test)]
use crate::observation::capture::{Capture, record_capture_work, take_item_work};
use crate::observation::cut::{
    CheckpointPageItem, CollectionFrontier, ContentBinding, ViewSources,
};
use rustx_observation::content::ContentRef;
use serde::{Deserialize, Serialize};
use std::sync::Arc;
use {
    crate::observation::bounded::{
        CHECKPOINT_ITEM_BYTES, CHECKPOINT_PAGE_ITEMS, CHECKPOINT_TARGET_BYTES, bounded_item_bytes,
    },
    rustx_observation::bounded::bounded_bytes,
};

mod prepared_trace;
pub(super) use prepared_trace::PreparedTraceHead;

pub(crate) const CHECKPOINT_NATIVE_HEAD_ITEMS: usize = 8;
pub const CHECKPOINT_ATTEMPTS: usize = 2;
pub const CHECKPOINT_MATERIALIZATION_SECONDS: u64 = 5;

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ProjectionMetadata {
    pub read_cut: ViewSources,
    pub collections: Arc<Vec<MetadataFragment<CollectionFrontier>>>,
    pub content: Arc<Vec<MetadataFragment<ContentBinding>>>,
}
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ViewCheckpoint {
    pub cursor: ViewCursor,
    pub snapshot: ViewSnapshot,
    pub read_cut: ViewSources,
    pub content: Arc<Vec<MetadataFragment<ContentBinding>>>,
    pub collections: Arc<Vec<MetadataFragment<CollectionFrontier>>>,
}
pub(super) fn certified_checkpoint_fit(budget: Option<usize>) -> bool {
    budget.is_some_and(|budget| budget <= CHECKPOINT_TARGET_BYTES - CHECKPOINT_ITEM_BYTES)
}

pub(super) fn fit_checkpoint_with_budget(
    checkpoint: &mut ViewCheckpoint,
    prepared_budget: Option<usize>,
) -> Result<bool, super::types::ViewError> {
    fn fits(checkpoint: &ViewCheckpoint) -> bool {
        #[cfg(test)]
        record_capture_work(3);
        let limit = CHECKPOINT_TARGET_BYTES - CHECKPOINT_ITEM_BYTES;
        if rustx_observation::preflight::bounded_safe_integer_fit(checkpoint, limit) == Some(true) {
            return true;
        }
        let schema = rustx_observation::structural_json::root::<ViewCheckpoint>();
        let encoded = rustx_observation::structural_json::Encoded {
            value: checkpoint,
            schema: &schema,
            root: &schema,
        };
        rustx_observation::preflight::bounded_fit(&encoded, limit)
            .unwrap_or_else(|| bounded_bytes(&encoded, limit).is_some())
    }
    fn loaded(checkpoint: &mut ViewCheckpoint, domain: &str, count: u64, next: Option<u64>) {
        if let Some(index) = checkpoint
            .collections
            .iter()
            .position(|frontier| frontier.domain == domain)
        {
            let frontier = &mut Arc::make_mut(&mut checkpoint.collections)[index];
            frontier.loaded = count;
            frontier.next_offset = next;
        }
    }
    if !checkpoint
        .collections
        .is_sorted_by(|a, b| a.domain <= b.domain)
    {
        Arc::make_mut(&mut checkpoint.collections).sort_by(|a, b| a.domain.cmp(&b.domain));
    }
    if !checkpoint.content.is_sorted_by(|a, b| a.path <= b.path) {
        Arc::make_mut(&mut checkpoint.content).sort_by(|a, b| a.path.cmp(&b.path));
    }
    if certified_checkpoint_fit(prepared_budget) || fits(checkpoint) {
        return Ok(false);
    }
    defer_pending_bodies(checkpoint);
    if fits(checkpoint) {
        return Ok(true);
    }
    checkpoint.snapshot.trace.records.clear();
    checkpoint.snapshot.trace.updates.clear();
    for domain in ["trace.records", "trace.updates"] {
        loaded(checkpoint, domain, 0, Some(0));
    }
    if fits(checkpoint) {
        return Ok(true);
    }
    checkpoint.snapshot.messages.clear();
    Arc::make_mut(&mut checkpoint.content).retain(|binding| {
        binding
            .path
            .first()
            .is_none_or(|domain| domain != "messages")
    });
    loaded(checkpoint, "messages", 0, Some(0));
    if fits(checkpoint) {
        return Ok(true);
    }
    checkpoint.snapshot.transcript.entries.clear();
    checkpoint.snapshot.transcript.content.retain(|binding| {
        binding
            .path
            .first()
            .is_none_or(|domain| domain != "entries")
    });
    checkpoint
        .snapshot
        .transcript
        .collections
        .retain(|frontier| !frontier.domain.starts_with("transcript.entries."));
    Arc::make_mut(&mut checkpoint.content).retain(|binding| {
        binding
            .path
            .first()
            .is_none_or(|domain| domain != "transcript")
            || binding.path.get(1).is_none_or(|domain| domain != "entries")
    });
    loaded(checkpoint, "transcript.entries", 0, Some(0));
    if fits(checkpoint) {
        return Ok(true);
    }
    Err(super::types::ViewError::ObservationUnavailable {
        message: "finite authoritative checkpoint descriptors exceed the native checkpoint budget"
            .into(),
    })
}

pub(crate) fn fit_checkpoint(
    checkpoint: &mut ViewCheckpoint,
) -> Result<bool, super::types::ViewError> {
    fit_checkpoint_with_budget(checkpoint, None)
}

fn defer_pending_bodies(checkpoint: &mut ViewCheckpoint) {
    for interaction in &mut checkpoint.snapshot.pending_interactions {
        interaction.body = None;
        interaction.body_complete = false;
    }
    for index in 0..checkpoint.content.len() {
        let binding = &checkpoint.content[index];
        if !binding.deferred
            && binding
                .path
                .first()
                .is_some_and(|domain| domain == "pending_interactions")
            && binding.path.get(2).is_some_and(|field| field == "body")
        {
            Arc::make_mut(&mut checkpoint.content)[index].deferred = true;
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct CheckpointPage {
    /// Nested advancing domain frontiers represented by this exact page cut.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub collections: Vec<CollectionFrontier>,
    pub read_cut: ViewSources,
    pub domain: String,
    pub total: u64,
    pub items: Vec<CheckpointPageItem>,
    pub next_offset: Option<u64>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum CheckpointValueRepresentation {
    Utf8Text,
    CanonicalJsonV1,
}
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct CheckpointValueChunk {
    pub representation: CheckpointValueRepresentation,
    pub cut: ViewSources,
    pub domain: String,
    #[schemars(range(max = 9_007_199_254_740_991_u64))]
    pub item_offset: u64,
    pub path: Vec<String>,
    #[schemars(range(max = 9_007_199_254_740_991_u64))]
    pub offset: u64,
    pub bytes_base64: String,
    #[schemars(range(max = 9_007_199_254_740_991_u64))]
    pub next_offset: Option<u64>,
    #[schemars(range(max = 9_007_199_254_740_991_u64))]
    pub readable_end: u64,
}

pub(crate) fn page<T: Serialize + schemars::JsonSchema>(
    domain: &str,
    cut: ViewSources,
    items: &[T],
    offset: u64,
    limit: usize,
    identity: impl Fn(&T) -> String,
) -> Result<CheckpointPage, super::types::ViewError> {
    if limit == 0 || limit > CHECKPOINT_PAGE_ITEMS || offset > items.len() as u64 {
        return Err(super::types::ViewError::InvalidRequest {
            message: "invalid checkpoint page bounds".into(),
        });
    }
    let start = usize::try_from(offset).map_err(|_| super::types::ViewError::InvalidRequest {
        message: "invalid page offset".into(),
    })?;
    let mut page = Vec::new();
    let mut bytes = 0;
    for (index, item) in items[start..].iter().enumerate().take(limit) {
        let root = rustx_observation::structural_json::root::<T>();
        let encoded = bounded_item_bytes(
            &rustx_observation::structural_json::Encoded {
                value: item,
                schema: &root,
                root: &root,
            },
            CHECKPOINT_ITEM_BYTES,
        );
        let weight = encoded.as_ref().map_or(512, Vec::len);
        if bytes + weight > CHECKPOINT_TARGET_BYTES / 2 {
            break;
        }
        bytes += weight;
        let value = encoded.and_then(|bytes| serde_json::from_slice(&bytes).ok());
        page.push(CheckpointPageItem {
            body_complete: None,
            key: None,
            offset: (start + index) as u64,
            identity: identity(item),
            deferred: value.is_none(),
            value,
            content: Vec::new(),
        });
    }
    let next = offset + page.len() as u64;
    Ok(CheckpointPage {
        collections: Vec::new(),
        read_cut: cut,
        domain: domain.into(),
        total: items.len() as u64,
        items: page,
        next_offset: (next < items.len() as u64).then_some(next),
    })
}

pub(crate) fn message_metadata(
    store: &rustx_session::SessionReader,
    message: &rustx_transcript::message::types::MessageBlock,
) -> Vec<Arc<ContentRef>> {
    use rustx_observation::content::{ContentRepresentation as Rep, ContentSource};
    use rustx_transcript::message::types::{AssistantContentBlock, MessageBlock, UserContentBlock};
    let reps: Vec<_> = match message {
        MessageBlock::User(user) => user
            .content
            .iter()
            .take(CHECKPOINT_PAGE_ITEMS)
            .map(|block| match block {
                UserContentBlock::Text(_) => Rep::Utf8Text,
                _ => Rep::CanonicalJsonV1,
            })
            .collect(),
        MessageBlock::Assistant(assistant) => assistant
            .content
            .iter()
            .take(CHECKPOINT_PAGE_ITEMS)
            .map(|block| match block {
                AssistantContentBlock::Text(_)
                | AssistantContentBlock::Reasoning(_)
                | AssistantContentBlock::Refusal(_) => Rep::Utf8Text,
                _ => Rep::CanonicalJsonV1,
            })
            .collect(),
        MessageBlock::Tool(tool) => tool
            .result
            .content
            .iter()
            .take(CHECKPOINT_PAGE_ITEMS)
            .map(|block| match block {
                rustx_transcript::tools::types::ToolResultContent::Text(_) => Rep::Utf8Text,
                _ => Rep::CanonicalJsonV1,
            })
            .collect(),
    };
    reps.into_iter()
        .enumerate()
        .flat_map(|(index, representation)| {
            let source = ContentSource::CanonicalMessageBlock {
                component: rustx_observation::content::CanonicalContentComponent::Payload,
                locator: rustx_observation::content::CanonicalContentLocator::ByMessageId {
                    message_id: message.id().clone(),
                },
                block_index: rustx_transcript::message::types::ContentBlockIndex::new(
                    u32::try_from(index).expect("bounded block index"),
                ),
            };
            let mut references = Vec::new();
            let metadata_source = ContentSource::CanonicalMessageBlock {
                component: rustx_observation::content::CanonicalContentComponent::BlockMetadata,
                locator: rustx_observation::content::CanonicalContentLocator::ByMessageId {
                    message_id: message.id().clone(),
                },
                block_index: rustx_transcript::message::types::ContentBlockIndex::new(
                    u32::try_from(index).expect("bounded block index"),
                ),
            };
            if let Some(reference) = store
                .content_descriptor(&metadata_source, Rep::CanonicalJsonV1)
                .ok()
                .flatten()
            {
                references.push(Arc::new(reference));
            }
            if let Some(reference) = store
                .content_descriptor(&source, representation)
                .ok()
                .flatten()
            {
                references.push(Arc::new(reference));
            }
            if let Some(reference) = store
                .content_descriptor(&source, Rep::RawJsonUtf8)
                .ok()
                .flatten()
            {
                references.push(Arc::new(reference));
            }
            references
        })
        .collect()
}
pub(crate) fn observation_metadata(
    store: &rustx_session::SessionReader,
    observation: &crate::runtime::observation::ConversationObservation,
) -> Vec<Arc<ContentRef>> {
    use crate::runtime::observation::ConversationObservation as Observation;
    #[cfg(not(test))]
    let _ = store;
    observation
        .facts()
        .flat_map(|fact| match fact {
            Observation::CanonicalCommitted { batch, .. } => batch
                .head
                .iter()
                .flat_map(|header| &header.content)
                .map(|binding| Arc::clone(&binding.content_ref))
                .collect::<Vec<_>>(),
            #[cfg(test)]
            Observation::Committed { block, .. } => message_metadata(store, block),
            _ => Vec::new(),
        })
        .take(CHECKPOINT_PAGE_ITEMS * CHECKPOINT_PAGE_ITEMS)
        .collect()
}

#[cfg(test)]
mod prepared_capability_tests;

#[cfg(test)]
mod budget_tests {
    use super::*;
    use crate::observation::interaction::interaction_request_header;

    fn aggregate_texts(checkpoint: &mut ViewCheckpoint) -> Vec<&mut String> {
        let mut result = Vec::new();
        for header in &mut checkpoint.snapshot.pending_interactions {
            let rustx_events::runtime::interaction::InteractionKind::Review { review, .. } =
                &mut header.body.as_mut().unwrap().kind
            else {
                panic!("native review fixture");
            };
            result.push(&mut review.questionnaire.questions[0].question);
        }
        for message in &mut checkpoint.snapshot.messages {
            let rustx_transcript::message::types::MessageBlock::Assistant(message) = message else {
                panic!("native assistant fixture");
            };
            let rustx_transcript::message::types::AssistantContentBlock::Text(text) =
                &mut message.content[0]
            else {
                panic!("native assistant text");
            };
            result.push(&mut text.text);
        }
        result
    }

    #[test]
    fn checkpoint_proof_matches_structural_eviction_and_bytes_at_the_aggregate_limit() {
        let limit = CHECKPOINT_TARGET_BYTES - CHECKPOINT_ITEM_BYTES;
        let schema = rustx_observation::structural_json::root::<ViewCheckpoint>();
        let encode = |checkpoint: &ViewCheckpoint| {
            bounded_bytes(
                &rustx_observation::structural_json::Encoded {
                    value: checkpoint,
                    schema: &schema,
                    root: &schema,
                },
                2 * CHECKPOINT_TARGET_BYTES,
            )
            .unwrap()
        };
        for wide in [false, true] {
            for delta in [-1_isize, 0, 1] {
                let mut original = aggregate_checkpoint();
                for text in aggregate_texts(&mut original) {
                    text.clear();
                }
                if wide {
                    original.read_cut.through = u64::MAX;
                    original.cursor = ViewCursor::new(u64::MAX);
                    original
                        .read_cut
                        .domain_revisions
                        .insert("wide".into(), u64::MAX);
                    Arc::make_mut(&mut original.collections)[0].total = u64::MAX;
                }
                let empty_budget = rustx_observation::preflight::required_budget(
                    &rustx_observation::structural_json::Encoded {
                        value: &original,
                        schema: &schema,
                        root: &schema,
                    },
                    usize::MAX,
                )
                .unwrap();
                let target = limit.checked_add_signed(delta).unwrap();
                let remaining = target.checked_sub(empty_budget).unwrap();
                let mut texts = aggregate_texts(&mut original);
                let count = texts.len();
                for (index, text) in texts.iter_mut().enumerate() {
                    **text = "x".repeat(remaining / count + usize::from(index < remaining % count));
                }
                drop(texts);
                for header in &original.snapshot.pending_interactions {
                    assert!(bounded_bytes(header, CHECKPOINT_ITEM_BYTES).is_some());
                }
                let mut expected = original.clone();
                let mut actual = original;
                let legacy = rustx_observation::preflight::with_structural_admission_only(|| {
                    fit_checkpoint(&mut expected)
                });
                let candidate = fit_checkpoint(&mut actual);
                assert_eq!(legacy.unwrap(), delta > 0);
                assert_eq!(candidate.unwrap(), delta > 0);
                assert_eq!(actual, expected, "wide={wide}, delta={delta}");
                assert_eq!(encode(&actual), encode(&expected));
                if wide {
                    assert!(
                        String::from_utf8(encode(&actual))
                            .unwrap()
                            .contains("\"18446744073709551615\"")
                    );
                }
            }
        }
        let mut expected = aggregate_checkpoint();
        expected
            .read_cut
            .domain_revisions
            .insert("x".repeat(CHECKPOINT_TARGET_BYTES).into(), 1);
        let mut actual = expected.clone();
        let legacy = rustx_observation::preflight::with_structural_admission_only(|| {
            fit_checkpoint(&mut expected)
        });
        let candidate = fit_checkpoint(&mut actual);
        assert_eq!(legacy.unwrap_err(), candidate.unwrap_err());
        assert_eq!(actual, expected);
        assert_eq!(encode(&actual), encode(&expected));
    }

    fn aggregate_checkpoint() -> ViewCheckpoint {
        let mut checkpoint = super::super::projection::LiveProjection::new(
            crate::runtime::identity::ConversationId::new(
                "conv_77621431-ad5b-7155-9eca-9f21014c0bc9",
            ),
            Vec::new(),
            serde_json::from_value::<crate::observation::capability_source::CapabilityView>(
                serde_json::json!({"revision":1}),
            )
            .unwrap(),
            None,
        )
        .checkpoint_candidate()
        .unwrap();
        let mut request: rustx_events::runtime::interaction::InteractionRequest =
            serde_json::from_str(include_str!(
                "../../tests/fixtures/session-view/review-v21.json"
            ))
            .unwrap();
        let rustx_events::runtime::interaction::InteractionKind::Review { review, .. } =
            &mut request.kind
        else {
            panic!("native review fixture");
        };
        review.questionnaire.questions[0].question = "🙂".repeat(3_500);
        for ordinal in 0..CHECKPOINT_PAGE_ITEMS {
            request.id = crate::runtime::identity::InteractionId::new(format!("review-{ordinal}"));
            let mut header = interaction_request_header(
                &request,
                rustx_events::runtime::interaction::InteractionSource::Primary,
            );
            header.source_offset = ordinal as u64;
            header.body = Some(request.clone());
            header.body_complete = true;
            assert!(
                bounded_bytes(&header, CHECKPOINT_ITEM_BYTES).is_some(),
                "individual header has {} actual JSON bytes",
                serde_json::to_vec(&header).unwrap().len()
            );
            checkpoint.snapshot.pending_interactions.push(header);
            checkpoint.snapshot.messages.push(
                rustx_transcript::message::types::MessageBlock::Assistant(
                    rustx_transcript::message::types::AssistantMessageBlock {
                        aborted: false,
                        id: crate::runtime::identity::MessageId::new(format!("message-{ordinal}")),
                        content: vec![
                            rustx_transcript::message::types::AssistantContentBlock::Text(
                                rustx_transcript::message::content::TextBlock {
                                    text: "y".repeat(14_000),
                                },
                            ),
                        ],
                    },
                ),
            );
        }
        Arc::make_mut(&mut checkpoint.collections).push(
            CollectionFrontier {
                domain: "pending_interactions".into(),
                revision: 0,
                total: 32,
                loaded: 32,
                next_offset: None,
            }
            .into(),
        );
        checkpoint
    }

    #[test]
    fn t14_t15_aggregate_budget_defers_bodies_without_losing_actionable_headers_or_cut() {
        let mut checkpoint = aggregate_checkpoint();
        let before = checkpoint.read_cut.clone();
        let identities: Vec<_> = checkpoint
            .snapshot
            .pending_interactions
            .iter()
            .map(|row| {
                (
                    row.interaction.clone(),
                    row.source_offset,
                    row.workflow_node.clone(),
                    row.workflow_node_deferred,
                    row.workflow_node_path.clone(),
                )
            })
            .collect();
        assert!(
            fit_checkpoint(&mut checkpoint).unwrap(),
            "aggregate bytes require one explicit cache replacement"
        );
        assert_eq!(checkpoint.read_cut, before);
        assert_eq!(
            checkpoint
                .snapshot
                .pending_interactions
                .iter()
                .map(|row| (
                    row.interaction.clone(),
                    row.source_offset,
                    row.workflow_node.clone(),
                    row.workflow_node_deferred,
                    row.workflow_node_path.clone()
                ))
                .collect::<Vec<_>>(),
            identities
        );
        assert!(
            checkpoint
                .snapshot
                .pending_interactions
                .iter()
                .all(|row| row.body.is_none() && !row.body_complete)
        );
        assert_eq!(
            checkpoint.snapshot.messages.len(),
            32,
            "canonical loaded bodies fit after deferring request bodies"
        );
        assert!(
            !checkpoint
                .collections
                .iter()
                .any(|frontier| frontier.domain.starts_with("pending_interactions."))
        );
        let schema = rustx_observation::structural_json::root::<ViewCheckpoint>();
        assert!(
            bounded_bytes(
                &rustx_observation::structural_json::Encoded {
                    value: &checkpoint,
                    schema: &schema,
                    root: &schema
                },
                CHECKPOINT_TARGET_BYTES - CHECKPOINT_ITEM_BYTES
            )
            .is_some()
        );
        assert!(
            !fit_checkpoint(&mut checkpoint).unwrap(),
            "the same bounded cut does not resync again"
        );
    }
}

#[cfg(test)]
mod prepared_trace_tests;

pub(crate) mod metadata_fragment;

#[cfg(test)]
mod structural_length_tests;

#[cfg(test)]
mod native_length_tests;

#[cfg(test)]
mod incremental_capture_tests;

#[cfg(test)]
mod live_capture_tests;

#[cfg(test)]
mod metadata_fragment_tests;

pub use crate::observation::metadata::{MetadataFragment, ReadCutMap};
