use super::{HookHandler, decode_reply};
use crate::credentials::{CredentialSnapshot, SourceCredentials};
use crate::local_runtime::session_runtime_manager::{
    LocalExecutionEndpoint, SessionExecutionScope, workspace_entry,
};
use crate::runtime::cancellation::CancellationSignal;
use crate::runtime::process_output::{Delivery, OutputAccounting};
use base64::Engine as _;
use rustx_execution_protocol::process::{
    HookCommandTarget, InputOutcome, MAX_PROCESS_DATA_BYTES, OperationId, OperationState,
    ProcessOperationKey, ProcessProgram, ProcessReply, ProcessRequest, ProcessSpec, ProcessStdin,
    SettledDisposition, SettledSnapshot,
};
use rustx_types::hooks::{HookOutcome, HookPhase};
use std::io;
use std::sync::Arc;
use std::time::{Duration, Instant};

const POLL: Duration = Duration::from_millis(20);
const CLEANUP: Duration = Duration::from_secs(5);
const CAP: u32 = 64 * 1024;

fn failure(detail: &'static str) -> HookOutcome {
    HookOutcome::HandlerFailed {
        detail: detail.into(),
    }
}

pub(super) struct CommandOperation {
    endpoint: Arc<LocalExecutionEndpoint>,
    key: ProcessOperationKey,
    pub target: HookCommandTarget,
    trace_credentials: SourceCredentials,
    spec: ProcessSpec,
    input_applied: std::sync::atomic::AtomicBool,
    registered: std::sync::atomic::AtomicBool,
}

async fn exchange(
    endpoint: &Arc<LocalExecutionEndpoint>,
    request: ProcessRequest,
    deadline: Instant,
    gate: Option<(CancellationSignal, super::DispatchAuthority)>,
) -> io::Result<ProcessReply> {
    let request = Arc::new(request);
    loop {
        if Instant::now() >= deadline {
            return Err(io::ErrorKind::TimedOut.into());
        }
        let endpoint = endpoint.clone();
        let request = request.clone();
        let gate = gate.clone();
        let reply = tokio::task::spawn_blocking(move || {
            endpoint.agent_process(&request, deadline, || {
                if gate
                    .as_ref()
                    .is_some_and(|(signal, check)| signal.is_cancelled() || !check())
                {
                    return Err(io::ErrorKind::Interrupted.into());
                }
                Ok(())
            })
        })
        .await
        .map_err(io::Error::other)?;
        match reply {
            Err(error) if error.kind() == io::ErrorKind::WouldBlock => {
                tokio::time::sleep(POLL).await;
            }
            other => return other,
        }
    }
}

