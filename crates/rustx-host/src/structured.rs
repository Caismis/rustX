//! Frozen prepared-output payloads shared with the model crate.

use rustx_identity::CompactionOperationId;

struct CompactionFallbackOwner;

pub fn authorize_prompt_fallback(
    request: &mut rustx_model::types::ModelRequest,
    operation_id: CompactionOperationId,
) {
    request.authorize_prompt_fallback::<CompactionFallbackOwner>(operation_id);
}

pub(crate) fn has_prompt_fallback_authorization(
    request: &rustx_model::types::ModelRequest,
    operation_id: &CompactionOperationId,
) -> bool {
    request.has_prompt_fallback_authorization::<CompactionFallbackOwner>(operation_id)
}

#[cfg(test)]
#[path = "structured_tests.rs"]
mod tests;
