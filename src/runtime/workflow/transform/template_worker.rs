//! One Template evaluation in the existing owned process-supervision domain.
//!
//! `MiniJinja` fuel counts VM instructions, not native filters or allocations.
//! Only this worker compiles/evaluates source. The server performs parser-only
//! syntax admission, retains bounded input/output, and awaits physical reaping.
use super::{BTreeMap, MAX_VALUE_BYTES, Value, WorkflowRunError, WorkflowValue, runtime};
use crate::runtime::cancellation::ExecutionCancellation;
use rustx_process_supervisor::process_runner::{
    ProcessOutcomeIntent, RunnerBackedProcessRunner, RunnerTestControl, SupervisedCommandSpec,
    SupervisedProcessRunner,
};
use std::{io::Read, path::PathBuf, time::Duration};

const WALL_LIMIT: Duration = Duration::from_secs(2);
// A per-worker limit must also bound the server's aggregate renderer memory.
// The permit belongs to the physical driver through cleanup, not its waiter.
static WORKERS: tokio::sync::Semaphore = tokio::sync::Semaphore::const_new(2);

pub(in crate::runtime::workflow) async fn render_isolated(
    template: &str,
    variables: &BTreeMap<String, WorkflowValue>,
    mut resolve: impl FnMut(&WorkflowValue) -> Result<Value, WorkflowRunError>,
    cancellation: &ExecutionCancellation,
) -> Result<Value, WorkflowRunError> {
    let context = resolve(&WorkflowValue::Object {
        fields: variables.clone(),
    })?;
    render_with_control(template, &context, cancellation, None).await
}

pub(super) async fn render_with_control(
    template: &str,
    context: &Value,
    cancellation: &ExecutionCancellation,
    control: Option<RunnerTestControl>,
) -> Result<Value, WorkflowRunError> {
    if cancellation.is_cancelled() {
        return Err(WorkflowRunError::from_cancellation(cancellation));
    }
    if template.len() > super::MAX_TEMPLATE_SOURCE_BYTES {
        return Err(runtime("template exceeds 64 KiB"));
    }
    crate::runtime::workflow::expressions::bounded_value_bytes(context)?;
    let permit = tokio::select! {
        biased;
        () = cancellation.cancelled() => return Err(WorkflowRunError::from_cancellation(cancellation)),
        permit = WORKERS.acquire() => permit.map_err(|error| runtime(error.to_string()))?,
    };
    let executable = renderer_binary();
    let executable = executable
        .to_str()
        .ok_or_else(|| runtime("invalid renderer executable path"))?;
    if executable.len() > 8192 {
        return Err(runtime("renderer executable path exceeds its bound"));
    }
    let command = format!("exec '{}'", executable.replace('\'', "'\\''"));
    let context = serde_json::to_vec(context).map_err(|error| runtime(error.to_string()))?;
    let source = template.as_bytes().to_vec();
    let input = tokio::task::spawn_blocking(move || {
        let input = tempfile::tempdir()?;
        std::fs::write(input.path().join("source"), source)?;
        std::fs::write(input.path().join("context"), context)?;
        Ok::<_, std::io::Error>(input)
    })
    .await
    .map_err(|error| runtime(error.to_string()))?
    .map_err(|error| runtime(error.to_string()))?;
    let spec = SupervisedCommandSpec {
        // Only the runtime-owned absolute executable path enters shell code.
        // The two fixed input files are private, bounded and never authored
        // filesystem selectors; using files avoids exec's per-argument limit.
        command,
        cwd: input.path().to_owned(),
        command_environment: Vec::new(),
        timeout: Some(WALL_LIMIT),
        cancellation: cancellation.child_signal().physical(),
    };
    // The driver retains the input files through physical settlement even if
    // its result waiter is dropped. The existing runner owns every process;
    // this task only retains/cleans its private transport resources.
    let (send, receive) = tokio::sync::oneshot::channel();
    std::mem::drop(tokio::spawn(async move {
        let _permit = permit;
        let result = RunnerBackedProcessRunner.run(spec, control).await;
        // The runner's stdout is a 64 KiB diagnostic preview. Read the
        // complete private result only after a successful physical exit.
        let result = tokio::task::spawn_blocking(move || {
            let output = result.and_then(|process| {
                let bytes = if process.intent == ProcessOutcomeIntent::Completed
                    && process.exit_code == Some(0)
                {
                    read_file(&input.path().join("output"), MAX_VALUE_BYTES)?
                } else {
                    Vec::new()
                };
                Ok((process, bytes))
            });
            input
                .close()
                .map_err(|error| format!("cannot remove Template files: {error}"))?;
            output
        })
        .await
        .unwrap_or_else(|error| Err(format!("Template cleanup failed: {error}")));
        let _ = send.send(result);
    }));
    let (result, bytes) = receive
        .await
        .map_err(|error| runtime(error.to_string()))?
        .map_err(|error| runtime(format!("Template renderer supervision failed: {error}")))?;
    // The shared runner has already settled and reaped the owned invocation.
    // Its control failure outranks a cancellation that became visible later.
    if let ProcessOutcomeIntent::ProcessControlFailed(message) = &result.intent {
        let detail = crate::runtime::workflow::bound_workflow_diagnostic(message);
        return Err(runtime(format!(
            "Template renderer supervision failed: {detail}"
        )));
    }
    if cancellation.is_cancelled() || result.intent == ProcessOutcomeIntent::Cancelled {
        return Err(WorkflowRunError::from_cancellation(cancellation));
    }
    if result.intent != ProcessOutcomeIntent::Completed || result.exit_code != Some(0) {
        let detail = crate::runtime::workflow::bound_workflow_diagnostic(String::from_utf8_lossy(
            &result.stderr,
        ));
        return Err(runtime(format!(
            "Template renderer failed or exceeded its resource limits: {detail}"
        )));
    }
    let value: Value =
        serde_json::from_slice(&bytes).map_err(|error| runtime(error.to_string()))?;
    crate::runtime::workflow::expressions::bounded_value_bytes(&value)?;
    Ok(value)
}

