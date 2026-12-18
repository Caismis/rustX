use rustx_execution_protocol::Seconds;
use std::collections::{BTreeMap, BTreeSet};
use std::path::PathBuf;
#[cfg(test)]
use std::sync::Arc;

use futures_util::FutureExt as _;
use futures_util::future::BoxFuture;
use futures_util::stream::{FuturesUnordered, StreamExt as _};
use rustx_code_mode_protocol::{
    Decoder, Delivery, Environment, FailureKind, Frontier, HostError, HostMessage,
    MAX_BRIDGE_BYTES, MAX_PENDING_REQUESTS, MAX_RECORD_BYTES, Output, Reply, Request, RequestId,
    RunResult, StoreChanges, WorkerMessage, encode_host, parse_options,
};
use serde_json::Value;
use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};
use tokio::sync::mpsc;
use tokio::task::JoinHandle;
use tokio::time::Instant;

use super::process::{SpawnError, Worker};
use crate::runtime::cancellation::ExecutionCancellation;
use crate::tools::deadline::{ToolCancellationCause, ToolDeadlineKind};

#[cfg(test)]
mod tests;

pub(super) enum Stop {
    Finished(StoreChanges),
    Failed(String),
    CapacityUnavailable,
    Cancelled(ToolCancellationCause),
    Unknown(String),
    Control(String),
}

pub(super) enum Response {
    Reply(Reply),
    Stop(Stop),
}

async fn read_messages(
    mut reader: tokio::process::ChildStdout,
    tx: mpsc::Sender<Result<WorkerMessage, String>>,
) {
    let mut decoder = Decoder::default();
    loop {
        let result = async {
            let len = reader.read_u32().await.map_err(|error| error.to_string())? as usize;
            if !(1..=MAX_RECORD_BYTES).contains(&len) {
                return Err("invalid Code Mode frame length".to_owned());
            }
            let mut body = vec![0; len];
            reader
                .read_exact(&mut body)
                .await
                .map_err(|error| error.to_string())?;
            decoder.push(&body).map_err(|error| error.to_string())
        }
        .await;
        match result {
            Ok(None) => {}
            Ok(Some(message)) => {
                let finished = matches!(
                    message,
                    WorkerMessage::Finished { .. } | WorkerMessage::Released { .. }
                );
                if tx.send(Ok(message)).await.is_err() || finished {
                    return;
                }
            }
            Err(error) => {
                let _ = tx.send(Err(error)).await;
                return;
            }
        }
    }
}

async fn write_messages(
    mut stdin: tokio::process::ChildStdin,
    mut replies: mpsc::Receiver<HostMessage>,
    errors: mpsc::Sender<Result<WorkerMessage, String>>,
    #[cfg(test)] write_pending: Option<Arc<tokio::sync::Notify>>,
) -> std::io::Result<()> {
    while let Some(message) = replies.recv().await {
        let frames = match encode_host(&message) {
            Ok(frames) => frames,
            Err(error) => {
                let _ = errors.send(Err(error.to_string())).await;
                return Err(error);
            }
        };
        for frame in frames {
            let frame = frame?;
            let body = frame.as_bytes();
            let length = u32::try_from(body.len()).expect("encoded frame limit");
            stdin.write_all(&length.to_be_bytes()).await?;
            #[cfg(test)]
            if let Some(notify) = write_pending.as_ref().filter(|_| body.len() >= 64 * 1024) {
                use std::future::Future as _;
                let write = stdin.write_all(body);
                tokio::pin!(write);
                std::future::poll_fn(|context| {
                    let progress = write.as_mut().poll(context);
                    if progress.is_pending() {
                        notify.notify_one();
                    }
                    progress
                })
                .await?;
                continue;
            }
            stdin.write_all(body).await?;
        }
    }
    Ok(())
}

fn remaining_timeout(deadline: Instant) -> Seconds {
    Seconds::from_millis(
        u64::try_from(
            deadline
                .saturating_duration_since(Instant::now())
                .as_nanos()
                .div_ceil(1_000_000),
        )
        .unwrap_or(u64::MAX)
        .max(1),
    )
}

