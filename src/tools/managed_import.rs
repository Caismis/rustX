//! Hosted output streams to its Client. MCP text is already on the Server
//! and is published directly to the owning Session.

use std::{
    path::{Path, PathBuf},
    sync::{Arc, OnceLock},
    time::Duration,
};

use base64::Engine as _;
use rustx_execution_protocol::{
    MAX_RAW_CHUNK_BYTES, OPTIONAL_SAVE_DEADLINE,
    save::{
        ContentFormat, Locator, MAX_ACTIVE_SAVES, MAX_SAVE_BYTES, SaveExtent, SaveKey, SaveReply,
        SaveRequest, Sha256Hex,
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
    runtime::{
        cancellation::{CancellationSignal, ExecutionCancellation},
        identity::ConversationId,
        types::CancellationReason,
    },
};

use super::limits::FOREGROUND_TOOL_RESULT_PREVIEW_BYTES;

const OUTPUT_ROOT: &str = "/.rustx-output/import";
const SAVE_WINDOW: usize = 4;
const CLEANUP_BUDGET: Duration = Duration::from_secs(2);

pub(crate) fn locator_at(path: &Path) -> Option<Locator> {
    let token = path.strip_prefix(OUTPUT_ROOT).ok()?.to_str()?;
    Locator::parse(&format!("save:{token}"))
}

pub(crate) enum Import {
    Prefix {
        scope: SessionExecutionScope,
        conversation: ConversationId,
        cancellation: ExecutionCancellation,
        prefix: Vec<u8>,
    },
    Active(Writer),
    Unavailable,
}

pub(crate) struct Writer {
    messages: mpsc::Sender<Message>,
    abort: CancellationToken,
    settled: oneshot::Receiver<Option<Locator>>,
    deadline: Instant,
}

enum Message {
    Text(Vec<u8>),
    Publish,
}

impl Drop for Writer {
    fn drop(&mut self) {
        self.abort.cancel();
    }
}

impl Import {
    pub(crate) fn new(
        scope: SessionExecutionScope,
        conversation: ConversationId,
        cancellation: ExecutionCancellation,
    ) -> Self {
        Self::Prefix {
            scope,
            conversation,
            cancellation,
            prefix: Vec::new(),
        }
    }

    pub(crate) fn push(&mut self, fragment: &str) {
        if fragment.is_empty() {
            return;
        }
        match self {
            Self::Prefix {
                scope,
                conversation,
                cancellation,
                prefix,
            } => {
                if prefix.len() + fragment.len() <= FOREGROUND_TOOL_RESULT_PREVIEW_BYTES {
                    prefix.extend_from_slice(fragment.as_bytes());
                    return;
                }
                let binding = scope.bind_output(conversation.as_str());
                let writer = binding.and_then(|binding| {
                    if cancellation.is_cancelled() {
                        return None;
                    }
                    Writer::start(binding, cancellation)
                });
                if let Some(writer) = writer {
                    let mut first = std::mem::take(prefix);
                    first.extend_from_slice(fragment.as_bytes());
                    if writer.push(first) {
                        *self = Self::Active(writer);
                        return;
                    }
                }
                *self = Self::Unavailable;
            }
            Self::Active(writer) => {
                if !writer.push(fragment.as_bytes().to_vec()) {
                    *self = Self::Unavailable;
                }
            }
            Self::Unavailable => {}
        }
    }

    pub(crate) async fn publish(self) -> Option<PathBuf> {
        let Self::Active(mut writer) = self else {
            return None;
        };
        tokio::time::timeout_at(writer.deadline, async {
            writer.messages.send(Message::Publish).await.ok()?;
            (&mut writer.settled)
                .await
                .ok()
                .flatten()
                .map(|locator| Path::new(OUTPUT_ROOT).join(locator.file_name()))
        })
        .await
        .ok()
        .flatten()
    }
}

impl Writer {
    fn start(binding: OutputBinding, cancellation: &ExecutionCancellation) -> Option<Self> {
        let permit = save_permit()?;
        let now = Instant::now();
        let deadline = now + OPTIONAL_SAVE_DEADLINE;
        let deadline = cancellation
            .hard_deadline()
            .map_or(deadline, |cutoff| deadline.min(cutoff));
        if deadline <= now {
            return None;
        }
        let abort = CancellationToken::new();
        let discarded = abort.clone();
        let signal = cancellation.child_signal();
        let cancellation = ExecutionCancellation::detached(signal.clone(), cancellation.reason());
        let (messages, input) = mpsc::channel(SAVE_WINDOW);
        let (reply, settled) = oneshot::channel();
        tokio::spawn(async move {
            let _permit = permit;
            let save = receive(binding, input, cancellation, deadline);
            tokio::pin!(save);
            let locator = tokio::select! {
                biased;
                () = discarded.cancelled() => {
                    // Dropping a losing candidate may happen under the native
                    // claim gate. Only the receiver touches that gate here,
                    // and it still collects any reply already in flight.
                    signal.cancel();
                    save.await
                }
                locator = &mut save => locator,
            };
            let _ = reply.send(locator);
        });
        Some(Self {
            messages,
            abort,
            settled,
            deadline,
        })
    }

    fn push(&self, bytes: Vec<u8>) -> bool {
        Instant::now() < self.deadline && self.messages.try_send(Message::Text(bytes)).is_ok()
    }
}

/// MCP already owns the normalized fragments on the Server. Coalesce them on
/// the serializer's blocking thread and publish only after normalizing the
/// complete result. No Client transfer or second business call is involved.
pub(crate) struct BufferedImport {
    store: super::artifacts::ArtifactStore,
    cancellation: ExecutionCancellation,
    buffer: Vec<u8>,
    active: Option<(
        tokio::sync::OwnedSemaphorePermit,
        super::capture::Publication,
    )>,
    length: usize,
    failed: bool,
}

impl BufferedImport {
    pub(crate) fn new(
        store: super::artifacts::ArtifactStore,
        cancellation: ExecutionCancellation,
    ) -> Self {
        Self {
            store,
            cancellation,
            buffer: Vec::new(),
            active: None,
            length: 0,
            failed: false,
        }
    }

    pub(crate) fn push(&mut self, text: &str) {
        if self.failed || text.is_empty() {
            return;
        }
        self.length = self.length.saturating_add(text.len());
        if self.length as u64 > MAX_SAVE_BYTES
            || self.cancellation.is_cancelled()
            || self.append(text.as_bytes()).is_none()
        {
            self.failed = true;
            self.active = None;
        }
    }

    fn append(&mut self, mut bytes: &[u8]) -> Option<()> {
        if self.active.is_none() && self.length > FOREGROUND_TOOL_RESULT_PREVIEW_BYTES {
            let permit = save_permit()?;
            self.active = Some((
                permit,
                super::capture::Publication::start(self.store.clone()).ok()?,
            ));
        }
        if self.active.is_none() {
            self.buffer.extend_from_slice(bytes);
            return Some(());
        }
        let (_, writer) = self.active.as_mut()?;
        while !bytes.is_empty() {
            let count = bytes.len().min(MAX_RAW_CHUNK_BYTES - self.buffer.len());
            self.buffer.extend_from_slice(&bytes[..count]);
            bytes = &bytes[count..];
            if self.buffer.len() == MAX_RAW_CHUNK_BYTES {
                writer.append(&self.buffer).ok()?;
                self.buffer.clear();
            }
        }
        Some(())
    }

    pub(crate) fn finish(self) -> Option<PathBuf> {
        let (_permit, mut writer) = self.active?;
        if self.cancellation.is_cancelled() {
            return None;
        }
        writer.append(&self.buffer).ok()?;
        let locator = Path::new(OUTPUT_ROOT).join(format!("mcp-{}", uuid::Uuid::new_v4().simple()));
        writer.finish(&locator, None, true).ok()?;
        Some(locator)
    }
}

fn save_permit() -> Option<tokio::sync::OwnedSemaphorePermit> {
    static SAVES: OnceLock<Arc<Semaphore>> = OnceLock::new();
    SAVES
        .get_or_init(|| Arc::new(Semaphore::new(MAX_ACTIVE_SAVES)))
        .clone()
        .try_acquire_owned()
        .ok()
}

async fn receive(
    binding: OutputBinding,
    mut input: mpsc::Receiver<Message>,
    cancellation: ExecutionCancellation,
    deadline: Instant,
) -> Option<Locator> {
    let SaveReply::Begun { key } = binding
        .exchange(
            SaveRequest::Begin {
                owner: binding.owner.clone(),
                content_format: ContentFormat::NormalizedUtf8V1,
            },
            deadline.into_std(),
            &cancellation,
        )
        .await
        .ok()?
    else {
        return None;
    };
    let mut digest = Sha256::new();
    let mut offset = 0_u64;
    let mut sequence = 1_u64;
    let mut commit = false;
    'receive: loop {
        let message = tokio::select! {
            biased;
            () = cancellation.cancelled() => break,
            result = tokio::time::timeout_at(deadline, input.recv()) => result.ok().flatten(),
        };
        match message {
            Some(Message::Text(data)) => {
                for chunk in data.chunks(MAX_RAW_CHUNK_BYTES) {
                    if deadline <= Instant::now() {
                        break 'receive;
                    }
                    if !matches!(
                        binding
                            .exchange(
                                SaveRequest::Chunk {
                                    key: key.clone(),
                                    sequence: sequence.into(),
                                    offset: offset.into(),
                                    sha256: Sha256Hex::of(chunk),
                                    data_base64: base64::engine::general_purpose::STANDARD
                                        .encode(chunk),
                                },
                                deadline.into_std(),
                                &cancellation
                            )
                            .await,
                        Ok(SaveReply::Chunked { .. })
                    ) {
                        break 'receive;
                    }
                    offset += chunk.len() as u64;
                    sequence += 1;
                    digest.update(chunk);
                }
            }
            Some(Message::Publish) => {
                commit = true;
                break;
            }
            None => break,
        }
    }
    drop(input);
    if commit && Instant::now() < deadline {
        let sha256 = Sha256Hex::from_digest(digest.finalize().into());
        match publish(&binding, &key, offset, sha256, deadline, &cancellation).await {
            // The exact receipt confirms a locator. A transport failure
            // may have published one, so only the binding may dispose it.
            Ok(Some(locator)) => return Some(locator),
            Err(_) => return None,
            Ok(None) => {}
        }
    }
    #[cfg(feature = "test-support")]
    binding.before_save_abort_for_test().await;
    let cleanup = ExecutionCancellation::detached(
        CancellationSignal::new(),
        CancellationReason::UserRequested,
    );
    let _ = binding
        .exchange(
            SaveRequest::Abort { key },
            std::time::Instant::now() + CLEANUP_BUDGET,
            &cleanup,
        )
        .await;
    None
}

