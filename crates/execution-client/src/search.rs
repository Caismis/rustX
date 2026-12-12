//! Descriptor-relative, paged Glob and Grep. Search never retains a tree or
//! trusts a cursor as a path. It replays the ordered metadata prefix to check
//! revisions, then reads only the current and subsequent selected files.

mod traversal;

use std::io::{Read, Seek, SeekFrom};
use std::os::unix::ffi::OsStrExt;
use std::path::Path;
use std::time::Instant;

use rustx_confined_fs::{FileMetadata, PackageDirectory};
use rustx_execution_protocol::{
    ClientReply, DecimalU64, MAX_SEARCH_BUFFER_BYTES, MAX_TEXT_BYTES, ReadError,
    SEARCH_PREVIEW_SCALARS, SearchIncomplete, SearchSpec, SearchStop,
    transport::PAGE_REQUEST_TIMEOUT,
};
use sha2::{Digest, Sha256};

use crate::{read_error, relative_entry};
use traversal::Filter;

// Leave time inside the exchange deadline to verify and send partial results.
pub(super) fn deadline() -> Instant {
    Instant::now() + PAGE_REQUEST_TIMEOUT.mul_f32(0.9)
}

fn check_deadline(deadline: Instant) -> Result<(), ReadError> {
    if Instant::now() >= deadline {
        Err(ReadError::Unavailable)
    } else {
        Ok(())
    }
}

/// A reader that refuses every physical read past `deadline`. It bounds
/// the work *between* kernel calls — a read already blocked inside the
/// kernel is not claimed to be interruptible.
struct DeadlineReader<R> {
    inner: R,
    deadline: Instant,
}

impl<R: Read> Read for DeadlineReader<R> {
    fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
        if Instant::now() >= self.deadline {
            return Err(std::io::Error::new(
                std::io::ErrorKind::TimedOut,
                "search deadline elapsed",
            ));
        }
        self.inner.read(buf)
    }
}

/// Index of the selected file and number of emitted rows in that file. A
/// deadline between files can resume after the last completed file.
const AFTER_FILE: u64 = u64::MAX;

struct Progress<'a> {
    digest: Sha256,
    resume: Option<&'a str>,
    file: u64,
    completed: u64,
    last_complete: Option<(u64, Sha256)>,
}

impl<'a> Progress<'a> {
    fn new(
        spec: &'a SearchSpec,
        relative: &Path,
        display: Option<&str>,
        root: &FileMetadata,
    ) -> Self {
        let mut query = spec.clone();
        match &mut query {
            SearchSpec::Glob { cursor, .. } | SearchSpec::Grep { cursor, .. } => *cursor = None,
        }
        let mut digest = Sha256::new();
        digest.update(serde_json::to_vec(&(query, display)).expect("serializable search query"));
        let mut progress = Self {
            digest,
            resume: spec.cursor(),
            file: 0,
            completed: 0,
            last_complete: None,
        };
        progress.stamp(relative, root);
        progress
    }

    fn stamp(&mut self, path: &Path, metadata: &FileMetadata) {
        let raw = path.as_os_str().as_bytes();
        self.digest.update((raw.len() as u64).to_be_bytes());
        self.digest.update(raw);
        self.digest.update(metadata.revision.as_bytes());
    }

    fn cursor(digest: &Sha256, file: u64, rows: u64) -> String {
        let hash = digest
            .clone()
            .chain_update(file.to_be_bytes())
            .chain_update(rows.to_be_bytes())
            .finalize();
        format!("{file:016x}{rows:016x}{hash:x}")
    }

    fn begin_file(&mut self) -> Result<Option<u64>, ReadError> {
        self.file = self
            .file
            .checked_add(1)
            .ok_or(ReadError::SearchBudgetExceeded)?;
        let Some(cursor) = self.resume else {
            return Ok(Some(0));
        };
        // Fixed lower-case hex shape checked at admission. Replay prior files
        // by stamp only, without reading any of their contents.
        let file = u64::from_str_radix(&cursor[..16], 16).map_err(|_| ReadError::Invalid)?;
        if self.file < file {
            return Ok(None);
        }
        let rows = u64::from_str_radix(&cursor[16..32], 16).map_err(|_| ReadError::Invalid)?;
        if cursor != Self::cursor(&self.digest, self.file, rows) {
            return Err(ReadError::Conflict);
        }
        self.resume = None;
        Ok((rows != AFTER_FILE).then_some(rows))
    }

    fn finish_file(&mut self) {
        self.completed += 1;
        self.last_complete = Some((self.file, self.digest.clone()));
    }
}

pub fn search(
    root: &PackageDirectory,
    relative_root: &Path,
    spec: &SearchSpec,
    deadline: Instant,
) -> ClientReply {
    search_as(root, relative_root, None, spec, deadline)
}

