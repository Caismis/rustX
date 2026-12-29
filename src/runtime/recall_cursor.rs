use base64::{Engine as _, engine::general_purpose::URL_SAFE_NO_PAD};
use serde::{Serialize, de::DeserializeOwned};
use std::sync::OnceLock;

const MAX_CURSOR_BYTES: usize = 16 * 1024;

fn cursor_mac(payload: &[u8]) -> blake3::Hash {
    static KEY: OnceLock<[u8; blake3::KEY_LEN]> = OnceLock::new();
    let key = KEY.get_or_init(|| {
        let mut key = [0; blake3::KEY_LEN];
        getrandom::fill(&mut key).expect("OS entropy for history cursors");
        key
    });
    blake3::keyed_hash(key, payload)
}

pub(crate) fn encode_cursor<T: Serialize>(cursor: &T) -> Result<String, String> {
    let json =
        serde_json::to_vec(cursor).map_err(|error| format!("encode history cursor: {error}"))?;
    let mac = cursor_mac(&json);
    Ok(format!(
        "{}.{}",
        URL_SAFE_NO_PAD.encode(&json),
        URL_SAFE_NO_PAD.encode(mac.as_bytes())
    ))
}

pub(crate) fn decode_cursor<T: DeserializeOwned>(raw: &str, tool_name: &str) -> Result<T, String> {
    if raw.is_empty() {
        return Err(format!("invalid {tool_name} cursor: must not be empty"));
    }
    if raw.len() > MAX_CURSOR_BYTES {
        return Err(format!("invalid {tool_name} cursor: exceeds maximum size"));
    }
    let Some((payload_b64, mac_b64)) = raw.split_once('.') else {
        return Err(format!("invalid {tool_name} cursor: missing signature"));
    };
    if mac_b64.contains('.') {
        return Err(format!("invalid {tool_name} cursor: malformed encoding"));
    }
    let bytes = URL_SAFE_NO_PAD
        .decode(payload_b64)
        .map_err(|_| format!("invalid {tool_name} cursor: malformed encoding"))?;
    let mac = URL_SAFE_NO_PAD
        .decode(mac_b64)
        .map_err(|_| format!("invalid {tool_name} cursor: malformed signature"))?;
    let expected = cursor_mac(&bytes);
    if expected != *mac.as_slice() {
        return Err(format!("invalid {tool_name} cursor: invalid signature"));
    }
    serde_json::from_slice(&bytes)
        .map_err(|_| format!("invalid {tool_name} cursor: malformed payload"))
}