pub(super) trait Controller: Sync {
    fn deadline(&self) -> Option<Instant>;
    fn completion_order(&self, id: RequestId) -> Option<u64>;
    fn issued(&self, id: RequestId, request: &Request) -> Result<(), Stop>;
    fn checkpoint(&self, frontier: Frontier, terminal: bool) -> Result<(), Stop>;
    fn delivery(&self, id: RequestId, reply: Reply) -> Result<Delivery, Stop>;
    fn replay(&self) -> Result<Option<Delivery>, Stop>;
    fn dispatch(&self, id: RequestId) -> Result<bool, Stop>;
    fn park(&self) -> Result<bool, Stop>;
    fn changed(&self) -> BoxFuture<'_, ()>;
    fn restart(&self) -> Result<(), Stop>;
}

pub(super) struct Run<'a> {
    pub environment: Environment,
    pub controller: &'a dyn Controller,
    pub executable: PathBuf,
    pub code: String,
    pub store: BTreeMap<String, Value>,
    pub cancellation: &'a ExecutionCancellation,
    pub child_cancellation: &'a ExecutionCancellation,
    pub request: &'a (dyn Fn(RequestId, Request) -> BoxFuture<'a, Response> + Sync),
    pub stop_children: &'a (dyn Fn(ToolCancellationCause) + Sync),
    #[cfg(test)]
    pub write_pending: Option<Arc<tokio::sync::Notify>>,
}

const HARD_DEADLINE: ToolCancellationCause =
    ToolCancellationCause::Deadline(ToolDeadlineKind::Hard);

fn start_worker(
    executable: PathBuf,
    code: &str,
    original: Option<Instant>,
    cancellation: &ExecutionCancellation,
) -> Result<(Worker, Option<Instant>), Stop> {
    if cancellation.is_cancelled() {
        return Err(Stop::Cancelled(cancellation.native_cause()));
    }
    let started = Instant::now();
    let options = parse_options(code).map_err(Stop::Failed)?;
    let script = options.timeout.map(|duration| started + duration);
    let deadline = cancellation
        .hard_deadline()
        .into_iter()
        .chain(script)
        .chain(original)
        .min();
    Worker::spawn(executable, deadline, cancellation)
        .map(|worker| (worker, deadline))
        .map_err(|error| spawn_error(error, cancellation))
}

fn spawn_error(error: SpawnError, cancellation: &ExecutionCancellation) -> Stop {
    match error {
        SpawnError::Cancelled if cancellation.is_cancelled() => {
            Stop::Cancelled(cancellation.native_cause())
        }
        SpawnError::Cancelled => Stop::Cancelled(HARD_DEADLINE),
        SpawnError::CapacityUnavailable => Stop::CapacityUnavailable,
        SpawnError::Start(error) => Stop::Failed(error),
    }
}

async fn deadline_elapsed(deadline: Option<Instant>) {
    match deadline {
        Some(at) => tokio::time::sleep_until(at).await,
        None => std::future::pending().await,
    }
}

fn worker_outcome(result: RunResult) -> Stop {
    match result {
        RunResult::Succeeded { changes } => Stop::Finished(changes),
        RunResult::Failed { error } => {
            let label = match error.kind {
                FailureKind::Syntax => "Syntax error",
                FailureKind::Script => "Script error",
                FailureKind::InvalidValue => "Invalid script value",
                FailureKind::OutputLimit => "Output limit",
                FailureKind::StalledPromise => "Unresolved promise",
                FailureKind::Cancelled => "Script cancelled",
                FailureKind::Protocol | FailureKind::HostDisconnected | FailureKind::Worker => {
                    "Sandbox error"
                }
                FailureKind::DeadlineExceeded => return Stop::Cancelled(HARD_DEADLINE),
            };
            Stop::Failed(format!("{label}: {}", error.message))
        }
    }
}

struct Vm {
    incoming: mpsc::Receiver<Result<WorkerMessage, String>>,
    replies: mpsc::Sender<HostMessage>,
    reader: JoinHandle<()>,
    writer: JoinHandle<std::io::Result<()>>,
    reaped: JoinHandle<Result<(), String>>,
    stop: tokio_util::sync::CancellationToken,
    _shutdown: tokio_util::sync::DropGuard,
    sequence: u32,
    frontier: Frontier,
    pending: BTreeMap<RequestId, Vec<u8>>,
    receipts: BTreeSet<(u64, RequestId)>,
}

