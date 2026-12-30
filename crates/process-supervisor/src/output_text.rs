//! The deterministic text-decoding contract of Bash output.
//!
//! Every path rustX explicitly tells the model to inspect with Read or
//! Grep — the foreground result spill and the background live-output file —
//! must contain valid UTF-8 text, because Read parses UTF-8 and Grep
//! searches UTF-8. Raw Bash output is bytes, so each output stream is
//! decoded with its own incremental decoder **before** the stdout/stderr
//! textual fragments are multiplexed:
//!
//! ```text
//! stdout byte stream -> its own IncrementalUtf8Decoder --\
//!                                                          > combined text
//! stderr byte stream -> its own IncrementalUtf8Decoder --/
//! ```
//!
//! Decoding per source stream matters: a multi-byte UTF-8 sequence may be
//! split across two reads of stdout while stderr output is interleaved
//! between those reads. Decoding after multiplexing could fabricate
//! invalid UTF-8 from two independently valid streams; decoding each
//! stream incrementally cannot.
//!
//! The invalid-byte policy is explicit and deterministic: every invalid
//! byte sequence decodes to U+FFFD (the Unicode replacement character),
//! exactly like [`String::from_utf8_lossy`], and an incomplete sequence
//! held at end-of-stream flushes to U+FFFD at [`IncrementalUtf8Decoder::finish`].

/// A bounded deterministic UTF-8 preview of one logical textual result.
///
/// The preview keeps the complete prefix while the result is within the
/// bound. Once the bound is crossed it retains a deterministic head/tail
/// projection with an explicit byte-count marker. The capture never stores an
/// arbitrary complete result in memory after the foreground spill starts.
#[derive(Clone, Debug)]
pub struct TextPreviewCapture {
    head: String,
    tail: std::collections::VecDeque<u8>,
    total: u64,
    limit: usize,
}

impl TextPreviewCapture {
    /// Creates a preview with the supplied byte bound.
    pub fn new(limit: usize) -> Self {
        Self {
            head: String::new(),
            tail: std::collections::VecDeque::new(),
            total: 0,
            limit,
        }
    }

    /// Adds one already UTF-8-decoded fragment.
    pub fn push(&mut self, text: &str) {
        self.push_with_spill(text);
    }

    /// On the first overflow, returns the full prefix preceding this fragment.
    pub fn push_with_spill(&mut self, text: &str) -> Option<String> {
        let within = self.total <= self.limit as u64;
        self.total = self.total.saturating_add(text.len() as u64);
        if self.total <= self.limit as u64 {
            self.head.push_str(text);
            return None;
        }
        let prefix = within.then(|| std::mem::take(&mut self.head));
        if let Some(prefix) = &prefix {
            let keep = (self.limit / 2).max(4);
            self.head
                .push_str(&prefix[..prefix.floor_char_boundary(keep)]);
            if prefix.len() < keep {
                self.head
                    .push_str(&text[..text.floor_char_boundary(keep - prefix.len())]);
            }
            if text.len() < self.limit / 2 {
                self.retain_tail(prefix.as_bytes());
            }
        }
        self.retain_tail(text.as_bytes());
        prefix
    }

    fn retain_tail(&mut self, bytes: &[u8]) {
        let half = self.limit / 2;
        let suffix = &bytes[bytes.len().saturating_sub(half)..];
        let expired = (self.tail.len() + suffix.len()).saturating_sub(half);
        self.tail.drain(..expired);
        self.tail.extend(suffix);
    }

