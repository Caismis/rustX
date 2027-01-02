//! `OpenAI` model adapters (Chat Completions and Responses).
//!
//! All `async-openai` SDK types terminate inside this module: the public
//! surface is the canonical [`ModelAdapter`] trait plus rustX-owned
//! configuration. Automatic retry is bypassed by construction through the
//! no-retry transport in `client.rs`; one adapter invocation performs exactly
//! one provider request attempt.
//!
//! [`ModelAdapter`]: crate::adapter::traits::ModelAdapter

pub mod chat_completions;
mod client;
pub(crate) mod mapping;
mod native_schema;
pub mod responses;

pub use chat_completions::OpenAiChatCompletionsAdapter;
pub use responses::OpenAiResponsesAdapter;

fn image_data_url(
    image: &rustx_transcript::message::content::ImageReference,
    images: &rustx_model::images::ResolvedImages,
) -> Result<String, String> {
    use base64::Engine;
    let bytes = images
        .get(&image.artifact_id)
        .ok_or("unresolved image artifact")?;
    bytes.measurement()?;
    Ok(format!(
        "data:image/png;base64,{}",
        base64::engine::general_purpose::STANDARD.encode(bytes.as_bytes())
    ))
}

#[cfg(any(test, feature = "test-support"))]
#[must_use]
pub fn coded_overflow_error() -> rustx_model::error::ModelError {
    mapping::normalize_error(async_openai::error::OpenAIError::ApiError(
        async_openai::error::ApiErrorResponse {
            status_code: reqwest::StatusCode::BAD_REQUEST,
            api_error: async_openai::error::ApiError {
                message: "请求被拒绝".into(),
                r#type: Some("invalid_request_error".into()),
                code: Some("context_length_exceeded".into()),
                param: None,
            },
        },
    ))
}