impl Vm {
    fn start(worker: Worker, run: &Run<'_>, deadline: Option<Instant>) -> Self {
        let Worker {
            stdin,
            stdout,
            reaped,
            stop,
            shutdown,
        } = worker;
        let (reply_tx, replies) = mpsc::channel(1);
        let (messages, incoming) = mpsc::channel(1);
        let reader = tokio::spawn(read_messages(stdout, messages.clone()));
        reply_tx
            .try_send(HostMessage::Start {
                fingerprint: rustx_code_mode_protocol::fingerprint().into(),
                environment: run.environment,
                code: run.code.clone(),
                timeout_seconds: deadline.map(remaining_timeout),
                store: run.store.clone(),
            })
            .expect("new worker queue is empty");
        let writer = tokio::spawn(write_messages(
            stdin,
            replies,
            messages,
            #[cfg(test)]
            run.write_pending.clone(),
        ));
        Self {
            incoming,
            replies: reply_tx,
            reader,
            writer,
            reaped,
            stop,
            _shutdown: shutdown,
            sequence: 0,
            frontier: Frontier::default(),
            pending: BTreeMap::new(),
            receipts: BTreeSet::new(),
        }
    }

    async fn read(&mut self) -> Result<WorkerMessage, Stop> {
        let message = self
            .incoming
            .recv()
            .await
            .ok_or_else(|| Stop::Failed("Code Mode worker exited without a result".into()))?
            .map_err(|error| Stop::Failed(format!("Code Mode worker IPC: {error}")))?;
        let id = match &message {
            WorkerMessage::Request { id, .. }
            | WorkerMessage::Output { id, .. }
            | WorkerMessage::Idle { id, .. }
            | WorkerMessage::Released { id, .. }
            | WorkerMessage::Finished { id, .. } => *id,
        };
        if self.sequence.checked_add(1) != Some(id) {
            return Err(Stop::Failed(
                "invalid Code Mode worker message sequence".into(),
            ));
        }
        self.sequence = id;
        Ok(message)
    }

    async fn send(&self, message: HostMessage) -> Result<(), Stop> {
        self.replies
            .send(message)
            .await
            .map_err(|_| Stop::Failed("Code Mode worker closed input".into()))
    }

    fn verify(&self, frontier: Frontier) -> Result<(), Stop> {
        if self.frontier != frontier {
            return Err(Stop::Failed(
                "Code Mode checkpoint does not match observed progress".into(),
            ));
        }
        Ok(())
    }

    async fn deliver(
        &mut self,
        delivery: Delivery,
        synchronous: Option<RequestId>,
    ) -> Result<(), Stop> {
        if self.frontier.delivered.checked_add(1) != Some(delivery.sequence)
            || synchronous.map_or_else(
                || self.pending.remove(&delivery.id).is_none(),
                |id| id != delivery.id,
            )
        {
            return Err(Stop::Failed(
                "Code Mode delivery does not match a pending call".into(),
            ));
        }
        self.frontier.delivered = delivery.sequence;
        self.send(HostMessage::Reply(delivery)).await
    }

    async fn release(&mut self) -> Result<(), Stop> {
        self.send(HostMessage::Release {}).await?;
        let WorkerMessage::Released { frontier, .. } = self.read().await? else {
            return Err(Stop::Control("worker did not acknowledge release".into()));
        };
        self.verify(frontier)
    }

    async fn reap(self) -> Result<(), Stop> {
        self.stop.cancel();
        self.reader.abort();
        self.writer.abort();
        let (_, _, reaped) = tokio::join!(self.reader, self.writer, self.reaped);
        reaped
            .map_err(|error| Stop::Control(error.to_string()))?
            .map_err(Stop::Control)
    }
}

#[derive(Default)]
struct Children<'a> {
    deadline: Option<Instant>,
    running: FuturesUnordered<BoxFuture<'a, (RequestId, Response)>>,
    active: BTreeSet<RequestId>,
    ready: Option<(RequestId, Reply)>,
}

impl<'a> Children<'a> {
    fn admit(&mut self, run: &Run<'a>, vm: &mut Vm) -> Result<(), Stop> {
        while let Some((_, id)) = vm.receipts.pop_first() {
            if let Some(request) = vm.pending.get(&id) {
                return self.enqueue(run, id, request);
            }
        }
        let mut bytes = 0;
        for (&id, request) in vm.pending.iter().take(MAX_PENDING_REQUESTS) {
            if bytes >= MAX_BRIDGE_BYTES {
                break;
            }
            bytes += request.len();
            if !self.active.contains(&id) {
                self.enqueue(run, id, request)?;
            }
        }
        Ok(())
    }

