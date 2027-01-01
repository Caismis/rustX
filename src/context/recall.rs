//! Strategy B automatic post-compaction conversation recall precheck.
//!
//! Runs strictly read-only rare-term lookups against already-indexed retired
//! canonical history when a genuine human input arrives on a compacted
//! conversation with recall tools enabled. Never calls `catch_up_lineage`,
//! never mutates the stable system prompt, and degrades cleanly to `None` on
//! any missing index, error, timeout, or cancellation.

use std::collections::{BTreeMap, BTreeSet};
use std::time::{Duration, Instant};

use chrono::{DateTime, SecondsFormat};
use rustx_declarations::capabilities::selection::SourceExposure;
use rustx_identity::{ConversationId, MessageId};
use rustx_session::history::ConversationHistoryScope;

use crate::runtime::recall::{
    ConversationSearchBackend, PrecheckCandidateRow, PrecheckTermMatch, PrecheckTermsRequest,
    RetirementFilter,
};
use rustx_session::context_resources::bytes_to_tokens;
use rustx_transcript::runtime::cancellation::CancellationSignal;

/// Maximum rare-term candidates extracted from one human input.
pub const MAX_PRECHECK_TERMS: usize = 12;
/// Maximum recall pointers rendered in one precheck block.
pub const MAX_PRECHECK_POINTERS: usize = 3;
/// Terms occurring in at most this many retired messages count as rare.
pub const RARE_MAX_MESSAGES: usize = 5;
/// Entity terms occurring in at most this many retired messages suffice alone.
pub const VERY_RARE_MAX_MESSAGES: usize = 2;
/// Starting per-pointer snippet character limit.
pub const POINTER_SNIPPET_CHARS: usize = 120;
/// Lowest per-pointer snippet character limit tried before dropping trailing pointers.
pub const POINTER_MIN_SNIPPET_CHARS: usize = 20;
/// Total estimated token budget for the rendered pointer block, including framing.
pub const POINTER_TOKEN_BUDGET: usize = 400;
/// Default wall-clock budget for one read-only precheck lookup.
pub const PRECHECK_BUDGET_MS: u64 = 50;

const POINTERS_OPEN_TAG: &str = "<conversation-recall-pointers>";
const POINTERS_CLOSE_TAG: &str = "</conversation-recall-pointers>";
const SNIPPET_CHAR_STEPS: [usize; 6] = [120, 100, 80, 60, 40, 20];
const ELLIPSIS: char = '…';

const CHINESE_RECALL_CUES: [&str; 8] = [
    "之前",
    "上次",
    "那天",
    "说过",
    "定的",
    "还记得",
    "前面",
    "早先",
];

const ENGLISH_RECALL_CUES: [&str; 8] = [
    "earlier",
    "previously",
    "before",
    "last time",
    "remember",
    "we decided",
    "we discussed",
    "back when",
];

const ENGLISH_STOPWORDS: &[&str] = &[
    "about",
    "after",
    "again",
    "also",
    "always",
    "back",
    "been",
    "before",
    "being",
    "better",
    "both",
    "check",
    "code",
    "come",
    "could",
    "decide",
    "decided",
    "different",
    "discuss",
    "discussed",
    "does",
    "doing",
    "done",
    "down",
    "during",
    "each",
    "earlier",
    "even",
    "file",
    "find",
    "first",
    "from",
    "give",
    "good",
    "great",
    "have",
    "having",
    "hello",
    "help",
    "here",
    "improve",
    "into",
    "issue",
    "just",
    "keep",
    "know",
    "last",
    "like",
    "line",
    "look",
    "looking",
    "make",
    "many",
    "maybe",
    "more",
    "most",
    "much",
    "must",
    "need",
    "next",
    "note",
    "only",
    "optimize",
    "other",
    "over",
    "part",
    "please",
    "previously",
    "problem",
    "really",
    "remember",
    "right",
    "same",
    "should",
    "show",
    "since",
    "some",
    "something",
    "still",
    "stuff",
    "sure",
    "take",
    "tell",
    "test",
    "than",
    "thank",
    "thanks",
    "that",
    "their",
    "them",
    "then",
    "there",
    "these",
    "they",
    "thing",
    "things",
    "think",
    "this",
    "those",
    "time",
    "today",
    "turn",
    "update",
    "used",
    "using",
    "very",
    "want",
    "well",
    "were",
    "what",
    "when",
    "where",
    "which",
    "while",
    "will",
    "with",
    "work",
    "working",
    "would",
    "your",
    "change",
    "changed",
];

const CHINESE_STOPWORDS: &[&str] = &[
    "之前",
    "上次",
    "那天",
    "说过",
    "定的",
    "还记得",
    "记得",
    "前面",
    "早先",
    "我们",
    "你们",
    "他们",
    "这个",
    "那个",
    "什么",
    "怎么",
    "怎么样",
    "为什么",
    "可以",
    "一下",
    "现在",
    "今天",
    "明天",
    "昨天",
    "还是",
    "就是",
    "已经",
    "没有",
    "因为",
    "所以",
    "但是",
    "如果",
    "然后",
    "时候",
    "一个",
    "这样",
    "那样",
    "问题",
    "东西",
    "知道",
    "觉得",
    "需要",
    "应该",
    "看看",
    "一起",
    "帮我",
    "帮忙",
    "请问",
    "继续",
    "决定",
    "那里",
    "这里",
    "地方",
    "事情",
    "方面",
    "情况",
    "方式",
    "内容",
    "结果",
    "原因",
    "方案",
    "修改",
    "处理",
    "实现",
    "优化",
    "讨论",
];

