//! Stream selected output to one admitted Execution Client. Only a verified
//! publish receipt can expose a Client path. Dropping a producer aborts staging.

use std::{
    path::{Path, PathBuf},
    sync::{Arc, OnceLock},
    time::Duration,
};

use base64::Engine as _;
use futures_util::future::BoxFuture;
use rustx_execution_protocol::{
    MAX_RAW_CHUNK_BYTES, OPTIONAL_SAVE_DEADLINE,
    save::{
        ContentFormat, Locator, MAX_ACTIVE_SAVES, SaveExtent, SaveKey, SaveReply, SaveRequest,
        Sha256Hex,
    },
};
use sha2::{Digest, Sha256};
use tokio::{
    sync::{Semaphore, mpsc, oneshot},
    time::Instant,
};
use tokio_util::sync::CancellationToken;

use crate::{
    local_runtime::session_runtime_manager::{OutputBinding, SessionExecutionScope},
    message::content::FileReference,
    runtime::{
        cancellation::{CancellationSignal, ExecutionCancellation},
        identity::ConversationId,
        types::CancellationReason,
    },
};

use super::{
    artifacts::ArtifactStore, executor::ToolExecutionContext,
    limits::FOREGROUND_TOOL_RESULT_PREVIEW_BYTES,
};

const SAVE_WINDOW: usize = 4;
const CLEANUP_BUDGET: Duration = Duration::from_secs(2);
const NO_CLIENT: &str = "No admitted Execution Client is available to save the full output.";
const INTERRUPTED: &str = "Client output transfer was interrupted.";
const CANCELLED: &str = "Client output transfer was cancelled.";
const TIMED_OUT: &str = "Client output transfer timed out.";

pub(crate) fn locator_at(path: &Path) -> Option<Locator> {
    // Documents need the ordinary Client decoder, not the saved UTF-8 pager.
    if matches!(
        rustx_execution_protocol::classify_source(path),
        rustx_execution_protocol::SourceKind::Document(_)
    ) {
        return None;
    }
    Locator::parse(path.to_str()?)
}

#[cfg(test)]
pub(crate) async fn publish_text(
    context: &ToolExecutionContext<'_>,
    text: &str,
) -> Result<PathBuf, String> {
    let mut writer = Writer::for_context(context, ContentFormat::NormalizedUtf8V1)?;
    writer.append(text.as_bytes()).await?;
    writer.finish().await
}

pub(crate) async fn publish_bytes(
    context: &ToolExecutionContext<'_>,
    bytes: &[u8],
) -> Result<PathBuf, String> {
    let mut writer = Writer::new(context)?;
    writer.append(bytes).await?;
    writer.finish().await
}

pub(crate) async fn publish_bytes_with_mime(
    context: &ToolExecutionContext<'_>,
    bytes: &[u8],
    mime_type: &str,
) -> Result<PathBuf, String> {
    let format = binary_format(mime_type);
    if format == ContentFormat::Bytes {
        return publish_bytes(context, bytes).await;
    }
    let mut writer = Writer::for_context(context, format)?;
    writer.append(bytes).await?;
    writer.finish().await
}

fn binary_format(mime_type: &str) -> ContentFormat {
    let mime = mime_type.split(';').next().unwrap_or_default().trim();
    match mime.to_ascii_lowercase().as_str() {
        "image/png" => ContentFormat::Png,
        "image/jpeg" => ContentFormat::Jpeg,
        "image/gif" => ContentFormat::Gif,
        "image/webp" => ContentFormat::Webp,
        "image/bmp" => ContentFormat::Bmp,
        "application/pdf" => ContentFormat::Pdf,
        "application/vnd.openxmlformats-officedocument.wordprocessingml.document" => {
            ContentFormat::Docx
        }
        "application/vnd.openxmlformats-officedocument.spreadsheetml.sheet" => ContentFormat::Xlsx,
        "application/vnd.openxmlformats-officedocument.presentationml.presentation" => {
            ContentFormat::Pptx
        }
        _ => ContentFormat::Bytes,
    }
}

/// Stream the authenticated buffers themselves. File names and peer URIs never
/// become destination paths. Commit only after the final source seal check.
pub(crate) fn publish_artifact<'a>(
    context: &'a ToolExecutionContext<'_>,
    file: &'a FileReference,
) -> BoxFuture<'a, Result<PathBuf, String>> {
    Box::pin(async move {
        let format = binary_format(file.mime_type.as_deref().unwrap_or_default());
        let writer = Writer::for_context(context, format)?;
        let messages = writer.messages.clone();
        let store = context.artifacts.clone();
        let owner = context.conversation_id.clone();
        let id = file.artifact_id.clone();
        let verified = tokio::task::spawn_blocking(move || {
            let reader = ArtifactStore::open_owned_reader(store.root(), &owner, &id)
                .map_err(|_| "The sealed output artifact is unavailable for this Conversation.")?;
            reader
                .stream_verified(|bytes| {
                    for chunk in bytes.chunks(MAX_RAW_CHUNK_BYTES) {
                        messages
                            .blocking_send(Message::Data(chunk.to_vec()))
                            .map_err(|_| std::io::Error::other(INTERRUPTED))?;
                    }
                    Ok(())
                })
                .map_err(|_| "The output artifact could not be verified or transferred.")
        })
        .await
        .map_err(|_| "The output artifact reader stopped.")?;
        verified?;
        writer.finish().await
    })
}

