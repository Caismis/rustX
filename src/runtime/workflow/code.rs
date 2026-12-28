use super::{BTreeMap, SchemaMap, Value, WorkflowCompileError, WorkflowValue, WorkflowVarType};

pub use rustx_workflow::code_language::WorkflowCodeLanguage;

const PYTHON_RUNNER: &str = include_str!("code/python_runner.py");
const JAVASCRIPT_RUNNER: &str = include_str!("code/javascript_runner.cjs");

pub(super) fn valid_name(name: &str) -> bool {
    !name.is_empty()
        && name.len() <= 64
        && name.bytes().enumerate().all(|(index, ch)| {
            ch.is_ascii_alphabetic() || ch == b'_' || index > 0 && ch.is_ascii_digit()
        })
}

pub(super) fn output_schema(
    outputs: &BTreeMap<String, WorkflowVarType>,
) -> Result<Value, WorkflowCompileError> {
    if outputs.is_empty() || outputs.keys().any(|name| !valid_name(name)) {
        return Err(
            WorkflowCompileError::InvalidField("Code outputs require named fields".into())
                .at("outputs"),
        );
    }
    let properties = outputs
        .iter()
        .map(|(name, kind)| (name.clone(), kind.schema()))
        .collect::<serde_json::Map<_, _>>();
    Ok(
        serde_json::json!({"type":"object","properties":properties,"required":outputs.keys().collect::<Vec<_>>(),"additionalProperties":false}),
    )
}

pub(super) fn validate(
    variables: &BTreeMap<String, WorkflowValue>,
    code: &str,
    scope: &SchemaMap,
    id: &str,
) -> Result<(), WorkflowCompileError> {
    if code.trim().is_empty() || code.contains('\0') {
        return Err(WorkflowCompileError::InvalidField(
            "Code must contain source without NUL bytes".into(),
        )
        .at("code"));
    }
    for (name, value) in variables {
        if !valid_name(name) {
            return Err(WorkflowCompileError::InvalidField(
                "Code input must be an identifier".into(),
            )
            .at(format!("variables.{name}")));
        }
        if !matches!(value, WorkflowValue::Reference { .. }) {
            return Err(WorkflowCompileError::InvalidField(
                "Code input must select a variable".into(),
            )
            .at(format!("variables.{name}")));
        }
        super::value_schema(value, scope, id, 0)
            .map_err(|error| error.at(format!("variables.{name}")))?;
    }
    Ok(())
}

/// Session startup schedules preparation asynchronously. Avoid racing its
/// guard, leaving authorization and the actual interpreter choice to Bash.
pub(super) async fn await_python_preparation(
    context: &super::WorkflowExecutionContext,
    cancellation: &crate::runtime::cancellation::ExecutionCancellation,
) {
    use rustx_execution_protocol::WorkspacePythonStatus;
    let Some(scope) = context.native.runtime.workspace().execution_scope() else {
        return;
    };
    while let Ok(WorkspacePythonStatus::Preparing) =
        scope.workspace_python_status(cancellation).await
    {
        tokio::select! {
            () = cancellation.cancelled() => return,
            () = tokio::time::sleep(std::time::Duration::from_millis(100)) => {}
        }
    }
}

/// The approved command is the fixed runner. The complete stdin object is
/// part of the same review and audit subject, never part of the shell text.
pub(super) fn arguments(language: WorkflowCodeLanguage, inputs: Value, code: &str) -> Value {
    let (interpreter, runner) = match language {
        WorkflowCodeLanguage::Python3 => ("python3 -X utf8 -c", PYTHON_RUNNER),
        WorkflowCodeLanguage::JavaScript => ("node --input-type=commonjs -e", JAVASCRIPT_RUNNER),
    };
    let command = format!("{interpreter} '{}'", runner.replace('\'', "'\\''"));
    let mut review = serde_json::json!({"command": command, "stdin": {"code": code}});
    review["stdin"]["inputs"] = inputs;
    review
}
