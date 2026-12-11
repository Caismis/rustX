use std::path::PathBuf;
use std::sync::Arc;

use futures_util::future::BoxFuture;
use futures_util::stream::{FuturesUnordered, StreamExt as _};
use rustx_code_mode_protocol::{
    EncodedFrame, HostMessage, MAX_BRIDGE_BYTES, MAX_FRAME_BYTES, MAX_OUTPUT_BYTES,
    MAX_PENDING_REQUESTS, MAX_RECORD_BYTES, Output, Reply, Request, RunResult, WorkerMessage,
};
use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};
use tokio::sync::{OwnedSemaphorePermit, Semaphore, mpsc};

use super::process::{SpawnError, Worker};
use crate::runtime::cancellation::ExecutionCancellation;
use crate::tools::deadline::{ToolCancellationCause, ToolDeadlineKind};

#[cfg(test)]
mod tests;

pub(super) enum Stop {
    Finished,
    Failed(String),
    Cancelled(ToolCancellationCause),
    Unknown(String),
    Control(String),
}

pub(super) enum Response {
    Reply(Reply),
    Stop(Stop),
}

struct Frame<T> {
    payload: T,
    _bytes: OwnedSemaphorePermit,
}

fn reserve<T>(bytes: &Arc<Semaphore>, size: usize, payload: T) -> Result<Frame<T>, String> {
    let size = u32::try_from(size).map_err(|error| error.to_string())?;
    let permit = bytes
        .clone()
        .try_acquire_many_owned(size)
        .map_err(|_| "Code Mode bridge byte budget exhausted".to_owned())?;
    Ok(Frame {
        payload,
        _bytes: permit,
    })
}

async fn read_message(
    mut reader: tokio::process::ChildStdout,
    tx: mpsc::Sender<Result<Frame<WorkerMessage>, String>>,
    bytes: Arc<Semaphore>,
) {
    loop {
        let message = async {
            let mut prefix = [0; 4];
            reader
                .read_exact(&mut prefix)
                .await
                .map_err(|error| error.to_string())?;
            let len = u32::from_be_bytes(prefix) as usize;
            if !(1..=MAX_RECORD_BYTES).contains(&len) {
                return Err("invalid Code Mode frame length".into());
            }
            let mut frame = reserve(&bytes, len + prefix.len(), vec![0; len])?;
            reader
                .read_exact(&mut frame.payload)
                .await
                .map_err(|error| error.to_string())?;
            let payload = rustx_code_mode_protocol::decode_worker(&frame.payload)
                .map_err(|error| error.to_string())?;
            Ok(Frame {
                payload,
                _bytes: frame._bytes,
            })
        }
        .await;
        let failed = message.is_err();
        if tx.send(message).await.is_err() || failed {
            return;
        }
    }
}

fn queue(
    tx: &mpsc::Sender<Frame<EncodedFrame>>,
    bytes: &Arc<Semaphore>,
    message: &HostMessage,
) -> Result<(), String> {
    let encoded =
        rustx_code_mode_protocol::encode_host(message).map_err(|error| error.to_string())?;
    tx.try_send(reserve(bytes, encoded.as_bytes().len() + 4, encoded)?)
        .map_err(|_| "Code Mode reply queue unavailable".to_owned())
}

pub(super) struct Run<'a> {
    pub executable: PathBuf,
    pub code: String,
    pub cancellation: &'a ExecutionCancellation,
    pub child_cancellation: &'a ExecutionCancellation,
    pub request: &'a (dyn Fn(Request) -> BoxFuture<'a, Response> + Sync),
    pub stop_children: &'a (dyn Fn(ToolCancellationCause) + Sync),
    #[cfg(test)]
    pub write_pending: Option<Arc<tokio::sync::Notify>>,
}

