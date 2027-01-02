use super::AppServerConnection;
use crate::app_server::protocol::{ErrorData, Method, MethodResult, RpcError};
use crate::app_server::rpc_error::domain;
use base64::Engine as _;
use rustx_execution_protocol::{ReadError, TreeMutation, TreeProgress};
use std::fmt::Write as _;

#[derive(Debug, thiserror::Error)]
#[error(
    "Tree outcome unknown. Last reported changes {changes}, bytes staged {bytes}. Verify the source and destination before retrying."
)]
struct PartialTree {
    changes: u64,
    bytes: u64,
    reason: Option<ReadError>,
}

type ExecutionEndpoint = crate::local_runtime::session_runtime_manager::LocalExecutionEndpoint;

pub(in crate::app_server) fn error(error: std::io::Error) -> RpcError {
    if let Some(partial) = error
        .get_ref()
        .and_then(|inner| inner.downcast_ref::<PartialTree>())
    {
        let mut rpc = domain(ErrorData::OutcomeUnknown);
        rpc.message = partial.to_string();
        if let Some(reason) = partial.reason {
            write!(rpc.message, " Client reported {reason:?}.").expect("writing to a String");
        }
        return rpc;
    }
    let kind = error.kind();
    if let Some(inner) = error.into_inner()
        && (inner.is::<rustx_execution_server::WriteOutcomeUnknown>()
            || inner.is::<rustx_execution_server::WatchOutcomeUnknown>())
    {
        return domain(ErrorData::OutcomeUnknown);
    }
    let data = match kind {
        std::io::ErrorKind::InvalidInput => ErrorData::InvalidParams,
        std::io::ErrorKind::PermissionDenied => ErrorData::EnvironmentUnauthorized,
        std::io::ErrorKind::NotFound => ErrorData::EnvironmentResourceNotFound,
        std::io::ErrorKind::AlreadyExists => ErrorData::EnvironmentCapacityOrConflict,
        _ => ErrorData::OperationFailed,
    };
    domain(data)
}
fn file_query_error(io: std::io::Error) -> RpcError {
    use std::io::ErrorKind;
    match io.kind() {
        ErrorKind::NotConnected | ErrorKind::BrokenPipe => domain(ErrorData::ExecutionUnavailable),
        ErrorKind::WouldBlock => domain(ErrorData::EnvironmentCapacityOrConflict),
        _ => error(io),
    }
}

fn tool_read_error(io: std::io::Error) -> RpcError {
    use std::io::ErrorKind;
    match io.kind() {
        ErrorKind::AlreadyExists => domain(ErrorData::SessionFileRead {
            reason: rustx_transcript::tools::session_files::SessionFileReadFailure::Replaced,
        }),
        ErrorKind::FileTooLarge => domain(ErrorData::SessionFileRead {
            reason: rustx_transcript::tools::session_files::SessionFileReadFailure::TooLarge,
        }),
        ErrorKind::Unsupported => domain(ErrorData::SessionFileRead {
            reason: rustx_transcript::tools::session_files::SessionFileReadFailure::Unavailable,
        }),
        ErrorKind::ResourceBusy => domain(ErrorData::EnvironmentCapacityOrConflict),
        _ => file_query_error(io),
    }
}

fn file_chunk(range: rustx_execution_server::RangeRead) -> MethodResult {
    MethodResult::FileChunk {
        chunk: rustx_confined_fs::FileChunk {
            data_base64: base64::engine::general_purpose::STANDARD.encode(range.bytes),
            offset: range.offset,
            next_offset: range.next_offset,
            metadata: rustx_confined_fs::FileMetadata {
                is_directory: false,
                is_file: true,
                is_symlink: false,
                mode: 0,
                size: range.metadata.size.get(),
                revision: range.metadata.revision,
                identity: range.metadata.identity,
                modified_at_ms: range.metadata.modified_at_ms,
            },
        },
    }
}

