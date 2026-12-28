//! Model-facing Bash receipts. Never open an output file during settlement.
use super::{
    BackgroundLifecycle, BackgroundRecord, JobId, ToolExecutionResult, ToolResultContent, jobs,
};
use std::fmt::Write as _;

const INLINE_BYTES: usize = 2048;
const FAILURE_TAIL_BYTES: usize = 1024;

pub(super) fn remember_prefix(prefix: &mut String, result: &ToolExecutionResult) {
    if let [ToolResultContent::Json { value }] = result.content.as_slice()
        && value["truncated"] == false
        && let Some(output) = value["output"].as_str()
        && output.len() <= INLINE_BYTES
        && output.len() > prefix.len()
    {
        output.clone_into(prefix);
    }
}

pub(super) struct BashNotice<'a> {
    pub command: &'a str,
    pub observed: &'a str,
}

impl<'a> BashNotice<'a> {
    pub fn from_record(record: &'a BackgroundRecord) -> Option<Self> {
        (record.tool_id.as_str() == "tool-bash").then(|| Self {
            command: record.bash.as_ref().map_or("", |bash| &bash.command),
            observed: &record.observed_prefix,
        })
    }

    pub fn append(
        &self,
        text: &mut String,
        id: JobId,
        state: BackgroundLifecycle,
        result: &ToolExecutionResult,
    ) {
        text.push_str("\n\nResult:\n");
        let command = self.command.trim();
        let line = command.lines().next().unwrap_or_default();
        let mut summary: String = line.chars().take(160).collect();
        if summary.len() != command.len() {
            summary.push('…');
        }
        if !summary.is_empty() {
            writeln!(text, "Command: {summary}").unwrap();
        }
        if let Some(code) = result.exit_code {
            write!(text, "exit code: {code}, ").unwrap();
        }
        if let Some(signal) = jobs::bash_value(result)
            .and_then(|v| v.get("signal"))
            .filter(|v| !v.is_null())
        {
            write!(text, "signal: {signal}, ").unwrap();
        }
        write!(
            text,
            "duration: {}.{:03}s",
            result.duration_ms / 1000,
            result.duration_ms % 1000
        )
        .unwrap();
        let output = jobs::bash_output(result);
        let truncated = result.truncation.as_ref().is_some_and(|t| t.truncated);
        let incomplete = matches!(
            result.managed_output.as_deref(),
            Some(
                crate::tools::types::ManagedOutputContinuation::Partial { .. }
                    | crate::tools::types::ManagedOutputContinuation::Unavailable { .. }
            )
        );
        let unread = if truncated {
            output
        } else {
            output.strip_prefix(self.observed).unwrap_or(output)
        };
        // Before spawn there may be no log or exit code. Keep the actual
        // failure reason and the capture's availability in that case.
        if result.exit_code.is_none()
            && output.is_empty()
            && state != BackgroundLifecycle::Succeeded
        {
            let diagnostics = result.project_with_content(&[]);
            if !diagnostics.is_empty() {
                write!(text, "\n{}", diagnostics.as_text()).unwrap();
                return;
            }
        }
        if !truncated
            && !incomplete
            && text.len() + "\nOutput:\n".len() + unread.len() <= INLINE_BYTES
        {
            if unread.is_empty() {
                text.push_str(if output.is_empty() {
                    "\nNo output."
                } else {
                    "\nNo new output."
                });
            } else {
                write!(text, "\nOutput:\n{unread}").unwrap();
            }
            return;
        }
        if let Some(bytes) = result
            .truncation
            .as_ref()
            .and_then(|info| info.original_bytes)
            .or_else(|| (!truncated && !incomplete).then_some(output.len() as u64))
        {
            write!(text, "\nOutput size: {bytes} bytes.").unwrap();
        }
        write!(text, "\nRead with job_output({{job_id:\"{id}\"}}).").unwrap();
        let diagnostics = result.project_with_content(&[]);
        if !diagnostics.is_empty() {
            write!(text, "\n{}", diagnostics.as_text()).unwrap();
        }
        if state != BackgroundLifecycle::Succeeded && !unread.is_empty() {
            let start = unread.ceil_char_boundary(unread.len().saturating_sub(FAILURE_TAIL_BYTES));
            write!(text, "\nOutput tail (truncated):\n{}", &unread[start..]).unwrap();
        }
    }
}
