//! Allowlisted extraction of searchable text from canonical conversation records.

use std::path::Path;

use rustx_durable::history::PhysicalMessageRecord;
use rustx_types::message::types::{
    AssistantContentBlock, ContentBlockIndex, InboundKind, MessageBlock, ToolMessageBlock,
    UserContentBlock,
};
use rustx_types::runtime::identity::{SessionId, ToolId};
use rustx_types::tools::types::{
    CODE_MODE_TOOL_ID, ToolCall, ToolExecutionResult, ToolExecutionStatus, ToolResultContent,
};
use serde_json::Value;

use super::types::{
    DocumentPartKind, ExtractedSearchDocument, SearchMessageRole, ToolOccurrenceAnchor,
};

const MAX_TOOL_METADATA_CHARS: usize = 512;
const MAX_TOOL_STATUS_CHARS: usize = 256;
const RECALL_TOOL_NAMES: &[&str] = &["conversation_read", "conversation_search"];

/// Extracts all allowlisted searchable documents from one canonical message record.
#[must_use]
pub fn extract_documents(
    session_id: &SessionId,
    record: &PhysicalMessageRecord,
) -> Vec<ExtractedSearchDocument> {
    match &record.message {
        MessageBlock::User(user) => extract_user_documents(session_id, record, user),
        MessageBlock::Assistant(assistant) => {
            extract_assistant_documents(session_id, record, assistant)
        }
        MessageBlock::Tool(tool) => extract_tool_result(session_id, record, tool)
            .into_iter()
            .collect(),
    }
}

fn extract_user_documents(
    session_id: &SessionId,
    record: &PhysicalMessageRecord,
    user: &rustx_types::message::types::UserMessageBlock,
) -> Vec<ExtractedSearchDocument> {
    if matches!(user.kind, InboundKind::Context(_)) {
        return Vec::new();
    }
    let mut docs = Vec::new();
    for (idx, block) in user.content.iter().enumerate() {
        let Ok(part_index) = u32::try_from(idx) else {
            break;
        };
        let (part_kind, text) = match block {
            UserContentBlock::Text(text) => (DocumentPartKind::Text, text.text.as_str()),
            UserContentBlock::UploadedFile(upload) => {
                (DocumentPartKind::UploadName, upload.name.as_str())
            }
            UserContentBlock::File(file) => {
                let Some(name) = file.name.as_deref() else {
                    continue;
                };
                (DocumentPartKind::UploadName, name)
            }
            UserContentBlock::RuntimeArchive(_) | UserContentBlock::Image(_) => continue,
        };
        let trimmed = text.trim();
        if trimmed.is_empty() {
            continue;
        }
        docs.push(ExtractedSearchDocument {
            session_id: session_id.clone(),
            source_conversation_id: record.source_conversation_id.clone(),
            entry_id: record.entry_id,
            message_ordinal: record.message_ordinal,
            message_id: user.id.clone(),
            anchor_message_id: user.id.clone(),
            committed_at_ms: record.committed_at_ms,
            role: SearchMessageRole::User,
            part_kind,
            part_index,
            tool_name: None,
            tool_id: None,
            tool_call_id: None,
            tool_occurrence: None,
            plain_text: trimmed.to_owned(),
        });
    }
    docs
}