/// Hosted callbacks must never block their claim gate. MCP serialization runs
/// on a blocking thread and can instead wait for bounded channel capacity.
pub(crate) enum Import {
    Prefix {
        scope: Option<SessionExecutionScope>,
        conversation: ConversationId,
        cancellation: ExecutionCancellation,
        prefix: Vec<u8>,
    },
    Active(Writer),
    Unavailable(String),
}

impl Import {
    pub(crate) fn new(
        scope: SessionExecutionScope,
        conversation: ConversationId,
        cancellation: ExecutionCancellation,
    ) -> Self {
        Self::Prefix {
            scope: Some(scope),
            conversation,
            cancellation,
            prefix: Vec::new(),
        }
    }

    pub(crate) fn push(&mut self, fragment: &str) {
        self.feed(fragment, false);
    }

    fn feed(&mut self, fragment: &str, blocking: bool) {
        if fragment.is_empty() {
            return;
        }
        if let Self::Prefix {
            scope,
            conversation,
            cancellation,
            prefix,
        } = self
        {
            if prefix.len().saturating_add(fragment.len()) <= FOREGROUND_TOOL_RESULT_PREVIEW_BYTES {
                prefix.extend_from_slice(fragment.as_bytes());
                return;
            }
            match Writer::start(
                scope.as_ref(),
                conversation,
                cancellation,
                ContentFormat::NormalizedUtf8V1,
            ) {
                Ok(mut writer) => {
                    writer.buffer = std::mem::take(prefix);
                    *self = Self::Active(writer);
                }
                Err(error) => {
                    *self = Self::Unavailable(error);
                    return;
                }
            }
        }
        let Self::Active(writer) = self else { return };
        if blocking {
            let mut data = fragment.as_bytes();
            while let Some(chunk) = writer.take_chunk(&mut data) {
                if writer.messages.blocking_send(Message::Data(chunk)).is_err() {
                    *self = Self::Unavailable(INTERRUPTED.into());
                    break;
                }
            }
        } else {
            // Each Hosted message is already bounded by the callback protocol.
            // Queue it as a unit, then split it into native chunks at dispatch.
            let mut bytes = std::mem::take(&mut writer.buffer);
            bytes.extend_from_slice(fragment.as_bytes());
            if writer.messages.try_send(Message::Data(bytes)).is_err() {
                *self = Self::Unavailable(INTERRUPTED.into());
            }
        }
    }

    async fn finish(self) -> Option<Result<PathBuf, String>> {
        match self {
            Self::Prefix { .. } => None,
            Self::Active(writer) => Some(writer.finish().await),
            Self::Unavailable(error) => Some(Err(error)),
        }
    }

    pub(crate) async fn publish(self) -> Option<PathBuf> {
        self.finish().await?.ok()
    }
}

pub(crate) struct BufferedImport(Import);

impl BufferedImport {
    pub(crate) fn new(context: &ToolExecutionContext<'_>) -> Self {
        if context.tool_output.conversation_id() != context.conversation_id {
            return Self(Import::Unavailable(
                "Managed output belongs to a different Conversation.".into(),
            ));
        }
        Self(Import::Prefix {
            scope: context.workspace.execution_scope().cloned(),
            conversation: context.conversation_id.clone(),
            cancellation: context.cancellation.clone(),
            prefix: Vec::new(),
        })
    }

    pub(crate) fn push(&mut self, text: &str) {
        self.0.feed(text, true);
    }

    pub(crate) async fn finish(self) -> Option<Result<PathBuf, String>> {
        self.0.finish().await
    }
}

pub(crate) struct Writer {
    messages: mpsc::Sender<Message>,
    abort: CancellationToken,
    settled: Option<oneshot::Receiver<Result<PathBuf, String>>>,
    buffer: Vec<u8>,
}

enum Message {
    Data(Vec<u8>),
    Publish(SaveExtent),
}

impl Drop for Writer {
    fn drop(&mut self) {
        self.abort.cancel();
    }
}

impl Writer {
    pub(crate) fn new(context: &ToolExecutionContext<'_>) -> Result<Self, String> {
        Self::for_context(context, ContentFormat::Bytes)
    }

