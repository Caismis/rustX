use std::path::Path;

use super::bash::{BashAnalysis, BashClass};
use super::matrix::BuiltinToolKind;
use crate::runtime::identity::ToolId;
use crate::tools::types::{ToolDefinition, ToolOrigin};

/// Extra facts needed to classify Write/Edit and Bash invocations.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ClassificationHints<'a> {
    /// Client workspace bound to this invocation.
    pub workspace_root: Option<&'a Path>,
    /// Absolute logical path prepared by the Client.
    pub mutation_target: Option<&'a Path>,
    pub bash: Option<&'a BashAnalysis>,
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
) -> BuiltinToolKind {
    match origin {
        ToolOrigin::Mcp { plugin, .. } if plugin.as_ref().is_none_or(|p| !p.managed_python) => {
            return BuiltinToolKind::McpMethod;
        }
        ToolOrigin::Mcp { .. } | ToolOrigin::ManagedPython { .. } | ToolOrigin::Host { .. } => {
            return BuiltinToolKind::ExternalOrDelegated;
        }
        ToolOrigin::Builtin
            if tool_id
                .as_str()
                .starts_with(crate::runtime::workflow::WORKFLOW_TOOL_ID_PREFIX) =>
        {
            return BuiltinToolKind::ExternalOrDelegated;
        }
        ToolOrigin::Builtin => {}
    }

    if crate::tools::code_mode::is_wrapper_id(tool_id) && tool_name == crate::tools::code_mode::NAME
    {
        return BuiltinToolKind::ProgrammaticOrchestration;
    }
    match tool_name {
        "read"
        | "find"
        | "ls"
        | "grep"
        | "tool_search"
        | "conversation_read"
        | "conversation_search" => BuiltinToolKind::NativeRead,
        "write" | "edit" => {
            if is_workspace_plan_file(hints.workspace_root, hints.mutation_target) {
                BuiltinToolKind::PlanFileMutation
            } else if let (Some(root), Some(target)) = (hints.workspace_root, hints.mutation_target)
                && root.is_absolute()
                && target.strip_prefix(root).is_ok_and(ordinary_path)
            {
                BuiltinToolKind::WorkspaceMutation
            } else {
                BuiltinToolKind::OtherFileMutation
            }
        }
        "bash" => match hints.bash.map(|analysis| &analysis.class) {
            Some(BashClass::Readonly) => BuiltinToolKind::BashReadonly,
            Some(BashClass::Routine) => BuiltinToolKind::BashRoutine,
            Some(BashClass::Unproven { .. }) | None => BuiltinToolKind::BashOther,
        },
        "ask_user_question" | "present" => BuiltinToolKind::Interaction,
        "todo_write" => BuiltinToolKind::Todo,
        "get_goal" => BuiltinToolKind::GoalRead,
        "update_goal" if matches!(hints.goal_action, Some("complete" | "blocked")) => {
            BuiltinToolKind::GoalStatusUpdate
        }
        "create_goal" | "update_goal" => BuiltinToolKind::GoalMutation,
        name if crate::tools::native::fleet::NAMES.contains(&name) => {
            BuiltinToolKind::FleetCollaboration
        }
        "session__list" | "session__answer" => BuiltinToolKind::NativeRead,
        "session__send" => BuiltinToolKind::SessionCommunication,
        "schedule_view" | "schedule_list" => BuiltinToolKind::ScheduleRead,
        "schedule_create" | "schedule_edit" => BuiltinToolKind::ScheduleMutation,
        "job_list" | "job_output" => BuiltinToolKind::JobObserve,
        "job_kill" | "agent__stop" => BuiltinToolKind::JobControl,
        "agent__list" | "agent__answer" => BuiltinToolKind::AgentObserve,
        _ => BuiltinToolKind::ExternalOrDelegated,
    }
}

