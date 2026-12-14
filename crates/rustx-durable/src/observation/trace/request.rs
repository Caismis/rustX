//! Finite canonical-message shaping for the native request read index.
use super::bounds::{TraceText, identity_fits};
use super::content::{InputProjection, user_source_label};
use crate::observation::trace::{TraceMessageRole, TraceRequestMessage};
use rustx_types::message::types::MessageBlock;
use rustx_types::model::input::ModelInputMessage;
use rustx_types::model::types::ModelProtocol;

/// The provider-neutral protocol label of one historical invocation.
#[must_use]
pub const fn protocol_label(protocol: ModelProtocol) -> &'static str {
    match protocol {
        ModelProtocol::OpenAiChatCompletions => "openai_chat_completions",
        ModelProtocol::OpenAiResponses => "openai_responses",
        ModelProtocol::AnthropicMessages => "anthropic_messages",
    }
}
fn provenance_prefix<
    T: Clone + serde::Serialize + schemars::JsonSchema + serde::de::DeserializeOwned,
>(
    references: &rustx_types::model::projected::SourceRefs<T>,
    remaining: &mut usize,
) -> Vec<T> {
    references
        .try_iter()
        .take(64)
        .map_while(Result::ok)
        .take_while(|reference| {
            let Some(bytes) = crate::observation::bounded::bounded_bytes(reference, *remaining)
            else {
                return false;
            };
            *remaining -= bytes.len();
            true
        })
        .collect()
}
pub fn bind_original_provenance(
    message: &mut TraceRequestMessage,
    header: &crate::observation::MessageHeader,
) -> Result<(), crate::ConversationStoreError> {
    use crate::observation::content::{
        CanonicalContentComponent, CanonicalContentLocator, ContentSource,
    };
    use crate::observation::trace::TraceInputProvenance;
    let TraceInputProvenance::Original {
        source,
        locator,
        message_id_source,
        ..
    } = &mut message.provenance
    else {
        return Ok(());
    };
    let position = header.ledger_position.ok_or_else(|| {
        crate::ConversationStoreError::Storage(
            "canonical provenance has no native Ledger position".into(),
        )
    })?;
    *locator = Some(CanonicalContentLocator::ByLedgerPosition { position });
    if source.is_none() {
        let original = header
            .content
            .iter()
            .find(|binding| {
                matches!(
                    binding.content_ref.source,
                    ContentSource::CanonicalMessageBlock {
                        component: CanonicalContentComponent::MessageMetadata,
                        ..
                    }
                )
            })
            .ok_or_else(|| {
                crate::ConversationStoreError::Storage(
                    "canonical provenance identity metadata unavailable".into(),
                )
            })?;
        *message_id_source = Some(Box::new(crate::observation::cut::ContentBinding {
            path: vec!["provenance".into(), "source".into(), "message_id".into()],
            source_path: Some(vec!["id".into()]),
            content_ref: original.content_ref.clone(),
            deferred: true,
        }));
    }
    Ok(())
}
fn original_provenance(
    reference: &rustx_types::model::projected::CanonicalMessageRef,
) -> crate::observation::trace::TraceInputProvenance {
    let inline = identity_fits(reference.message_id.as_str());
    crate::observation::trace::TraceInputProvenance::Original {
        conversation_id: reference.conversation_id.clone(),
        content_digest: reference.content_digest.clone(),
        locator: inline.then(|| {
            crate::observation::content::CanonicalContentLocator::ByMessageId {
                message_id: reference.message_id.clone(),
            }
        }),
        source: inline.then(|| reference.clone()),
        message_id_source: None,
    }
}
fn input_provenance(
    message: &ModelInputMessage,
    scope: &rustx_types::runtime::identity::ConversationId,
) -> crate::observation::trace::TraceInputProvenance {
    use crate::observation::trace::TraceInputProvenance;
    match message {
        ModelInputMessage::Canonical(message) => original_provenance(
            &rustx_types::model::projected::CanonicalMessageRef::of(scope, message),
        ),
        ModelInputMessage::Derived(derived) => {
            let mut remaining = 4096;
            let sources = provenance_prefix(&derived.sources, &mut remaining);
            let checkpoint_sources = provenance_prefix(&derived.checkpoint_sources, &mut remaining);
            TraceInputProvenance::Derived {
                truncated: sources.len() < derived.sources.len()
                    || checkpoint_sources.len() < derived.checkpoint_sources.len()
                    || derived.transformations.len() > 16,
                sources,
                checkpoint_sources,
                transformations: derived.transformations.iter().take(16).copied().collect(),
            }
        }
        ModelInputMessage::RequestOnly(_) => TraceInputProvenance::RequestOnly,
    }
}
#[must_use]
pub fn request_message(
    message: &ModelInputMessage,
    scope: &rustx_types::runtime::identity::ConversationId,
) -> TraceRequestMessage {
    request_message_with_original(message, scope, None)
}