impl CommandOperation {
    pub(super) async fn prepare(
        scope: &SessionExecutionScope,
        handler: &HookHandler,
        credentials: &CredentialSnapshot,
        deadline: Instant,
        cancel: CancellationSignal,
    ) -> Result<Self, HookOutcome> {
        let HookHandler::Command {
            argv,
            cwd,
            env,
            sensitive_env,
        } = handler
        else {
            return Err(failure("expected a command hook"));
        };
        let pinned = scope
            .pin()
            .map_err(|_| failure("Execution Client unavailable"))?;
        let endpoint = pinned
            .endpoint()
            .map_err(|_| failure("Execution Client unavailable"))?;
        let key = endpoint
            .process_key(OperationId::new())
            .map_err(|_| failure("Execution Client is not admitted"))?;
        let cwd = workspace_entry(
            endpoint.workspace(),
            cwd.as_deref().unwrap_or(endpoint.workspace()),
        )
        .map_err(|_| failure("hook directory is outside the admitted Workspace"))?;
        let executable = argv.first().ok_or_else(|| failure("empty command argv"))?;
        let request = ProcessRequest::InspectHookCommand {
            key: key.clone(),
            cwd: cwd.clone(),
            executable: executable.into(),
        };
        // Inspection is read-only. Cancellation can stop waiting here, before
        // registration. The blocking exchange still owns any in-flight reply.
        let gate: super::DispatchAuthority = Arc::new(|| true);
        let inspected = tokio::select! {
            biased;
            () = cancel.cancelled() => return Err(failure("hook inspection cancelled")),
            reply = exchange(&endpoint, request, deadline, Some((cancel.clone(), gate))) => reply,
        };
        let target = match inspected {
            Ok(ProcessReply::HookCommandTarget { target, .. }) => *target,
            _ => return Err(failure("Client cannot verify the hook command target")),
        };
        let mut bindings = SourceCredentials {
            environment: sensitive_env.clone(),
            ..Default::default()
        };
        bindings.literal_redactions = env
            .values()
            .cloned()
            .map(crate::model::catalog::ResolvedCredential::new)
            .collect();
        bindings.capture(credentials.clone());
        let resolved = bindings
            .resolve()
            .map_err(|_| failure("hook credential reference is unavailable"))?;
        let mut environment = env
            .iter()
            .map(|(k, v)| (k.clone(), Some(v.clone())))
            .collect::<std::collections::BTreeMap<_, _>>();
        environment.extend(
            resolved
                .environment
                .iter()
                .map(|(k, v)| (k.clone(), Some(v.expose().to_owned()))),
        );
        let spec = ProcessSpec {
            cwd,
            program: ProcessProgram::HookArgv {
                argv: argv.clone(),
                target: Box::new(target.clone()),
            },
            env: environment,
            timeout_seconds: rustx_types::Seconds::from_millis(1),
            pty: None,
            stdin: ProcessStdin::Streamed,
            capture: true,
            output_cap: CAP,
        };
        Ok(Self {
            endpoint,
            key,
            target,
            trace_credentials: bindings,
            input_applied: std::sync::atomic::AtomicBool::default(),
            registered: std::sync::atomic::AtomicBool::default(),
            spec,
        })
    }

    async fn request(
        &self,
        request: ProcessRequest,
        deadline: Instant,
    ) -> Result<ProcessReply, HookOutcome> {
        exchange(&self.endpoint, request, deadline, None)
            .await
            .map_err(|_| HookOutcome::OutcomeUnknown)
    }

    async fn settled(&self, deadline: Instant) -> Result<SettledSnapshot, HookOutcome> {
        loop {
            match self
                .request(
                    ProcessRequest::Query {
                        key: self.key.clone(),
                    },
                    deadline,
                )
                .await?
            {
                ProcessReply::State {
                    state: OperationState::Settled(snapshot),
                    ..
                } => return Ok(snapshot),
                ProcessReply::State { .. } => tokio::time::sleep(POLL).await,
                _ => return Err(HookOutcome::OutcomeUnknown),
            }
        }
    }

    async fn release(
        &self,
        snapshot: SettledSnapshot,
        deadline: Instant,
    ) -> Result<(), HookOutcome> {
        match self
            .request(
                ProcessRequest::ReleaseOutput {
                    key: self.key.clone(),
                    final_sequence: snapshot.final_sequence,
                },
                deadline,
            )
            .await?
        {
            ProcessReply::OutputReleased { .. } => Ok(()),
            _ => Err(HookOutcome::OutcomeUnknown),
        }
    }

    async fn cleanup(&self, phase: HookPhase, fallback: HookOutcome) -> super::HookResult {
        if !self.registered.load(std::sync::atomic::Ordering::Acquire) {
            return fallback.into();
        }
        let deadline = Instant::now() + CLEANUP;
        let endpoint = self.endpoint.clone();
        let key = self.key.clone();
        let _ = tokio::task::spawn_blocking(move || {
            endpoint.cancel_operation(&key, deadline, || false);
        })
        .await;
        if let Ok(snapshot) = self.settled(Instant::now() + CLEANUP).await
            && snapshot.physical_settlement_proven
            && let Ok(result) = self
                .finish(
                    phase,
                    snapshot,
                    Instant::now() + CLEANUP,
                    Some(fallback.clone()),
                )
                .await
        {
            return result;
        }
        let endpoint = self.endpoint.clone();
        let _ = tokio::task::spawn_blocking(move || endpoint.retire_connection()).await;
        HookOutcome::OutcomeUnknown.into()
    }