impl AppServerConnection {
    async fn execution_file_query(
        &self,
        session_id: crate::local_runtime::session::SessionId,
        owner: crate::app_server::host::ServerOperation,
        query: impl FnOnce(&ExecutionEndpoint) -> Result<MethodResult, RpcError> + Send + 'static,
    ) -> Result<MethodResult, RpcError> {
        let manager = self.host.manager().clone();
        let closed = self.service_events.closed.clone();
        tokio::task::spawn_blocking(move || {
            let _owner = owner;
            if closed.is_cancelled() {
                return Err(domain(ErrorData::ConnectionClosed));
            }
            let endpoint = manager
                .execution_endpoint(&session_id)
                .map_err(|_| domain(ErrorData::ExecutionUnavailable))?;
            let lifetime = endpoint.workspace_lifetime();
            let authorized = || !lifetime.is_cancelled();
            if !authorized() {
                return Err(domain(ErrorData::EnvironmentUnauthorized));
            }
            let result = query(&endpoint)?;
            if !authorized() {
                return Err(domain(ErrorData::EnvironmentUnauthorized));
            }
            if closed.is_cancelled() {
                return Err(domain(ErrorData::ConnectionClosed));
            }
            Ok(result)
        })
        .await
        .map_err(|_| domain(ErrorData::OutcomeUnknown))?
    }

