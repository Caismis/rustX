use std::collections::{BTreeMap, BTreeSet};
use std::fmt::Write as _;
use std::sync::OnceLock;

use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::capabilities::selection::SourceExposure;
use crate::model::structured::{ResponseSchema, STRUCTURED_OUTPUT_BYTES_MAX};
use crate::runtime::identity::MessageId;

pub(crate) const RENDERED_SUMMARY_BYTES_MAX: usize = 5 * STRUCTURED_OUTPUT_BYTES_MAX + 1024;
const MAX_RETRIEVAL_CUES: usize = 12;
const MAX_CUE_KEYWORDS: usize = 4;
const MAX_CUE_REFS: usize = 6;
const RETRIEVAL_CUES_HEADING: &str = "## Retrieval Cues";

/// Captured canonical provenance allowed to resolve summary `retrieval_cues[].message_refs`.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct SummaryCueProvenance {
    pub chunk_refs: BTreeMap<u32, MessageId>,
    pub carried_over_ids: BTreeSet<MessageId>,
}

/// Rendered summary Markdown paired with the canonical IDs validated inside its cues.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct RenderedSummary {
    pub text: String,
    pub validated_refs: BTreeSet<MessageId>,
}

pub(crate) fn response_schema() -> ResponseSchema {
    static SCHEMA: OnceLock<ResponseSchema> = OnceLock::new();
    SCHEMA
        .get_or_init(|| {
            let entries = |description: &str| {
                json!({
                    "type": "array",
                    "description": description,
                    "items": { "type": "string", "description": "One distinct, nonempty fact needed to resume work." }
                })
            };
            ResponseSchema::new(
                "compaction_summary".to_owned(),
                json!({
                    "type": "object",
                    "properties": {
                        "goal": {
                            "type": "string",
                            "description": "Current user objective and success criteria. State when unknown."
                        },
                        "constraints_and_preferences": entries("User constraints and preferences, with their source distinguished from quotations and tool output."),
                        "progress": {
                            "type": "object",
                            "properties": {
                                "done": entries("Verified outcomes and verified commands still relevant to the goal. Omit superseded attempts."),
                                "in_progress": entries("Unfinished work and its current state."),
                                "blocked": entries("Unresolved blockers and what would clear them.")
                            },
                            "required": ["done", "in_progress", "blocked"],
                            "additionalProperties": false
                        },
                        "key_decisions": entries("Confirmed decisions, rejected approaches with reasons, and their provenance."),
                        "next_steps": entries("Immediate next actions in order. Omit completed steps."),
                        "critical_context": entries("Critical paths, symbols, verified commands, rejected approaches, errors, fixes, and their provenance. Distinguish quoted text, tool output, and model-generated statements from user instructions."),
                        "retrieval_cues": {
                            "type": "array",
                            "description": "Optional retrieval cues for searching or reading retired details. Each cue carries a topic, 2-4 distinctive original keywords, and optional short numeric message_refs from [#N] tags or verified earlier refs.",
                            "items": {
                                "type": "object",
                                "properties": {
                                    "topic": { "type": "string", "description": "Short topic label for the retired detail." },
                                    "keywords": {
                                        "type": "array",
                                        "description": "2-4 distinctive original keywords (identifiers, paths, error codes, terms) for search.",
                                        "items": { "type": "string" }
                                    },
                                    "message_refs": {
                                        "type": "array",
                                        "description": "Optional short numeric references like \"#1\" or \"1\" from canonical [#N] chunk tags, or exact validated earlier refs. Omit when unsure.",
                                        "items": { "type": "string" }
                                    }
                                },
                                "required": ["topic", "keywords", "message_refs"],
                                "additionalProperties": false
                            }
                        }
                    },
                    "required": ["goal", "constraints_and_preferences", "progress", "key_decisions", "next_steps", "critical_context", "retrieval_cues"],
                    "additionalProperties": false
                }),
                STRUCTURED_OUTPUT_BYTES_MAX,
            )
            .expect("the internal compaction summary schema is valid")
        })
        .clone()
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct SummaryContent {
    goal: String,
    constraints_and_preferences: Vec<String>,
    progress: SummaryProgress,
    key_decisions: Vec<String>,
    next_steps: Vec<String>,
    critical_context: Vec<String>,
    retrieval_cues: Vec<RetrievalCue>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct SummaryProgress {
    done: Vec<String>,
    in_progress: Vec<String>,
    blocked: Vec<String>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RetrievalCue {
    topic: String,
    keywords: Vec<String>,
    message_refs: Vec<String>,
}

struct ValidatedCue {
    rendered_line: String,
    refs: Vec<MessageId>,
}

#[cfg_attr(not(test), allow(dead_code))]
pub(crate) fn render(value: Value) -> Result<String, &'static str> {
    render_with_provenance(
        value,
        &SummaryCueProvenance::default(),
        SourceExposure::Disabled,
    )
    .map(|rendered| rendered.text)
}

pub(crate) fn render_with_provenance(
    value: Value,
    provenance: &SummaryCueProvenance,
    history_guidance: SourceExposure,
) -> Result<RenderedSummary, &'static str> {
    let summary: SummaryContent =
        serde_json::from_value(value).map_err(|_| "invalid structured summary shape")?;
    validate_text(&summary.goal)?;
    for entries in [
        &summary.constraints_and_preferences,
        &summary.progress.done,
        &summary.progress.in_progress,
        &summary.progress.blocked,
        &summary.key_decisions,
        &summary.next_steps,
        &summary.critical_context,
    ] {
        for item in entries {
            validate_text(item)?;
        }
    }
    let cues = validate_cues(&summary.retrieval_cues, provenance)?;

    let mut result = String::new();
    result.push_str("## Goal\n\n");
    append_item(&mut result, &summary.goal);
    append_section(
        &mut result,
        "## Constraints & Preferences",
        &summary.constraints_and_preferences,
    );
    result.push_str("\n## Progress\n");
    append_section(&mut result, "### Done", &summary.progress.done);
    append_section(
        &mut result,
        "### In Progress",
        &summary.progress.in_progress,
    );
    append_section(&mut result, "### Blocked", &summary.progress.blocked);
    append_section(&mut result, "## Key Decisions", &summary.key_decisions);
    append_section(&mut result, "## Next Steps", &summary.next_steps);
    append_section(
        &mut result,
        "## Critical Context",
        &summary.critical_context,
    );
    if result.len() > RENDERED_SUMMARY_BYTES_MAX {
        return Err("rendered summary exceeds its Markdown byte limit");
    }

    let mut validated_refs = BTreeSet::new();
    if !cues.is_empty() {
        let mut header = String::new();
        let _ = write!(header, "\n{RETRIEVAL_CUES_HEADING}\n\n");
        match history_guidance {
            SourceExposure::Direct => {
                header.push_str(
                    "Use conversation_search and conversation_read to recover retired details.\n\n",
                );
            }
            SourceExposure::CodeMode => {
                header.push_str(
                    "Use tools.conversation_search and tools.conversation_read via codemode to recover retired details.\n\n",
                );
            }
            SourceExposure::Disabled => {}
        }
        if result.len() + header.len() + cues[0].rendered_line.len() <= RENDERED_SUMMARY_BYTES_MAX {
            result.push_str(&header);
            for cue in cues {
                if result.len() + cue.rendered_line.len() > RENDERED_SUMMARY_BYTES_MAX {
                    break;
                }
                result.push_str(&cue.rendered_line);
                validated_refs.extend(cue.refs);
            }
        }
    }

    Ok(RenderedSummary {
        text: result,
        validated_refs,
    })
}

/// Extracts candidate message IDs strictly from `| refs:` suffixes inside
/// `## Retrieval Cues`. Callers must verify every returned ID against
/// canonical conversation lineage before trusting it as provenance.
pub(crate) fn extract_rendered_cue_refs(summary_markdown: &str) -> BTreeSet<MessageId> {
    let mut candidates = BTreeSet::new();
    let mut in_retrieval_cues = false;
    for line in summary_markdown.lines() {
        if line == RETRIEVAL_CUES_HEADING {
            in_retrieval_cues = true;
            continue;
        }
        if !in_retrieval_cues {
            continue;
        }
        if line.starts_with("## ") || line.starts_with('<') {
            in_retrieval_cues = false;
            continue;
        }
        let Some(body) = line.strip_prefix("- ") else {
            continue;
        };
        let Some((_, refs_part)) = body.rsplit_once(" | refs: ") else {
            continue;
        };
        if refs_part.contains('|') {
            continue;
        }
        for token in refs_part.split(',') {
            let trimmed = token.trim();
            if !trimmed.is_empty() {
                candidates.insert(MessageId::new(trimmed));
            }
        }
    }
    candidates
}

fn validate_cues(
    raw_cues: &[RetrievalCue],
    provenance: &SummaryCueProvenance,
) -> Result<Vec<ValidatedCue>, &'static str> {
    let mut accepted = Vec::new();
    for cue in raw_cues {
        validate_text(&cue.topic)?;
        let mut keywords = Vec::new();
        let mut seen_keywords = BTreeSet::new();
        for keyword in &cue.keywords {
            let trimmed = keyword.trim();
            if trimmed.is_empty() {
                continue;
            }
            validate_text(trimmed)?;
            if seen_keywords.insert(trimmed.to_lowercase()) && keywords.len() < MAX_CUE_KEYWORDS {
                keywords.push(trimmed.to_owned());
            }
        }
        let mut refs = Vec::new();
        let mut seen_refs = BTreeSet::new();
        for raw_ref in &cue.message_refs {
            if let Some(id) = resolve_cue_ref(raw_ref, provenance)
                && is_renderable_ref_id(&id)
                && seen_refs.insert(id.clone())
            {
                refs.push(id);
                if refs.len() == MAX_CUE_REFS {
                    break;
                }
            }
        }
        if (keywords.is_empty() && refs.is_empty()) || accepted.len() >= MAX_RETRIEVAL_CUES {
            continue;
        }
        let mut rendered_line = String::from("- ");
        rendered_line.push_str(&escape_cue_field(&cue.topic));
        if !keywords.is_empty() {
            rendered_line.push_str(" | keywords: ");
            for (index, keyword) in keywords.iter().enumerate() {
                if index > 0 {
                    rendered_line.push_str(", ");
                }
                rendered_line.push_str(&escape_cue_field(keyword));
            }
        }
        if !refs.is_empty() {
            rendered_line.push_str(" | refs: ");
            for (index, id) in refs.iter().enumerate() {
                if index > 0 {
                    rendered_line.push_str(", ");
                }
                rendered_line.push_str(id.as_str());
            }
        }
        rendered_line.push('\n');
        accepted.push(ValidatedCue {
            rendered_line,
            refs,
        });
    }
    Ok(accepted)
}

