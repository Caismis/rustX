//! Keep each trial bound to one admitted Client even across workspace changes.
use super::{
    AppServerConnection, ErrorData, LocalExecutionEndpoint, MethodResult, RpcError,
    ServerOperation, SessionId, SourceTarget, domain, workspace_catalog_endpoint,
};
use rustx_execution_protocol::{
    mcp::{PythonSourceReply as Reply, PythonSourceRequest as Request, PythonSourceScope},
    process::OperationId,
    python::{PythonAction as Action, PythonOutcome as Outcome},
};
use std::{
    sync::Arc,
    time::{Duration, Instant},
};
use tokio_util::sync::CancellationToken;

struct Registration<'a>(&'a AppServerConnection, Option<String>, CancellationToken);
impl Drop for Registration<'_> {
    fn drop(&mut self) {
        self.2.cancel();
        if let Some(token) = self.1.take() {
            self.0
                .python_jobs
                .lock()
                .expect("python jobs")
                .remove(&token);
        }
    }
}

impl AppServerConnection {
    pub(super) async fn python_workbench(
        &self,
        target: SourceTarget,
        session: Option<SessionId>,
        scope: PythonSourceScope,
        name: String,
        action: Action,
        owner: ServerOperation,
    ) -> Result<MethodResult, RpcError> {
        let token = match &action {
            Action::Cancel { token } => {
                if let Some(cancel) = self.python_jobs.lock().expect("python jobs").get(token) {
                    cancel.cancel();
                }
                return Ok(MethodResult::PythonWorkbench {
                    result: Outcome::Cancelled,
                });
            }
            Action::Prepare { token }
            | Action::Rebuild { token }
            | Action::Inspect { token, .. }
            | Action::Run { token, .. } => Some(token.clone()),
            _ => None,
        };
        let cancel = CancellationToken::new();
        if let Some(token) = &token {
            let mut jobs = self.python_jobs.lock().expect("python jobs");
            if token.is_empty() || token.len() > 128 || jobs.contains_key(token) {
                return Err(domain(ErrorData::InvalidParams));
            }
            jobs.insert(token.clone(), cancel.clone());
        }
        let _guard = Registration(self, token, cancel.clone());
        let result = self
            .with_catalog_execution(
                target,
                session,
                owner,
                move |manager, target, execution, owner| async move {
                    let endpoint = workspace_catalog_endpoint(&manager, &target, &execution)?
                        .ok_or_else(|| domain(ErrorData::InvalidParams))?;
                    tokio::task::spawn_blocking(move || {
                        let _owner = owner;
                        let _execution = execution;
                        exchange(&endpoint, scope, name, action, &cancel)
                    })
                    .await
                    .map_err(|_| domain(ErrorData::OperationFailed))?
                    .map_err(|_| domain(ErrorData::ExecutionUnavailable))
                },
            )
            .await?;
        Ok(MethodResult::PythonWorkbench { result })
    }
}

fn exchange(
    endpoint: &Arc<LocalExecutionEndpoint>,
    scope: PythonSourceScope,
    name: String,
    action: Action,
    cancel: &CancellationToken,
) -> std::io::Result<Outcome> {
    let key = endpoint.process_key(OperationId::new())?;
    let until = Instant::now() + Duration::from_secs(180);
    let send =
        |request| endpoint.managed_python_source(&request, Instant::now() + Duration::from_secs(5));
    if matches!(action, Action::List) {
        let mut names = Vec::new();
        let mut expected_revision = None;
        let mut after = None;
        while !cancel.is_cancelled() && Instant::now() < until {
            let Reply::Names {
                names: page,
                revision,
            } = send(Request::List {
                scope,
                after,
                expected_revision,
            })?
            else {
                return Err(std::io::Error::other("Python catalog unavailable"));
            };
            if names.len() + page.len() > 4096 {
                return Err(std::io::Error::other("Python catalog exceeds limit"));
            }
            let complete = page.len() < rustx_execution_protocol::MAX_DIRECTORY_PAGE_ENTRIES;
            after = page.last().cloned();
            expected_revision = revision;
            names.extend(page);
            if complete {
                return Ok(Outcome::Names { names });
            }
        }
        return Ok(Outcome::Cancelled);
    }
    let mut request = Request::Workbench {
        key: key.clone(),
        scope,
        name,
        action,
    };
    let mut delay = Duration::from_millis(10);
    while !cancel.is_cancelled() && Instant::now() < until {
        match send(request) {
            Ok(Reply::Capturing) => {}
            Ok(Reply::Workbench(result)) => return Ok(result),
            Ok(_) => return Err(std::io::Error::other("Python operation refused")),
            Err(error) => {
                let _ = send(Request::WorkbenchStop { key });
                return Err(error);
            }
        }
        std::thread::sleep(delay);
        delay = (delay * 2).min(Duration::from_millis(250));
        request = Request::WorkbenchState { key: key.clone() };
    }
    send(Request::WorkbenchStop { key })?;
    Ok(if cancel.is_cancelled() {
        Outcome::Cancelled
    } else {
        Outcome::Error {
            message: "Python operation timed out".into(),
        }
    })
}