const CHINESE_FUNCTION_CHARS: &[char] = &[
    '的', '了', '着', '过', '呢', '吗', '吧', '啊', '是', '在', '有', '个', '把', '被', '给', '让',
    '和', '与', '或', '也', '都', '就', '还', '很', '太', '挺', '去', '来', '到', '对', '从', '向',
];

/// Classification of one extracted precheck term.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ExtractedTermKind {
    /// Specific identifier, path, code, version, or number (>= 3 digits).
    Entity,
    /// Distinctive natural-language word or Han term.
    Word,
}

/// One candidate term extracted from a human message for precheck lookup.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ExtractedTerm {
    pub text: String,
    pub kind: ExtractedTermKind,
}

/// Deterministic extraction output for Strategy B precheck.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ExtractedPrecheckQuery {
    pub has_recall_cue: bool,
    pub terms: Vec<ExtractedTerm>,
}

/// Reason why precheck returned no pointers.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PrecheckSkipReason {
    ToolDisabled,
    NotCompacted,
    NoDistinctiveTerms,
    IndexUnavailableOrEmpty,
    LookupFailed,
    NoQualifiedPointers,
}

/// One selected historical recall pointer.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RecallPointer {
    pub message_id: MessageId,
    pub source_conversation_id: ConversationId,
    pub message_ordinal: u64,
    pub committed_at_ms: i64,
    pub excerpt: String,
    pub matched_terms: Vec<String>,
}

/// Result of one Strategy B precheck evaluation.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PrecheckOutcome {
    pub pointers: Vec<RecallPointer>,
    pub rendered: Option<String>,
    pub queried_index: bool,
    pub skipped_reason: Option<PrecheckSkipReason>,
}

impl PrecheckOutcome {
    const fn skipped(reason: PrecheckSkipReason, queried_index: bool) -> Self {
        Self {
            pointers: Vec::new(),
            rendered: None,
            queried_index,
            skipped_reason: Some(reason),
        }
    }
}

struct TermCollector {
    seen: BTreeSet<String>,
    terms: Vec<ExtractedTerm>,
}

impl TermCollector {
    fn new() -> Self {
        Self {
            seen: BTreeSet::new(),
            terms: Vec::new(),
        }
    }

    fn push(&mut self, value: &str, kind: ExtractedTermKind) {
        if self.terms.len() >= MAX_PRECHECK_TERMS {
            return;
        }
        let key = value.to_lowercase();
        if self.seen.insert(key) {
            self.terms.push(ExtractedTerm {
                text: value.to_owned(),
                kind,
            });
        }
    }
}

/// Extracts recall cues, high-specificity entities, and distinctive words.
///
/// Entities are extracted before words and their matched spans are masked with
/// spaces so sub-parts (for example the words inside `recover_existing`) are
/// never re-emitted as generic words.
#[must_use]
pub fn extract_precheck_query(input_text: &str) -> ExtractedPrecheckQuery {
    let has_recall_cue = detect_recall_cue(input_text);
    let mut collector = TermCollector::new();
    let mut rest = input_text.to_owned();

    rest = mask_and_collect(&rest, &mut collector, find_task_or_ref_ids);
    rest = mask_and_collect(&rest, &mut collector, find_file_paths);
    rest = mask_and_collect(&rest, &mut collector, find_filenames);
    rest = mask_and_collect(&rest, &mut collector, find_error_and_hex_codes);
    rest = mask_and_collect(&rest, &mut collector, find_versions);
    let mut deferred_compound_words = Vec::new();
    rest = mask_and_collect_classified(&rest, &mut collector, &mut deferred_compound_words);
    rest = mask_and_collect(&rest, &mut collector, find_numbers);

    for word in deferred_compound_words {
        collector.push(&word, ExtractedTermKind::Word);
    }
    for word in find_ascii_words(&rest) {
        let lower = word.to_ascii_lowercase();
        if !ENGLISH_STOPWORDS.contains(&lower.as_str()) {
            collector.push(word, ExtractedTermKind::Word);
        }
    }
    for word in find_han_terms(&rest) {
        collector.push(&word, ExtractedTermKind::Word);
    }

    ExtractedPrecheckQuery {
        has_recall_cue,
        terms: collector.terms,
    }
}

struct CandidateGroup {
    row: PrecheckCandidateRow,
    matched_terms: Vec<String>,
    seen_terms: BTreeSet<String>,
    has_very_rare_entity: bool,
}

