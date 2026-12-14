//! Finite, read-only packaging of native Session history. No runtime is loaded.
mod artifacts;
mod prepare_error;
mod projection;
use crate::durable::SqliteConversationStore;
use crate::durable::sqlite::archive::{Authority, error};
use crate::local_runtime::session::{SessionCatalog, SessionNode, SessionSnapshot};
use crate::message::types::{AssistantContentBlock, MessageBlock, UserContentBlock};
use crate::runtime::identity::{ArtifactId, ConversationId, SessionId};
use crate::runtime::local_storage::{ConversationAccess, ProductRoot};
use crate::tools::artifacts::ArtifactStore;
use crate::tools::types::{ToolExecutionResult, ToolResultContent};
pub use prepare_error::SessionArchivePrepareError;
use serde::Serialize;
use serde_json::{Value, json};

use std::io::{self, Read, Write};
use std::path::{Path, PathBuf};
use tokio::sync::mpsc;
use tokio_util::sync::CancellationToken;

pub use crate::durable::sqlite::archive::ConversationArchiveFrontiers;

/// Logical archive version, independent of durable and transport schemas.
pub const FORMAT: &str = "rustx-session-archive/v11";
/// Maximum queued byte chunks. ZIP metadata scales with entries, not bytes.
pub const STREAM_CAPACITY: usize = 2;
pub const CHUNK_BYTES: usize = 64 * 1024;

#[derive(Serialize)]
struct ConversationManifest {
    conversation_id: ConversationId,
    parent_conversation: Option<ConversationId>,
    frontiers: ConversationArchiveFrontiers,
}
struct ConversationCut {
    manifest: ConversationManifest,
    store: SqliteConversationStore,
    _access: ConversationAccess,
}
#[derive(Serialize)]
struct ArtifactManifest {
    conversation_id: ConversationId,
    artifact_id: ArtifactId,
    metadata: Value,
    bytes: u64,
    entry: String,
}
struct ArtifactCut {
    manifest: ArtifactManifest,
    file: rustx_durable::artifacts::ArtifactReadHandle,
    #[cfg(test)]
    read_hook: Option<ArtifactReadHook>,
}

#[cfg(test)]
#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum ArtifactReadStage {
    Read,
    Verified,
}
#[cfg(test)]
type ArtifactReadHook = Box<dyn FnMut(ArtifactReadStage, u64) + Send>;

/// One finite domain. All members share the instant when the final included
/// database prefix and settled artifact lengths have been captured, before
/// releasing the first database/ownership barrier.
/// Only immutable prefixes and allocation lifetime guards survive preparation.
pub struct SessionArchiveCut {
    session: SessionSnapshot,
    cwd: PathBuf,
    nodes: Vec<SessionNode>,
    conversations: Vec<ConversationCut>,
    artifacts: artifacts::ArtifactIndex,
    #[cfg(test)]
    read_hook: Option<ArtifactReadHook>,
}

/// Reusable native producer: catalog/lineage + durable history + artifact bytes.
pub struct SessionArchiveProducer;
impl SessionArchiveProducer {
    /// Capture a finite Session and its durable children, then preflight all
    /// logical records and required artifact handles. No agent composition.
    /// # Errors
    /// Missing/ambiguous lineage, damaged authorities or required bytes fail.
    pub fn prepare(
        root: &Path,
        session: &SessionId,
        cancel: &CancellationToken,
    ) -> Result<SessionArchiveCut, SessionArchivePrepareError> {
        Self::prepare_inner(
            root,
            session,
            cancel,
            #[cfg(test)]
            || {},
        )
    }