    /// Reserve space for JSON escaping. Return the original for a first spill.
    pub fn bound_json_string(&mut self, budget: usize) -> Option<String> {
        let overflowed = self.total > self.limit as u64;
        let content = budget.saturating_sub(if overflowed { 4 } else { 2 });
        let safe = content / 6;
        if self.head.len() + self.tail.len() <= safe {
            return None;
        }
        let encoded: usize = self
            .head
            .bytes()
            .chain(self.tail.iter().copied())
            .map(|byte| match byte {
                b'"' | b'\\' | b'\n' | b'\r' | b'\t' | 8 | 12 => 2,
                0..=31 => 6,
                _ => 1,
            })
            .sum();
        if encoded <= content {
            return None;
        }
        if overflowed {
            self.limit = safe;
            return None;
        }
        let original = std::mem::take(&mut self.head);
        *self = Self::new(safe);
        self.push(&original);
        Some(original)
    }

    /// Returns the deterministic preview and whether it crossed the bound.
    pub fn finish(mut self) -> (String, bool) {
        let bound = self.limit;
        if self.total <= bound as u64 {
            return (self.head, false);
        }
        let tail = self.tail.make_contiguous();
        let mut omitted = self.total - bound as u64;
        loop {
            let mut marker = format!("\n...[truncated {omitted} bytes]...\n");
            marker.truncate(bound);
            let content = bound - marker.len();
            let head = &self.head[..self.head.floor_char_boundary(content / 2)];
            let start = ceil_char_boundary(tail, tail.len().saturating_sub(content.div_ceil(2)));
            let suffix = std::str::from_utf8(&tail[start..]).expect("decoded tail");
            let actual = self.total - (head.len() + suffix.len()) as u64;
            if actual == omitted {
                return (format!("{head}{marker}{suffix}"), true);
            }
            omitted = actual;
        }
    }

    /// The first scalar of the observed text, when the capture is non-empty.
    pub fn first_char(&self) -> Option<char> {
        self.head.chars().next()
    }

    /// The complete logical byte count observed by the capture.
    pub fn total(&self) -> u64 {
        self.total
    }
}

/// One incremental UTF-8 decoder of one output stream.
///
/// The decoder preserves decoder state across read chunks: an incomplete
/// trailing sequence (at most three bytes) is held in `pending` and
/// completed by the next [`IncrementalUtf8Decoder::push`], so a code point
/// split across arbitrary read boundaries decodes exactly once, at the
/// chunk boundary where its final byte arrives.
#[derive(Debug, Default)]
pub struct IncrementalUtf8Decoder {
    pending: Vec<u8>,
}

impl IncrementalUtf8Decoder {
    /// Decodes one read chunk, returning the decoded text. An incomplete
    /// trailing sequence is held for the next chunk; invalid sequences
    /// decode to U+FFFD.
    pub fn push<'a>(&mut self, bytes: &'a [u8]) -> std::borrow::Cow<'a, str> {
        if self.pending.is_empty() {
            if let Ok(text) = std::str::from_utf8(bytes) {
                return text.into();
            }
            return self.decode(bytes).into();
        }
        let mut joined = std::mem::take(&mut self.pending);
        joined.extend_from_slice(bytes);
        self.decode(&joined).into()
    }

    /// Flushes an incomplete trailing sequence as one replacement character.
    pub fn finish(&mut self) -> String {
        if self.pending.is_empty() {
            return String::new();
        }
        self.pending.clear();
        String::from("\u{FFFD}")
    }

    fn decode(&mut self, mut bytes: &[u8]) -> String {
        let mut out = String::with_capacity(bytes.len());
        loop {
            match std::str::from_utf8(bytes) {
                Ok(valid) => {
                    out.push_str(valid);
                    return out;
                }
                Err(error) => {
                    let (valid, rest) = bytes.split_at(error.valid_up_to());
                    out.push_str(std::str::from_utf8(valid).expect("valid prefix"));
                    let Some(len) = error.error_len() else {
                        self.pending.extend_from_slice(rest);
                        return out;
                    };
                    out.push('\u{FFFD}');
                    bytes = &rest[len..];
                }
            }
        }
    }
}

fn ceil_char_boundary(text: &[u8], mut index: usize) -> usize {
    while index < text.len() && std::str::from_utf8(&text[index..]).is_err() {
        index += 1;
    }
    index
}

