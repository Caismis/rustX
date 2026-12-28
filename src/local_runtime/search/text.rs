//! CJK-safe tokenization, sentinel sanitization, and plain-text excerpt highlighting.

use unicode_normalization::UnicodeNormalization as _;
use unicode_normalization::char::canonical_combining_class;

use super::types::{HighlightSpan, SearchExcerpt};

/// Unit separator inserted between adjacent CJK/word tokens so FTS5 splits them without consuming a token.
pub const TOKEN_BREAK: char = '\u{001F}';

/// Private-use token inserted at real punctuation/whitespace gaps between CJK characters.
///
/// FTS5 phrases ignore separators, so this sentinel prevents `压缩` from matching `解压，缩小`.
pub const GAP_TOKEN: &str = "\u{E000}gap\u{E000}";

/// Internal marker sentinels reserved exclusively for per-query highlight wrappers.
pub(crate) const HIGHLIGHT_START_SENTINEL: char = '\u{E001}';
pub(crate) const HIGHLIGHT_END_SENTINEL: char = '\u{E002}';

/// Default maximum character count of a plain-text search excerpt.
pub const DEFAULT_EXCERPT_MAX_CHARS: usize = 240;

const ELLIPSIS: char = '…';

#[derive(Clone, Copy, PartialEq, Eq)]
enum ClusterKind {
    Cjk,
    Word,
    Separator,
}

#[derive(Clone, Copy)]
struct Cluster {
    start: usize,
    end: usize,
    kind: ClusterKind,
}

/// Replaces NUL bytes and internal sentinel characters so user input cannot spoof index structure.
#[must_use]
pub fn sanitize_input_text(text: &str) -> String {
    replace_internal_sentinels(text, ' ')
}

pub(crate) fn replace_internal_sentinels(text: &str, replacement: char) -> String {
    if !text.chars().any(is_internal_sentinel) {
        return text.to_owned();
    }
    text.chars()
        .map(|ch| {
            if is_internal_sentinel(ch) {
                replacement
            } else {
                ch
            }
        })
        .collect()
}

const fn is_internal_sentinel(ch: char) -> bool {
    matches!(
        ch,
        '\0' | TOKEN_BREAK | '\u{E000}' | HIGHLIGHT_START_SENTINEL | HIGHLIGHT_END_SENTINEL
    )
}

/// Returns true for combining marks, voicing marks, and variation selectors that belong to a base character.
#[must_use]
pub fn is_combining_mark(ch: char) -> bool {
    if canonical_combining_class(ch) != 0 {
        return true;
    }
    let cp = ch as u32;
    matches!(
        cp,
        0x0300..=0x036F // Combining Diacritical Marks
            | 0x0488..=0x0489 // Cyrillic enclosing marks
            | 0x0900..=0x0903 // Devanagari marks
            | 0x093A..=0x094F
            | 0x0951..=0x0957
            | 0x0962..=0x0963
            | 0x0981..=0x0983 // Bengali marks
            | 0x0A01..=0x0A03 // Gurmukhi marks
            | 0x0E31 // Thai marks with CCC 0
            | 0x0E34..=0x0E3A
            | 0x0E47..=0x0E4E
            | 0x1AB0..=0x1AFF // Combining Diacritical Marks Extended
            | 0x1DC0..=0x1DFF // Combining Diacritical Marks Supplement
            | 0x20D0..=0x20FF // Combining Diacritical Marks for Symbols
            | 0x302A..=0x302F // CJK tone / Hangul marks
            | 0x3099..=0x309A // Hiragana/Katakana combining voiced/semi-voiced marks
            | 0xA670..=0xA672 // Cyrillic combining enclosing marks
            | 0xFE00..=0xFE0F // Variation Selectors
            | 0xFE20..=0xFE2F // Combining Half Marks
            | 0xFF9E..=0xFF9F // Halfwidth Katakana voiced/semi-voiced sound marks
            | 0xE0100..=0xE01EF // Variation Selectors Supplement
    )
}