    pub(crate) fn prepare_inner(
        root: &Path,
        session: &SessionId,
        cancel: &CancellationToken,
        #[cfg(test)] before_capture: impl FnOnce(),
    ) -> Result<SessionArchiveCut, SessionArchivePrepareError> {
        check_cancel(cancel)?;
        let root = ProductRoot::existing(root)?;
        let ownership = root.freeze_ownership()?;
        let catalog =
            SessionCatalog::read_under_guard(&root)?.ok_or(SessionArchivePrepareError::Storage)?;
        let snapshot = catalog.snapshot(session)?;
        let cwd = catalog.lineage(session, None)?.1.cwd;
        let selected = crate::local_runtime::session_ownership::SessionOwnership::inspect(
            &root,
            &ownership,
            &catalog,
            || check_cancel(cancel),
        )?
        .select(session)?;
        let nodes = selected.nodes;
        let artifact_root = root.confined(&ArtifactStore::session_root(
            &catalog.database_path(session),
        ))?;
        let mut conversations = Vec::new();
        // Global ownership is fully validated before acquiring any archive barrier.
        // The archive consumes these facts; it never rediscovers descendants.
        for owned in selected.conversations {
            check_cancel(cancel)?;
            let unavailable = if owned.parent_conversation.is_some() {
                SessionArchivePrepareError::DescendantUnavailable
            } else {
                SessionArchivePrepareError::ConversationUnavailable
            };
            let access = ConversationAccess::existing(&root, &owned.private_root)
                .map_err(|_| unavailable)?;
            let store = SqliteConversationStore::open_for_archive(
                owned.conversation_id.clone(),
                &owned.database,
            )
            .map_err(|_| unavailable)?;
            conversations.push(ConversationCut {
                manifest: ConversationManifest {
                    conversation_id: owned.conversation_id,
                    parent_conversation: owned.parent_conversation,
                    frontiers: ConversationArchiveFrontiers::default(),
                },
                store,
                _access: access,
            });
        }
        conversations.sort_by(|a, b| a.manifest.conversation_id.cmp(&b.manifest.conversation_id));
        #[cfg(test)]
        before_capture();
        let barrier = conversations
            .first()
            .ok_or(SessionArchivePrepareError::Storage)?
            .store
            .clone();
        // One lock excludes all writers to the Session SQLite file.
        barrier.archive_barrier()?;
        let artifacts = artifacts::ArtifactIndex::capture(artifact_root, cancel)?;
        for conversation in &mut conversations {
            check_cancel(cancel)?;
            let (frontiers, _) = conversation.store.archive_frontiers()?;
            conversation.manifest.frontiers = frontiers;
            #[cfg(test)]
            capture_probe::observed(&conversation.manifest.conversation_id);
        }
        check_cancel(cancel)?;
        // The settled artifact reference set follows from these frozen prefixes.
        barrier.archive_release()?;
        drop(ownership);
        let cut = SessionArchiveCut {
            session: snapshot,
            cwd,
            nodes,
            conversations,
            artifacts,
            #[cfg(test)]
            read_hook: None,
        };
        cut.preflight(cancel)?;
        Ok(cut)
    }
}
impl SessionArchiveCut {
    #[must_use]
    pub fn filename(&self) -> String {
        format!("rustx-session-{}.zip", self.session.id)
    }

    fn preflight(&self, cancel: &CancellationToken) -> Result<(), SessionArchivePrepareError> {
        let mut insert = self
            .artifacts
            .db
            .prepare("INSERT OR IGNORE INTO refs VALUES (?1, ?2, ?3)")
            .map_err(error)?;
        for conversation in &self.conversations {
            check_cancel(cancel)?;
            let mut storage_failure = false;
            // Retain the first descriptor. All occurrence metadata remains in
            // the native records even when the same ID is referenced repeatedly.
            conversation
                .records(cancel, |_, record| {
                    collect_record_artifacts(record, &mut |id, metadata| {
                        check_cancel(cancel)?;
                        insert
                            .execute(rusqlite::params![
                                conversation.manifest.conversation_id.as_str(),
                                id.as_str(),
                                metadata.to_string()
                            ])
                            .map_err(|e| {
                                storage_failure = true;
                                error(e)
                            })?;
                        Ok(())
                    })
                })
                .map_err(|_| {
                    if cancel.is_cancelled() {
                        SessionArchivePrepareError::Cancelled
                    } else if storage_failure {
                        SessionArchivePrepareError::Storage
                    } else {
                        SessionArchivePrepareError::CorruptAuthority
                    }
                })?;
        }
        self.artifacts.freeze(cancel)
    }

    /// Start ZIP generation behind a fixed-capacity byte channel. Dropping the
    /// stream cancels production, including a producer waiting for capacity.
    #[must_use]
    pub fn stream(self) -> SessionArchiveStream {
        SessionArchiveStream::produce(move |writer, cancel| self.write_zip(writer, cancel))
    }
}

