//! Bounded passes over the retained source. Only request-sized lookbehind
//! survives each exact-match window, even for a file with no newlines.

use std::borrow::Cow;
use std::io::{self, Read, Seek, SeekFrom, Write};

use super::{
    EditFailure, FuzzyProjection, MAX_FUZZY_PROJECTION_ENTRIES, PlannedEdit, Replacement,
    fuzzy_range, index, normalize_to_lf,
};

pub(super) const CHUNK: usize = 64 * 1024;
const BOM: &str = "\u{feff}";

/// Physical failures and invalid source encoding stay distinct from edit refusals.
#[derive(Debug)]
pub enum StreamError {
    Io(io::Error),
    InvalidUtf8,
    Refused(EditFailure),
}

impl From<io::Error> for StreamError {
    fn from(error: io::Error) -> Self {
        Self::Io(error)
    }
}

impl From<EditFailure> for StreamError {
    fn from(reason: EditFailure) -> Self {
        Self::Refused(reason)
    }
}

/// Prepare an edit into an empty, private, seekable output. Returns its
/// exact byte count and rewinds it for publication. `size` is the retained
/// source stamp, so an appending writer cannot prolong a pass. The owner
/// must revalidate that stamp before accepting the result and at commit.
///
/// # Errors
/// Returns a typed refusal, invalid UTF-8, or a read, write or checkpoint
/// error. Discard the private output on any failure.
pub fn apply(
    source: &mut (impl Read + Seek),
    size: u64,
    edits: &[Replacement],
    output: &mut (impl Read + Write + Seek),
    check: impl Fn() -> io::Result<()>,
) -> Result<u64, StreamError> {
    rustx_execution_protocol::validate_edit_request(edits)?;
    let edits: Vec<_> = edits
        .iter()
        .map(|edit| NormalizedEdit {
            old_text: normalized(&edit.old_text),
            new_text: normalized(&edit.new_text),
        })
        .collect();
    let mut exact = Exact::new(&edits);
    let format = scan(source, size, &check, |raw| {
        exact.push(&normalized(raw));
        Ok(())
    })?;
    let mut plan = exact.plan(|| {
        // Every Unicode scalar decomposes to at least one labeled entry.
        // Bound the source here as well as the actual NFKC expansion.
        let mut text = String::new();
        let mut entries = 0;
        scan(source, size, &check, |raw| {
            let chunk = normalized(raw);
            entries += chunk.chars().count();
            if entries > MAX_FUZZY_PROJECTION_ENTRIES {
                return Err(EditFailure::FuzzyCapacity.into());
            }
            text.push_str(&chunk);
            Ok(())
        })?;
        Ok(FuzzyProjection::new(&text)?)
    })?;
    if format.has_cr {
        map_original(source, size, &check, &mut plan)?;
    }
    if output.seek(SeekFrom::End(0))? != 0 {
        return Err(io::Error::new(io::ErrorKind::InvalidInput, "nonempty edit stage").into());
    }
    if format.bom {
        output.write_all(BOM.as_bytes())?;
    }
    replay(source, size, &edits, &plan, output, &check)?;
    output.flush()?;
    let published = output.stream_position()?;
    // Adjacent edits can cancel one another. Compare the actual bytes,
    // including BOM and restored line endings, without retaining either file.
    if published == size && identical(source, output, size, &check)? {
        return Err(EditFailure::NoChange.into());
    }
    output.rewind()?;
    Ok(published)
}

