//! Bounded matching and preview selection for Client files and sealed conversation output.

mod output;

pub use output::{Checkpoint, Collector, Page};
use rustx_execution_protocol::{MAX_SEARCH_BUFFER_BYTES, ReadError};
use std::io::Read;

pub struct Grep {
    matcher: grep_regex::RegexMatcher,
    searcher: grep_searcher::Searcher,
    context: u32,
}

impl Grep {
    /// # Errors
    /// Rejects patterns the bounded matcher cannot compile.
    pub fn new(
        pattern: &str,
        literal: bool,
        ignore_case: bool,
        context: u32,
    ) -> Result<Self, ReadError> {
        let matcher = grep_regex::RegexMatcherBuilder::new()
            .fixed_strings(literal)
            .case_insensitive(ignore_case)
            .multi_line(false)
            .size_limit(MAX_SEARCH_BUFFER_BYTES)
            .dfa_size_limit(MAX_SEARCH_BUFFER_BYTES)
            .build(pattern)
            .map_err(|_| ReadError::Invalid)?;
        let searcher = grep_searcher::SearcherBuilder::new()
            .line_number(true)
            .multi_line(false)
            .binary_detection(grep_searcher::BinaryDetection::quit(0))
            .before_context(context as usize)
            .after_context(context as usize)
            .heap_limit(Some(MAX_SEARCH_BUFFER_BYTES))
            .build();
        Ok(Self {
            matcher,
            searcher,
            context,
        })
    }

    /// # Errors
    /// Returns the reader error or a matcher budget failure.
    pub fn scan(
        &mut self,
        reader: impl Read,
        display: &str,
        collector: &mut Collector,
    ) -> std::io::Result<()> {
        let mut sink = FileSink {
            path: display,
            context: self.context,
            trailing_end: 0,
            collector,
        };
        self.searcher
            .search_reader(&self.matcher, reader, &mut sink)
    }
}

struct FileSink<'a> {
    path: &'a str,
    context: u32,
    trailing_end: u64,
    collector: &'a mut Collector,
}

impl FileSink<'_> {
    fn record(&mut self, number: u64, line: &str, matched: bool) -> bool {
        let page = &mut *self.collector;
        let selecting = page.selected.matches < page.limit;
        if !selecting {
            // Ignore before-context for later matches. Another match inside
            // the final window is evidence of more results, shown as context.
            page.selected.hit_limit |= matched;
            if number > self.trailing_end {
                return !page.selected.hit_limit;
            }
        }
        let primary = selecting && matched;
        if primary {
            self.trailing_end = number.saturating_add(u64::from(self.context));
        }
        let separator = if primary { ':' } else { '-' };
        page.push(
            &format!("{}{separator}{number}{separator} ", self.path),
            line,
            primary,
        );
        !page.selected.hit_limit || number < self.trailing_end
    }
}

impl grep_searcher::Sink for FileSink<'_> {
    type Error = std::io::Error;

    fn matched(
        &mut self,
        _searcher: &grep_searcher::Searcher,
        mat: &grep_searcher::SinkMatch<'_>,
    ) -> Result<bool, Self::Error> {
        let Some(line_number) = mat.line_number() else {
            return Ok(true);
        };
        let Ok(line) = std::str::from_utf8(trim_line_terminator(mat.bytes())) else {
            return Ok(true);
        };
        Ok(self.record(line_number, line, true))
    }

    fn context(
        &mut self,
        _searcher: &grep_searcher::Searcher,
        context: &grep_searcher::SinkContext<'_>,
    ) -> Result<bool, Self::Error> {
        match context.kind() {
            grep_searcher::SinkContextKind::Before | grep_searcher::SinkContextKind::After => {}
            grep_searcher::SinkContextKind::Other => return Ok(true),
        }
        let Some(line_number) = context.line_number() else {
            return Ok(true);
        };
        let Ok(line) = std::str::from_utf8(trim_line_terminator(context.bytes())) else {
            return Ok(true);
        };
        Ok(self.record(line_number, line, false))
    }
}

fn trim_line_terminator(bytes: &[u8]) -> &[u8] {
    let bytes = bytes.strip_suffix(b"\n").unwrap_or(bytes);
    bytes.strip_suffix(b"\r").unwrap_or(bytes)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sealed_output_keeps_unclipped_unicode_and_context_without_the_next_match() {
        let long = "λ".repeat(501);
        let input = format!("before\r\nneedle {long}\r\nafter\r\nneedle omitted\r\n");
        let mut page = Collector::new(1);
        Grep::new("needle", true, false, 1)
            .unwrap()
            .scan(input.as_bytes(), "log", &mut page)
            .unwrap();
        let page = page.into_page();
        assert_eq!(page.matches, 1);
        assert!(page.hit_limit && page.short_lines && !page.byte_limit);
        assert!(page.body.ends_with("... [truncated]\nlog-3- after"));
        let (file, bytes) = page.spill.unwrap().unwrap();
        let mut saved = String::new();
        file.take(bytes).read_to_string(&mut saved).unwrap();
        assert_eq!(
            saved,
            format!("log-1- before\nlog:2: needle {long}\nlog-3- after")
        );
        assert_eq!(bytes, saved.len() as u64);
    }
}