impl SessionArchiveStream {
    pub(crate) fn artifact(file: rustx_durable::artifacts::ArtifactReadHandle) -> Self {
        Self::produce(move |mut writer, _| file.stream_verified(|chunk| writer.write_all(chunk)))
    }

    fn produce(
        write: impl FnOnce(ChannelWriter, &CancellationToken) -> io::Result<()> + Send + 'static,
    ) -> Self {
        let (sender, receiver) = mpsc::channel(STREAM_CAPACITY);
        let cancel = CancellationToken::new();
        let producer_cancel = cancel.clone();
        let producer = tokio::task::spawn_blocking(move || {
            let writer = ChannelWriter {
                sender: sender.clone(),
                cancel: producer_cancel.clone(),
            };
            let result = write(writer, &producer_cancel).map(|()| ArchiveChunk::Complete);
            let _ = sender.blocking_send(result);
        });
        SessionArchiveStream {
            receiver,
            cancel,
            complete: false,
            producer: Some(producer),
        }
    }
}

impl SessionArchiveCut {
    #[cfg(test)]
    pub(crate) fn write_test(self, writer: impl Write) -> io::Result<()> {
        self.write_zip(writer, &CancellationToken::new())
    }

    #[cfg(test)]
    pub(crate) fn with_artifact_read_hook(
        mut self,
        hook: impl FnMut(ArtifactReadStage, u64) + Send + 'static,
    ) -> Self {
        self.read_hook = Some(Box::new(hook));
        self
    }

    fn write_zip(self, writer: impl Write, cancel: &CancellationToken) -> io::Result<()> {
        #[derive(Serialize)]
        struct Manifest<'a> {
            #[serde(flatten)]
            header: Value,
            artifacts: artifacts::ManifestRows<'a>,
        }

        let mut zip = zip::ZipWriter::new_stream(writer);
        let options = zip::write::SimpleFileOptions::default()
            .compression_method(zip::CompressionMethod::Deflated)
            .large_file(true);
        zip.start_file("manifest.json", options).map_err(error)?;
        let header = json!({
            "format": FORMAT, "rustx_version": env!("CARGO_PKG_VERSION"),
            "session": self.session, "cwd": self.cwd, "nodes": self.nodes,
            "conversations": self.conversations.iter().map(|c| &c.manifest).collect::<Vec<_>>(),
            "schemas": {"messages":1,"surface":1,"requests":5,"projections":2},
            "integrity": "ZIP CRC32 per entry",
            "excluded": ["provider-private continuation state", "infrastructure configuration and credentials", "opaque request parameters outside the inspection allowlist", "provider and runtime diagnostic prose/codes", "workflow recovery comparison guards", "the event journal and its derived generation, auxiliary-audit and publication-audit streams", "lineage provenance streams"],
            "unavailable": ["historical workspace-upload bytes are not immutable durable artifacts; recorded references remain in history"]
        });
        serde_json::to_writer(
            &mut zip,
            &Manifest {
                header,
                artifacts: artifacts::ManifestRows(&self.artifacts, cancel),
            },
        )
        .map_err(error)?;
        for conversation in &self.conversations {
            for (authority, name, through) in conversation.authorities() {
                check_cancel(cancel)?;
                zip.start_file(
                    format!(
                        "sessions/{}/{name}.jsonl",
                        conversation.manifest.conversation_id
                    ),
                    options,
                )
                .map_err(error)?;
                conversation.each(authority, through, cancel, |record| {
                    serde_json::to_writer(&mut zip, &record.value()?).map_err(error)?;
                    zip.write_all(b"\n")
                })?;
            }
        }
        let mut buffer = vec![0; CHUNK_BYTES];
        #[cfg(test)]
        let mut read_hook = self.read_hook;
        self.artifacts.each(cancel, |manifest, digest| {
            let file = self.artifacts.open(&manifest, digest)?;
            zip.start_file(&manifest.entry, options).map_err(error)?;
            let mut artifact = ArtifactCut {
                manifest,
                file,
                #[cfg(test)]
                read_hook: read_hook.take(),
            };
            artifact.write_verified(&mut zip, &mut buffer, cancel)
        })?;
        check_cancel(cancel)?;
        zip.finish().map_err(error)?;
        Ok(())
    }
}

