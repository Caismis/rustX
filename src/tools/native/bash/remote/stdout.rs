//! Transfer one sealed Workflow stdout. Only the Client opens the capture, and
//! only the invoking Session reserves and publishes the resulting artifact.
use std::io::{self, Write as _};

use base64::Engine as _;
use rustx_execution_protocol::process::{
    MAX_BASH_CAPTURE_BYTES, MAX_PROCESS_DATA_BYTES, ProcessStream,
};
use sha2::{Digest as _, Sha256};

use super::{
    BashCaptureState, DecimalU64, ProcessReply, ProcessRequest, RemoteBash, SettledSnapshot,
};
use crate::runtime::cancellation::ExecutionCancellation;
use crate::runtime::identity::ArtifactId;
use crate::tools::artifacts::{ArtifactStore, ArtifactWriter};
use crate::tools::executor::ToolExecutionContext;
use crate::tools::output::stdout::{BoundedStdoutCapture, StdoutContent, StdoutFormat, StdoutRef};
use crate::tools::types::{
    ManagedOutputContinuation, ToolCancellationPhase, ToolExecutionResult, ToolExecutionStatus,
    ToolResultContent,
};

impl RemoteBash {
    pub(super) async fn deliver_stdout(
        &self,
        context: &ToolExecutionContext<'_>,
        stdout: &BoundedStdoutCapture,
        snapshot: &SettledSnapshot,
        output: Option<BashCaptureState>,
        mut result: ToolExecutionResult,
    ) -> ToolExecutionResult {
        // The raw file is private to this transfer, never a text continuation.
        result.managed_output = None;
        let mut discard = snapshot.physical_settlement_proven;
        if result.status == ToolExecutionStatus::Success {
            match self
                .receive_stdout(context, stdout, snapshot, output, &result)
                .await
            {
                Ok(captured) => {
                    if let StdoutContent::Artifact(reference) = &captured {
                        result.artifacts.push(crate::message::FileReference {
                            artifact_id: reference.artifact_id.clone(),
                            name: Some("stdout".into()),
                            mime_type: Some("application/octet-stream".into()),
                            description: Some(format!(
                                "Bash stdout ({} bytes, SHA-256 {})",
                                reference.bytes, reference.sha256
                            )),
                        });
                    }
                    stdout.publish(Ok(captured));
                }
                Err(error) if !context.cancellation.is_cancelled() => {
                    // A transfer failure leaves the only sealed original with
                    // the binding owner. A failed capture has no such original.
                    discard &= matches!(
                        output,
                        Some(BashCaptureState::Partial | BashCaptureState::Unavailable)
                    ) && (snapshot.stdout_truncated || snapshot.stdout_total.get() == 0);
                    let diagnostic = format!("Bash stdout delivery unavailable: {error}");
                    stdout.publish(Err(diagnostic.clone()));
                    result.managed_output =
                        Some(Box::new(ManagedOutputContinuation::Unavailable {
                            diagnostic,
                        }));
                }
                Err(_) => {
                    result.status = context
                        .cancellation
                        .native_status(ToolCancellationPhase::DuringExecution);
                }
            }
        }
        if !self.release(snapshot).await {
            self.capture.endpoint.cut_pair_if_open();
        } else if discard && let Some(task) = self.capture.discard() {
            let _ = task.await;
        }
        result
    }

    async fn receive_stdout(
        &self,
        context: &ToolExecutionContext<'_>,
        capture: &BoundedStdoutCapture,
        snapshot: &SettledSnapshot,
        output: Option<BashCaptureState>,
        result: &ToolExecutionResult,
    ) -> io::Result<StdoutContent> {
        let total = snapshot.stdout_total.get();
        if total > MAX_BASH_CAPTURE_BYTES {
            return Err(io::Error::other(
                "Bash stdout exceeds the physical capture byte limit",
            ));
        }
        let Some(BashCaptureState::Stdout { sha256 }) = output else {
            return Err(io::Error::other(
                "Bash stdout capture incomplete or storage unavailable",
            ));
        };
        if !snapshot.physical_settlement_proven
            || snapshot.stdout_truncated
            || total != snapshot.final_sequence.get()
        {
            return Err(io::Error::other("incomplete Bash stdout"));
        }
        let cancellation = &context.cancellation;
        check_active(cancellation)?;
        let mut writer = if total > capture.limit as u64 {
            Some(Publication::start(context.artifacts).await?)
        } else {
            None
        };
        let mut inline = Vec::new();
        let mut hash = Sha256::new();
        let mut offset = 0;
        while offset < total {
            let bytes = self.stdout_page(offset, total, cancellation).await?;
            offset += bytes.len() as u64;
            hash.update(&bytes);
            if let Some(sink) = writer.take() {
                writer = Some(sink.append(bytes).await?);
            } else {
                inline.extend_from_slice(&bytes);
            }
        }
        let digest = hash.finalize();
        if <[u8; 32]>::from(digest) != sha256 {
            return Err(io::Error::other("Bash stdout digest mismatch"));
        }
        check_active(cancellation)?;
        let publication = if let Some(writer) = writer {
            writer
        } else {
            let captured = StdoutContent::Inline(inline);
            // JSON escaping and the diagnostic fields also count toward the
            // value budget. Never drop bytes just to make the envelope fit.
            if capture.format == StdoutFormat::Code
                || matches!(result.content.as_slice(), [ToolResultContent::Json { value }] if capture.fits_inline(value, &captured))
            {
                return Ok(captured);
            }
            let StdoutContent::Inline(bytes) = captured else {
                unreachable!()
            };
            Publication::start(context.artifacts)
                .await?
                .append(bytes)
                .await?
        };
        let cancellation = cancellation.clone();
        let reference = tokio::task::spawn_blocking(move || {
            publication.finish(total, format!("{digest:x}"), &cancellation)
        })
        .await
        .map_err(io::Error::other)??;
        Ok(StdoutContent::Artifact(reference))
    }