    #[allow(clippy::too_many_lines)]
    pub(super) async fn environment(
        &self,
        method: Method,
        owner: crate::app_server::host::ServerOperation,
    ) -> Result<MethodResult, RpcError> {
        match method {
            Method::CommandExec(params) => {
                let received = self.commands.start(
                    &params,
                    self.host.manager(),
                    self.service_events.clone(),
                    owner,
                )?;
                received
                    .await
                    .map_err(|_| domain(ErrorData::OutcomeUnknown))?
                    .map(|result| MethodResult::CommandExec { result })
            }
            Method::CommandWrite(params) => {
                self.commands.write(params).await?;
                Ok(MethodResult::EnvironmentAccepted {})
            }
            Method::CommandResize { process_id, size } => {
                self.commands.resize(&process_id, size).await?;
                Ok(MethodResult::EnvironmentAccepted {})
            }
            Method::CommandTerminate { process_id } => {
                self.commands.terminate(&process_id)?;
                Ok(MethodResult::EnvironmentAccepted {})
            }
            Method::FsWatch {
                session_id,
                watch_id,
                path,
            } => {
                let manager = self.host.manager();
                let endpoint = manager
                    .execution_endpoint(&session_id)
                    .map_err(|_| domain(ErrorData::ExecutionUnavailable))?;
                let root_grant = endpoint.workspace_lifetime();
                if root_grant.is_cancelled() {
                    return Err(domain(ErrorData::EnvironmentUnauthorized));
                }
                self.watches
                    .watch(
                        watch_id,
                        super::super::filesystem::WatchSource {
                            endpoint,
                            root_grant,
                            path: path.into(),
                        },
                        self.service_events.clone(),
                        self.host.clone(),
                        owner,
                    )
                    .await?;
                Ok(MethodResult::EnvironmentAccepted {})
            }
            Method::FsUnwatch { watch_id } => {
                self.watches.unwatch(&watch_id).await?;
                Ok(MethodResult::EnvironmentAccepted {})
            }
            Method::FsReadFile {
                session_id,
                path,
                offset,
                max_bytes,
                expected_revision,
            } => {
                if !(1..=rustx_execution_protocol::MAX_RAW_CHUNK_BYTES).contains(&max_bytes) {
                    return Err(domain(ErrorData::InvalidParams));
                }
                let bounded =
                    u32::try_from(max_bytes).map_err(|_| domain(ErrorData::InvalidParams))?;
                self.execution_file_query(session_id, owner, move |endpoint| {
                    let range = endpoint
                        .read_range(
                            std::path::Path::new(&path),
                            offset,
                            bounded,
                            expected_revision.as_deref(),
                        )
                        .map_err(file_query_error)?;
                    Ok(file_chunk(range))
                })
                .await
            }
            Method::FsReadToolFile {
                target,
                agent_id,
                occurrence,
                child_sequence,
                path,
                office_pdf,
                offset,
                max_bytes,
                expected_revision,
            } => {
                let valid = if office_pdf {
                    max_bytes == rustx_execution_protocol::MAX_OFFICE_PREVIEW_CHUNK_BYTES
                        && (offset == 0 || expected_revision.is_some())
                } else {
                    (1..=rustx_execution_protocol::MAX_RAW_CHUNK_BYTES).contains(&max_bytes)
                };
                if !valid {
                    return Err(domain(ErrorData::InvalidParams));
                }
                let route = self.route(&target)?;
                let denied = || domain(ErrorData::EnvironmentUnauthorized);
                self.execution_file_query(target.session_id, owner, move |endpoint| {
                    let authority = route.attachment.read_authority().map_err(|_| denied())?;
                    let verified = authority
                        .tool_file_path(
                            agent_id.as_ref(),
                            &occurrence,
                            child_sequence,
                            endpoint.workspace(),
                            &path,
                        )
                        .ok_or_else(denied)?;
                    let range = if office_pdf {
                        endpoint.read_office_preview_range(
                            &verified,
                            offset,
                            expected_revision.as_deref(),
                        )
                    } else {
                        endpoint.read_tool_range(
                            &verified,
                            offset,
                            u32::try_from(max_bytes).map_err(|_| denied())?,
                            expected_revision.as_deref(),
                        )
                    }
                    .map_err(tool_read_error)?;
                    route.attachment.read_authority().map_err(|_| denied())?;
                    Ok(file_chunk(range))
                })
                .await
            }
            Method::FsGetMetadata { session_id, path } => {
                self.execution_file_query(session_id, owner, move |endpoint| {
                    endpoint
                        .entry_metadata(std::path::Path::new(&path))
                        .map(|metadata| MethodResult::FileMetadata { metadata })
                        .map_err(file_query_error)
                })
                .await
            }
            Method::FsReadDirectory {
                session_id,
                path,
                offset,
                limit,
                expected_revision,
            } => {
                if !(1..=rustx_execution_protocol::MAX_DIRECTORY_PAGE_ENTRIES).contains(&limit) {
                    return Err(domain(ErrorData::InvalidParams));
                }
                let (offset, limit) = (
                    u32::try_from(offset).map_err(|_| domain(ErrorData::InvalidParams))?,
                    u32::try_from(limit).map_err(|_| domain(ErrorData::InvalidParams))?,
                );
                self.execution_file_query(session_id, owner, move |endpoint| {
                    endpoint
                        .directory_page(
                            std::path::Path::new(&path),
                            offset,
                            limit,
                            expected_revision.as_deref(),
                        )
                        .map(|page| MethodResult::DirectoryPage { page })
                        .map_err(file_query_error)
                })
                .await
            }
            Method::FsWriteFile {
                session_id,
                path,
                data_base64,
                expected_revision,
            } => {
                if data_base64.len() > rustx_execution_protocol::MAX_RAW_CHUNK_BYTES.div_ceil(3) * 4
                {
                    return Err(domain(ErrorData::InvalidParams));
                }
                let bytes = base64::engine::general_purpose::STANDARD
                    .decode(data_base64)
                    .map_err(|_| domain(ErrorData::InvalidParams))?;
                if bytes.len() > rustx_execution_protocol::MAX_RAW_CHUNK_BYTES {
                    return Err(domain(ErrorData::InvalidParams));
                }
                self.execution_file_mutation(session_id, owner, move |endpoint, authorize| {
                    endpoint
                        .write_file(
                            std::path::Path::new(&path),
                            &bytes,
                            expected_revision.as_deref(),
                            |_| authorize(),
                        )
                        .map(|metadata| MethodResult::FileMetadata { metadata })
                })
                .await
            }
            Method::FsCreateDirectory {
                session_id,
                path,
                recursive,
            } => {
                self.execution_tree_mutation(
                    session_id,
                    owner,
                    TreeMutation::CreateDirectory {
                        path: path.into(),
                        recursive,
                    },
                )
                .await
            }
            Method::FsRemove {
                session_id,
                path,
                recursive,
                force,
            } => {
                self.execution_tree_mutation(
                    session_id,
                    owner,
                    TreeMutation::Remove {
                        path: path.into(),
                        recursive,
                        force,
                    },
                )
                .await
            }
            Method::FsMove {
                session_id,
                source_path,
                destination_path,
            } => {
                self.execution_tree_mutation(
                    session_id,
                    owner,
                    TreeMutation::Move {
                        source: source_path.into(),
                        destination: destination_path.into(),
                    },
                )
                .await
            }
            Method::FsCopy {
                session_id,
                source_path,
                destination_path,
                recursive,
            } => {
                self.execution_tree_mutation(
                    session_id,
                    owner,
                    TreeMutation::Copy {
                        source: source_path.into(),
                        destination: destination_path.into(),
                        recursive,
                    },
                )
                .await
            }
            _ => Err(domain(ErrorData::InvalidParams)),
        }
    }