fn extract_assistant_documents(
    session_id: &SessionId,
    record: &PhysicalMessageRecord,
    assistant: &rustx_types::message::types::AssistantMessageBlock,
) -> Vec<ExtractedSearchDocument> {
    let mut docs = Vec::new();
    for (idx, block) in assistant.content.iter().enumerate() {
        let Ok(part_index) = u32::try_from(idx) else {
            break;
        };
        match block {
            AssistantContentBlock::Text(text) => {
                push_assistant_text(
                    &mut docs, session_id, record, assistant, part_index, &text.text,
                );
            }
            AssistantContentBlock::Refusal(refusal) => {
                push_assistant_text(
                    &mut docs,
                    session_id,
                    record,
                    assistant,
                    part_index,
                    &refusal.text,
                );
            }
            AssistantContentBlock::ToolCall(call) => {
                let block_index = ContentBlockIndex::new(part_index);
                if should_exclude_tool_call(record, block_index, call) {
                    continue;
                }
                let Some(plain_text) = extract_tool_call_text(call) else {
                    continue;
                };
                docs.push(ExtractedSearchDocument {
                    session_id: session_id.clone(),
                    source_conversation_id: record.source_conversation_id.clone(),
                    entry_id: record.entry_id,
                    message_ordinal: record.message_ordinal,
                    message_id: assistant.id.clone(),
                    anchor_message_id: assistant.id.clone(),
                    committed_at_ms: record.committed_at_ms,
                    role: SearchMessageRole::Assistant,
                    part_kind: DocumentPartKind::ToolCall,
                    part_index,
                    tool_name: Some(call.name.clone()),
                    tool_id: Some(call.tool_id.clone()),
                    tool_call_id: Some(call.id.clone()),
                    tool_occurrence: Some(ToolOccurrenceAnchor {
                        assistant_message_id: assistant.id.clone(),
                        block_index,
                    }),
                    plain_text,
                });
            }
            AssistantContentBlock::Reasoning(_) | AssistantContentBlock::Image(_) => {}
        }
    }
    docs
}

fn push_assistant_text(
    docs: &mut Vec<ExtractedSearchDocument>,
    session_id: &SessionId,
    record: &PhysicalMessageRecord,
    assistant: &rustx_types::message::types::AssistantMessageBlock,
    part_index: u32,
    raw: &str,
) {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return;
    }
    docs.push(ExtractedSearchDocument {
        session_id: session_id.clone(),
        source_conversation_id: record.source_conversation_id.clone(),
        entry_id: record.entry_id,
        message_ordinal: record.message_ordinal,
        message_id: assistant.id.clone(),
        anchor_message_id: assistant.id.clone(),
        committed_at_ms: record.committed_at_ms,
        role: SearchMessageRole::Assistant,
        part_kind: DocumentPartKind::Text,
        part_index,
        tool_name: None,
        tool_id: None,
        tool_call_id: None,
        tool_occurrence: None,
        plain_text: trimmed.to_owned(),
    });
}

/// Returns true when a tool ID or exposed tool name identifies conversation recall tools.
#[must_use]
pub fn is_recall_tool(tool_id: &ToolId, tool_name: &str) -> bool {
    is_recall_identifier(tool_id.as_str()) || is_recall_identifier(tool_name)
}

fn is_recall_identifier(raw: &str) -> bool {
    let normalized = normalize_tool_key(raw);
    RECALL_TOOL_NAMES.contains(&normalized.as_str())
}

fn normalize_tool_key(raw: &str) -> String {
    let lower = raw.trim().to_ascii_lowercase();
    let stripped = lower
        .strip_prefix("native.")
        .or_else(|| lower.strip_prefix("tool-"))
        .unwrap_or(&lower);
    stripped.replace('-', "_")
}

fn has_recall_child(record: &PhysicalMessageRecord, block_index: ContentBlockIndex) -> bool {
    record
        .programmatic_child_tool_ids
        .get(&block_index)
        .is_some_and(|children| children.iter().any(|child| is_recall_tool(child, "")))
}

fn should_exclude_tool_call(
    record: &PhysicalMessageRecord,
    block_index: ContentBlockIndex,
    call: &ToolCall,
) -> bool {
    if is_recall_tool(&call.tool_id, &call.name) {
        return true;
    }
    if call.tool_id.as_str() == CODE_MODE_TOOL_ID {
        return has_recall_child(record, block_index) || json_mentions_recall(&call.arguments);
    }
    false
}