pub(crate) fn search_as(
    root: &PackageDirectory,
    relative_root: &Path,
    display_name: Option<&str>,
    spec: &SearchSpec,
    deadline: Instant,
) -> ClientReply {
    run(root, relative_root, display_name, spec, deadline, |_| {
        deadline
    })
    .unwrap_or_else(|kind| ClientReply::Error { kind })
}

fn run(
    root: &PackageDirectory,
    relative_root: &Path,
    display_name: Option<&str>,
    spec: &SearchSpec,
    deadline: Instant,
    mut file_deadline: impl FnMut(&Path) -> Instant,
) -> Result<ClientReply, ReadError> {
    let relative = relative_entry(relative_root)?;
    if !spec.is_valid() {
        return Err(ReadError::Invalid);
    }
    let (filter, limit, mut grep) = match spec {
        SearchSpec::Glob { pattern, limit, .. } => (Filter::new(Some(pattern))?, limit, None),
        SearchSpec::Grep {
            pattern,
            glob,
            literal,
            ignore_case,
            context,
            limit,
            ..
        } => (
            Filter::new(glob.as_deref())?,
            limit,
            Some(Grep::new(pattern, *literal, *ignore_case, *context)?),
        ),
    };
    let metadata = root
        .entry_metadata(relative)
        .map_err(|error| read_error(&error))?;
    if metadata.is_symlink {
        return Err(ReadError::Denied);
    }
    let mut progress = Progress::new(spec, relative, display_name, &metadata);
    let mut page = Collector::new(limit.get());
    let mut cutoff = deadline;
    let mut visit =
        |suffix: &Path, display: &str, stamp: &FileMetadata| -> Result<bool, ReadError> {
            progress.stamp(suffix, stamp);
            if stamp.is_directory {
                return Ok(true);
            }
            let Some(skip) = progress.begin_file()? else {
                return Ok(true);
            };
            cutoff = deadline.min(file_deadline(suffix));
            check_deadline(cutoff)?;
            page.rows = 0;
            if let Some(engine) = &mut grep {
                let real = if metadata.is_file {
                    relative.to_owned()
                } else {
                    relative.join(suffix)
                };
                // No row from an unverified or interrupted file is published.
                let checkpoint = (page.body.len(), page.matches, page.lines_truncated);
                if let Err(error) =
                    engine.search_file(root, &real, display, stamp, &mut page, skip, cutoff)
                {
                    page.body.truncate(checkpoint.0);
                    page.matches = checkpoint.1;
                    page.lines_truncated = checkpoint.2;
                    return Err(error);
                }
            } else {
                if skip != 0 {
                    return Err(ReadError::Conflict);
                }
                page.push(display, true, false);
            }
            if page.exhausted() {
                return Ok(false);
            }
            progress.finish_file();
            Ok(true)
        };
    let outcome = if metadata.is_file {
        if matches!(spec, SearchSpec::Glob { .. }) {
            return Err(ReadError::SearchNeedsDirectory);
        }
        let name = relative.file_name().ok_or(ReadError::Invalid)?;
        let default = name.to_string_lossy();
        let display = display_name.unwrap_or(&default);
        if filter.matches(display) {
            visit(Path::new(name), display, &metadata).map(|_| ())
        } else {
            Ok(())
        }
    } else if metadata.is_directory {
        let dir = root.descend(relative).map_err(|error| read_error(&error))?;
        traversal::walk(dir, metadata.revision.clone(), &filter, deadline, visit)
    } else {
        return Err(ReadError::NotFound);
    };
    page.finish(&progress, outcome, cutoff)
}

struct Grep {
    matcher: grep_regex::RegexMatcher,
    searcher: grep_searcher::Searcher,
}

impl Grep {
    fn new(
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
            .binary_detection(grep_searcher::BinaryDetection::none())
            .before_context(context as usize)
            .after_context(context as usize)
            .heap_limit(Some(MAX_SEARCH_BUFFER_BYTES))
            .build();
        Ok(Self { matcher, searcher })
    }

