use std::collections::HashMap;
use std::collections::hash_map::Entry;
use std::path::PathBuf;
use std::sync::Arc;

use base64::{Engine as _, engine::general_purpose::STANDARD};
use rustx_code_mode_protocol::Output;
use serde_json::Value;

use crate::message::content::{ImageReference, TextBlock};
use crate::model::images::prepare_image;
use crate::tools::ToolExecutionContext;
use crate::tools::limits::NATIVE_FILE_TOOL_MAX_BYTES;
use crate::tools::managed_import::{Writer, publish_bytes_with_mime};
use crate::tools::types::{
    ManagedOutputContinuation, ToolExecutionResult, ToolResultContent, TruncationState,
};

#[cfg(test)]
mod tests;

pub(super) struct Projection {
    max_output_tokens: usize,
    texts: Vec<String>,
    console: Option<String>,
    images: Vec<Emission>,
}

struct Emission {
    after_texts: usize,
    mime_type: String,
    bytes: Vec<u8>,
}

struct Image {
    label: String,
    view: Option<ImageReference>,
}

impl Projection {
    pub(super) fn new(max_output_tokens: usize) -> Self {
        Self {
            max_output_tokens,
            texts: Vec::new(),
            console: None,
            images: Vec::new(),
        }
    }

    pub(super) fn append(&mut self, output: Output) -> Result<(), String> {
        match output {
            Output::Text { value } | Output::Return { value } => self.texts.push(match value {
                Value::String(text) => text,
                value => serde_json::to_string(&value)
                    .map_err(|error| format!("Cannot encode script output: {error}"))?,
            }),
            Output::Console { line } => {
                let console = self
                    .console
                    .get_or_insert_with(|| "<console_output>".into());
                console.push('\n');
                console.push_str(&line);
            }
            Output::Image { data, mime_type } => {
                if !matches!(
                    mime_type.as_str(),
                    "image/png" | "image/jpeg" | "image/gif" | "image/webp"
                ) {
                    return Err("Unsupported script image type".into());
                }
                let bytes = STANDARD
                    .decode(data)
                    .map_err(|error| format!("Invalid script image base64: {error}"))?;
                if bytes.is_empty() {
                    return Err("Empty script image".into());
                }
                self.images.push(Emission {
                    after_texts: self.texts.len(),
                    mime_type,
                    bytes,
                });
            }
        }
        Ok(())
    }

    pub(super) async fn finish(
        mut self,
        context: &ToolExecutionContext<'_>,
        result: &mut ToolExecutionResult,
    ) {
        let total = self.texts.len();
        if total > 1 {
            for (index, text) in self.texts.iter_mut().enumerate() {
                text.insert_str(0, &format!("==> text {}/{total} <==\n", index + 1));
            }
        }
        if let Some(mut console) = self.console {
            console.push_str("\n</console_output>");
            self.texts.push(console);
        }

        let mut saved = HashMap::new();
        let mut images = Vec::new();
        for emission in self.images {
            let image = match saved.entry((emission.mime_type, emission.bytes)) {
                Entry::Occupied(entry) => Arc::clone(entry.get()),
                Entry::Vacant(entry) => {
                    let (mime, bytes) = entry.key();
                    let image = Arc::new(publish_image(context, mime, bytes).await);
                    entry.insert(image.clone());
                    image
                }
            };
            images.push((emission.after_texts, image));
        }
        drop(saved);

        let label_bytes = images
            .iter()
            .map(|(_, image)| image.label.len() + 1)
            .sum::<usize>()
            .saturating_sub(usize::from(self.texts.is_empty()));
        let inline_labels = label_bytes <= NATIVE_FILE_TOOL_MAX_BYTES;
        let mut transcript: Vec<_> = self.texts.iter().map(String::as_str).collect();
        if !inline_labels {
            transcript.extend(images.iter().map(|(_, image)| image.label.as_str()));
        }
        let tokens = context
            .model_invocation
            .map_or(self.max_output_tokens, |model| {
                let output = model.max_output_tokens();
                let input = model.context_window().saturating_sub(u64::from(output));
                let capacity = usize::try_from(input.min(u64::from(output))).unwrap_or(usize::MAX);
                self.max_output_tokens.min(capacity)
            });
        let available =
            NATIVE_FILE_TOOL_MAX_BYTES.saturating_sub(if inline_labels { label_bytes } else { 0 });
        let preview = preview(&transcript, tokens, available);
        if let Some((text, original_bytes)) = preview {
            result.truncation = Some(TruncationState {
                truncated: true,
                original_bytes: Some(original_bytes),
            });
            result.managed_output = Some(Box::new(match spill(context, &transcript).await {
                Ok(locator) => ManagedOutputContinuation::Complete { locator },
                Err(diagnostic) => ManagedOutputContinuation::Unavailable { diagnostic },
            }));
            result.content.push(block(text));
            self.texts.clear();
        }

        let mut texts = self.texts.into_iter().enumerate().peekable();
        for (after, image) in images {
            while let Some((_, text)) = texts.next_if(|(index, _)| *index < after) {
                result.content.push(block(text));
            }
            if inline_labels {
                result.content.push(block(image.label.clone()));
            }
            if let Some(view) = &image.view {
                result.content.push(ToolResultContent::Image(view.clone()));
            }
        }
        result.content.extend(texts.map(|(_, text)| block(text)));
    }
}

