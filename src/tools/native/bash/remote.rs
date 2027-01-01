use std::io;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use base64::Engine as _;
use rustx_execution_protocol::DecimalU64;
use rustx_execution_protocol::process::{
    BashCaptureResult, BashCaptureState, BashTextSeal, MAX_IMMUTABLE_STDIN_BYTES,
    MAX_PROCESS_DATA_BYTES, OperationId, OperationState, ProcessOperationKey, ProcessProgram,
    ProcessReply, ProcessRequest, ProcessSpec, ProcessStdin, SettledDisposition, SettledSnapshot,
};
use rustx_process_supervisor::output_text::{IncrementalUtf8Decoder, TextPreviewCapture};
use rustx_transcript::context::status::JobActivity;
use sha2::{Digest as _, Sha256};

use super::BashInput;
use crate::local_runtime::session_runtime_manager::LocalExecutionEndpoint;
use crate::runtime::identity::ConversationId;
use crate::tools::environment::ToolEnvironment;
use crate::tools::native::support::failed_result;
use crate::tools::workspace::Workspace;
use rustx_transcript::runtime::cancellation::ExecutionCancellation;
use rustx_transcript::tools::types::{
    ManagedOutputContinuation, ToolCancellationPhase, ToolExecutionResult, ToolExecutionStatus,
    ToolInvocation, ToolInvocationId, ToolResultContent, TruncationState,
};
use {crate::tools::executor::ToolExecutionContext, rustx_host::tools::ToolExecutionHandle};

mod stdout;

const POLL: Duration = Duration::from_millis(20);
const MAX_SETTLEMENT_POLL: Duration = Duration::from_millis(160);
const EXCHANGE_BUDGET: Duration = rustx_execution_protocol::transport::PAGE_REQUEST_TIMEOUT;
const PROGRAMMATIC_PREVIEW_BYTES: usize = 1024 * 1024;

#[derive(Clone)]
pub(crate) struct BashOutputLocator {
    path: PathBuf,
}

impl BashOutputLocator {
    pub(crate) fn key_for(
        &self,
        endpoint: &LocalExecutionEndpoint,
    ) -> io::Result<ProcessOperationKey> {
        endpoint.bash_output_key(&self.path)
    }
}

pub(crate) fn operation_at(path: &Path) -> Option<BashOutputLocator> {
    rustx_execution_protocol::output_name::is_log_path(path).then(|| BashOutputLocator {
        path: path.to_owned(),
    })
}

#[derive(Default, PartialEq)]
enum LogUse {
    #[default]
    Private,
    Inline,
    Handoff,
    Published,
}

pub(crate) struct BashCaptureOwner {
    endpoint: Arc<LocalExecutionEndpoint>,
    key: ProcessOperationKey,
    log_use: Mutex<LogUse>,
    discard_started: AtomicBool,
}

impl BashCaptureOwner {
    async fn output_path(
        &self,
        conversation: &ConversationId,
        seal: Option<BashTextSeal>,
    ) -> io::Result<PathBuf> {
        match exchange(
            &self.endpoint,
            ProcessRequest::BashOutputPath {
                key: self.key.clone(),
                conversation: conversation.as_str().to_owned(),
                seal,
            },
            None,
        )
        .await?
        {
            ProcessReply::BashOutputPath { path, .. } => {
                self.endpoint
                    .bind_bash_output(&path, self.key.operation, conversation.as_str())?;
                Ok(path)
            }
            _ => Err(io::Error::other("the Client could not verify the Bash log")),
        }
    }

    pub(crate) async fn live_output_tail(
        &self,
        conversation: &ConversationId,
    ) -> Option<(String, bool)> {
        match exchange(
            &self.endpoint,
            ProcessRequest::BashOutputTail {
                key: self.key.clone(),
                conversation: conversation.as_str().to_owned(),
            },
            None,
        )
        .await
        {
            Ok(ProcessReply::BashOutputTail {
                text, truncated, ..
            }) => Some((text, truncated)),
            _ => None,
        }
    }

    pub(crate) async fn state(&self) -> io::Result<OperationState> {
        let request = ProcessRequest::Query {
            key: self.key.clone(),
        };
        match exchange(&self.endpoint, request, None).await? {
            ProcessReply::State { state, .. } => Ok(state),
            _ => Err(io::Error::other(
                "the Client could not account for the operation",
            )),
        }
    }

    async fn rollback(&self) {
        let endpoint = &self.endpoint;
        let key = &self.key;
        deliver_cancel(endpoint.clone(), key.clone(), Arc::default()).await;
        if let Ok(OperationState::Settled(snapshot)) = self.state().await {
            let release = exchange(
                endpoint,
                ProcessRequest::ReleaseOutput {
                    key: key.clone(),
                    final_sequence: snapshot.final_sequence,
                },
                None,
            )
            .await;
            if !matches!(release, Ok(ProcessReply::OutputReleased { .. })) {
                endpoint.cut_pair_if_open();
            } else if !self.published()
                && let Some(discard) = self.discard()
            {
                let _ = discard.await;
            }
        } else {
            endpoint.cut_pair_if_open();
        }
    }

