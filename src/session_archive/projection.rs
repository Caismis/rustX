//! Versioned stream projections for native types with mixed historical/private ownership.
use crate::model::snapshot::RequestSnapshot;
use serde::Serialize;
use serde_json::{Value, json};

/// Explicit schema: new durable fields cannot silently become archive fields.
#[derive(Serialize)]
struct ArchiveRequestSnapshotV5<'a> {
    exact_reconstruction: bool,
    missing_input_components: [&'static str; 3],
    semantic_input_fingerprint: &'a str,
    request_id: &'a crate::runtime::identity::RequestId,
    identity: &'a crate::model::snapshot::RequestIdentity,
    provisional_message_id: &'a crate::runtime::identity::MessageId,
    canonical_frontier: &'a crate::context::resources::LedgerFrontier,
    effective_system_prompt: &'a String,
    system_sections: &'a Vec<crate::context::assembly::AcceptedSystemSection>,
    context_window_tokens: &'a u64,
    profile: &'a Option<crate::model::catalog::ModelProfileId>,
    tool_definitions: &'a Vec<crate::tools::types::ModelToolDefinition>,
    capability_revision: &'a crate::runtime::identity::CapabilityRevision,
    context_generation: &'a crate::context::assembly::ContextGeneration,
    request_context_ids: &'a Vec<crate::runtime::identity::MessageId>,
    unresolved_output_carryover_source: &'a Option<crate::runtime::identity::PublicationStreamId>,
    unresolved_output_carryover: &'a Option<crate::model::input::RenderedUnresolvedOutputCarryover>,
    unresolved_output_carryover_anchor: &'a Option<crate::model::input::RequestOnlyInsertionAnchor>,
    contributions: &'a [crate::model::snapshot::ContributionStart],
    invocation: ArchiveInvocationV1<'a>,
}
#[derive(Serialize)]
struct ArchiveInvocationV1<'a> {
    model: &'a str,
    protocol: crate::model::types::ModelProtocol,
    max_output_tokens: u32,
    request_options: std::collections::BTreeMap<&'a str, &'a Value>,
    omitted_option_count: usize,
}
pub(super) fn request(snapshot: &RequestSnapshot) -> Value {
    let invocation = &snapshot.invocation;
    let request_options: std::collections::BTreeMap<_, _> = invocation
        .request_params
        .iter()
        .filter(|(name, _)| {
            crate::model::inspection::REQUEST_OPTION_ALLOWLIST.contains(&name.as_str())
        })
        .map(|(name, value)| (name.as_str(), value))
        .collect();
    json!(ArchiveRequestSnapshotV5 {
        exact_reconstruction: false,
        missing_input_components: [
            "complete_model_invocation",
            "frozen_typed_input_and_image_bytes",
            "provider_native_replay_state"
        ],
        semantic_input_fingerprint: &snapshot.semantic_input_fingerprint,
        request_id: &snapshot.request_id,
        identity: &snapshot.identity,
        provisional_message_id: &snapshot.provisional_message_id,
        canonical_frontier: &snapshot.canonical_frontier,
        effective_system_prompt: &snapshot.effective_system_prompt,
        system_sections: &snapshot.system_sections,
        context_window_tokens: &snapshot.context_window_tokens,
        profile: &snapshot.profile,
        tool_definitions: &snapshot.tool_definitions,
        capability_revision: &snapshot.capability_revision,
        context_generation: &snapshot.context_generation,
        request_context_ids: &snapshot.request_context_ids,
        unresolved_output_carryover_source: &snapshot.unresolved_output_carryover_source,
        unresolved_output_carryover: &snapshot.unresolved_output_carryover,
        unresolved_output_carryover_anchor: &snapshot.unresolved_output_carryover_anchor,
        contributions: &snapshot.contributions,
        invocation: ArchiveInvocationV1 {
            model: &invocation.model,
            protocol: invocation.protocol,
            max_output_tokens: invocation.max_output_tokens,
            omitted_option_count: invocation.request_params.len() - request_options.len(),
            request_options,
        },
    })
}

pub(super) fn message(message: &crate::message::types::MessageBlock) -> Value {
    use crate::message::types::{AssistantContentBlock, MessageBlock};
    match message {
        MessageBlock::User(_) | MessageBlock::Tool(_) => json!(message),
        MessageBlock::Assistant(assistant) => json!({
            "role": "assistant", "id": assistant.id,
            "content": assistant.content.iter().map(|block| match block {
                AssistantContentBlock::Reasoning(reasoning) => json!({"type":"reasoning", "text":reasoning.text}),
                AssistantContentBlock::Text(_) | AssistantContentBlock::Refusal(_) |
                AssistantContentBlock::ToolCall(_) | AssistantContentBlock::Image(_) => json!(block),
            }).collect::<Vec<_>>()
        }),
    }
}

/// Export inspection bytes and scoped provenance without claiming exact native replay.
/// No destination execution or canonical identities are invented for Derived messages.
pub(super) fn checkpoint(
    checkpoint: &crate::durable::projection::ProjectionCheckpoint,
) -> std::io::Result<Value> {
    use crate::context::checkpoint::CheckpointMessage;
    use crate::message::types::AssistantContentBlock;
    use crate::model::projected::ProjectedMessage;
    let items=checkpoint.candidate.items.iter().map(|item| {
        let item = item.map_err(std::io::Error::other)?;
        let message=match &item.message {
            CheckpointMessage::Original(reference)=>json!({"type":"original","reference":reference}),
            CheckpointMessage::Derived(derived)=>{
                let body=match &derived.message {
                    ProjectedMessage::Assistant {content}=>json!({"role":"assistant","content":content.iter().map(|block|match block {
                        AssistantContentBlock::Reasoning(reasoning)=>json!({"type":"reasoning","text":reasoning.text,"native_replay_unavailable":true}),
                        AssistantContentBlock::Text(_) | AssistantContentBlock::ToolCall(_) | AssistantContentBlock::Refusal(_) | AssistantContentBlock::Image(_)=>json!(block),
                    }).collect::<Vec<_>>()}),
                    ProjectedMessage::User {..} | ProjectedMessage::Tool {..}=>json!(derived.message),
                };
                json!({"type":"derived","body":body,"sources":derived.sources,"checkpoint_sources":derived.checkpoint_sources,"transformations":derived.transformations})
            }
        };
        Ok(json!({"message":message,"call_sources":item.call_sources,"result_call":item.result_call}))
    }).collect::<std::io::Result<Vec<_>>>()?;
    Ok(
        json!({"exact_reconstruction":false,"missing_input_components":["provider_native_replay_state"],
        "checkpoint_id":checkpoint.candidate.checkpoint_id,"candidate_fingerprint":checkpoint.fingerprint,
        "expected_head":checkpoint.candidate.expected_head,"read_cut":checkpoint.candidate.read_cut,
        "base_frontier":checkpoint.candidate.base_frontier,"items":items,
        "summary_metadata":checkpoint.candidate.summary_metadata,
        "summary_generation":checkpoint.candidate.summary_generation,
        "activation":checkpoint.activation,"occupancy":checkpoint.occupancy}),
    )
}
