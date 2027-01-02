use super::{
    Arc, DataCapacity, EntryKind, ExecutionCancellation, FileStamp, Instant,
    LocalExecutionEndpoint, PAGE_REQUEST_TIMEOUT, Path, SessionExecutionScope,
    cancelled_before_dispatch, client_file_path, io,
};
use crate::runtime::identity::ArtifactId;
use std::io::Write as _;
use {
    crate::tools::{ArtifactStore, ArtifactWriter},
    rustx_transcript::tools::session_files::SessionFileScope,
};

impl LocalExecutionEndpoint {
    pub(crate) async fn delivery_scope(
        self: &Arc<Self>,
        artifacts: &ArtifactStore,
        cancellation: &ExecutionCancellation,
    ) -> io::Result<SessionFileScope> {
        let root = SessionExecutionScope::dispatch_data_on(
            self.clone(),
            cancellation,
            DataCapacity::WaitForSlot,
            Instant::now() + PAGE_REQUEST_TIMEOUT,
            |endpoint, data, _writer, deadline, signal| {
                endpoint.with_connection_until(Some(data), true, deadline, |connection| {
                    signal
                        .with_active(|| ())
                        .ok_or_else(cancelled_before_dispatch)?;
                    connection.entry_metadata_until(Path::new(""), deadline)
                })
            },
        )
        .await?;
        let Some((device, inode)) = root.stamp.identity.split_once(':') else {
            return Err(io::Error::other("invalid Client workspace identity"));
        };
        if root.kind != EntryKind::Directory
            || device.parse::<u64>().is_err()
            || inode.parse::<u64>().is_err()
        {
            return Err(io::Error::other("invalid Client workspace root"));
        }
        Ok(SessionFileScope {
            conversation_id: artifacts.conversation_id().clone(),
            device: device.into(),
            inode: inode.into(),
        })
    }
}

impl SessionExecutionScope {
    pub(crate) async fn snapshot_delivery(
        &self,
        path: &Path,
        artifacts: &ArtifactStore,
        cancellation: &ExecutionCancellation,
    ) -> io::Result<ArtifactId> {
        use rustx_execution_protocol::DeliverySource;
        let endpoint = self.endpoint()?;
        let source = match self.resolve_bash_output(path, cancellation).await? {
            Some(log) => DeliverySource::Bash {
                key: log.key_for(&endpoint)?,
                conversation: artifacts.conversation_id().as_str().to_owned(),
            },
            None => DeliverySource::File(client_file_path(endpoint.workspace(), path, false)?),
        };
        let mut previous: Option<(ArtifactId, ArtifactWriter, FileStamp, u64)> = None;
        loop {
            let source = source.clone();
            let store = artifacts.clone();
            let (id, writer, stamp, next) = SessionExecutionScope::dispatch_data_on(
                endpoint.clone(),
                cancellation,
                DataCapacity::WaitForSlot,
                Instant::now() + PAGE_REQUEST_TIMEOUT,
                move |endpoint, data, _writer, deadline, signal| {
                    let (offset, revision) = previous
                        .as_ref()
                        .map_or((0, None), |(_, _, stamp, offset)| {
                            (*offset, Some(stamp.revision.as_str()))
                        });
                    let page = endpoint.with_connection_until(
                        Some(data),
                        true,
                        deadline,
                        |connection| {
                            connection.read_delivery_range(
                                source,
                                offset,
                                revision,
                                deadline,
                                || {
                                    signal
                                        .with_active(|| ())
                                        .ok_or_else(cancelled_before_dispatch)
                                },
                            )
                        },
                    )?;
                    if signal.is_cancelled() {
                        return Err(cancelled_before_dispatch());
                    }
                    let (id, mut writer) = match previous {
                        Some((id, writer, stamp, _)) if stamp == page.metadata => (id, writer),
                        Some(_) => {
                            return Err(io::Error::other(
                                "delivery source changed during transfer",
                            ));
                        }
                        None => {
                            let id = store.create_artifact().map_err(io::Error::other)?;
                            let writer = store.open_writer(&id).map_err(io::Error::other)?;
                            (id, writer)
                        }
                    };
                    writer.write_all(&page.bytes)?;
                    Ok((id, writer, page.metadata, page.next_offset))
                },
            )
            .await?;
            if cancellation.is_cancelled() {
                return Err(cancelled_before_dispatch());
            }
            let Some(offset) = next else {
                tokio::task::spawn_blocking(move || writer.finish())
                    .await
                    .map_err(io::Error::other)?
                    .map_err(io::Error::other)?;
                return Ok(id);
            };
            previous = Some((id, writer, stamp, offset));
        }
    }
}