fn replay(
    source: &mut (impl Read + Seek),
    size: u64,
    edits: &[NormalizedEdit<'_>],
    plan: &[PlannedEdit],
    output: &mut impl Write,
    check: &impl Fn() -> io::Result<()>,
) -> Result<(), StreamError> {
    let mut pending = plan.iter().peekable();
    let mut ends_with_cr = false;
    let mut append = |text: &str| -> io::Result<()> {
        if text.is_empty() {
            return Ok(());
        }
        // A kept CR and an inserted LF (or a deletion between the two)
        // must still denote two line breaks after splicing.
        if ends_with_cr && text.starts_with('\n') {
            output.write_all(b"\n")?;
        }
        ends_with_cr = text.ends_with('\r');
        for part in text.as_bytes().chunks(CHUNK) {
            if text.len() > CHUNK {
                check()?;
            }
            output.write_all(part)?;
        }
        Ok(())
    };
    let mut position = 0_u64;
    let mut skip_to = 0_u64;
    scan(source, size, check, |chunk| {
        let end = position + chunk.len() as u64;
        let mut cursor = skip_to.max(position).min(end);
        while let Some(edit) = pending.next_if(|edit| edit.range.start < end) {
            append(segment(chunk, position, cursor, edit.range.start)?)?;
            let replacement = &edits[edit.index].new_text;
            if edit.ending == "\n" || !replacement.contains('\n') {
                append(replacement)?;
            } else {
                let mut remaining: &str = replacement;
                while !remaining.is_empty() {
                    check()?;
                    let split = remaining.floor_char_boundary(CHUNK.min(remaining.len()));
                    let (part, rest) = remaining.split_at(split);
                    append(&part.replace('\n', edit.ending))?;
                    remaining = rest;
                }
            }
            skip_to = edit.range.end;
            cursor = skip_to.min(end);
        }
        append(segment(chunk, position, cursor, end)?)?;
        position = end;
        Ok(())
    })?;
    if pending.peek().is_some() || skip_to > position {
        return Err(changed().into());
    }
    Ok(())
}

fn changed() -> io::Error {
    io::Error::new(io::ErrorKind::AlreadyExists, "edit source changed")
}

fn segment(chunk: &str, base: u64, start: u64, end: u64) -> io::Result<&str> {
    let offset = |at: u64| usize::try_from(at.saturating_sub(base)).map_err(|_| changed());
    chunk.get(offset(start)?..offset(end)?).ok_or_else(changed)
}

fn identical(
    source: &mut (impl Read + Seek),
    output: &mut (impl Read + Seek),
    mut remaining: u64,
    check: &impl Fn() -> io::Result<()>,
) -> io::Result<bool> {
    source.rewind()?;
    output.rewind()?;
    let mut left = vec![0; CHUNK];
    let mut right = vec![0; CHUNK];
    while remaining != 0 {
        check()?;
        let n = chunk_len(remaining);
        source.read_exact(&mut left[..n])?;
        output.read_exact(&mut right[..n])?;
        if left[..n] != right[..n] {
            return Ok(false);
        }
        remaining -= n as u64;
    }
    Ok(true)
}

struct NormalizedEdit<'a> {
    old_text: Cow<'a, str>,
    new_text: Cow<'a, str>,
}

#[derive(Default)]
struct Format {
    bom: bool,
    has_cr: bool,
}

fn normalized(text: &str) -> Cow<'_, str> {
    if text.contains('\r') {
        normalize_to_lf(text).into()
    } else {
        text.into()
    }
}

/// Translate the sorted LF offsets in one bounded pass. Only CRLF shortens
/// during matching. Each replacement uses its starting line's ending, or
/// the previous one on an unterminated last line.
fn map_original(
    source: &mut (impl Read + Seek),
    size: u64,
    check: &impl Fn() -> io::Result<()>,
    plan: &mut [PlannedEdit],
) -> Result<(), StreamError> {
    let (mut start, mut end) = (0, 0);
    let mut removed = 0_u64;
    let mut position = 0_u64;
    let mut ending = "\r";
    let mut through = |offset: u64, removed: u64, ending: &'static str| {
        while let Some(edit) = plan
            .get_mut(start)
            .filter(|edit| edit.range.start <= offset)
        {
            edit.range.start += removed;
            edit.ending = ending;
            start += 1;
        }
        while let Some(edit) = plan.get_mut(end).filter(|edit| edit.range.end <= offset) {
            edit.range.end += removed;
            end += 1;
        }
    };
    scan(source, size, check, |chunk| {
        for (at, newline) in chunk.match_indices(['\r', '\n']) {
            ending = match newline {
                "\r" if chunk[at..].starts_with("\r\n") => "\r\n",
                "\r" => "\r",
                _ if chunk[..at].ends_with('\r') => continue,
                _ => "\n",
            };
            through(position + at as u64 - removed, removed, ending);
            removed += u64::from(ending == "\r\n");
        }
        position += chunk.len() as u64;
        Ok(())
    })?;
    through(position - removed, removed, ending);
    if end != plan.len() {
        return Err(changed().into());
    }
    Ok(())
}

fn chunk_len(remaining: u64) -> usize {
    usize::try_from(remaining).unwrap_or(usize::MAX).min(CHUNK)
}