fn should_exclude_tool_result(record: &PhysicalMessageRecord, tool: &ToolMessageBlock) -> bool {
    if is_recall_tool(&tool.tool_id, "") {
        return true;
    }
    if tool.tool_id.as_str() == CODE_MODE_TOOL_ID {
        return has_recall_child(record, tool.occurrence.block_index)
            || tool_result_mentions_recall(&tool.result);
    }
    false
}

/// Returns the owning tool occurrence anchor when a tool result record is excluded
/// as a recall tool or recall-mediating Code Mode call.
#[must_use]
pub fn excluded_recall_tool_occurrence(
    record: &PhysicalMessageRecord,
) -> Option<ToolOccurrenceAnchor> {
    let MessageBlock::Tool(tool) = &record.message else {
        return None;
    };
    should_exclude_tool_result(record, tool).then(|| ToolOccurrenceAnchor {
        assistant_message_id: tool.occurrence.assistant_message_id.clone(),
        block_index: tool.occurrence.block_index,
    })
}

fn tool_result_mentions_recall(result: &ToolExecutionResult) -> bool {
    let status_mentions = match &result.status {
        ToolExecutionStatus::Success | ToolExecutionStatus::TimedOut => false,
        ToolExecutionStatus::Failed { error } => str_mentions_recall(error),
        ToolExecutionStatus::Denied { reason } => str_mentions_recall(reason),
        ToolExecutionStatus::Cancelled { reason, .. } => {
            str_mentions_recall(&format!("{reason:?}"))
        }
        ToolExecutionStatus::OutcomeUnknown { detail } => str_mentions_recall(detail),
    };
    status_mentions
        || result.content.iter().any(|block| match block {
            ToolResultContent::Text(text) => str_mentions_recall(&text.text),
            ToolResultContent::Json { value } => json_mentions_recall(value),
            ToolResultContent::File(_) | ToolResultContent::Image(_) => false,
        })
}

fn json_mentions_recall(value: &Value) -> bool {
    match value {
        Value::String(text) => str_mentions_recall(text),
        Value::Array(items) => items.iter().any(json_mentions_recall),
        Value::Object(map) => map
            .iter()
            .any(|(key, val)| str_mentions_recall(key) || json_mentions_recall(val)),
        Value::Null | Value::Bool(_) | Value::Number(_) => false,
    }
}

fn str_mentions_recall(text: &str) -> bool {
    let lower = text.to_ascii_lowercase();
    RECALL_TOOL_NAMES
        .iter()
        .any(|name| lower.contains(name) || lower.contains(&name.replace('_', "-")))
}

fn extract_tool_call_text(call: &ToolCall) -> Option<String> {
    let mut parts = Vec::new();
    let name = call.name.trim();
    if !name.is_empty() {
        parts.push(name.to_owned());
    }

    let id_key = normalize_tool_key(call.tool_id.as_str());
    let name_key = normalize_tool_key(&call.name);
    let keys = [id_key.as_str(), name_key.as_str()];

    if keys.iter().any(|k| matches!(*k, "read" | "write" | "edit")) {
        collect_string_fields(&call.arguments, &["path", "file_path"], &mut parts);
    } else if keys
        .iter()
        .any(|k| matches!(*k, "ls" | "find" | "grep" | "search"))
    {
        collect_string_fields(
            &call.arguments,
            &["path", "pattern", "query", "glob", "include"],
            &mut parts,
        );
    } else if keys.contains(&"bash") {
        collect_string_fields(&call.arguments, &["description"], &mut parts);
    } else if keys.iter().any(|k| matches!(*k, "todo_write" | "todo")) {
        collect_todo_fields(&call.arguments, &mut parts);
    } else if keys.iter().any(|k| {
        matches!(*k, "get_goal" | "create_goal" | "update_goal")
            || k.starts_with("schedule_")
            || k.starts_with("agent__")
            || k.starts_with("fleet__")
            || k.starts_with("session__")
    }) {
        collect_string_fields(
            &call.arguments,
            &[
                "title",
                "name",
                "task_name",
                "role",
                "subject",
                "goal_id",
                "schedule_id",
            ],
            &mut parts,
        );
    } else if keys.iter().any(|k| matches!(*k, "codemode" | "run_code")) {
        collect_string_fields(&call.arguments, &["description", "summary"], &mut parts);
    }
    // Unknown and MCP tools keep only call.name and omit all unreviewed argument fields.

    let joined = parts.join(" ");
    sanitize_and_cap(&joined, MAX_TOOL_METADATA_CHARS)
}