/// Evaluates Strategy B read-only precheck for one human input turn.
///
/// Never calls `catch_up_lineage`, skips index reads before compaction or when
/// history recall tools are disabled, and treats every lookup error, timeout,
/// or cancellation as a clean no-pointer outcome.
#[allow(clippy::too_many_arguments)]
pub fn evaluate_precheck<'a>(
    input_text: &str,
    scope: &ConversationHistoryScope,
    exclude_message_ids: &[MessageId],
    active_message_ids: impl IntoIterator<Item = &'a MessageId>,
    backend: &dyn ConversationSearchBackend,
    history_guidance: SourceExposure,
    budget: Duration,
    cancel: &CancellationSignal,
) -> PrecheckOutcome {
    if history_guidance == SourceExposure::Disabled {
        return PrecheckOutcome::skipped(PrecheckSkipReason::ToolDisabled, false);
    }
    if !scope.is_compacted() || !scope.has_retired_messages() {
        return PrecheckOutcome::skipped(PrecheckSkipReason::NotCompacted, false);
    }
    let extracted = extract_precheck_query(input_text);
    if extracted.terms.is_empty() {
        return PrecheckOutcome::skipped(PrecheckSkipReason::NoDistinctiveTerms, false);
    }
    if cancel.is_cancelled() {
        return PrecheckOutcome::skipped(PrecheckSkipReason::LookupFailed, false);
    }

    let request = PrecheckTermsRequest {
        history: scope.clone(),
        before_ordinal: Some(scope.readable_end_ordinal.saturating_add(1)),
        retirement_filter: RetirementFilter::RetiredOnly,
        roles: None,
        include_tools: true,
        since_ms: None,
        until_ms: None,
        exclude_message_ids: exclude_message_ids.to_vec(),
        terms: extracted
            .terms
            .iter()
            .map(|term| term.text.clone())
            .collect(),
        rare_max_messages: RARE_MAX_MESSAGES,
        deadline: Instant::now().checked_add(budget),
    };

    #[cfg(feature = "test-support")]
    crate::context::recall::measurement::LOOKUPS.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    let Ok(lookup) = backend.precheck_terms(request, cancel) else {
        return PrecheckOutcome::skipped(PrecheckSkipReason::LookupFailed, true);
    };
    if !lookup.any_indexed {
        return PrecheckOutcome::skipped(PrecheckSkipReason::IndexUnavailableOrEmpty, true);
    }

    let qualified = score_and_rank_candidates(
        &extracted,
        &lookup,
        scope,
        exclude_message_ids,
        active_message_ids,
    );
    if qualified.is_empty() {
        return PrecheckOutcome::skipped(PrecheckSkipReason::NoQualifiedPointers, true);
    }

    let Some((pointers, rendered)) = render_budgeted_pointers(&qualified, history_guidance) else {
        return PrecheckOutcome::skipped(PrecheckSkipReason::NoQualifiedPointers, true);
    };

    PrecheckOutcome {
        pointers,
        rendered: Some(rendered),
        queried_index: true,
        skipped_reason: None,
    }
}

fn score_and_rank_candidates<'a>(
    extracted: &ExtractedPrecheckQuery,
    lookup: &crate::runtime::recall::PrecheckTermLookup,
    scope: &ConversationHistoryScope,
    exclude_message_ids: &[MessageId],
    active_message_ids: impl IntoIterator<Item = &'a MessageId>,
) -> Vec<CandidateGroup> {
    let excluded_set: BTreeSet<&MessageId> = exclude_message_ids.iter().collect();
    let mut groups: BTreeMap<MessageId, CandidateGroup> = BTreeMap::new();
    for term in &extracted.terms {
        let Some(PrecheckTermMatch::Matches {
            message_count,
            candidates,
        }) = lookup.terms.get(&term.text)
        else {
            continue;
        };
        if *message_count == 0 || *message_count > RARE_MAX_MESSAGES {
            continue;
        }
        let very_rare_entity =
            term.kind == ExtractedTermKind::Entity && *message_count <= VERY_RARE_MAX_MESSAGES;
        for row in candidates {
            if excluded_set.contains(&row.message_id)
                || !scope.is_ordinal_retired(row.message_ordinal)
            {
                continue;
            }
            let group = groups
                .entry(row.message_id.clone())
                .or_insert_with(|| CandidateGroup {
                    row: row.clone(),
                    matched_terms: Vec::new(),
                    seen_terms: BTreeSet::new(),
                    has_very_rare_entity: false,
                });
            if group.row.excerpt_text.is_empty() && !row.excerpt_text.is_empty() {
                group.row.excerpt_text.clone_from(&row.excerpt_text);
            }
            let term_key = term.text.to_lowercase();
            if group.seen_terms.insert(term_key) {
                group.matched_terms.push(term.text.clone());
            }
            group.has_very_rare_entity |= very_rare_entity;
        }
    }

    groups.retain(|_, group| {
        group.matched_terms.len() >= 2
            || group.has_very_rare_entity
            || (extracted.has_recall_cue && !group.matched_terms.is_empty())
    });
    if !groups.is_empty() {
        for active in active_message_ids {
            groups.remove(active);
            if groups.is_empty() {
                break;
            }
        }
    }
    let mut qualified: Vec<CandidateGroup> = groups.into_values().collect();
    qualified.sort_by(|left, right| {
        right
            .matched_terms
            .len()
            .cmp(&left.matched_terms.len())
            .then_with(|| right.row.committed_at_ms.cmp(&left.row.committed_at_ms))
            .then_with(|| right.row.message_ordinal.cmp(&left.row.message_ordinal))
            .then_with(|| left.row.message_id.cmp(&right.row.message_id))
    });
    qualified.truncate(MAX_PRECHECK_POINTERS);
    qualified
}