/// Returns true for Han, Hiragana, Katakana (including halfwidth), Hangul, and Japanese long vowel marks.
#[must_use]
pub fn is_cjk_char(ch: char) -> bool {
    let cp = ch as u32;
    matches!(
        cp,
        0x1100..=0x11FF // Hangul Jamo
            | 0x2E80..=0x2EFF // CJK Radicals Supplement
            | 0x2F00..=0x2FDF // Kangxi Radicals
            | 0x3005..=0x3007 // CJK iteration/closing marks and ideographic zero (々, 〆, 〇)
            | 0x303B // Vertical ideographic iteration mark (〻)
            | 0x3040..=0x309F // Hiragana
            | 0x30A0..=0x30FF // Katakana (includes U+30FC 'ー')
            | 0x3130..=0x318F // Hangul Compatibility Jamo
            | 0x31F0..=0x31FF // Katakana Phonetic Extensions
            | 0x3400..=0x4DBF // CJK Unified Ideographs Extension A
            | 0x4E00..=0x9FFF // CJK Unified Ideographs
            | 0xA960..=0xA97F // Hangul Jamo Extended-A
            | 0xAC00..=0xD7AF // Hangul Syllables
            | 0xD7B0..=0xD7FF // Hangul Jamo Extended-B
            | 0xF900..=0xFAFF // CJK Compatibility Ideographs
            | 0xFF66..=0xFF9D // Halfwidth Katakana (includes U+FF70 'ｰ')
            | 0xFFA0..=0xFFDC // Halfwidth Hangul Jamo
            | 0x20000..=0x2A6DF // CJK Unified Ideographs Extension B
            | 0x2A700..=0x2B73F // Extension C
            | 0x2B740..=0x2B81F // Extension D
            | 0x2B820..=0x2CEAF // Extension E
            | 0x2CEB0..=0x2EBEF // Extension F
            | 0x2EBF0..=0x2EE5F // Extension I
            | 0x2F800..=0x2FA1F // CJK Compatibility Ideographs Supplement
            | 0x30000..=0x3134F // Extension G
            | 0x31350..=0x323AF // Extension H
    )
}

fn classify_base_char(ch: char) -> ClusterKind {
    if is_cjk_char(ch) {
        ClusterKind::Cjk
    } else if ch.is_alphanumeric() {
        ClusterKind::Word
    } else {
        ClusterKind::Separator
    }
}

fn split_clusters(text: &str) -> Vec<Cluster> {
    let mut clusters: Vec<Cluster> = Vec::new();
    for (byte_idx, ch) in text.char_indices() {
        let end = byte_idx + ch.len_utf8();
        if is_combining_mark(ch)
            && let Some(prev) = clusters.last_mut()
        {
            prev.end = end;
            continue;
        }
        clusters.push(Cluster {
            start: byte_idx,
            end,
            kind: classify_base_char(ch),
        });
    }
    clusters
}

/// Sanitizes sentinels, applies NFC normalization, and inserts FTS5 CJK breaks and gap sentinels.
#[must_use]
pub fn split_cjk(text: &str) -> String {
    let sanitized = sanitize_input_text(text);
    let normalized: String = sanitized.nfc().collect();
    if !normalized.chars().any(is_cjk_char) {
        return normalized;
    }

    let clusters = split_clusters(&normalized);
    let mut out = String::with_capacity(normalized.len() + clusters.len());

    for (idx, cluster) in clusters.iter().enumerate() {
        out.push_str(&normalized[cluster.start..cluster.end]);

        let Some(next) = clusters.get(idx + 1) else {
            continue;
        };

        match (cluster.kind, next.kind) {
            (ClusterKind::Cjk, ClusterKind::Cjk | ClusterKind::Word)
            | (ClusterKind::Word, ClusterKind::Cjk) => {
                out.push(TOKEN_BREAK);
            }
            (ClusterKind::Cjk, ClusterKind::Separator) => {
                let mut lookahead = idx + 1;
                while lookahead < clusters.len()
                    && clusters[lookahead].kind == ClusterKind::Separator
                {
                    lookahead += 1;
                }
                if lookahead < clusters.len() && clusters[lookahead].kind == ClusterKind::Cjk {
                    out.push(TOKEN_BREAK);
                    out.push_str(GAP_TOKEN);
                    out.push(TOKEN_BREAK);
                }
            }
            _ => {}
        }
    }

    out
}