    async fn input(&self, bytes: &[u8], deadline: Instant) -> Result<(), HookOutcome> {
        let sequence = 1.into();
        let submitted = self
            .request(
                ProcessRequest::WriteStdin {
                    key: self.key.clone(),
                    sequence,
                    delta_base64: base64::engine::general_purpose::STANDARD.encode(bytes),
                    close: true,
                },
                deadline,
            )
            .await?;
        if !matches!(submitted, ProcessReply::InputAccepted { .. }) {
            return Err(failure("hook stdin was refused"));
        }
        loop {
            match self
                .request(
                    ProcessRequest::InputReceipt {
                        key: self.key.clone(),
                        sequence,
                        abandon_pending: false,
                    },
                    deadline,
                )
                .await?
            {
                ProcessReply::InputReceipt {
                    status: InputOutcome::Applied,
                    ..
                } => return Ok(()),
                ProcessReply::InputReceipt {
                    status: InputOutcome::Pending,
                    ..
                } => tokio::time::sleep(POLL).await,
                _ => return Err(failure("hook stdin did not complete")),
            }
        }
    }

    async fn output(
        &self,
        snapshot: SettledSnapshot,
        deadline: Instant,
    ) -> Result<[Vec<u8>; 2], HookOutcome> {
        let mut output = [Vec::new(), Vec::new()];
        let mut accounting = OutputAccounting::new(false, CAP);
        accounting
            .observe(&OperationState::Settled(snapshot))
            .map_err(|_| HookOutcome::OutcomeUnknown)?;
        while accounting.cursor() < snapshot.final_sequence.get() {
            let reply = self
                .request(
                    ProcessRequest::OutputPage {
                        key: self.key.clone(),
                        cursor: accounting.cursor().into(),
                        max_bytes: CAP,
                    },
                    deadline,
                )
                .await?;
            let ProcessReply::Output {
                sequence,
                stream,
                offset,
                delta_base64,
                capped,
                last,
                ..
            } = reply
            else {
                return Err(HookOutcome::OutcomeUnknown);
            };
            let bytes = base64::engine::general_purpose::STANDARD
                .decode(delta_base64)
                .map_err(|_| HookOutcome::OutcomeUnknown)?;
            let lane = accounting
                .admit(&Delivery {
                    sequence: sequence.get(),
                    stream,
                    offset: offset.get(),
                    bytes: &bytes,
                    capped,
                    last,
                })
                .map_err(|_| HookOutcome::OutcomeUnknown)?;
            output[lane].extend_from_slice(&bytes);
        }
        accounting
            .finish(&snapshot)
            .map_err(|_| HookOutcome::OutcomeUnknown)?;
        Ok(output)
    }

