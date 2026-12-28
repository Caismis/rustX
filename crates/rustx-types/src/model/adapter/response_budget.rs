//! Bound provider bytes before an SSE/JSON parser or error-body accumulator.
//! A total response budget also bounds a frame with no terminating delimiter.
use futures_util::StreamExt;

#[cfg(verus_only)]
use vstd::prelude::*;

#[cfg_attr(verus_only, verus_verify)]
const AUXILIARY_RESPONSE_BYTES: usize = 2 * 1024 * 1024;

#[cfg_attr(verus_only, verus_spec(next => ensures
    next.is_some() == (used + bytes <= limit),
    next.is_some() ==> next.unwrap() == used + bytes,
))]
fn charge(used: usize, bytes: usize, limit: usize) -> Option<usize> {
    if used <= limit && bytes <= limit - used {
        Some(used + bytes)
    } else {
        None
    }
}

/// Budget JSON escapes (up to six bytes per normalized byte) separately
/// from SSE framing. The framing allowance budgets a 256-byte event per
/// output token across all deltas, including reasoning and stream metadata.
#[must_use]
#[cfg_attr(verus_only, verus_spec(result => ensures ({
    let n = generated_bytes * 6 + output_tokens * 256;
    result == (if n < 2097152 { 2097152int } else if n > 67108864 { 67108864int } else { n })
})))]
pub fn auxiliary_limit(generated_bytes: u64, output_tokens: u32) -> usize {
    let total = u128::from(generated_bytes) * 6 + u128::from(output_tokens) * 256;
    if total > 64 * 1024 * 1024 {
        64 * 1024 * 1024
    } else if total < AUXILIARY_RESPONSE_BYTES as u128 {
        AUXILIARY_RESPONSE_BYTES
    } else {
        #[allow(clippy::cast_possible_truncation)]
        {
            total as usize
        }
    }
}

/// A local wire limit, distinct from a provider token limit or disconnect.
#[derive(Debug, thiserror::Error)]
#[error("provider response byte budget exceeded")]
pub struct ResponseBudgetExceeded;

impl ResponseBudgetExceeded {
    /// Recover the marker through reqwest's body and decoding wrappers.
    #[must_use]
    pub fn from_body_error(error: &reqwest::Error) -> Option<Self> {
        let mut cause: &(dyn std::error::Error + 'static) = error;
        loop {
            if cause.is::<Self>() {
                return Some(Self);
            }
            cause = cause.source()?;
        }
    }
}

#[must_use]
pub fn bounded(response: reqwest::Response, limit: usize) -> reqwest::Response {
    let status = response.status();
    let version = response.version();
    let headers = response.headers().clone();
    let stream = response
        .bytes_stream()
        .scan((0usize, false), move |(used, failed), chunk| {
            let next = if *failed {
                None
            } else {
                match chunk {
                    Ok(bytes) if let Some(total) = charge(*used, bytes.len(), limit) => {
                        *used = total;
                        Some(Ok(bytes))
                    }
                    Ok(_) => {
                        *failed = true;
                        Some(Err(Box::new(ResponseBudgetExceeded)
                            as Box<dyn std::error::Error + Send + Sync>))
                    }
                    Err(error) => {
                        *failed = true;
                        Some(Err(error.into()))
                    }
                }
            };
            std::future::ready(next)
        });
    let mut result = http::Response::new(reqwest::Body::wrap_stream(stream));
    *result.status_mut() = status;
    *result.version_mut() = version;
    *result.headers_mut() = headers;
    result.into()
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn frozen_generation_covers_escaped_payload_and_stream_overhead() {
        assert_eq!(auxiliary_limit(262_144, 1024), AUXILIARY_RESPONSE_BYTES);
        let payload = r"\u0001".repeat(1024 * 1024);
        let frame = format!("data: {{\"text\":\"{payload}\"}}\n\n");
        assert!(frame.len() < auxiliary_limit(1024 * 1024, 32_768));
        assert_eq!(auxiliary_limit(u64::MAX, u32::MAX), 64 * 1024 * 1024);
    }

    #[tokio::test]
    async fn exact_boundary_and_unterminated_frame_are_bounded_before_parsing() {
        for bytes in [AUXILIARY_RESPONSE_BYTES, AUXILIARY_RESPONSE_BYTES + 1] {
            let response: reqwest::Response =
                http::Response::new(reqwest::Body::from(vec![b'x'; bytes])).into();
            let read = bounded(response, AUXILIARY_RESPONSE_BYTES).bytes().await;
            assert_eq!(read.is_ok(), bytes == AUXILIARY_RESPONSE_BYTES);
            if let Ok(read) = read {
                assert_eq!(read.len(), AUXILIARY_RESPONSE_BYTES);
            }
        }
    }
    #[tokio::test]
    async fn many_small_chunks_share_one_budget_and_release_on_overflow() {
        let chunks =
            futures_util::stream::iter((0..17).map(|_| Ok::<_, std::io::Error>(vec![b'x'; 128])));
        let response: reqwest::Response =
            http::Response::new(reqwest::Body::wrap_stream(chunks)).into();
        let error = bounded(response, 2048).bytes().await.unwrap_err();
        assert!(ResponseBudgetExceeded::from_body_error(&error).is_some());
    }

    #[tokio::test]
    async fn transport_failure_with_identical_message_is_not_a_budget_failure() {
        let chunks = futures_util::stream::once(async {
            Err::<Vec<u8>, _>(std::io::Error::other(ResponseBudgetExceeded.to_string()))
        });
        let response: reqwest::Response =
            http::Response::new(reqwest::Body::wrap_stream(chunks)).into();
        let error = bounded(response, 2048).bytes().await.unwrap_err();
        assert!(ResponseBudgetExceeded::from_body_error(&error).is_none());
    }
}