/// Hold an incomplete scalar and a trailing CR until the next read so
/// even the first observed line ending can straddle two raw chunks.
fn scan(
    source: &mut (impl Read + Seek),
    mut remaining: u64,
    check: &impl Fn() -> io::Result<()>,
    mut visit: impl FnMut(&str) -> Result<(), StreamError>,
) -> Result<Format, StreamError> {
    source.rewind()?;
    let mut format = Format::default();
    let mut buffer = vec![0; CHUNK + 4];
    let mut carried = 0;
    let mut first = true;
    while remaining != 0 {
        check()?;
        let n = chunk_len(remaining);
        let filled = carried + n;
        source.read_exact(&mut buffer[carried..filled])?;
        remaining -= n as u64;
        let valid = match std::str::from_utf8(&buffer[..filled]) {
            Ok(text) => text,
            Err(error) if error.error_len().is_none() && remaining != 0 => {
                std::str::from_utf8(&buffer[..error.valid_up_to()]).expect("validated UTF-8 prefix")
            }
            Err(_) => return Err(StreamError::InvalidUtf8),
        };
        let text = if remaining == 0 {
            valid
        } else {
            valid.strip_suffix('\r').unwrap_or(valid)
        };
        let consumed = text.len();
        let body = if first {
            first = false;
            format.bom = text.starts_with(BOM);
            text.strip_prefix(BOM).unwrap_or(text)
        } else {
            text
        };
        format.has_cr |= body.contains('\r');
        visit(body)?;
        buffer.copy_within(consumed..filled, 0);
        carried = filled - consumed;
    }
    Ok(format)
}

#[derive(Default)]
struct Hits {
    count: u64,
    end: u64,
}

struct Exact<'a> {
    edits: &'a [NormalizedEdit<'a>],
    hits: Vec<Hits>,
    keep: usize,
    window: String,
    base: u64,
}

impl<'a> Exact<'a> {
    fn new(edits: &'a [NormalizedEdit<'a>]) -> Self {
        Self {
            edits,
            hits: edits.iter().map(|_| Hits::default()).collect(),
            keep: edits
                .iter()
                .map(|edit| edit.old_text.len() - 1)
                .max()
                .unwrap_or(0),
            window: String::new(),
            base: 0,
        }
    }

    fn push(&mut self, chunk: &str) {
        let carried = self.window.len();
        self.window.push_str(chunk);
        for (edit, hits) in self.edits.iter().zip(&mut self.hits) {
            let anchor = edit.old_text.as_ref();
            // Only matches ending in the new chunk can be new. Resume past
            // the previous match as well, preserving str::split's greedy,
            // non-overlapping occurrence count for self-overlapping anchors.
            let resume =
                usize::try_from(hits.end.saturating_sub(self.base)).expect("window offset");
            let start = self
                .window
                .ceil_char_boundary(resume.max(carried.saturating_sub(anchor.len() - 1)));
            for (at, _) in self.window[start..].match_indices(anchor) {
                hits.count += 1;
                hits.end = self.base + (start + at + anchor.len()) as u64;
            }
        }
        let drop = self
            .window
            .ceil_char_boundary(self.window.len().saturating_sub(self.keep));
        self.window.drain(..drop);
        self.base += drop as u64;
    }

    fn plan(
        self,
        project: impl FnOnce() -> Result<FuzzyProjection, StreamError>,
    ) -> Result<Vec<PlannedEdit>, StreamError> {
        let mut project = Some(project);
        let mut projection = None;
        let mut plan = Vec::with_capacity(self.edits.len());
        for (at, (edit, hits)) in self.edits.iter().zip(&self.hits).enumerate() {
            let range = match hits.count {
                0 => {
                    if let Some(build) = project.take() {
                        projection = Some(build()?);
                    }
                    fuzzy_range(
                        projection.as_ref().expect("built on first miss"),
                        &edit.old_text,
                        index(at),
                    )?
                }
                1 => hits.end - edit.old_text.len() as u64..hits.end,
                occurrences => {
                    return Err(EditFailure::Ambiguous {
                        index: index(at),
                        occurrences: occurrences.into(),
                    }
                    .into());
                }
            };
            plan.push(PlannedEdit {
                index: at,
                range,
                ending: "\n",
            });
        }
        plan.sort_by_key(|edit| (edit.range.start, edit.index));
        for pair in plan.windows(2) {
            if pair[1].range.start < pair[0].range.end {
                return Err(EditFailure::Overlap {
                    first: index(pair[0].index),
                    second: index(pair[1].index),
                }
                .into());
            }
        }
        // Validate overlap even for a redundant edit. Keeping its source
        // bytes avoids reformatting a mixed-ending range in a useful batch.
        plan.retain(|edit| {
            let input = &self.edits[edit.index];
            input.old_text != input.new_text || self.hits[edit.index].count == 0
        });
        if plan.is_empty() {
            return Err(EditFailure::NoChange.into());
        }
        Ok(plan)
    }
}