    async fn stdout_page(
        &self,
        offset: u64,
        total: u64,
        cancellation: &ExecutionCancellation,
    ) -> io::Result<Vec<u8>> {
        let reply = self
            .exchange(
                ProcessRequest::OutputPage {
                    key: self.capture.key.clone(),
                    cursor: DecimalU64::new(offset),
                    max_bytes: u32::try_from(MAX_PROCESS_DATA_BYTES).expect("process page size"),
                },
                Some(cancellation),
            )
            .await?;
        let ProcessReply::Output {
            stream: ProcessStream::Stdout,
            offset: start,
            sequence,
            delta_base64,
            capped: false,
            last,
            ..
        } = reply
        else {
            return Err(io::Error::other("Bash stdout page unavailable"));
        };
        let bytes = base64::engine::general_purpose::STANDARD
            .decode(delta_base64)
            .map_err(io::Error::other)?;
        if bytes.is_empty()
            || bytes.len() > MAX_PROCESS_DATA_BYTES
            || start.get() != offset
            || sequence.get() != offset + bytes.len() as u64
            || sequence.get() > total
            || last != (sequence.get() == total)
        {
            return Err(io::Error::other("discontinuous Bash stdout"));
        }
        Ok(bytes)
    }
}

fn check_active(cancellation: &ExecutionCancellation) -> io::Result<()> {
    if cancellation.is_cancelled() {
        Err(io::ErrorKind::Interrupted.into())
    } else {
        Ok(())
    }
}

struct Publication {
    store: ArtifactStore,
    id: ArtifactId,
    writer: ArtifactWriter,
}

impl Publication {
    async fn start(store: &ArtifactStore) -> io::Result<Self> {
        let store = store.clone();
        tokio::task::spawn_blocking(move || {
            let id = store.create_artifact().map_err(io::Error::other)?;
            let writer = store.open_writer(&id).map_err(io::Error::other)?;
            Ok(Self { store, id, writer })
        })
        .await
        .map_err(io::Error::other)?
    }

    async fn append(mut self, bytes: Vec<u8>) -> io::Result<Self> {
        tokio::task::spawn_blocking(move || {
            self.writer.write_all(&bytes)?;
            Ok(self)
        })
        .await
        .map_err(io::Error::other)?
    }

    fn finish(
        self,
        bytes: u64,
        sha256: String,
        cancellation: &ExecutionCancellation,
    ) -> io::Result<StdoutRef> {
        check_active(cancellation)?;
        self.writer.finish().map_err(io::Error::other)?;
        let reference = StdoutRef {
            artifact_id: self.id,
            bytes,
            sha256,
        };
        crate::tools::output::read_stdout(&self.store, &reference, cancellation, |_| Ok(()))?;
        Ok(reference)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::runtime::cancellation::CancellationSignal;
    use crate::runtime::identity::ConversationId;
    use crate::runtime::types::CancellationReason;

    #[tokio::test]
    async fn workflow_stdout_rejects_cancelled_unpublished_and_corrupt_originals() {
        let directory = tempfile::tempdir().unwrap();
        let root = directory.path().join("artifacts");
        let store = ArtifactStore::new(
            ConversationId::new("conv_fb777980-3e94-78c5-879a-296623a08f02"),
            &root,
        )
        .unwrap();
        let active = ExecutionCancellation::detached(
            CancellationSignal::new(),
            CancellationReason::UserRequested,
        );
        let signal = CancellationSignal::new();
        let cancelled =
            ExecutionCancellation::detached(signal.clone(), CancellationReason::UserRequested);
        let digest = format!("{:x}", Sha256::digest(b"abc"));
        let publication = Publication::start(&store)
            .await
            .unwrap()
            .append(b"abc".to_vec())
            .await
            .unwrap();
        let id = publication.id.clone();
        signal.cancel();
        assert_eq!(
            publication
                .finish(3, digest.clone(), &cancelled)
                .unwrap_err()
                .kind(),
            io::ErrorKind::Interrupted
        );
        assert!(ArtifactStore::open_archive_reader(&root, &id).is_err());

        let publication = Publication::start(&store)
            .await
            .unwrap()
            .append(b"abd".to_vec())
            .await
            .unwrap();
        assert!(publication.finish(3, digest.clone(), &active).is_err());
        let publication = Publication::start(&store)
            .await
            .unwrap()
            .append(b"abc".to_vec())
            .await
            .unwrap();
        assert!(publication.finish(4, digest.clone(), &active).is_err());

        // Lose the destination before the durability barrier. Neither a failed
        // publication nor an unavailable store can yield a successful reference.
        let publication = Publication::start(&store)
            .await
            .unwrap()
            .append(b"abc".to_vec())
            .await
            .unwrap();
        std::fs::rename(&root, directory.path().join("offline")).unwrap();
        assert!(publication.finish(3, digest, &active).is_err());
        assert!(Publication::start(&store).await.is_err());
    }
}
