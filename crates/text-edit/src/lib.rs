//! Streamed multi-edit over one retained, seekable UTF-8 snapshot.
//! Exact anchors are counted in LF-normalized windows. Only a missing
//! anchor needs the bounded NFKC projection, shared across the request.
//! All ranges refer to the original, including when exact and fuzzy
//! replacements coexist. The caller owns the private output and discards
//! it on failure.

mod stream;
pub use stream::{StreamError, apply};

use rustx_execution_protocol::DecimalU64;
use std::ops::Range;

use unicode_normalization::char::{canonical_combining_class, compose, decompose_compatible};

// The wire DTOs and the wire bounds are owned by the protocol crate —
// one definition, no second set of limits or conversion glue. This
// kernel's public API re-exports them under the algorithm's own names.
pub use rustx_execution_protocol::EditRefusal as EditFailure;
pub use rustx_execution_protocol::TextReplacement as Replacement;
pub use rustx_execution_protocol::{MAX_EDIT_REPLACEMENTS, MAX_EDIT_REQUEST_BYTES};

/// The entry bound on each fuzzy-projection provenance buffer —
/// decomposed, reordered, blocked, and normalized buffers alike. NFKC
/// expansions and combining-mark runs count against the budget before
/// they land in a buffer, so a pathological source refuses rather than
/// growing a mapping without bound (~24 bytes per entry).
pub const MAX_FUZZY_PROJECTION_ENTRIES: usize = 1_048_576;

struct PlannedEdit {
    index: usize,
    range: Range<u64>,
    replacement: String,
}

enum MatchTarget {
    Missing,
    Ambiguous(usize),
    Unique(Range<usize>),
}

fn index(index: usize) -> u32 {
    u32::try_from(index).unwrap_or(u32::MAX)
}

fn fuzzy_range(
    projection: &FuzzyProjection,
    anchor: &str,
    index: u32,
) -> Result<Range<u64>, EditFailure> {
    let anchor = normalize_for_fuzzy_match(anchor)?;
    let range = match unique_match(&projection.text, &anchor) {
        MatchTarget::Unique(range) => range,
        MatchTarget::Missing => return Err(EditFailure::Missing { index }),
        MatchTarget::Ambiguous(count) => {
            return Err(EditFailure::Ambiguous {
                index,
                occurrences: DecimalU64::new(count as u64),
            });
        }
    };
    match projection.original_range(&range) {
        Ok(range) => Ok(range.start as u64..range.end as u64),
        Err(FuzzyRangeError::Invalid) => Err(EditFailure::Missing { index }),
        Err(FuzzyRangeError::Unsafe) => Err(EditFailure::UnsafeNormalization { index }),
    }
}

/// Counts non-overlapping occurrences, matching `split(oldText).len() - 1`.
fn unique_match(content: &str, old_text: &str) -> MatchTarget {
    if old_text.is_empty() {
        return MatchTarget::Missing;
    }
    let occurrences = content.split(old_text).count().saturating_sub(1);
    match occurrences {
        0 => MatchTarget::Missing,
        1 => content
            .find(old_text)
            .map_or(MatchTarget::Missing, |start| {
                MatchTarget::Unique(start..start + old_text.len())
            }),
        count => MatchTarget::Ambiguous(count),
    }
}

#[derive(Clone, Copy)]
struct SourceSpan {
    start: usize,
    end: usize,
}

/// A fuzzy-normalized projection with an explicit mapping for every
/// normalized Unicode scalar back to the original LF-normalized snapshot.
/// The projection is used only to locate a missing exact anchor; replacements
/// are always applied to the original string through `original_range`.
///
/// Construction is bounded: building the provenance vectors counts
/// entries — NFKC expansions and combining-mark reorder buffers alike —
/// against [`MAX_FUZZY_PROJECTION_ENTRIES`] and refuses pathological
/// sources instead of growing the mapping without bound.
struct FuzzyProjection {
    text: String,
    byte_starts: Vec<usize>,
    source_spans: Vec<SourceSpan>,
}

enum FuzzyRangeError {
    Invalid,
    Unsafe,
}