    async fn invoke(
        &self,
        phase: HookPhase,
        event: &[u8],
        deadline: Instant,
        cancellation: &CancellationSignal,
        authorized: &super::DispatchAuthority,
    ) -> Result<super::HookResult, HookOutcome> {
        let register = ProcessRequest::Register {
            key: self.key.clone(),
            spec: self.spec.clone(),
            fingerprint: self.spec.fingerprint(),
        };
        self.registered
            .store(true, std::sync::atomic::Ordering::Release);
        if !matches!(
            self.request(register, deadline).await?,
            ProcessReply::Registered { .. }
        ) {
            self.registered
                .store(false, std::sync::atomic::Ordering::Release);
            return Err(failure("Client refused hook registration"));
        }
        let start = exchange(
            &self.endpoint,
            ProcessRequest::Start {
                key: self.key.clone(),
            },
            deadline,
            Some((cancellation.clone(), authorized.clone())),
        )
        .await;
        match start {
            Ok(ProcessReply::State { .. }) => {}
            Err(error) if rustx_execution_server::ProcessOutcomeUnknown::is(&error) => {
                return Err(HookOutcome::OutcomeUnknown);
            }
            Err(error) if error.kind() == io::ErrorKind::TimedOut => {
                return Err(HookOutcome::TimedOut);
            }
            _ => return Err(failure("hook START was refused")),
        }
        self.input(event, deadline).await?;
        self.input_applied
            .store(true, std::sync::atomic::Ordering::Release);
        let snapshot = self.settled(deadline).await?;
        self.finish(phase, snapshot, deadline, None).await
    }

    async fn finish(
        &self,
        phase: HookPhase,
        snapshot: SettledSnapshot,
        deadline: Instant,
        fallback: Option<HookOutcome>,
    ) -> Result<super::HookResult, HookOutcome> {
        if !snapshot.physical_settlement_proven {
            return Err(HookOutcome::OutcomeUnknown);
        }
        let [stdout, stderr] = self.output(snapshot, deadline).await?;
        let redact = |text: String| self.trace_credentials.redact(&text);
        let capture = |bytes: &[u8], truncated: bool| rustx_types::hooks::HookStream {
            text: std::str::from_utf8(bytes)
                .ok()
                .map(|s| redact(s.to_owned())),
            truncated,
        };
        let mut outcome = match snapshot.disposition {
            SettledDisposition::Known if snapshot.stdout_truncated || snapshot.stderr_truncated => {
                failure("hook capture was truncated")
            }
            SettledDisposition::Known
                if snapshot.exit_code == Some(0)
                    && self
                        .input_applied
                        .load(std::sync::atomic::Ordering::Acquire) =>
            {
                decode_reply(phase, &stdout)
            }
            SettledDisposition::Unknown => HookOutcome::OutcomeUnknown,
            SettledDisposition::TimedOut => HookOutcome::TimedOut,
            _ => fallback.unwrap_or_else(|| failure("hook process failed")),
        };
        if let HookOutcome::Returned {
            reply:
                rustx_types::hooks::HookDecision::Deny { reason }
                | rustx_types::hooks::HookDecision::AdditionalContext { text: reason }
                | rustx_types::hooks::HookDecision::ContinueOnce { reason },
        } = &mut outcome
        {
            *reason = redact(std::mem::take(reason));
        }
        let evidence = rustx_types::hooks::HookEvidence::Command {
            stdout: capture(&stdout, snapshot.stdout_truncated),
            stderr: capture(&stderr, snapshot.stderr_truncated),
            exit_code: snapshot.exit_code,
            physical_settlement_proven: snapshot.physical_settlement_proven,
        };
        self.release(snapshot, Instant::now() + CLEANUP).await?;
        Ok(super::HookResult {
            outcome,
            evidence: Some(evidence),
        })
    }

    pub(super) async fn run(
        mut self,
        phase: HookPhase,
        event: Vec<u8>,
        deadline: Instant,
        cancellation: CancellationSignal,
        authorized: super::DispatchAuthority,
    ) -> super::HookResult {
        if event.len() > MAX_PROCESS_DATA_BYTES {
            return failure("hook input exceeds the process input limit").into();
        }
        let remaining = deadline.saturating_duration_since(Instant::now());
        self.spec.timeout_seconds = rustx_types::Seconds::from_millis(
            u64::try_from(remaining.as_millis()).unwrap_or(u64::MAX),
        );
        if self.spec.timeout_seconds.duration().is_zero() {
            return HookOutcome::TimedOut.into();
        }
        if self.spec.validate().is_err() {
            return failure("hook process specification was refused").into();
        }
        tokio::spawn(async move {
            let result = tokio::select! {
                biased;
                ()=cancellation.cancelled()=>Err(failure("hook cancelled")),
                ()=tokio::time::sleep_until(deadline.into())=>Err(HookOutcome::TimedOut),
                result=self.invoke(phase,&event,deadline,&cancellation,&authorized)=>result,
            };
            match result {
                Ok(outcome) => outcome,
                Err(outcome) => self.cleanup(phase, outcome).await,
            }
        })
        .await
        .unwrap_or_else(|_| HookOutcome::OutcomeUnknown.into())
    }
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;
    use rustx_types::hooks::HookDecision;
    use std::os::unix::fs::PermissionsExt as _;

