//! Single-line rendering for the first ordinary user message in a Session.

use rustx_transcript::message::types::{UserContentBlock, UserMessageBlock};

const SESSION_PREVIEW_LIMIT: usize = 120;

pub(crate) fn text_blocks(message: &UserMessageBlock) -> impl Iterator<Item = &str> {
    message.content.iter().filter_map(|block| match block {
        UserContentBlock::Text(block) if !block.text.is_empty() => Some(block.text.as_str()),
        _ => None,
    })
}

pub(crate) fn source_prefix<'a>(blocks: impl Iterator<Item = &'a str>) -> Option<String> {
    let mut prefix = String::new();
    let mut remaining = SESSION_PREVIEW_LIMIT + 1;
    let mut gap = false;
    for block in blocks {
        for ch in block.chars() {
            if ch.is_whitespace() {
                gap = !prefix.is_empty();
                continue;
            }
            if gap {
                prefix.push(' ');
                gap = false;
            }
            prefix.push(ch);
            remaining -= 1;
            if remaining == 0 {
                return Some(prefix);
            }
        }
        gap = !prefix.is_empty();
    }
    (!prefix.is_empty()).then_some(prefix)
}

#[must_use]
pub fn preview_of(message: &UserMessageBlock) -> Option<String> {
    source_prefix(text_blocks(message)).map(|text| truncate(text, SESSION_PREVIEW_LIMIT))
}

pub(crate) fn render(text: &str) -> Option<String> {
    source_prefix(std::iter::once(text)).map(|text| truncate(text, SESSION_PREVIEW_LIMIT))
}

fn truncate(text: String, limit: usize) -> String {
    if text.chars().count() <= limit {
        return text;
    }
    let kept = text
        .chars()
        .take(limit.saturating_sub(1))
        .collect::<String>();
    format!("{}\u{2026}", kept.trim_end())
}