    fn claim(&self, usage: LogUse) -> bool {
        let mut current = self.log_use.lock().expect("Bash log ownership");
        if *current != LogUse::Private {
            return false;
        }
        *current = usage;
        true
    }

    pub(crate) fn claim_handoff(&self) -> bool {
        self.claim(LogUse::Handoff)
    }

    pub(crate) fn publish(&self) {
        let mut current = self.log_use.lock().expect("Bash log ownership");
        assert!(matches!(*current, LogUse::Private | LogUse::Handoff));
        *current = LogUse::Published;
    }

    fn published(&self) -> bool {
        *self.log_use.lock().expect("Bash log ownership") == LogUse::Published
    }

    fn stream_sealed(
        &self,
        conversation: &ConversationId,
        seal: BashTextSeal,
        mut consume: impl FnMut(&[u8]) -> io::Result<()>,
    ) -> io::Result<()> {
        let length = seal.length.get();
        let mut offset = 0;
        while offset < length {
            let page = self.endpoint.sealed_bash_page(
                &self.key,
                conversation.as_str(),
                offset,
                Instant::now() + EXCHANGE_BUDGET,
            )?;
            if page.metadata.size != seal.length || page.bytes.is_empty() {
                return Err(io::Error::other("discontinuous Bash capture"));
            }
            consume(&page.bytes)?;
            offset += page.bytes.len() as u64;
        }
        Ok(())
    }

    pub(crate) fn discard(&self) -> Option<tokio::task::JoinHandle<()>> {
        if self.discard_started.swap(true, Ordering::AcqRel) {
            return None;
        }
        Some(tokio::spawn(
            self.endpoint.clone().discard_bash_capture(self.key.clone()),
        ))
    }
}

pub(crate) struct PreparedBash {
    pub(crate) authority: Option<crate::tools::invocation::JobAuthority>,
    pub(crate) activity: Arc<std::sync::Mutex<JobActivity>>,
    pub(crate) intent: rustx_transcript::tools::background::JobIntent,
    operation: std::sync::Mutex<Option<RemoteBash>>,
    output: PathBuf,
    capture: Arc<BashCaptureOwner>,
}

impl PreparedBash {
    pub(crate) async fn register(
        invocation: &ToolInvocation,
        workspace: &Workspace,
        conversation: &ConversationId,
        environment: &ToolEnvironment,
        cancellation: &ExecutionCancellation,
    ) -> io::Result<Self> {
        let operation = RemoteBash::register(
            invocation,
            workspace,
            conversation,
            environment,
            cancellation,
            true,
            None,
        )
        .await?;
        Ok(Self {
            authority: cancellation.hard_deadline().map(|deadline| {
                Arc::new(move || tokio::time::Instant::now() < deadline)
                    as crate::tools::invocation::JobAuthority
            }),
            intent: operation.intent,
            activity: operation.activity.clone(),
            output: operation.capture.output_path(conversation, None).await?,
            capture: operation.capture.clone(),
            operation: std::sync::Mutex::new(Some(operation)),
        })
    }

    pub(crate) fn with_authority(
        mut self,
        grant: Option<crate::tools::invocation::JobAuthority>,
    ) -> Self {
        if let Some(grant) = grant {
            let clock = self.authority.take();
            self.authority = Some(Arc::new(move || {
                clock.as_ref().is_none_or(|active| active()) && grant()
            }));
        }
        self
    }

    pub(crate) fn set_start_gate(&self, gate: StartGate) {
        if let Some(operation) = self.operation.lock().expect("prepared Bash").as_mut() {
            operation.start_gate = Some(gate);
        }
    }

    pub(crate) fn output(&self) -> &Path {
        &self.output
    }

    pub(crate) fn capture_owner(&self) -> &Arc<BashCaptureOwner> {
        &self.capture
    }

    #[cfg(test)]
    pub(crate) fn hold_before_start(
        &self,
    ) -> (
        tokio::sync::oneshot::Receiver<()>,
        tokio::sync::oneshot::Sender<()>,
    ) {
        let (entered, observed) = tokio::sync::oneshot::channel();
        let (release, parked) = tokio::sync::oneshot::channel();
        self.operation.lock().unwrap().as_mut().unwrap().start_hold = Some((entered, parked));
        (observed, release)
    }
    pub(crate) fn start<'a>(&self, context: ToolExecutionContext<'a>) -> ToolExecutionHandle<'a> {
        let operation = self.operation.lock().expect("prepared Bash").take();
        let cancellation = context.cancellation.clone();
        ToolExecutionHandle::settled_by_prepared_operation(
            Box::pin(async move {
                match operation {
                    Some(operation) => operation.run(&context).await,
                    None => failed_result("the Agent Bash registration has already been consumed"),
                }
            }),
            cancellation,
        )
    }
}

