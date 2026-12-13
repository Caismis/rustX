//! The one native owner of committed `present` delivery access.
//!
//! Two transport-authenticated callers enter it: the private Product Host lane
//! (whose roots come from its current Workspace registrations) and a connection
//! with ordinary API eligibility (OS-trusted stdio or authenticated WebSocket).
//! Neither JSON fields, client names, coordinates nor paths create authority:
//! the caller passes a cancellation token minted by transport authentication.
//!
//! Each request is one [`Operation`] with one [`Publication`], from
//! registration to its single terminal decision:
//!
//! ```text
//! register (exact JSON-RPC id) -> native admission -> fences -> physical settlement
//!   -> response queued -> writer: [shared] decide + transport accepts -> wire
//! delivery/cancel (same connection, same id) -> Running => Cancelled, token cancelled
//! revocation (credential, connection, close, detach, drain) -> [exclusive] authority revoked
//! ```
//!
//! The publication linearization point is the transport's acceptance of the
//! response ([`Publication::poll_hand_off`]): the stdio pipe taking its first
//! bytes, or tungstenite taking its frame. The decision and that acceptance
//! run in one synchronous step that holds the operation's lock and the shared
//! side of the host's [`Revocations`], with no suspension between them, and
//! the request is settled only if the transport accepted. Every revocation of
//! delivery authority runs in the exclusive side. So a cancellation or
//! revocation that completes before the acceptance replaces the response with
//! its typed failure for the same id, one that overlaps it waits for it and is
//! ordered after it, and accepted bytes are never retracted.
use super::{
    connection::Route,
    host::AppServerHost,
    protocol::{ErrorData, MethodResult, RequestId, Response, RpcError},
    rpc_error::{client_error, domain, host_error, manager_error},
};
use crate::tools::session_files::SessionFileReadFailure as FileFailure;
use base64::Engine;
use std::{
    io,
    path::PathBuf,
    sync::{Arc, Mutex, RwLock},
    task::{Poll, ready},
};
use tokio_util::sync::CancellationToken;

/// Native authority over the exact physical root used by the descriptor walk.
pub(crate) enum Roots {
    /// Current Product Host registrations. Child reads require shared native ownership;
    /// a registered parent does not authorize an isolated Git Worktree.
    Registered(Vec<PathBuf>),
    /// The original Session mapping and its exact registry-owned child workspace.
    /// Delivery access is native-process authority; no external registration applies.
    OriginalMapping,
}

#[derive(Clone)]
pub(crate) enum Access {
    AgentBytes(crate::runtime::identity::AgentId),
    AgentLocation(crate::runtime::identity::AgentId),
    /// Whole snapshot bytes within the inline RPC budget.
    Bytes,
    /// The verified absolute path and leaf identity; no bytes.
    Location,
    /// Seal-verified reads for native previews and public byte ranges.
    Preview {
        agent_id: Option<crate::runtime::identity::AgentId>,
        options: crate::tools::session_files::preview::ReadOptions,
    },
}

pub(crate) fn check(authorization: &CancellationToken) -> io::Result<()> {
    if authorization.is_cancelled() {
        return Err(io::Error::new(
            io::ErrorKind::PermissionDenied,
            "delivery access revoked",
        ));
    }
    Ok(())
}
pub(crate) fn check_rpc(authorization: &CancellationToken) -> Result<(), RpcError> {
    check(authorization).map_err(|_| unauthorized())
}
pub(crate) fn unauthorized() -> RpcError {
    domain(ErrorData::SessionFileRead {
        reason: FileFailure::Unauthorized,
    })
}

/// A selected coordinate must be representable by the browser.
fn validate_index(index: usize) -> Result<(), RpcError> {
    let index = u64::try_from(index).map_err(|_| domain(ErrorData::InvalidParams))?;
    if index > crate::observation::content::CONTENT_SAFE_INTEGER_MAX {
        return Err(domain(ErrorData::InvalidParams));
    }
    Ok(())
}