async fn publish(
    binding: &OutputBinding,
    key: &SaveKey,
    offset: u64,
    sha256: Sha256Hex,
    deadline: Instant,
    cancellation: &ExecutionCancellation,
) -> std::io::Result<Option<Locator>> {
    let length = offset.into();
    let extent = SaveExtent::Complete;
    if !matches!(
        binding
            .exchange(
                SaveRequest::Seal {
                    key: key.clone(),
                    length,
                    sha256,
                    extent
                },
                deadline.into_std(),
                cancellation
            )
            .await,
        Ok(SaveReply::Sealed { .. })
    ) || cancellation.is_cancelled()
        || Instant::now() >= deadline
    {
        return Ok(None);
    }
    let request = SaveRequest::Publish {
        key: key.clone(),
        length,
        sha256,
        extent,
    };
    // Only replay Publish on the originally selected binding. Its retired
    // receipt survives a lane replacement, even after the candidate expires.
    loop {
        match binding
            .exchange(request.clone(), deadline.into_std(), cancellation)
            .await
        {
            Ok(SaveReply::Published { locator, .. }) => return Ok(Some(locator)),
            Ok(_) => return Ok(None),
            Err(error)
                if rustx_execution_protocol::transport::recoverable_lane_loss(&error)
                    && !cancellation.is_cancelled()
                    && Instant::now() < deadline =>
            {
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
            Err(error) => return Err(error),
        }
    }
}
