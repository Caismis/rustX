use super::super::super::{PreparedPythonPackage, PythonToolError as Error, io_error, shell_quote};
use rustx_execution_protocol::python::{PythonAction, PythonOutcome};
use rustx_process_supervisor::{
    process_runner::{
        ProcessOutcomeIntent, RunnerBackedProcessRunner, SupervisedCommandSpec,
        SupervisedProcessRunner,
    },
    signal::ProcessSignal,
};
use std::{path::Path, time::Duration};

pub(super) async fn execute(
    package: &PreparedPythonPackage,
    workspace: &Path,
    action: PythonAction,
    signal: &ProcessSignal,
) -> Result<PythonOutcome, Error> {
    let spec = package.launch(workspace.to_path_buf());
    // Do not put arguments, credentials or results in command lines or logs.
    let input = tempfile::NamedTempFile::new().map_err(io_error)?;
    serde_json::to_writer(input.as_file(), &action).map_err(io_error)?;
    let command = format!(
        "{} -I -B -c {} {} {}",
        shell_quote(&spec.program),
        shell_quote(Path::new(include_str!("trial.py"))),
        shell_quote(&package.source_root),
        shell_quote(input.path())
    );
    let marker = package.launch_marker()?;
    let output = RunnerBackedProcessRunner
        .run(
            SupervisedCommandSpec {
                command,
                cwd: spec.cwd,
                command_environment: spec.environment,
                timeout: Some(Duration::from_secs(30)),
                cancellation: signal.clone(),
            },
            None,
        )
        .await
        .map_err(Error::Unconfirmed)?;
    if !output.physical_settlement_proven {
        return Err(Error::Unconfirmed(
            "Python trial process did not settle".into(),
        ));
    }
    std::fs::remove_file(marker).map_err(io_error)?;
    match output.intent {
        ProcessOutcomeIntent::Cancelled => return Ok(PythonOutcome::Cancelled),
        ProcessOutcomeIntent::TimedOut => {
            return Err(Error::Environment("Python trial timed out".into()));
        }
        ProcessOutcomeIntent::Completed if output.exit_code == Some(0) => {}
        _ => return Err(Error::Environment("Python trial failed".into())),
    }
    if output.stdout.len() > 128 * 1024 {
        return Err(Error::Environment("Python result too large".into()));
    }
    match serde_json::from_slice(&output.stdout) {
        Ok(
            value @ (PythonOutcome::Tools { .. }
            | PythonOutcome::Output { .. }
            | PythonOutcome::Error { .. }),
        ) => Ok(value),
        _ => Err(Error::Environment("Invalid Python result".into())),
    }
}
