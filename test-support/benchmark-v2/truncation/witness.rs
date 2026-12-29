#[test]
fn review_multibyte_boundary() {
    use crate::runtime::identity::{AttemptId, ConversationId, ToolCallId, ToolId};
    use crate::tools::types::{ToolInvocationId, ToolInvocationMode, ToolOrigin};
    for offset in [8188, 8191] {
        let prefix = r#"{"command":""#;
        let text = format!("{}界end", "x".repeat(offset - prefix.len()));
        let arguments = serde_json::json!({"command": text});
        assert_eq!(arguments.to_string().find('界'), Some(offset));
        let view = PreToolView {
            conversation_id: &ConversationId::new("conv_6ae353db-f482-746d-8f8d-b42ad2fef7a7"),
            execution: crate::runtime::interaction::InteractionExecution::Attempt {
                attempt_id: AttemptId::new("attempt_boundary"),
                turn: 1,
            },
            invocation_id: &ToolInvocationId::Agent {
                call_id: ToolCallId::new("boundary"),
            },
            tool_id: &ToolId::new("tool-bash"),
            tool_name: "bash",
            origin: &ToolOrigin::Builtin,
            mode: ToolInvocationMode::Foreground,
            arguments: &arguments,
            audit_arguments: &arguments,
            elevation_reason: None,
            workspace_root: None,
            resource_permission: crate::runtime::permission::ResourcePermissionValue::Default,
        };
        let prompt = build_prompt(&view, "boundary");
        assert!(prompt.ends_with(if offset == 8188 {
            "界e…\n"
        } else {
            "x…\n"
        }));
        eprintln!("PROMPT complete at {offset}");
    }
}