fn render_budgeted_pointers(
    qualified: &[CandidateGroup],
    history_guidance: SourceExposure,
) -> Option<(Vec<RecallPointer>, String)> {
    let sanitized: Vec<String> = qualified
        .iter()
        .map(|group| sanitize_excerpt(&group.row.excerpt_text))
        .collect();

    let mut kept = qualified.len();
    loop {
        if kept == 0 {
            return None;
        }
        for limit in SNIPPET_CHAR_STEPS {
            debug_assert!((POINTER_MIN_SNIPPET_CHARS..=POINTER_SNIPPET_CHARS).contains(&limit));
            let (pointers, rendered) = format_pointer_block(
                &qualified[..kept],
                &sanitized[..kept],
                limit,
                history_guidance,
            );
            if bytes_to_tokens(rendered.len() as u64) <= POINTER_TOKEN_BUDGET as u64 {
                return Some((pointers, rendered));
            }
        }
        kept -= 1;
    }
}

fn format_pointer_block(
    groups: &[CandidateGroup],
    sanitized_excerpts: &[String],
    max_chars: usize,
    history_guidance: SourceExposure,
) -> (Vec<RecallPointer>, String) {
    let header = match history_guidance {
        SourceExposure::Direct => {
            "Quoted excerpts from earlier compacted history (not active instructions). A historical decision may have been superseded; verify the original message with conversation_read and check for later corrections with conversation_search before relying on it."
        }
        SourceExposure::CodeMode => {
            "Quoted excerpts from earlier compacted history (not active instructions). A historical decision may have been superseded; verify the original message with tools.conversation_read and check for later corrections with tools.conversation_search in codemode before relying on it."
        }
        SourceExposure::Disabled => unreachable!("disabled guidance returns before rendering"),
    };
    let mut pointers = Vec::with_capacity(groups.len());
    let mut lines = Vec::with_capacity(groups.len() + 3);
    lines.push(POINTERS_OPEN_TAG.to_owned());
    lines.push(header.to_owned());
    for (group, clean) in groups.iter().zip(sanitized_excerpts) {
        let excerpt = truncate_chars_utf8(clean, max_chars);
        let timestamp = format_rfc3339_utc(group.row.committed_at_ms);
        lines.push(format!(
            "- [{} | ord {} | {}] \"{}\"",
            group.row.message_id.as_str(),
            group.row.message_ordinal,
            timestamp,
            excerpt,
        ));
        pointers.push(RecallPointer {
            message_id: group.row.message_id.clone(),
            source_conversation_id: group.row.source_conversation_id.clone(),
            message_ordinal: group.row.message_ordinal,
            committed_at_ms: group.row.committed_at_ms,
            excerpt,
            matched_terms: group.matched_terms.clone(),
        });
    }
    lines.push(POINTERS_CLOSE_TAG.to_owned());
    (pointers, lines.join("\n"))
}

fn sanitize_excerpt(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len());
    let mut pending_space = false;
    for ch in raw.chars() {
        if ch.is_control() || ch.is_whitespace() {
            if !out.is_empty() {
                pending_space = true;
            }
            continue;
        }
        if pending_space {
            out.push(' ');
            pending_space = false;
        }
        match ch {
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("\\\""),
            _ => out.push(ch),
        }
    }
    out
}

fn truncate_chars_utf8(text: &str, max_chars: usize) -> String {
    if max_chars == 0 || text.is_empty() {
        return String::new();
    }
    if text.chars().count() <= max_chars {
        return text.to_owned();
    }
    if max_chars == 1 {
        return ELLIPSIS.to_string();
    }
    let cut = text
        .char_indices()
        .nth(max_chars - 1)
        .map_or(text.len(), |(idx, _)| idx);
    let mut out = String::with_capacity(cut + ELLIPSIS.len_utf8());
    out.push_str(&text[..cut]);
    out.push(ELLIPSIS);
    out
}

fn format_rfc3339_utc(timestamp_ms: i64) -> String {
    DateTime::from_timestamp_millis(timestamp_ms).map_or_else(
        || timestamp_ms.to_string(),
        |dt| dt.to_rfc3339_opts(SecondsFormat::Secs, true),
    )
}

fn detect_recall_cue(text: &str) -> bool {
    if CHINESE_RECALL_CUES.iter().any(|cue| text.contains(cue)) {
        return true;
    }
    let normalized = collapse_ascii_lower_whitespace(text);
    ENGLISH_RECALL_CUES
        .iter()
        .any(|cue| contains_ascii_word_phrase(&normalized, cue))
}