    fn enqueue(&mut self, run: &Run<'a>, id: RequestId, request: &[u8]) -> Result<(), Stop> {
        if run.cancellation.is_cancelled() {
            return Err(Stop::Cancelled(run.cancellation.native_cause()));
        }
        if !run.controller.dispatch(id)? {
            return Err(Stop::Failed("Code Mode call cannot be dispatched".into()));
        }
        let request =
            serde_json::from_slice(request).map_err(|error| Stop::Failed(error.to_string()))?;
        let invoke = run.request;
        let cancellation = run.cancellation;
        let children = run.child_cancellation;
        let deadline = self.deadline;
        self.running.push(Box::pin(async move {
            let response = if cancellation.is_cancelled() {
                Response::Stop(Stop::Cancelled(cancellation.native_cause()))
            } else if children.is_cancelled() {
                Response::Stop(Stop::Cancelled(children.native_cause()))
            } else if deadline.is_some_and(|at| Instant::now() >= at) {
                Response::Stop(Stop::Cancelled(HARD_DEADLINE))
            } else {
                invoke(id, request).await
            };
            (id, response)
        }));
        self.active.insert(id);
        Ok(())
    }

    fn completed(&mut self, (id, response): (RequestId, Response)) -> Result<(), Stop> {
        match response {
            Response::Stop(stop) => Err(stop),
            Response::Reply(reply) => {
                self.ready = Some((id, reply));
                Ok(())
            }
        }
    }

    async fn wait(&mut self, controller: &dyn Controller, may_park: bool) -> Result<bool, Stop> {
        while self.ready.is_none() {
            if self.running.is_empty() {
                return Err(Stop::Failed("no eligible pending Code Mode call".into()));
            }
            let changed = controller.changed();
            if let Some(Some(result)) = self.running.next().now_or_never() {
                self.completed(result)?;
                break;
            }
            if may_park && controller.park()? {
                return Ok(true);
            }
            tokio::select! {
                Some(result) = self.running.next() => self.completed(result)?,
                () = changed, if may_park => {}
            }
        }
        Ok(false)
    }

    async fn settle(mut self, mut terminal: Stop) -> Stop {
        while let Some((_, response)) = self.running.next().await {
            match response {
                Response::Stop(control @ Stop::Control(_)) => terminal = control,
                Response::Stop(unknown @ Stop::Unknown(_))
                    if !matches!(terminal, Stop::Control(_)) =>
                {
                    terminal = unknown;
                }
                _ => {}
            }
        }
        terminal
    }
}

pub(super) fn bounded_reply(reply: Reply) -> Reply {
    let Reply::Fulfilled { value } = &reply else {
        return reply;
    };
    if rustx_bounded_json::encode_capped_bytes(value, rustx_code_mode_protocol::VM_HEAP_BYTES - 128)
        .is_ok()
    {
        return reply;
    }
    let mut message = String::from("program result too large for the worker bridge memory budget");
    if let Some(path) = value.get("full_output_path").and_then(Value::as_str) {
        message.push_str(" (complete output: ");
        message.push_str(path);
        message.push(')');
    }
    Reply::Rejected {
        error: HostError {
            code: "program_result_too_large".into(),
            message,
        },
    }
}

