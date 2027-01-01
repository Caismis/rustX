use rustx_transcript::runtime::continuation::ProviderContinuationState;
use serde::{Deserialize, Serialize};
/// A continuation belongs to an actual accepted output, never a last-Assistant heuristic.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AcceptedOutputContinuationSource {
    pub request_id: rustx_identity::RequestId,
    pub assistant: crate::projected::CanonicalMessageRef,
    /// Ordered provider-neutral input of the request that produced this output.
    pub covered_input_fingerprint: String,
    /// Exact accepted output semantic content, even when projected without canonical identity.
    pub accepted_output_fingerprint: String,
    pub native_state: ProviderContinuationState,
}

impl AcceptedOutputContinuationSource {
    /// Capture the committed Assistant output after canonical acceptance.
    /// # Errors
    /// A non-Assistant is never a continuation source.
    pub fn from_accepted_output(
        request_id: rustx_identity::RequestId,
        conversation: &rustx_identity::ConversationId,
        covered_input_fingerprint: String,
        output: &rustx_transcript::message::types::MessageBlock,
    ) -> Result<Self, String> {
        let rustx_transcript::message::types::MessageBlock::Assistant(assistant) = output else {
            return Err("continuation source is not accepted Assistant output".into());
        };
        let native_state = assistant
            .content
            .iter()
            .rev()
            .find_map(|block| {
                if let rustx_transcript::message::types::AssistantContentBlock::Reasoning(
                    reasoning,
                ) = block
                {
                    reasoning.provider_state.as_ref()
                } else {
                    None
                }
            })
            .ok_or("accepted Assistant output has no native continuation unit")?
            .clone();
        Ok(Self {
            request_id,
            native_state,
            assistant: crate::projected::CanonicalMessageRef::of(conversation, output),
            covered_input_fingerprint,
            accepted_output_fingerprint: crate::types::semantic_view_fingerprint(
                &crate::projected::ModelMessageView::from(output),
            ),
        })
    }
}
