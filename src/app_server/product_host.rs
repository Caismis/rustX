//! Private Product Host file-read seam. Never an ordinary App Server Method.
//! Transport authentication creates the read authority; JSON cannot create it.
use super::{
    delivery_access,
    host::AppServerHost,
    protocol::{
        AttachmentTarget, ErrorData, Failure, JsonRpcVersion, RequestId, Response, RpcError,
    },
    rpc_error::{client_error, domain, host_error, manager_error},
};
use crate::tools::session_files::SessionFileReadFailure as FileFailure;
use crate::tools::session_files::preview::{PreviewRead, ReadOptions};
use serde::{Deserialize, Serialize};
use std::{io, path::PathBuf, time::Duration};
use tokio_util::sync::CancellationToken;

pub(crate) mod workspace_picker;

pub(crate) const PATH: &str = "/product-host/file-read";
pub(crate) const SUBPROTOCOL: &str = "rustx.product-host.file-read.v5";
pub(crate) const OBSERVE_PATH: &str = "/product-host/file-observe";
pub(crate) const OBSERVE_SUBPROTOCOL: &str = "rustx.product-host.file-observe.v1";
/// A complete file can be much larger than an ordinary RPC record.
const FILE_WRITE_TIMEOUT: Duration = Duration::from_secs(60);

#[cfg(test)]
#[derive(Debug)]
pub(crate) struct ReadProbe {
    /// Delivery operation registered, before native admission.
    pub before_admission: Pause,
    /// Admitted and holding a permit, before the descriptor walk opens anything.
    pub before_open: std::sync::Arc<crate::runtime::conversation_runtime::Gate>,
    pub before_bytes: std::sync::Arc<crate::runtime::conversation_runtime::Gate>,
    pub completed: tokio::sync::watch::Sender<Option<bool>>,
    pub retirement_waiting: tokio::sync::watch::Sender<bool>,
    /// A `delivery/cancel` found its request's publication in progress and waited.
    pub cancel_waited: tokio::sync::watch::Sender<bool>,
    /// A credential rotation found its slot held by an authentication and waited.
    pub credential_waited: tokio::sync::watch::Sender<bool>,
    /// Inside an authentication, holding its credential slot.
    pub authenticating: std::sync::Arc<crate::runtime::conversation_runtime::Gate>,
    pub authority: std::sync::Mutex<Option<CancellationToken>>,
}
#[cfg(test)]
impl Default for ReadProbe {
    fn default() -> Self {
        Self {
            before_admission: Pause::default(),
            before_open: std::sync::Arc::default(),
            before_bytes: std::sync::Arc::default(),
            completed: tokio::sync::watch::channel(None).0,
            retirement_waiting: tokio::sync::watch::channel(false).0,
            cancel_waited: tokio::sync::watch::channel(false).0,
            credential_waited: tokio::sync::watch::channel(false).0,
            authenticating: std::sync::Arc::default(),
            authority: std::sync::Mutex::default(),
        }
    }
}

/// A one-shot async test boundary. Unarmed, it never waits.
#[cfg(test)]
#[derive(Debug)]
pub(crate) struct Pause {
    armed: std::sync::atomic::AtomicBool,
    entered: tokio::sync::watch::Sender<bool>,
    proceed: tokio::sync::watch::Sender<bool>,
}
#[cfg(test)]
impl Default for Pause {
    fn default() -> Self {
        Self {
            armed: std::sync::atomic::AtomicBool::new(false),
            entered: tokio::sync::watch::channel(false).0,
            proceed: tokio::sync::watch::channel(false).0,
        }
    }
}
#[cfg(test)]
impl Pause {
    /// The next [`Pause::enter`] parks until [`Pause::release`].
    pub(crate) fn arm(&self) {
        self.entered.send_replace(false);
        self.proceed.send_replace(false);
        self.armed.store(true, std::sync::atomic::Ordering::SeqCst);
    }
    pub(crate) async fn enter(&self) {
        if !self.armed.swap(false, std::sync::atomic::Ordering::SeqCst) {
            return;
        }
        let mut proceed = self.proceed.subscribe();
        self.entered.send_replace(true);
        let _ = proceed.wait_for(|proceed| *proceed).await;
    }
    pub(crate) async fn wait_entered(&self) {
        let _ = self.entered.subscribe().wait_for(|entered| *entered).await;
    }
    pub(crate) fn release(&self) {
        self.proceed.send_replace(true);
    }
}