impl<'a> Run<'a> {
    async fn drive(
        &self,
        vm: &mut Vm,
        children: &mut Children<'a>,
        output: &mut (impl FnMut(Output) -> Result<(), String> + Send),
    ) -> Result<Option<RunResult>, Stop> {
        loop {
            let message = tokio::select! {
                biased;
                Some(result) = children.running.next(), if children.ready.is_none() && !children.running.is_empty() => {
                    children.completed(result)?;
                    continue;
                }
                message = vm.read() => message?,
            };
            match message {
                WorkerMessage::Request { call, request, .. } => {
                    if vm.frontier.issued.checked_add(1) != Some(call) {
                        return Err(Stop::Failed(
                            "invalid Code Mode logical call sequence".into(),
                        ));
                    }
                    self.controller.issued(call, &request)?;
                    vm.frontier.issued = call;
                    if request.synchronous() {
                        let answer = match self.controller.replay()? {
                            Some(answer) => answer,
                            None => match (self.request)(call, request).await {
                                Response::Reply(reply) => self.controller.delivery(call, reply)?,
                                Response::Stop(stop) => return Err(stop),
                            },
                        };
                        vm.deliver(answer, Some(call)).await?;
                    } else {
                        if let Some(order) = self.controller.completion_order(call) {
                            vm.receipts.insert((order, call));
                        }
                        vm.pending.insert(
                            call,
                            serde_json::to_vec(&request)
                                .map_err(|error| Stop::Failed(error.to_string()))?,
                        );
                    }
                }
                WorkerMessage::Output { output: value, .. } => {
                    output(value).map_err(Stop::Failed)?;
                    vm.frontier.outputs += 1;
                }
                WorkerMessage::Idle { frontier, .. } => {
                    vm.verify(frontier)?;
                    self.controller.checkpoint(frontier, false)?;
                    if let Some(answer) = self.controller.replay()? {
                        vm.deliver(answer, None).await?;
                        continue;
                    }
                    children.admit(self, vm)?;
                    let may_park = children.active.len() == vm.pending.len();
                    let park = tokio::select! {
                        biased;
                        message = vm.read() => {
                            message?;
                            return Err(Stop::Failed("Code Mode worker left idle without a delivery".into()));
                        }
                        progress = children.wait(self.controller, may_park) => progress?,
                    };
                    if park {
                        vm.release().await?;
                        return Ok(None);
                    }
                    let (id, reply) = children.ready.take().expect("completed child");
                    children.active.remove(&id);
                    vm.deliver(self.controller.delivery(id, reply)?, None)
                        .await?;
                }
                WorkerMessage::Finished {
                    frontier, result, ..
                } => {
                    vm.verify(frontier)?;
                    self.controller.checkpoint(frontier, true)?;
                    return Ok(Some(result));
                }
                WorkerMessage::Released { .. } => {
                    return Err(Stop::Failed("unexpected Code Mode release".into()));
                }
            }
        }
    }

    async fn cancelled(&self, deadline: Option<Instant>) -> Stop {
        tokio::select! {
            biased;
            () = self.cancellation.cancelled() => Stop::Cancelled(self.cancellation.native_cause()),
            () = deadline_elapsed(deadline) => Stop::Cancelled(HARD_DEADLINE),
            () = self.child_cancellation.cancelled() => Stop::Unknown("a Code Mode child could not confirm its outcome".into()),
        }
    }

    pub(super) async fn execute(
        self,
        mut output: impl FnMut(Output) -> Result<(), String> + Send,
    ) -> Stop {
        use crate::runtime::types::CancellationReason;
        let (mut worker, deadline) = match start_worker(
            self.executable.clone(),
            &self.code,
            self.controller.deadline(),
            self.cancellation,
        ) {
            Ok(started) => started,
            Err(stop) => return stop,
        };
        let mut children = Children {
            deadline,
            ..Children::default()
        };
        let terminal = loop {
            let mut vm = Vm::start(worker, &self, deadline);
            let result = tokio::select! {
                biased;
                stop = self.cancelled(deadline) => Err(stop),
                progress = self.drive(&mut vm,&mut children,&mut output) => progress,
            };
            if let Err(stop) = vm.reap().await {
                break stop;
            }
            match result {
                Err(stop) => break stop,
                Ok(Some(result)) => break worker_outcome(result),
                Ok(None) => {}
            }
            tokio::select! {
                biased;
                stop = self.cancelled(deadline) => break stop,
                wake = children.wait(self.controller,false) => if let Err(stop) = wake { break stop; },
            }
            if let Err(stop) = self.controller.restart() {
                break stop;
            }
            worker = match Worker::spawn(self.executable.clone(), deadline, self.cancellation) {
                Ok(worker) => worker,
                Err(error) => break spawn_error(error, self.cancellation),
            };
        };
        let cause = match terminal {
            Stop::Cancelled(cause) => cause,
            _ => ToolCancellationCause::Attempt(CancellationReason::ParentCancelled),
        };
        (self.stop_children)(cause);
        match children.settle(terminal).await {
            Stop::Finished(_) if self.cancellation.is_cancelled() => {
                Stop::Cancelled(self.cancellation.native_cause())
            }
            other => other,
        }
    }
}