fn renderer_binary() -> PathBuf {
    rustx_process_supervisor::invocation::companion_binary("workflow-renderer")
}

/// Called only by the dedicated single-threaded renderer binary.
pub(in crate::runtime::workflow) fn run_worker() -> i32 {
    match worker() {
        Ok(()) => 0,
        Err(error) => {
            eprintln!(
                "{}",
                crate::runtime::workflow::bound_workflow_diagnostic(error)
            );
            1
        }
    }
}

fn worker() -> Result<(), String> {
    use nix::sys::resource::{Resource, setrlimit};
    setrlimit(Resource::RLIMIT_CORE, 0, 0).map_err(|error| error.to_string())?;
    setrlimit(Resource::RLIMIT_CPU, 1, 1).map_err(|error| error.to_string())?;
    // The binary's capped allocator also enforces a portable 128 MiB live
    // requested-heap bound. Linux additionally limits all virtual mappings.
    #[cfg(target_os = "linux")]
    setrlimit(Resource::RLIMIT_AS, 512 * 1024 * 1024, 512 * 1024 * 1024)
        .map_err(|error| error.to_string())?;
    let source = read_file("source".as_ref(), super::MAX_TEMPLATE_SOURCE_BYTES)?;
    let template = std::str::from_utf8(&source).map_err(|error| error.to_string())?;
    let context: Value = serde_json::from_slice(&read_file("context".as_ref(), MAX_VALUE_BYTES)?)
        .map_err(|error| error.to_string())?;
    crate::runtime::workflow::expressions::bounded_value_bytes(&context)
        .map_err(|error| error.to_string())?;
    let result = super::render_context(template, &context).map_err(|error| error.to_string())?;
    let output = std::fs::File::create("output").map_err(|error| error.to_string())?;
    serde_json::to_writer(output, &result).map_err(|error| error.to_string())
}

fn read_file(name: &std::path::Path, limit: usize) -> Result<Vec<u8>, String> {
    let mut bytes = Vec::new();
    std::fs::File::open(name)
        .map_err(|error| error.to_string())?
        .take((limit + 1) as u64)
        .read_to_end(&mut bytes)
        .map_err(|error| error.to_string())?;
    if bytes.len() > limit {
        return Err(format!(
            "Template renderer {} exceeds {limit} bytes",
            name.display()
        ));
    }
    Ok(bytes)
}