/// Admit one access as a detached native operation on the exact attachment.
/// Dropping the caller's waiter never cancels it: physical settlement, not the
/// response, releases the native read permit.
pub(super) async fn request(
    host: AppServerHost,
    route: Arc<Route>,
    locator: crate::observation::content::CanonicalContentLocator,
    delivery_index: usize,
    roots: Roots,
    access: Access,
    authorization: CancellationToken,
) -> Result<MethodResult, RpcError> {
    if let Access::Preview { options, .. } = &access {
        let crate::tools::session_files::preview::ReadOptions::Bytes {
            range: Some(range), ..
        } = options
        else {
            return Err(domain(ErrorData::InvalidParams));
        };
        if !(1..=65_536).contains(&range.length)
            || range
                .offset
                .checked_add(range.length as u64)
                .is_none_or(|end| end > crate::observation::content::CONTENT_SAFE_INTEGER_MAX)
        {
            return Err(domain(ErrorData::InvalidParams));
        }
    }
    let result = request_data(
        host,
        route,
        locator,
        delivery_index,
        roots,
        access,
        authorization,
    )
    .await?;
    Ok(match result.content {
        Resolved::Bytes(bytes) => MethodResult::SessionFileBytes {
            file: result.file,
            data: base64::engine::general_purpose::STANDARD.encode(bytes),
        },
        Resolved::Location(location) => MethodResult::SessionFileLocation {
            file: result.file,
            path: location.path.into_os_string().into_string().map_err(|_| {
                domain(ErrorData::SessionFileRead {
                    reason: FileFailure::Unavailable,
                })
            })?,
            device: location.device.to_string(),
            inode: location.inode.to_string(),
        },
        Resolved::Preview(page) => {
            if page.bytes > crate::observation::content::CONTENT_SAFE_INTEGER_MAX
                || page.offset > page.bytes
            {
                return Err(domain(ErrorData::InvalidParams));
            }
            MethodResult::SessionFileRange {
                file: result.file,
                version: page.version,
                bytes: page.bytes,
                offset: page.offset,
                eof: page.eof,
                data: base64::engine::general_purpose::STANDARD.encode(page.data),
            }
        }
    })
}

pub(super) struct DeliveryReadResult {
    pub file: crate::tools::session_files::SessionFileReference,
    pub content: Resolved,
}

pub(super) async fn request_data(
    host: AppServerHost,
    route: Arc<Route>,
    locator: crate::observation::content::CanonicalContentLocator,
    delivery_index: usize,
    roots: Roots,
    access: Access,
    authorization: CancellationToken,
) -> Result<DeliveryReadResult, RpcError> {
    check_rpc(&authorization)?;
    validate_index(delivery_index)?;
    let client = route.client.clone();
    let sessions = host.manager().session_controller();
    let owner = host.clone();
    let receiver = host
        .admit_request(super::RequestLane::Ordinary, |request_owner| {
            client.start_operation(move |_| {
                let authority = route.attachment.read_authority();
                async move {
                    let _request = request_owner;
                    #[cfg(test)]
                    let probe = owner.file_read_probe();
                    let result = resolve(
                        owner,
                        &route,
                        &authority.map_err(client_error)?,
                        sessions,
                        locator,
                        delivery_index,
                        roots,
                        access,
                        authorization,
                    )
                    .await;
                    #[cfg(test)]
                    probe.completed.send_replace(Some(result.is_ok()));
                    result
                }
            })
        })
        .map_err(host_error)?
        .map_err(manager_error)?;
    receiver
        .await
        .map_err(|_| domain(ErrorData::OperationFailed))?
}

/// Inputs come from the current Session allocation and the attached parent's
/// native Agent registry, never from a browser's paths or claimed Agent identity.
fn workspace_root(
    mapped_root: &std::path::Path,
    child: Option<&std::path::PathBuf>,
    roots: &Roots,
) -> io::Result<PathBuf> {
    let root = match child {
        None => mapped_root,
        Some(workspace) => {
            if workspace != mapped_root {
                return Err(crate::tools::session_files::unavailable());
            }
            workspace.as_path()
        }
    };
    if let Roots::Registered(registered) = roots
        && !registered.iter().any(|path| path == root)
    {
        return Err(io::Error::new(
            io::ErrorKind::PermissionDenied,
            "delivery Workspace not authorized by Product Host",
        ));
    }
    Ok(root.to_path_buf())
}