fn collect_string_fields(value: &Value, fields: &[&str], out: &mut Vec<String>) {
    let Some(obj) = value.as_object() else {
        return;
    };
    for field in fields {
        if let Some(text) = obj.get(*field).and_then(Value::as_str) {
            let trimmed = text.trim();
            if !trimmed.is_empty() {
                out.push(trimmed.to_owned());
            }
        }
    }
}

fn collect_todo_fields(value: &Value, out: &mut Vec<String>) {
    let Some(obj) = value.as_object() else {
        return;
    };
    collect_string_fields(value, &["title", "subject", "content"], out);
    for list_key in ["todos", "tasks", "items"] {
        if let Some(items) = obj.get(list_key).and_then(Value::as_array) {
            for item in items {
                collect_string_fields(item, &["title", "subject", "content"], out);
                if out.iter().map(String::len).sum::<usize>() >= MAX_TOOL_METADATA_CHARS * 2 {
                    return;
                }
            }
        }
    }
}

fn extract_tool_result(
    session_id: &SessionId,
    record: &PhysicalMessageRecord,
    tool: &ToolMessageBlock,
) -> Option<ExtractedSearchDocument> {
    if should_exclude_tool_result(record, tool) {
        return None;
    }

    let mut parts = Vec::new();
    match &tool.result.status {
        ToolExecutionStatus::Success => {}
        ToolExecutionStatus::Failed { error } => {
            if let Some(summary) =
                sanitize_and_cap(&format!("failed: {error}"), MAX_TOOL_STATUS_CHARS)
            {
                parts.push(summary);
            }
        }
        ToolExecutionStatus::Denied { reason } => {
            if let Some(summary) =
                sanitize_and_cap(&format!("denied: {reason}"), MAX_TOOL_STATUS_CHARS)
            {
                parts.push(summary);
            }
        }
        ToolExecutionStatus::Cancelled { reason, .. } => {
            if let Some(summary) =
                sanitize_and_cap(&format!("cancelled: {reason:?}"), MAX_TOOL_STATUS_CHARS)
            {
                parts.push(summary);
            }
        }
        ToolExecutionStatus::TimedOut => parts.push("timed out".to_owned()),
        ToolExecutionStatus::OutcomeUnknown { detail } => {
            if let Some(summary) =
                sanitize_and_cap(&format!("outcome unknown: {detail}"), MAX_TOOL_STATUS_CHARS)
            {
                parts.push(summary);
            }
        }
    }

    for artifact in &tool.result.artifacts {
        if let Some(name) = artifact.name.as_deref()
            && let Some(clean) = sanitize_and_cap(name, MAX_TOOL_METADATA_CHARS)
        {
            parts.push(clean);
        }
    }

    for delivery in &tool.result.deliveries {
        let file_name = Path::new(&delivery.path)
            .file_name()
            .and_then(|name| name.to_str())
            .unwrap_or_else(|| delivery.path.rsplit(['/', '\\']).next().unwrap_or(""));
        if let Some(clean) = sanitize_and_cap(file_name, MAX_TOOL_METADATA_CHARS) {
            parts.push(clean);
        }
    }

    if let Some(workflow) = &tool.result.workflow {
        let wf_summary = workflow.run_id.as_ref().map_or_else(
            || format!("workflow: {}", workflow.workflow_id),
            |run_id| {
                format!(
                    "workflow: {} invocation {}",
                    workflow.workflow_id, run_id.invocation
                )
            },
        );
        if let Some(clean) = sanitize_and_cap(&wf_summary, MAX_TOOL_METADATA_CHARS) {
            parts.push(clean);
        }
    }

    if parts.is_empty() {
        return None;
    }

    let plain_text = sanitize_and_cap(&parts.join(" | "), MAX_TOOL_METADATA_CHARS)?;
    Some(ExtractedSearchDocument {
        session_id: session_id.clone(),
        source_conversation_id: record.source_conversation_id.clone(),
        entry_id: record.entry_id,
        message_ordinal: record.message_ordinal,
        message_id: tool.id.clone(),
        anchor_message_id: tool.occurrence.assistant_message_id.clone(),
        committed_at_ms: record.committed_at_ms,
        role: SearchMessageRole::Tool,
        part_kind: DocumentPartKind::ToolResult,
        part_index: tool.occurrence.block_index.get(),
        tool_name: None,
        tool_id: Some(tool.tool_id.clone()),
        tool_call_id: Some(tool.tool_call_id.clone()),
        tool_occurrence: Some(ToolOccurrenceAnchor {
            assistant_message_id: tool.occurrence.assistant_message_id.clone(),
            block_index: tool.occurrence.block_index,
        }),
        plain_text,
    })
}