impl FuzzyProjection {
    fn new(source: &str) -> Result<Self, EditFailure> {
        let projected = nfkc_with_mapping(source)?;
        let projected: Vec<_> = projected
            .into_iter()
            .map(|normalized| (normalized.character, normalized.span))
            .collect();

        let mut trimmed = Vec::with_capacity(projected.len());
        let mut line: Vec<(char, SourceSpan)> = Vec::new();
        for (character, span) in projected {
            if character == '\n' {
                while line
                    .last()
                    .is_some_and(|(character, _)| character.is_whitespace())
                {
                    line.pop();
                }
                trimmed.append(&mut line);
                trimmed.push((character, span));
            } else {
                line.push((character, span));
            }
        }
        while line
            .last()
            .is_some_and(|(character, _)| character.is_whitespace())
        {
            line.pop();
        }
        trimmed.append(&mut line);

        let mut text = String::new();
        let mut byte_starts = Vec::with_capacity(trimmed.len());
        let mut source_spans = Vec::with_capacity(trimmed.len());
        for (character, span) in trimmed {
            byte_starts.push(text.len());
            text.push(fuzzy_character(character));
            source_spans.push(span);
        }
        Ok(Self {
            text,
            byte_starts,
            source_spans,
        })
    }

    fn original_range(
        &self,
        normalized_range: &Range<usize>,
    ) -> Result<Range<usize>, FuzzyRangeError> {
        if normalized_range.is_empty() || normalized_range.end > self.text.len() {
            return Err(FuzzyRangeError::Invalid);
        }
        let start = self
            .byte_starts
            .binary_search(&normalized_range.start)
            .map_err(|_| FuzzyRangeError::Invalid)?;
        let end = if normalized_range.end == self.text.len() {
            self.source_spans.len()
        } else {
            self.byte_starts
                .binary_search(&normalized_range.end)
                .map_err(|_| FuzzyRangeError::Invalid)?
        };
        if start >= end {
            return Err(FuzzyRangeError::Invalid);
        }
        let matched_spans = &self.source_spans[start..end];
        let Some(candidate_start) = matched_spans.iter().map(|span| span.start).min() else {
            return Err(FuzzyRangeError::Invalid);
        };
        let Some(candidate_end) = matched_spans.iter().map(|span| span.end).max() else {
            return Err(FuzzyRangeError::Invalid);
        };

        // A normalized scalar outside the selected match must not claim any
        // source byte that the candidate replacement would remove. This is
        // essential for compatibility expansions such as `ﬃ` -> `ffi` and
        // for canonical reordering, where a normalized substring can span
        // source material represented by another normalized scalar.
        let unsafe_overlap = self.source_spans.iter().enumerate().any(|(index, span)| {
            let outside_match = index < start || index >= end;
            outside_match && span.start < candidate_end && candidate_start < span.end
        });
        if unsafe_overlap {
            return Err(FuzzyRangeError::Unsafe);
        }

        Ok(candidate_start..candidate_end)
    }
}

#[derive(Clone, Copy)]
struct LabeledCharacter {
    character: char,
    span: SourceSpan,
}