pub(super) fn ordinary_path(path: &Path) -> bool {
    use std::path::Component;
    path.file_name().is_some()
        && path.components().all(|part| match part {
            Component::CurDir => true,
            Component::Normal(name) => name.to_str().is_some_and(|name| {
                let lower = name.to_ascii_lowercase();
                !matches!(
                    lower.as_str(),
                    ".git"
                        | ".gitconfig"
                        | ".git-credentials"
                        | ".gitmodules"
                        | ".ssh"
                        | ".aws"
                        | ".gnupg"
                        | ".kube"
                        | ".netrc"
                        | ".npmrc"
                        | ".pypirc"
                        | ".agents"
                        | ".rustx"
                        | "rustx.toml"
                        | "agents.md"
                        | "credentials"
                        | "credentials.json"
                        | "credentials.toml"
                        | "mcp-auth.json"
                        | "id_rsa"
                        | "id_ed25519"
                        | ".env"
                ) && !lower.starts_with(".env.")
                    && lower
                        .rsplit_once('.')
                        .is_none_or(|(_, extension)| !matches!(extension, "pem" | "key"))
            }),
            _ => false,
        })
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
    let kind = classify_tool_kind(
        &tool.id,
        &tool.name,
        &tool.origin,
        &ClassificationHints {
            workspace_root: None,
            mutation_target: None,
            bash: None,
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
                bash: None,
                goal_action: action,
            };
            let kind = classify_tool_kind(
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
    fn only_bound_ordinary_workspace_targets_skip_automatic_review() {
        let root = Path::new("/workspace");
        for tool in ["write", "edit"] {
            let classify = |target: Option<&Path>| {
                classify_tool_kind(
                    &ToolId::new(format!("tool-{tool}")),
                    tool,
                    &ToolOrigin::Builtin,
                    &ClassificationHints {
                        workspace_root: Some(root),
                        mutation_target: target,
                        bash: None,
                        goal_action: None,
                    },
                )
            };
            assert_eq!(classify(None), BuiltinToolKind::OtherFileMutation);
            for path in [
                "relative.rs",
                "/workspace",
                "/workspaces/src/lib.rs",
                "/tmp/report",
                "/workspace/../outside",
                "/workspace/.env",
                "/workspace/conf/.env.local",
                "/workspace/.GIT/config",
                "/workspace/.gitconfig",
                "/workspace/.git-credentials",
                "/workspace/.ssh/id_rsa",
                "/workspace/tls/api.key",
                "/workspace/.aws/credentials",
                "/workspace/.agents/mcp.toml",
                "/workspace/.agents/hooks/read.toml",
                "/workspace/AGENTS.md",
                "/workspace/rustx.toml",
                "/workspace/credentials.json",
            ] {
                assert_eq!(
                    classify(Some(Path::new(path))),
                    BuiltinToolKind::OtherFileMutation,
                    "{path}"
                );
            }
            for path in [
                "src/lib.rs",
                "reports/new file.md",
                "docs/PLAN.md",
                "README.md",
                ".envoy",
                ".gitignore",
                "src/credentials.rs",
                "test/rustx.toml.example",
            ] {
                assert_eq!(
                    classify(Some(&root.join(path))),
                    BuiltinToolKind::WorkspaceMutation,
                    "{path}"
                );
            }
            assert_eq!(
                classify(Some(&root.join("PLAN.md"))),
                BuiltinToolKind::PlanFileMutation
            );
        }
    }

    #[test]
    fn classifies_native_reads_and_bash() {
        let hints = ClassificationHints {
            workspace_root: None,
            mutation_target: None,
            bash: Some(&crate::runtime::permission::analyze_bash("ls -la")),
            goal_action: None,
        };
        let kind = classify_tool_kind(
            &ToolId::new("tool-bash"),
            "bash",
            &ToolOrigin::Builtin,
            &hints,
        );
        assert_eq!(kind, BuiltinToolKind::BashReadonly);
        let kind = classify_tool_kind(
            &ToolId::new("tool-read"),
            "read",
            &ToolOrigin::Builtin,
            &hints,
        );
        assert_eq!(kind, BuiltinToolKind::NativeRead);
    }
    #[test]
    fn git_queries_are_routine_only_in_automatic() {
        use crate::runtime::permission::{
            ElevationReason, ExecutionPermissionMode, PermissionDecisionKind, PermissionFacts,
            ResourcePermissionValue, evaluate_permission,
        };
        for command in [
            "git status",
            "git diff --no-ext-diff --no-textconv",
            "git show --no-ext-diff --no-textconv HEAD",
            "git log --oneline -5",
        ] {
            let kind = classify_tool_kind(
                &ToolId::new("tool-bash"),
                "bash",
                &ToolOrigin::Builtin,
                &ClassificationHints {
                    workspace_root: None,
                    mutation_target: None,
                    bash: Some(&crate::runtime::permission::analyze_bash(command)),
                    goal_action: None,
                },
            );
            assert_eq!(kind, BuiltinToolKind::BashRoutine, "{command}");
            let mut facts = PermissionFacts {
                mode: ExecutionPermissionMode::Plan,
                kind,
                resource: ResourcePermissionValue::Default,
                elevation_reason: None,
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
                PermissionDecisionKind::Allow
            );
            facts.mode = ExecutionPermissionMode::FullAccess;
            assert_eq!(
                evaluate_permission(&facts).kind,
                PermissionDecisionKind::Allow
            );
        }
    }
}