/// Converts FTS5 `highlight()` output into a bounded plain-text excerpt with byte-offset highlight spans.
#[must_use]
pub fn build_plain_excerpt(
    marked_indexed_text: &str,
    start_marker: &str,
    end_marker: &str,
    max_chars: usize,
) -> SearchExcerpt {
    let mut plain = String::with_capacity(marked_indexed_text.len());
    let mut spans: Vec<HighlightSpan> = Vec::new();
    let mut depth: usize = 0;
    let mut active_start: Option<usize> = None;

    let mut rest = marked_indexed_text;
    while !rest.is_empty() {
        if !start_marker.is_empty() && rest.starts_with(start_marker) {
            if depth == 0 {
                active_start = Some(plain.len());
            }
            depth += 1;
            rest = &rest[start_marker.len()..];
            continue;
        }
        if !end_marker.is_empty() && rest.starts_with(end_marker) {
            if depth > 0 {
                depth -= 1;
                if depth == 0
                    && let Some(start) = active_start.take()
                {
                    push_or_merge_span(&mut spans, start, plain.len());
                }
            }
            rest = &rest[end_marker.len()..];
            continue;
        }
        if rest.starts_with(GAP_TOKEN) {
            rest = &rest[GAP_TOKEN.len()..];
            continue;
        }
        if rest.starts_with(TOKEN_BREAK) {
            rest = &rest[TOKEN_BREAK.len_utf8()..];
            continue;
        }
        let Some(ch) = rest.chars().next() else {
            break;
        };
        plain.push(ch);
        rest = &rest[ch.len_utf8()..];
    }

    if let Some(start) = active_start.take() {
        push_or_merge_span(&mut spans, start, plain.len());
    }

    slice_excerpt_window(&plain, &spans, max_chars)
}

fn push_or_merge_span(spans: &mut Vec<HighlightSpan>, start: usize, end: usize) {
    if start >= end {
        return;
    }
    if let Some(last) = spans.last_mut()
        && start <= last.end
    {
        last.end = last.end.max(end);
        return;
    }
    spans.push(HighlightSpan { start, end });
}

fn slice_excerpt_window(plain: &str, spans: &[HighlightSpan], max_chars: usize) -> SearchExcerpt {
    if max_chars == 0 || plain.is_empty() {
        return SearchExcerpt {
            text: String::new(),
            highlights: Vec::new(),
        };
    }

    let mut char_boundaries: Vec<usize> = plain.char_indices().map(|(idx, _)| idx).collect();
    let total_chars = char_boundaries.len();
    char_boundaries.push(plain.len());

    if total_chars <= max_chars {
        return SearchExcerpt {
            text: plain.to_owned(),
            highlights: spans.to_vec(),
        };
    }

    let lead_chars = (max_chars / 5).min(48);
    let win_start_char = if let Some(first) = spans.first() {
        let hit_char = char_boundaries
            .binary_search(&first.start)
            .unwrap_or_else(|idx| idx.saturating_sub(1));
        hit_char
            .saturating_sub(lead_chars)
            .min(total_chars.saturating_sub(max_chars))
    } else {
        0
    };
    let win_end_char = (win_start_char + max_chars).min(total_chars);

    let win_start_byte = char_boundaries[win_start_char];
    let win_end_byte = char_boundaries[win_end_char];
    let clipped_start = win_start_char > 0;
    let clipped_end = win_end_char < total_chars;

    let mut text = String::with_capacity(
        (win_end_byte - win_start_byte)
            + usize::from(clipped_start) * ELLIPSIS.len_utf8()
            + usize::from(clipped_end) * ELLIPSIS.len_utf8(),
    );
    let prefix_len = if clipped_start {
        text.push(ELLIPSIS);
        ELLIPSIS.len_utf8()
    } else {
        0
    };
    text.push_str(&plain[win_start_byte..win_end_byte]);
    if clipped_end {
        text.push(ELLIPSIS);
    }

    let mut highlights: Vec<HighlightSpan> = Vec::new();
    for span in spans {
        let start = span.start.max(win_start_byte);
        let end = span.end.min(win_end_byte);
        if start < end {
            push_or_merge_span(
                &mut highlights,
                start - win_start_byte + prefix_len,
                end - win_start_byte + prefix_len,
            );
        }
    }

    SearchExcerpt { text, highlights }
}