/// Produces NFKC while retaining an explicit source span for every normalized
/// scalar. Decomposition is labeled before canonical reordering and
/// recomposition, so both compatibility expansion (for example `ﬃ` -> `ffi`)
/// and composition across source-character boundaries retain enough mapping
/// information to address the original snapshot.
///
/// Every buffer is counted against [`MAX_FUZZY_PROJECTION_ENTRIES`]:
/// decomposition output, the combining-mark reorder `pending` window,
/// the blocked list, and the normalized result. A source whose provenance
/// would exceed the bound refuses `FuzzyCapacity` before the mapping grows —
/// a count bound, not a memory guarantee.
/// # Errors
///
/// Returns [`EditFailure::FuzzyCapacity`] when any provenance buffer would
/// exceed [`MAX_FUZZY_PROJECTION_ENTRIES`].
#[allow(clippy::too_many_lines)] // the bounded reorder/recompose loop, kept linear
fn nfkc_with_mapping(source: &str) -> Result<Vec<LabeledCharacter>, EditFailure> {
    let mut entries = 0_usize;
    let mut decomposed = Vec::new();
    for (start, character) in source.char_indices() {
        let span = SourceSpan {
            start,
            end: start + character.len_utf8(),
        };
        decompose_compatible(character, |decomposed_character| {
            entries = entries.saturating_add(1);
            if entries <= MAX_FUZZY_PROJECTION_ENTRIES {
                decomposed.push(LabeledCharacter {
                    character: decomposed_character,
                    span,
                });
            }
        });
        if entries > MAX_FUZZY_PROJECTION_ENTRIES {
            return Err(EditFailure::FuzzyCapacity);
        }
    }

    // Match the normalization crate's stable canonical reordering while
    // preserving the source span carried by every decomposed scalar. The
    // `pending` window is the reorder buffer: a pathological run of
    // combining marks counts against the same entry bound rather than
    // growing a per-segment sort without limit.
    let mut ordered = Vec::with_capacity(decomposed.len());
    let mut pending: Vec<LabeledCharacter> = Vec::new();
    for labeled in decomposed {
        if canonical_combining_class(labeled.character) == 0 {
            pending.sort_by_key(|entry| canonical_combining_class(entry.character));
            ordered.append(&mut pending);
            ordered.push(labeled);
        } else {
            if pending.len() >= MAX_FUZZY_PROJECTION_ENTRIES {
                return Err(EditFailure::FuzzyCapacity);
            }
            pending.push(labeled);
        }
    }
    pending.sort_by_key(|entry| canonical_combining_class(entry.character));
    ordered.append(&mut pending);

    let mut normalized = Vec::with_capacity(ordered.len());
    let mut composee = None;
    let mut last_combining_class = None;
    let mut blocked: Vec<LabeledCharacter> = Vec::new();
    for labeled in ordered {
        let combining_class = canonical_combining_class(labeled.character);
        let Some(current) = composee else {
            if combining_class == 0 {
                composee = Some(labeled);
            } else {
                if normalized.len() >= MAX_FUZZY_PROJECTION_ENTRIES {
                    return Err(EditFailure::FuzzyCapacity);
                }
                normalized.push(labeled);
            }
            continue;
        };

        match last_combining_class {
            None => match compose(current.character, labeled.character) {
                Some(result) => {
                    composee = Some(LabeledCharacter {
                        character: result,
                        span: merge_spans(current.span, labeled.span),
                    });
                }
                None if combining_class == 0 => {
                    if normalized.len() >= MAX_FUZZY_PROJECTION_ENTRIES {
                        return Err(EditFailure::FuzzyCapacity);
                    }
                    normalized.push(current);
                    composee = Some(labeled);
                }
                None => {
                    if blocked.len() >= MAX_FUZZY_PROJECTION_ENTRIES {
                        return Err(EditFailure::FuzzyCapacity);
                    }
                    blocked.push(labeled);
                    last_combining_class = Some(combining_class);
                }
            },
            Some(previous_class) => {
                if previous_class >= combining_class {
                    if combining_class == 0 {
                        if normalized.len() >= MAX_FUZZY_PROJECTION_ENTRIES {
                            return Err(EditFailure::FuzzyCapacity);
                        }
                        normalized.push(current);
                        normalized.append(&mut blocked);
                        composee = Some(labeled);
                        last_combining_class = None;
                    } else {
                        if blocked.len() >= MAX_FUZZY_PROJECTION_ENTRIES {
                            return Err(EditFailure::FuzzyCapacity);
                        }
                        blocked.push(labeled);
                        last_combining_class = Some(combining_class);
                    }
                } else if let Some(result) = compose(current.character, labeled.character) {
                    composee = Some(LabeledCharacter {
                        character: result,
                        span: merge_spans(current.span, labeled.span),
                    });
                } else {
                    if blocked.len() >= MAX_FUZZY_PROJECTION_ENTRIES {
                        return Err(EditFailure::FuzzyCapacity);
                    }
                    blocked.push(labeled);
                    last_combining_class = Some(combining_class);
                }
            }
        }
    }
    if let Some(current) = composee {
        if normalized.len() >= MAX_FUZZY_PROJECTION_ENTRIES {
            return Err(EditFailure::FuzzyCapacity);
        }
        normalized.push(current);
    }
    normalized.append(&mut blocked);
    Ok(normalized)
}

fn merge_spans(left: SourceSpan, right: SourceSpan) -> SourceSpan {
    SourceSpan {
        start: left.start.min(right.start),
        end: left.end.max(right.end),
    }
}

fn normalize_to_lf(text: &str) -> String {
    text.replace("\r\n", "\n").replace('\r', "\n")
}

/// Normalizes one edit anchor into the fuzzy view. A `FuzzyCapacity`
/// projection propagates as the resource refusal it is — never a
/// `Missing` that would hide an allocation refusal.
fn normalize_for_fuzzy_match(text: &str) -> Result<String, EditFailure> {
    FuzzyProjection::new(text).map(|projection| projection.text)
}

fn fuzzy_character(character: char) -> char {
    match character {
        '\u{2018}' | '\u{2019}' | '\u{201A}' | '\u{201B}' => '\'',
        '\u{201C}' | '\u{201D}' | '\u{201E}' | '\u{201F}' => '"',
        '\u{2010}'..='\u{2015}' | '\u{2212}' => '-',
        '\u{00A0}' | '\u{2002}'..='\u{200A}' | '\u{202F}' | '\u{205F}' | '\u{3000}' => ' ',
        other => other,
    }
}
#[cfg(test)]
mod tests;