impl ArtifactCut {
    fn write_verified(
        &mut self,
        writer: &mut impl Write,
        buffer: &mut [u8],
        cancel: &CancellationToken,
    ) -> io::Result<()> {
        let mut verification = self.file.verification();
        let mut offset = 0;
        while offset < self.manifest.bytes {
            check_cancel(cancel)?;
            let size = usize::try_from((self.manifest.bytes - offset).min(CHUNK_BYTES as u64))
                .map_err(error)?;
            self.file.read_exact(&mut buffer[..size])?;
            #[cfg(test)]
            if let Some(hook) = &mut self.read_hook {
                hook(ArtifactReadStage::Read, offset);
            }
            self.file
                .verify_chunk(&mut verification, offset, &buffer[..size])?;
            #[cfg(test)]
            if let Some(hook) = &mut self.read_hook {
                hook(ArtifactReadStage::Verified, offset);
            }
            // Emit the authenticated buffer itself; never reread the file after verification.
            writer.write_all(&buffer[..size])?;
            offset += size as u64;
        }
        check_cancel(cancel)?;
        self.file.finish_verification(verification)
    }
}

impl ConversationCut {
    fn authorities(&self) -> [(Authority, &'static str, i64); 4] {
        let f = &self.manifest.frontiers;
        [
            (Authority::Messages, "messages", f.messages),
            (Authority::Surface, "surface", f.surface),
            (Authority::Requests, "requests", f.requests),
            (Authority::Projections, "projections", f.projections),
        ]
    }
    fn records(
        &self,
        cancel: &CancellationToken,
        mut visit: impl FnMut(Authority, &Record) -> io::Result<()>,
    ) -> io::Result<()> {
        for (authority, _, through) in self.authorities() {
            self.each(authority, through, cancel, |r| visit(authority, &r))?;
        }
        Ok(())
    }
    fn each(
        &self,
        authority: Authority,
        through: i64,
        cancel: &CancellationToken,
        mut visit: impl FnMut(Record) -> io::Result<()>,
    ) -> io::Result<()> {
        let mut after = -1;
        loop {
            check_cancel(cancel)?;
            let Some((position, body)) = self.store.archive_record(authority, after, through)?
            else {
                break;
            };
            after = position;
            visit(Record::decode(authority, &body)?)?;
        }
        Ok(())
    }
}

enum Record {
    Messages(MessageBlock),
    Surface(crate::conversation::SurfaceOp),
    Requests(Box<crate::model::snapshot::RequestSnapshot>),
    Projection(Box<crate::durable::projection::ProjectionCheckpoint>),
}
impl Record {
    fn decode(authority: Authority, body: &str) -> io::Result<Self> {
        Ok(match authority {
            Authority::Messages => Self::Messages(serde_json::from_str(body).map_err(error)?),
            Authority::Surface => Self::Surface(serde_json::from_str(body).map_err(error)?),
            Authority::Projections => {
                Self::Projection(Box::new(serde_json::from_str(body).map_err(error)?))
            }
            Authority::Requests => {
                Self::Requests(Box::new(serde_json::from_str(body).map_err(error)?))
            }
        })
    }
    fn value(&self) -> io::Result<Value> {
        Ok(match self {
            Self::Messages(v) => projection::message(v),
            Self::Surface(v) => json!(v),
            Self::Requests(v) => projection::request(v),
            Self::Projection(v) => projection::checkpoint(v)?,
        })
    }
}
fn collect_record_artifacts(
    record: &Record,
    refs: &mut impl FnMut(&ArtifactId, Value) -> io::Result<()>,
) -> io::Result<()> {
    match record {
        Record::Messages(MessageBlock::User(user)) => {
            for block in &user.content {
                match block {
                    UserContentBlock::File(r) => refs(&r.artifact_id, json!(r))?,
                    UserContentBlock::Image(r) => refs(&r.artifact_id, json!(r))?,
                    _ => {}
                }
            }
        }
        Record::Messages(MessageBlock::Assistant(a)) => {
            for block in &a.content {
                if let AssistantContentBlock::Image(r) = block {
                    refs(&r.artifact_id, json!(r))?;
                }
            }
        }
        Record::Messages(MessageBlock::Tool(t)) => collect_tool(&t.result, refs)?,
        Record::Projection(checkpoint) => {
            for item in checkpoint.candidate.items.iter() {
                let item = item.map_err(error)?;
                if let crate::context::checkpoint::CheckpointMessage::Derived(derived) =
                    &item.message
                {
                    use crate::model::projected::ProjectedMessage;
                    match &derived.message {
                        ProjectedMessage::User { content, .. } => {
                            for block in content {
                                match block {
                                    UserContentBlock::Image(r) => {
                                        refs(&r.artifact_id, json!(r))?;
                                    }
                                    UserContentBlock::File(r) => {
                                        refs(&r.artifact_id, json!(r))?;
                                    }
                                    _ => {}
                                }
                            }
                        }
                        ProjectedMessage::Assistant { content } => {
                            for block in content {
                                if let AssistantContentBlock::Image(r) = block {
                                    refs(&r.artifact_id, json!(r))?;
                                }
                            }
                        }
                        ProjectedMessage::Tool { result, .. } => collect_tool(result, refs)?,
                    }
                }
            }
        }
        _ => {}
    }
    Ok(())
}
fn collect_tool(
    tool: &ToolExecutionResult,
    refs: &mut impl FnMut(&ArtifactId, Value) -> io::Result<()>,
) -> io::Result<()> {
    for r in &tool.artifacts {
        refs(&r.artifact_id, json!(r))?;
    }
    for block in &tool.content {
        match block {
            ToolResultContent::File(r) => refs(&r.artifact_id, json!(r))?,
            ToolResultContent::Image(r) => refs(&r.artifact_id, json!(r))?,
            _ => {}
        }
    }
    Ok(())
}
fn check_cancel(cancel: &CancellationToken) -> io::Result<()> {
    if cancel.is_cancelled() {
        Err(io::Error::new(
            io::ErrorKind::Interrupted,
            "archive cancelled",
        ))
    } else {
        Ok(())
    }
}
struct ChannelWriter {
    sender: mpsc::Sender<io::Result<ArchiveChunk>>,
    cancel: CancellationToken,
}
impl Write for ChannelWriter {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        check_cancel(&self.cancel)?;
        let size = bytes.len().min(CHUNK_BYTES);
        if size == 0 {
            return Ok(0);
        }
        self.sender
            .blocking_send(Ok(ArchiveChunk::Data(bytes[..size].to_vec())))
            .map_err(|_| error("archive consumer closed"))?;
        Ok(size)
    }
    fn flush(&mut self) -> io::Result<()> {
        check_cancel(&self.cancel)
    }
}
/// Bounded native archive bytes. EOF means successful ZIP completion; failures
/// are delivered as errors, and dropping the receiver wakes blocked writers.
pub struct SessionArchiveStream {
    receiver: mpsc::Receiver<io::Result<ArchiveChunk>>,
    cancel: CancellationToken,
    complete: bool,
    producer: Option<tokio::task::JoinHandle<()>>,
}
impl SessionArchiveStream {
    /// Cancel and wait for the active native reader/container worker to exit.
    pub async fn cancel(mut self) {
        self.cancel.cancel();
        self.receiver.close();
        if let Some(producer) = self.producer.take() {
            let _ = producer.await;
        }
    }
    pub async fn recv(&mut self) -> Option<io::Result<Vec<u8>>> {
        if self.complete {
            return None;
        }
        match self.receiver.recv().await {
            Some(Ok(ArchiveChunk::Data(bytes))) => Some(Ok(bytes)),
            Some(Ok(ArchiveChunk::Complete)) => {
                self.complete = true;
                None
            }
            Some(Err(e)) => {
                self.complete = true;
                Some(Err(e))
            }
            None => {
                self.complete = true;
                Some(Err(error("archive producer ended without completion")))
            }
        }
    }
}
impl Drop for SessionArchiveStream {
    fn drop(&mut self) {
        self.cancel.cancel();
    }
}