pub(crate) async fn run(
    invocation: &ToolInvocation,
    context: &ToolExecutionContext<'_>,
) -> ToolExecutionResult {
    match RemoteBash::register(
        invocation,
        context.workspace,
        context.conversation_id,
        context.environment,
        &context.cancellation,
        false,
        context.stdout_capture.as_ref(),
    )
    .await
    {
        Ok(operation) => operation.run(context).await,
        Err(error) if error.kind() == io::ErrorKind::TimedOut => {
            terminal(ToolExecutionStatus::TimedOut)
        }
        Err(error) if error.kind() == io::ErrorKind::Interrupted => terminal(
            context
                .cancellation
                .native_status(ToolCancellationPhase::BeforeStart),
        ),
        Err(error) => failed_result(error.to_string()),
    }
}

type StartGate = Arc<dyn Fn() -> bool + Send + Sync>;

struct RemoteBash {
    activity: Arc<std::sync::Mutex<JobActivity>>,
    intent: rustx_transcript::tools::background::JobIntent,
    capture: Arc<BashCaptureOwner>,
    live_output: bool,
    programmatic: bool,
    cleanup: bool,
    start_gate: Option<StartGate>,
    #[cfg(test)]
    start_hold: Option<(
        tokio::sync::oneshot::Sender<()>,
        tokio::sync::oneshot::Receiver<()>,
    )>,
}

fn workflow_stdin(
    workflow: Option<&crate::tools::invocation::WorkflowBashIo<'_>>,
) -> io::Result<(Option<Vec<u8>>, ProcessStdin)> {
    let payload = workflow
        .and_then(|io| io.stdin)
        .map(|input| rustx_bounded_json::encode_capped_bytes(input, MAX_IMMUTABLE_STDIN_BYTES))
        .transpose()
        .map_err(io::Error::other)?;
    let stdin = match &payload {
        Some(bytes) => ProcessStdin::Immutable {
            length: u32::try_from(bytes.len()).map_err(io::Error::other)?,
            sha256: Sha256::digest(bytes).into(),
        },
        None => ProcessStdin::Closed,
    };
    Ok((payload, stdin))
}

fn process_timeout(
    input: &BashInput,
    cancellation: &ExecutionCancellation,
    live_output: bool,
) -> io::Result<rustx_execution_protocol::Seconds> {
    use rustx_execution_protocol::Seconds;
    if live_output {
        return Ok(Seconds::from_secs(0));
    }
    let command = rustx_transcript::tools::limits::bash_foreground_budget(input.explicit_timeout());
    let remaining = cancellation.hard_deadline().map_or(command, |deadline| {
        command.min(deadline.saturating_duration_since(tokio::time::Instant::now()))
    });
    let millis = u64::try_from(remaining.as_millis()).map_err(io::Error::other)?;
    if millis == 0 {
        return Err(io::ErrorKind::TimedOut.into());
    }
    Ok(Seconds::from_millis(millis))
}