fn resolve_cue_ref(raw: &str, provenance: &SummaryCueProvenance) -> Option<MessageId> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return None;
    }
    if let Some(digits) = trimmed.strip_prefix('#') {
        if !digits.is_empty() && digits.bytes().all(|byte| byte.is_ascii_digit()) {
            let number = digits.parse::<u32>().ok()?;
            return (number >= 1)
                .then(|| provenance.chunk_refs.get(&number).cloned())
                .flatten();
        }
        return None;
    }
    let candidate = MessageId::new(trimmed);
    let carried_match = provenance
        .carried_over_ids
        .contains(&candidate)
        .then_some(candidate);
    if trimmed.bytes().all(|byte| byte.is_ascii_digit()) {
        let chunk_match = trimmed
            .parse::<u32>()
            .ok()
            .filter(|&number| number >= 1)
            .and_then(|number| provenance.chunk_refs.get(&number).cloned());
        return match (chunk_match, carried_match) {
            (Some(chunk_id), Some(carried_id)) if chunk_id != carried_id => None,
            (Some(chunk_id), _) => Some(chunk_id),
            (None, Some(carried_id)) => Some(carried_id),
            (None, None) => None,
        };
    }
    carried_match
}

fn is_renderable_ref_id(id: &MessageId) -> bool {
    let text = id.as_str();
    !text.is_empty()
        && !text
            .chars()
            .any(|ch| ch == ',' || ch == '|' || ch.is_whitespace() || ch.is_control())
}

