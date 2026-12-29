use std::path::Path;

use super::bash::{BashReadonlyClass, analyze_bash_readonly};
use super::matrix::BuiltinToolKind;
use crate::runtime::identity::ToolId;
use crate::tools::types::{ToolDefinition, ToolOrigin};

/// Extra facts needed to classify Write/Edit and Bash invocations.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ClassificationHints<'a> {
    /// Workspace root used for PLAN.md authorization.
    pub workspace_root: Option<&'a Path>,
    /// Absolute or workspace-relative mutation target for write/edit.
    pub mutation_target: Option<&'a Path>,
    /// Bash command text when the tool is Bash.
    pub bash_command: Option<&'a str>,
    /// Literal `update_goal` action, if known before execution.
    pub goal_action: Option<&'a str>,
}

/// Classifies one tool into the built-in permission matrix family.
#[must_use]
pub fn classify_tool_kind(
    tool_id: &ToolId,
    tool_name: &str,
    origin: &ToolOrigin,
    hints: &ClassificationHints<'_>,
) -> (BuiltinToolKind, Option<BashReadonlyClass>) {
    match origin {
        ToolOrigin::Mcp { .. } | ToolOrigin::ManagedPython { .. } | ToolOrigin::Host { .. } => {
            return (BuiltinToolKind::ExternalOrDelegated, None);
        }
        ToolOrigin::Builtin
            if tool_id
                .as_str()
                .starts_with(crate::runtime::workflow::WORKFLOW_TOOL_ID_PREFIX) =>
        {
            return (BuiltinToolKind::ExternalOrDelegated, None);
        }
        ToolOrigin::Builtin => {}
    }

    if crate::tools::code_mode::is_wrapper_id(tool_id) && tool_name == crate::tools::code_mode::NAME
    {
        return (BuiltinToolKind::ProgrammaticOrchestration, None);
    }
    match tool_name {
        "read"
        | "find"
        | "ls"
        | "grep"
        | "tool_search"
        | "conversation_read"
        | "conversation_search" => (BuiltinToolKind::NativeRead, None),
        "write" | "edit" => {
            if is_workspace_plan_file(hints.workspace_root, hints.mutation_target) {
                (BuiltinToolKind::PlanFileMutation, None)
            } else {
                (BuiltinToolKind::OtherFileMutation, None)
            }
        }
        "bash" => {
            let class = hints.bash_command.map_or(
                BashReadonlyClass::Unproven {
                    reason: "missing Bash command".to_owned(),
                },
                |command| analyze_bash_readonly(command).class,
            );
            let kind = match &class {
                BashReadonlyClass::Readonly => BuiltinToolKind::BashReadonly,
                BashReadonlyClass::Unproven { .. } => BuiltinToolKind::BashOther,
            };
            (kind, Some(class))
        }
        "ask_user_question" | "present" => (BuiltinToolKind::Interaction, None),
        "todo_write" => (BuiltinToolKind::Todo, None),
        "get_goal" => (BuiltinToolKind::GoalRead, None),
        "update_goal" if matches!(hints.goal_action, Some("complete" | "blocked")) => {
            (BuiltinToolKind::GoalStatusUpdate, None)
        }
        "create_goal" | "update_goal" => (BuiltinToolKind::GoalMutation, None),
        name if crate::tools::native::fleet::NAMES.contains(&name) => {
            (BuiltinToolKind::FleetCollaboration, None)
        }
        "session__list" | "session__answer" => (BuiltinToolKind::NativeRead, None),
        "session__send" => (BuiltinToolKind::SessionCommunication, None),
        "schedule_view" | "schedule_list" => (BuiltinToolKind::ScheduleRead, None),
        "schedule_create" | "schedule_edit" => (BuiltinToolKind::ScheduleMutation, None),
        "job_list" | "job_output" => (BuiltinToolKind::JobObserve, None),
        "job_kill" | "agent__stop" => (BuiltinToolKind::JobControl, None),
        "agent__list" | "agent__answer" => (BuiltinToolKind::AgentObserve, None),
        _ => (BuiltinToolKind::ExternalOrDelegated, None),
    }
}