    #[allow(clippy::too_many_arguments)]
    fn search_file(
        &mut self,
        root: &PackageDirectory,
        real: &Path,
        display: &str,
        stamp: &FileMetadata,
        collector: &mut Collector,
        skip: u64,
        deadline: Instant,
    ) -> Result<(), ReadError> {
        let handle = root.file(real).map_err(|error| read_error(&error))?;
        let before = FileMetadata::of(&handle).map_err(|_| ReadError::Unavailable)?;
        if before != *stamp {
            return Err(ReadError::Conflict);
        }
        let validating = DeadlineReader {
            inner: (&handle).take(before.size),
            deadline,
        };
        match rustx_confined_fs::validate_utf8(validating) {
            Ok(observed) if observed == before.size => {}
            Ok(_) => return Err(ReadError::Conflict),
            Err(error) if error.kind() == std::io::ErrorKind::InvalidData => {
                return recheck(root, &handle, &before, real);
            }
            Err(error) => return Err(read_error(&error)),
        }
        // The same descriptor rewinds: the match reads the bytes the
        // validation pass proved, bounded again at the stamped size.
        (&handle)
            .seek(SeekFrom::Start(0))
            .map_err(|error| read_error(&error))?;
        let mut sink = FileSink {
            path: display,
            revision: &before.revision,
            skip,
            collector,
        };
        let matching = DeadlineReader {
            inner: (&handle).take(before.size),
            deadline,
        };
        self.searcher
            .search_reader(&self.matcher, matching, &mut sink)
            .map_err(|error| {
                // A deadline refusal surfaces as its own kind; the searcher
                // routes its own internal failures — a line the heap bound
                // cannot stage, a pattern budget the match engine exceeds —
                // through the sink error without an OS cause; the wire
                // reports them as the typed budget refusal they are.
                if error.kind() == std::io::ErrorKind::TimedOut {
                    ReadError::Unavailable
                } else if error.raw_os_error().is_none() {
                    ReadError::SearchBudgetExceeded
                } else {
                    read_error(&error)
                }
            })?;
        if sink.collector.rows < skip {
            return Err(ReadError::Conflict);
        }
        recheck(root, &handle, &before, real)
    }
}

/// The descriptor and named-reopen stamp recheck every selected file —
/// searched or skipped — answers to before its records publish.
fn recheck(
    root: &PackageDirectory,
    handle: &std::fs::File,
    before: &FileMetadata,
    relative: &Path,
) -> Result<(), ReadError> {
    let unchanged = FileMetadata::of(handle).is_ok_and(|after| after == *before)
        && root
            .file(relative)
            .and_then(|reopened| FileMetadata::of(&reopened))
            .is_ok_and(|reopened| reopened == *before);
    if unchanged {
        Ok(())
    } else {
        Err(ReadError::Conflict)
    }
}

struct Collector {
    body: String,
    matches: u64,
    limit: u64,
    // All accepted records in the current file, including replay and context.
    rows: u64,
    byte_limit_reached: bool,
    match_limit_reached: bool,
    lines_truncated: bool,
}

impl Collector {
    fn new(limit: u64) -> Self {
        Self {
            body: String::new(),
            matches: 0,
            limit,
            rows: 0,
            byte_limit_reached: false,
            match_limit_reached: false,
            lines_truncated: false,
        }
    }

    fn exhausted(&self) -> bool {
        self.byte_limit_reached || self.match_limit_reached
    }

    fn push(&mut self, row: &str, matched: bool, shortened: bool) -> bool {
        if matched && self.matches >= self.limit {
            self.match_limit_reached = true;
            return false;
        }
        if self.body.len() + row.len() + usize::from(!self.body.is_empty()) > MAX_TEXT_BYTES {
            self.byte_limit_reached = true;
            return false;
        }
        if !self.body.is_empty() {
            self.body.push('\n');
        }
        self.body.push_str(row);
        self.rows += 1;
        self.matches += u64::from(matched);
        self.lines_truncated |= shortened;
        true
    }

    fn finish(
        self,
        progress: &Progress<'_>,
        outcome: Result<(), ReadError>,
        deadline: Instant,
    ) -> Result<ClientReply, ReadError> {
        if progress.resume.is_some() {
            // A missing anchor, changed query or inaccessible prefix must never
            // silently move the caller to a different position.
            outcome?;
            return Err(ReadError::Conflict);
        }
        let mut next_cursor = None;
        let mut incomplete = None;
        if let Err(error) = outcome {
            let reason = match error {
                ReadError::Conflict | ReadError::NotFound => SearchStop::Changed,
                ReadError::Denied => SearchStop::Denied,
                ReadError::SearchBudgetExceeded if self.body.is_empty() => return Err(error),
                ReadError::SearchBudgetExceeded => SearchStop::WorkingBudget,
                ReadError::Unavailable if Instant::now() >= deadline => {
                    next_cursor = progress
                        .last_complete
                        .as_ref()
                        .map(|(file, hash)| Progress::cursor(hash, *file, AFTER_FILE));
                    SearchStop::Deadline
                }
                _ => SearchStop::Unavailable,
            };
            incomplete = Some(SearchIncomplete {
                reason,
                files: DecimalU64::new(progress.completed),
            });
        } else if self.exhausted() {
            if self.body.is_empty() {
                return Err(ReadError::SearchBudgetExceeded);
            }
            next_cursor = Some(Progress::cursor(&progress.digest, progress.file, self.rows));
        }
        Ok(ClientReply::SearchPage {
            body: self.body,
            matches: DecimalU64::new(self.matches),
            hit_limit: incomplete.is_none() && self.match_limit_reached,
            byte_limit: incomplete.is_none() && self.byte_limit_reached,
            short_lines: self.lines_truncated,
            next_cursor,
            incomplete,
        })
    }
}

