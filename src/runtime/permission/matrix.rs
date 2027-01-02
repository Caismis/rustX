use rustx_declarations::runtime::permission::mode::ExecutionPermissionMode;

/// Built-in mode-default action before resource overrides.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BuiltinPermissionAction {
    /// Deterministic allow without Auxiliary review or human Ask.
    Allow,
    Deny,
    /// Automatic-mode Auxiliary permission review.
    Review,
}

/// Canonical tool/action families covered by the built-in matrix.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BuiltinToolKind {
    /// `read`, `find`, `ls`, `grep`.
    NativeRead,
    ProgrammaticOrchestration,
    /// `write` / `edit` targeting exactly workspace-root `PLAN.md`.
    PlanFileMutation,
    WorkspaceMutation,
    /// Other `write` / `edit`.
    OtherFileMutation,
    /// Bash proven read-only by the native checker.
    BashReadonly,
    BashRoutine,
    /// Other Bash.
    BashOther,
    /// `ask_user_question`, `present`.
    Interaction,
    /// `todo_write`.
    Todo,
    /// `get_goal`.
    GoalRead,
    /// `create_goal` and objective or activation changes.
    GoalMutation,
    /// `update_goal` Complete / Blocked.
    GoalStatusUpdate,
    /// Root collaboration within an authorized running Fleet.
    FleetCollaboration,
    /// Local delivery between eligible ordinary Roots.
    SessionCommunication,
    /// `schedule_view`, `schedule_list`.
    ScheduleRead,
    /// `schedule_create`, `schedule_edit`.
    ScheduleMutation,
    /// `job_list`, `job_output`.
    JobObserve,
    /// `job_kill`, `agent__stop`.
    JobControl,
    /// `agent__list`, `agent__answer`.
    AgentObserve,
    McpMethod,
    Workflow,
    /// `agent__spawn`, `agent__send`, Managed Python /
    /// Hosted calls, and MCP resource wrappers — resource policy with these
    /// mode defaults when the resource omits permissions.
    ExternalOrDelegated,
}

/// Returns the built-in action for one tool family in one mode.
#[must_use]
pub const fn builtin_action_for(
    kind: BuiltinToolKind,
    mode: ExecutionPermissionMode,
) -> BuiltinPermissionAction {
    use BuiltinPermissionAction::{Allow, Deny, Review};
    use BuiltinToolKind::{
        AgentObserve, BashOther, BashReadonly, BashRoutine, ExternalOrDelegated,
        FleetCollaboration, GoalMutation, GoalRead, GoalStatusUpdate, Interaction, JobControl,
        JobObserve, NativeRead, OtherFileMutation, PlanFileMutation, ProgrammaticOrchestration,
        ScheduleMutation, ScheduleRead, SessionCommunication, Todo, WorkspaceMutation,
    };
    use ExecutionPermissionMode::{Automatic, FullAccess, Plan};

    match kind {
        ProgrammaticOrchestration
        | NativeRead
        | PlanFileMutation
        | BashReadonly
        | Interaction
        | Todo
        | GoalRead
        | GoalStatusUpdate
        | FleetCollaboration
        | SessionCommunication
        | ScheduleRead
        | JobObserve
        | AgentObserve => Allow,
        WorkspaceMutation
        | BashRoutine
        | BuiltinToolKind::McpMethod
        | BuiltinToolKind::Workflow => match mode {
            Plan => Deny,
            Automatic | FullAccess => Allow,
        },
        OtherFileMutation | BashOther | GoalMutation | ScheduleMutation | JobControl
        | ExternalOrDelegated => match mode {
            Plan => Deny,
            Automatic => Review,
            FullAccess => Allow,
        },
    }
}

