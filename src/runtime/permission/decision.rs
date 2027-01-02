use super::matrix::{BuiltinPermissionAction, BuiltinToolKind, builtin_action_for};
use rustx_declarations::runtime::permission::mode::ExecutionPermissionMode;
use rustx_declarations::runtime::permission::resource::ResourcePermissionValue;

/// Immutable permission facts for one prepared invocation.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PermissionFacts {
    /// Frozen execution-permission mode for this admitted execution.
    pub mode: ExecutionPermissionMode,
    /// Built-in tool/action family after path/Bash classification.
    pub kind: BuiltinToolKind,
    /// Effective resource override for the active mode, if any.
    pub resource: ResourcePermissionValue,
}

/// Outcome kind of one permission evaluation.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PermissionDecisionKind {
    /// Continue to the cancellation / tool-start frontier.
    Allow,
    /// Hard or mode-default denial; settle a typed denied `ToolResult`.
    Deny,
    /// Require Auxiliary permission review before continuing.
    Review,
    /// Require exact human approval for this frozen invocation.
    Ask,
}

/// One permission decision with a bounded diagnostic.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PermissionDecision {
    /// Decision kind.
    pub kind: PermissionDecisionKind,
    /// Bounded explanation for the model/UI/audit.
    pub reason: String,
}

impl PermissionDecision {
    fn allow() -> Self {
        Self {
            kind: PermissionDecisionKind::Allow,
            reason: String::new(),
        }
    }

    fn deny(reason: impl Into<String>) -> Self {
        Self {
            kind: PermissionDecisionKind::Deny,
            reason: reason.into(),
        }
    }

    fn ask(reason: impl Into<String>) -> Self {
        Self {
            kind: PermissionDecisionKind::Ask,
            reason: reason.into(),
        }
    }

    fn review(reason: impl Into<String>) -> Self {
        Self {
            kind: PermissionDecisionKind::Review,
            reason: reason.into(),
        }
    }
}

/// Evaluates one frozen permission decision.
///
/// An explicit resource rule takes precedence over the mode default.
#[must_use]
pub fn evaluate_permission(facts: &PermissionFacts) -> PermissionDecision {
    match facts.resource {
        ResourcePermissionValue::Deny => {
            return PermissionDecision::deny(format!(
                "An explicit resource rule denies this tool in {} mode.",
                facts.mode
            ));
        }
        ResourcePermissionValue::Allow => return PermissionDecision::allow(),
        ResourcePermissionValue::Ask => {
            return PermissionDecision::ask(format!(
                "An explicit resource rule requires human approval in {} mode.",
                facts.mode
            ));
        }
        ResourcePermissionValue::Default => {}
    }

    match builtin_action_for(facts.kind, facts.mode) {
        BuiltinPermissionAction::Allow => PermissionDecision::allow(),
        BuiltinPermissionAction::Deny => PermissionDecision::deny(plan_or_mode_denial(facts)),
        BuiltinPermissionAction::Review => PermissionDecision::review(format!(
            "{} mode sends this default operation to the Auxiliary permission reviewer",
            facts.mode
        )),
    }
}

fn plan_or_mode_denial(facts: &PermissionFacts) -> String {
    match facts.kind {
        BuiltinToolKind::OtherFileMutation | BuiltinToolKind::WorkspaceMutation => format!(
            "{} mode allows Write/Edit only for workspace-root PLAN.md",
            facts.mode
        ),
        BuiltinToolKind::BashOther | BuiltinToolKind::BashRoutine => format!(
            "{} mode allows only Bash commands proven read-only by the native checker",
            facts.mode
        ),
        _ => format!("{} mode denies this operation by default", facts.mode),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn facts(
        mode: ExecutionPermissionMode,
        kind: BuiltinToolKind,
        resource: ResourcePermissionValue,
    ) -> PermissionFacts {
        PermissionFacts {
            mode,
            kind,
            resource,
        }
    }

    #[test]
    fn orchestration_honors_explicit_entry_rules_without_a_model_review() {
        use ExecutionPermissionMode::{Automatic, FullAccess, Plan};
        use PermissionDecisionKind::{Allow, Ask, Deny};
        use ResourcePermissionValue as Rule;
        for mode in [Plan, Automatic, FullAccess] {
            for kind in [
                BuiltinToolKind::ProgrammaticOrchestration,
                BuiltinToolKind::Workflow,
            ] {
                let default = if kind == BuiltinToolKind::Workflow && mode == Plan {
                    Deny
                } else {
                    Allow
                };
                for (rule, expected) in [
                    (Rule::Default, default),
                    (Rule::Allow, Allow),
                    (Rule::Ask, Ask),
                    (Rule::Deny, Deny),
                ] {
                    assert_eq!(evaluate_permission(&facts(mode, kind, rule)).kind, expected);
                }
            }
        }
    }

    #[test]
    fn hard_deny_survives_full_access() {
        let decision = evaluate_permission(&facts(
            ExecutionPermissionMode::FullAccess,
            BuiltinToolKind::NativeRead,
            ResourcePermissionValue::Deny,
        ));
        assert_eq!(decision.kind, PermissionDecisionKind::Deny);
        assert!(decision.reason.contains("explicit resource rule"));
    }

    #[test]
    fn plan_write_outside_plan_file_is_denied() {
        let decision = evaluate_permission(&facts(
            ExecutionPermissionMode::Plan,
            BuiltinToolKind::OtherFileMutation,
            ResourcePermissionValue::Default,
        ));
        assert_eq!(decision.kind, PermissionDecisionKind::Deny);
        assert!(decision.reason.contains("PLAN.md"));
    }

    #[test]
    fn automatic_default_reviews() {
        let decision = evaluate_permission(&facts(
            ExecutionPermissionMode::Automatic,
            BuiltinToolKind::OtherFileMutation,
            ResourcePermissionValue::Default,
        ));
        assert_eq!(decision.kind, PermissionDecisionKind::Review);
    }

    #[test]
    fn full_access_allows_defaults() {
        let decision = evaluate_permission(&facts(
            ExecutionPermissionMode::FullAccess,
            BuiltinToolKind::BashOther,
            ResourcePermissionValue::Default,
        ));
        assert_eq!(decision.kind, PermissionDecisionKind::Allow);
    }

    #[test]
    fn resource_ask_requires_human_without_review() {
        let decision = evaluate_permission(&facts(
            ExecutionPermissionMode::Automatic,
            BuiltinToolKind::NativeRead,
            ResourcePermissionValue::Ask,
        ));
        assert_eq!(decision.kind, PermissionDecisionKind::Ask);
    }

    #[test]
    fn readonly_bash_is_allowed_in_plan() {
        let f = facts(
            ExecutionPermissionMode::Plan,
            BuiltinToolKind::BashReadonly,
            ResourcePermissionValue::Default,
        );
        assert_eq!(evaluate_permission(&f).kind, PermissionDecisionKind::Allow);
    }
}