impl RemoteBash {
    #[allow(clippy::too_many_arguments)]
    async fn register(
        invocation: &ToolInvocation,
        workspace: &Workspace,
        conversation: &ConversationId,
        environment: &ToolEnvironment,
        cancellation: &ExecutionCancellation,
        live_output: bool,
        workflow: Option<&crate::tools::invocation::WorkflowBashIo<'_>>,
    ) -> io::Result<Self> {
        if cancellation.is_cancelled() {
            return Err(io::ErrorKind::Interrupted.into());
        }
        let input = BashInput::parse(&invocation.arguments).map_err(io::Error::other)?;
        if !live_output && input.run_in_background {
            return Err(io::Error::other(
                "background Bash requires an admitted Job owner",
            ));
        }
        let endpoint = workspace
            .execution_scope()
            .ok_or_else(|| {
                io::Error::new(
                    io::ErrorKind::NotConnected,
                    "Session execution unavailable: no admitted Execution Client",
                )
            })?
            .endpoint()?;
        if workspace.root().as_os_str() != endpoint.workspace().as_os_str() {
            return Err(io::Error::new(
                io::ErrorKind::PermissionDenied,
                "the admitted Client owns a different workspace root",
            ));
        }
        let (payload, stdin) = workflow_stdin(workflow)?;
        let key = endpoint.process_key(OperationId::new())?;
        let timeout_seconds = process_timeout(&input, cancellation, live_output)?;
        let spec = ProcessSpec {
            cwd: PathBuf::new(),
            program: ProcessProgram::Shell {
                command: input.command,
                conversation: conversation.as_str().to_owned(),
                live_output,
            },
            env: environment
                .authorized_entries()
                .iter()
                .map(|(key, value)| (key.clone(), Some(value.clone())))
                .collect(),
            timeout_seconds,
            pty: None,
            stdin,
            capture: workflow.is_some(),
            output_cap: 0,
        };
        spec.validate()
            .map_err(|error| io::Error::new(io::ErrorKind::InvalidInput, error))?;
        let mut operation = Self {
            intent: input.job_intent,
            activity: Arc::new(std::sync::Mutex::new(input.job_kind.activity())),
            capture: Arc::new(BashCaptureOwner {
                endpoint,
                key,
                log_use: Mutex::default(),
                discard_started: AtomicBool::default(),
            }),
            live_output,
            programmatic: matches!(invocation.id, ToolInvocationId::Programmatic { .. }),
            cleanup: true,
            start_gate: None,
            #[cfg(test)]
            start_hold: None,
        };
        match operation
            .exchange(
                ProcessRequest::RegisterAgentBash {
                    key: operation.capture.key.clone(),
                    fingerprint: spec.fingerprint(),
                    spec,
                },
                Some(cancellation),
            )
            .await?
        {
            ProcessReply::Registered { .. } => {
                if let Some(bytes) = payload
                    && let Err(error) = operation.stage_stdin(&bytes, cancellation).await
                {
                    operation.capture.rollback().await;
                    operation.cleanup = false;
                    return Err(error);
                }
                Ok(operation)
            }
            ProcessReply::Refused { reason, .. } => {
                operation.cleanup = false;
                Err(io::Error::other(reason))
            }
            ProcessReply::Conflict { .. } => {
                operation.cleanup = false;
                Err(io::Error::other(
                    "the Client refused conflicting Agent Bash registration",
                ))
            }
            _ => Err(io::Error::other(
                "the Execution Client did not register Agent Bash",
            )),
        }
    }

    async fn stage_stdin(
        &self,
        payload: &[u8],
        cancellation: &ExecutionCancellation,
    ) -> io::Result<()> {
        let mut offset = 0;
        for page in payload.chunks(MAX_PROCESS_DATA_BYTES) {
            let end = offset + u32::try_from(page.len()).map_err(io::Error::other)?;
            let reply = self
                .exchange(
                    ProcessRequest::StageStdin {
                        key: self.capture.key.clone(),
                        offset,
                        delta_base64: base64::engine::general_purpose::STANDARD.encode(page),
                    },
                    Some(cancellation),
                )
                .await?;
            if !matches!(reply, ProcessReply::StdinStaged { next_offset, .. } if next_offset == end)
            {
                return Err(io::Error::other(
                    "the Execution Client refused Workflow Code stdin",
                ));
            }
            offset = end;
        }
        Ok(())
    }

    async fn run(mut self, context: &ToolExecutionContext<'_>) -> ToolExecutionResult {
        let cancellation = context.cancellation.clone();
        let stop = tokio_util::sync::CancellationToken::new();
        let _stop_relay_on_drop = stop.clone().drop_guard();
        let settled = Arc::new(AtomicBool::new(false));
        let relay = tokio::spawn({
            let endpoint = self.capture.endpoint.clone();
            let key = self.capture.key.clone();
            let stop = stop.clone();
            let settled = settled.clone();
            let cancellation = cancellation.clone();
            async move {
                tokio::select! {
                    biased;
                    () = stop.cancelled() => {},
                    () = cancellation.cancelled() => {
                        deliver_cancel(endpoint, key, settled).await;
                    }
                }
            }
        });
        #[cfg(test)]
        if let Some((entered, parked)) = self.start_hold.take() {
            let _ = entered.send(());
            let _ = parked.await;
        }
        let outcome = self.run_to_settlement(context, settled.as_ref()).await;
        stop.cancel();
        let _ = relay.await;
        match outcome {
            Ok(result) => {
                self.cleanup = false;
                result
            }
            Err(error) => terminal(ToolExecutionStatus::OutcomeUnknown {
                detail: format!(
                    "Agent Bash could not confirm settlement from its Execution Client: {error}"
                ),
            }),
        }
    }

    async fn wait_for_settlement(&self, mut state: OperationState) -> io::Result<SettledSnapshot> {
        let mut observed_bytes = 0;
        let mut interval = POLL;
        loop {
            if let OperationState::Settled(snapshot) = state {
                return Ok(snapshot);
            }
            if let OperationState::Running { output_bytes } = state {
                let now = chrono::Utc::now();
                let mut activity = self.activity.lock().expect("Bash activity");
                activity.started_at.get_or_insert(now);
                activity.continuous_output = true;
                if output_bytes.get() > observed_bytes {
                    activity.last_output_at = Some(now);
                    observed_bytes = output_bytes.get();
                }
            }
            tokio::time::sleep(interval).await;
            state = self.capture.state().await?;
            interval = (interval * 2).min(MAX_SETTLEMENT_POLL);
        }
    }