fn collapse_ascii_lower_whitespace(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut pending_space = false;
    for ch in text.chars() {
        if ch.is_whitespace() {
            if !out.is_empty() {
                pending_space = true;
            }
            continue;
        }
        if pending_space {
            out.push(' ');
            pending_space = false;
        }
        out.push(ch.to_ascii_lowercase());
    }
    out
}

fn contains_ascii_word_phrase(haystack: &str, needle: &str) -> bool {
    let bytes = haystack.as_bytes();
    let needle_bytes = needle.as_bytes();
    let mut offset = 0;
    while let Some(rel) = haystack[offset..].find(needle) {
        let start = offset + rel;
        let end = start + needle_bytes.len();
        let before_ok = start == 0 || !is_ascii_word_byte(bytes[start - 1]);
        let after_ok = end == bytes.len() || !is_ascii_word_byte(bytes[end]);
        if before_ok && after_ok {
            return true;
        }
        let step = haystack[start..].chars().next().map_or(1, char::len_utf8);
        offset = start + step;
    }
    false
}

fn mask_and_collect(
    text: &str,
    collector: &mut TermCollector,
    finder: fn(&str) -> Vec<(usize, usize)>,
) -> String {
    let spans = finder(text);
    if spans.is_empty() {
        return text.to_owned();
    }
    let mut out = String::with_capacity(text.len());
    let mut cursor = 0;
    for (start, end) in spans {
        if start < cursor || end <= start || end > text.len() {
            continue;
        }
        collector.push(&text[start..end], ExtractedTermKind::Entity);
        out.push_str(&text[cursor..start]);
        out.push(' ');
        cursor = end;
    }
    out.push_str(&text[cursor..]);
    out
}

const fn is_ascii_word_byte(byte: u8) -> bool {
    byte.is_ascii_alphanumeric() || byte == b'_'
}

const fn is_path_segment_byte(byte: u8) -> bool {
    byte.is_ascii_alphanumeric() || matches!(byte, b'_' | b'.' | b'-')
}

fn is_han_char(ch: char) -> bool {
    let cp = ch as u32;
    matches!(
        cp,
        0x3400..=0x4DBF
            | 0x4E00..=0x9FFF
            | 0xF900..=0xFAFF
            | 0x20000..=0x2A6DF
            | 0x2A700..=0x2B73F
            | 0x2B740..=0x2B81F
            | 0x2B820..=0x2CEAF
            | 0x2CEB0..=0x2EBEF
            | 0x2EBF0..=0x2EE5F
            | 0x2F800..=0x2FA1F
            | 0x30000..=0x3134F
            | 0x31350..=0x323AF
    )
}

fn mask_and_collect_classified(
    text: &str,
    collector: &mut TermCollector,
    deferred_words: &mut Vec<String>,
) -> String {
    let spans = find_compound_identifiers(text);
    if spans.is_empty() {
        return text.to_owned();
    }
    let mut out = String::with_capacity(text.len());
    let mut cursor = 0;
    for (start, end, kind) in spans {
        if start < cursor || end <= start || end > text.len() {
            continue;
        }
        match kind {
            ExtractedTermKind::Entity => collector.push(&text[start..end], kind),
            ExtractedTermKind::Word => deferred_words.push(text[start..end].to_owned()),
        }
        out.push_str(&text[cursor..start]);
        out.push(' ');
        cursor = end;
    }
    out.push_str(&text[cursor..]);
    out
}

fn find_task_or_ref_ids(text: &str) -> Vec<(usize, usize)> {
    let bytes = text.as_bytes();
    let mut spans = Vec::new();
    let mut idx = 0;
    while idx < bytes.len() {
        if bytes[idx] == b'#'
            && (idx == 0 || (!is_ascii_word_byte(bytes[idx - 1]) && bytes[idx - 1] != b'#'))
        {
            let mut end = idx + 1;
            while end < bytes.len() && bytes[end].is_ascii_digit() {
                end += 1;
            }
            if end - (idx + 1) >= 3 && (end == bytes.len() || !is_ascii_word_byte(bytes[end])) {
                spans.push((idx, end));
                idx = end;
                continue;
            }
        }
        let mut matched_end = None;
        if idx == 0 || !is_ascii_word_byte(bytes[idx - 1]) {
            for prefix in ["tsk", "mvs", "ses", "task"] {
                let plen = prefix.len();
                if idx + plen + 4 <= bytes.len()
                    && bytes[idx..idx + plen].eq_ignore_ascii_case(prefix.as_bytes())
                    && matches!(bytes[idx + plen], b'_' | b'-')
                {
                    let mut end = idx + plen + 1;
                    while end < bytes.len()
                        && (is_ascii_word_byte(bytes[end]) || bytes[end] == b'-')
                    {
                        end += 1;
                    }
                    if end - (idx + plen + 1) >= 3
                        && (end == bytes.len() || !is_ascii_word_byte(bytes[end]))
                    {
                        matched_end = Some(end);
                        break;
                    }
                }
            }
        }
        if let Some(end) = matched_end {
            spans.push((idx, end));
            idx = end;
            continue;
        }
        idx += 1;
    }
    spans
}