enum ArchiveChunk {
    Data(Vec<u8>),
    Complete,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn archive_backpressure_bounds_producer_and_drop_wakes_writer() {
        let (sender, mut receiver) = mpsc::channel(STREAM_CAPACITY);
        let (filled, wait_filled) = tokio::sync::oneshot::channel();
        let (attempting, wait_attempting) = tokio::sync::oneshot::channel();
        let task = tokio::task::spawn_blocking(move || {
            let mut writer = ChannelWriter {
                sender,
                cancel: CancellationToken::new(),
            };
            for _ in 0..STREAM_CAPACITY {
                writer.write_all(&vec![1; CHUNK_BYTES]).unwrap();
            }
            filled.send(()).unwrap();
            attempting.send(()).unwrap();
            // Third write cannot finish until the consumer frees capacity.
            writer.write_all(&vec![2; CHUNK_BYTES])
        });
        wait_filled.await.unwrap();
        wait_attempting.await.unwrap();
        assert_eq!(receiver.len(), STREAM_CAPACITY);
        assert!(!task.is_finished());
        let chunk = receiver.recv().await.unwrap().unwrap();
        assert!(matches!(chunk,ArchiveChunk::Data(bytes) if bytes.len()==CHUNK_BYTES));
        task.await.unwrap().unwrap();
        assert_eq!(receiver.len(), STREAM_CAPACITY);
        let (sender, receiver) = mpsc::channel(1);
        let (filled, wait_filled) = tokio::sync::oneshot::channel();
        let task = tokio::task::spawn_blocking(move || {
            let mut writer = ChannelWriter {
                sender,
                cancel: CancellationToken::new(),
            };
            writer.write_all(&vec![1; CHUNK_BYTES]).unwrap();
            filled.send(()).unwrap();
            writer.write_all(&vec![2; CHUNK_BYTES])
        });
        wait_filled.await.unwrap();
        drop(receiver);
        assert!(task.await.unwrap().is_err());
    }