#[cfg(test)]
mod tests {
    use super::IncrementalUtf8Decoder;

    fn decode_in_chunks(bytes: &[u8], chunks: &[usize]) -> String {
        let mut decoder = IncrementalUtf8Decoder::default();
        let mut out = String::new();
        let mut offset = 0;
        for size in chunks {
            let end = (offset + size).min(bytes.len());
            out.push_str(&decoder.push(&bytes[offset..end]));
            offset = end;
        }
        if offset < bytes.len() {
            out.push_str(&decoder.push(&bytes[offset..]));
        }
        out.push_str(&decoder.finish());
        out
    }

    #[test]
    fn split_multibyte_sequences_decode_once_at_every_split_point() {
        // "aé😀z": 1 + 2 + 4 + 1 bytes of valid UTF-8.
        let bytes = "aé😀z".as_bytes();
        for split in 1..bytes.len() {
            assert_eq!(
                decode_in_chunks(bytes, &[split]),
                "aé😀z",
                "split at byte {split}"
            );
        }
        assert_eq!(decode_in_chunks(bytes, &[1]), "aé😀z");
    }

    /// Invalid byte sequences decode deterministically to U+FFFD, exactly
    /// like `String::from_utf8_lossy`, in one pass and across boundaries.
    #[test]
    fn invalid_sequences_become_replacement_characters() {
        assert_eq!(
            decode_in_chunks(b"ok\xff\xffdone", &[1024]),
            "ok\u{FFFD}\u{FFFD}done"
        );
        assert_eq!(decode_in_chunks(b"a\x80b", &[1024]), "a\u{FFFD}b");
        assert_eq!(decode_in_chunks(b"\xff\xfe", &[1]), "\u{FFFD}\u{FFFD}");
        let mixed = b"text\xC3\x28more";
        assert_eq!(
            decode_in_chunks(mixed, &[3]),
            String::from_utf8_lossy(mixed).into_owned()
        );
    }

    #[test]
    fn an_incomplete_sequence_at_eof_flushes_to_replacement() {
        // The first two bytes of the 4-byte 😀 (F0 9F 98 80), then EOF.
        assert_eq!(decode_in_chunks(b"x\xF0\x9F", &[1024]), "x\u{FFFD}");
        assert_eq!(decode_in_chunks(b"x\xF0\x9F", &[2]), "x\u{FFFD}");
        // A lone leading byte at EOF.
        assert_eq!(decode_in_chunks(b"\xC3", &[1]), "\u{FFFD}");
    }

    /// Two streams decoded independently and multiplexed as text can never
    /// fabricate invalid UTF-8, even when each stream splits a multi-byte
    /// sequence around the other stream's interleaved chunk. Decoding the
    /// raw multiplex instead would corrupt both sequences.
    #[test]
    fn interleaved_streams_never_fabricate_invalid_utf8() {
        let stdout: [&[u8]; 2] = [b"\xC3", b"\xA9"];
        let stderr: [&[u8]; 2] = [b"\xF0\x9F", b"\x98\x80"];
        let mut stdout_decoder = IncrementalUtf8Decoder::default();
        let mut stderr_decoder = IncrementalUtf8Decoder::default();
        let mut combined = String::new();
        combined.push_str(&stdout_decoder.push(stdout[0]));
        combined.push_str(&stderr_decoder.push(stderr[0]));
        combined.push_str(&stdout_decoder.push(stdout[1]));
        combined.push_str(&stderr_decoder.push(stderr[1]));
        combined.push_str(&stdout_decoder.finish());
        combined.push_str(&stderr_decoder.finish());
        assert_eq!(combined, "é😀");

        // The negative reference: decoding the raw multiplex in that
        // observation order would be invalid UTF-8.
        let mut raw = Vec::new();
        raw.extend_from_slice(stdout[0]);
        raw.extend_from_slice(stderr[0]);
        raw.extend_from_slice(stdout[1]);
        raw.extend_from_slice(stderr[1]);
        assert!(std::str::from_utf8(&raw).is_err());
    }
    #[test]
    fn preview_storage_stays_bounded_through_a_hundred_mibibytes() {
        let block = "x".repeat(4093);
        let total = 100 * 1024 * 1024;
        for limit in [16 * 1024, 1024 * 1024] {
            let mut preview = super::TextPreviewCapture::new(limit);
            let mut high_water = 0;
            let mut spilled = 0;
            for offset in (0..total).step_by(block.len()) {
                let text = &block[..block.len().min(total - offset)];
                if let Some(prefix) = preview.push_with_spill(text) {
                    assert_eq!(spilled, 0);
                    assert_eq!(prefix.len(), offset);
                    spilled = prefix.len();
                }
                if spilled > 0 {
                    spilled += text.len();
                }
                high_water = high_water.max(preview.head.len() + preview.tail.len());
            }
            assert_eq!(spilled, total);
            assert_eq!(high_water, limit);
            assert_eq!(preview.total(), total as u64);
            assert_eq!(preview.finish().0.len(), limit);
        }
    }