fn block(text: String) -> ToolResultContent {
    ToolResultContent::Text(TextBlock { text })
}

async fn publish_image(context: &ToolExecutionContext<'_>, mime: &str, bytes: &[u8]) -> Image {
    let mut label = match publish_bytes_with_mime(context, bytes, mime).await {
        Ok(path) => format!("[Image saved to {} ({mime})]", path.display()),
        Err(error) => format!("[Image ({mime}) could not be saved: {error}]"),
    };
    let artifacts = context.artifacts.clone();
    let bytes = bytes.to_vec();
    let view = tokio::task::spawn_blocking(move || {
        let prepared = prepare_image(bytes, None)?;
        let artifact_id = artifacts
            .put_bounded(prepared.image.as_bytes())
            .map_err(|error| error.to_string())?;
        Ok::<_, String>(ImageReference {
            artifact_id,
            alt: None,
        })
    })
    .await
    .map_err(|error| error.to_string())
    .and_then(|view| view);
    let view = match view {
        Ok(view) => Some(view),
        Err(error) => {
            use std::fmt::Write as _;
            write!(label, " [Image preview unavailable: {error}]").expect("write to String");
            None
        }
    };
    Image { label, view }
}

fn fragments<'a>(texts: &'a [&'a str]) -> impl DoubleEndedIterator<Item = &'a str> + Clone {
    texts
        .iter()
        .enumerate()
        .flat_map(|(index, text)| [if index == 0 { "" } else { "\n" }, *text])
}

fn preview(texts: &[&str], tokens: usize, bytes: usize) -> Option<(String, u64)> {
    let units = tokens.saturating_mul(4);
    let parts = fragments(texts);
    let original = parts.clone().map(str::len).sum::<usize>();
    if original <= bytes
        && (original <= units
            || parts
                .clone()
                .map(|s| s.encode_utf16().count())
                .sum::<usize>()
                <= units)
    {
        return None;
    }
    let head = excerpt(parts.clone().flat_map(str::chars), units / 2, bytes / 2);
    let tail = excerpt(
        parts.rev().flat_map(|s| s.chars().rev()),
        units / 2,
        bytes.div_ceil(2),
    );
    let removed = original - head.len() - tail.len();
    let tail: String = tail.chars().rev().collect();
    let limit = if original > bytes {
        "native byte"
    } else {
        "token"
    };
    let unit = if removed == 1 { "byte" } else { "bytes" };
    Some((
        format!(
            "{head}\n…[Script output truncated at {limit} limit, {removed} {unit} omitted]…\n{tail}"
        ),
        original as u64,
    ))
}

fn excerpt(chars: impl Iterator<Item = char>, mut units: usize, mut bytes: usize) -> String {
    chars
        .take_while(|c| {
            if c.len_utf16() > units || c.len_utf8() > bytes {
                return false;
            }
            units -= c.len_utf16();
            bytes -= c.len_utf8();
            true
        })
        .collect()
}

async fn spill(context: &ToolExecutionContext<'_>, texts: &[&str]) -> Result<PathBuf, String> {
    use rustx_execution_protocol::MAX_RAW_CHUNK_BYTES;
    let mut writer = Writer::new(context)?;
    let mut buffer = Vec::with_capacity(MAX_RAW_CHUNK_BYTES);
    for part in fragments(texts) {
        let mut remaining = part.as_bytes();
        while !remaining.is_empty() {
            let take = (MAX_RAW_CHUNK_BYTES - buffer.len()).min(remaining.len());
            buffer.extend_from_slice(&remaining[..take]);
            remaining = &remaining[take..];
            if buffer.len() == MAX_RAW_CHUNK_BYTES {
                writer.append(&buffer).await?;
                buffer.clear();
            }
        }
    }
    if !buffer.is_empty() {
        writer.append(&buffer).await?;
    }
    writer.finish().await
}