    #[tokio::test(flavor = "multi_thread")]
    async fn client_hook_receives_one_json_value_and_settles_without_a_tool_call() {
        check_command(
            HookPhase::PreToolUse,
            r#"{"decision":"allow"}"#,
            HookDecision::Allow,
        )
        .await;
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn command_observers_accept_context_only_before_model_request() {
        check_command(
            HookPhase::BeforeModelRequest,
            r#"{"decision":"observe","additional_context":"revision 7"}"#,
            HookDecision::AdditionalContext {
                text: "revision 7".into(),
            },
        )
        .await;
        check_command(
            HookPhase::AfterRun,
            r#"{"decision":"observe"}"#,
            HookDecision::Observe,
        )
        .await;
    }

    async fn check_command(phase: HookPhase, result: &str, expected: HookDecision) {
        let root = tempfile::tempdir().unwrap();
        let workspace = root.path().join("workspace");
        std::fs::create_dir(&workspace).unwrap();
        let private = (cfg!(target_os = "linux")
            && std::env::var_os("RUSTX_MOUNT_VIEW_PROOF").is_some())
        .then(|| tempfile::tempdir().unwrap());
        let physical = private
            .as_ref()
            .map_or(workspace.as_path(), tempfile::TempDir::path);
        let execution = crate::session_execution_support::ExecutionFixture::with_mount_view(
            &workspace,
            private.as_ref().map(tempfile::TempDir::path),
        );
        let program =
            format!(r#"cat > hook-input && printf '%s' '{{"version":1,"result":{result}}}'"#);
        if private.is_some() {
            std::fs::write(workspace.join("check-hook"), "#!/bin/sh\ntouch server-ran").unwrap();
            std::fs::set_permissions(
                workspace.join("check-hook"),
                std::fs::Permissions::from_mode(0o700),
            )
            .unwrap();
        }
        let executable = physical.join("check-hook");
        std::fs::write(&executable, format!("#!/bin/sh\n{program}")).unwrap();
        std::fs::set_permissions(&executable, std::fs::Permissions::from_mode(0o700)).unwrap();
        let handler = HookHandler::Command {
            argv: vec!["./check-hook".into()],
            cwd: None,
            env: std::collections::BTreeMap::default(),
            sensitive_env: std::collections::BTreeMap::default(),
        };
        let deadline = Instant::now() + Duration::from_secs(10);
        let operation = CommandOperation::prepare(
            &execution.scope,
            &handler,
            &CredentialSnapshot::default(),
            deadline,
            CancellationSignal::new(),
        )
        .await
        .unwrap();
        let event = serde_json::to_vec(
            &serde_json::json!({"version":1,"phase":phase,"conversation_id":"test"}),
        )
        .unwrap();
        let outcome = operation
            .run(
                phase,
                event.clone(),
                deadline,
                CancellationSignal::new(),
                Arc::new(|| true),
            )
            .await;
        assert_eq!(outcome.outcome, HookOutcome::Returned { reply: expected });
        assert_eq!(std::fs::read(physical.join("hook-input")).unwrap(), event);
        if private.is_some() {
            assert!(!workspace.join("server-ran").exists());
            assert!(!workspace.join("hook-input").exists());
        }
    }
}