    async fn run_to_settlement(
        &self,
        context: &ToolExecutionContext<'_>,
        settled: &std::sync::atomic::AtomicBool,
    ) -> io::Result<ToolExecutionResult> {
        let start = Instant::now();
        let started = self
            .exchange(
                ProcessRequest::Start {
                    key: self.capture.key.clone(),
                },
                Some(&context.cancellation),
            )
            .await;
        let (state, before_start) = match started {
            Ok(ProcessReply::State { state, .. }) => (state, false),
            Err(error) if error.kind() == io::ErrorKind::Interrupted => {
                (OperationState::Registered, true)
            }
            Ok(_) => {
                return Err(io::Error::other(
                    "the Client could not identify the registered operation",
                ));
            }
            Err(error) => return Err(error),
        };
        let snapshot = self.wait_for_settlement(state).await?;
        let elapsed = start.elapsed();
        settled.store(
            snapshot.physical_settlement_proven,
            std::sync::atomic::Ordering::Release,
        );
        let (mut capture, client_unavailable) = self.collect_capture(&snapshot).await;
        if let Some(workflow) = &context.stdout_capture {
            let output = capture.as_ref().map(|capture| capture.output);
            let result = project(
                snapshot,
                capture,
                before_start,
                Projection::Workflow,
                &context.cancellation,
            );
            return Ok(self
                .deliver_stdout(context, &workflow.stdout, &snapshot, output, result)
                .await);
        }
        let mut discard_after_release = client_unavailable;
        let mut output_path = None;
        if let Some(projection) = capture.as_mut()
            && matches!(
                projection.output,
                BashCaptureState::Complete | BashCaptureState::Partial
            )
        {
            discard_after_release = true;
            let delivery = if snapshot.physical_settlement_proven {
                self.deliver_text(context, projection).await
            } else {
                Err(io::Error::other("Bash settlement unproven"))
            };
            match delivery {
                Ok(path) => output_path = path,
                Err(error) => {
                    tracing::warn!(%error, "Bash output unavailable");
                    projection.output = BashCaptureState::Unavailable;
                    projection.text_seal = None;
                    projection.total = None;
                    projection.truncated = true;
                }
            }
        }
        let released = self.release(&snapshot).await;
        if !released {
            self.capture.endpoint.cut_pair_if_open();
        }
        let result = project(
            snapshot,
            capture,
            before_start,
            Projection::Command {
                elapsed,
                output_path,
                live: self.live_output,
            },
            &context.cancellation,
        );
        if released
            && snapshot.physical_settlement_proven
            && (discard_after_release
                || ((!self.live_output || self.capture.published())
                    && matches!(
                        result.managed_output.as_deref(),
                        Some(ManagedOutputContinuation::Unavailable { .. })
                    )))
            && let Some(discard) = self.capture.discard()
        {
            let _ = discard.await;
        }
        Ok(result)
    }

