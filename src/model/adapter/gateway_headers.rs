use std::sync::Arc;

use reqwest::header::{HeaderValue, USER_AGENT};
use sha2::{Digest, Sha256};

use crate::runtime::identity::ConversationId;

pub(crate) const GATEWAY_USER_AGENT: &str = concat!("rustX/", env!("CARGO_PKG_VERSION"));
pub(crate) const GATEWAY_SESSION_HEADER: &str = "x-session-id";

const SESSION_DOMAIN: &[u8] = b"rustX:gateway-session:v1\0";
const SESSION_PREFIX: &str = "rustx-sess-";
const SESSION_HASH_BYTES: usize = 16;
const HEX_DIGITS: &[u8; 16] = b"0123456789abcdef";

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GatewaySessionId(Arc<str>);

impl GatewaySessionId {
    #[must_use]
    pub fn from_conversation_id(conversation_id: &ConversationId) -> Self {
        let mut hasher = Sha256::new();
        hasher.update(SESSION_DOMAIN);
        hasher.update(conversation_id.as_str().as_bytes());
        let digest = hasher.finalize();

        let mut value = String::with_capacity(SESSION_PREFIX.len() + SESSION_HASH_BYTES * 2);
        value.push_str(SESSION_PREFIX);
        for &byte in &digest[..SESSION_HASH_BYTES] {
            value.push(char::from(HEX_DIGITS[usize::from(byte >> 4)]));
            value.push(char::from(HEX_DIGITS[usize::from(byte & 0x0f)]));
        }
        Self(Arc::from(value))
    }

    #[must_use]
    pub fn as_str(&self) -> &str {
        &self.0
    }

    pub(crate) fn as_header_value(&self) -> HeaderValue {
        HeaderValue::from_str(self.as_str())
            .expect("ASCII hex gateway session id is a valid HTTP header value")
    }
}

pub(crate) fn apply_gateway_headers(
    request: reqwest::RequestBuilder,
    session_id: Option<&GatewaySessionId>,
) -> reqwest::RequestBuilder {
    let request = request.header(USER_AGENT, HeaderValue::from_static(GATEWAY_USER_AGENT));
    match session_id {
        Some(session_id) => request.header(GATEWAY_SESSION_HEADER, session_id.as_header_value()),
        None => request,
    }
}

#[cfg(test)]
pub(crate) mod tests;