/// Every fence runs here: authenticated admission, before lookup/allocation,
/// before open, after leaf open immediately before bytes or identity, after
/// edge verification, and before publication.
#[allow(clippy::too_many_arguments, clippy::too_many_lines)]
async fn resolve(
    host: AppServerHost,
    route: &Arc<Route>,
    authority: &Arc<crate::runtime_client::host::ClientInner>,
    sessions: crate::local_runtime::session_controller::SessionController,
    locator: crate::observation::content::CanonicalContentLocator,
    delivery_index: usize,
    roots: Roots,
    access: Access,
    authorization: CancellationToken,
) -> Result<DeliveryReadResult, RpcError> {
    check_rpc(&authorization)?;
    #[cfg(test)]
    {
        *host
            .file_read_probe()
            .authority
            .lock()
            .expect("read authority probe") = Some(authorization.clone());
    }
    let failed = |reason| domain(ErrorData::SessionFileRead { reason });
    if matches!(&roots, Roots::Registered(roots) if roots.is_empty()
            || roots.len() > 32
            || roots.iter().any(|p| !p.is_absolute() || p.as_os_str().len() > 4096))
    {
        return Err(domain(ErrorData::InvalidParams));
    }
    let permit = host
        .file_reads()
        .try_acquire_owned()
        .map_err(|_| failed(FileFailure::Capacity))?;
    route.attachment.read_authority().map_err(client_error)?;
    let agent_id = match &access {
        Access::AgentBytes(id) | Access::AgentLocation(id) => Some(id.clone()),
        Access::Preview { agent_id, .. } => agent_id.clone(),
        _ => None,
    };
    let child_workspace = agent_id
        .as_ref()
        .map(|id| authority.agent_file_workspace(id))
        .transpose()
        .map_err(|_| failed(FileFailure::Unavailable))?;
    let file = match &agent_id {
        Some(id) => authority.agent_file_reference(id, &locator, delivery_index),
        None => authority.session_file_reference(&locator, delivery_index),
    }
    .map_err(|_| failed(FileFailure::Unavailable))?;
    let mapping_conversation = if agent_id.is_some() {
        route.target.conversation_id.clone()
    } else {
        file.scope.conversation_id.clone()
    };
    let (session, node) = sessions
        .catalog
        .lock()
        .await
        .file_source(&mapping_conversation)
        .map_err(|_| failed(FileFailure::Unavailable))?;
    // Native allocation access excludes Session deletion while the read
    // is owned; acquiring it does not compose or start an Agent.
    let access_lease = sessions
        .acquire_session(&session, Some(&node))
        .await
        .map_err(|_| failed(FileFailure::Unavailable))?;
    let reference = file.clone();
    let read_route = route.clone();
    let read_authorization = authorization.clone();
    let catalog = sessions.catalog.clone();
    let authority = authority.clone();
    #[cfg(test)]
    let probe = host.file_read_probe();
    let resolved = tokio::task::spawn_blocking(move || {
        let _permit = permit;
        let _allocation = access_lease.allocation;
        let mapped_cwd = access_lease.settings.cwd;
        #[cfg(test)]
        let fences = std::sync::atomic::AtomicUsize::new(0);
        let authorized = || {
            // Admission, then an additional fence immediately after opening
            // the owned snapshot and before reading bytes or publishing identity.
            #[cfg(test)]
            match fences.fetch_add(1, std::sync::atomic::Ordering::SeqCst) {
                0 => probe.before_open.enter(),
                2 => probe.before_bytes.enter(),
                _ => {}
            }
            check(&read_authorization)?;
            let mapping_current = catalog.blocking_lock().file_mapping_matches(
                &mapping_conversation,
                &session,
                &node,
                &mapped_cwd,
            );
            let child_current = match (&agent_id, &child_workspace) {
                (Some(id), Some(workspace)) => authority
                    .agent_file_workspace(id)
                    .is_ok_and(|current| &current == workspace),
                (None, None) => true,
                _ => false,
            };
            if !mapping_current || !child_current {
                return Err(crate::tools::session_files::unavailable());
            }
            read_route
                .attachment
                .read_authority()
                .map(|_| ())
                .map_err(|_| {
                    std::io::Error::new(
                        std::io::ErrorKind::PermissionDenied,
                        "delivery attachment revoked",
                    )
                })
        };
        authorized()?;
        let root = workspace_root(&mapped_cwd, child_workspace.as_ref(), &roots)?;
        let snapshot = reference
            .snapshot
            .as_ref()
            .ok_or_else(crate::tools::session_files::unavailable)?;
        let artifacts = crate::tools::ArtifactStore::session_root(&access_lease.database_path);
        authorized()?;
        let sealed = crate::tools::ArtifactStore::open_owned_reader(
            &crate::tools::ArtifactStore::delivery_root(&artifacts),
            &reference.scope.conversation_id,
            &snapshot.artifact_id,
        )
        .map_err(|_| crate::tools::session_files::unavailable())?;
        authorized()?;
        let resolved = match access {
            Access::Bytes | Access::AgentBytes(_) => {
                if sealed.len > crate::tools::session_files::SESSION_FILE_MAX_BYTES as u64 {
                    return Err(crate::tools::session_files::inline_too_large());
                }
                let mut bytes = Vec::new();
                sealed.stream_verified(|chunk| {
                    authorized()?;
                    bytes.extend_from_slice(chunk);
                    Ok(())
                })?;
                Resolved::Bytes(bytes)
            }
            Access::Location | Access::AgentLocation(_) => Resolved::Location(
                crate::tools::session_files::locate_authorized(&root, &reference, authorized)?,
            ),
            Access::Preview { options, .. } => {
                Resolved::Preview(crate::tools::session_files::preview::read_from(
                    sealed.len,
                    sealed.version(),
                    &options,
                    |offset| {
                        Ok(SnapshotReader {
                            offset: offset.min(sealed.len),
                            sealed: &sealed,
                        })
                    },
                    authorized,
                )?)
            }
        };
        authorized()?;
        Ok::<_, std::io::Error>(resolved)
    })
    .await
    .map_err(|_| domain(ErrorData::OperationFailed))?
    .map_err(|error| failed(crate::tools::session_files::read_failure(&error)))?;
    route.attachment.read_authority().map_err(client_error)?;
    check_rpc(&authorization)?;
    Ok(DeliveryReadResult {
        file,
        content: resolved,
    })
}