pub(crate) fn annotated_permission(
    origin: &rustx_transcript::tools::types::ToolOrigin,
    mode: ExecutionPermissionMode,
    resource: rustx_declarations::runtime::permission::resource::ResourcePermissionValue,
) -> rustx_declarations::runtime::permission::resource::ResourcePermissionValue {
    use ExecutionPermissionMode::{Automatic, FullAccess, Plan};
    use rustx_declarations::runtime::permission::resource::ResourcePermissionValue::{
        Allow, Ask, Default,
    };
    use rustx_transcript::tools::types::ToolOrigin;

    let ToolOrigin::Mcp {
        annotations: Some(hints),
        ..
    } = origin
    else {
        return resource;
    };
    if resource != Default {
        return resource;
    }
    if hints.destructive_hint == Some(true) {
        return match mode {
            Automatic => Ask,
            Plan | FullAccess => Default,
        };
    }
    if hints.open_world_hint != Some(false) {
        return Default;
    }
    match mode {
        Plan | Automatic if hints.read_only_hint == Some(true) => Allow,
        Automatic
            if hints.destructive_hint == Some(false) && hints.idempotent_hint == Some(true) =>
        {
            Allow
        }
        _ => Default,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_are_always_allowed() {
        for mode in [
            ExecutionPermissionMode::Plan,
            ExecutionPermissionMode::Automatic,
            ExecutionPermissionMode::FullAccess,
        ] {
            assert_eq!(
                builtin_action_for(BuiltinToolKind::NativeRead, mode),
                BuiltinPermissionAction::Allow
            );
        }
    }

    #[test]
    fn other_writes_follow_mode_defaults() {
        assert_eq!(
            builtin_action_for(
                BuiltinToolKind::OtherFileMutation,
                ExecutionPermissionMode::Plan
            ),
            BuiltinPermissionAction::Deny
        );
        assert_eq!(
            builtin_action_for(
                BuiltinToolKind::OtherFileMutation,
                ExecutionPermissionMode::Automatic
            ),
            BuiltinPermissionAction::Review
        );
        assert_eq!(
            builtin_action_for(
                BuiltinToolKind::OtherFileMutation,
                ExecutionPermissionMode::FullAccess
            ),
            BuiltinPermissionAction::Allow
        );
    }

    #[test]
    fn plan_file_mutation_is_always_allowed() {
        for mode in [
            ExecutionPermissionMode::Plan,
            ExecutionPermissionMode::Automatic,
            ExecutionPermissionMode::FullAccess,
        ] {
            assert_eq!(
                builtin_action_for(BuiltinToolKind::PlanFileMutation, mode),
                BuiltinPermissionAction::Allow
            );
        }
    }

    #[test]
    fn mcp_annotations_change_only_mode_defaults() {
        use ExecutionPermissionMode::{Automatic, FullAccess, Plan};
        use rustx_transcript::tools::types::ToolOrigin;
        use serde_json::json;
        use {
            crate::runtime::permission::PermissionDecisionKind::{Allow, Ask, Deny},
            crate::runtime::permission::{PermissionFacts, evaluate_permission},
            rustx_declarations::runtime::permission::resource::ResourcePermissionValue as Rule,
        };

        let ordinary = [Deny, Allow, Allow];
        for (annotations, expected) in [
            (json!(null), ordinary),
            (json!({}), ordinary),
            (json!({"readOnlyHint":true}), ordinary),
            (json!({"readOnlyHint":true,"openWorldHint":true}), ordinary),
            (
                json!({"readOnlyHint":true,"openWorldHint":false}),
                [Allow, Allow, Allow],
            ),
            (
                json!({"readOnlyHint":true,"openWorldHint":false,"destructiveHint":true}),
                [Deny, Ask, Allow],
            ),
            (json!({"destructiveHint":true}), [Deny, Ask, Allow]),
            (
                json!({"destructiveHint":false,"idempotentHint":true,"openWorldHint":false}),
                [Deny, Allow, Allow],
            ),
            (
                json!({"destructiveHint":false,"idempotentHint":false,"openWorldHint":false}),
                ordinary,
            ),
            (
                json!({"idempotentHint":true,"openWorldHint":false}),
                ordinary,
            ),
            (
                json!({"destructiveHint":false,"idempotentHint":true}),
                ordinary,
            ),
        ] {
            let wire = serde_json::from_value::<rmcp::model::Tool>(json!({
                "name":"lookup","inputSchema":{"type":"object"},"annotations":annotations,
            }))
            .unwrap();
            let tool = crate::tools::mcp::CanonicalMcpTool::try_from(wire).unwrap();
            let origin = ToolOrigin::Mcp {
                server_id: crate::runtime::identity::McpServerId::new("notes"),
                source: None,
                plugin: None,
                annotations: tool.annotations,
            };
            for (mode, default) in [Plan, Automatic, FullAccess].into_iter().zip(expected) {
                for (rule, decision) in [
                    (Rule::Default, default),
                    (Rule::Deny, Deny),
                    (Rule::Ask, Ask),
                    (Rule::Allow, Allow),
                ] {
                    let facts = PermissionFacts {
                        mode,
                        kind: BuiltinToolKind::McpMethod,
                        resource: annotated_permission(&origin, mode, rule),
                    };
                    assert_eq!(
                        evaluate_permission(&facts).kind,
                        decision,
                        "{annotations} {mode} {rule:?}"
                    );
                }
            }
        }
    }
}
