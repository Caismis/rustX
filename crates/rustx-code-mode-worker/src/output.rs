use base64::Engine as _;
use base64::engine::general_purpose::STANDARD;
use rustx_code_mode_protocol::{MAX_OUTPUT_CHARS, MAX_OUTPUT_ITEMS, Output};
use serde_json::Value;

#[derive(Default)]
pub(crate) struct Budget {
    items: usize,
    chars: usize,
}

impl Budget {
    pub(crate) fn charge(&mut self, output: &Output) -> bool {
        let chars = match output {
            Output::Text { value } | Output::Return { value } => match value {
                Value::String(text) => text.encode_utf16().count(),
                value => value.to_string().encode_utf16().count(),
            },
            Output::Console { line } => line.encode_utf16().count(),
            Output::Image { data, .. } => data.len(),
        };
        self.items += 1;
        self.chars += chars;
        self.items <= MAX_OUTPUT_ITEMS && self.chars <= MAX_OUTPUT_CHARS
    }
}

pub(crate) fn image(value: &Value) -> Result<Output, &'static str> {
    let data = match value {
        Value::String(url) => data_url(url)?,
        Value::Object(object) if object.contains_key("image_url") => data_url(
            object["image_url"]
                .as_str()
                .ok_or("image_url must be a string")?,
        )?,
        Value::Object(object) if object.get("type").and_then(Value::as_str) == Some("image") => {
            let raw = object
                .get("data")
                .and_then(Value::as_str)
                .ok_or("expected base64 image block data")?;
            if raw.contains(':') {
                data_url(raw)?
            } else {
                raw
            }
        }
        _ => {
            return Err(
                "image expects a base64 data URL, {image_url} or {type: 'image', data, mimeType}",
            );
        }
    };
    let data: String = data.chars().filter(|c| !c.is_whitespace()).collect();
    let bytes = STANDARD
        .decode(&data)
        .map_err(|_| "invalid base64 image data")?;
    // Use the actual signature, even if the block or URL declared another MIME type.
    let mime_type = match bytes.as_slice() {
        [0x89, b'P', b'N', b'G', 13, 10, 26, 10, ..] => "image/png",
        [0xff, 0xd8, 0xff, marker, ..] if *marker != 0xf7 => "image/jpeg",
        [b'G', b'I', b'F', b'8', b'7' | b'9', b'a', ..] => "image/gif",
        [
            b'R',
            b'I',
            b'F',
            b'F',
            _,
            _,
            _,
            _,
            b'W',
            b'E',
            b'B',
            b'P',
            ..,
        ] => "image/webp",
        _ => return Err("expected PNG, JPEG, GIF or WebP image data"),
    };
    Ok(Output::Image {
        data,
        mime_type: mime_type.into(),
    })
}

fn data_url(url: &str) -> Result<&str, &'static str> {
    let error = "expected a base64 data URL, remote image URLs are unsupported";
    let (scheme, rest) = url.split_once(':').ok_or(error)?;
    let (header, data) = rest.split_once(',').ok_or(error)?;
    if !scheme.eq_ignore_ascii_case("data")
        || !header
            .split(';')
            .skip(1)
            .any(|s| s.eq_ignore_ascii_case("base64"))
    {
        return Err(error);
    }
    Ok(data)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn console_and_empty_text_share_the_emission_limit() {
        let mut budget = Budget::default();
        let line = Output::Console {
            line: String::new(),
        };
        for _ in 0..MAX_OUTPUT_ITEMS {
            assert!(budget.charge(&line));
        }
        assert!(!budget.charge(&Output::Text {
            value: Value::String(String::new())
        }));
    }
}