    #[test]
    fn a_marker_that_fills_the_preview_counts_all_omitted_bytes() {
        for bytes in [40, 100, 110, 999, 1_000] {
            let mut capture = super::TextPreviewCapture::new(28);
            capture.push(&"x".repeat(bytes));
            let expected = format!("\n...[truncated {bytes} bytes]...\n");
            assert_eq!(capture.finish(), (expected[..28].to_string(), true));
        }
    }

    #[test]
    fn spill_hands_off_the_prefix_once_and_reports_only_omitted_bytes() {
        for source in ["é🌊x".repeat(100), "x".repeat(2_001), "𐍈".repeat(500)] {
            for limit in [40, 49, 50, 99, 100, 129, 512, 1_000, 2_000, 2_001] {
                let mut preview = super::TextPreviewCapture::new(limit);
                let mut spill = None;
                for (offset, character) in source.char_indices() {
                    let text = &source[offset..offset + character.len_utf8()];
                    if let Some(prefix) = preview.push_with_spill(text) {
                        assert!(spill.replace(prefix).is_none());
                        assert!(offset <= limit && offset + text.len() > limit);
                    }
                    if let Some(full) = &mut spill {
                        full.push_str(text);
                    }
                    assert!(preview.head.len() + preview.tail.len() <= limit);
                }
                assert_eq!(
                    spill.as_deref(),
                    (source.len() > limit).then_some(source.as_str())
                );
                let (visible, truncated) = preview.finish();
                assert_eq!(truncated, source.len() > limit);
                if !truncated {
                    assert_eq!(visible, source);
                    continue;
                }
                assert!(visible.len() <= limit);
                let (head, rest) = visible.split_once("\n...[truncated ").unwrap();
                let (count, tail) = rest.split_once(" bytes]...\n").unwrap();
                assert!(source.starts_with(head) && source.ends_with(tail));
                assert_eq!(
                    source.len() - head.len() - tail.len(),
                    count.parse::<usize>().unwrap()
                );
            }
        }
    }

    #[test]
    fn valid_pages_are_borrowed_and_invalid_runs_do_not_reorder_streams() {
        use std::borrow::Cow;

        let mut decoder = IncrementalUtf8Decoder::default();
        assert!(matches!(decoder.push(b"hello"), Cow::Borrowed("hello")));
        let mut bytes = vec![0xff; 65_536];
        bytes.extend_from_slice(b"z\xf0\x9f");
        assert_eq!(decoder.push(&bytes), "\u{FFFD}".repeat(65_536) + "z");
        assert_eq!(decoder.push(b"\x98\x80!"), "😀!");
        assert_eq!(decoder.finish(), "");
    }
}