impl Run<'_> {
    pub(super) async fn execute(
        self,
        mut output: impl FnMut(Output) -> Result<(), String> + Send,
    ) -> Stop {
        use crate::runtime::types::CancellationReason;
        let Some(deadline) = self.cancellation.hard_deadline() else {
            return Stop::Control("Code Mode has no composite deadline".into());
        };
        let deadline_cause = ToolCancellationCause::Deadline(ToolDeadlineKind::Hard);
        let worker = match Worker::spawn(self.executable, deadline, self.cancellation).await {
            Ok(worker) => worker,
            Err(SpawnError::Cancelled) if self.cancellation.is_cancelled() => {
                return Stop::Cancelled(self.cancellation.native_cause());
            }
            Err(SpawnError::Cancelled) => return Stop::Cancelled(deadline_cause),
            Err(SpawnError::Start(error)) => return Stop::Failed(error),
        };
        let Worker {
            mut stdin,
            stdout,
            reaped,
            stop,
            shutdown: _shutdown,
        } = worker;
        let bytes = Arc::new(Semaphore::new(MAX_BRIDGE_BYTES));
        let (reply_tx, mut replies) = mpsc::channel::<Frame<EncodedFrame>>(MAX_PENDING_REQUESTS);
        let (messages, mut incoming) = mpsc::channel(MAX_PENDING_REQUESTS);
        let reader = tokio::spawn(read_message(stdout, messages, bytes.clone()));
        #[cfg(test)]
        let write_pending = self.write_pending;
        let writer = tokio::spawn(async move {
            while let Some(frame) = replies.recv().await {
                let body = frame.payload.as_bytes();
                let length = u32::try_from(body.len()).expect("encoded frame limit");
                stdin.write_all(&length.to_be_bytes()).await?;
                #[cfg(test)]
                if let Some(notify) = write_pending.as_ref().filter(|_| body.len() > 256 * 1024) {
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
            Ok::<_, std::io::Error>(())
        });
        let mut requests = FuturesUnordered::new();
        let timeout_ms = u64::try_from(
            deadline
                .saturating_duration_since(tokio::time::Instant::now())
                .as_millis(),
        )
        .unwrap_or(u64::MAX)
        .clamp(1, rustx_code_mode_protocol::MAX_TIMEOUT_MS);
        let started = queue(
            &reply_tx,
            &bytes,
            &HostMessage::Start {
                code: self.code,
                timeout_ms,
                output_limit: MAX_OUTPUT_BYTES,
            },
        );
        let mut request_id = 0_u32;
        let mut terminal = if let Err(error) = started {
            Stop::Failed(error)
        } else {
            loop {
                tokio::select! {
                    biased;
                    () = self.cancellation.cancelled() => break Stop::Cancelled(self.cancellation.native_cause()),
                    () = tokio::time::sleep_until(deadline) => break Stop::Cancelled(deadline_cause),
                    () = self.child_cancellation.cancelled() => {
                        break Stop::Unknown("a Code Mode child could not confirm its outcome".into());
                    }
                    Some((id, response)) = requests.next(), if !requests.is_empty() => {
                        let reply = match response {
                            Response::Reply(reply) => reply,
                            Response::Stop(stop) => break stop,
                        };
                        let message = HostMessage::Reply { id, reply };
                        if let Err(error) = queue(&reply_tx, &bytes, &message) {
                            break Stop::Failed(error);
                        }
                    }
                    message = incoming.recv() => {
                        let Some(message) = message else { break Stop::Failed("Code Mode worker exited without a result".into()); };
                        let Frame { payload, _bytes } = match message {
                            Ok(message) => message,
                            Err(error) => break Stop::Failed(format!("Code Mode worker IPC: {error}")),
                        };
                        let id = match &payload {
                            WorkerMessage::Request { id, .. }
                            | WorkerMessage::Output { id, .. }
                            | WorkerMessage::Finished { id, .. } => *id,
                        };
                        if request_id.checked_add(1) != Some(id) {
                            break Stop::Failed("invalid Code Mode worker message sequence".into());
                        }
                        request_id = id;
                        match payload {
                            WorkerMessage::Request { request, .. } => {
                                if requests.len() >= MAX_PENDING_REQUESTS {
                                    break Stop::Failed("Code Mode bridge request budget exhausted".into());
                                }
                                let pending = (self.request)(request);
                                requests.push(async move {
                                    let response = pending.await;
                                    drop(_bytes);
                                    (id, response)
                                });
                            }
                            WorkerMessage::Output { output: value, .. } => {
                                if let Err(error) = output(value) {
                                    break Stop::Failed(error);
                                }
                            }
                            WorkerMessage::Finished { result, .. } => {
                                break match result {
                                    RunResult::Succeeded {} if requests.is_empty() => Stop::Finished,
                                    RunResult::Succeeded {} => Stop::Failed("Code Mode returned with pending requests".into()),
                                    RunResult::Failed { error } => Stop::Failed(error.message),
                                };
                            }
                        }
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
        let ((), physical) = tokio::join!(
            async {
                while let Some((_, response)) = requests.next().await {
                    match response {
                        Response::Stop(control @ Stop::Control(_)) => terminal = control,
                        Response::Stop(unknown @ Stop::Unknown(_))
                            if !matches!(terminal, Stop::Control(_)) =>
                        {
                            terminal = unknown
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
}

pub(super) fn result_too_large(reply: &HostMessage) -> bool {
    rustx_bounded_json::encode_capped_bytes(reply, MAX_FRAME_BYTES - 4).is_err()
}