/// Whether the model may supply a reason. Code Mode exposes the field even
/// when orchestration itself is allowed. Bash and file mutations use their
/// non-fast-path classification without arguments.
#[must_use]
pub fn supports_elevation(tool: &ToolDefinition) -> bool {
    use super::{BuiltinPermissionAction, ExecutionPermissionMode, builtin_action_for};
    if crate::tools::code_mode::is_wrapper(tool) {
        return true;
    }
    let (kind, _) = classify_tool_kind(
        &tool.id,
        &tool.name,
        &tool.origin,
        &ClassificationHints {
            workspace_root: None,
            mutation_target: None,
            bash_command: None,
            goal_action: None,
        },
    );
    [
        ExecutionPermissionMode::Plan,
        ExecutionPermissionMode::Automatic,
        ExecutionPermissionMode::FullAccess,
    ]
    .into_iter()
    .any(|mode| builtin_action_for(kind, mode) != BuiltinPermissionAction::Allow)
}

/// True only when the mutation target is exactly `<workspace>/PLAN.md`.
///
/// `mutation_target` is the Write/Edit *logical* path — the
/// Client-proved `interpret_path` target anchored at the same lexical
/// workspace root — so the comparison is a pure join-equality with no
/// canonicalization, `stat`, or Server-side filesystem probe of any
/// kind. A symlinked `PLAN.md` still classifies as the plan file; the
/// no-follow leaf open in the Execution Client refuses the physical
/// mutation at prepare.
#[must_use]
pub fn is_workspace_plan_file(
    workspace_root: Option<&Path>,
    mutation_target: Option<&Path>,
) -> bool {
    let (Some(root), Some(target)) = (workspace_root, mutation_target) else {
        return false;
    };
    target == root.join("PLAN.md")
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn supports_elevation_tracks_the_kind_matrix() {
        use crate::tools::types::{ToolExecutionPolicy, ToolReplayPolicy};
        let tool = |name: &str| ToolDefinition {
            output_schema: None,
            id: ToolId::new("example"),
            name: name.into(),
            description: "Business operation".into(),
            input_schema: serde_json::json!({"type":"object"}).into(),
            execution_policy: ToolExecutionPolicy::ForegroundOnly,
            replay_policy: ToolReplayPolicy::Never,
            origin: ToolOrigin::Builtin,
        };
        for (name, expected) in [
            ("read", false),
            ("find", false),
            ("ls", false),
            ("grep", false),
            ("conversation_read", false),
            ("conversation_search", false),
            ("todo_write", false),
            ("get_goal", false),
            ("update_goal", true),
            ("ask_user_question", false),
            ("present", false),
            ("session__list", false),
            ("session__answer", false),
            ("session__send", false),
            ("agent__send", true),
            ("job_list", false),
            ("job_output", false),
            ("job_kill", true),
            ("schedule_list", false),
            ("schedule_view", false),
            ("schedule_create", true),
            ("schedule_edit", true),
            ("write", true),
            ("edit", true),
            ("bash", true),
            ("create_goal", true),
        ] {
            assert_eq!(supports_elevation(&tool(name)), expected, "{name}");
        }
        let mut delegated = tool("get_goal");
        delegated.id = ToolId::new("tool-workflow-get_goal");
        assert!(supports_elevation(&delegated));
        let mut hosted = tool("read");
        hosted.id = ToolId::new("tool-host-read");
        hosted.origin = ToolOrigin::Host {
            namespace: None,
            name: "read".into(),
        };
        assert!(supports_elevation(&hosted));
    }

    #[test]
    fn goal_status_exceptions_require_an_explicit_action() {
        for action in [
            None,
            Some("pause"),
            Some("resume"),
            Some("edit"),
            Some("complete"),
            Some("blocked"),
        ] {
            let hints = ClassificationHints {
                workspace_root: None,
                mutation_target: None,
                bash_command: None,
                goal_action: action,
            };
            let (kind, _) = classify_tool_kind(
                &ToolId::new("native.update_goal"),
                "update_goal",
                &ToolOrigin::Builtin,
                &hints,
            );
            assert_eq!(
                kind,
                if matches!(action, Some("blocked" | "complete")) {
                    BuiltinToolKind::GoalStatusUpdate
                } else {
                    BuiltinToolKind::GoalMutation
                }
            );
        }
    }

    #[test]
    fn only_exact_workspace_plan_file_counts() {
        let root = tempfile::tempdir().expect("workspace");
        let plan = root.path().join("PLAN.md");
        assert!(is_workspace_plan_file(Some(root.path()), Some(&plan)));
        assert!(!is_workspace_plan_file(
            Some(root.path()),
            Some(&root.path().join("docs").join("PLAN.md"))
        ));
        assert!(!is_workspace_plan_file(
            Some(root.path()),
            Some(Path::new("/tmp/PLAN.md"))
        ));
        assert!(!is_workspace_plan_file(
            Some(root.path()),
            Some(&root.path().join("plan.md"))
        ));
        assert!(!is_workspace_plan_file(
            Some(root.path()),
            Some(Path::new("PLAN.md"))
        ));
    }

    #[test]
    fn a_symlinked_plan_file_still_classifies_as_the_plan_file() {
        let workspace = tempfile::tempdir().expect("workspace");
        let outside = tempfile::tempdir().expect("outside");
        let dangling = outside.path().join("new.txt");
        let plan_link = workspace.path().join("PLAN.md");
        std::os::unix::fs::symlink(&dangling, &plan_link).expect("symlink");
        assert!(is_workspace_plan_file(
            Some(workspace.path()),
            Some(&plan_link)
        ));
    }

    #[test]
    fn classifies_native_reads_and_bash() {
        let hints = ClassificationHints {
            workspace_root: None,
            mutation_target: None,
            bash_command: Some("ls -la"),
            goal_action: None,
        };
        let (kind, bash) = classify_tool_kind(
            &ToolId::new("tool-bash"),
            "bash",
            &ToolOrigin::Builtin,
            &hints,
        );
        assert_eq!(kind, BuiltinToolKind::BashReadonly);
        assert!(matches!(bash, Some(BashReadonlyClass::Readonly)));
        let (kind, _) = classify_tool_kind(
            &ToolId::new("tool-read"),
            "read",
            &ToolOrigin::Builtin,
            &hints,
        );
        assert_eq!(kind, BuiltinToolKind::NativeRead);
    }
    #[test]
    fn git_helper_configuration_cannot_bypass_mode_authorization() {
        use crate::runtime::permission::{
            ElevationReason, ExecutionPermissionMode, PermissionDecisionKind, PermissionFacts,
            ResourcePermissionValue, evaluate_permission,
        };
        for command in [
            "git status",
            "git diff --no-ext-diff --no-textconv",
            "git show --no-ext-diff --no-textconv HEAD",
            "git log --no-ext-diff --no-textconv --format=pretty_alias",
        ] {
            let (kind, bash) = classify_tool_kind(
                &ToolId::new("tool-bash"),
                "bash",
                &ToolOrigin::Builtin,
                &ClassificationHints {
                    workspace_root: None,
                    mutation_target: None,
                    bash_command: Some(command),
                    goal_action: None,
                },
            );
            assert_eq!(kind, BuiltinToolKind::BashOther, "{command}");
            assert!(matches!(bash, Some(BashReadonlyClass::Unproven { .. })));
            let mut facts = PermissionFacts {
                mode: ExecutionPermissionMode::Plan,
                kind,
                resource: ResourcePermissionValue::Default,
                elevation_reason: None,
                bash,
            };
            assert_eq!(
                evaluate_permission(&facts).kind,
                PermissionDecisionKind::Deny
            );
            facts.elevation_reason = ElevationReason::new("inspect repository changes");
            assert_eq!(
                evaluate_permission(&facts).kind,
                PermissionDecisionKind::Ask
            );
            facts.elevation_reason = None;
            facts.mode = ExecutionPermissionMode::Automatic;
            assert_eq!(
                evaluate_permission(&facts).kind,
                PermissionDecisionKind::Review
            );
            facts.mode = ExecutionPermissionMode::FullAccess;
            assert_eq!(
                evaluate_permission(&facts).kind,
                PermissionDecisionKind::Allow
            );
        }
    }
}