pub(crate) struct Authority {
    credential: super::transport::websocket::Credential,
    revoked: CancellationToken,
}
impl std::fmt::Debug for Authority {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("ProductHostAuthority")
    }
}
impl Authority {
    pub(crate) fn new(credential: super::transport::websocket::Credential) -> Self {
        Self {
            credential,
            revoked: CancellationToken::new(),
        }
    }
    pub(crate) fn authenticate(&self, offered: &[&str]) -> Option<CancellationToken> {
        ((offered.contains(&SUBPROTOCOL)
            || offered.contains(&OBSERVE_SUBPROTOCOL)
            || offered.contains(&workspace_picker::SUBPROTOCOL))
            && self.credential.offered(offered, "rustx-product-host.")
            && !self.revoked.is_cancelled())
        .then(|| self.revoked.child_token())
    }
}
impl Drop for Authority {
    fn drop(&mut self) {
        self.revoked.cancel();
    }
}

/// Native authority/ownership observation uses the existing private credential.
/// It grants no path access and holds no read permit while idle. Filesystem
/// hints remain the shared-filesystem Host's responsibility; every subsequent
/// probe reenters the descriptor-authorized one-read seam.
#[allow(clippy::too_many_lines)]
pub(crate) async fn serve_observation<S>(
    socket: tokio_tungstenite::WebSocketStream<S>,
    host: AppServerHost,
    authorization: CancellationToken,
    shutdown: CancellationToken,
) -> io::Result<()>
where
    S: tokio::io::AsyncRead + tokio::io::AsyncWrite + Unpin + Send,
{
    use tokio_tungstenite::tungstenite::Message;
    let _retire = authorization.clone().drop_guard();
    let socket = super::transport::websocket::Socket::new(socket);
    let _slot = host
        .file_observers()
        .try_acquire_owned()
        .map_err(io::Error::other)?;
    let request = tokio::select! {
        () = shutdown.cancelled() => return Ok(()),
        () = authorization.cancelled() => return Ok(()),
        request = tokio::time::timeout(super::transport::websocket::HANDSHAKE_TIMEOUT, socket.next()) => request.map_err(io::Error::other)?,
    };
    let Some(Ok(Message::Text(text))) = request else {
        return Err(io::Error::other("expected Product Host observation"));
    };
    let mut request: FileRead = serde_json::from_str(&text)
        .map_err(|_| io::Error::other("invalid Product Host observation"))?;
    let ReadSource::SessionFile { agent_id, .. } = &request.source else {
        return Err(io::Error::other("only committed files are observed"));
    };
    let child = agent_id.is_some();
    let target = request.target.clone();
    request.read = ReadOptions::Bytes {
        max_bytes: crate::tools::session_files::preview::FILE_BYTES,
        range: Some(crate::tools::session_files::preview::ByteRange {
            offset: 0,
            length: 1,
        }),
    };
    let sessions = host.manager().session_controller();
    let invalidations = sessions.summary_invalidations();
    let mut ownership = invalidations.changes();
    let mut delivered = invalidations.frontier();
    let mut revocations = host.revocations().changes();
    let read = read(host.clone(), request, authorization.clone());
    tokio::pin!(read);
    let result = tokio::select! {
        biased;
        () = shutdown.cancelled() => None,
        () = authorization.cancelled() => None,
        _ = socket.next() => None,
        result = &mut read => Some(result),
    };
    let Some((result, publication)) = result else {
        host.revocations().revoke(|| authorization.cancel());
        let _ = read.await;
        return tokio::time::timeout(super::transport::WRITE_TIMEOUT, socket.close())
            .await
            .map_err(io::Error::other)?;
    };
    let failed = async |error: RpcError| {
        let response = serde_json::json!({"jsonrpc":"2.0", "id":0, "error":error});
        let metadata = super::transport::serialize_record(&response)?;
        tokio::time::timeout(
            super::transport::WRITE_TIMEOUT,
            socket.send_file(Message::Text(metadata.into()), publication.as_ref(), false),
        )
        .await
        .map_err(io::Error::other)??;
        tokio::time::timeout(super::transport::WRITE_TIMEOUT, socket.close())
            .await
            .map_err(io::Error::other)?
    };
    let result = match result {
        Ok(result) => result,
        Err(error) => return failed(error).await,
    };
    let file = result
        .file
        .ok_or_else(|| io::Error::other("missing observed delivery"))?;
    let conversation = if child {
        &target.conversation_id
    } else {
        &file.scope.conversation_id
    };
    let source = sessions.catalog.lock().await.file_source(conversation);
    let Ok((source, _)) = source else {
        return failed(domain(ErrorData::SessionFileRead {
            reason: FileFailure::Unavailable,
        }))
        .await;
    };
    let response = serde_json::json!({"jsonrpc":"2.0", "id":0, "result":{"file":file,"version":result.content.version}});
    let metadata = super::transport::serialize_record(&response)?;
    let accepted = tokio::time::timeout(
        super::transport::WRITE_TIMEOUT,
        socket.send_file(Message::Text(metadata.into()), publication.as_ref(), true),
    )
    .await
    .map_err(io::Error::other)??;
    if !accepted {
        return tokio::time::timeout(super::transport::WRITE_TIMEOUT, socket.close())
            .await
            .map_err(io::Error::other)?;
    }
    loop {
        let mut changed = false;
        tokio::select! {
            biased;
            () = shutdown.cancelled() => break,
            () = authorization.cancelled() => break,
            _ = socket.next() => break,
            result = revocations.changed() => {
                if result.is_err() || host.file_route(&target).is_none() { break; }
            }
            result = ownership.changed() => {
                if result.is_err() { break; }
                while let Some((sequence, session, _)) = invalidations.next_ownership_after(delivered) {
                    delivered = sequence;
                    changed |= session == source || session == target.session_id;
                }
            }
        }
        if changed {
            tokio::time::timeout(
                super::transport::WRITE_TIMEOUT,
                socket.send_file(Message::Text("{\"kind\":\"changed\"}".into()), None, false),
            )
            .await
            .map_err(io::Error::other)??;
        }
    }
    host.revocations().revoke(|| authorization.cancel());
    tokio::time::timeout(super::transport::WRITE_TIMEOUT, socket.close())
        .await
        .map_err(io::Error::other)?
}