#[must_use]
pub fn request_message_with_original(
    message: &ModelInputMessage,
    scope: &rustx_types::runtime::identity::ConversationId,
    original: Option<&rustx_types::model::projected::CanonicalMessageRef>,
) -> TraceRequestMessage {
    project_message(message, scope, original, None)
}

pub(crate) fn project_message(
    message: &ModelInputMessage,
    scope: &rustx_types::runtime::identity::ConversationId,
    original: Option<&rustx_types::model::projected::CanonicalMessageRef>,
    images: Option<&rustx_types::model::images::ResolvedImages>,
) -> TraceRequestMessage {
    use rustx_types::model::projected::{
        ModelMessageView, ProjectedMessage, ProjectedUserKind, SemanticTransformation,
    };
    let provenance = match (message, original) {
        (ModelInputMessage::Canonical(_), Some(reference)) => original_provenance(reference),
        _ => input_provenance(message, scope),
    };
    let source = match message {
        ModelInputMessage::Canonical(MessageBlock::User(user)) => {
            Some(user_source_label(&user.source).into())
        }
        ModelInputMessage::Derived(derived) => Some(format!(
            "derived:{:?}",
            derived.transformations.iter().take(16).collect::<Vec<_>>()
        )),
        _ => None,
    };
    let compaction_summary = matches!(message, ModelInputMessage::Derived(derived) if matches!(derived.message, ProjectedMessage::User {kind: ProjectedUserKind::CompactionContext, ..}) && derived.transformations.contains(&SemanticTransformation::Summary));
    let projection = InputProjection { images };
    let mut input_unavailable = false;
    let (role, (blocks, truncated)) = match message.view() {
        ModelMessageView::User(content) => (TraceMessageRole::User, projection.user(content)),
        ModelMessageView::Assistant(content) => {
            (TraceMessageRole::Assistant, projection.assistant(content))
        }
        ModelMessageView::Tool(call_id, result) => {
            let tool_id = match message {
                ModelInputMessage::Canonical(MessageBlock::Tool(tool)) => &tool.tool_id,
                ModelInputMessage::Derived(derived) => match &derived.message {
                    ProjectedMessage::Tool { tool_id, .. } => tool_id,
                    _ => unreachable!("derived tool view"),
                },
                _ => unreachable!("tool view"),
            };
            let (blocks, truncated, unavailable) = projection.tool(call_id, tool_id, result);
            input_unavailable = unavailable;
            (TraceMessageRole::Tool, (blocks, truncated))
        }
        ModelMessageView::RequestOnly(context) => {
            let rendered = context.render();
            let text = if images.is_some() {
                TraceText {
                    text: rendered,
                    truncated: false,
                }
            } else {
                TraceText::detail(&rendered)
            };
            let role = if context.is_assistant() {
                TraceMessageRole::Assistant
            } else {
                TraceMessageRole::User
            };
            (role, (vec![super::TraceContentBlock::Text { text }], false))
        }
    };
    let message_id = message
        .canonical_id()
        .filter(|id| identity_fits(id.as_str()))
        .cloned();
    let truncated = truncated
        || message.canonical_id().is_some() && message_id.is_none()
        || matches!(
            provenance,
            super::TraceInputProvenance::Derived {
                truncated: true,
                ..
            }
        );
    TraceRequestMessage {
        compaction_summary,
        input_unavailable,
        request_occurrence: None,
        provenance,
        provenance_source: None,
        role,
        message_id,
        source,
        blocks,
        truncated,
    }
}
