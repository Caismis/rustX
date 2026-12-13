use std::collections::BTreeMap;
use std::path::PathBuf;
#[cfg(test)]
use std::sync::Arc;
use std::time::Duration;

use futures_util::future::BoxFuture;
use futures_util::stream::{FuturesUnordered, Stream, StreamExt as _};
use rustx_code_mode_protocol::{
    Decoder, FailureKind, HostError, HostMessage, MAX_RECORD_BYTES, Output, Reply, Request,
    RequestId, RunResult, StoreChanges, WorkerMessage, encode_host, parse_options,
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
                let finished = matches!(message, WorkerMessage::Finished { .. });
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

fn encode(message: HostMessage) -> std::io::Result<rustx_code_mode_protocol::EncodedMessage> {
    match encode_host(&message) {
        Ok(encoded) => Ok(encoded),
        Err(error) => {
            let HostMessage::Reply {
                id,
                reply: Reply::Fulfilled { value },
            } = message
            else {
                return Err(error);
            };
            let mut message = error.to_string();
            if let Some(path) = value.get("full_output_path").and_then(Value::as_str) {
                message.push_str(" (complete output: ");
                message.push_str(path);
                message.push(')');
            }
            encode_host(&HostMessage::Reply {
                id,
                reply: Reply::Rejected {
                    error: HostError {
                        code: "program_result_too_large".into(),
                        message,
                    },
                },
            })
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
        let frames = match encode(message) {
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

fn remaining_ms(deadline: Instant) -> u64 {
    u64::try_from(
        deadline
            .saturating_duration_since(Instant::now())
            .as_nanos()
            .div_ceil(1_000_000),
    )
    .unwrap_or(u64::MAX)
    .max(1)
}

pub(super) struct Run<'a> {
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
    cancellation: &ExecutionCancellation,
) -> Result<(Worker, Option<Instant>), Stop> {
    if cancellation.is_cancelled() {
        return Err(Stop::Cancelled(cancellation.native_cause()));
    }
    let started = Instant::now();
    let options = parse_options(code).map_err(Stop::Failed)?;
    let script = options
        .timeout_ms
        .map(|ms| started + Duration::from_millis(ms));
    let deadline = cancellation.hard_deadline().into_iter().chain(script).min();
    match Worker::spawn(executable, deadline, cancellation) {
        Ok(worker) => Ok((worker, deadline)),
        Err(SpawnError::Cancelled) if cancellation.is_cancelled() => {
            Err(Stop::Cancelled(cancellation.native_cause()))
        }
        Err(SpawnError::Cancelled) => Err(Stop::Cancelled(HARD_DEADLINE)),
        Err(SpawnError::CapacityUnavailable) => Err(Stop::CapacityUnavailable),
        Err(SpawnError::Start(error)) => Err(Stop::Failed(error)),
    }
}

fn message_id(message: &WorkerMessage) -> RequestId {
    match message {
        WorkerMessage::Request { id, .. }
        | WorkerMessage::Output { id, .. }
        | WorkerMessage::Finished { id, .. } => *id,
    }
}

async fn deadline_elapsed(deadline: Option<Instant>) {
    match deadline {
        Some(at) => tokio::time::sleep_until(at).await,
        None => std::future::pending().await,
    }
}

async fn deliver_response(
    id: RequestId,
    pending: BoxFuture<'_, Response>,
    replies: mpsc::Sender<HostMessage>,
) -> Result<(), Stop> {
    match pending.await {
        Response::Stop(stop) => Err(stop),
        Response::Reply(reply) => {
            // The worker can finish without awaiting this child. Its terminal frame or EOF decides the outcome.
            let _ = replies.send(HostMessage::Reply { id, reply }).await;
            Ok(())
        }
    }
}

fn worker_outcome(result: RunResult) -> Stop {
    match result {
        RunResult::Succeeded { changes } => Stop::Finished(changes),
        RunResult::Failed { error } if error.kind == FailureKind::DeadlineExceeded => {
            Stop::Cancelled(HARD_DEADLINE)
        }
        RunResult::Failed { error } => Stop::Failed(error.message),
    }
}

impl Run<'_> {
    pub(super) async fn execute(
        self,
        mut output: impl FnMut(Output) -> Result<(), String> + Send,
    ) -> Stop {
        use crate::runtime::types::CancellationReason;
        let (worker, deadline) = match start_worker(self.executable, &self.code, self.cancellation)
        {
            Ok(started) => started,
            Err(stop) => return stop,
        };
        let Worker {
            stdin,
            stdout,
            reaped,
            stop,
            shutdown: _shutdown,
        } = worker;
        let (reply_tx, replies) = mpsc::channel(1);
        let (messages, mut incoming) = mpsc::channel(1);
        let reader = tokio::spawn(read_messages(stdout, messages.clone()));
        reply_tx
            .try_send(HostMessage::Start {
                code: self.code,
                timeout_ms: deadline.map(remaining_ms),
                store: self.store,
            })
            .expect("new worker queue is empty");
        let writer = tokio::spawn(write_messages(
            stdin,
            replies,
            messages,
            #[cfg(test)]
            self.write_pending,
        ));
        let mut requests = FuturesUnordered::new();
        let mut sequence = 0_u32;
        let terminal = loop {
            tokio::select! {
                biased;
                () = self.cancellation.cancelled() => break Stop::Cancelled(self.cancellation.native_cause()),
                () = deadline_elapsed(deadline) => break Stop::Cancelled(HARD_DEADLINE),
                () = self.child_cancellation.cancelled() => {
                    break Stop::Unknown("a Code Mode child could not confirm its outcome".into());
                }
                Some(result) = requests.next(), if !requests.is_empty() => {
                    if let Err(stop) = result { break stop; }
                }
                message = incoming.recv() => {
                    let payload = match message {
                        Some(Ok(message)) => message,
                        Some(Err(error)) => break Stop::Failed(format!("Code Mode worker IPC: {error}")),
                        None => break Stop::Failed("Code Mode worker exited without a result".into()),
                    };
                    let id = message_id(&payload);
                    if sequence.checked_add(1) != Some(id) {
                        break Stop::Failed("invalid Code Mode worker message sequence".into());
                    }
                    sequence = id;
                    match payload {
                        WorkerMessage::Request { request, .. } => {
                            requests.push(deliver_response(id, (self.request)(id, request), reply_tx.clone()));
                        }
                        WorkerMessage::Output { output: value, .. } => {
                            if let Err(error) = output(value) { break Stop::Failed(error); }
                        }
                        WorkerMessage::Finished { result, .. } => break worker_outcome(result),
                    }
                }
            }
        };
        let cause = match terminal {
            Stop::Cancelled(cause) => cause,
            _ => ToolCancellationCause::Attempt(CancellationReason::ParentCancelled),
        };
        (self.stop_children)(cause);
        stop.cancel();
        reader.abort();
        writer.abort();
        drop(incoming);
        drop(reply_tx);
        let terminal = settle(terminal, requests, reader, writer, reaped).await;
        match terminal {
            Stop::Finished(_) if self.cancellation.is_cancelled() => {
                Stop::Cancelled(self.cancellation.native_cause())
            }
            other => other,
        }
    }
}

async fn settle(
    mut terminal: Stop,
    mut requests: impl Stream<Item = Result<(), Stop>> + Unpin,
    reader: JoinHandle<()>,
    writer: JoinHandle<std::io::Result<()>>,
    reaped: JoinHandle<Result<(), String>>,
) -> Stop {
    let ((), physical) = tokio::join!(
        async {
            while let Some(result) = requests.next().await {
                match result {
                    Err(control @ Stop::Control(_)) => terminal = control,
                    Err(unknown @ Stop::Unknown(_)) if !matches!(terminal, Stop::Control(_)) => {
                        terminal = unknown;
                    }
                    _ => {}
                }
            }
        },
        async {
            let (_, _, reaped) = tokio::join!(reader, writer, reaped);
            reaped
                .map_err(|error| error.to_string())
                .and_then(|settled| settled)
        }
    );
    match physical {
        Ok(()) => terminal,
        Err(error) => Stop::Control(error),
    }
}