/// One authenticated host-only socket owns one read. Disconnect, authority
/// replacement and process shutdown synchronously cancel its publication fence.
/// A close acknowledgement is emitted only after its admitted read retires.
///
/// The response is published like an ordinary-lane delivery response: its
/// [`delivery_access::Publication`] decides at tungstenite's acceptance of the
/// frame, against the same revocation order.
pub(crate) async fn serve<S>(
    socket: tokio_tungstenite::WebSocketStream<S>,
    host: AppServerHost,
    authorization: CancellationToken,
    shutdown: CancellationToken,
) -> io::Result<()>
where
    S: tokio::io::AsyncRead + tokio::io::AsyncWrite + Unpin + Send,
{
    use tokio_tungstenite::tungstenite::Message;
    let _retire = authorization.clone().drop_guard();
    let socket = super::transport::websocket::Socket::new(socket);
    let request = tokio::select! {
        () = shutdown.cancelled() => return Ok(()),
        () = authorization.cancelled() => return Ok(()),
        request = tokio::time::timeout(super::transport::websocket::HANDSHAKE_TIMEOUT, socket.next()) => request.map_err(io::Error::other)?,
    };
    let Some(Ok(Message::Text(text))) = request else {
        return Err(io::Error::other("expected Product Host read"));
    };
    let value: serde_json::Value =
        serde_json::from_str(&text).map_err(|_| io::Error::other("invalid Product Host read"))?;
    if value.get("operation").and_then(serde_json::Value::as_str) == Some("open") {
        let open: PreviewOpen = serde_json::from_value(value).map_err(io::Error::other)?;
        return serve_preview(socket, host, authorization, shutdown, open.request).await;
    }
    let request: FileRead =
        serde_json::from_value(value).map_err(|_| io::Error::other("invalid Product Host read"))?;
    let read = read(host.clone(), request, authorization.clone());
    tokio::pin!(read);
    let result = tokio::select! {
        biased;
        () = shutdown.cancelled() => None,
        () = authorization.cancelled() => None,
        _ = socket.next() => None, // close, EOF, error or a second payload revokes this single operation
        result = &mut read => Some(result),
    };
    let Some((result, publication)) = result else {
        host.revocations().revoke(|| authorization.cancel());
        // Admission owns a detached native operation and possibly a blocking
        // descriptor read. Dropping its receiver cannot release that permit.
        // Do not poll the socket (and flush an automatic close reply) until the
        // exact operation has retired, even after its publication is revoked.
        let _ = std::future::poll_fn(|cx| {
            let result = std::future::Future::poll(read.as_mut(), cx);
            #[cfg(test)]
            if result.is_pending() {
                host.file_read_probe().retirement_waiting.send_replace(true);
            }
            result
        })
        .await;
        return tokio::time::timeout(super::transport::WRITE_TIMEOUT, socket.close())
            .await
            .map_err(io::Error::other)?;
    };
    let (response, bytes, success) = match result {
        Ok(mut result) => {
            let data = std::mem::take(&mut result.content.data);
            let mut value = serde_json::to_value(result).map_err(io::Error::other)?;
            value["length"] = serde_json::json!(data.len());
            (
                serde_json::json!({"jsonrpc":"2.0", "id":0, "result":value}),
                Some(data),
                true,
            )
        }
        Err(error) => (
            serde_json::to_value(Response::Failure(Failure {
                jsonrpc: JsonRpcVersion::V2,
                id: Some(RequestId::Integer(0)),
                error,
            }))
            .map_err(io::Error::other)?,
            None,
            false,
        ),
    };
    let metadata = super::transport::serialize_record(&response)?;
    let send = async {
        let original = socket
            .send_file(
                Message::Text(metadata.into()),
                publication.as_ref(),
                success,
            )
            .await?;
        if original && let Some(bytes) = bytes {
            socket
                .send_file(Message::Binary(bytes.into()), publication.as_ref(), true)
                .await?;
        }
        Ok::<_, io::Error>(())
    };
    tokio::select! {
        biased;
        () = shutdown.cancelled() => (),
        () = authorization.cancelled() => (),
        result = tokio::time::timeout(FILE_WRITE_TIMEOUT, send) => {
            result.map_err(io::Error::other)??;
        },
    }
    // A read already retired before cancellation can acknowledge the same clean
    // close, without turning a known settlement into a transport-loss outcome.
    tokio::time::timeout(super::transport::WRITE_TIMEOUT, socket.close())
        .await
        .map_err(io::Error::other)?
}

