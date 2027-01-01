use crate::model::snapshot::RequestSnapshot;
use serde::Serialize;
use serde_json::{Value, json};

#[derive(Serialize)]
struct ArchiveRequestSnapshotV5<'a> {
    exact_reconstruction: bool,
    missing_input_components: [&'static str; 3],
    semantic_input_fingerprint: &'a str,
    request_id: &'a crate::runtime::identity::RequestId,
    identity: &'a rustx_model::snapshot::RequestIdentity,
    provisional_message_id: &'a crate::runtime::identity::MessageId,
    canonical_frontier: &'a rustx_model::context::resources::LedgerFrontier,
    effective_system_prompt: &'a String,
    system_sections: &'a Vec<rustx_transcript::context::assembly::AcceptedSystemSection>,
    context_window_tokens: &'a u64,
    profile: &'a Option<rustx_declarations::model::catalog::ModelProfileId>,
    tool_definitions: &'a Vec<rustx_transcript::tools::types::ModelToolDefinition>,
    capability_revision: &'a crate::runtime::identity::CapabilityRevision,
    context_generation: &'a rustx_transcript::context::assembly::ContextGeneration,
    request_context_ids: &'a Vec<crate::runtime::identity::MessageId>,
    unresolved_output_carryover_source: &'a Option<crate::runtime::identity::PublicationStreamId>,
    unresolved_output_carryover: &'a Option<rustx_model::input::RenderedUnresolvedOutputCarryover>,
    unresolved_output_carryover_anchor: &'a Option<rustx_model::input::RequestOnlyInsertionAnchor>,
    contributions: &'a [rustx_model::context::contribution::ContributionStart],
    invocation: ArchiveInvocationV1<'a>,
}
#[derive(Serialize)]
struct ArchiveInvocationV1<'a> {
    model: &'a str,
    protocol: rustx_declarations::model::protocol::ModelProtocol,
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
            rustx_model::inspection::REQUEST_OPTION_ALLOWLIST.contains(&name.as_str())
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

pub(super) fn message(message: &rustx_transcript::message::types::MessageBlock) -> Value {
    use rustx_transcript::message::types::{AssistantContentBlock, MessageBlock};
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

pub(super) fn checkpoint(
    checkpoint: &rustx_session::projection::ProjectionCheckpoint,
) -> std::io::Result<Value> {
    use rustx_model::context::checkpoint::CheckpointMessage;
    use rustx_model::projected::ProjectedMessage;
    use rustx_transcript::message::types::AssistantContentBlock;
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