struct FileSink<'a> {
    path: &'a str,
    revision: &'a str,
    skip: u64,
    collector: &'a mut Collector,
}

impl FileSink<'_> {
    fn record(&mut self, line_number: u64, line: &str, matched: bool) -> bool {
        if self.collector.rows < self.skip {
            self.collector.rows += 1;
            return true;
        }
        let (mut text, shortened) = bounded_line(line);
        if shortened {
            use std::fmt::Write as _;
            write!(text, " [revision {}]", self.revision).expect("writing a string");
        }
        self.collector.push(
            &format_line(self.path, line_number, &text, matched),
            matched,
            shortened,
        )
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

fn format_line(path: &str, line: u64, text: &str, matched: bool) -> String {
    if matched {
        format!("{path}:{line}: {text}")
    } else {
        format!("{path}-{line}- {text}")
    }
}

fn trim_line_terminator(bytes: &[u8]) -> &[u8] {
    let bytes = bytes.strip_suffix(b"\n").unwrap_or(bytes);
    bytes.strip_suffix(b"\r").unwrap_or(bytes)
}

fn bounded_line(line: &str) -> (String, bool) {
    let mut chars = line.chars();
    let bounded: String = chars.by_ref().take(SEARCH_PREVIEW_SCALARS).collect();
    if chars.next().is_some() {
        (format!("{bounded}... [truncated]"), true)
    } else {
        (bounded, false)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn workspace() -> (tempfile::TempDir, PackageDirectory) {
        let dir = tempfile::tempdir().expect("temp workspace");
        let root = PackageDirectory::open(dir.path()).expect("workspace opens");
        (dir, root)
    }

    fn later() -> Instant {
        Instant::now() + std::time::Duration::from_secs(60)
    }

    fn page(reply: ClientReply) -> (String, u64, bool, bool, bool) {
        let ClientReply::SearchPage {
            body,
            matches,
            hit_limit,
            byte_limit,
            short_lines,
            incomplete: None,
            ..
        } = reply
        else {
            panic!("expected a search page: {reply:?}");
        };
        (body, matches.get(), hit_limit, byte_limit, short_lines)
    }

    fn glob_spec(pattern: &str, limit: u64) -> SearchSpec {
        SearchSpec::Glob {
            cursor: None,
            pattern: pattern.to_owned(),
            limit: DecimalU64::new(limit),
        }
    }

    fn grep_spec(pattern: &str, limit: u64) -> SearchSpec {
        SearchSpec::Grep {
            cursor: None,
            pattern: pattern.to_owned(),
            glob: None,
            literal: false,
            ignore_case: false,
            context: 0,
            limit: DecimalU64::new(limit),
        }
    }

    #[test]
    fn glob_enumerates_the_shared_universe_in_component_order() {
        let (dir, root) = workspace();
        std::fs::create_dir_all(dir.path().join("z/sub")).unwrap();
        std::fs::write(dir.path().join("z/sub/b.txt"), "b").unwrap();
        std::fs::write(dir.path().join("a.txt"), "a").unwrap();
        std::fs::write(dir.path().join(".hidden.txt"), "h").unwrap();
        let (body, matches, hit, byte, short) = page(search(
            &root,
            Path::new(""),
            &glob_spec("**/*.txt", 100),
            later(),
        ));
        assert_eq!(body, ".hidden.txt\na.txt\nz/sub/b.txt");
        assert_eq!((matches, hit, byte, short), (3, false, false, false));
    }

    #[test]
    fn glob_under_a_subdirectory_root_reports_root_relative_names() {
        let (dir, root) = workspace();
        std::fs::create_dir_all(dir.path().join("inside/nested")).unwrap();
        std::fs::write(dir.path().join("inside/inside.txt"), "i").unwrap();
        std::fs::write(dir.path().join("inside/nested/deep.txt"), "d").unwrap();
        std::fs::write(dir.path().join("outside.txt"), "o").unwrap();
        let (body, ..) = page(search(
            &root,
            Path::new("inside"),
            &glob_spec("**/*.txt", 100),
            later(),
        ));
        assert_eq!(body, "inside.txt\nnested/deep.txt");
    }

    #[test]
    fn grep_under_a_subdirectory_root_reports_root_relative_lines() {
        let (dir, root) = workspace();
        std::fs::create_dir_all(dir.path().join("inside")).unwrap();
        std::fs::write(dir.path().join("inside/a.txt"), "hit\n").unwrap();
        std::fs::write(dir.path().join("other.txt"), "hit\n").unwrap();
        let (body, ..) = page(search(
            &root,
            Path::new("inside"),
            &grep_spec("hit", 10),
            later(),
        ));
        assert_eq!(body, "a.txt:1: hit");
    }

    #[test]
    fn glob_never_follows_symlinks() {
        let (dir, root) = workspace();
        let outside = tempfile::tempdir().expect("outside");
        std::fs::write(outside.path().join("escape.txt"), "escape").unwrap();
        std::os::unix::fs::symlink(
            outside.path().join("escape.txt"),
            dir.path().join("linked.txt"),
        )
        .unwrap();
        std::fs::write(dir.path().join("real.txt"), "r").unwrap();
        let (body, ..) = page(search(
            &root,
            Path::new(""),
            &glob_spec("**/*.txt", 100),
            later(),
        ));
        assert_eq!(body, "real.txt");
    }

    #[test]
    fn a_symlinked_search_root_is_refused() {
        let (dir, root) = workspace();
        let outside = tempfile::tempdir().expect("outside");
        std::fs::create_dir_all(dir.path().join("real")).unwrap();
        std::os::unix::fs::symlink(outside.path(), dir.path().join("link")).unwrap();
        let reply = search(&root, Path::new("link"), &glob_spec("*", 10), later());
        assert_eq!(
            reply,
            ClientReply::Error {
                kind: ReadError::Denied
            }
        );
    }

    #[test]
    fn glob_on_a_file_root_needs_a_directory() {
        let (dir, root) = workspace();
        std::fs::write(dir.path().join("one.txt"), "one").unwrap();
        let reply = search(&root, Path::new("one.txt"), &glob_spec("*", 10), later());
        assert_eq!(
            reply,
            ClientReply::Error {
                kind: ReadError::SearchNeedsDirectory
            }
        );
    }

    #[test]
    fn a_missing_root_is_not_found() {
        let (_dir, root) = workspace();
        let reply = search(&root, Path::new("missing"), &grep_spec("x", 10), later());
        assert_eq!(
            reply,
            ClientReply::Error {
                kind: ReadError::NotFound
            }
        );
    }

    #[test]
    fn grep_matches_with_context_and_limit_proof() {
        let (dir, root) = workspace();
        std::fs::write(dir.path().join("a.txt"), "before\nhit\nafter\n").unwrap();
        std::fs::write(dir.path().join("b.txt"), "hit\n").unwrap();
        let spec = SearchSpec::Grep {
            cursor: None,
            pattern: "hit".to_owned(),
            glob: None,
            literal: false,
            ignore_case: false,
            context: 1,
            limit: DecimalU64::new(1),
        };
        let (body, matches, hit, byte, _short) = page(search(&root, Path::new(""), &spec, later()));
        // The limit is a proof: one further match was seen and excluded.
        assert!(body.contains("a.txt-1- before"));
        assert!(body.contains("a.txt:2: hit"));
        assert!(body.contains("a.txt-3- after"));
        assert!(!body.contains("b.txt"));
        assert_eq!(matches, 1);
        assert!(hit);
        assert!(!byte);
    }

    #[test]
    fn a_single_file_root_is_the_whole_grep_universe() {
        let (dir, root) = workspace();
        std::fs::write(dir.path().join("one.txt"), "needle\n").unwrap();
        std::fs::write(dir.path().join("two.txt"), "needle\n").unwrap();
        let (body, ..) = page(search(
            &root,
            Path::new("one.txt"),
            &grep_spec("needle", 10),
            later(),
        ));
        assert_eq!(body, "one.txt:1: needle");
    }

    #[test]
    fn an_invalid_utf8_tail_excludes_the_whole_file() {
        let (dir, root) = workspace();
        // The invalid byte sits after an apparent early match: the file
        // still contributes nothing.
        std::fs::write(dir.path().join("tail.bin"), b"hit\nvalid\n\xff\xfe").unwrap();
        std::fs::write(dir.path().join("clean.txt"), "hit\n").unwrap();
        let (body, ..) = page(search(&root, Path::new(""), &grep_spec("hit", 10), later()));
        assert_eq!(body, "clean.txt:1: hit");
    }

    #[test]
    fn an_unreadable_selected_file_fails_explicitly() {
        let (dir, root) = workspace();
        let file = dir.path().join("gone.txt");
        std::fs::write(&file, "hit\n").unwrap();
        // Missing roots fail before traversal.
        let spec = grep_spec("hit", 10);
        std::fs::remove_file(&file).unwrap();
        let reply = search(&root, Path::new("gone.txt"), &spec, later());
        assert!(matches!(reply, ClientReply::Error { .. }));
    }

    #[test]
    fn grep_short_lines_report_truncation() {
        let (dir, root) = workspace();
        std::fs::write(
            dir.path().join("long.txt"),
            format!("{}hit{}", "a".repeat(600), "b".repeat(600)),
        )
        .unwrap();
        let (body, _, _, _, short) =
            page(search(&root, Path::new(""), &grep_spec("hit", 10), later()));
        assert!(body.contains("... [truncated]"));
        assert!(short);
    }

    #[test]
    fn before_context_can_overflow_the_body_with_zero_shown_matches() {
        // Deterministic: a ~600-byte display name prefixes 20 context
        // rows of 500 four-byte scalars each — the context alone crosses
        // MAX_TEXT_BYTES, so the matching line's own record never fits.
        // The honest page is a nonempty body of context rows, zero
        // matches, and byte_limit — never a fabricated "no matches".
        let (dir, root) = workspace();
        let nested = dir.path().join("x".repeat(250)).join("y".repeat(250));
        std::fs::create_dir_all(&nested).unwrap();
        let long_line = "\u{1F600}".repeat(500);
        let mut file = String::new();
        for _ in 0..20 {
            file.push_str(&long_line);
            file.push('\n');
        }
        file.push_str("needle\n");
        std::fs::write(nested.join(format!("{}.txt", "z".repeat(80))), file).unwrap();
        let spec = SearchSpec::Grep {
            cursor: None,
            pattern: "needle".to_owned(),
            glob: None,
            literal: false,
            ignore_case: false,
            context: 20,
            limit: DecimalU64::new(100),
        };
        let reply = search(&root, Path::new(""), &spec, later());
        let second = resume(&spec, &reply);
        let (body, matches, hit, byte, _short) = page(reply);
        let (tail, count, _, more, _) = page(search(&root, Path::new(""), &second, later()));
        assert_eq!(count, 1);
        assert!(!more);
        assert!(tail.ends_with(":21: needle"));
        assert_eq!(body.lines().count() + tail.lines().count(), 21);
        assert_ne!(body, "");
        assert!(body.len() <= MAX_TEXT_BYTES);
        assert!(body.contains('-'), "context rows use the path-line- form");
        assert_eq!(matches, 0);
        assert!(!hit);
        assert!(byte);
    }

    #[test]
    fn trailing_context_can_finish_on_its_own_page() {
        let (dir, root) = workspace();
        let line = "🦀".repeat(500);
        std::fs::write(
            dir.path().join("a"),
            format!("hit\n{}", format!("{line}\n").repeat(30)),
        )
        .unwrap();
        let mut spec = grep_spec("hit", 1);
        let SearchSpec::Grep { context, .. } = &mut spec else {
            unreachable!()
        };
        *context = 30;
        let reply = search(&root, Path::new(""), &spec, later());
        let next = resume(&spec, &reply);
        let (body, matches, _, byte, short) = page(reply);
        assert_eq!((matches, byte, short), (1, true, false));
        let (tail, matches, hit, byte, short) = page(search(&root, Path::new(""), &next, later()));
        assert_eq!((matches, hit, byte, short), (0, false, false, false));
        assert_eq!(body.lines().count() + tail.lines().count(), 31);
        assert!(tail.ends_with(&format!("a-31- {line}")));
    }

    fn resume(spec: &SearchSpec, reply: &ClientReply) -> SearchSpec {
        let ClientReply::SearchPage {
            next_cursor: Some(next),
            ..
        } = reply
        else {
            panic!("expected continuation: {reply:?}")
        };
        assert!(rustx_execution_protocol::valid_search_cursor(next));
        let mut spec = spec.clone();
        match &mut spec {
            SearchSpec::Glob { cursor, .. } | SearchSpec::Grep { cursor, .. } => {
                *cursor = Some(next.clone());
            }
        }
        spec
    }

    #[test]
    fn glob_parser_budget_is_independent_of_grep_context_and_regex() {
        let (dir, root) = workspace();
        let max = rustx_execution_protocol::MAX_SEARCH_GLOB_BYTES;
        let big = "x".repeat(max + 1);
        assert!(glob_spec(&big[..max], 10).is_valid());
        assert_eq!(
            search(&root, Path::new(""), &glob_spec(&big, 10), later()),
            ClientReply::Error {
                kind: ReadError::Invalid
            }
        );
        let mut spec = grep_spec(&big, 10);
        let SearchSpec::Grep { context, .. } = &mut spec else {
            unreachable!()
        };
        *context = 21;
        std::fs::write(
            dir.path().join("f"),
            format!("{}{big}", "before\n".repeat(21)),
        )
        .unwrap();
        let (body, matches, _, _, short) = page(search(&root, Path::new(""), &spec, later()));
        assert_eq!(body.lines().count(), 22);
        assert_eq!(matches, 1);
        assert!(short);
    }

    #[test]
    fn large_directory_pages_cross_name_windows_without_gaps() {
        let (dir, root) = workspace();
        for index in (0..4097).rev() {
            std::fs::write(
                dir.path().join(format!("{index:04}")),
                if index == 4096 { "needle" } else { "" },
            )
            .unwrap();
        }
        let mut spec = glob_spec("*", 2050);
        let first = search(&root, Path::new(""), &spec, later());
        spec = resume(&spec, &first);
        let (body, count, hit, ..) = page(first);
        assert_eq!((count, hit), (2050, true));
        let (tail, count, hit, ..) = page(search(&root, Path::new(""), &spec, later()));
        assert_eq!((count, hit), (2047, false));
        for (index, name) in body.lines().chain(tail.lines()).enumerate() {
            assert_eq!(name, format!("{index:04}"));
        }
        assert_eq!(
            page(search(
                &root,
                Path::new(""),
                &grep_spec("needle", 10),
                later()
            ))
            .0,
            "4096:1: needle"
        );
    }

    #[test]
    fn narrow_prefix_skips_more_than_65536_unrelated_entries_and_descends_past_64() {
        let (dir, root) = workspace();
        // The old traversal also charged both raw and display paths against
        // 8 MiB, even for files outside the requested scope.
        let unrelated = dir.path().join("other".repeat(16));
        std::fs::create_dir(&unrelated).unwrap();
        // Separate link sources keep the fixture below filesystem link limits.
        for group in 0..65 {
            let sub = unrelated.join(group.to_string());
            std::fs::create_dir(&sub).unwrap();
            let source = sub.join("source");
            std::fs::write(&source, "needle").unwrap();
            for index in 0..1024 {
                std::fs::hard_link(&source, sub.join(index.to_string())).unwrap();
            }
        }
        let nested = format!("src/{}", "d/".repeat(65));
        std::fs::create_dir_all(dir.path().join(&nested)).unwrap();
        let target = format!("{nested}hit.txt");
        std::fs::write(dir.path().join(&target), "needle").unwrap();
        let pattern = "src/**/*.txt";
        let mut grep = grep_spec("needle", 10);
        let SearchSpec::Grep { glob, .. } = &mut grep else {
            unreachable!()
        };
        *glob = Some(pattern.to_owned());
        assert_eq!(
            page(search(
                &root,
                Path::new(""),
                &glob_spec(pattern, 10),
                later()
            ))
            .0,
            target
        );
        assert_eq!(
            page(search(&root, Path::new(""), &grep, later())).0,
            format!("{target}:1: needle")
        );
        // Without a literal prefix the same late file must still be reachable.
        assert_eq!(
            page(search(
                &root,
                Path::new(""),
                &glob_spec("**/hit.txt", 1),
                later()
            ))
            .0,
            target
        );
        let filter = Filter::new(Some(pattern)).unwrap();
        let revision = root.entry_metadata(Path::new("")).unwrap().revision;
        traversal::walk(root, revision, &filter, later(), |path, _, _| {
            assert!(path.starts_with("src"), "unexpected descent: {path:?}");
            Ok(true)
        })
        .unwrap();
    }

    #[test]
    fn non_recursive_globs_do_not_open_directories_below_the_last_component() {
        let (dir, root) = workspace();
        std::fs::create_dir_all(dir.path().join("src/nested.rs/deeper")).unwrap();
        std::fs::write(dir.path().join("src/file.rs"), "hit").unwrap();
        std::fs::write(dir.path().join("src/nested.rs/deeper/file.rs"), "hit").unwrap();
        let filter = Filter::new(Some("src/*.rs")).unwrap();
        let revision = root.entry_metadata(Path::new("")).unwrap().revision;
        let mut paths = Vec::new();
        traversal::walk(root, revision, &filter, later(), |_, display, _| {
            paths.push(display.to_owned());
            Ok(true)
        })
        .unwrap();
        assert_eq!(paths, ["src", "src/file.rs"]);
    }

    #[test]
    fn raw_component_order_survives_lossy_name_collisions_and_paging() {
        use std::ffi::OsStr;
        let (dir, root) = workspace();
        std::fs::create_dir(dir.path().join("a")).unwrap();
        for (name, text) in [
            (b"a/b".as_slice(), "hit0"),
            (b"a.txt", "hit1"),
            (b"\xfe", "hit2"),
            (b"\xff", "hit3"),
        ] {
            std::fs::write(dir.path().join(OsStr::from_bytes(name)), text).unwrap();
        }
        let spec = grep_spec("hit", 3);
        let first = search(&root, Path::new(""), &spec, later());
        let second = resume(&spec, &first);
        assert_eq!(page(first).0, "a/b:1: hit0\na.txt:1: hit1\n�:1: hit2");
        assert_eq!(
            page(search(&root, Path::new(""), &second, later())).0,
            "�:1: hit3"
        );
    }

    #[test]
    fn grep_pages_inside_a_file_and_rejects_changed_query_or_source() {
        let (dir, root) = workspace();
        let source = dir.path().join("file");
        std::fs::write(&source, "hit\nbetween\nhit\nafter\n").unwrap();
        let mut first = grep_spec("hit", 1);
        let SearchSpec::Grep { context, .. } = &mut first else {
            unreachable!()
        };
        *context = 1;
        let reply = search(&root, Path::new("file"), &first, later());
        let second = resume(&first, &reply);
        assert_eq!(page(reply).0, "file:1: hit\nfile-2- between");
        let tail = search(&root, Path::new("file"), &second, later());
        assert!(matches!(
            tail,
            ClientReply::SearchPage {
                next_cursor: None,
                ..
            }
        ));
        assert_eq!(page(tail).0, "file:3: hit\nfile-4- after");
        let mut other = second.clone();
        let SearchSpec::Grep { pattern, .. } = &mut other else {
            unreachable!()
        };
        *pattern = "between".into();
        let conflict = ClientReply::Error {
            kind: ReadError::Conflict,
        };
        assert_eq!(search(&root, Path::new("file"), &other, later()), conflict);
        std::fs::write(source, "hit\nchanged\n").unwrap();
        assert_eq!(search(&root, Path::new("file"), &second, later()), conflict);
    }

    #[test]
    fn deadline_and_replacement_before_or_after_first_hit_never_claim_completion() {
        for target in ["a", "b"] {
            for expired in [false, true] {
                let (dir, root) = workspace();
                for name in ["a", "b"] {
                    std::fs::write(dir.path().join(name), "hit").unwrap();
                }
                let spec = grep_spec("hit", 10);
                let reply = run(&root, Path::new(""), None, &spec, later(), |path| {
                    if path == Path::new(target) {
                        if expired {
                            return Instant::now();
                        }
                        std::fs::remove_file(dir.path().join(path)).unwrap();
                    }
                    later()
                })
                .unwrap();
                let ClientReply::SearchPage {
                    ref body,
                    matches,
                    incomplete: Some(stop),
                    ref next_cursor,
                    ..
                } = reply
                else {
                    panic!("{reply:?}")
                };
                assert_eq!(
                    stop.reason,
                    if expired {
                        SearchStop::Deadline
                    } else {
                        SearchStop::Changed
                    }
                );
                assert_eq!(stop.files.get(), u64::from(target == "b"));
                assert_eq!(matches.get(), stop.files.get());
                assert_eq!(body, if target == "a" { "" } else { "a:1: hit" });
                if target == "b" && expired {
                    let next = resume(&spec, &reply);
                    assert_eq!(
                        page(search(&root, Path::new(""), &next, later())).0,
                        "b:1: hit"
                    );
                } else {
                    assert!(next_cursor.is_none());
                }
            }
        }
    }

    #[test]
    fn a_deadline_after_a_quiet_file_can_resume_with_an_empty_body() {
        let (dir, root) = workspace();
        std::fs::write(dir.path().join("a"), "quiet").unwrap();
        std::fs::write(dir.path().join("b"), "hit").unwrap();
        let spec = grep_spec("hit", 1);
        let reply = run(&root, Path::new(""), None, &spec, later(), |path| {
            if path == Path::new("b") {
                Instant::now()
            } else {
                later()
            }
        })
        .unwrap();
        let next = resume(&spec, &reply);
        assert!(matches!(reply, ClientReply::SearchPage {
            body, matches, incomplete: Some(SearchIncomplete { reason: SearchStop::Deadline, files }), ..
        } if body.is_empty() && matches.get() == 0 && files.get() == 1));
        assert_eq!(
            page(search(&root, Path::new(""), &next, later())).0,
            "b:1: hit"
        );
    }

    #[test]
    fn a_line_beyond_the_working_buffer_is_a_budget_error_not_an_oom() {
        let (dir, root) = workspace();
        // A single line larger than the grep working buffer: the typed
        // budget refusal, never an allocation explosion.
        let mut file = Vec::with_capacity(MAX_SEARCH_BUFFER_BYTES + 16);
        file.extend_from_slice(&vec![b'x'; MAX_SEARCH_BUFFER_BYTES + 8]);
        file.extend_from_slice(b"needle\n");
        std::fs::write(dir.path().join("huge.txt"), file).unwrap();
        let reply = search(&root, Path::new(""), &grep_spec("needle", 10), later());
        assert_eq!(
            reply,
            ClientReply::Error {
                kind: ReadError::SearchBudgetExceeded
            }
        );
    }
}