/// Internal one-operation payload, accepted only after host-only authentication.
/// No credential is carried in JSON, URLs, history or ordinary protocol logs.
#[derive(Clone, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(remote = "Self", deny_unknown_fields)]
pub(crate) struct FileRead {
    pub target: AttachmentTarget,
    pub source: ReadSource,
    pub roots: Vec<PathBuf>,
    pub read: ReadOptions,
}

#[derive(Serialize)]
struct FileResult {
    #[serde(rename = "type")]
    kind: &'static str,
    #[serde(skip_serializing_if = "Option::is_none")]
    file: Option<crate::tools::session_files::SessionFileReference>,
    #[serde(flatten)]
    content: PreviewRead,
}
#[derive(Clone, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub(crate) enum ReadSource {
    SessionFile {
        #[serde(skip_serializing_if = "Option::is_none")]
        agent_id: Option<crate::runtime::identity::AgentId>,
        locator: crate::observation::content::CanonicalContentLocator,
        #[schemars(range(max = 9_007_199_254_740_991_u64))]
        delivery_index: usize,
    },
    Artifact {
        #[serde(skip_serializing_if = "Option::is_none")]
        agent_id: Option<crate::runtime::identity::AgentId>,
        artifact_id: crate::runtime::ArtifactId,
    },
}
/// The read and, once its route is found, the publication that decides its
/// response.
async fn read(
    host: AppServerHost,
    request: FileRead,
    authorization: CancellationToken,
) -> (
    Result<FileResult, RpcError>,
    Option<delivery_access::Publication>,
) {
    if let Err(error) = delivery_access::check_rpc(&authorization) {
        return (Err(error), None);
    }
    let Some(route) = host.file_route(&request.target) else {
        return (Err(domain(ErrorData::StaleAttachment)), None);
    };
    // A socket's one operation: its own table, under the fixed id 0.
    let publication = std::sync::Arc::new(delivery_access::Operations::default())
        .register(
            &RequestId::Integer(0),
            &authorization,
            route.clone(),
            host.revocations().clone(),
            #[cfg(test)]
            host.file_read_probe(),
        )
        .expect("a fresh table has no operation");
    let token = publication.token();
    let FileRead {
        source,
        roots,
        read,
        ..
    } = request;
    let result = match source {
        ReadSource::SessionFile {
            agent_id,
            locator,
            delivery_index,
        } => delivery_access::request_data(
            host,
            route,
            locator,
            delivery_index,
            delivery_access::Roots::Registered(roots),
            delivery_access::Access::Preview {
                agent_id,
                options: read,
            },
            token,
        )
        .await
        .and_then(|result| match result.content {
            delivery_access::Resolved::Preview(content) => Ok(FileResult {
                kind: "session_file_bytes",
                file: Some(result.file),
                content,
            }),
            _ => Err(domain(ErrorData::InvalidParams)),
        }),
        ReadSource::Artifact {
            artifact_id,
            agent_id,
        } => artifact(host, route, artifact_id, agent_id, read, token).await,
    };
    (result, Some(publication))
}