/// Authenticate every preview span against the seal, including text pages.
struct SnapshotReader<'a> {
    offset: u64,
    sealed: &'a rustx_durable::artifacts::ArtifactReadHandle,
}

impl io::Read for SnapshotReader<'_> {
    fn read(&mut self, buffer: &mut [u8]) -> io::Result<usize> {
        if buffer.is_empty() {
            return Ok(0);
        }
        let bytes = self.sealed.read_range(
            self.offset,
            buffer.len().min(rustx_durable::artifacts::seal::CHUNK),
        )?;
        buffer[..bytes.len()].copy_from_slice(&bytes);
        self.offset += bytes.len() as u64;
        Ok(bytes.len())
    }
}

pub(super) enum Resolved {
    Bytes(Vec<u8>),
    Location(crate::tools::session_files::SessionFileLocation),
    Preview(crate::tools::session_files::preview::PreviewRead),
}

/// Orders every revocation of delivery authority against every publication.
///
/// A delivery success may be published only while its authority is current:
/// the connection's (or Product Host socket's) authority token is not
/// cancelled and its exact attachment is attached. Every change of either to
/// revoked runs in [`Self::revoke`], the exclusive side: credential
/// replacement or removal, connection revocation, drain and close, attachment
/// detach, and Product Host disconnect or replacement. A publication holds
/// the shared side from its decision through the transport's acceptance
/// ([`Publication::poll_hand_off`]). Hence each revocation is linearized at
/// its exclusive section and each publication at its acceptance, and no
/// revocation can complete between a publication's check and its acceptance.
///
/// Neither side suspends or waits for I/O: the shared side covers one
/// non-suspending transport poll, the exclusive side a token cancellation or
/// an attachment detach. Publications share the lock, so they never wait for
/// one another, only for a revocation in progress.
#[derive(Default)]
pub(crate) struct Revocations {
    order: RwLock<()>,
    changed: tokio::sync::watch::Sender<u64>,
    /// How many revocations found a publication in progress and waited.
    #[cfg(test)]
    pub(crate) waited: tokio::sync::watch::Sender<usize>,
}
impl std::fmt::Debug for Revocations {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("DeliveryRevocations")
    }
}
impl Revocations {
    /// Revokes delivery authority: `revoke` runs once no publication is
    /// between its decision and its acceptance, and before any later one
    /// decides.
    pub(crate) fn revoke<T>(&self, revoke: impl FnOnce() -> T) -> T {
        #[cfg(test)]
        if self.order.try_write().is_err() {
            self.waited.send_modify(|waited| *waited += 1);
        }
        let _exclusive = self.order.write().expect("delivery revocations");
        let result = revoke();
        self.changed
            .send_modify(|version| *version = version.wrapping_add(1));
        result
    }
    pub(crate) fn changes(&self) -> tokio::sync::watch::Receiver<u64> {
        self.changed.subscribe()
    }