    pub(crate) async fn publish_report(
        scope: &SessionExecutionScope,
        conversation: &ConversationId,
        text: &str,
    ) -> Result<PathBuf, String> {
        let cancellation = ExecutionCancellation::detached(
            CancellationSignal::new(),
            CancellationReason::RuntimeShutdown,
        );
        let mut writer = Self::start(
            Some(scope),
            conversation,
            &cancellation,
            ContentFormat::NormalizedUtf8V1,
        )?;
        writer.append(text.as_bytes()).await?;
        writer.finish().await
    }

    fn for_context(
        context: &ToolExecutionContext<'_>,
        format: ContentFormat,
    ) -> Result<Self, String> {
        if context.tool_output.conversation_id() != context.conversation_id {
            return Err("Managed output belongs to a different Conversation.".into());
        }
        Self::start(
            context.workspace.execution_scope(),
            context.conversation_id,
            &context.cancellation,
            format,
        )
    }

    fn start(
        scope: Option<&SessionExecutionScope>,
        conversation: &ConversationId,
        cancellation: &ExecutionCancellation,
        format: ContentFormat,
    ) -> Result<Self, String> {
        static SAVES: OnceLock<Arc<Semaphore>> = OnceLock::new();
        if cancellation.is_cancelled() {
            return Err(CANCELLED.into());
        }
        if deadline(cancellation) <= Instant::now() {
            return Err(TIMED_OUT.into());
        }
        let binding = scope
            .and_then(|scope| scope.bind_output(conversation.as_str()))
            .ok_or(NO_CLIENT)?;
        let permit = SAVES
            .get_or_init(|| Arc::new(Semaphore::new(MAX_ACTIVE_SAVES)))
            .clone()
            .try_acquire_owned()
            .map_err(|_| "Client output transfer capacity is exhausted.")?;
        let abort = CancellationToken::new();
        let discarded = abort.clone();
        let signal = cancellation.child_signal();
        let mut child = ExecutionCancellation::detached(signal.clone(), cancellation.reason());
        if let Some(cutoff) = cancellation.hard_deadline() {
            child = child.with_hard_deadline(cutoff);
        }
        let (messages, input) = mpsc::channel(SAVE_WINDOW);
        let (reply, settled) = oneshot::channel();
        tokio::spawn(async move {
            let _permit = permit;
            let save = receive(binding, input, child, format);
            tokio::pin!(save);
            let result = tokio::select! {
                biased;
                () = discarded.cancelled() => {
                    // Only this task touches the native claim gate. Collect an
                    // in-flight Begin reply so even a losing candidate is cleaned.
                    signal.cancel();
                    save.await
                }
                result = &mut save => result,
            };
            let _ = reply.send(result);
        });
        Ok(Self {
            messages,
            abort,
            settled: Some(settled),
            buffer: Vec::new(),
        })
    }

    fn take_chunk(&mut self, bytes: &mut &[u8]) -> Option<Vec<u8>> {
        let count = bytes.len().min(MAX_RAW_CHUNK_BYTES - self.buffer.len());
        self.buffer.extend_from_slice(&bytes[..count]);
        *bytes = &bytes[count..];
        (self.buffer.len() == MAX_RAW_CHUNK_BYTES).then(|| std::mem::take(&mut self.buffer))
    }

    pub(crate) async fn append(&mut self, mut bytes: &[u8]) -> Result<(), String> {
        while let Some(chunk) = self.take_chunk(&mut bytes) {
            if self.messages.send(Message::Data(chunk)).await.is_err() {
                return self.settlement().await.map(|_| ());
            }
        }
        Ok(())
    }

    pub(crate) async fn finish(self) -> Result<PathBuf, String> {
        self.finish_with_extent(SaveExtent::Complete).await
    }

    /// Only an explicitly retained prefix may use `ContiguousPrefix`. Its caller
    /// must continue to surface the cause as a partial result.
    pub(crate) async fn finish_with_extent(
        mut self,
        extent: SaveExtent,
    ) -> Result<PathBuf, String> {
        if !self.buffer.is_empty() {
            let _ = self
                .messages
                .send(Message::Data(std::mem::take(&mut self.buffer)))
                .await;
        }
        let _ = self.messages.send(Message::Publish(extent)).await;
        self.settlement().await
    }

    async fn settlement(&mut self) -> Result<PathBuf, String> {
        self.settled
            .take()
            .ok_or(INTERRUPTED)?
            .await
            .map_err(|_| INTERRUPTED)?
    }
}

fn deadline(cancellation: &ExecutionCancellation) -> Instant {
    let idle = Instant::now() + OPTIONAL_SAVE_DEADLINE;
    cancellation
        .hard_deadline()
        .map_or(idle, |cutoff| idle.min(cutoff))
}