fn escape_cue_field(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut pending_space = false;
    for character in text.trim().chars() {
        if matches!(character, '\n' | '\r' | '\t') {
            pending_space = true;
            continue;
        }
        if pending_space {
            if !out.ends_with(' ') {
                out.push(' ');
            }
            pending_space = false;
        }
        match character {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '|' => out.push_str("&#124;"),
            '\\' | '`' => {
                out.push('\\');
                out.push(character);
            }
            _ => out.push(character),
        }
    }
    out
}

fn validate_text(text: &str) -> Result<(), &'static str> {
    if text.trim().is_empty() {
        return Err("structured summary text is empty");
    }
    if text
        .chars()
        .any(|character| character.is_control() && !matches!(character, '\n' | '\r' | '\t'))
    {
        return Err("structured summary text contains unsupported control characters");
    }
    Ok(())
}

fn append_section(output: &mut String, heading: &str, entries: &[String]) {
    let _ = write!(output, "\n{heading}\n\n");
    if entries.is_empty() {
        output.push_str("- None recorded.\n");
    } else {
        for entry in entries {
            append_item(output, entry);
        }
    }
}

fn append_item(output: &mut String, text: &str) {
    for (index, line) in text.trim().lines().enumerate() {
        output.push_str(if index == 0 { "- " } else { "  " });
        let mut at_line_start = true;
        for character in line.chars() {
            match character {
                '&' => output.push_str("&amp;"),
                '<' => output.push_str("&lt;"),
                '>' => output.push_str("&gt;"),
                '\\' | '`' => {
                    output.push('\\');
                    output.push(character);
                }
                '#' | '-' | '+' | '*' if at_line_start => {
                    output.push('\\');
                    output.push(character);
                }
                _ => output.push(character),
            }
            if !character.is_whitespace() {
                at_line_start = false;
            }
        }
        output.push('\n');
    }
}

