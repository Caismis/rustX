//! Grep one immutable continuation with the same line and page budgets as the Client.
use std::{fmt::Write as _, io, path::Path};

use grep_searcher::{Searcher, Sink, SinkContext, SinkMatch};
use rustx_execution_protocol::{
    MAX_SEARCH_BUFFER_BYTES, MAX_TEXT_BYTES, SEARCH_PREVIEW_SCALARS, SearchSpec,
};
use rustx_execution_server::SearchResult;
use sha2::{Digest, Sha256};

use crate::tools::{capture::Reader, executor::ToolExecutionContext};

pub(super) async fn search(
    context: &ToolExecutionContext<'_>,
    path: &Path,
    spec: &SearchSpec,
) -> io::Result<Option<SearchResult>> {
    let Some(reader) =
        crate::tools::capture::open(context.artifacts, path, &context.cancellation).await?
    else {
        return Ok(None);
    };
    let name = path
        .file_name()
        .and_then(|name| name.to_str())
        .ok_or(io::ErrorKind::InvalidInput)?
        .to_owned();
    let query = spec.clone();
    let result = tokio::task::spawn_blocking(move || scan(reader, &name, query))
        .await
        .map_err(io::Error::other)?;
    if context.cancellation.is_cancelled() {
        return Err(io::ErrorKind::Interrupted.into());
    }
    result.map(Some)
}

fn scan(reader: Reader, name: &str, mut spec: SearchSpec) -> io::Result<SearchResult> {
    if !spec.is_valid() {
        return Err(io::ErrorKind::InvalidInput.into());
    }
    let SearchSpec::Grep { cursor, .. } = &mut spec else {
        return Err(io::ErrorKind::InvalidInput.into());
    };
    let cursor = cursor.take();
    let version = reader.version();
    let query = serde_json::to_vec(&(&spec, name, &version)).map_err(io::Error::other)?;
    let token = |rows: u64| {
        let hash = Sha256::new()
            .chain_update(&query)
            .chain_update(rows.to_be_bytes())
            .finalize();
        format!("{:016x}{rows:016x}{hash:x}", 1)
    };
    let skip = if let Some(cursor) = cursor {
        let rows = u64::from_str_radix(&cursor[16..32], 16).map_err(io::Error::other)?;
        if token(rows) != cursor {
            return Err(io::ErrorKind::InvalidInput.into());
        }
        rows
    } else {
        0
    };
    let SearchSpec::Grep {
        pattern,
        literal,
        ignore_case,
        context,
        glob,
        limit,
        ..
    } = spec
    else {
        unreachable!()
    };
    let mut sink = Page {
        name,
        version: &version,
        skip,
        rows: 0,
        limit: limit.get(),
        result: SearchResult {
            body: String::new(),
            matches: 0,
            hit_limit: false,
            byte_limit: false,
            short_lines: false,
            next_cursor: None,
            incomplete: None,
        },
    };
    if let Some(glob) = glob
        && !globset::GlobBuilder::new(&glob)
            .literal_separator(true)
            .build()
            .map_err(io::Error::other)?
            .compile_matcher()
            .is_match(name)
    {
        return Ok(sink.result);
    }
    let matcher = grep_regex::RegexMatcherBuilder::new()
        .fixed_strings(literal)
        .case_insensitive(ignore_case)
        .multi_line(false)
        .size_limit(MAX_SEARCH_BUFFER_BYTES)
        .dfa_size_limit(MAX_SEARCH_BUFFER_BYTES)
        .build(&pattern)
        .map_err(io::Error::other)?;
    grep_searcher::SearcherBuilder::new()
        .line_number(true)
        .multi_line(false)
        .binary_detection(grep_searcher::BinaryDetection::none())
        .before_context(context as usize)
        .after_context(context as usize)
        .heap_limit(Some(MAX_SEARCH_BUFFER_BYTES))
        .build()
        .search_reader(&matcher, reader, &mut sink)?;
    if sink.rows < skip {
        return Err(io::ErrorKind::InvalidInput.into());
    }
    if sink.result.hit_limit || sink.result.byte_limit {
        sink.result.next_cursor = Some(token(sink.rows));
    }
    Ok(sink.result)
}

struct Page<'a> {
    name: &'a str,
    version: &'a str,
    skip: u64,
    rows: u64,
    limit: u64,
    result: SearchResult,
}

impl Page<'_> {
    fn row(&mut self, number: Option<u64>, bytes: &[u8], matched: bool) -> io::Result<bool> {
        if self.rows < self.skip {
            self.rows += 1;
            return Ok(true);
        }
        if matched && self.result.matches >= self.limit {
            self.result.hit_limit = true;
            return Ok(false);
        }
        let number = number.ok_or(io::ErrorKind::InvalidData)?;
        let bytes = bytes.strip_suffix(b"\n").unwrap_or(bytes);
        let line = std::str::from_utf8(bytes.strip_suffix(b"\r").unwrap_or(bytes))
            .map_err(io::Error::other)?;
        let mut chars = line.chars();
        let delimiter = if matched { ':' } else { '-' };
        let mut text = format!("{}{delimiter}{number}{delimiter} ", self.name);
        text.extend(chars.by_ref().take(SEARCH_PREVIEW_SCALARS));
        let shortened = chars.next().is_some();
        if shortened {
            write!(text, "... [truncated] [revision {}]", self.version).expect("string");
        }
        let body = &mut self.result.body;
        if body.len() + usize::from(!body.is_empty()) + text.len() > MAX_TEXT_BYTES {
            self.result.byte_limit = true;
            return Ok(false);
        }
        if !body.is_empty() {
            body.push('\n');
        }
        body.push_str(&text);
        self.result.matches += u64::from(matched);
        self.result.short_lines |= shortened;
        self.rows += 1;
        Ok(true)
    }
}

impl Sink for Page<'_> {
    type Error = io::Error;
    fn matched(&mut self, _: &Searcher, mat: &SinkMatch<'_>) -> io::Result<bool> {
        self.row(mat.line_number(), mat.bytes(), true)
    }
    fn context(&mut self, _: &Searcher, context: &SinkContext<'_>) -> io::Result<bool> {
        self.row(context.line_number(), context.bytes(), false)
    }
}