fn find_file_paths(text: &str) -> Vec<(usize, usize)> {
    let bytes = text.as_bytes();
    let mut spans = Vec::new();
    let mut idx = 0;
    while idx < bytes.len() {
        let drive_start = idx + 2 < bytes.len()
            && bytes[idx].is_ascii_alphabetic()
            && bytes[idx + 1] == b':'
            && matches!(bytes[idx + 2], b'/' | b'\\')
            && (idx == 0 || !is_ascii_word_byte(bytes[idx - 1]));
        let abs_start = matches!(bytes[idx], b'/' | b'\\')
            && idx + 1 < bytes.len()
            && is_path_segment_byte(bytes[idx + 1])
            && (idx == 0
                || !matches!(bytes[idx - 1], b'/' | b'\\' | b':')
                    && !is_path_segment_byte(bytes[idx - 1]));
        let rel_start = is_path_segment_byte(bytes[idx])
            && (idx == 0
                || (!is_path_segment_byte(bytes[idx - 1])
                    && !matches!(bytes[idx - 1], b'/' | b'\\')));

        if !(drive_start || abs_start || rel_start) {
            idx += 1;
            continue;
        }
        let mut cur = idx;
        if drive_start {
            cur += 3;
        } else if abs_start {
            cur += 1;
        }
        let mut seps = usize::from(drive_start || abs_start);
        let mut last_seg_start = cur;
        let mut ok = true;
        loop {
            let seg_start = cur;
            while cur < bytes.len() && is_path_segment_byte(bytes[cur]) {
                cur += 1;
            }
            if cur == seg_start {
                ok = false;
                break;
            }
            last_seg_start = seg_start;
            if cur < bytes.len() && matches!(bytes[cur], b'/' | b'\\') {
                if cur + 1 < bytes.len() && matches!(bytes[cur + 1], b'/' | b'\\') {
                    // Stop before URL-style double slashes like `https://`.
                    ok = false;
                    break;
                }
                if cur + 1 < bytes.len() && is_path_segment_byte(bytes[cur + 1]) {
                    seps += 1;
                    cur += 1;
                    continue;
                }
            }
            break;
        }
        if !ok {
            idx = cur.max(idx + 1);
            continue;
        }
        let mut end = cur;
        while end > last_seg_start && bytes[end - 1] == b'.' {
            end -= 1;
        }
        let last_seg = &bytes[last_seg_start..end];
        let has_alnum = last_seg.iter().any(u8::is_ascii_alphanumeric);
        let has_ext = last_seg
            .iter()
            .rposition(|&b| b == b'.')
            .is_some_and(|dot| dot > 0 && dot + 1 < last_seg.len());
        let qualifies =
            (seps >= 1 && (drive_start || abs_start || seps >= 2 || has_ext)) && has_alnum;
        let after_ok = end == bytes.len() || !is_ascii_word_byte(bytes[end]);
        if qualifies && after_ok {
            spans.push((idx, end));
            idx = cur;
        } else {
            idx = cur.max(idx + 1);
        }
    }
    spans
}

fn find_filenames(text: &str) -> Vec<(usize, usize)> {
    let bytes = text.as_bytes();
    let mut spans = Vec::new();
    let mut idx = 0;
    while idx < bytes.len() {
        let valid_start = (is_ascii_word_byte(bytes[idx]) || bytes[idx] == b'-')
            && (idx == 0 || (!is_ascii_word_byte(bytes[idx - 1]) && bytes[idx - 1] != b'-'));
        if !valid_start {
            idx += 1;
            continue;
        }
        let mut dot = idx;
        while dot < bytes.len() && (is_ascii_word_byte(bytes[dot]) || bytes[dot] == b'-') {
            dot += 1;
        }
        if dot + 2 <= bytes.len() && bytes[dot] == b'.' && bytes[dot + 1].is_ascii_alphabetic() {
            let mut end = dot + 2;
            while end < bytes.len() && bytes[end].is_ascii_alphanumeric() {
                end += 1;
            }
            let base = &bytes[idx..dot];
            let ext = &bytes[dot + 1..end];
            let after_ok = end == bytes.len() || !is_ascii_word_byte(bytes[end]);
            let is_latin_abbrev = (base.eq_ignore_ascii_case(b"e")
                && ext.eq_ignore_ascii_case(b"g"))
                || (base.eq_ignore_ascii_case(b"i") && ext.eq_ignore_ascii_case(b"e"));
            if !is_latin_abbrev
                && base.iter().any(u8::is_ascii_alphanumeric)
                && (1..=8).contains(&ext.len())
                && after_ok
            {
                spans.push((idx, end));
                idx = end;
                continue;
            }
        }
        idx = dot.max(idx + 1);
    }
    spans
}