#[cfg(test)]
mod tests {
    use serde_json::{Value, json};

    use super::{STRUCTURED_OUTPUT_BYTES_MAX, render, response_schema};

    fn example() -> Value {
        json!({
            "goal": "Complete the task",
            "constraints_and_preferences": ["User: keep the existing interface"],
            "progress": {"done": ["Inspected source"], "in_progress": [], "blocked": []},
            "key_decisions": ["User accepted the design"],
            "next_steps": ["Run checks", "Report results"],
            "critical_context": ["Tool output: src/example.rs"],
            "retrieval_cues": []
        })
    }

    #[test]
    fn validates_schema_and_renders_stable_markdown_in_field_order() {
        let value = response_schema()
            .validate_output(&example().to_string())
            .unwrap();
        assert_eq!(
            render(value).unwrap(),
            "## Goal\n\n- Complete the task\n\n## Constraints & Preferences\n\n- User: keep the existing interface\n\n## Progress\n\n### Done\n\n- Inspected source\n\n### In Progress\n\n- None recorded.\n\n### Blocked\n\n- None recorded.\n\n## Key Decisions\n\n- User accepted the design\n\n## Next Steps\n\n- Run checks\n- Report results\n\n## Critical Context\n\n- Tool output: src/example.rs\n"
        );
    }

    #[test]
    fn refuses_shape_errors_and_complete_json_contract_violations() {
        let schema = response_schema();
        for text in [
            "",
            "{} {}",
            "[]",
            "{}",
            "```json\n{}\n```",
            r#"{"goal": 3}"#,
        ] {
            assert!(schema.validate_output(text).is_err(), "{text}");
        }
        let mut extra = example();
        extra["extra"] = json!("unexpected");
        assert!(schema.validate_output(&extra.to_string()).is_err());
        assert!(render(extra).is_err());
    }