    async fn deliver_text(
        &self,
        context: &ToolExecutionContext<'_>,
        projection: &mut BashCaptureResult,
    ) -> io::Result<Option<PathBuf>> {
        let seal = projection.text_seal.ok_or(io::ErrorKind::InvalidData)?;
        let complete = projection.output == BashCaptureState::Complete;
        let owner = self.capture.clone();
        let store = context.artifacts.clone();
        let conversation = context.conversation_id.clone();
        if store.conversation_id() != &conversation {
            return Err(io::ErrorKind::PermissionDenied.into());
        }
        let length = seal.length.get();
        if complete && projection.total != Some(seal.length) {
            return Err(io::ErrorKind::InvalidData.into());
        }
        let expanded = complete && projection.truncated && self.programmatic && !owner.published();
        if complete
            && (!projection.truncated || (expanded && length <= PROGRAMMATIC_PREVIEW_BYTES as u64))
            && owner.claim(LogUse::Inline)
        {
            if expanded {
                let bytes = tokio::task::spawn_blocking(move || {
                    let mut bytes =
                        Vec::with_capacity(usize::try_from(length).expect("bounded preview"));
                    owner.stream_sealed(&conversation, seal, |page| {
                        bytes.extend_from_slice(page);
                        Ok(())
                    })?;
                    String::from_utf8(bytes).map_err(io::Error::other)
                })
                .await
                .map_err(io::Error::other)??;
                projection.combined = bytes;
                projection.truncated = false;
            }
            if projection.combined.len() as u64 != length
                || <[u8; 32]>::from(Sha256::digest(projection.combined.as_bytes())) != seal.sha256
            {
                return Err(io::Error::other("Bash preview does not match its seal"));
            }
            projection.output = BashCaptureState::None;
            projection.text_seal = None;
            return Ok(None);
        }

        let path = owner.output_path(&conversation, None).await?;
        let (path, preview) = tokio::task::spawn_blocking(move || {
            let mut preview = expanded.then(|| TextPreviewCapture::new(PROGRAMMATIC_PREVIEW_BYTES));
            let mut decoder = IncrementalUtf8Decoder::default();
            let mut observe = |page: &[u8]| {
                if let Some(preview) = &mut preview {
                    preview.push(&decoder.push(page));
                }
                Ok(())
            };
            if crate::tools::capture::read_existing(
                &store,
                &path,
                length,
                seal.sha256,
                complete,
                &mut observe,
            )?
            .is_none()
            {
                let mut publication = crate::tools::capture::Publication::start(store)?;
                owner.stream_sealed(&conversation, seal, |page| {
                    publication.append(page)?;
                    observe(page)
                })?;
                publication.finish(length, seal.sha256, Some((&path, complete)))?;
            }
            Ok::<_, io::Error>((
                path,
                preview.map(|mut preview| {
                    preview.push(&decoder.finish());
                    preview.finish()
                }),
            ))
        })
        .await
        .map_err(io::Error::other)??;
        if self
            .capture
            .output_path(context.conversation_id, Some(seal))
            .await?
            != path
        {
            return Err(io::Error::other("the Client's Bash log path changed"));
        }
        if let Some((text, truncated)) = preview {
            projection.combined = text;
            projection.truncated = truncated;
        }
        Ok(Some(path))
    }

    async fn collect_capture(
        &self,
        snapshot: &SettledSnapshot,
    ) -> (Option<BashCaptureResult>, bool) {
        match self
            .exchange(
                ProcessRequest::BashCapture {
                    key: self.capture.key.clone(),
                },
                None,
            )
            .await
        {
            Ok(ProcessReply::BashCapture { capture, .. }) => {
                let discard = capture
                    .as_ref()
                    .is_some_and(|result| result.output == BashCaptureState::Unavailable);
                (capture, discard)
            }
            Ok(ProcessReply::Unknown { .. })
                if snapshot.disposition == SettledDisposition::Cancelled
                    && snapshot.stdout_total.get() == 0
                    && snapshot.stderr_total.get() == 0 =>
            {
                (None, false)
            }
            _ => (Some(unavailable_capture()), false),
        }
    }

    async fn release(&self, snapshot: &SettledSnapshot) -> bool {
        matches!(
            self.exchange(
                ProcessRequest::ReleaseOutput {
                    key: self.capture.key.clone(),
                    final_sequence: snapshot.final_sequence,
                },
                None
            )
            .await,
            Ok(ProcessReply::OutputReleased { .. })
        )
    }

    async fn exchange(
        &self,
        request: ProcessRequest,
        cancellation: Option<&ExecutionCancellation>,
    ) -> io::Result<ProcessReply> {
        let gate = matches!(request, ProcessRequest::Start { .. })
            .then(|| self.start_gate.clone())
            .flatten();
        exchange_with_gate(&self.capture.endpoint, request, cancellation, gate).await
    }
}

impl Drop for RemoteBash {
    fn drop(&mut self) {
        if !self.cleanup || self.capture.discard_started.load(Ordering::Acquire) {
            return;
        }
        let capture = self.capture.clone();
        if let Ok(runtime) = tokio::runtime::Handle::try_current() {
            runtime.spawn(async move { capture.rollback().await });
        } else {
            self.capture.endpoint.cut_pair_if_open();
        }
    }
}

async fn exchange(
    endpoint: &Arc<LocalExecutionEndpoint>,
    request: ProcessRequest,
    cancellation: Option<&ExecutionCancellation>,
) -> io::Result<ProcessReply> {
    exchange_with_gate(endpoint, request, cancellation, None).await
}