    pub(crate) fn publish<T>(&self, publish: impl FnOnce() -> T) -> T {
        let _shared = self.order.read().expect("delivery revocations");
        publish()
    }
}

/// Where one delivery request stands relative to its publication.
#[derive(Clone, Copy, PartialEq, Eq)]
enum State {
    Running,
    /// `delivery/cancel` won: the terminal response is `delivery_cancelled`.
    Cancelled,
    /// The transport accepted the decided response; nothing applies any more.
    Settled,
}

/// One in-flight delivery request.
pub(super) struct Operation {
    state: Mutex<State>,
    /// A child of the delivery authority. Cancelling it (by `delivery/cancel`,
    /// credential revocation or close) fails every native fence the request
    /// has not passed yet.
    token: CancellationToken,
    #[cfg(test)]
    probe: Arc<super::product_host::ReadProbe>,
}

/// One connection's delivery requests, keyed by their exact JSON-RPC ids.
/// Only that connection can name them: a cancel from anywhere else finds an
/// unrelated (or empty) table.
#[derive(Default)]
pub(super) struct Operations(Mutex<std::collections::HashMap<String, Arc<Operation>>>);

fn key(id: &RequestId) -> String {
    serde_json::to_string(id).expect("request id serializes")
}

impl Operations {
    /// Registers one request before its native admission. An id already in
    /// flight on this connection is refused, so a cancel names exactly one
    /// operation.
    pub(super) fn register(
        self: &Arc<Self>,
        id: &RequestId,
        authority: &CancellationToken,
        route: Arc<Route>,
        revocations: Arc<Revocations>,
        #[cfg(test)] probe: Arc<super::product_host::ReadProbe>,
    ) -> Option<Publication> {
        let operation = Arc::new(Operation {
            state: Mutex::new(State::Running),
            token: authority.child_token(),
            #[cfg(test)]
            probe,
        });
        let mut table = self.0.lock().expect("delivery operations");
        if table.contains_key(&key(id)) {
            return None;
        }
        table.insert(key(id), operation.clone());
        Some(Publication {
            auxiliary_copy: Mutex::new(None),
            may_have_committed: false,
            operations: self.clone(),
            id: id.clone(),
            operation,
            authority: authority.clone(),
            route,
            revocations,
        })
    }

    /// Cancels this connection's exact running request. `true` means the
    /// cancellation won: that request's only response is `delivery_cancelled`.
    /// `false` means no such request is running here (unknown, never
    /// registered, or its publication was already accepted). A cancel that
    /// arrives during a publication's hand-off waits for it, so it is
    /// refused exactly when the transport accepted.
    pub(super) fn cancel(&self, id: &RequestId) -> bool {
        let Some(operation) = self
            .0
            .lock()
            .expect("delivery operations")
            .get(&key(id))
            .cloned()
        else {
            return false;
        };
        #[cfg(test)]
        if operation.state.try_lock().is_err() {
            operation.probe.cancel_waited.send_replace(true);
        }
        let mut state = operation.state.lock().expect("delivery operation");
        match *state {
            State::Running => {
                *state = State::Cancelled;
                operation.token.cancel();
                true
            }
            State::Cancelled => true,
            State::Settled => false,
        }
    }
}

/// The publication owner of one delivery response. It travels with the
/// serialized response to the transport writer, which settles it when the
/// transport accepts the response (the in-process caller settles it when it
/// returns). Dropping it unsettled publishes nothing and unregisters the
/// request.
pub(super) struct Publication {
    may_have_committed: bool,
    auxiliary_copy: Mutex<Option<crate::runtime::auxiliary::delivery::ResultCopy>>,
    operations: Arc<Operations>,
    id: RequestId,
    operation: Arc<Operation>,
    authority: CancellationToken,
    route: Arc<Route>,
    revocations: Arc<Revocations>,
}

impl Publication {
    /// Publication refusal cannot turn an admitted mutation into non-admission.
    /// This also protects an already uncertain response from a later cancellation.
    pub(super) fn preserve_outcome(&mut self, may_have_committed: bool) {
        self.may_have_committed = may_have_committed;
    }

    pub(super) fn retain_auxiliary_copy(
        &self,
        copy: Option<crate::runtime::auxiliary::delivery::ResultCopy>,
    ) {
        *self
            .auxiliary_copy
            .lock()
            .expect("auxiliary physical response") = copy;
    }
    /// The request's cancellation token, passed to every native fence.
    pub(super) fn token(&self) -> CancellationToken {
        self.operation.token.clone()
    }