fn sanitize_and_cap(raw: &str, max_chars: usize) -> Option<String> {
    let redacted = redact_secrets(raw);
    let cleaned = super::text::sanitize_input_text(&redacted);
    let trimmed = cleaned.trim();
    if trimmed.is_empty() || max_chars == 0 {
        return None;
    }
    let mut end = trimmed.len();
    if trimmed.chars().count() > max_chars
        && let Some((byte_idx, _)) = trimmed.char_indices().nth(max_chars)
    {
        end = byte_idx;
    }
    let capped = trimmed[..end].trim();
    (!capped.is_empty()).then(|| capped.to_owned())
}

/// Redacts common credential headers, key-value secrets, token prefixes, JWTs, PEM blocks, and URL userinfo.
#[must_use]
pub fn redact_secrets(input: &str) -> String {
    let step0 = redact_pem_blocks(input);
    let step1 = redact_auth_schemes(&step0);
    let step2 = redact_kv_secrets(&step1);
    let step3 = redact_url_credentials(&step2);
    redact_token_prefixes(&step3)
}

fn redact_pem_blocks(input: &str) -> String {
    const BEGIN_PREFIX: &str = "-----BEGIN ";
    const END_PREFIX: &str = "-----END ";
    const DASHES: &str = "-----";

    let mut out = String::with_capacity(input.len());
    let mut rest = input;

    while let Some(rel_start) = rest.find(BEGIN_PREFIX) {
        out.push_str(&rest[..rel_start]);
        let after_begin = &rest[rel_start..];
        let header_content = &after_begin[BEGIN_PREFIX.len()..];
        let Some(header_end_rel) = header_content.find(DASHES) else {
            out.push_str(BEGIN_PREFIX);
            rest = header_content;
            continue;
        };
        let label = &header_content[..header_end_rel];
        if !label.to_ascii_uppercase().contains("PRIVATE KEY") {
            let advance = BEGIN_PREFIX.len() + header_end_rel + DASHES.len();
            out.push_str(&after_begin[..advance]);
            rest = &after_begin[advance..];
            continue;
        }
        out.push_str("[REDACTED]");
        let body = &header_content[header_end_rel + DASHES.len()..];
        let end_marker = format!("{END_PREFIX}{label}{DASHES}");
        if let Some(end_rel) = body.find(&end_marker) {
            rest = &body[end_rel + end_marker.len()..];
        } else if let Some(generic_end) = body.find(END_PREFIX) {
            let tail = &body[generic_end + END_PREFIX.len()..];
            if let Some(close_rel) = tail.find(DASHES) {
                rest = &tail[close_rel + DASHES.len()..];
            } else {
                return out;
            }
        } else {
            return out;
        }
    }

    out.push_str(rest);
    out
}