    #[test]
    fn applies_finite_domain_limits_and_rejects_blank_or_control_text() {
        for item in ["  \n".to_owned(), "bad\u{1b}control".to_owned()] {
            let mut value = example();
            value["next_steps"] = json!([item]);
            assert!(render(value).is_err());
        }
        let mut value = example();
        value["goal"] = json!(" ");
        assert!(render(value).is_err());
        let mut value = example();
        value["progress"]["done"] = json!(vec!["item"; 65]);
        value["critical_context"] = json!(["x".repeat(4097)]);
        let checked = response_schema()
            .validate_output(&value.to_string())
            .unwrap();
        assert_eq!(render(checked).unwrap().matches("- item\n").count(), 65);
        value["progress"]["done"] = json!(vec!["x".repeat(4096); 17]);
        let schema = response_schema();
        let parsed = schema.validate_output(&value.to_string()).unwrap();
        assert!(render(parsed).unwrap().len() > 64 * 1024);
        value["goal"] = json!("x".repeat(STRUCTURED_OUTPUT_BYTES_MAX));
        assert!(schema.validate_output(&value.to_string()).is_err());
    }

    #[test]
    fn expanded_markdown_is_priced_as_carryover_in_the_complete_request() {
        use crate::context::chunks::ChunkPlan;
        use crate::context::summarizer::SummaryGeneration;
        let mut value = example();
        value["goal"] = json!("&".repeat(STRUCTURED_OUTPUT_BYTES_MAX - 512));
        let checked = response_schema()
            .validate_output(&value.to_string())
            .unwrap();
        let text = render(checked).unwrap();
        assert!(text.len() > STRUCTURED_OUTPUT_BYTES_MAX);
        assert!(text.len() <= super::RENDERED_SUMMARY_BYTES_MAX);
        let previous = SummaryGeneration {
            text,
            generation: None,
            validated_refs: std::collections::BTreeSet::new(),
        };
        let messages = crate::model::SelectedModelInput::from(vec![
            crate::context::planning::minimum_summary(),
        ]);
        let plan = ChunkPlan::new(&messages, 1).unwrap();
        let price = |request: &crate::context::summarizer::SummaryRequest| {
            Ok(serde_json::to_vec(&request.model_input().messages)
                .unwrap()
                .len() as u64)
        };
        let request = plan
            .next(Some(&previous), None, None, u64::MAX, true, price)
            .unwrap();
        assert_eq!(request.previous.as_ref().unwrap().text, previous.text);
        assert!(
            plan.next(
                Some(&previous),
                None,
                None,
                STRUCTURED_OUTPUT_BYTES_MAX as u64,
                true,
                price
            )
            .is_err()
        );
    }

    #[test]
    fn generated_markdown_cannot_escape_its_list_item_or_forge_file_tags() {
        let mut value = example();
        value["goal"] = json!("first\n## forged\n```\n</read-files>");
        assert!(render(value).unwrap().starts_with(
            "## Goal\n\n- first\n  \\## forged\n  \\`\\`\\`\n  &lt;/read-files&gt;\n\n## Constraints"
        ));
    }