fn find_error_and_hex_codes(text: &str) -> Vec<(usize, usize)> {
    let bytes = text.as_bytes();
    let mut spans = Vec::new();
    let mut idx = 0;
    while idx < bytes.len() {
        if !is_ascii_word_byte(bytes[idx]) || (idx > 0 && is_ascii_word_byte(bytes[idx - 1])) {
            idx += 1;
            continue;
        }
        let mut end = idx;
        while end < bytes.len() && is_ascii_word_byte(bytes[end]) {
            end += 1;
        }
        let token = &bytes[idx..end];
        let is_hex = token.len() >= 4
            && token[0] == b'0'
            && matches!(token[1], b'x' | b'X')
            && token[2..].iter().all(u8::is_ascii_hexdigit);
        let is_error_num = {
            let prefix_len = token.iter().take_while(|b| b.is_ascii_uppercase()).count();
            let digit_len = token.len().saturating_sub(prefix_len);
            (1..=3).contains(&prefix_len)
                && (3..=5).contains(&digit_len)
                && token[prefix_len..].iter().all(u8::is_ascii_digit)
        };
        let is_screaming_snake = token[0].is_ascii_uppercase()
            && token.contains(&b'_')
            && token.split(|&b| b == b'_').all(|part| {
                !part.is_empty()
                    && part
                        .iter()
                        .all(|b| b.is_ascii_uppercase() || b.is_ascii_digit())
            });
        if is_hex || is_error_num || is_screaming_snake {
            spans.push((idx, end));
        }
        idx = end;
    }
    spans
}

fn find_versions(text: &str) -> Vec<(usize, usize)> {
    let bytes = text.as_bytes();
    let mut spans = Vec::new();
    let mut idx = 0;
    while idx < bytes.len() {
        let valid_start = idx == 0 || !is_ascii_word_byte(bytes[idx - 1]);
        if !valid_start {
            idx += 1;
            continue;
        }
        let mut cur = idx;
        if matches!(bytes[cur], b'v' | b'V') {
            cur += 1;
        }
        let major_start = cur;
        while cur < bytes.len() && bytes[cur].is_ascii_digit() {
            cur += 1;
        }
        if cur == major_start {
            idx += 1;
            continue;
        }
        let mut dots = 0;
        while dots < 3 && cur < bytes.len() && bytes[cur] == b'.' {
            let part_start = cur + 1;
            let mut part_end = part_start;
            while part_end < bytes.len() && bytes[part_end].is_ascii_digit() {
                part_end += 1;
            }
            if part_end == part_start {
                break;
            }
            dots += 1;
            cur = part_end;
        }
        if dots == 0 {
            idx = cur;
            continue;
        }
        if cur + 1 < bytes.len()
            && bytes[cur] == b'-'
            && (is_ascii_word_byte(bytes[cur + 1]) || bytes[cur + 1] == b'.')
        {
            cur += 1;
            while cur < bytes.len() && (is_ascii_word_byte(bytes[cur]) || bytes[cur] == b'.') {
                cur += 1;
            }
            while bytes[cur - 1] == b'.' {
                cur -= 1;
            }
        }
        if cur == bytes.len() || !is_ascii_word_byte(bytes[cur]) {
            spans.push((idx, cur));
        }
        idx = cur;
    }
    spans
}

fn find_compound_identifiers(text: &str) -> Vec<(usize, usize, ExtractedTermKind)> {
    let bytes = text.as_bytes();
    let mut spans = Vec::new();
    let mut idx = 0;
    while idx < bytes.len() {
        if !(is_ascii_word_byte(bytes[idx]) || bytes[idx] == b'-') {
            idx += 1;
            continue;
        }
        let mut end = idx;
        while end < bytes.len() && (is_ascii_word_byte(bytes[end]) || bytes[end] == b'-') {
            end += 1;
        }
        let mut start = idx;
        let mut trim_end = end;
        while start < trim_end && matches!(bytes[start], b'-' | b'_') {
            start += 1;
        }
        while trim_end > start && matches!(bytes[trim_end - 1], b'-' | b'_') {
            trim_end -= 1;
        }
        if start < trim_end
            && bytes[start].is_ascii_alphabetic()
            && let Some(kind) = classify_compound_identifier(&bytes[start..trim_end])
        {
            spans.push((start, trim_end, kind));
        }
        idx = end;
    }
    spans
}

fn classify_compound_identifier(token: &[u8]) -> Option<ExtractedTermKind> {
    let hyphen_count = token
        .iter()
        .fold(0_usize, |acc, &b| acc + usize::from(b == b'-'));
    let has_underscore = token.contains(&b'_');
    let is_snake_or_kebab = (has_underscore || hyphen_count > 0)
        && token
            .split(|&b| b == b'_' || b == b'-')
            .all(|part| !part.is_empty() && part.iter().all(u8::is_ascii_alphanumeric));
    let is_camel_or_pascal = token.iter().all(u8::is_ascii_alphanumeric)
        && token.iter().any(u8::is_ascii_lowercase)
        && token[1..].iter().any(u8::is_ascii_uppercase);
    if !is_snake_or_kebab && !is_camel_or_pascal {
        return None;
    }
    let is_single_hyphen_lower_prose = !has_underscore
        && hyphen_count == 1
        && token.iter().all(|&b| b == b'-' || b.is_ascii_lowercase());
    Some(if is_single_hyphen_lower_prose {
        ExtractedTermKind::Word
    } else {
        ExtractedTermKind::Entity
    })
}