fn redact_auth_schemes(input: &str) -> String {
    let bytes = input.as_bytes();
    let mut out = String::with_capacity(input.len());
    let mut idx = 0;

    while idx < bytes.len() {
        let rest = &input[idx..];
        if is_key_start(input, idx)
            && let Some(next_idx) =
                try_redact_header(input, idx, "authorization", is_auth_header_end, &mut out)
                    .or_else(|| {
                        try_redact_header(input, idx, "set-cookie", is_cookie_header_end, &mut out)
                    })
                    .or_else(|| {
                        try_redact_header(input, idx, "cookie", is_cookie_header_end, &mut out)
                    })
        {
            idx = next_idx;
            continue;
        }
        let matched_scheme =
            ["bearer ", "bearer=", "basic ", "basic="]
                .into_iter()
                .find(|scheme| {
                    rest.len() >= scheme.len()
                        && rest[..scheme.len()].eq_ignore_ascii_case(scheme)
                        && is_token_start(input, idx)
                });
        if let Some(scheme) = matched_scheme {
            let scheme_len = scheme.len();
            out.push_str(&input[idx..idx + scheme_len]);
            let mut cursor = idx + scheme_len;
            while cursor < bytes.len() && bytes[cursor].is_ascii_whitespace() {
                out.push(bytes[cursor] as char);
                cursor += 1;
            }
            if cursor < bytes.len() && !is_delimiter(bytes[cursor]) {
                out.push_str("[REDACTED]");
                while cursor < bytes.len() && !is_delimiter(bytes[cursor]) {
                    cursor += 1;
                }
            }
            idx = cursor;
            continue;
        }
        let ch = rest.chars().next().expect("idx < bytes.len()");
        out.push(ch);
        idx += ch.len_utf8();
    }

    out
}

fn try_redact_header(
    input: &str,
    idx: usize,
    header_name: &str,
    is_end: fn(u8) -> bool,
    out: &mut String,
) -> Option<usize> {
    let bytes = input.as_bytes();
    let rest = &input[idx..];
    if rest.len() < header_name.len()
        || !rest[..header_name.len()].eq_ignore_ascii_case(header_name)
    {
        return None;
    }
    let mut sep = idx + header_name.len();
    while sep < bytes.len() && bytes[sep] == b' ' {
        sep += 1;
    }
    if sep >= bytes.len() || bytes[sep] != b':' {
        return None;
    }
    out.push_str(&input[idx..=sep]);
    let mut val_start = sep + 1;
    while val_start < bytes.len() && matches!(bytes[val_start], b' ' | b'\t') {
        out.push(bytes[val_start] as char);
        val_start += 1;
    }
    if val_start >= bytes.len() || is_end(bytes[val_start]) {
        return Some(val_start);
    }
    out.push_str("[REDACTED]");
    let mut val_end = val_start;
    while val_end < bytes.len() && !is_end(bytes[val_end]) {
        val_end += 1;
    }
    Some(val_end)
}