    #[cfg(test)]
    pub(super) fn probe(&self) -> &super::product_host::ReadProbe {
        &self.operation.probe
    }

    /// What publishing now would mean. `Ok` publishes the response as
    /// produced; `Err` is the typed terminal failure that replaces it.
    ///
    /// A cancellation accepted earlier always wins. A success (bytes or a
    /// native path) additionally requires its authority to be current: the
    /// authority token and the exact attachment. A failure carries nothing
    /// sensitive and keeps its own reason. Called only with the operation's
    /// lock and the shared side of [`Revocations`] held, so neither can
    /// change before the caller's acceptance.
    fn decide(&self, state: State, success: bool) -> Result<(), RpcError> {
        let decision = match state {
            State::Cancelled => Err(domain(ErrorData::DeliveryCancelled)),
            State::Settled | State::Running if !success => Ok(()),
            State::Settled | State::Running => check_rpc(&self.authority).and_then(|()| {
                self.route
                    .attachment
                    .read_authority()
                    .map(|_| ())
                    .map_err(client_error)
            }),
        };
        decision.map_err(|error| {
            if self.may_have_committed {
                domain(ErrorData::OutcomeUnknown)
            } else {
                error
            }
        })
    }

    /// Commits a typed response for the in-process caller, whose return is
    /// its acceptance.
    pub(super) fn publish(&self, response: Response) -> Response {
        let success = matches!(response, Response::Success(_));
        let decision = self.revocations.publish(|| {
            let mut state = self.operation.state.lock().expect("delivery operation");
            let decision = self.decide(*state, success);
            *state = State::Settled;
            decision
        });
        match decision {
            Ok(()) => response,
            Err(error) => super::rpc_error::failure(Some(self.id.clone()), error),
        }
    }

    /// The publication linearization point for a transport writer.
    ///
    /// `accept` is the transport's non-suspending acceptance of a record:
    /// `Pending` means it took nothing. Holding the operation's lock and the
    /// shared side of [`Revocations`], this decides which record to publish
    /// (`record` as produced, or the same id's typed failure), offers it to
    /// `accept`, and settles the request only when `accept` is ready. A
    /// cancellation or revocation either completed before, and is observed
    /// by the decision, or waits until the transport has accepted. Returns
    /// the replacement record, if any, and what `accept` returned.
    pub(super) fn poll_hand_off<T>(
        &self,
        record: &str,
        success: bool,
        accept: impl FnOnce(&str) -> Poll<io::Result<T>>,
    ) -> Poll<io::Result<(Option<String>, T)>> {
        self.revocations.publish(|| {
            let mut state = self.operation.state.lock().expect("delivery operation");
            let replacement = match self.decide(*state, success) {
                Ok(()) => None,
                Err(error) => Some(super::transport::serialize_record(
                    &super::rpc_error::failure(Some(self.id.clone()), error),
                )?),
            };
            let accepted = ready!(accept(replacement.as_deref().unwrap_or(record)));
            *state = State::Settled;
            Poll::Ready(accepted.map(|accepted| (replacement, accepted)))
        })
    }
}

impl Drop for Publication {
    fn drop(&mut self) {
        let mut table = self.operations.0.lock().expect("delivery operations");
        if table
            .get(&key(&self.id))
            .is_some_and(|current| Arc::ptr_eq(current, &self.operation))
        {
            table.remove(&key(&self.id));
        }
    }
}

#[cfg(test)]
mod workspace_tests {
    use super::*;
    #[test]
    fn shared_child_requires_native_parent_root_even_when_both_paths_are_registered() {
        let parent = PathBuf::from("/native/parent");
        let unrelated = PathBuf::from("/native/unrelated");
        let registrations = Roots::Registered(vec![parent.clone(), unrelated.clone()]);
        let child = unrelated.clone();
        assert_eq!(
            crate::tools::session_files::read_failure(
                &workspace_root(&parent, Some(&child), &registrations).unwrap_err()
            ),
            FileFailure::Unavailable
        );
        assert!(workspace_root(&parent, Some(&child), &Roots::OriginalMapping).is_err());
        let child = parent.clone();
        assert_eq!(
            workspace_root(&parent, Some(&child), &registrations).unwrap(),
            parent
        );
    }
}