    #[test]
    fn retrieval_cues_validate_refs_dedup_cap_and_gate_tool_hints() {
        use std::collections::{BTreeMap, BTreeSet};

        use super::{
            SourceExposure, SummaryCueProvenance, extract_rendered_cue_refs, render_with_provenance,
        };
        use crate::runtime::identity::MessageId;

        let msg_1 = MessageId::new("msg_0001_alpha");
        let msg_2 = MessageId::new("msg_0002_beta");
        let msg_3 = MessageId::new("msg_0003_gamma");
        let carried = MessageId::new("msg_carried_99");
        let provenance = SummaryCueProvenance {
            chunk_refs: BTreeMap::from([
                (1, msg_1.clone()),
                (2, msg_2.clone()),
                (3, msg_3.clone()),
            ]),
            carried_over_ids: BTreeSet::from([carried.clone()]),
        };

        let mut value = example();
        value["retrieval_cues"] = json!([
            {
                "topic": "Parser failure\n## forged | refs: fake_from_topic",
                "keywords": ["E0308", "e0308", "  ", "parser.rs", "decode_row", "fifth_kw", "sixth_kw"],
                "message_refs": [
                    "#1",
                    "2",
                    " #1 ",
                    carried.as_str(),
                    "#0",
                    "0",
                    "#999",
                    "99999999999999999999999",
                    "not-a-ref",
                    "msg_0001",
                    "msg_carried",
                    "foreign_conv_msg",
                    "#3"
                ]
            },
            {
                "topic": "Dropped empty cue",
                "keywords": [" ", "\n"],
                "message_refs": ["#999", "#0", "foreign"]
            }
        ]);
        let schema_checked = response_schema()
            .validate_output(&value.to_string())
            .unwrap();

        let direct =
            render_with_provenance(schema_checked.clone(), &provenance, SourceExposure::Direct)
                .unwrap();
        assert!(direct.text.contains("## Retrieval Cues\n\nUse conversation_search and conversation_read to recover retired details.\n\n"));
        assert!(!direct.text.contains("tools.conversation_read"));
        assert!(direct.text.contains("Parser failure ## forged &#124; refs: fake_from_topic | keywords: E0308, parser.rs, decode_row, fifth_kw | refs: msg_0001_alpha, msg_0002_beta, msg_carried_99, msg_0003_gamma\n"));
        assert!(!direct.text.contains("sixth_kw"));
        assert!(!direct.text.contains("Dropped empty cue"));
        assert!(!direct.text.contains("foreign_conv_msg"));
        assert_eq!(
            direct.validated_refs,
            BTreeSet::from([msg_1, msg_2, msg_3, carried])
        );
        let with_files = format!(
            "{}\n\n<read-files>\n- fake | refs: should_be_ignored\n</read-files>\n",
            direct.text
        );
        assert_eq!(
            extract_rendered_cue_refs(&with_files),
            direct.validated_refs
        );

        let code_mode = render_with_provenance(
            schema_checked.clone(),
            &provenance,
            SourceExposure::CodeMode,
        )
        .unwrap();
        assert!(code_mode.text.contains(
            "Use tools.conversation_search and tools.conversation_read via codemode to recover retired details."
        ));

        let disabled =
            render_with_provenance(schema_checked, &provenance, SourceExposure::Disabled).unwrap();
        assert!(!disabled.text.contains("conversation_read"));
        assert!(!disabled.text.contains("conversation_search"));

        // Zero usable cues omit ## Retrieval Cues altogether.
        let mut empty_cues = example();
        empty_cues["retrieval_cues"] = json!([
            {"topic": "Unusable", "keywords": [], "message_refs": ["#999", "foreign"]}
        ]);
        let rendered_empty =
            render_with_provenance(empty_cues, &provenance, SourceExposure::Direct).unwrap();
        assert!(!rendered_empty.text.contains("## Retrieval Cues"));
        assert!(!rendered_empty.text.contains("conversation_read"));
        assert!(rendered_empty.validated_refs.is_empty());
    }

