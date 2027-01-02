//! Sparse permission-mode reminders (Issue #544 §10).
//!
//! Emitted only on first context, effective mode change, or successful
//! compaction activation. Eligibility is consumed at successful native
//! model-request-start / context commit — not earlier.

use rustx_declarations::runtime::permission::mode::ExecutionPermissionMode as ApprovalMode;

/// Bounded reminder text for the frozen execution-permission mode.
#[must_use]
pub fn permission_reminder_text(mode: ApprovalMode) -> String {
    match mode {
        ApprovalMode::Plan => "Execution permission mode: plan. By default, read and plan only. Write and Edit may change workspace-root PLAN.md. Bash must be read-only.",
        ApprovalMode::Automatic => "Execution permission mode: automatic. Routine workspace edits, development commands and configured MCP tools usually run directly. Other operations may require approval.",
        ApprovalMode::FullAccess => "Execution permission mode: full_access. Default operations are allowed. Explicit resource restrictions and required approvals still apply.",
    }.to_owned()
}

/// Request-start consumption retained across admitted executions.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PermissionReminderState {
    /// Frozen mode for this admitted execution.
    pub mode: ApprovalMode,
    consumed: Option<ApprovalMode>,
}

impl PermissionReminderState {
    /// Reminder eligibility for one admitted execution.
    ///
    /// `consumed` is the mode last successfully consumed on this
    /// conversation. When it already matches `mode`, consecutive ordinary
    /// user turns stay quiet until compaction or an effective mode change.
    #[must_use]
    pub fn for_admission(mode: ApprovalMode, consumed: Option<ApprovalMode>) -> Self {
        Self { mode, consumed }
    }

    /// Marks a successful compaction activation for the next request.
    pub fn mark_after_compaction(&mut self) {
        self.consumed = None;
    }

    /// Text to inject when pending; does not consume eligibility.
    #[must_use]
    pub fn pending_text(&self) -> Option<String> {
        (self.consumed != Some(self.mode)).then(|| permission_reminder_text(self.mode))
    }

    /// Consumes eligibility after successful request-start commit.
    pub fn consume_after_start_commit(&mut self) {
        self.consumed = Some(self.mode);
    }

    /// Last successfully consumed mode, unchanged by pre-start cancellation.
    #[must_use]
    pub const fn consumed_mode(&self) -> Option<ApprovalMode> {
        self.consumed
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn admission_is_pending_until_consumed() {
        let mut state = PermissionReminderState::for_admission(ApprovalMode::Plan, None);
        assert!(state.pending_text().unwrap().contains("plan"));
        state.consume_after_start_commit();
        assert!(state.pending_text().is_none());
        assert_eq!(state.consumed_mode(), Some(ApprovalMode::Plan));
        state.mark_after_compaction();
        assert!(state.pending_text().unwrap().contains("plan"));
        assert_eq!(state.consumed_mode(), None);
    }

    #[test]
    fn matching_prior_consumption_suppresses_new_admission() {
        let state =
            PermissionReminderState::for_admission(ApprovalMode::Plan, Some(ApprovalMode::Plan));
        assert!(state.pending_text().is_none());
        let changed = PermissionReminderState::for_admission(
            ApprovalMode::Automatic,
            Some(ApprovalMode::Plan),
        );
        assert!(changed.pending_text().unwrap().contains("automatic"));
        assert_eq!(changed.consumed_mode(), Some(ApprovalMode::Plan));
    }
}