async fn exchange_with_gate(
    endpoint: &Arc<LocalExecutionEndpoint>,
    request: ProcessRequest,
    cancellation: Option<&ExecutionCancellation>,
    start_gate: Option<StartGate>,
) -> io::Result<ProcessReply> {
    let deadline = Instant::now() + EXCHANGE_BUDGET;
    #[cfg(test)]
    let expire_capture = matches!(request, ProcessRequest::BashCapture { .. })
        && endpoint.take_bash_capture_expiry_for_test();
    #[cfg(test)]
    let deadline = if expire_capture {
        Instant::now()
    } else {
        deadline
    };
    let request = Arc::new(request);
    loop {
        if cancellation.is_some_and(ExecutionCancellation::is_cancelled) {
            return Err(io::ErrorKind::Interrupted.into());
        }
        let wire_endpoint = endpoint.clone();
        let wire_request = request.clone();
        let cancellation = cancellation.cloned();
        let start_gate = start_gate.clone();
        let result = tokio::task::spawn_blocking(move || {
            let dispatch = || {
                wire_endpoint.agent_process(&wire_request, deadline, || {
                    if start_gate.is_some_and(|gate| !gate()) {
                        return Err(io::ErrorKind::Interrupted.into());
                    }
                    if let Some(cancellation) = cancellation {
                        cancellation
                            .with_active(|| ())
                            .ok_or(io::ErrorKind::Interrupted.into())
                    } else {
                        Ok(())
                    }
                })
            };
            #[cfg(test)]
            if expire_capture {
                let result = wire_endpoint.hold_data_exchange_for_test(dispatch)?;
                assert_eq!(
                    result.as_ref().unwrap_err().kind(),
                    io::ErrorKind::WouldBlock
                );
                return result;
            }
            dispatch()
        })
        .await
        .map_err(io::Error::other)?;
        match result {
            Err(error)
                if Instant::now() < deadline
                    && (error.kind() == io::ErrorKind::WouldBlock
                        || endpoint.retry_process_after_lane_loss(&request, &error)) =>
            {
                tokio::time::sleep(POLL).await;
            }
            result => return result,
        }
    }
}

async fn deliver_cancel(
    endpoint: Arc<LocalExecutionEndpoint>,
    key: ProcessOperationKey,
    settled: Arc<std::sync::atomic::AtomicBool>,
) {
    let _ = tokio::task::spawn_blocking(move || {
        let deadline =
            Instant::now() + rustx_execution_protocol::transport::CONTROL_COMMAND_TIMEOUT;
        endpoint.cancel_operation(&key, deadline, || {
            settled.load(std::sync::atomic::Ordering::Acquire)
        });
    })
    .await;
}

fn unavailable_capture() -> BashCaptureResult {
    BashCaptureResult {
        stdout: String::new(),
        stderr: String::new(),
        combined: String::new(),
        truncated: true,
        total: None,
        output: BashCaptureState::Unavailable,
        text_seal: None,
        started: true,
        signal: None,
    }
}

enum Projection {
    Workflow,
    Command {
        elapsed: Duration,
        output_path: Option<PathBuf>,
        live: bool,
    },
}

#[derive(serde::Serialize, schemars::JsonSchema)]
#[serde(rename_all = "snake_case")]
enum CommandStatus {
    Completed,
    Failed,
}

pub(super) fn foreground_output_schema() -> serde_json::Value {
    crate::tools::native::registration::output_schema::<CommandResult<'static>>()
}

pub(super) fn command_schema() -> serde_json::Value {
    let schema = foreground_output_schema();
    serde_json::json!({"anyOf":[schema, {
        "type":"object", "properties":{
            "job_id":{"type":"string"}, "status":{"type":"string"}, "background_reason":{"type":"string"},
            "output":{"type":"string"}, "truncated":{"type":"boolean"}, "full_output_path":{"type":"string"},
            "wall_time_seconds":{"type":"number"}, "note":{"type":"string"}
        }, "required":["job_id","status","background_reason","output","truncated","full_output_path","wall_time_seconds","note"]
    }]})
}

#[derive(serde::Serialize, schemars::JsonSchema)]
struct CommandResult<'a> {
    status: CommandStatus,
    output: String,
    truncated: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    full_output_path: Option<&'a Path>,
    #[serde(skip_serializing_if = "Option::is_none")]
    full_output_error: Option<&'a str>,
    exit_code: Option<i32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    signal: Option<String>,
    wall_time_seconds: f64,
}