    async fn execution_tree_mutation(
        &self,
        session_id: crate::local_runtime::session::SessionId,
        owner: crate::app_server::host::ServerOperation,
        mutation: TreeMutation,
    ) -> Result<MethodResult, RpcError> {
        self.execution_file_mutation(session_id, owner, move |endpoint, authorize| {
            let mut last = None;
            let result = endpoint.mutate_tree_observed(mutation, authorize, |progress, reason| {
                last = Some((progress, reason));
            });
            if let Err(error) = result {
                if let Some((
                    TreeProgress {
                        changes,
                        staged_bytes,
                        ..
                    },
                    reason,
                )) = last
                    && error.get_ref().is_some_and(|inner| {
                        inner.is::<rustx_execution_server::WriteOutcomeUnknown>()
                    })
                {
                    return Err(std::io::Error::other(PartialTree {
                        changes: changes.get(),
                        bytes: staged_bytes.get(),
                        reason,
                    }));
                }
                return Err(error);
            }
            Ok(MethodResult::EnvironmentAccepted {})
        })
        .await
    }

    async fn execution_file_mutation(
        &self,
        session_id: crate::local_runtime::session::SessionId,
        owner: crate::app_server::host::ServerOperation,
        dispatch: impl FnOnce(
            &ExecutionEndpoint,
            &dyn Fn() -> std::io::Result<()>,
        ) -> std::io::Result<MethodResult>
        + Send
        + 'static,
    ) -> Result<MethodResult, RpcError> {
        use std::io::{Error, ErrorKind};
        let manager = self.host.manager().clone();
        let closed = self.service_events.closed.clone();
        tokio::task::spawn_blocking(move || {
            let _owner = owner;
            if closed.is_cancelled() {
                return Err(domain(ErrorData::ConnectionClosed));
            }
            let endpoint = manager
                .execution_endpoint(&session_id)
                .map_err(|_| domain(ErrorData::ExecutionUnavailable))?;
            let authorize = || {
                if endpoint.workspace_lifetime().is_cancelled() {
                    return Err(Error::new(
                        ErrorKind::PermissionDenied,
                        "execution context retired",
                    ));
                }
                if closed.is_cancelled() {
                    return Err(Error::new(
                        ErrorKind::ConnectionAborted,
                        "connection closed",
                    ));
                }
                Ok(())
            };
            let map_error = |source: Error| match source.kind() {
                ErrorKind::NotConnected | ErrorKind::BrokenPipe => {
                    domain(ErrorData::ExecutionUnavailable)
                }
                ErrorKind::WouldBlock => domain(ErrorData::EnvironmentCapacityOrConflict),
                ErrorKind::ConnectionAborted => domain(ErrorData::ConnectionClosed),
                _ => error(source),
            };
            authorize().map_err(map_error)?;
            dispatch(&endpoint, &authorize).map_err(map_error)
        })
        .await
        .map_err(|_| domain(ErrorData::OutcomeUnknown))?
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::ErrorKind;

    #[test]
    fn external_read_conflicts_are_distinct_from_admission_pressure() {
        assert!(matches!(
            tool_read_error(ErrorKind::AlreadyExists.into()).data,
            Some(ErrorData::SessionFileRead {
                reason: rustx_transcript::tools::session_files::SessionFileReadFailure::Replaced
            })
        ));
        for kind in [ErrorKind::WouldBlock, ErrorKind::ResourceBusy] {
            assert!(matches!(
                tool_read_error(kind.into()).data,
                Some(ErrorData::EnvironmentCapacityOrConflict)
            ));
        }
        assert!(matches!(
            file_query_error(ErrorKind::AlreadyExists.into()).data,
            Some(ErrorData::EnvironmentCapacityOrConflict)
        ));
    }
}