fn redact_kv_secrets(input: &str) -> String {
    const SECRET_SUFFIXES: &[&str] = &["_KEY", "_TOKEN", "_SECRET", "_PASSWORD", "_PASSWD"];
    const SECRET_EXACT: &[&str] = &[
        "KEY",
        "TOKEN",
        "SECRET",
        "PASSWORD",
        "PASSWD",
        "APIKEY",
        "ACCESSTOKEN",
        "REFRESHTOKEN",
        "CLIENTSECRET",
        "DBPASSWORD",
        "AUTHORIZATION",
    ];
    const CAMEL_SUFFIXES: &[&str] = &["Key", "Token", "Secret", "Password", "Passwd"];

    let bytes = input.as_bytes();
    let mut out = String::with_capacity(input.len());
    let mut idx = 0;

    while idx < bytes.len() {
        if (bytes[idx].is_ascii_alphanumeric() || bytes[idx] == b'_') && is_key_start(input, idx) {
            let mut key_end = idx;
            while key_end < bytes.len()
                && (bytes[key_end].is_ascii_alphanumeric() || bytes[key_end] == b'_')
            {
                key_end += 1;
            }
            let key = &input[idx..key_end];
            let upper = key.to_ascii_uppercase();
            let is_secret_key = SECRET_EXACT.contains(&upper.as_str())
                || SECRET_SUFFIXES.iter().any(|suffix| upper.ends_with(suffix))
                || CAMEL_SUFFIXES.iter().any(|suffix| key.ends_with(suffix));

            if is_secret_key {
                let mut sep = key_end;
                if sep < bytes.len()
                    && (bytes[sep] == b'"' || bytes[sep] == b'\'')
                    && idx > 0
                    && bytes[idx - 1] == bytes[sep]
                {
                    sep += 1;
                }
                while sep < bytes.len() && bytes[sep] == b' ' {
                    sep += 1;
                }
                if sep < bytes.len() && (bytes[sep] == b'=' || bytes[sep] == b':') {
                    out.push_str(&input[idx..=sep]);
                    let mut val_start = sep + 1;
                    while val_start < bytes.len() && bytes[val_start] == b' ' {
                        out.push(' ');
                        val_start += 1;
                    }
                    if val_start < bytes.len()
                        && (bytes[val_start] == b'"' || bytes[val_start] == b'\'')
                    {
                        let quote = bytes[val_start];
                        out.push(quote as char);
                        out.push_str("[REDACTED]");
                        let mut val_end = val_start + 1;
                        while val_end < bytes.len() {
                            if bytes[val_end] == b'\\' && val_end + 1 < bytes.len() {
                                val_end += 2;
                                continue;
                            }
                            if bytes[val_end] == quote {
                                out.push(quote as char);
                                val_end += 1;
                                break;
                            }
                            val_end += 1;
                        }
                        idx = val_end;
                        continue;
                    }
                    if val_start < bytes.len() && !is_delimiter(bytes[val_start]) {
                        out.push_str("[REDACTED]");
                        let mut val_end = val_start;
                        while val_end < bytes.len() && !is_delimiter(bytes[val_end]) {
                            val_end += 1;
                        }
                        idx = val_end;
                        continue;
                    }
                }
            }
        }
        let ch = input[idx..].chars().next().expect("idx < bytes.len()");
        out.push(ch);
        idx += ch.len_utf8();
    }

    out
}

fn redact_url_credentials(input: &str) -> String {
    let bytes = input.as_bytes();
    let mut out = String::with_capacity(input.len());
    let mut idx = 0;

    while idx < bytes.len() {
        let rest = &input[idx..];
        let after_scheme = input[..idx].ends_with("://");
        if (after_scheme || is_token_start(input, idx))
            && let Some(at_rel) = find_userinfo_at(rest, after_scheme)
        {
            out.push_str("[REDACTED]");
            idx += at_rel;
            continue;
        }
        let ch = rest.chars().next().expect("idx < bytes.len()");
        out.push(ch);
        idx += ch.len_utf8();
    }

    out
}

fn find_userinfo_at(rest: &str, after_scheme: bool) -> Option<usize> {
    let bytes = rest.as_bytes();
    let mut colon_seen = false;
    let mut idx = 0;
    while idx < bytes.len() {
        let b = bytes[idx];
        if b == b'@' {
            let valid_user_pass = colon_seen && idx > 2;
            let valid_single_token = after_scheme && idx > 0;
            return ((valid_user_pass || valid_single_token) && idx + 1 < bytes.len())
                .then_some(idx);
        }
        if b == b':' {
            if idx == 0 {
                return None;
            }
            colon_seen = true;
            idx += 1;
            continue;
        }
        if b.is_ascii_whitespace() || matches!(b, b'/' | b'?' | b'#' | b'"' | b'\'' | b',' | b';') {
            return None;
        }
        idx += 1;
    }
    None
}