fn project(
    snapshot: SettledSnapshot,
    capture: Option<BashCaptureResult>,
    before_start: bool,
    projection: Projection,
    cancellation: &ExecutionCancellation,
) -> ToolExecutionResult {
    let before_start = before_start || capture.as_ref().is_none_or(|capture| !capture.started);
    let capture_failed = capture.as_ref().is_some_and(|capture| {
        matches!(
            capture.output,
            BashCaptureState::Partial | BashCaptureState::Unavailable
        )
    });
    let status = match snapshot.disposition {
        SettledDisposition::Known => match snapshot.exit_code {
            Some(0) => ToolExecutionStatus::Success,
            Some(code) => ToolExecutionStatus::Failed {
                error: format!("command exited with code {code}"),
            },
            None => ToolExecutionStatus::Failed {
                error: capture
                    .as_ref()
                    .and_then(|capture| capture.signal)
                    .map_or_else(
                        || "command exited without an exit status".into(),
                        |signal| format!("command terminated by signal {signal}"),
                    ),
            },
        },
        SettledDisposition::Cancelled => cancellation.native_status(if before_start {
            ToolCancellationPhase::BeforeStart
        } else {
            ToolCancellationPhase::DuringExecution
        }),
        SettledDisposition::TimedOut => ToolExecutionStatus::TimedOut,
        SettledDisposition::Unknown => ToolExecutionStatus::OutcomeUnknown {
            detail: "the Execution Client could not prove the outcome of Agent Bash".into(),
        },
        SettledDisposition::Failed => ToolExecutionStatus::Failed {
            error: if capture_failed {
                "bash output capture failed"
            } else {
                "bash process control failed"
            }
            .into(),
        },
    };
    let exit_code = match snapshot.disposition {
        SettledDisposition::Known | SettledDisposition::Failed => snapshot.exit_code,
        _ => None,
    };
    let mut result = terminal(status);
    result.exit_code = exit_code;
    if let Some(capture) = &capture {
        result.truncation = capture.truncated.then_some(TruncationState {
            truncated: true,
            original_bytes: capture.total.map(DecimalU64::get),
        });
    }
    let Projection::Command {
        elapsed,
        output_path,
        live,
    } = projection
    else {
        if let Some(capture) = capture {
            result.content.push(ToolResultContent::Json {
                value: serde_json::json!({
                    "exit_code": exit_code,
                    "stdout": capture.stdout,
                    "stderr": capture.stderr,
                    "combined": capture.combined,
                }),
            });
        }
        return result;
    };
    result.duration_ms = u64::try_from(elapsed.as_millis()).unwrap_or(u64::MAX);
    result.managed_output = continuation(capture.as_ref(), output_path, live).map(Box::new);
    if let Some(capture) = capture {
        if snapshot.disposition == SettledDisposition::Known
            && !before_start
            && (exit_code.is_some() || capture.signal.is_some())
        {
            let value = command_result(
                capture,
                exit_code,
                elapsed,
                result.managed_output.as_deref(),
            );
            result.content.push(ToolResultContent::Json { value });
        } else if !capture.combined.is_empty() {
            result.content.push(ToolResultContent::Text(
                rustx_transcript::message::content::TextBlock {
                    text: capture.combined,
                },
            ));
        }
    }
    result
}

fn continuation(
    capture: Option<&BashCaptureResult>,
    path: Option<PathBuf>,
    live: bool,
) -> Option<ManagedOutputContinuation> {
    let state = capture.map_or(
        if live {
            BashCaptureState::Unavailable
        } else {
            BashCaptureState::None
        },
        |capture| capture.output,
    );
    let diagnostic = "Bash output could not be retained in full".to_owned();
    match (state, path) {
        (BashCaptureState::None | BashCaptureState::Stdout { .. }, _) => None,
        (BashCaptureState::Complete, Some(locator)) => {
            Some(ManagedOutputContinuation::Complete { locator })
        }
        (BashCaptureState::Partial, Some(locator)) => Some(ManagedOutputContinuation::Partial {
            locator,
            diagnostic,
        }),
        _ => Some(ManagedOutputContinuation::Unavailable { diagnostic }),
    }
}

fn command_result(
    capture: BashCaptureResult,
    exit_code: Option<i32>,
    elapsed: Duration,
    continuation: Option<&ManagedOutputContinuation>,
) -> serde_json::Value {
    let (full_output_path, full_output_error) = match continuation {
        Some(ManagedOutputContinuation::Complete { locator }) if capture.truncated => {
            (Some(locator.as_path()), None)
        }
        Some(
            ManagedOutputContinuation::Unavailable { diagnostic }
            | ManagedOutputContinuation::Partial { diagnostic, .. },
        ) => (None, Some(diagnostic.as_str())),
        _ => (None, None),
    };
    let signal = capture.signal.map(|number| {
        nix::sys::signal::Signal::try_from(number)
            .map_or_else(|_| number.to_string(), |signal| signal.as_str().to_owned())
    });
    serde_json::to_value(CommandResult {
        status: if exit_code == Some(0) {
            CommandStatus::Completed
        } else {
            CommandStatus::Failed
        },
        output: capture.combined,
        truncated: capture.truncated,
        full_output_path,
        full_output_error,
        exit_code,
        signal,
        wall_time_seconds: elapsed.as_secs_f64(),
    })
    .expect("Bash command result is serializable")
}

fn terminal(status: ToolExecutionStatus) -> ToolExecutionResult {
    ToolExecutionResult {
        todo_effects: Vec::new(),
        deliveries: Vec::new(),
        status,
        content: Vec::new(),
        duration_ms: 0,
        exit_code: None,
        artifacts: Vec::new(),
        truncation: None,
        workflow: None,
        managed_output: None,
    }
}
