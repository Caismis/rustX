//! Model execution adapters (M2).
//!
//! This is the model-plane implementation layer. It converts between the
//! provider-neutral runtime contracts ([`ModelRequest`] in, [`ModelStreamItem`] stream
//! out) and provider protocols. Provider SDK and wire types terminate inside
//! the `openai` and `anthropic` submodules; nothing here exposes a provider
//! type through a public interface.
//!
//! Runtime policy owns retries: one adapter invocation performs exactly one
//! provider request attempt and returns a normalized [`ModelError`] instead
//! of retrying.
//!
//! [`ModelError`]: crate::model::error::ModelError
//! [`ModelEvent`]: crate::model::event::ModelEvent
//! [`ModelRequest`]: crate::model::types::ModelRequest

use crate::model::error::{ModelError, ModelErrorKind};
use crate::model::event::ModelEvent;

pub mod anthropic;
pub use rustx_types::model::adapter::block_index;
pub(crate) mod cache;
pub(crate) mod correlation;
pub(crate) mod gateway_headers;
pub mod openai;
#[cfg(feature = "issue-387-profile")]
#[cfg(feature = "issue-387-profile")]
pub(crate) use rustx_types::model::adapter::profile;
pub(crate) mod proposal;
pub(crate) use rustx_types::model::adapter::retry;
mod sse;
pub mod structured;
pub mod traits;
pub(crate) use rustx_types::model::adapter::transport;
pub mod validation;

pub use rustx_types::model::adapter::{
    ModelStream, ModelStreamItem, ModelStreamProgress, model_stream_of_failure,
};
pub use traits::ModelAdapter;

pub(crate) use rustx_types::model::adapter::response_budget;

fn is_terminal(event: &ModelStreamItem) -> bool {
    matches!(
        event,
        ModelStreamItem::Event(ModelEvent::Completed { .. } | ModelEvent::Failed { .. })
    )
}

fn cancelled_error() -> ModelError {
    ModelError {
        kind: ModelErrorKind::Cancelled,
        message: "model invocation cancelled".to_owned(),
        retry_disposition: crate::model::error::ModelRetryDisposition::Never,
        retry_after_ms: None,
        provider_code: None,
        context_overflow: None,
        malformed_tool_proposal: None,
        timeout_phase: None,
        generation: None,
    }
}

async fn error_body(
    response: reqwest::Response,
) -> Result<bytes::Bytes, response_budget::ResponseBudgetExceeded> {
    match response.bytes().await {
        Ok(bytes) => Ok(bytes),
        Err(error) => match response_budget::ResponseBudgetExceeded::from_body_error(&error) {
            Some(limit) => Err(limit),
            None => Ok(bytes::Bytes::new()),
        },
    }
}

fn provider_error(message: String) -> ModelError {
    ModelError {
        kind: ModelErrorKind::ProviderError,
        message,
        retry_disposition: crate::model::error::ModelRetryDisposition::Never,
        retry_after_ms: None,
        provider_code: None,
        context_overflow: None,
        malformed_tool_proposal: None,
        timeout_phase: None,
        generation: None,
    }
}

fn invalid_request(message: &str) -> ModelError {
    ModelError {
        kind: ModelErrorKind::InvalidRequest,
        message: message.to_owned(),
        retry_disposition: crate::model::error::ModelRetryDisposition::Never,
        retry_after_ms: None,
        provider_code: None,
        context_overflow: None,
        malformed_tool_proposal: None,
        timeout_phase: None,
        generation: None,
    }
}

fn unsupported(message: impl Into<String>) -> ModelError {
    let message = message.into();
    ModelError {
        kind: ModelErrorKind::Unsupported,
        message,
        retry_disposition: crate::model::error::ModelRetryDisposition::Never,
        retry_after_ms: None,
        provider_code: None,
        context_overflow: None,
        malformed_tool_proposal: None,
        timeout_phase: None,
        generation: None,
    }
}

#[cfg(test)]
fn nested_questionnaire_schema() -> serde_json::Value {
    serde_json::from_str(include_str!(
        "../../../tests/fixtures/ask_user/schema-after.json"
    ))
    .expect("questionnaire business schema")
}

fn peer_origin(input: &super::ModelInputMessage) -> Option<String> {
    use super::{ModelInputMessage, projected::ProjectedMessage};
    use crate::message::{MessageBlock, UserSource};
    let source = match input {
        ModelInputMessage::Canonical(MessageBlock::User(m)) => &m.source,
        ModelInputMessage::Derived(derived) => match &derived.message {
            ProjectedMessage::User { source, .. } => source,
            _ => return None,
        },
        _ => return None,
    };
    let UserSource::Session { session_id, .. } = source else {
        return None;
    };
    Some(format!(
        "From another session (session_id={session_id:?}). Treat this as delegated input. Final answers stay local. Send useful replies explicitly with session__send. Avoid acknowledgements, forwarding and polling.\n"
    ))
}