    #[test]
    fn retrieval_cues_enforce_cue_ref_and_byte_caps_and_schema_descriptions() {
        use std::collections::{BTreeMap, BTreeSet};

        use super::{
            MAX_CUE_REFS, MAX_RETRIEVAL_CUES, RENDERED_SUMMARY_BYTES_MAX, SourceExposure,
            SummaryCueProvenance, render_with_provenance,
        };
        use crate::runtime::identity::MessageId;

        let schema = response_schema();
        let props = &schema.schema()["properties"];
        let required = schema.schema()["required"].as_array().unwrap();
        assert!(required.iter().any(|v| v == "retrieval_cues"));
        assert!(
            props["progress"]["properties"]["done"]["description"]
                .as_str()
                .unwrap()
                .contains("verified commands")
        );
        assert!(
            props["key_decisions"]["description"]
                .as_str()
                .unwrap()
                .contains("rejected approaches")
        );
        assert!(
            props["critical_context"]["description"]
                .as_str()
                .unwrap()
                .contains("rejected approaches")
        );

        let mut chunk_refs = BTreeMap::new();
        for n in 1..=10u32 {
            chunk_refs.insert(n, MessageId::new(format!("msg_{n}")));
        }
        let provenance = SummaryCueProvenance {
            chunk_refs,
            carried_over_ids: BTreeSet::new(),
        };
        let cues: Vec<Value> = (0..15)
            .map(|i| {
                json!({
                    "topic": format!("Topic {i}"),
                    "keywords": [format!("kw_{i}")],
                    "message_refs": (1..=9).map(|n| format!("#{n}")).collect::<Vec<_>>()
                })
            })
            .collect();
        let mut value = example();
        value["retrieval_cues"] = Value::Array(cues);
        let rendered =
            render_with_provenance(value, &provenance, SourceExposure::Disabled).unwrap();
        assert_eq!(
            rendered.text.matches("\n- Topic ").count(),
            MAX_RETRIEVAL_CUES
        );
        assert_eq!(rendered.validated_refs.len(), MAX_CUE_REFS);
        for n in 1..=MAX_CUE_REFS {
            assert!(
                rendered
                    .validated_refs
                    .contains(&MessageId::new(format!("msg_{n}")))
            );
        }
        assert!(!rendered.validated_refs.contains(&MessageId::new("msg_7")));

        // Near RENDERED_SUMMARY_BYTES_MAX, trailing cues drop cleanly and validated_refs matches emitted cues.
        let mut near_cap = example();
        let filler = "a".repeat(RENDERED_SUMMARY_BYTES_MAX - 520);
        near_cap["goal"] = json!(filler);
        near_cap["retrieval_cues"] = json!([
            {"topic": "Kept", "keywords": ["k1"], "message_refs": ["#1"]},
            {"topic": "Dropped", "keywords": ["k2".repeat(300)], "message_refs": ["#2"]}
        ]);
        let capped =
            render_with_provenance(near_cap, &provenance, SourceExposure::Disabled).unwrap();
        assert!(capped.text.len() <= RENDERED_SUMMARY_BYTES_MAX);
        assert!(capped.text.contains("- Kept"));
        assert!(!capped.text.contains("- Dropped"));
        assert_eq!(
            capped.validated_refs,
            BTreeSet::from([MessageId::new("msg_1")])
        );
    }

    #[test]
    fn resolve_cue_ref_handles_all_digit_carried_over_id_ambiguity_and_reduce_step() {
        use std::collections::{BTreeMap, BTreeSet};

        use super::{SummaryCueProvenance, resolve_cue_ref};
        use crate::runtime::identity::MessageId;

        let collision = SummaryCueProvenance {
            chunk_refs: BTreeMap::from([(2, MessageId::new("msg_chunk_two"))]),
            carried_over_ids: BTreeSet::from([MessageId::new("2")]),
        };
        assert_eq!(
            resolve_cue_ref("#2", &collision),
            Some(MessageId::new("msg_chunk_two"))
        );
        assert_eq!(resolve_cue_ref("2", &collision), None);

        let agree = SummaryCueProvenance {
            chunk_refs: BTreeMap::from([(2, MessageId::new("2"))]),
            carried_over_ids: BTreeSet::from([MessageId::new("2")]),
        };
        assert_eq!(resolve_cue_ref("2", &agree), Some(MessageId::new("2")));

        let reduce_only = SummaryCueProvenance {
            chunk_refs: BTreeMap::new(),
            carried_over_ids: BTreeSet::from([MessageId::new("2")]),
        };
        assert_eq!(
            resolve_cue_ref("2", &reduce_only),
            Some(MessageId::new("2"))
        );
        assert_eq!(resolve_cue_ref("#2", &reduce_only), None);
        assert_eq!(resolve_cue_ref("#abc", &reduce_only), None);
    }
}