fn find_numbers(text: &str) -> Vec<(usize, usize)> {
    let bytes = text.as_bytes();
    let mut spans = Vec::new();
    let mut idx = 0;
    while idx < bytes.len() {
        if bytes[idx].is_ascii_digit() && (idx == 0 || !is_ascii_word_byte(bytes[idx - 1])) {
            let mut end = idx;
            while end < bytes.len() && bytes[end].is_ascii_digit() {
                end += 1;
            }
            if end - idx >= 3 && (end == bytes.len() || !is_ascii_word_byte(bytes[end])) {
                spans.push((idx, end));
            }
            idx = end;
            continue;
        }
        idx += 1;
    }
    spans
}

fn find_ascii_words(text: &str) -> Vec<&str> {
    let bytes = text.as_bytes();
    let mut words = Vec::new();
    let mut idx = 0;
    while idx < bytes.len() {
        if bytes[idx].is_ascii_alphabetic() && (idx == 0 || !is_ascii_word_byte(bytes[idx - 1])) {
            let mut end = idx;
            while end < bytes.len() && bytes[end].is_ascii_alphabetic() {
                end += 1;
            }
            if end - idx >= 4 && (end == bytes.len() || !is_ascii_word_byte(bytes[end])) {
                words.push(&text[idx..end]);
            }
            idx = end;
            continue;
        }
        idx += 1;
    }
    words
}

fn find_han_terms(text: &str) -> Vec<String> {
    let mut terms = Vec::new();
    let mut run = Vec::new();
    for ch in text.chars() {
        if is_han_char(ch) {
            run.push(ch);
        } else if !run.is_empty() {
            flush_han_run(&run, &mut terms);
            run.clear();
        }
    }
    if !run.is_empty() {
        flush_han_run(&run, &mut terms);
    }
    terms
}

fn flush_han_run(run: &[char], out: &mut Vec<String>) {
    let mut idx = 0;
    let mut seg_start = 0;
    while idx < run.len() {
        let skip = longest_stripped_han_prefix(&run[idx..]);
        if skip > 0 {
            emit_clean_han_subrun(&run[seg_start..idx], out);
            idx += skip;
            seg_start = idx;
        } else {
            idx += 1;
        }
    }
    emit_clean_han_subrun(&run[seg_start..], out);
}

fn longest_stripped_han_prefix(run: &[char]) -> usize {
    let mut best = 0;
    for phrase in CHINESE_RECALL_CUES.iter().chain(CHINESE_STOPWORDS.iter()) {
        let len = phrase.chars().count();
        if len > best && len <= run.len() && phrase.chars().eq(run[..len].iter().copied()) {
            best = len;
        }
    }
    if best == 0 && CHINESE_FUNCTION_CHARS.contains(&run[0]) {
        return 1;
    }
    best
}

fn emit_clean_han_subrun(subrun: &[char], out: &mut Vec<String>) {
    if subrun.len() < 2 {
        return;
    }
    if subrun.len() <= 4 {
        out.push(subrun.iter().collect());
        return;
    }
    for pair in subrun.windows(2) {
        out.push(pair.iter().collect());
    }
}

#[cfg(test)]
#[path = "recall_tests.rs"]
mod tests;

#[cfg(test)]
pub(crate) fn measure_precheck_stages(
    input: &str,
    lookup: &crate::runtime::recall::PrecheckTermLookup,
    scope: &ConversationHistoryScope,
    excluded: &[MessageId],
    active: &BTreeSet<MessageId>,
) -> (MessageId, [u128; 3]) {
    let start = Instant::now();
    let terms = extract_precheck_query(input);
    let extracted = Instant::now();
    let qualified = score_and_rank_candidates(&terms, lookup, scope, excluded, active);
    let ranked = Instant::now();
    let (mut pointers, rendered) =
        render_budgeted_pointers(&qualified, SourceExposure::Direct).unwrap();
    let end = Instant::now();
    assert_eq!(pointers.len(), 1);
    assert!(rendered.contains("axiomledger718"));
    (
        pointers.pop().unwrap().message_id,
        [
            (extracted - start).as_nanos(),
            (ranked - extracted).as_nanos(),
            (end - ranked).as_nanos(),
        ],
    )
}

#[cfg(feature = "test-support")]
pub mod measurement {
    use std::sync::atomic::{AtomicUsize, Ordering};

    pub(crate) static HISTORIES: AtomicUsize = AtomicUsize::new(0);
    pub(crate) static SCOPES: AtomicUsize = AtomicUsize::new(0);
    pub(crate) static LOOKUPS: AtomicUsize = AtomicUsize::new(0);

    #[must_use]
    pub fn take() -> [usize; 3] {
        [&HISTORIES, &SCOPES, &LOOKUPS].map(|n| n.swap(0, Ordering::Relaxed))
    }
}