async fn artifact(
    host: AppServerHost,
    route: std::sync::Arc<super::connection::Route>,
    artifact_id: crate::runtime::ArtifactId,
    agent_id: Option<crate::runtime::identity::AgentId>,
    read: ReadOptions,
    authorization: CancellationToken,
) -> Result<FileResult, RpcError> {
    let client = route.client.clone();
    let owner = host.clone();
    let receiver = host
        .admit_request(super::RequestLane::Ordinary, |request_owner| {
            client.start_operation(move |_| {
                let authority = route.attachment.read_authority();
                async move {
                    let _request = request_owner;
                    let authority = authority.map_err(client_error)?;
                    delivery_access::check_rpc(&authorization)?;
                    let permit = owner.file_reads().try_acquire_owned().map_err(|_| {
                        domain(ErrorData::SessionFileRead {
                            reason: FileFailure::Capacity,
                        })
                    })?;
                    let ReadOptions::Bytes { max_bytes, range } = read else {
                        return Err(domain(ErrorData::InvalidParams));
                    };
                    let checks = authorization.clone();
                    let content = tokio::task::spawn_blocking(move || {
                        let _permit = permit;
                        let file = match agent_id {
                            Some(id) => authority.agent_artifact_read(&id, &artifact_id),
                            None => authority.artifact_read(&artifact_id),
                        }
                        .map_err(client_error)?;
                        let version = file.version();
                        let bytes = file.len;
                        let capacity =
                            max_bytes.min(crate::tools::session_files::preview::OFFICE_BYTES);
                        let (offset, data) = if let Some(range) = range {
                            use crate::tools::session_files::preview::PAGE_BYTES;
                            use rustx_durable::artifacts::seal::CHUNK;
                            if !(1..=capacity.min(PAGE_BYTES)).contains(&range.length)
                                || range.offset > bytes
                            {
                                return Err(domain(ErrorData::InvalidParams));
                            }
                            let mut data = Vec::with_capacity(range.length);
                            while data.len() < range.length {
                                let offset = range.offset + data.len() as u64;
                                if offset == bytes {
                                    break;
                                }
                                if checks.is_cancelled() {
                                    return Err(domain(ErrorData::OperationFailed));
                                }
                                let chunk = file
                                    .read_range(offset, (range.length - data.len()).min(CHUNK))
                                    .map_err(|_| domain(ErrorData::OperationFailed))?;
                                data.extend_from_slice(&chunk);
                            }
                            (range.offset, data)
                        } else {
                            if bytes > capacity as u64 {
                                return Err(domain(ErrorData::SessionFileRead {
                                    reason: FileFailure::TooLarge,
                                }));
                            }
                            let mut data = Vec::new();
                            file.stream_verified(|chunk| {
                                if checks.is_cancelled() {
                                    return Err(io::Error::other("artifact preview cancelled"));
                                }
                                data.extend_from_slice(chunk);
                                Ok(())
                            })
                            .map_err(|_| domain(ErrorData::OperationFailed))?;
                            (0, data)
                        };
                        Ok(PreviewRead {
                            version,
                            bytes,
                            offset,
                            eof: offset + data.len() as u64 == bytes,
                            lines: None,
                            data,
                        })
                    })
                    .await
                    .map_err(|_| domain(ErrorData::OperationFailed))??;
                    route.attachment.read_authority().map_err(client_error)?;
                    delivery_access::check_rpc(&authorization)?;
                    Ok(FileResult {
                        kind: "artifact_bytes",
                        file: None,
                        content,
                    })
                }
            })
        })
        .map_err(host_error)?
        .map_err(manager_error)?;
    receiver
        .await
        .map_err(|_| domain(ErrorData::OperationFailed))?
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct PreviewOpen {
    #[serde(rename = "operation")]
    _operation: PreviewOpenKind,
    request: FileRead,
}
#[derive(Deserialize)]
#[serde(rename_all = "snake_case")]
enum PreviewOpenKind {
    Open,
}
#[derive(Deserialize)]
#[serde(tag = "operation", rename_all = "snake_case", deny_unknown_fields)]
enum PreviewCommand {
    Read {
        identity: String,
        id: u32,
        range: crate::tools::session_files::preview::ByteRange,
    },
    Close {
        identity: String,
    },
}

/// A bounded idle source owner multiplexes two physical page requests. Each
/// request still owns the existing descriptor-authorized read/publication fence.
#[allow(clippy::too_many_lines)]
async fn serve_preview<S>(
    socket: super::transport::websocket::Socket<S>,
    host: AppServerHost,
    authorization: CancellationToken,
    shutdown: CancellationToken,
    mut request: FileRead,
) -> io::Result<()>
where
    S: tokio::io::AsyncRead + tokio::io::AsyncWrite + Unpin + Send,
{
    use tokio_tungstenite::tungstenite::Message;
    let Ok(_owner) = host.file_previews().try_acquire_owned() else {
        let metadata = super::transport::serialize_record(&serde_json::json!({
            "jsonrpc":"2.0", "id":0, "error":domain(ErrorData::SessionFileRead { reason: FileFailure::Capacity })
        }))?;
        tokio::time::timeout(
            super::transport::WRITE_TIMEOUT,
            socket.send_file(Message::Text(metadata.into()), None, false),
        )
        .await
        .map_err(io::Error::other)??;
        return tokio::time::timeout(super::transport::WRITE_TIMEOUT, socket.close())
            .await
            .map_err(io::Error::other)?;
    };
    if !matches!(request.source, ReadSource::SessionFile { .. }) {
        return Err(io::Error::other(
            "only committed files have preview operations",
        ));
    }
    request.read = ReadOptions::Bytes {
        max_bytes: crate::tools::session_files::preview::FILE_BYTES,
        range: Some(crate::tools::session_files::preview::ByteRange {
            offset: 0,
            length: 1,
        }),
    };
    let expires = tokio::time::Instant::now() + FILE_WRITE_TIMEOUT;
    let deadline = tokio::time::sleep_until(expires);
    tokio::pin!(deadline);
    let identity = uuid::Uuid::new_v4().to_string();
    let mut bound: Option<(
        Option<crate::tools::session_files::SessionFileReference>,
        String,
        u64,
    )> = None;
    let mut tasks = tokio::task::JoinSet::new();
    let mut ids = std::collections::HashSet::new();
    let mut closing = false;
    let mut final_probe = false;
    let spawn = |tasks: &mut tokio::task::JoinSet<_>, id, request: FileRead| {
        let host = host.clone();
        let authorization = authorization.clone();
        tasks.spawn(async move { (id, read(host, request, authorization).await) });
    };
    spawn(&mut tasks, 0, request.clone());
    let result = async {
        loop {
            if closing && tasks.is_empty() && !final_probe {
                final_probe = true;
                spawn(&mut tasks, 0, request.clone());
            }
            tokio::select! {
                biased;
                () = shutdown.cancelled() => break,
                () = &mut deadline => break,
                () = authorization.cancelled() => break,
                incoming = socket.next() => {
                    if closing { break; }
                    let Some(Ok(Message::Text(text))) = incoming else { break; };
                    let command: PreviewCommand = serde_json::from_str(&text).map_err(io::Error::other)?;
                    match command {
                        PreviewCommand::Read { identity: selected, id, range } => {
                            if bound.is_none() || selected != identity || id == 0 || tasks.len() >= 2 || !ids.insert(id) {
                                return Err(io::Error::other("invalid preview request"));
                            }
                            let mut page = request.clone();
                            page.read = ReadOptions::Bytes { max_bytes: crate::tools::session_files::preview::FILE_BYTES, range: Some(range) };
                            spawn(&mut tasks, id, page);
                        }
                        PreviewCommand::Close { identity: selected } => {
                            if bound.is_none() || selected != identity { return Err(io::Error::other("invalid preview identity")); }
                            closing = true;
                        }
                    }
                }
                completed = tasks.join_next(), if !tasks.is_empty() => {
                    let (id, (result, publication)) = completed.ok_or_else(|| io::Error::other("missing preview task"))?.map_err(io::Error::other)?;
                    ids.remove(&id);
                    let result = result.and_then(|result| {
                        if let Some((file, version, bytes)) = &bound
                            && (file != &result.file || version != &result.content.version || *bytes != result.content.bytes) {
                            return Err(domain(ErrorData::SessionFileRead { reason: FileFailure::Replaced }));
                        }
                        Ok(result)
                    });
                    let response = match result {
                        Err(error) => {
                            let metadata = super::transport::serialize_record(&serde_json::json!({"jsonrpc":"2.0","id":id,"error":error}))?;
                            send_preview_frame(&socket, Message::Text(metadata.into()), publication.as_ref(), false, expires, &authorization, &shutdown).await?;
                            break;
                        }
                        Ok(mut value) => {
                            if bound.is_none() {
                                bound = Some((value.file.clone(), value.content.version.clone(), value.content.bytes));
                                serde_json::json!({"jsonrpc":"2.0","id":0,"result":{"identity":identity,"version":value.content.version,"bytes":value.content.bytes,"file":value.file}})
                            } else if final_probe {
                                serde_json::json!({"jsonrpc":"2.0","id":0,"result":{"closed":true}})
                            } else {
                                let bytes = std::mem::take(&mut value.content.data);
                                let mut value = serde_json::to_value(value).map_err(io::Error::other)?;
                                value["length"] = serde_json::json!(bytes.len());
                                let metadata = super::transport::serialize_record(&serde_json::json!({"jsonrpc":"2.0","id":id,"result":value}))?;
                                if !send_preview_frame(&socket, Message::Text(metadata.into()), publication.as_ref(), true, expires, &authorization, &shutdown).await? {
                                    break;
                                }
                                if !send_preview_frame(&socket, Message::Binary(bytes.into()), publication.as_ref(), true, expires, &authorization, &shutdown).await? {
                                    break;
                                }
                                continue;
                            }
                        }
                    };
                    let metadata = super::transport::serialize_record(&response)?;
                    if !send_preview_frame(&socket, Message::Text(metadata.into()), publication.as_ref(), true, expires, &authorization, &shutdown).await? {
                        break;
                    }
                    if final_probe { break; }
                }
            }
        }
        Ok(())
    }.await;
    host.revocations().revoke(|| authorization.cancel());
    // Never acknowledge cancellation while a detached descriptor read survives.
    while tasks.join_next().await.is_some() {}
    tokio::time::timeout(super::transport::WRITE_TIMEOUT, socket.close())
        .await
        .map_err(io::Error::other)??;
    result
}

async fn send_preview_frame<S>(
    socket: &super::transport::websocket::Socket<S>,
    message: tokio_tungstenite::tungstenite::Message,
    publication: Option<&delivery_access::Publication>,
    success: bool,
    expires: tokio::time::Instant,
    authorization: &CancellationToken,
    shutdown: &CancellationToken,
) -> io::Result<bool>
where
    S: tokio::io::AsyncRead + tokio::io::AsyncWrite + Unpin,
{
    tokio::select! {
        biased;
        () = shutdown.cancelled() => Ok(false),
        () = authorization.cancelled() => Ok(false),
        result = tokio::time::timeout_at(expires, socket.send_file(message, publication, success)) => result.map_err(io::Error::other)?,
    }
}