    #[tokio::test]
    async fn archive_abrupt_producer_exit_is_not_success() {
        let (sender, receiver) = mpsc::channel(1);
        drop(sender);
        let mut stream = SessionArchiveStream {
            receiver,
            cancel: CancellationToken::new(),
            complete: false,
            producer: None,
        };
        assert!(stream.recv().await.unwrap().is_err());
    }

    #[test]
    fn archive_typed_safety_preserves_authored_text_and_removes_private_continuation() {
        use crate::message::types::{AssistantMessageBlock, ReasoningBlock};
        let message = MessageBlock::Assistant(AssistantMessageBlock {
            aborted: false,
            id: crate::runtime::identity::MessageId::new("safe"),
            content: vec![AssistantContentBlock::Reasoning(ReasoningBlock {
                origin: None,
                text: Some("authored Authorization: Bearer sk-literal".into()),
                provider_state: Some(
                    crate::runtime::continuation::ProviderContinuationState::Anthropic(
                        crate::runtime::continuation::AnthropicContinuation {
                            opaque: json!({"private":"PROVIDER_PRIVATE_SECRET"}).into(),
                        },
                    ),
                ),
            })],
        });
        let record = Record::decode(
            Authority::Messages,
            &serde_json::to_string(&message).unwrap(),
        )
        .unwrap();
        let encoded = record.value().unwrap().to_string();
        assert!(encoded.contains("authored Authorization: Bearer sk-literal"));
        assert!(!encoded.contains("PROVIDER_PRIVATE_SECRET"));
    }
}

/// Thread-scoped deterministic capture gate; absent from production builds.
#[cfg(test)]
pub(crate) mod capture_probe {
    use crate::runtime::identity::ConversationId;
    use std::cell::RefCell;
    type Probe = Box<dyn FnMut(&ConversationId)>;
    thread_local! {
        static PROBE: RefCell<Option<Probe>> = const { RefCell::new(None) };
    }
    pub(crate) fn observe(probe: impl FnMut(&ConversationId) + 'static) -> Guard {
        PROBE.with(|slot| *slot.borrow_mut() = Some(Box::new(probe)));
        Guard
    }
    pub(crate) struct Guard;
    impl Drop for Guard {
        fn drop(&mut self) {
            PROBE.with(|slot| slot.borrow_mut().take());
        }
    }
    pub(super) fn observed(id: &ConversationId) {
        PROBE.with(|slot| {
            if let Some(probe) = slot.borrow_mut().as_mut() {
                probe(id);
            }
        });
    }
}
