use std::path::Path;

use rustx_code_mode_protocol::ScriptOptions;
use serde_json::Value;

use super::directory::{Directory, PlanTarget};
use super::input;
use crate::runtime::permission::{
    BuiltinToolKind, ClassificationHints, ExecutionPermissionMode, PermissionDecisionKind,
    PermissionFacts, ResourcePermissionValue, classify_tool_kind,
    effective_invocation_resource_permission, evaluate_permission,
};
use crate::tools::executor::PreparedInvocation;

pub(crate) fn inspect(
    prepared: &PreparedInvocation,
    directory: &Directory,
    mode: ExecutionPermissionMode,
    workspace: &Path,
) -> Result<ScriptOptions, String> {
    let code = prepared.invocation.arguments["code"]
        .as_str()
        .ok_or("Expected JavaScript source")?;
    let program = input::parse(code)?;
    if mode != ExecutionPermissionMode::Plan || prepared.elevation_reason.is_some() {
        return Ok(program.options);
    }
    for reference in program.references {
        let Some(target) = directory
            .resolve_plan(&reference.chain)
            .map_err(|error| error.message)?
        else {
            continue;
        };
        let arguments = reference.arguments.as_ref().unwrap_or(&Value::Null);
        let (kind, resource) = match target {
            PlanTarget::PendingMcp(permissions) => (
                BuiltinToolKind::ExternalOrDelegated,
                permissions.unwrap_or_default().for_mode(mode),
            ),
            PlanTarget::Known(registration) => {
                let definition = &registration.definition;
                let mutation = arguments
                    .get("path")
                    .and_then(Value::as_str)
                    .and_then(|path| {
                        crate::tools::native::support::interpret_file_path(workspace, path).ok()
                    });
                let bash = (definition.name == "bash"
                    && matches!(definition.origin, crate::tools::types::ToolOrigin::Builtin))
                .then(|| arguments.get("command").and_then(Value::as_str))
                .flatten()
                .map(crate::runtime::permission::analyze_bash);
                let hints = ClassificationHints {
                    workspace_root: Some(workspace),
                    mutation_target: mutation.as_deref(),
                    bash: bash.as_ref(),
                    goal_action: arguments.get("action").and_then(Value::as_str),
                };
                let kind = classify_tool_kind(
                    &definition.id,
                    &definition.name,
                    &definition.origin,
                    &hints,
                );
                let resource = effective_invocation_resource_permission(
                    registration.resource_permissions,
                    &registration.resource_permission_targets,
                    arguments,
                    mode,
                );
                let resource = crate::runtime::permission::annotated_permission(
                    &definition.origin,
                    mode,
                    resource,
                );
                (kind, resource)
            }
        };
        let decision = evaluate_permission(&PermissionFacts {
            mode,
            kind,
            resource,
            elevation_reason: None,
        });
        if decision.kind != PermissionDecisionKind::Allow {
            let name = reference.chain.join(".");
            if resource == ResourcePermissionValue::Deny {
                return Err(format!(
                    "tools.{name} is denied by policy. {}",
                    decision.reason
                ));
            }
            return Err(format!(
                "Approval required for tools.{name}. Submit a new codemode call with an outer elevation_reason to request human approval of the complete script."
            ));
        }
    }
    Ok(program.options)
}
