//! Safe FTS5 query compiler that neutralizes operator injection and preserves CJK phrases.

use super::text::{is_combining_mark, replace_internal_sentinels, split_cjk};
use super::types::SearchError;

/// Maximum UTF-8 byte length accepted for a raw search query.
pub const MAX_QUERY_BYTES: usize = 1024;

/// Maximum number of parsed terms accepted in a raw search query.
pub const MAX_QUERY_TERMS: usize = 32;

/// Compiled FTS5 `MATCH` expressions derived from a validated user query.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CompiledQuery {
    pub strict_match: String,
    pub relaxed_match: Option<String>,
    pub term_count: usize,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Combinator {
    And,
    Or,
}

struct ParsedTerm {
    raw: String,
    quoted: bool,
    prefix: bool,
}

/// Compiles a raw query into safe quoted FTS5 phrases.
///
/// Returns `Ok(None)` when the query contains no searchable tokens.
///
/// # Errors
///
/// Returns [`SearchError::QueryTooLarge`] when the input exceeds
/// [`MAX_QUERY_BYTES`] or [`MAX_QUERY_TERMS`].
pub fn compile_query(raw: &str) -> Result<Option<CompiledQuery>, SearchError> {
    if raw.len() > MAX_QUERY_BYTES {
        return Err(SearchError::QueryTooLarge {
            bytes: raw.len(),
            terms: 0,
        });
    }

    // Replace sentinels with a non-whitespace separator so e.g. `压\0缩` stays one term
    // and gets a CJK gap token instead of splitting into `压 AND 缩`.
    let sanitized = replace_internal_sentinels(raw, '\u{FFFD}');
    let parsed_terms = parse_raw_terms(&sanitized);
    if parsed_terms.len() > MAX_QUERY_TERMS {
        return Err(SearchError::QueryTooLarge {
            bytes: raw.len(),
            terms: parsed_terms.len(),
        });
    }

    let mut compiled: Vec<(Option<Combinator>, String)> = Vec::new();
    let mut pending_or = false;

    for term in parsed_terms {
        if !term.quoted && term.raw == "OR" {
            if !compiled.is_empty() {
                pending_or = true;
            }
            continue;
        }

        let Some(phrase) = format_term_phrase(&term.raw, term.prefix) else {
            continue;
        };

        let combinator = if compiled.is_empty() {
            None
        } else if pending_or {
            pending_or = false;
            Some(Combinator::Or)
        } else {
            Some(Combinator::And)
        };
        compiled.push((combinator, phrase));
    }

    if compiled.is_empty() {
        return Ok(None);
    }

    let mut strict_match = String::new();
    let mut has_and = false;
    for (combinator, phrase) in &compiled {
        if let Some(op) = combinator {
            match op {
                Combinator::And => {
                    strict_match.push_str(" AND ");
                    has_and = true;
                }
                Combinator::Or => strict_match.push_str(" OR "),
            }
        }
        strict_match.push_str(phrase);
    }

    let relaxed_match = has_and.then(|| {
        compiled
            .iter()
            .map(|(_, phrase)| phrase.as_str())
            .collect::<Vec<_>>()
            .join(" OR ")
    });

    Ok(Some(CompiledQuery {
        strict_match,
        relaxed_match,
        term_count: compiled.len(),
    }))
}

/// Compiles a single term as one quoted FTS5 phrase for rare-term frequency counting.
///
/// # Errors
///
/// Returns [`SearchError::QueryTooLarge`] when `term` exceeds [`MAX_QUERY_BYTES`].
pub fn compile_single_term(term: &str) -> Result<Option<String>, SearchError> {
    if term.len() > MAX_QUERY_BYTES {
        return Err(SearchError::QueryTooLarge {
            bytes: term.len(),
            terms: 1,
        });
    }
    let sanitized = replace_internal_sentinels(term, '\u{FFFD}');
    Ok(format_term_phrase(&sanitized, false))
}

fn parse_raw_terms(input: &str) -> Vec<ParsedTerm> {
    let mut terms = Vec::new();
    let mut chars = input.char_indices().peekable();

    while let Some((_, ch)) = chars.peek().copied() {
        if ch.is_whitespace() {
            let _ = chars.next();
            continue;
        }
        if ch == '"' {
            let _ = chars.next();
            let mut raw = String::new();
            for (_, inner) in chars.by_ref() {
                if inner == '"' {
                    break;
                }
                raw.push(inner);
            }
            terms.push(ParsedTerm {
                raw,
                quoted: true,
                prefix: false,
            });
            continue;
        }

        let mut raw = String::new();
        while let Some((_, inner)) = chars.peek().copied() {
            if inner.is_whitespace() || inner == '"' {
                break;
            }
            raw.push(inner);
            let _ = chars.next();
        }
        let prefix = raw.ends_with('*')
            && raw
                .trim_end_matches('*')
                .chars()
                .any(|c| !c.is_whitespace());
        let trimmed = if prefix {
            raw.trim_end_matches('*').to_owned()
        } else {
            raw
        };
        terms.push(ParsedTerm {
            raw: trimmed,
            quoted: false,
            prefix,
        });
    }

    terms
}

fn format_term_phrase(raw: &str, prefix: bool) -> Option<String> {
    let segmented = split_cjk(raw);
    let tokens = extract_safe_tokens(&segmented);
    if tokens.is_empty() {
        return None;
    }
    let joined = tokens.join(" ");
    if prefix {
        Some(format!("\"{joined}\"*"))
    } else {
        Some(format!("\"{joined}\""))
    }
}

fn extract_safe_tokens(segmented: &str) -> Vec<&str> {
    let mut tokens = Vec::new();
    let mut start: Option<usize> = None;

    for (idx, ch) in segmented.char_indices() {
        if is_safe_token_char(ch) {
            if start.is_none() {
                start = Some(idx);
            }
        } else if let Some(tok_start) = start.take() {
            tokens.push(&segmented[tok_start..idx]);
        }
    }
    if let Some(tok_start) = start {
        tokens.push(&segmented[tok_start..]);
    }

    tokens
}

fn is_safe_token_char(ch: char) -> bool {
    ch.is_alphanumeric() || is_combining_mark(ch) || ch == '\u{E000}'
}
