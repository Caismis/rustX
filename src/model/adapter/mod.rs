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

pub mod anthropic;
pub use rustx_types::model::adapter::block_index;
pub(crate) mod cache;
pub(crate) mod correlation;
pub mod openai;
#[cfg(feature = "issue-387-profile")]
#[cfg(feature = "issue-387-profile")]
pub(crate) use rustx_types::model::adapter::profile;
pub(crate) mod proposal;
pub(crate) use rustx_types::model::adapter::retry;
pub mod structured;
pub mod traits;
pub(crate) use rustx_types::model::adapter::transport;
pub mod validation;

pub use rustx_types::model::adapter::{
    ModelStream, ModelStreamItem, ModelStreamProgress, model_stream_of_failure,
};
pub use traits::ModelAdapter;

pub(crate) use rustx_types::model::adapter::response_budget;

#[cfg(test)]
fn nested_questionnaire_schema() -> serde_json::Value {
    serde_json::json!({
        "type": "object",
        "additionalProperties": false,
        "required": ["questions"],
        "properties": {
            "questions": {
                "type": "array",
                "minItems": 1,
                "maxItems": 4,
                "items": {
                    "type": "object",
                    "additionalProperties": false,
                    "required": ["question", "header", "options"],
                    "properties": {
                        "question": {"type": "string", "maxLength": 4096},
                        "header": {"type": "string", "maxLength": 16},
                        "options": {
                            "type": "array",
                            "minItems": 2,
                            "maxItems": 4,
                            "items": {
                                "type": "object",
                                "additionalProperties": false,
                                "required": ["label", "description"],
                                "properties": {
                                    "label": {"type": "string", "maxLength": 60},
                                    "description": {"type": "string", "maxLength": 1024},
                                    "preview": {"type": "string", "maxLength": 8192}
                                }
                            }
                        },
                        "multi_select": {"type": "boolean"}
                    }
                }
            }
        }
    })
}