fn failure(reply: &SaveReply) -> String {
    match reply {
        SaveReply::Refused { code } | SaveReply::Unavailable { code } => {
            format!("Execution Client could not save the full output ({code:?}).")
        }
        _ => "Execution Client returned an unexpected output receipt.".into(),
    }
}

fn transfer_error(kind: std::io::ErrorKind) -> String {
    match kind {
        std::io::ErrorKind::Interrupted => CANCELLED.into(),
        std::io::ErrorKind::TimedOut => TIMED_OUT.into(),
        std::io::ErrorKind::NotConnected => NO_CLIENT.into(),
        kind => format!("Execution Client output transfer failed ({kind})."),
    }
}

async fn receive(
    binding: OutputBinding,
    input: mpsc::Receiver<Message>,
    cancellation: ExecutionCancellation,
    format: ContentFormat,
) -> Result<PathBuf, String> {
    let begin = binding
        .exchange(
            SaveRequest::Begin {
                owner: binding.owner.clone(),
                content_format: format,
            },
            deadline(&cancellation).into_std(),
            &cancellation,
        )
        .await
        .map_err(|error| transfer_error(error.kind()))?;
    let SaveReply::Begun { key } = begin else {
        return Err(failure(&begin));
    };
    let result = transfer(&binding, &key, input, &cancellation, format).await;
    if result.is_err() {
        #[cfg(feature = "test-support")]
        binding.before_save_abort_for_test().await;
        let cleanup = ExecutionCancellation::detached(
            CancellationSignal::new(),
            CancellationReason::UserRequested,
        );
        // A committed receipt cannot be retracted by Abort. On a lost lane the
        // original Client reaps any uncommitted candidate after inactivity.
        let _ = binding
            .exchange(
                SaveRequest::Abort { key },
                std::time::Instant::now() + CLEANUP_BUDGET,
                &cleanup,
            )
            .await;
    }
    result
}

async fn transfer(
    binding: &OutputBinding,
    key: &SaveKey,
    mut input: mpsc::Receiver<Message>,
    cancellation: &ExecutionCancellation,
    format: ContentFormat,
) -> Result<PathBuf, String> {
    let mut digest = Sha256::new();
    let mut offset = 0_u64;
    let mut sequence = 1_u64;
    let extent = loop {
        let message = tokio::select! {
            biased;
            () = cancellation.cancelled() => return Err(CANCELLED.into()),
            result = tokio::time::timeout_at(deadline(cancellation), input.recv()) => result.map_err(|_| TIMED_OUT)?.ok_or(INTERRUPTED)?,
        };
        let data = match message {
            Message::Data(data) => data,
            Message::Publish(extent) => break extent,
        };
        for chunk in data.chunks(MAX_RAW_CHUNK_BYTES) {
            let reply = binding
                .exchange(
                    SaveRequest::Chunk {
                        key: key.clone(),
                        sequence: sequence.into(),
                        offset: offset.into(),
                        sha256: Sha256Hex::of(chunk),
                        data_base64: base64::engine::general_purpose::STANDARD.encode(chunk),
                    },
                    deadline(cancellation).into_std(),
                    cancellation,
                )
                .await
                .map_err(|error| transfer_error(error.kind()))?;
            if !matches!(reply, SaveReply::Chunked { .. }) {
                return Err(failure(&reply));
            }
            offset += chunk.len() as u64;
            sequence += 1;
            digest.update(chunk);
        }
    };
    let length = offset.into();
    let sha256 = Sha256Hex::from_digest(digest.finalize().into());
    let sealed = binding
        .exchange(
            SaveRequest::Seal {
                key: key.clone(),
                length,
                sha256,
                extent,
            },
            deadline(cancellation).into_std(),
            cancellation,
        )
        .await
        .map_err(|error| transfer_error(error.kind()))?;
    if !matches!(sealed, SaveReply::Sealed { .. }) {
        return Err(failure(&sealed));
    }
    if cancellation.is_cancelled() {
        return Err(CANCELLED.into());
    }
    let request = SaveRequest::Publish {
        key: key.clone(),
        length,
        sha256,
        extent,
    };
    let cutoff = deadline(cancellation);
    // Only replay this exact publication on its original binding, never the
    // invocation or a fresh candidate. Server validation checks the whole seal.
    loop {
        match binding
            .exchange(request.clone(), cutoff.into_std(), cancellation)
            .await
        {
            Ok(SaveReply::Published { locator, .. })
                if locator.file_name().ends_with(format.suffix()) =>
            {
                return Ok(PathBuf::from(locator.as_str()));
            }
            Ok(reply) => return Err(failure(&reply)),
            Err(error)
                if rustx_execution_protocol::transport::recoverable_lane_loss(&error)
                    && !cancellation.is_cancelled()
                    && Instant::now() < cutoff =>
            {
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
            Err(error) => return Err(transfer_error(error.kind())),
        }
    }
}

#[cfg(test)]
mod tests;