fn redact_token_prefixes(input: &str) -> String {
    const PREFIXES: &[(&str, usize)] = &[
        ("sk_live_", 4),
        ("sk_test_", 4),
        ("rk_live_", 4),
        ("rk_test_", 4),
        ("github_pat_", 4),
        ("glpat-", 4),
        ("sk-", 4),
        ("ghp_", 4),
        ("gho_", 4),
        ("AKIA", 4),
        ("AIza", 4),
        ("xox", 4),
    ];

    let bytes = input.as_bytes();
    let mut out = String::with_capacity(input.len());
    let mut idx = 0;

    while idx < bytes.len() {
        let rest = &input[idx..];
        if is_token_start(input, idx) {
            if let Some(jwt_len) = jwt_token_len(rest) {
                out.push_str("[REDACTED]");
                idx += jwt_len;
                continue;
            }
            if let Some((prefix, min_tail)) =
                PREFIXES.iter().find(|(prefix, _)| rest.starts_with(prefix))
            {
                let mut end = idx + prefix.len();
                while end < bytes.len() && is_secret_token_char(bytes[end]) {
                    end += 1;
                }
                if end - (idx + prefix.len()) >= *min_tail {
                    out.push_str("[REDACTED]");
                    idx = end;
                    continue;
                }
            }
        }
        let ch = rest.chars().next().expect("idx < bytes.len()");
        out.push(ch);
        idx += ch.len_utf8();
    }

    out
}

fn jwt_token_len(rest: &str) -> Option<usize> {
    if !rest.starts_with("eyJ") {
        return None;
    }
    let bytes = rest.as_bytes();
    let mut idx = 3;
    while idx < bytes.len() && is_base64url_char(bytes[idx]) {
        idx += 1;
    }
    if idx < 4
        || idx + 4 >= bytes.len()
        || bytes[idx] != b'.'
        || !rest[idx + 1..].starts_with("eyJ")
    {
        return None;
    }
    idx += 4;
    let payload_start = idx;
    while idx < bytes.len() && is_base64url_char(bytes[idx]) {
        idx += 1;
    }
    if idx == payload_start || idx + 1 >= bytes.len() || bytes[idx] != b'.' {
        return None;
    }
    idx += 1;
    let sig_start = idx;
    while idx < bytes.len() && is_base64url_char(bytes[idx]) {
        idx += 1;
    }
    (idx > sig_start).then_some(idx)
}

const fn is_base64url_char(byte: u8) -> bool {
    byte.is_ascii_alphanumeric() || matches!(byte, b'_' | b'-')
}

const fn is_auth_header_end(byte: u8) -> bool {
    matches!(
        byte,
        b'\r' | b'\n' | b',' | b';' | b'"' | b'\'' | b')' | b']' | b'}'
    )
}

const fn is_cookie_header_end(byte: u8) -> bool {
    matches!(byte, b'\r' | b'\n' | b'"' | b'\'' | b')' | b']' | b'}')
}

fn is_token_start(input: &str, byte_idx: usize) -> bool {
    if byte_idx == 0 {
        return true;
    }
    let Some(prev) = input[..byte_idx].chars().next_back() else {
        return true;
    };
    !prev.is_ascii_alphanumeric() && prev != '_' && prev != '-'
}

fn is_key_start(input: &str, byte_idx: usize) -> bool {
    if byte_idx == 0 {
        return true;
    }
    let Some(prev) = input[..byte_idx].chars().next_back() else {
        return true;
    };
    !prev.is_ascii_alphanumeric() && prev != '_'
}

const fn is_delimiter(byte: u8) -> bool {
    byte.is_ascii_whitespace() || matches!(byte, b'"' | b'\'' | b',' | b';' | b')' | b']' | b'}')
}

const fn is_secret_token_char(byte: u8) -> bool {
    byte.is_ascii_alphanumeric() || matches!(byte, b'_' | b'-' | b'.')
}
