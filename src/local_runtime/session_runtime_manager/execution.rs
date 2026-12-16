//! Process-owned local execution binding claims for Sessions.
//!
//! The registry reserves one Server-side execution binding per Session for
//! the trusted native composer only. Nothing here is exposed through the
//! App Server protocol: credential and bootstrap material never cross a
//! client request. Admission is decided under the catalog visibility cut
//! and the residency mutex together; the private publication — credential
//! generation, socket bind, bootstrap write — happens exactly once on a
//! spawned blocking task after the slot is claimed. A published endpoint is
//! never replaced, a closed claim is never recovered, and endpoint teardown
//! never runs under a registry or residency mutex. Each published endpoint
//! can admit exactly one Client connection — stored once, never replaced —
//! and dispatch bounded range reads over it; at most one synchronous
//! exchange runs at a time and a concurrent dispatch is refused as busy,
//! never queued.

mod delivery;
pub(super) mod local_sessions;
mod machine_environment;
mod mcp;
mod output;
mod sibling;
mod skill_sync;

pub(crate) fn standing_plugin_authority(home: &Path) -> io::Result<[u8; 32]> {
    skill_sync::standing_root_authority(home)
}
pub(crate) use mcp::{ReceiveExchange, StdioMcpBinding};
pub(crate) use output::OutputBinding;
use sibling::SiblingClient;
pub(crate) use sibling::launch_sibling;

use std::collections::{BTreeSet, HashMap};
use std::io;
use std::num::NonZeroU64;
use std::os::unix::ffi::OsStrExt;
use std::os::unix::fs::PermissionsExt;
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::{Component, Path, PathBuf};
use std::sync::{Arc, Mutex, MutexGuard, TryLockError, Weak};
use std::time::{Duration, Instant};

use rustx_execution_protocol::watch::{ConfigWatchBatch, ConfigWatchSpec, WatchChange, WatchId};
use rustx_execution_protocol::{
    Capability, ClientInstanceId, EntryKind, EntryStamp, EnvironmentId, FileStamp, Generation,
    MAX_DATA_RECORDS_PER_CONNECTION, Reject, TreeMutation,
    transport::{LOCAL_HANDSHAKE_TIMEOUT, PAGE_REQUEST_TIMEOUT},
};
use tokio::sync::{OwnedSemaphorePermit, Semaphore};

use crate::runtime::ExecutionCancellation;
use rustx_execution_server::{
    Binding, DirectoryListing, DocumentPage, LinesPage, LocalConnection, RangeRead, Reservation,
    SearchResult,
};

use super::super::session::SessionId;
use super::{RuntimeManagerError, SessionRuntimeManager, error};

mod delegation;
mod package_sync;
pub(crate) use delegation::{ChildExecutionGrant, ChildExecutionRelay, ChildExecutionSettlement};
pub(crate) use package_sync::RetainedPlugin;

/// One Session's local execution endpoint, published once.
///
/// Owned by the trusted native composer: the App Server protocol has no
/// path to the listener, the bundle, or the credential inside it. Nothing
/// spawns a Client or connects by itself — the composer hands each
/// accepted stream through [`admit_local_stream`](Self::admit_local_stream)
/// and dispatches through [`read_range`](Self::read_range).
pub struct LocalExecutionEndpoint {
    authority: EndpointAuthority,
    lifetime: crate::runtime::CancellationSignal,
    /// The data lane of the one admitted Client. A recovered pair replaces
    /// only an already-detached lane of the same authorized instance.
    connection: Mutex<Option<LocalConnection>>,
    connection_released: Arc<tokio::sync::Notify>,
    accept_stop: tokio_util::sync::CancellationToken,
    settlement: Mutex<SettlementState>,
    settlement_changed: std::sync::Condvar,
    #[cfg(test)]
    pub(crate) settlement_joined: tokio::sync::Notify,
    #[cfg(test)]
    test_hooks: Mutex<ExecutionTestHooks>,
    #[cfg(feature = "test-support")]
    save_abort_gate: Mutex<Option<output::SaveAbortGate>>,
    /// The total in-flight data budget on the connection — Agent page
    /// exchanges *and* management queries share these
    /// [`MAX_DATA_RECORDS_PER_CONNECTION`] permits, so the wire never
    /// carries more work than one connection can account for.
    /// Acquiring is `try_acquire` everywhere: a full budget is the
    /// bounded busy signal, never a queue.
    data_slots: Arc<Semaphore>,
    /// The single Agent page writer. An admitted Agent dispatch waits
    /// for this permit on the async side — under its absolute deadline
    /// and cancellation, never on a blocking-pool thread — so concurrent
    /// Agent reads take turns instead of failing the connection's busy
    /// signal. Management callers never take it: they still answer
    /// `WouldBlock` immediately.
    agent_writer: Arc<Semaphore>,
    /// The reserved logical workspace — trusted catalog identity,
    /// recorded once at claim time, never probed on disk.
    workspace: PathBuf,
    /// The committed pair's admission — set once when the Live
    /// connection lands; the operation-identity source for every
    /// managed process this endpoint dispatches.
    admission: std::sync::OnceLock<rustx_execution_protocol::Admission>,
    user_root: std::sync::OnceLock<PathBuf>,
    managed_output: std::sync::OnceLock<bool>,
    stdio_mcp: std::sync::OnceLock<bool>,
    user_skill_flights: skill_sync::SyncFlights,
    plugins: Mutex<std::collections::BTreeMap<String, std::sync::Weak<RetainedPlugin>>>,
    plugin_pair_revision: Mutex<uuid::Uuid>,
    /// Client-verified Bash logs of this admission, by published path. The
    /// compact random path carries no identity; only this binding resolves it.
    bash_outputs: Mutex<
        std::collections::HashMap<
            PathBuf,
            (rustx_execution_protocol::process::OperationId, String),
        >,
    >,
    #[cfg(test)]
    pub(crate) plugin_io: package_sync::PluginIo,
    recovery_fence: Option<rustx_execution_server::RecoveryFence>,
}

/// A physical Client cache pin carried by the copied Skill packages.
#[derive(Debug)]
pub(crate) struct UserSkillLease {
    endpoint: Arc<LocalExecutionEndpoint>,
    runtime: tokio::runtime::Handle,
    id: uuid::Uuid,
    collection: rustx_execution_protocol::skills::PackageCollection,
}

impl UserSkillLease {
    fn new(endpoint: Arc<LocalExecutionEndpoint>) -> Self {
        Self {
            endpoint,
            runtime: tokio::runtime::Handle::current(),
            id: uuid::Uuid::new_v4(),
            collection: rustx_execution_protocol::skills::PackageCollection::Skill,
        }
    }
}

impl PartialEq for UserSkillLease {
    fn eq(&self, other: &Self) -> bool {
        // Lease IDs represent independent readers of the same physical
        // Client. They are never part of a Skill's semantic identity.
        Arc::ptr_eq(&self.endpoint, &other.endpoint)
    }
}

impl Eq for UserSkillLease {}

impl Drop for UserSkillLease {
    fn drop(&mut self) {
        let endpoint = Arc::clone(&self.endpoint);
        self.runtime.spawn(endpoint.release_package_lease(
            self.collection,
            self.id,
            RETAINED_RELEASE_WAIT,
        ));
    }
}

const RETAINED_RELEASE_WAIT: Duration =
    rustx_execution_protocol::SAME_INSTANCE_RECOVERY_WINDOW.saturating_add(PAGE_REQUEST_TIMEOUT);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum RetainedRelease {
    Released,
    Busy,
    Failed,
}

enum Settlement {
    Open,
    Closing,
    Revoking,
    Finished(Result<(), Arc<io::Error>>),
}

/// The endpoint publishes its physical startup owner under the same lock as
/// retirement. The lease holds no mutex while the child is started or reaped.
struct SettlementState {
    phase: Settlement,
    startup: ClientStartup,
}

impl Default for SettlementState {
    fn default() -> Self {
        Self {
            phase: Settlement::Open,
            startup: ClientStartup::Idle,
        }
    }
}

enum ClientStartup {
    Idle,
    Owned,
    FinishedAt(Instant),
    Unconfirmed(Arc<io::Error>),
}

struct ClientStartupOwner<'a> {
    endpoint: &'a LocalExecutionEndpoint,
    complete: bool,
}

impl ClientStartupOwner<'_> {
    fn finish(mut self, unconfirmed: Option<Arc<io::Error>>) {
        self.publish(unconfirmed);
        self.complete = true;
    }

    fn publish(&self, unconfirmed: Option<Arc<io::Error>>) {
        let mut state = self
            .endpoint
            .settlement
            .lock()
            .expect("execution settlement");
        state.startup = unconfirmed.map_or_else(
            || ClientStartup::FinishedAt(Instant::now()),
            ClientStartup::Unconfirmed,
        );
        self.endpoint.settlement_changed.notify_all();
        self.endpoint.connection_released.notify_waiters();
    }
}

impl Drop for ClientStartupOwner<'_> {
    fn drop(&mut self) {
        if !self.complete {
            self.publish(Some(Arc::new(io::Error::other(
                "local Client startup owner was dropped",
            ))));
        }
    }
}

#[cfg(test)]
type SkillChunkHook = Arc<Mutex<Box<dyn FnMut(u64) + Send>>>;

#[cfg(test)]
type SkillTransferAckHook =
    Arc<Mutex<Box<dyn FnMut(&rustx_execution_protocol::skills::Request) + Send>>>;

#[cfg(test)]
#[derive(Default)]
struct ExecutionTestHooks {
    expire_bash_capture_query: bool,
    after_user_skill_capture: Option<Box<dyn FnOnce() + Send>>,
    after_user_skill_transfer: Option<(u64, Box<dyn FnOnce() + Send>)>,
    on_user_skill_chunk: Option<SkillChunkHook>,
    on_user_skill_transfer_ack: Option<SkillTransferAckHook>,
    #[cfg(target_os = "linux")]
    verify_remote_skill_collection: bool,
    local_startup: Option<super::super::configuration::ConfigurationHooks>,
    before_settlement_cleanup: Option<(
        tokio::sync::oneshot::Sender<()>,
        std::sync::mpsc::Receiver<()>,
    )>,
    delegated_open: Option<delegation::OpenCut>,
    preparation_cleanup: std::collections::BTreeMap<
        rustx_execution_protocol::DecimalU64,
        tokio::sync::oneshot::Sender<()>,
    >,
    cancel_fence: std::collections::BTreeMap<rustx_execution_protocol::DecimalU64, CancelFenceHook>,
}

#[cfg(test)]
struct CancelFenceHook {
    ready: tokio::sync::oneshot::Sender<Option<rustx_execution_protocol::CancelDisposition>>,
    resume: tokio::sync::oneshot::Receiver<()>,
    done: tokio::sync::oneshot::Sender<()>,
}

#[cfg(test)]
pub(crate) struct CancelMutationFenceTest {
    pub(crate) decision_ready:
        tokio::sync::oneshot::Receiver<Option<rustx_execution_protocol::CancelDisposition>>,
    pub(crate) resume: tokio::sync::oneshot::Sender<()>,
    pub(crate) decision_done: tokio::sync::oneshot::Receiver<()>,
}

enum EndpointAuthority {
    Reserved(Box<ReservedExecutionEndpoint>),
    Context {
        machine: Arc<LocalExecutionEndpoint>,
        id: rustx_execution_protocol::machine::ContextId,
        lane: rustx_execution_server::ControlHandle,
        workspace_id: uuid::Uuid,
        workspace_identity: rustx_execution_protocol::machine::DirectoryIdentity,
        endpoint: std::sync::Weak<LocalExecutionEndpoint>,
    },
    Delegated {
        control: rustx_execution_server::ControlHandle,
        shutdown: rustx_execution_transport::ChannelShutdown,
        work: rustx_execution_server::delegation::DelegatedWork,
    },
}

struct ReservedExecutionEndpoint {
    binding: Binding,
    context: rustx_execution_protocol::Admission,

    listener: ExecutionListener,
    bootstrap: PathBuf,
    /// The fd-and-dirfd proof of the bundle `create_new` wrote at
    /// reservation. `Drop` removes the file only while `fstatat` still
    /// matches this proof — a foreign replacement is never unlinked and
    /// a FIFO at the path can never block teardown.
    bundle: rustx_execution_server::PublishedBundle,
    /// The private directory owning the local composition's socket and
    /// bootstrap. A remote-mode endpoint publishes its bundle into an
    /// operator-owned `0700` directory instead, so this is `None` there.
    _private: Option<tempfile::TempDir>,
}

fn settlement_result(result: &Result<(), Arc<io::Error>>) -> io::Result<()> {
    result
        .as_ref()
        .copied()
        .map_err(|error| io::Error::new(error.kind(), Arc::clone(error)))
}

/// The outcome of one accepted connection on the endpoint.
///
/// `Pending` is a real half-admission — the pairing challenge is out —
/// but nothing is dispatchable and no connection is stored: the caller
/// keeps accepting for the control lane inside the same budget. `Live`
/// is the committed, stored pair. `Rejected` delivered the typed reject
/// on the wire.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EndpointAdmission {
    /// The data half was admitted; the pairing control lane is awaited.
    Pending,
    /// The pair committed and the connection is stored.
    Live,
    /// The peer was refused; the reject was delivered.
    Rejected(Reject),
}

/// The single live listener of one reserved endpoint — exactly one mode,
/// never both.
pub enum ExecutionListener {
    /// The Unix listener of the local sibling composition.
    Unix(UnixListener),
    /// The TCP listener of the remote composition.
    WebSocket(std::net::TcpListener),
}

impl LocalExecutionEndpoint {
    pub(crate) fn reserve_local_machine(
        session: &SessionId,
        environment: EnvironmentId,
        generation: Generation,
    ) -> io::Result<Self> {
        let workspace = PathBuf::from("/");
        let private = tempfile::Builder::new()
            .prefix("rx-")
            .permissions(std::fs::Permissions::from_mode(0o700))
            .tempdir()?;
        // Only the private directory is canonicalized — the socket and
        // bundle must be normalized absolute children for `reserve_local`.
        let root = private.path().canonicalize()?;
        let reservation = Reservation {
            environment,
            instance: ClientInstanceId::new(uuid::Uuid::now_v7().to_string()),
            generation,
            required_capabilities: BTreeSet::from([Capability::Connection]),
        };
        let (binding, listener, bundle) =
            Binding::reserve_local(reservation, &root.join("s"), &root.join("b"))?;
        let context = binding.admission().session(
            rustx_execution_protocol::SessionId::new(session.as_str()),
            generation,
            workspace.clone(),
        );
        Ok(Self::from_reservation(
            workspace,
            ReservedExecutionEndpoint {
                binding,
                context,
                listener: ExecutionListener::Unix(listener),
                bootstrap: root.join("b"),
                bundle,
                _private: Some(private),
            },
        ))
    }

    /// Reserves a WebSocket binding: the TCP listener plus the `0600`
    /// bootstrap bundle the operator privately hands to the remote Client.
    /// `advertise` is the address the Client dials and the certificate IP
    /// SAN; it may differ from a wildcard `listen`. `bootstrap` must be a
    /// new path inside an existing owner-only `0700` directory the caller
    /// owns — a collision with a user file is refused by `create_new` and
    /// left untouched.
    ///
    /// `public_url`, when given, is the operator's `wss://…/execution/v11`
    /// ingress endpoint published in the bundle instead of the binding's
    /// dedicated pinned TLS address.
    fn new_websocket(
        listen: std::net::SocketAddr,
        advertise: std::net::IpAddr,
        bootstrap: PathBuf,
        public_url: Option<&str>,
    ) -> io::Result<Self> {
        let workspace = PathBuf::from("/");
        let reservation = Reservation {
            environment: EnvironmentId::new("remote"),
            instance: ClientInstanceId::new(uuid::Uuid::now_v7().to_string()),
            generation: Generation::new(NonZeroU64::MIN),
            required_capabilities: BTreeSet::from([Capability::Connection]),
        };
        let (binding, listener, bundle) =
            Binding::reserve_websocket(reservation, listen, advertise, &bootstrap, public_url)?;
        let context = binding.admission().session(
            rustx_execution_protocol::SessionId::new(
                crate::local_runtime::environment::workspaces::REMOTE_RECOVERY_KEY,
            ),
            Generation::new(NonZeroU64::MIN),
            workspace.clone(),
        );
        Ok(Self::from_reservation(
            workspace,
            ReservedExecutionEndpoint {
                binding,
                context,
                listener: ExecutionListener::WebSocket(listener),
                bootstrap,
                bundle,
                _private: None,
            },
        ))
    }

    fn from_reservation(workspace: PathBuf, reservation: ReservedExecutionEndpoint) -> Self {
        Self::from_authority(
            workspace,
            EndpointAuthority::Reserved(Box::new(reservation)),
        )
    }

    fn from_authority(workspace: PathBuf, authority: EndpointAuthority) -> Self {
        Self {
            authority,
            lifetime: crate::runtime::CancellationSignal::new(),
            connection: Mutex::new(None),
            connection_released: Arc::default(),
            accept_stop: tokio_util::sync::CancellationToken::new(),
            settlement: Mutex::default(),
            settlement_changed: std::sync::Condvar::new(),
            #[cfg(test)]
            settlement_joined: tokio::sync::Notify::new(),
            #[cfg(test)]
            test_hooks: Mutex::default(),
            #[cfg(feature = "test-support")]
            save_abort_gate: Mutex::default(),
            data_slots: Arc::new(Semaphore::new(MAX_DATA_RECORDS_PER_CONNECTION)),
            agent_writer: Arc::new(Semaphore::new(1)),
            admission: std::sync::OnceLock::new(),
            user_root: std::sync::OnceLock::new(),
            managed_output: std::sync::OnceLock::new(),
            stdio_mcp: std::sync::OnceLock::new(),
            user_skill_flights: skill_sync::SyncFlights::default(),
            plugins: Mutex::default(),
            plugin_pair_revision: Mutex::new(uuid::Uuid::nil()),
            bash_outputs: Mutex::default(),
            #[cfg(test)]
            plugin_io: package_sync::PluginIo::default(),
            recovery_fence: None,
            workspace,
        }
    }

    pub(crate) fn machine_pair_owner(self: &Arc<Self>) -> &Arc<Self> {
        match &self.authority {
            EndpointAuthority::Context { machine, .. } => machine,
            _ => self,
        }
    }

    fn reservation(&self) -> &ReservedExecutionEndpoint {
        match &self.authority {
            EndpointAuthority::Reserved(reservation) => reservation,
            EndpointAuthority::Context { .. } | EndpointAuthority::Delegated { .. } => {
                unreachable!("only pair owners reserve")
            }
        }
    }

    fn with_recovery_fence(mut self, product_root: &Path) -> io::Result<Self> {
        self.recovery_fence = Some(
            self.reservation()
                .binding
                .retain_recovery_fence(product_root, &self.reservation().context)?,
        );
        Ok(self)
    }

    #[cfg(target_os = "linux")]
    fn arm_local_domain(&self) -> io::Result<rustx_execution_server::LocalDomainGrant> {
        self.recovery_fence
            .as_ref()
            .ok_or_else(|| io::Error::other("local Client requires a durable ownership marker"))?
            .arm_local_domain()
    }

    pub(crate) fn publish_external_settlement_grant(&self, path: &Path) -> io::Result<()> {
        self.recovery_fence
            .as_ref()
            .ok_or_else(|| io::Error::other("remote Client requires a durable ownership marker"))?
            .publish_external_grant(path)
    }

    /// The exact logical workspace this binding reserved — the trusted
    /// catalog identity recorded at claim time, never probed on disk.
    #[must_use]
    pub fn workspace(&self) -> &Path {
        &self.workspace
    }

    /// The owner-only bootstrap bundle path the trusted composer hands to
    /// the Execution Client it chooses to spawn.
    #[must_use]
    pub fn bootstrap_path(&self) -> &Path {
        &self.reservation().bootstrap
    }

    /// The bound listener for this binding — exactly one transport mode.
    #[must_use]
    pub fn listener(&self) -> &ExecutionListener {
        &self.reservation().listener
    }

    /// Admits the Client on one accepted local stream through this
    /// endpoint's binding.
    ///
    /// The full handshake runs here — Hello read, credential and identity
    /// arbitration, admission delivery — exactly as
    /// `Binding::accept_local` performs it, without holding the
    /// connection slot: the binding's own mutex is the arbiter. On
    /// success the live connection is stored once and never replaced: a
    /// later Hello is refused by the binding itself
    /// (`AlreadyConnected`/`RecoveryRequired`), never by swapping the
    /// slot.
    ///
    /// # Errors
    ///
    /// Returns the transport error when the handshake cannot complete. An
    /// authenticated-but-refused Hello is not an I/O error: the reject is
    /// delivered on the wire and returned as `Ok(Err(Reject))`.
    ///
    /// # Panics
    ///
    /// Panics if the connection mutex is poisoned.
    pub fn admit_local_stream(&self, stream: UnixStream) -> io::Result<EndpointAdmission> {
        self.admit_local_stream_deadline(
            stream,
            std::time::Instant::now() + LOCAL_HANDSHAKE_TIMEOUT,
        )
    }

    /// `admit_local_stream` against an absolute deadline armed by the
    /// caller — one budget covering the whole admission handshake, shared
    /// with whatever bounded wait produced the stream.
    ///
    /// # Errors
    ///
    /// Returns the transport error when the handshake cannot complete. An
    /// authenticated-but-refused Hello is not an I/O error: the reject is
    /// delivered on the wire and returned as `Ok(Err(Reject))`.
    ///
    /// # Panics
    ///
    /// Panics if the connection mutex is poisoned.
    pub fn admit_local_stream_deadline(
        &self,
        stream: UnixStream,
        deadline: std::time::Instant,
    ) -> io::Result<EndpointAdmission> {
        let admitted = self
            .reservation()
            .binding
            .accept_local_deadline(stream, deadline)?;
        self.store(admitted)
    }

    /// Admits the Client on one accepted WebSocket TCP peer: the RFC 6455
    /// upgrade — path and `Origin` enforcement included — runs inside
    /// `rustx_execution_transport::accept` under the same absolute
    /// deadline as the Hello handshake that follows, then the identical
    /// credential/identity arbitration and admission delivery run through
    /// the binding's transport-agnostic accept.
    ///
    /// # Errors
    ///
    /// Returns the transport error when the upgrade or handshake cannot
    /// complete. An authenticated-but-refused Hello is not an I/O error:
    /// the reject is delivered on the wire and returned as
    /// `Ok(Err(Reject))`.
    ///
    /// # Panics
    ///
    /// Panics if the connection mutex is poisoned.
    pub fn admit_websocket_stream_deadline(
        &self,
        stream: std::net::TcpStream,
        deadline: std::time::Instant,
    ) -> io::Result<EndpointAdmission> {
        let admitted = self
            .reservation()
            .binding
            .accept_websocket_deadline(stream, deadline)?;
        self.store(admitted)
    }

    /// Stores only the current paired data lane. Separate accept workers can
    /// finish out of order after loss and recovery; the binding owns that cut.
    fn store(
        &self,
        admitted: rustx_execution_server::ChannelAccept,
    ) -> io::Result<EndpointAdmission> {
        Ok(match admitted {
            rustx_execution_server::ChannelAccept::Pending => EndpointAdmission::Pending,
            rustx_execution_server::ChannelAccept::Live(connection) => {
                let mut slot = self.connection.lock().expect("endpoint connection");
                if !connection.is_current() {
                    return Ok(EndpointAdmission::Rejected(
                        rustx_execution_protocol::Reject::RecoveryRequired,
                    ));
                }
                // Operation identity and capability coverage remain frozen.
                let _ = self
                    .managed_output
                    .set(connection.supports(Capability::ManagedOutput));
                let _ = self
                    .stdio_mcp
                    .set(connection.supports(Capability::StdioMcp));
                let _ = self.user_root.set(connection.user_root().to_owned());
                *self
                    .plugin_pair_revision
                    .lock()
                    .expect("plugin pair revision") = uuid::Uuid::new_v4();
                let retired = slot.replace(connection);
                drop(slot);
                drop(retired);
                self.connection_released.notify_waiters();
                let cleanup_only = {
                    let state = self.settlement.lock().expect("execution settlement");
                    // The physical startup owner is awaiting this admission.
                    // Let it receive the pair and transfer or reap the child;
                    // dispatch is already closed and settlement is joining it.
                    !matches!(state.startup, ClientStartup::Owned)
                        && matches!(state.phase, Settlement::Closing | Settlement::Revoking)
                };
                if cleanup_only {
                    // A logically closed owner can accept its old Client only
                    // to obtain physical cleanup. dispatch_open stays false.
                    if self
                        .reservation()
                        .binding
                        .revocation_cutoff()
                        .is_some_and(|host| Instant::now() >= host)
                    {
                        self.close_transport();
                        return Ok(EndpointAdmission::Rejected(
                            rustx_execution_protocol::Reject::Revoked,
                        ));
                    }
                    let command_deadline = Instant::now()
                        + rustx_execution_protocol::transport::CONTROL_COMMAND_TIMEOUT;
                    let cutoff = self
                        .reservation()
                        .binding
                        .revocation_cutoff()
                        .map_or(command_deadline, |host| command_deadline.min(host));
                    let mut result = self.fence_connection_by(cutoff);
                    // A prior lane may have failed while this authenticated pair
                    // was being committed. Join that attempt before using the new lane.
                    if result.is_err()
                        && self.reservation().binding.control().is_some()
                        && matches!(
                            self.settlement.lock().expect("execution settlement").phase,
                            Settlement::Closing
                        )
                    {
                        result = self.fence_connection_by(cutoff);
                    }
                    if let Err(failure) = result {
                        tracing::warn!(%failure, "recovered Client cleanup is unconfirmed");
                    }
                    return Ok(EndpointAdmission::Rejected(
                        rustx_execution_protocol::Reject::Revoked,
                    ));
                }
                EndpointAdmission::Live
            }
            rustx_execution_server::ChannelAccept::Rejected(reject) => {
                EndpointAdmission::Rejected(reject)
            }
        })
    }

    /// The live pair's cloneable control handle — health, mutation
    /// cancellation, process cancellation, and revocation independent
    /// of the data lane's dispatch lock. `None` while no pair is live.
    #[must_use]
    pub fn control(&self) -> Option<rustx_execution_server::ControlHandle> {
        match &self.authority {
            EndpointAuthority::Reserved(reservation) => reservation.binding.control(),
            EndpointAuthority::Context {
                machine, id, lane, ..
            } => machine
                .control()
                .filter(|live| !self.lifetime.is_cancelled() && live.same_pair(lane))
                .map(|live| live.for_context(id.clone())),
            EndpointAuthority::Delegated { control, .. } => Some(control.clone()),
        }
    }

    pub(crate) fn workspace_registration_id(&self) -> Option<uuid::Uuid> {
        match self.authority {
            EndpointAuthority::Context { workspace_id, .. } => Some(workspace_id),
            _ => None,
        }
    }

    pub(crate) fn workspace_lifetime(&self) -> crate::runtime::CancellationSignal {
        self.lifetime.clone()
    }

    pub(crate) fn connection_released(self: &Arc<Self>) -> Arc<tokio::sync::Notify> {
        Arc::clone(&self.machine_pair_owner().connection_released)
    }

    /// The committed pair's admission — the complete identity source
    /// for managed-process operation keys. `None` before a pair lands.
    #[must_use]
    pub fn admission(&self) -> Option<&rustx_execution_protocol::Admission> {
        self.admission.get()
    }

    /// One managed-process exchange through the admitted Client.
    ///
    /// Scheduled per RPC — the connection lock is released the moment
    /// the reply arrives, so a caller driving one operation through
    /// `Register`/`Start`/`Query`/`OutputPage`/`InputReceipt`/`Release`
    /// exchanges never holds the lane across the process's lifetime; a
    /// concurrent dispatch answers `WouldBlock` like every other
    /// management exchange.
    ///
    /// # Errors
    ///
    /// Returns the same gating kinds as [`read_range`](Self::read_range)
    /// and the typed exchange's own errors.
    pub fn process(
        &self,
        request: &rustx_execution_protocol::process::ProcessRequest,
    ) -> io::Result<rustx_execution_protocol::process::ProcessReply> {
        self.with_connection(None, false, |connection| connection.process(request))
    }

    /// [`Self::process`] with the exchange bounded by one absolute `deadline`.
    ///
    /// # Errors
    ///
    /// As [`Self::process`], plus [`io::ErrorKind::TimedOut`] when the
    /// deadline passed before the request was sent.
    pub fn process_until(
        &self,
        request: &rustx_execution_protocol::process::ProcessRequest,
        deadline: std::time::Instant,
    ) -> io::Result<rustx_execution_protocol::process::ProcessReply> {
        self.with_connection(None, false, |connection| {
            connection.process_until(request, deadline)
        })
    }

    pub(crate) fn retry_process_after_lane_loss(
        &self,
        request: &rustx_execution_protocol::process::ProcessRequest,
        error: &io::Error,
    ) -> bool {
        use rustx_execution_protocol::process::ProcessRequest;
        matches!(
            request,
            ProcessRequest::Start { .. }
                | ProcessRequest::StageStdin { .. }
                | ProcessRequest::Query { .. }
                | ProcessRequest::OutputPage { .. }
                | ProcessRequest::BashCapture { .. }
                | ProcessRequest::BashOutputPath { .. }
                | ProcessRequest::BashOutputTail { .. }
                | ProcessRequest::ReleaseOutput { .. }
        ) && rustx_execution_protocol::transport::recoverable_lane_loss(error)
            && self.dispatch_open()
            && match &self.authority {
                EndpointAuthority::Reserved(reserved) => {
                    reserved.binding.may_recover() || reserved.binding.control().is_some()
                }
                EndpointAuthority::Context { .. } | EndpointAuthority::Delegated { .. } => false,
            }
    }

    /// The input owner's final receipt poll waits for data capacity before
    /// leaving the sequence to binding teardown. Called from the blocking
    /// exchange worker under the same absolute wire deadline.
    pub(crate) fn finish_input_receipt_by(
        &self,
        request: &rustx_execution_protocol::process::ProcessRequest,
        deadline: Instant,
    ) -> io::Result<rustx_execution_protocol::process::ProcessReply> {
        self.with_bounded_data_connection(deadline, |connection| {
            connection.process_until(request, deadline)
        })
    }

    /// Bind a Client-verified log to its operation. A path never rebinds.
    pub(crate) fn bind_bash_output(
        &self,
        path: &Path,
        operation: rustx_execution_protocol::process::OperationId,
        conversation: &str,
    ) -> io::Result<()> {
        let binding = (operation, conversation.to_owned());
        let mut outputs = self.bash_outputs.lock().expect("Bash output bindings");
        match outputs.entry(path.to_owned()) {
            std::collections::hash_map::Entry::Occupied(bound) if *bound.get() != binding => Err(
                io::Error::other("the Client published one Bash log for two operations"),
            ),
            std::collections::hash_map::Entry::Occupied(_) => Ok(()),
            std::collections::hash_map::Entry::Vacant(entry) => {
                entry.insert(binding);
                Ok(())
            }
        }
    }

    fn delegated_log(
        &self,
        path: &Path,
        conversation: &str,
    ) -> Result<
        Option<(rustx_execution_protocol::process::OperationId, String)>,
        rustx_execution_server::delegation::Refusal,
    > {
        match self
            .bash_outputs
            .lock()
            .expect("Bash output bindings")
            .get(path)
        {
            Some((operation, owner)) if owner == conversation => {
                Ok(Some((*operation, owner.clone())))
            }
            Some(_) => Err(rustx_execution_server::delegation::Refusal::Denied),
            None => Ok(None),
        }
    }

    /// The operation of a log this binding published, never one derived from the path.
    pub(crate) fn bash_output_key(
        &self,
        path: &Path,
    ) -> io::Result<rustx_execution_protocol::process::ProcessOperationKey> {
        let operation = self
            .bash_outputs
            .lock()
            .expect("Bash output bindings")
            .get(path)
            .map(|(operation, _)| *operation)
            .ok_or_else(|| {
                io::Error::new(
                    io::ErrorKind::NotFound,
                    "Bash output was not published by the current Execution Client binding",
                )
            })?;
        self.process_key(operation)
    }

    pub(crate) fn process_key(
        &self,
        operation: rustx_execution_protocol::process::OperationId,
    ) -> io::Result<rustx_execution_protocol::process::ProcessOperationKey> {
        let admission = self.admission().ok_or_else(|| {
            io::Error::new(
                io::ErrorKind::NotConnected,
                "Session execution unavailable: no admitted Execution Client",
            )
        })?;
        Ok(rustx_execution_protocol::process::ProcessOperationKey {
            incarnation: admission.server_incarnation,
            session: admission.session.clone(),
            instance: admission.instance.clone(),
            generation: admission.generation,
            operation,
        })
    }

    pub(crate) fn agent_process(
        &self,
        request: &rustx_execution_protocol::process::ProcessRequest,
        deadline: Instant,
        admit: impl FnOnce() -> io::Result<()>,
    ) -> io::Result<rustx_execution_protocol::process::ProcessReply> {
        self.with_connection(None, false, |connection| {
            connection.process_admitted(request, deadline, admit)
        })
    }

    /// One bounded, revision-checked range read through the admitted
    /// Client — the first dispatch path on the endpoint.
    ///
    /// At most one synchronous exchange runs per connection: a concurrent
    /// caller gets `WouldBlock` — a bounded busy signal, never an
    /// unbounded wait queue. Without an admitted Client the call is
    /// `NotConnected`. `path` must name a file inside the Session's
    /// reserved workspace lexically: a relative path carries normal
    /// components only, an absolute path must strip the exact reserved
    /// workspace prefix — `..`, `.`, the workspace root itself, an empty
    /// path, and control or NUL bytes are all refused before anything is
    /// sent. The workspace is never canonicalized or statted; the gate
    /// that actually authorizes the send is the binding's live-connection
    /// check inside [`LocalConnection::read_range`], evaluated at dispatch
    /// time rather than by snapshot.
    ///
    /// # Errors
    ///
    /// Returns [`io::ErrorKind::WouldBlock`] while another exchange holds
    /// the connection, [`io::ErrorKind::NotConnected`] before a Client is
    /// admitted, [`io::ErrorKind::PermissionDenied`] for a path outside
    /// the Session's workspace or a revoked/detached binding, and the
    /// typed exchange's own errors for an untruthful or failed read.
    pub fn read_range(
        &self,
        path: &Path,
        offset: u64,
        max_bytes: u32,
        expected_revision: Option<&str>,
    ) -> io::Result<RangeRead> {
        let relative = workspace_relative(self.workspace(), path)?;
        if matches!(self.authority, EndpointAuthority::Context { .. }) {
            let deadline = Instant::now() + PAGE_REQUEST_TIMEOUT;
            return self.with_bounded_data_connection(deadline, |connection| {
                connection.read_range_admitted(
                    &relative,
                    offset,
                    max_bytes,
                    expected_revision,
                    deadline,
                    || Ok(()),
                    || (),
                )
            });
        }
        self.with_connection(None, false, |connection| {
            connection.read_range(&relative, offset, max_bytes, expected_revision)
        })
    }

    /// Capture the bound Workspace document under the same data budget as
    /// other authorized reads. A missing leaf is meaningful only after the
    /// live Client has proved the Workspace directory.
    pub(crate) fn workspace_document(
        &self,
        relative: &Path,
    ) -> io::Result<WorkspaceDocumentSnapshot> {
        self.workspace_document_with_limit(relative, rustx_bounded_file::MAX_RESOURCE_BYTES)
    }

    pub(crate) fn workspace_document_with_limit(
        &self,
        relative: &Path,
        byte_limit: u64,
    ) -> io::Result<WorkspaceDocumentSnapshot> {
        const CAPTURE_BUDGET: std::time::Duration = std::time::Duration::from_secs(5);
        let deadline = Instant::now() + CAPTURE_BUDGET;
        self.with_bounded_data_connection(deadline, |connection| {
            let root = connection.entry_metadata_until(Path::new(""), deadline)?;
            if root.kind != EntryKind::Directory {
                return Err(io::Error::other("Client Workspace root is not a directory"));
            }
            let document = connection.read_bounded_file(relative, byte_limit, deadline, || Ok(()));
            let document = match document {
                Ok(document) => Some(document),
                Err(error) if error.kind() == io::ErrorKind::NotFound => None,
                Err(error) => return Err(error),
            };
            Ok(WorkspaceDocumentSnapshot {
                directory_identity: root.stamp.identity,
                document,
            })
        })
    }

    // Callers run on a blocking thread. Capacity, connection contention and
    // wire I/O share one deadline.
    fn with_bounded_data_connection<T>(
        &self,
        deadline: Instant,
        dispatch: impl FnMut(&mut LocalConnection) -> io::Result<T>,
    ) -> io::Result<T> {
        self.with_bounded_data_connection_cancellable(deadline, None, dispatch)
    }

    fn with_bounded_data_connection_cancellable<T>(
        &self,
        deadline: Instant,
        cancellation: Option<&crate::runtime::CancellationSignal>,
        dispatch: impl FnMut(&mut LocalConnection) -> io::Result<T>,
    ) -> io::Result<T> {
        tokio::runtime::Handle::current().block_on(async {
            let _data = wait_for_execution_permit_cancellable(
                self.data_slots.clone(),
                deadline,
                cancellation,
            )
            .await?;
            self.wait_for_connection_cancellable(deadline, cancellation, dispatch)
                .await
        })
    }

    pub(crate) fn user_skills_inquiry(
        &self,
        request: &rustx_execution_protocol::skills::Request,
        deadline: Instant,
    ) -> io::Result<rustx_execution_protocol::skills::Reply> {
        self.with_bounded_data_connection(deadline, |connection| {
            connection.user_skills_until(request, deadline)
        })
    }

    /// Inspect the Client-visible `~/rustx` root and an optional fresh probe.
    pub(crate) fn inspect_user_skill_root(
        &self,
        probe: Option<String>,
        deadline: Instant,
    ) -> io::Result<(PathBuf, Option<rustx_execution_protocol::skills::Probe>)> {
        match self.user_skills_inquiry(
            &rustx_execution_protocol::skills::Request::Root { probe },
            deadline,
        )? {
            rustx_execution_protocol::skills::Reply::Root { path, probe }
                if self.user_root.get() == Some(&path) =>
            {
                Ok((path, probe))
            }
            _ => Err(io::ErrorKind::InvalidData.into()),
        }
    }

    pub(crate) fn plugin_pair_revision(&self) -> uuid::Uuid {
        if let EndpointAuthority::Context { machine, .. } = &self.authority {
            return machine.plugin_pair_revision();
        }
        *self
            .plugin_pair_revision
            .lock()
            .expect("plugin pair revision")
    }

    pub(crate) fn read_workspace_source<T>(
        &self,
        path: &Path,
        deadline: Instant,
        mut read: impl FnMut(&mut LocalConnection, &Path) -> io::Result<T>,
    ) -> io::Result<T> {
        let relative = workspace_entry(self.workspace(), path)?;
        // Retry lane admission only. The dispatched callback can commit a write.
        self.with_bounded_data_connection(deadline, |connection| Ok(read(connection, &relative)))?
    }

    pub(crate) fn write_workspace_document(
        &self,
        path: &Path,
        bytes: &[u8],
        expected: Option<&str>,
    ) -> io::Result<FileStamp> {
        let lifetime = self.workspace_lifetime();
        self.read_workspace_source(
            path,
            Instant::now() + PAGE_REQUEST_TIMEOUT,
            |connection, relative| {
                let authorize = || {
                    if lifetime.is_cancelled() {
                        Err(io::ErrorKind::NotConnected.into())
                    } else {
                        Ok(())
                    }
                };
                connection.write_file(relative, bytes, expected, |_| authorize())
            },
        )
    }

    pub(crate) fn remove_workspace_document(
        &self,
        path: &Path,
        expected_revision: &str,
    ) -> io::Result<()> {
        let lifetime = self.workspace_lifetime();
        self.read_workspace_source(
            path,
            Instant::now() + PAGE_REQUEST_TIMEOUT,
            |connection, relative| {
                connection.mutate_tree(
                    TreeMutation::RemoveFile {
                        path: relative.to_path_buf(),
                        expected_revision: expected_revision.into(),
                    },
                    || {
                        if lifetime.is_cancelled() {
                            Err(io::ErrorKind::NotConnected.into())
                        } else {
                            Ok(())
                        }
                    },
                )
            },
        )
    }

    pub(crate) fn client_user_root(&self) -> io::Result<&Path> {
        self.user_root
            .get()
            .map(PathBuf::as_path)
            .ok_or_else(|| io::ErrorKind::NotConnected.into())
    }

    pub(crate) const MCP_ENVIRONMENT_BUDGET: std::time::Duration =
        std::time::Duration::from_secs(5);

    pub(crate) fn mcp_environment_by(
        &self,
        request: &rustx_execution_protocol::mcp_environment::Request,
        admission_deadline: Instant,
        cancellation: &crate::runtime::CancellationSignal,
    ) -> io::Result<std::collections::BTreeMap<String, String>> {
        self.with_bounded_data_connection_cancellable(
            admission_deadline,
            Some(cancellation),
            |connection| {
                // Once sent, this exchange must consume its reply before the
                // data lane can serve another request.
                let wire_deadline = Instant::now() + Self::MCP_ENVIRONMENT_BUDGET;
                connection.mcp_environment(request, wire_deadline, || {
                    cancellation
                        .with_active(|| {
                            if Instant::now() >= admission_deadline {
                                Err(execution_wait_timeout())
                            } else {
                                Ok(())
                            }
                        })
                        .ok_or_else(cancelled_before_dispatch)?
                })
            },
        )
    }

    pub(crate) fn managed_python_source(
        &self,
        request: &rustx_execution_protocol::mcp::PythonSourceRequest,
        deadline: Instant,
    ) -> io::Result<rustx_execution_protocol::mcp::PythonSourceReply> {
        self.with_bounded_data_connection(deadline, |connection| {
            connection.python_source_by(request, deadline)
        })
    }

    pub(crate) async fn release_managed_python_source(
        self: Arc<Self>,
        key: rustx_execution_protocol::process::ProcessOperationKey,
    ) {
        use rustx_execution_protocol::mcp::{PythonSourceReply, PythonSourceRequest};

        let request = PythonSourceRequest::Release { key };
        let released = self
            .release_retained_record(RETAINED_RELEASE_WAIT, move |connection, deadline| {
                connection
                    .python_source_by(&request, deadline)
                    .map(|reply| reply == PythonSourceReply::Released)
            })
            .await;
        if released != RetainedRelease::Released {
            self.cut_pair_if_open();
        }
    }

    pub(crate) async fn release_workspace_observation(
        self: Arc<Self>,
        key: rustx_execution_protocol::process::ProcessOperationKey,
    ) {
        use rustx_execution_protocol::changes::{ChangeReply, ChangeRequest};

        let request = ChangeRequest::Release { key };
        let released = self
            .release_retained_record(RETAINED_RELEASE_WAIT, move |connection, deadline| {
                connection
                    .workspace_changes(request.clone(), deadline, || Ok(()))
                    .map(|reply| reply == ChangeReply::Accepted)
            })
            .await;
        if released != RetainedRelease::Released {
            self.cut_pair_if_open();
        }
    }

    async fn release_package_lease(
        self: Arc<Self>,
        collection: rustx_execution_protocol::skills::PackageCollection,
        lease: uuid::Uuid,
        wait: Duration,
    ) {
        use rustx_execution_protocol::skills::{Reply, Request};

        while self.dispatch_open() {
            match self
                .release_retained_record(wait, move |connection, deadline| {
                    connection
                        .package_transfer_until(
                            collection,
                            &Request::ReleaseLease { lease },
                            deadline,
                        )
                        .map(|reply| reply == Reply::LeaseReleased)
                })
                .await
            {
                RetainedRelease::Released => return,
                // A sync can keep the data lane for many acknowledged
                // chunks. Cleanup waits behind it without revoking readers.
                RetainedRelease::Busy => {}
                RetainedRelease::Failed => {
                    self.cut_pair_if_open();
                    return;
                }
            }
        }
    }

    // Release is idempotent on the incarnation that accepted the record.
    // An owner keeps that endpoint through transient capacity and lane loss.
    // If revoke has already closed admission, it owns the remaining cleanup.
    async fn release_retained_record(
        self: &Arc<Self>,
        wait: Duration,
        dispatch: impl Fn(&mut LocalConnection, Instant) -> io::Result<bool> + Send + Sync + 'static,
    ) -> RetainedRelease {
        use rustx_execution_protocol::transport::recoverable_lane_loss;

        let deadline = Instant::now() + wait;
        let _slot = match wait_for_execution_permit(self.data_slots.clone(), deadline).await {
            Ok(slot) => slot,
            Err(error) if error.kind() == io::ErrorKind::TimedOut => return RetainedRelease::Busy,
            Err(_) => return RetainedRelease::Failed,
        };
        let owner = match &self.authority {
            EndpointAuthority::Context { machine, .. } => machine,
            _ => self,
        };
        let dispatch = Arc::new(dispatch);
        let mut pending = RetainedRelease::Busy;
        while Instant::now() < deadline {
            let released = owner.connection_released.notified();
            tokio::pin!(released);
            released.as_mut().enable();
            let endpoint = self.clone();
            let dispatch = dispatch.clone();
            let result = tokio::task::spawn_blocking(move || {
                let exchange_cut = deadline.min(Instant::now() + PAGE_REQUEST_TIMEOUT);
                endpoint.with_retained_connection(|connection| dispatch(connection, exchange_cut))
            })
            .await;
            match result {
                Ok(Ok(true)) => return RetainedRelease::Released,
                Ok(Err(error))
                    if error.kind() == io::ErrorKind::WouldBlock
                        || recoverable_lane_loss(&error) =>
                {
                    pending = if error.kind() == io::ErrorKind::WouldBlock {
                        RetainedRelease::Busy
                    } else {
                        RetainedRelease::Failed
                    };
                    if tokio::time::timeout_at(deadline.into(), released)
                        .await
                        .is_err()
                    {
                        break;
                    }
                }
                _ => return RetainedRelease::Failed,
            }
        }
        pending
    }

    fn with_retained_connection<T>(
        &self,
        dispatch: impl FnOnce(&mut LocalConnection) -> io::Result<T>,
    ) -> io::Result<T> {
        let EndpointAuthority::Context { machine, id, .. } = &self.authority else {
            return self.with_connection_slot(false, dispatch);
        };
        machine.with_pair_slot(false, |connection| {
            if self.lifetime.is_cancelled() || !self.dispatch_open() {
                return Err(io::ErrorKind::PermissionDenied.into());
            }
            if connection.select_context(id).is_err() {
                // Refresh selection from the Client after same-instance lane recovery.
                connection.resume_context(id.clone(), self.workspace.clone())?;
            }
            dispatch(connection)
        })
    }

    pub(crate) fn prepare_managed_python_source(
        &self,
        key: rustx_execution_protocol::process::ProcessOperationKey,
        deadline: Instant,
        cancellation: &crate::runtime::CancellationSignal,
    ) -> io::Result<rustx_execution_protocol::mcp::PythonSourceReply> {
        let request = rustx_execution_protocol::mcp::PythonSourceRequest::Prepare { key };
        self.with_bounded_data_connection_cancellable(deadline, Some(cancellation), |connection| {
            connection.python_source_admitted(&request, deadline, || {
                cancellation
                    .with_active(|| ())
                    .ok_or_else(|| io::ErrorKind::Interrupted.into())
            })
        })
    }

    async fn wait_for_connection<T>(
        &self,
        deadline: Instant,
        dispatch: impl FnMut(&mut LocalConnection) -> io::Result<T>,
    ) -> io::Result<T> {
        self.wait_for_connection_cancellable(deadline, None, dispatch)
            .await
    }

    async fn wait_for_connection_cancellable<T>(
        &self,
        deadline: Instant,
        cancellation: Option<&crate::runtime::CancellationSignal>,
        mut dispatch: impl FnMut(&mut LocalConnection) -> io::Result<T>,
    ) -> io::Result<T> {
        let limit = tokio::time::Instant::from_std(deadline);
        loop {
            let released = self.connection_released.notified();
            tokio::pin!(released);
            released.as_mut().enable();
            if cancellation.is_some_and(crate::runtime::CancellationSignal::is_cancelled) {
                return Err(cancelled_before_dispatch());
            }
            if Instant::now() >= deadline {
                return Err(execution_wait_timeout());
            }
            match self.with_connection_slot(false, &mut dispatch) {
                Err(error) if error.kind() == io::ErrorKind::WouldBlock => {
                    if let Some(signal) = cancellation {
                        tokio::select! {
                            biased;
                            () = signal.cancelled() => return Err(cancelled_before_dispatch()),
                            waited = tokio::time::timeout_at(limit, released) => {
                                waited.map_err(|_| execution_wait_timeout())?;
                            }
                        }
                    } else {
                        tokio::time::timeout_at(limit, released)
                            .await
                            .map_err(|_| execution_wait_timeout())?;
                    }
                }
                result => return result,
            }
        }
    }

    /// The metadata of one entry through the admitted Client — `path`
    /// may name the workspace root itself (the exact reserved absolute
    /// path or a bare `.`), never an embedded `.`/`..`.
    ///
    /// Serializes with every other dispatch on the connection: `path`
    /// gates lexically on the reserved workspace, and the binding's
    /// live-connection check authorizes the send at dispatch time.
    ///
    /// # Errors
    ///
    /// Returns the same gating kinds as [`read_range`](Self::read_range)
    /// and the typed exchange's own errors.
    pub fn entry_metadata(&self, path: &Path) -> io::Result<rustx_confined_fs::FileMetadata> {
        self.with_connection(None, false, |connection| {
            let relative = workspace_entry(self.workspace(), path)?;
            connection.entry_metadata(&relative).map(project_metadata)
        })
    }

    /// One bounded, revision-checked directory page through the admitted
    /// Client — `path` may name the workspace root itself under the same
    /// lexical rule as [`entry_metadata`](Self::entry_metadata).
    ///
    /// # Errors
    ///
    /// Returns the same gating kinds as [`read_range`](Self::read_range)
    /// and the typed exchange's own errors.
    pub fn directory_page(
        &self,
        path: &Path,
        offset: u32,
        limit: u32,
        expected_revision: Option<&str>,
    ) -> io::Result<rustx_confined_fs::DirectoryPage> {
        let relative = workspace_entry(self.workspace(), path)?;
        self.with_connection(None, false, |connection| {
            connection
                .directory_page(&relative, offset, limit, expected_revision)
                .map(project_page)
        })
    }

    /// One bounded logical-text page through the admitted Client — the
    /// complete-line projection the Read tool owns — plus the verified
    /// source stamp. `path` resolves once against the reserved workspace
    /// at dispatch and names a file leaf, never the workspace root.
    ///
    /// Serializes with every other dispatch on the connection: `path`
    /// gates lexically on the reserved workspace, and the binding's
    /// live-connection check authorizes the send at dispatch time. The
    /// reply is trusted only after the connection's page validation; a
    /// semantic refusal — a non-UTF-8 source included — never retires a
    /// healthy connection.
    ///
    /// # Errors
    ///
    /// Returns the same gating kinds as [`read_range`](Self::read_range)
    /// plus [`io::ErrorKind::InvalidInput`] for a zero offset or limit,
    /// [`io::ErrorKind::InvalidData`] for a non-UTF-8 source or an
    /// untruthful page, and the typed exchange's own errors.
    pub fn read_lines(
        &self,
        path: &Path,
        offset: u64,
        limit: Option<u64>,
        expected_revision: Option<&str>,
    ) -> io::Result<(rustx_confined_fs::FileMetadata, rustx_confined_fs::TextPage)> {
        self.with_connection(None, false, |connection| {
            let relative = workspace_relative(self.workspace(), path)?;
            connection
                .read_lines(&relative, offset, limit, expected_revision)
                .map(project_lines)
        })
    }

    /// The conditional write through the admitted Client: `path` resolves
    /// once against the reserved workspace at dispatch, then the whole
    /// prepare–authorize–commit sequence runs on that same connection.
    ///
    /// `path` names the exact file leaf — never the workspace root. The
    /// relative path the gate produces is sent to the Client; it is never
    /// re-parsed or re-opened by the Server after approval — the physical
    /// target the Client retains under its own workspace is the only one
    /// that exists. `authorize` is invoked by the connection with the
    /// prepared original — `Some(&stamp)` for a replace, `None` for a
    /// create-only target — as the caller's last gate before the commit
    /// frame is written.
    ///
    /// # Errors
    ///
    /// Returns the same gating kinds as [`read_range`](Self::read_range)
    /// plus the write path's own: [`io::ErrorKind::Unsupported`] without
    /// the Client's write capability, the `authorize` denial verbatim,
    /// and a `rustx_execution_server::WriteOutcomeUnknown`-downcastable
    /// error once the commit outcome cannot be known.
    pub fn write_file(
        &self,
        path: &Path,
        bytes: &[u8],
        expected_revision: Option<&str>,
        authorize: impl FnOnce(Option<&FileStamp>) -> io::Result<()>,
    ) -> io::Result<rustx_confined_fs::FileMetadata> {
        self.with_connection(None, false, |connection| {
            let relative = workspace_relative(self.workspace(), path)?;
            connection
                .write_file(&relative, bytes, expected_revision, authorize)
                .map(project_stamp)
        })
    }

    pub(crate) fn mutate_tree(
        &self,
        mutation: TreeMutation,
        authorize: impl Fn() -> io::Result<()>,
    ) -> io::Result<()> {
        self.mutate_tree_observed(mutation, authorize, |_, _| {})
    }

    pub(crate) fn mutate_tree_observed(
        &self,
        mut mutation: TreeMutation,
        authorize: impl Fn() -> io::Result<()>,
        report: impl FnMut(
            rustx_execution_protocol::TreeProgress,
            Option<rustx_execution_protocol::ReadError>,
        ),
    ) -> io::Result<()> {
        self.with_connection(None, false, |connection| {
            let workspace = self.workspace();
            match &mut mutation {
                TreeMutation::CreateDirectory { path, .. }
                | TreeMutation::DiscardSkillStage { path, .. }
                | TreeMutation::SetSkillMode { path, .. }
                | TreeMutation::WriteUploadChunk { path, .. }
                | TreeMutation::Remove { path, .. }
                | TreeMutation::RemoveFile { path, .. }
                | TreeMutation::RetireSkill { path, .. } => {
                    *path = confined_relative(workspace, path, |byte| *byte == 0)?;
                }
                TreeMutation::PublishDirectory {
                    source,
                    destination,
                    ..
                }
                | TreeMutation::Move {
                    source,
                    destination,
                }
                | TreeMutation::Copy {
                    source,
                    destination,
                    ..
                } => {
                    *source = workspace_entry(workspace, source)?;
                    *destination = confined_relative(workspace, destination, |byte| *byte == 0)?;
                }
            }
            connection.mutate_tree_observed(mutation, authorize, report)
        })
    }

    pub(crate) fn mutate_upload_tree(&self, mutation: &TreeMutation) -> io::Result<()> {
        let deadline = Instant::now() + PAGE_REQUEST_TIMEOUT;
        let lifetime = self.workspace_lifetime();
        self.with_bounded_data_connection(deadline, |connection| {
            Ok(connection.mutate_tree(mutation.clone(), || {
                if lifetime.is_cancelled() {
                    return Err(io::ErrorKind::NotConnected.into());
                }
                Ok(())
            }))
        })?
    }

    pub(crate) fn upload_metadata(
        &self,
        path: &Path,
    ) -> io::Result<rustx_confined_fs::FileMetadata> {
        self.read_workspace_source(
            path,
            Instant::now() + PAGE_REQUEST_TIMEOUT,
            |connection, path| connection.entry_metadata(path).map(project_metadata),
        )
    }

    pub(crate) fn register_watch(
        &self,
        id: WatchId,
        path: &Path,
        authorize: impl FnOnce() -> io::Result<()>,
    ) -> io::Result<(PathBuf, rustx_execution_server::ControlHandle)> {
        self.with_connection(None, false, |connection| {
            let relative = workspace_entry(self.workspace(), path)?;
            let lane = connection.control().ok_or(io::ErrorKind::NotConnected)?;
            connection.register_watch(id, &relative, authorize)?;
            Ok((relative, lane))
        })
    }

    pub(crate) fn poll_watch(
        &self,
        id: WatchId,
        path: &Path,
        lane: &rustx_execution_server::ControlHandle,
    ) -> io::Result<WatchChange> {
        self.with_connection(None, false, |connection| {
            if connection
                .control()
                .is_some_and(|current| current.same_pair(lane))
            {
                return connection.poll_watch(id, path);
            }
            // Reattachment follows physical retirement of the Client's
            // old watchers, and says nothing about what changed in the gap.
            Ok(WatchChange {
                id,
                changed_paths: Vec::new(),
                resync_required: true,
                retired: true,
            })
        })
    }

    fn revocation_confirmed(&self) -> bool {
        match &self.authority {
            EndpointAuthority::Reserved(reservation) => reservation.binding.revocation_confirmed(),
            EndpointAuthority::Context { machine, .. } => {
                matches!(
                    self.settlement.lock().expect("execution settlement").phase,
                    Settlement::Finished(Ok(()))
                ) || machine.revocation_confirmed()
            }
            EndpointAuthority::Delegated { .. } => false,
        }
    }

    pub(crate) fn stop_watch(
        &self,
        id: WatchId,
        lane: &rustx_execution_server::ControlHandle,
    ) -> io::Result<()> {
        if self.revocation_confirmed() {
            return Ok(());
        }
        let cutoff = Instant::now() + rustx_execution_protocol::transport::CONTROL_COMMAND_TIMEOUT;
        let result = self
            .await_cancellation_lane(cutoff)
            .ok_or(io::ErrorKind::NotConnected)
            .and_then(|control| {
                if control.same_pair(lane) {
                    control
                        .stop_watch_by(id, cutoff)
                        .map_err(|error| error.kind())
                } else {
                    Ok(())
                }
            });
        if result.is_err() && self.revocation_confirmed() {
            return Ok(());
        }
        if result.is_err()
            && let Some(current) = self.control()
        {
            if current.same_pair(lane) {
                self.cut_pair_if_open();
            } else {
                return Ok(());
            }
        }
        result.map_err(Into::into)
    }

    pub(crate) fn sync_config_watch(
        &self,
        watches: &[ConfigWatchSpec],
        authorize: impl FnOnce() -> io::Result<()>,
    ) -> io::Result<(bool, rustx_execution_server::ControlHandle)> {
        self.with_connection(None, false, |connection| {
            let lane = connection.control().ok_or(io::ErrorKind::NotConnected)?;
            let complete = connection.sync_config_watch(watches, authorize)?;
            Ok((complete, lane))
        })
    }

    pub(crate) fn drain_config_watch(
        &self,
        lane: &rustx_execution_server::ControlHandle,
    ) -> io::Result<ConfigWatchBatch> {
        self.with_connection(None, false, |connection| {
            if connection
                .control()
                .is_some_and(|current| current.same_pair(lane))
            {
                return connection.drain_config_watch();
            }
            Err(io::ErrorKind::NotConnected.into())
        })
    }

    pub(crate) fn cancel_config_watch(
        &self,
        lane: &rustx_execution_server::ControlHandle,
    ) -> io::Result<()> {
        if self.revocation_confirmed() {
            return Ok(());
        }
        let cutoff = Instant::now() + rustx_execution_protocol::transport::CONTROL_COMMAND_TIMEOUT;
        let result = self
            .await_cancellation_lane(cutoff)
            .ok_or(io::ErrorKind::NotConnected)
            .and_then(|control| {
                if control.same_pair(lane) {
                    control
                        .cancel_config_watch_by(cutoff)
                        .map_err(|error| error.kind())
                } else {
                    Ok(())
                }
            });
        if result.is_err() && self.revocation_confirmed() {
            return Ok(());
        }
        if result.is_err()
            && let Some(current) = self.control()
        {
            if current.same_pair(lane) {
                self.cut_pair_if_open();
            } else {
                return Ok(());
            }
        }
        result.map_err(Into::into)
    }

    pub(crate) fn with_control_lane<T>(
        &self,
        lane: &rustx_execution_server::ControlHandle,
        publish: impl FnOnce() -> T,
    ) -> Option<T> {
        match &self.authority {
            EndpointAuthority::Reserved(reserved) => {
                reserved.binding.with_control_lane(lane, publish)
            }
            EndpointAuthority::Context {
                machine,
                lane: admitted,
                ..
            } => admitted
                .same_pair(lane)
                .then(|| machine.with_control_lane(lane, publish))
                .flatten(),
            EndpointAuthority::Delegated { control, .. } => control.same_pair(lane).then(publish),
        }
    }

    pub(crate) fn with_live_control_lane<T>(
        &self,
        lane: &rustx_execution_server::ControlHandle,
        publish: impl FnOnce() -> T,
    ) -> Option<T> {
        match &self.authority {
            EndpointAuthority::Reserved(reserved) => {
                reserved.binding.with_live_control_lane(lane, publish)
            }
            EndpointAuthority::Context {
                machine,
                lane: admitted,
                ..
            } => {
                if !admitted.same_pair(lane) {
                    return None;
                }
                self.with_open_dispatch(|| machine.with_live_control_lane(lane, publish))
                    .flatten()
            }
            EndpointAuthority::Delegated { control, .. } => {
                (control.same_pair(lane) && control.is_live()).then(publish)
            }
        }
    }

    /// One bounded logical-text page of a whitelisted document through
    /// the admitted Client — the same complete-line projection the Read
    /// tool owns, decoded by the shared parser policy — plus the verified
    /// source stamp. `path` resolves once against the reserved workspace
    /// at dispatch and names a file leaf, never the workspace root.
    ///
    /// The returned [`rustx_confined_fs::TextPage`]'s `original_bytes` is
    /// the decoded Markdown length — the logical source the line
    /// accounting answers to — not the compressed document's stamped
    /// size, which stays available on the returned stamp.
    ///
    /// # Errors
    ///
    /// Returns the same gating kinds as [`read_lines`](Self::read_lines):
    /// [`io::ErrorKind::Unsupported`] without the Client's document
    /// capability or for a non-whitelisted extension,
    /// [`io::ErrorKind::FileTooLarge`] for an over-cap source, and the
    /// typed decode refusals — a corrupt document or a missing text
    /// layer — as [`io::ErrorKind::InvalidData`].
    pub fn read_document(
        &self,
        path: &Path,
        offset: u64,
        limit: Option<u64>,
        expected_revision: Option<&str>,
    ) -> io::Result<(rustx_confined_fs::FileMetadata, rustx_confined_fs::TextPage)> {
        self.with_connection(None, false, |connection| {
            let relative = workspace_relative(self.workspace(), path)?;
            connection
                .read_document(&relative, offset, limit, expected_revision)
                .map(project_document)
        })
    }

    /// One admitted Agent page dispatch — `document` selects the
    /// whitelisted document decode, `false` the plain text page — for a
    /// caller that already holds the shared `data` budget and the
    /// `writer` permit. Both are retained through settlement: `data` so
    /// the in-flight accounting covers the whole exchange, `writer` so
    /// the next admitted Agent dispatch cannot interleave on the wire.
    ///
    /// The caller is a blocking worker: waiting on the connection lock
    /// is honest serialization — at most one in-flight non-agent
    /// exchange — never a queue. `deadline` is the caller's one absolute
    /// wire budget, carried unchanged into the exchange; `admit` runs
    /// after the request is encoded and the binding's live check passes,
    /// before a single request byte — its error never retires the
    /// connection; `sent` runs after the full frame is written.
    ///
    /// # Errors
    ///
    /// Returns the same gating kinds as [`read_lines`](Self::read_lines)
    /// plus the `admit` error verbatim — a cancelled caller — and
    /// [`io::ErrorKind::TimedOut`] when the deadline lapses, which
    /// retires the connection.
    #[allow(clippy::too_many_arguments)] // one admitted exchange's full context
    fn read_page_admitted(
        &self,
        path: &Path,
        offset: u64,
        limit: Option<u64>,
        document: bool,
        deadline: Instant,
        data: OwnedSemaphorePermit,
        _writer: OwnedSemaphorePermit,
        admit: impl FnOnce() -> io::Result<()>,
        sent: impl FnOnce(),
    ) -> io::Result<rustx_confined_fs::TextPage> {
        self.with_connection(Some(data), true, |connection| {
            let relative = client_file_path(self.workspace(), path, false)?;
            if document {
                connection
                    .read_document_admitted(&relative, offset, limit, None, deadline, admit, sent)
                    .map(project_document)
                    .map(|(_metadata, page)| page)
            } else {
                connection
                    .read_lines_admitted(&relative, offset, limit, None, deadline, admit, sent)
                    .map(project_lines)
                    .map(|(_metadata, page)| page)
            }
        })
    }

    /// One admitted Agent search dispatch — the shared file-universe
    /// traversal rooted at `path` narrowed by `spec` — for a caller that
    /// already holds the shared `data` budget and the `writer` permit,
    /// under the same contract as
    /// [`read_page_admitted`](Self::read_page_admitted). `path` may name
    /// an absolute Client location outside the workspace; the workspace
    /// root itself is a legal search root, unlike page operations.
    ///
    /// # Errors
    ///
    /// Returns the same gating kinds as
    /// [`read_page_admitted`](Self::read_page_admitted).
    #[allow(clippy::too_many_arguments)] // one admitted exchange's full context
    fn search_admitted(
        &self,
        path: &Path,
        spec: &rustx_execution_protocol::SearchSpec,
        deadline: Instant,
        data: OwnedSemaphorePermit,
        _writer: OwnedSemaphorePermit,
        admit: impl FnOnce() -> io::Result<()>,
        sent: impl FnOnce(),
    ) -> io::Result<SearchResult> {
        self.with_connection(Some(data), true, |connection| {
            let relative = client_file_path(self.workspace(), path, true)?;
            connection.search_admitted(&relative, spec, deadline, admit, sent)
        })
    }

    /// The bounded whole-file backing of [`SessionExecutionScope::image_bytes`]:
    /// resolves the already-interpreted absolute `path` once through the
    /// lexical workspace gate, then assembles the file from bounded
    /// `ReadRange` exchanges under the same deadline, permits, and
    /// per-request `with_active` cancellation grant as a page dispatch.
    fn image_bytes_admitted(
        &self,
        path: &Path,
        deadline: Instant,
        data: OwnedSemaphorePermit,
        _writer: OwnedSemaphorePermit,
        cancellation: &ExecutionCancellation,
    ) -> io::Result<Vec<u8>> {
        self.with_connection(Some(data), true, |connection| {
            let relative = client_file_path(self.workspace(), path, false)?;
            connection
                .read_bounded_file(
                    &relative,
                    crate::model::images::MAX_IMAGE_SOURCE_BYTES as u64,
                    deadline,
                    || {
                        cancellation
                            .with_active(|| ())
                            .ok_or_else(cancelled_before_dispatch)
                    },
                )
                .map(|(bytes, _)| bytes)
        })
    }

    /// The admitted prepare half of one Agent write: resolves the
    /// already-interpreted `path` once for the Client, then dispatches
    /// `PrepareWrite` — or
    /// `BeginWrite`/`WriteChunk` for an over-chunk payload — with the
    /// caller's `WriteExpectation` under the shared deadline and
    /// per-request `with_active` cancellation grant. The returned
    /// [`PreparedMutation`] holds no Server-side state: the ticket and
    /// the retained physical target live on the Client, and the caller
    /// later commits or aborts it by ticket.
    #[allow(clippy::too_many_arguments)]
    fn prepare_write_admitted(
        &self,
        path: &Path,
        expectation: &rustx_execution_protocol::WriteExpectation,
        reader: impl std::io::Read,
        len: u64,
        deadline: Instant,
        data: OwnedSemaphorePermit,
        _writer: OwnedSemaphorePermit,
        admit: impl Fn() -> io::Result<()>,
        sent: impl Fn(),
    ) -> io::Result<rustx_execution_server::PreparedMutation> {
        self.with_connection(Some(data), true, |connection| {
            let relative = client_file_path(self.workspace(), path, false)?;
            connection.prepare_write_reader(
                &relative,
                expectation,
                reader,
                len,
                Some(deadline),
                &admit,
                &sent,
            )
        })
    }

    /// The admitted prepare half of one Agent edit — the
    /// [`prepare_write_admitted`](Self::prepare_write_admitted) contract
    /// for a `PrepareEdit` whose typed refusals surface as
    /// `rustx_execution_server::RefusedEdit`-downcastable errors.
    #[allow(clippy::too_many_arguments)]
    fn prepare_edit_admitted(
        &self,
        path: &Path,
        expectation: &rustx_execution_protocol::WriteExpectation,
        replacements: &[rustx_execution_protocol::TextReplacement],
        deadline: Instant,
        data: OwnedSemaphorePermit,
        _writer: OwnedSemaphorePermit,
        admit: impl Fn() -> io::Result<()>,
        sent: impl Fn(),
    ) -> io::Result<rustx_execution_server::PreparedMutation> {
        self.with_connection(Some(data), true, |connection| {
            let relative = client_file_path(self.workspace(), path, false)?;
            connection.prepare_edit(
                &relative,
                expectation,
                replacements,
                Some(deadline),
                &admit,
                &sent,
            )
        })
    }

    /// The admitted commit of one ticketed [`PreparedMutation`] — the
    /// publish crossing itself — under the caller's cancellation grant
    /// and absolute deadline. The `Written` stamp is projected to the
    /// Server-facing `FileMetadata`.
    fn commit_prepared_admitted(
        &self,
        prepared: &rustx_execution_server::PreparedMutation,
        deadline: Instant,
        data: OwnedSemaphorePermit,
        _writer: OwnedSemaphorePermit,
        admit: impl Fn() -> io::Result<()>,
        sent: impl Fn(),
    ) -> io::Result<rustx_confined_fs::FileMetadata> {
        self.with_connection(Some(data), true, |connection| {
            connection
                .commit_prepared(prepared, Some(deadline), &admit, &sent)
                .map(project_stamp)
        })
    }

    /// The admitted abort of one ticketed [`PreparedMutation`]: removes
    /// the Client-side preparation while the binding still admits the
    /// frame.
    fn abort_prepared_admitted(
        &self,
        prepared: &rustx_execution_server::PreparedMutation,
        deadline: Instant,
        data: OwnedSemaphorePermit,
        _writer: OwnedSemaphorePermit,
        admit: impl Fn() -> io::Result<()>,
        sent: impl Fn(),
    ) -> io::Result<()> {
        self.with_connection(Some(data), true, |connection| {
            connection.abort_prepared(prepared, Some(deadline), &admit, &sent)
        })
    }

    /// Serializes one synchronous exchange on the admitted connection:
    /// `WouldBlock` while another dispatch holds it or the shared data
    /// budget is spent — a bounded busy signal, never a queue — and
    /// `NotConnected` before admission. The connection stays locked
    /// across the whole dispatch, so the reply accounting of one
    /// exchange is never interleaved with the next.
    ///
    /// `data_permit` is the caller's already-held share of the
    /// [`MAX_DATA_RECORDS_PER_CONNECTION`] in-flight budget; `None` — a
    /// management dispatch — `try_acquire`s one here and still never
    /// waits. `wait` serializes the one admitted Agent dispatch that
    /// holds the writer permit: it may block on the connection lock at
    /// most one in-flight non-agent exchange rather than busy-failing.
    fn with_connection<T>(
        &self,
        data_permit: Option<OwnedSemaphorePermit>,
        wait: bool,
        dispatch: impl FnOnce(&mut LocalConnection) -> io::Result<T>,
    ) -> io::Result<T> {
        let busy = || io::Error::new(io::ErrorKind::WouldBlock, "execution connection is busy");
        let _data = match data_permit {
            Some(permit) => permit,
            None => self
                .data_slots
                .clone()
                .try_acquire_owned()
                .map_err(|_| busy())?,
        };
        self.with_connection_slot(wait, dispatch)
    }

    fn with_connection_slot<T>(
        &self,
        wait: bool,
        dispatch: impl FnOnce(&mut LocalConnection) -> io::Result<T>,
    ) -> io::Result<T> {
        if let EndpointAuthority::Context {
            machine, id, lane, ..
        } = &self.authority
        {
            // Terminal context cleanup can hold the shared lane while awaiting
            // CloseContext. Callers with closed admission can join it directly.
            if self.lifetime.is_cancelled() || !self.dispatch_open() {
                return Err(io::Error::new(
                    io::ErrorKind::NotConnected,
                    "Session execution unavailable: execution context is closed",
                ));
            }
            return machine.with_pair_slot(wait, |connection| {
                if self.lifetime.is_cancelled()
                    || !self.dispatch_open()
                    || !connection
                        .control()
                        .is_some_and(|current| current.same_pair(lane))
                {
                    return Err(io::Error::new(
                        io::ErrorKind::NotConnected,
                        "Session execution unavailable: execution context is closed",
                    ));
                }
                // The pair's data lock covers both selection and dispatch.
                connection.select_context(id)?;
                dispatch(connection)
            });
        }
        self.with_pair_slot(wait, dispatch)
    }

    fn with_pair_slot<T>(
        &self,
        wait: bool,
        dispatch: impl FnOnce(&mut LocalConnection) -> io::Result<T>,
    ) -> io::Result<T> {
        let mut guard = if wait {
            self.connection
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
        } else {
            match self.connection.try_lock() {
                Ok(guard) => guard,
                Err(TryLockError::WouldBlock) => {
                    return Err(io::Error::new(
                        io::ErrorKind::WouldBlock,
                        "execution connection is busy",
                    ));
                }
                Err(TryLockError::Poisoned(error)) => error.into_inner(),
            }
        };
        let unavailable = match &self.authority {
            EndpointAuthority::Reserved(_) => io::ErrorKind::NotConnected,
            _ => io::ErrorKind::PermissionDenied,
        };
        let slot_was_populated = guard.is_some();
        let result = if !self.dispatch_open() {
            Err(io::Error::new(
                unavailable,
                "execution dispatch admission is closed",
            ))
        } else if let Some(connection) = guard.as_mut().filter(|connection| connection.is_current())
        {
            dispatch(connection)
        } else {
            let recovering = self.user_root.get().is_some()
                && matches!(&self.authority, EndpointAuthority::Reserved(reserved)
                    if reserved.binding.may_recover() || reserved.binding.control().is_some());
            if recovering {
                // The replacement installation wakes waiters. Do not wake
                // a waiting dispatch for its own observation of this gap.
                return Err(io::Error::new(
                    io::ErrorKind::WouldBlock,
                    "execution pair is recovering",
                ));
            }
            Err(if slot_was_populated {
                io::Error::new(unavailable, "execution pair is retired")
            } else {
                io::Error::new(io::ErrorKind::NotConnected, "no client is admitted")
            })
        };
        // Even a terminal check may have held the slot when a contending
        // caller tried to acquire it. Wake that caller to observe the outcome.
        drop(guard);
        self.connection_released.notify_waiters();
        result
    }

    #[cfg(test)]
    pub(crate) fn hold_data_exchange_for_test<T>(&self, hold: impl FnOnce() -> T) -> io::Result<T> {
        self.with_connection(None, true, |_| Ok(hold()))
    }

    #[cfg(test)]
    pub(crate) fn expire_bash_capture_query_for_test(&self) {
        self.test_hooks.lock().unwrap().expire_bash_capture_query = true;
    }

    #[cfg(test)]
    pub(crate) fn take_bash_capture_expiry_for_test(&self) -> bool {
        std::mem::take(&mut self.test_hooks.lock().unwrap().expire_bash_capture_query)
    }

    /// The shared authority binding behind this endpoint — test-facing:
    /// fencing asserts the phase it drove.
    #[cfg(test)]
    fn binding(&self) -> &Binding {
        match &self.authority {
            EndpointAuthority::Context { machine, .. } => machine.binding(),
            _ => &self.reservation().binding,
        }
    }

    fn begin_client_startup(&self) -> Result<ClientStartupOwner<'_>, RuntimeManagerError> {
        let mut state = self.settlement.lock().expect("execution settlement");
        if !matches!(state.phase, Settlement::Open) {
            return Err(RuntimeManagerError::LoadingCancelled);
        }
        if !matches!(state.startup, ClientStartup::Idle) {
            return Err(error("local Client startup already owns the endpoint"));
        }
        state.startup = ClientStartup::Owned;
        Ok(ClientStartupOwner {
            endpoint: self,
            complete: false,
        })
    }

    #[cfg(test)]
    fn install_startup_hooks(&self, hooks: super::super::configuration::ConfigurationHooks) {
        self.test_hooks.lock().unwrap().local_startup = Some(hooks);
    }

    #[cfg(test)]
    async fn reach_startup_hook(&self, point: &'static str) {
        let hooks = self.test_hooks.lock().unwrap().local_startup.clone();
        if let Some(hooks) = hooks {
            tokio::task::spawn_blocking(move || hooks.reach(point))
                .await
                .unwrap();
        }
    }

    fn dispatch_open(&self) -> bool {
        self.with_open_dispatch(|| ()).is_some()
    }

    pub(super) fn with_open_dispatch<T>(&self, publish: impl FnOnce() -> T) -> Option<T> {
        let settlement = self.settlement.lock().expect("execution settlement");
        matches!(settlement.phase, Settlement::Open).then(publish)
    }

    fn close_dispatch(&self) {
        self.close_dispatch_locked(self.settlement.lock().expect("execution settlement"));
    }

    fn close_dispatch_locked(&self, mut settlement: MutexGuard<'_, SettlementState>) {
        self.lifetime.cancel();
        if matches!(settlement.phase, Settlement::Open) {
            if let EndpointAuthority::Reserved(reservation) = &self.authority {
                reservation.binding.begin_revocation();
            }
            settlement.phase = Settlement::Closing;
        }
        self.connection_released.notify_waiters();
    }

    fn close_dispatch_by(&self, cutoff: Instant) {
        self.lifetime.cancel();
        let mut settlement = self.settlement.lock().expect("execution settlement");
        if let EndpointAuthority::Reserved(reservation) = &self.authority {
            reservation.binding.begin_revocation_by(cutoff);
        }
        if matches!(settlement.phase, Settlement::Open) {
            settlement.phase = Settlement::Closing;
        }
        self.settlement_changed.notify_all();
        self.connection_released.notify_waiters();
    }

    pub(crate) async fn settle(self: Arc<Self>) -> io::Result<()> {
        let deadline =
            Instant::now() + rustx_execution_protocol::transport::CONTROL_COMMAND_TIMEOUT;
        tokio::task::spawn_blocking(move || self.fence_connection_by(deadline))
            .await
            .map_err(io::Error::other)?
    }

    fn expire_drain_settlement(&self, attempt: io::Error) -> io::Result<()> {
        let mut state = self.settlement.lock().expect("execution settlement");
        if let Settlement::Finished(outcome) = &state.phase {
            return settlement_result(outcome);
        }
        let binding = &self.reservation().binding;
        let startup_settled = match state.startup {
            ClientStartup::Idle => true,
            ClientStartup::FinishedAt(finished) => binding
                .revocation_cutoff()
                .is_none_or(|cutoff| finished < cutoff),
            ClientStartup::Owned | ClientStartup::Unconfirmed(_) => false,
        };
        if startup_settled && binding.revocation_confirmed() {
            // The receipt met the cutoff. Join any owner still closing
            // the transport and releasing the durable recovery fence.
            if matches!(state.phase, Settlement::Revoking) {
                #[cfg(test)]
                self.settlement_joined.notify_one();
                state = self
                    .settlement_changed
                    .wait_while(state, |state| matches!(state.phase, Settlement::Revoking))
                    .expect("execution settlement");
            }
            if let Settlement::Finished(outcome) = &state.phase {
                return settlement_result(outcome);
            }
            state.phase = Settlement::Revoking;
            drop(state);
            return self.finish_revocation(Ok(()));
        }
        let result = Err(Arc::new(attempt));
        let outcome = settlement_result(&result);
        self.close_transport();
        state.phase = Settlement::Finished(result);
        self.settlement_changed.notify_all();
        self.connection_released.notify_waiters();
        outcome
    }

    pub(super) async fn settle_for_drain(self: Arc<Self>, deadline: Instant) -> io::Result<()> {
        self.close_dispatch_by(deadline);
        let endpoint = self.clone();
        let attempt = tokio::task::spawn_blocking(move || endpoint.fence_connection_by(deadline))
            .await
            .map_err(io::Error::other)?;
        if matches!(self.authority, EndpointAuthority::Context { .. }) {
            return attempt;
        }
        let Err(attempt) = attempt else { return Ok(()) };
        loop {
            let changed = self.connection_released.notified();
            let cutoff = {
                let state = self.settlement.lock().expect("execution settlement");
                if let Settlement::Finished(outcome) = &state.phase {
                    return settlement_result(outcome);
                }
                match self.reservation().binding.revocation_recovery_deadline() {
                    Some(window) => deadline.min(window),
                    None if matches!(state.phase, Settlement::Revoking) => deadline,
                    None => break,
                }
            };
            if tokio::time::timeout_at(tokio::time::Instant::from_std(cutoff), changed)
                .await
                .is_err()
            {
                break;
            }
        }
        tokio::task::spawn_blocking(move || self.expire_drain_settlement(attempt))
            .await
            .map_err(io::Error::other)?
    }

    fn settle_machine_context(
        &self,
        machine: &Self,
        id: &rustx_execution_protocol::machine::ContextId,
        deadline: Instant,
    ) -> io::Result<()> {
        self.lifetime.cancel();
        let mut state = self
            .settlement
            .lock()
            .expect("execution context settlement");
        match &state.phase {
            Settlement::Finished(result) => return settlement_result(result),
            Settlement::Revoking => return self.wait_for_settlement(state, deadline),
            Settlement::Open | Settlement::Closing => state.phase = Settlement::Revoking,
        }
        drop(state);
        // The machine binding authenticates a recovered lane as the same Client.
        // Only cleanup may address an old context through that lane.
        let result = machine
            .with_bounded_data_connection(deadline, |connection| Ok(connection.close_context(id)))
            .and_then(std::convert::identity)
            .or_else(|error| {
                let absent = error.get_ref().is_some_and(|reason| {
                    reason
                        .downcast_ref::<rustx_execution_server::PhysicalError>()
                        .is_some_and(|reason| {
                            reason.0 == rustx_execution_protocol::ReadError::UnknownContext
                        })
                });
                let machine_settled = matches!(
                    machine
                        .settlement
                        .lock()
                        .expect("execution machine settlement")
                        .phase,
                    Settlement::Finished(Ok(()))
                );
                if absent || machine_settled {
                    Ok(())
                } else {
                    Err(error)
                }
            });
        self.settlement
            .lock()
            .expect("execution context settlement")
            .phase = if result.is_ok() {
            Settlement::Finished(Ok(()))
        } else {
            Settlement::Closing
        };
        self.settlement_changed.notify_all();
        result
    }

    /// Own or join this incarnation's terminal settlement. The result
    /// survives deletion cancellation and remains available to Host drain.
    pub(super) fn fence_connection_by(&self, deadline: Instant) -> io::Result<()> {
        if let EndpointAuthority::Context { machine, id, .. } = &self.authority {
            return self.settle_machine_context(machine, id, deadline);
        }
        {
            let binding = &self.reservation().binding;
            let cutoff = || {
                binding
                    .revocation_cutoff()
                    .map_or(deadline, |host| deadline.min(host))
            };
            let mut state = self.settlement.lock().expect("execution settlement");
            if matches!(state.phase, Settlement::Open) {
                binding.begin_revocation();
                state.phase = Settlement::Closing;
            }
            while matches!(state.startup, ClientStartup::Owned)
                && !matches!(state.phase, Settlement::Finished(_))
            {
                let remaining = cutoff().saturating_duration_since(Instant::now());
                if remaining.is_zero() {
                    return Err(io::Error::new(
                        io::ErrorKind::TimedOut,
                        "local Client startup is still settling",
                    ));
                }
                #[cfg(test)]
                self.settlement_joined.notify_one();
                state = self
                    .settlement_changed
                    .wait_timeout(state, remaining)
                    .expect("execution settlement")
                    .0;
            }
            if let Settlement::Finished(result) = &state.phase {
                return settlement_result(result);
            }
            if let ClientStartup::Unconfirmed(failure) = &state.startup {
                let result = Err(failure.clone());
                let outcome = settlement_result(&result);
                self.close_transport();
                state.phase = Settlement::Finished(result);
                self.settlement_changed.notify_all();
                return outcome;
            }
            if matches!(state.startup, ClientStartup::FinishedAt(finished) if finished >= cutoff())
            {
                return Err(io::Error::new(
                    io::ErrorKind::TimedOut,
                    "local Client startup settled after the cutoff",
                ));
            }
            match &state.phase {
                Settlement::Open | Settlement::Closing => {
                    if binding.may_recover() {
                        // A live-instance credential can still identify the
                        // cleanup owner. Keep the durable fence and allow
                        // only the close path to accept its recovery.
                        state.phase = Settlement::Closing;
                        return Err(io::Error::new(
                            io::ErrorKind::NotConnected,
                            "the original instance is detached without physical settlement",
                        ));
                    }
                    state.phase = Settlement::Revoking;
                }
                Settlement::Revoking => return self.wait_for_settlement(state, deadline),
                Settlement::Finished(result) => return settlement_result(result),
            }
        }
        // Startup consumed only time from the caller's cutoff. The control
        // command retains its own shorter deadline once it can be dispatched.
        let command_deadline =
            Instant::now() + rustx_execution_protocol::transport::CONTROL_COMMAND_TIMEOUT;
        let result = self
            .reservation()
            .binding
            .settle_revocation_by(deadline.min(command_deadline));
        self.finish_revocation(result)
    }

    fn finish_revocation(&self, result: io::Result<()>) -> io::Result<()> {
        let result = result
            .and_then(|()| self.close_settled_transport())
            .map_err(Arc::new);
        let outcome = settlement_result(&result);
        let mut state = self.settlement.lock().expect("execution settlement");
        if let Settlement::Finished(existing) = &state.phase {
            return settlement_result(existing);
        }
        state.phase =
            if result.is_err() && self.reservation().binding.awaiting_revocation_recovery() {
                Settlement::Closing
            } else {
                if result.is_err() {
                    self.close_transport();
                }
                Settlement::Finished(result)
            };
        self.settlement_changed.notify_all();
        self.connection_released.notify_waiters();
        outcome
    }

    fn wait_for_settlement(
        &self,
        mut state: std::sync::MutexGuard<'_, SettlementState>,
        deadline: Instant,
    ) -> io::Result<()> {
        loop {
            if let Settlement::Finished(result) = &state.phase {
                return settlement_result(result);
            }
            if matches!(state.phase, Settlement::Closing) {
                return Err(io::Error::new(
                    io::ErrorKind::NotConnected,
                    "Client revocation requires recovery",
                ));
            }
            let remaining = deadline.saturating_duration_since(Instant::now());
            if remaining.is_zero() {
                return Err(io::Error::new(
                    io::ErrorKind::TimedOut,
                    "Client revocation is still in progress",
                ));
            }
            #[cfg(test)]
            self.settlement_joined.notify_one();
            state = self
                .settlement_changed
                .wait_timeout(state, remaining)
                .expect("execution settlement")
                .0;
        }
    }

    fn close_settled_transport(&self) -> io::Result<()> {
        #[cfg(test)]
        {
            let gate = self
                .test_hooks
                .lock()
                .unwrap()
                .before_settlement_cleanup
                .take();
            if let Some((entered, resume)) = gate {
                let _ = entered.send(());
                let _ = resume.recv();
            }
        }
        self.close_transport();
        if let Some(fence) = &self.recovery_fence {
            self.reservation().binding.release_recovery_fence(fence)?;
        }
        Ok(())
    }

    fn close_transport(&self) {
        let binding = &self.reservation().binding;
        let fenced = binding.fence();
        self.accept_stop.cancel();
        // Close an idle stored pair in order. A newly paired Client may
        // still be opening its context while an older pair occupies the slot.
        if let Ok(mut guard) = self.connection.try_lock()
            && let Some(connection) = guard.as_mut()
        {
            connection.close();
        }
        // Interrupt every fenced lane, including an opening context or an
        // in-flight request that owns the slot.
        fenced.shutdown();
        self.connection_released.notify_waiters();
    }

    /// Called only by the owner of the reaped local helper. Terminal wire
    /// results and the helper's exit status supply no replacement authority.
    #[cfg(target_os = "linux")]
    fn retire_dead_local_domain(&self) -> io::Result<()> {
        let mut state = self.settlement.lock().expect("execution settlement");
        if matches!(state.phase, Settlement::Finished(Ok(()))) {
            return Ok(());
        }
        if matches!(state.phase, Settlement::Revoking) {
            let previous = self.wait_for_settlement(
                state,
                Instant::now() + rustx_execution_protocol::transport::CONTROL_COMMAND_TIMEOUT,
            );
            state = self.settlement.lock().expect("execution settlement");
            if previous.is_ok() || matches!(state.phase, Settlement::Revoking) {
                return previous;
            }
        }
        state.phase = Settlement::Revoking;
        drop(state);
        self.close_transport();
        let result = self
            .recovery_fence
            .as_ref()
            .ok_or_else(|| io::Error::other("local domain has no durable owner"))
            .and_then(|fence| self.reservation().binding.release_local_domain(fence))
            .map_err(Arc::new);
        let outcome = settlement_result(&result);
        self.settlement.lock().expect("execution settlement").phase = Settlement::Finished(result);
        self.settlement_changed.notify_all();
        outcome
    }

    /// Delivers one keyed cancellation on the control lane under one absolute
    /// `deadline` (queue wait and receipt included) and fails closed. Unless
    /// `reconciled` proves there is no operation left to cancel, an undeliverable or
    /// `Unknown` cancellation cuts the pair at once: the binding is fenced and
    /// its sockets shut without waiting on any in-flight data exchange. A
    /// delivered, known disposition keeps the pair live. A receipt is never
    /// containment — the caller still waits for the Client's settled snapshot.
    pub fn cancel_operation(
        &self,
        key: &rustx_execution_protocol::process::ProcessOperationKey,
        deadline: std::time::Instant,
        reconciled: impl Fn() -> bool,
    ) {
        if reconciled() {
            return;
        }
        while let Some(control) = self.await_cancellation_lane(deadline) {
            match control.cancel_process_by(key, deadline) {
                Ok(rustx_execution_protocol::ProcessCancelDisposition::Unknown) => break,
                Ok(_) => return,
                // Losing a cancellation receipt may leave the requested
                // operation cancelled already. A new lane can ask about the
                // exact same key, with the original deadline still in force.
                Err(error)
                    if Instant::now() < deadline
                        && rustx_execution_protocol::transport::recoverable_lane_loss(&error)
                        && self
                            .control()
                            .is_none_or(|current| !current.same_pair(&control)) =>
                {
                    if reconciled() {
                        return;
                    }
                }
                Err(_) => break,
            }
        }
        if !reconciled() {
            self.cut_pair_if_open();
        }
    }

    fn await_cancellation_lane(
        &self,
        deadline: Instant,
    ) -> Option<rustx_execution_server::ControlHandle> {
        let EndpointAuthority::Reserved(reserved) = &self.authority else {
            return self.control();
        };
        if let Some(control) = self.control() {
            return Some(control);
        }
        let runtime = tokio::runtime::Handle::try_current().ok()?;
        runtime.block_on(async {
            loop {
                let installed = self.connection_released.notified();
                if let Some(control) = self.control() {
                    return Some(control);
                }
                if !self.dispatch_open() || !reserved.binding.may_recover() {
                    return None;
                }
                tokio::time::timeout_at(tokio::time::Instant::from_std(deadline), installed)
                    .await
                    .ok()?;
            }
        })
    }

    /// Dispose of a private Bash capture under the original binding. If
    /// capacity or an exact receipt cannot be obtained, retire the pair so
    /// the Client's binding teardown owns the outstanding capture.
    pub(crate) async fn discard_bash_capture(
        self: Arc<Self>,
        key: rustx_execution_protocol::process::ProcessOperationKey,
    ) {
        let deadline = Instant::now() + rustx_execution_protocol::transport::PAGE_REQUEST_TIMEOUT;
        let _ =
            tokio::task::spawn_blocking(move || self.discard_bash_capture_by(key, deadline)).await;
    }

    fn discard_bash_capture_by(
        &self,
        key: rustx_execution_protocol::process::ProcessOperationKey,
        deadline: Instant,
    ) {
        use rustx_execution_protocol::process::{ProcessReply, ProcessRequest};
        if !self.dispatch_open() {
            return;
        }
        let request = ProcessRequest::DiscardBashOutput { key };
        let exchange = || {
            self.with_bounded_data_connection(deadline, |connection| {
                connection.process_until(&request, deadline)
            })
        };
        let mut reply = exchange();
        // Conflict confirms the Client retained the file for this identity.
        // Keep the original deadline and never retry an uncertain exchange.
        if matches!(reply, Ok(ProcessReply::Conflict { .. })) {
            reply = exchange();
        }
        if !matches!(reply, Ok(ProcessReply::OutputReleased { .. })) {
            self.cut_pair_if_open();
        }
    }

    /// A local cleanup failure can retire an active pair. Once terminal
    /// settlement owns it, that owner needs the control lane for Revoke.
    pub(crate) fn cut_pair_if_open(&self) {
        let state = self.settlement.lock().expect("execution settlement");
        if matches!(state.phase, Settlement::Open) {
            self.cut_pair_locked(state);
        }
    }

    /// A child reports successful cleanup only after its own receipts or the
    /// physical binding's terminal settlement. The decision to fence a live
    /// pair is serialized with the terminal owner's claim.
    fn finish_child_cleanup(&self, deadline: Instant) -> io::Result<()> {
        let state = self.settlement.lock().expect("execution settlement");
        if matches!(state.phase, Settlement::Open) {
            self.cut_pair_locked(state);
            return Err(io::Error::other(
                "child execution cleanup remains unconfirmed",
            ));
        }
        self.wait_for_settlement(state, deadline)
    }

    #[cfg(test)]
    pub(crate) fn writer_for_test(&self) -> Arc<Semaphore> {
        self.agent_writer.clone()
    }

    #[cfg(test)]
    pub(crate) fn available_data_for_test(&self) -> usize {
        self.data_slots.available_permits()
    }

    #[cfg(test)]
    pub(crate) fn watch_prepared_cleanup_for_test(
        &self,
        ticket: rustx_execution_protocol::DecimalU64,
    ) -> tokio::sync::oneshot::Receiver<()> {
        let (send, done) = tokio::sync::oneshot::channel();
        self.test_hooks
            .lock()
            .unwrap()
            .preparation_cleanup
            .insert(ticket, send);
        done
    }

    #[cfg(test)]
    pub(crate) fn hold_cancel_mutation_fence_for_test(
        &self,
        ticket: rustx_execution_protocol::DecimalU64,
    ) -> CancelMutationFenceTest {
        let (ready, decision_ready) = tokio::sync::oneshot::channel();
        let (resume, parked) = tokio::sync::oneshot::channel();
        let (done, decision_done) = tokio::sync::oneshot::channel();
        self.test_hooks.lock().unwrap().cancel_fence.insert(
            ticket,
            CancelFenceHook {
                ready,
                resume: parked,
                done,
            },
        );
        CancelMutationFenceTest {
            decision_ready,
            resume,
            decision_done,
        }
    }

    #[cfg(test)]
    fn prepared_cleanup_completed_for_test(&self, ticket: rustx_execution_protocol::DecimalU64) {
        if let Some(done) = self
            .test_hooks
            .lock()
            .unwrap()
            .preparation_cleanup
            .remove(&ticket)
        {
            let _ = done.send(());
        }
    }

    #[cfg(test)]
    async fn pause_cancel_mutation_fence_for_test(
        &self,
        ticket: rustx_execution_protocol::DecimalU64,
        disposition: Option<rustx_execution_protocol::CancelDisposition>,
    ) -> Option<tokio::sync::oneshot::Sender<()>> {
        let gate = self.test_hooks.lock().unwrap().cancel_fence.remove(&ticket);
        let CancelFenceHook {
            ready,
            resume,
            done,
        } = gate?;
        ready.send(disposition).unwrap();
        resume.await.unwrap();
        Some(done)
    }

    #[cfg(test)]
    pub(crate) fn cut_pair(&self) {
        self.cut_pair_locked(self.settlement.lock().expect("execution settlement"));
    }

    /// Fence the current execution owner without taking the data lock.
    fn cut_pair_locked(&self, state: MutexGuard<'_, SettlementState>) {
        match &self.authority {
            EndpointAuthority::Reserved(reservation) => reservation.binding.fence().shutdown(),
            EndpointAuthority::Context { endpoint, .. } => {
                self.close_dispatch_locked(state);
                if let Some(endpoint) = endpoint.upgrade()
                    && let Ok(runtime) = tokio::runtime::Handle::try_current()
                {
                    runtime.spawn(async move {
                        if let Err(error) = endpoint.settle().await {
                            tracing::warn!(%error, "execution context settlement is unconfirmed");
                        }
                    });
                }
            }
            EndpointAuthority::Delegated { shutdown, .. } => shutdown.shutdown(),
        }
    }

    /// Retires the one admitted connection so its Client clears every
    /// live preparation on drop: the fail-closed answer when a cleanup
    /// abort cannot be delivered — capacity is never advertised as free
    /// while a ticket may still be stranded on the Client.
    ///
    /// # Panics
    ///
    /// Panics if a Session context's settlement mutex is poisoned.
    pub fn retire_connection(&self) {
        if matches!(self.authority, EndpointAuthority::Context { .. }) {
            self.cut_pair_locked(self.settlement.lock().expect("execution settlement"));
            return;
        }
        let mut guard = self
            .connection
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if let Some(mut connection) = guard.take() {
            connection.disconnect();
        }
        drop(guard);
        self.connection_released.notify_waiters();
    }

    #[cfg(test)]
    pub(crate) fn detach_live_pair_for_test(self: &Arc<Self>) {
        let machine = self.machine_pair_owner();
        let id = machine
            .connection
            .lock()
            .expect("execution connection")
            .as_ref()
            .expect("live data lane")
            .connection_id()
            .clone();
        machine.reservation().binding.disconnect(&id);
    }
}

impl Drop for LocalExecutionEndpoint {
    fn drop(&mut self) {
        self.accept_stop.cancel();
    }
}

/// The ticketed [`PreparedMutation`](rustx_execution_server::PreparedMutation)
/// built inside the blocking worker: it owns the validated reply *and*
/// its cleanup from the instant it exists, so a discarded result — a
/// waiter cancelled mid-dispatch, a failed handoff — never strands the
/// ticket. [`take`](OwnedPrepared::take) hands the ticket to the caller
/// and disarms; any other drop runs the abort on a short-lived detached
/// thread. When the abort cannot reach the Client — a full budget, a
/// dead connection — the guard fails closed by retiring the connection
/// so the Client's drop clears the stranded ticket, instead of
/// advertising capacity that was never cleaned.
struct OwnedPrepared {
    prepared: rustx_execution_server::PreparedMutation,
    endpoint: Arc<LocalExecutionEndpoint>,
    live: bool,
}

impl OwnedPrepared {
    fn take(mut self) -> rustx_execution_server::PreparedMutation {
        self.live = false;
        self.prepared.clone()
    }
}

impl Drop for OwnedPrepared {
    fn drop(&mut self) {
        if !self.live {
            return;
        }
        let endpoint = self.endpoint.clone();
        let prepared = self.prepared.clone();
        let deadline = Instant::now() + PAGE_REQUEST_TIMEOUT;
        let Ok(runtime) = tokio::runtime::Handle::try_current() else {
            endpoint.cut_pair_if_open();
            #[cfg(test)]
            endpoint.prepared_cleanup_completed_for_test(prepared.ticket);
            return;
        };
        runtime.spawn(async move {
            if endpoint.dispatch_open()
                && endpoint
                    .cleanup_prepared(&prepared, deadline)
                    .await
                    .is_err()
            {
                endpoint.cut_pair_if_open();
            }
            #[cfg(test)]
            endpoint.prepared_cleanup_completed_for_test(prepared.ticket);
        });
    }
}

fn execution_wait_timeout() -> io::Error {
    io::Error::new(io::ErrorKind::TimedOut, "execution data request timed out")
}

async fn wait_for_execution_permit(
    slots: Arc<Semaphore>,
    deadline: Instant,
) -> io::Result<OwnedSemaphorePermit> {
    tokio::time::timeout_at(
        tokio::time::Instant::from_std(deadline),
        slots.acquire_owned(),
    )
    .await
    .map_err(|_| execution_wait_timeout())?
    .map_err(|_| io::ErrorKind::NotConnected.into())
}

async fn wait_for_execution_permit_cancellable(
    slots: Arc<Semaphore>,
    deadline: Instant,
    cancellation: Option<&crate::runtime::CancellationSignal>,
) -> io::Result<OwnedSemaphorePermit> {
    let Some(signal) = cancellation else {
        return wait_for_execution_permit(slots, deadline).await;
    };
    if signal.is_cancelled() {
        return Err(cancelled_before_dispatch());
    }
    tokio::select! {
        biased;
        () = signal.cancelled() => Err(cancelled_before_dispatch()),
        permit = wait_for_execution_permit(slots, deadline) => permit,
    }
}

impl LocalExecutionEndpoint {
    async fn cleanup_prepared(
        self: &Arc<Self>,
        prepared: &rustx_execution_server::PreparedMutation,
        deadline: Instant,
    ) -> io::Result<()> {
        let data = wait_for_execution_permit(self.data_slots.clone(), deadline).await?;
        let writer = wait_for_execution_permit(self.agent_writer.clone(), deadline).await?;
        let endpoint = self.clone();
        let prepared = prepared.clone();
        let runtime = tokio::runtime::Handle::current();
        tokio::task::spawn_blocking(move || {
            let (_data, _writer) = (data, writer);
            runtime.block_on(endpoint.wait_for_connection(deadline, |connection| {
                connection.abort_prepared(&prepared, Some(deadline), &|| Ok(()), &|| ())
            }))
        })
        .await
        .map_err(io::Error::other)?
    }
}

/// Resolves `path` to a workspace-relative file target, purely lexically:
/// the workspace is the exact prefix the binding reserved, never
/// canonicalized or statted. A relative path must be normal components
/// only; an absolute path must strip the reserved workspace exactly —
/// `..` or `.` anywhere (including after the prefix), the workspace
/// root itself, an empty path, and any control or NUL byte are refused.
fn workspace_relative(workspace: &Path, path: &Path) -> io::Result<PathBuf> {
    confined_relative(workspace, path, u8::is_ascii_control)
}

/// File tools can also name absolute Client paths outside the workspace.
/// Keep workspace paths relative to preserve the retained workspace anchor;
/// an external absolute path is passed to the Client without consulting the
/// Server filesystem. The Client opens it component by component from `/`.
fn client_file_path(workspace: &Path, path: &Path, allow_root: bool) -> io::Result<PathBuf> {
    let denied = || io::Error::new(io::ErrorKind::PermissionDenied, "invalid Client file path");
    let raw = path.as_os_str().as_bytes();
    if raw.is_empty()
        || raw.contains(&0)
        || raw
            .split(|byte| *byte == b'/')
            .any(|segment| segment == b"." || segment == b"..")
    {
        return Err(denied());
    }
    if path.is_absolute() {
        if let Ok(relative) = path.strip_prefix(workspace) {
            if relative.as_os_str().is_empty() && !allow_root {
                return Err(denied());
            }
            return Ok(relative.to_path_buf());
        }
        if path == Path::new("/") && !allow_root {
            return Err(denied());
        }
        return Ok(path.to_path_buf());
    }
    if path
        .components()
        .all(|part| matches!(part, Component::Normal(_)))
    {
        return Ok(path.to_path_buf());
    }
    Err(denied())
}

fn confined_relative(
    workspace: &Path,
    path: &Path,
    forbidden: fn(&u8) -> bool,
) -> io::Result<PathBuf> {
    let denied = || {
        io::Error::new(
            io::ErrorKind::PermissionDenied,
            "path is outside the Session workspace",
        )
    };
    // `components()`/`strip_prefix()` silently normalize interior `.` and
    // repeated separators, so the raw spelling is checked first: no `.`
    // or `..` segment and no byte the calling operation disallows.
    let raw = path.as_os_str().as_bytes();
    if raw.is_empty()
        || raw.iter().any(forbidden)
        || raw
            .split(|byte| *byte == b'/')
            .any(|segment| segment == b"." || segment == b"..")
    {
        return Err(denied());
    }
    let relative = if path.is_absolute() {
        path.strip_prefix(workspace).map_err(|_| denied())?
    } else {
        path
    };
    let mut has_file = false;
    for component in relative.components() {
        let Component::Normal(_) = component else {
            return Err(denied());
        };
        has_file = true;
    }
    if !has_file {
        return Err(denied());
    }
    Ok(relative.to_path_buf())
}

/// `workspace_relative` for the query operations, which may name the
/// workspace root itself: only the exact reserved absolute path or a
/// bare `.` spell the root — an embedded `.`/`..` anywhere is still
/// refused. The result is the empty relative path the Client reads as
/// "the root itself".
pub(crate) fn workspace_entry(workspace: &Path, path: &Path) -> io::Result<PathBuf> {
    if path.as_os_str() == workspace.as_os_str() || path.as_os_str().as_bytes() == b"." {
        return Ok(PathBuf::new());
    }
    confined_relative(workspace, path, |byte| *byte == 0)
}

/// Projects a verified wire `FileStamp` onto the shared product shape —
/// used by replies whose wire file type is implicitly regular.
fn project_stamp(stamp: FileStamp) -> rustx_confined_fs::FileMetadata {
    rustx_confined_fs::FileMetadata {
        is_directory: false,
        is_file: true,
        is_symlink: false,
        mode: 0,
        size: stamp.size.get(),
        revision: stamp.revision,
        identity: stamp.identity,
        modified_at_ms: stamp.modified_at_ms,
    }
}

/// Projects a validated wire stamp onto the shared product shape —
/// the kind becomes the boolean triple the wire contract carries.
fn project_metadata(entry: EntryStamp) -> rustx_confined_fs::FileMetadata {
    rustx_confined_fs::FileMetadata {
        is_directory: entry.kind == EntryKind::Directory,
        is_file: entry.kind == EntryKind::RegularFile,
        is_symlink: entry.kind == EntryKind::Symlink,
        mode: entry.mode,
        size: entry.stamp.size.get(),
        revision: entry.stamp.revision,
        identity: entry.stamp.identity,
        modified_at_ms: entry.stamp.modified_at_ms,
    }
}

fn project_line_end(end: rustx_execution_protocol::LineEnd) -> rustx_confined_fs::PageEnd {
    use rustx_confined_fs::PageEnd;
    use rustx_execution_protocol::LineEnd;

    match end {
        LineEnd::Complete => PageEnd::Complete,
        LineEnd::RequestedLimit => PageEnd::RequestedLimit,
        LineEnd::LineLimit => PageEnd::LineLimit,
        LineEnd::ByteLimit => PageEnd::ByteLimit,
        LineEnd::FirstLineTooLarge { bytes } => PageEnd::FirstLineTooLarge { bytes: bytes.get() },
        LineEnd::OffsetPastEnd => PageEnd::OffsetPastEnd,
    }
}

/// Projects a validated wire text page onto the shared product shape —
/// the wire `LineEnd` mirrors the scanner's [`rustx_confined_fs::PageEnd`]
/// one to one, and the stamped source size is the page's original bytes.
fn project_lines(
    page: LinesPage,
) -> (rustx_confined_fs::FileMetadata, rustx_confined_fs::TextPage) {
    let metadata = project_stamp(page.metadata);
    let page = rustx_confined_fs::TextPage {
        text: page.text,
        total_lines: page.total_lines,
        original_bytes: metadata.size,
        shown_lines: page.shown_lines,
        end: project_line_end(page.end),
    };
    (metadata, page)
}

/// Projects a validated wire document page onto the shared product
/// shape — `source` becomes the entry stamp while `logical_bytes`, the
/// decoded Markdown length, is the page's original bytes.
fn project_document(
    page: DocumentPage,
) -> (rustx_confined_fs::FileMetadata, rustx_confined_fs::TextPage) {
    let metadata = project_stamp(page.source);
    let page = rustx_confined_fs::TextPage {
        text: page.text,
        total_lines: page.total_lines,
        original_bytes: page.logical_bytes,
        shown_lines: page.shown_lines,
        end: project_line_end(page.end),
    };
    (metadata, page)
}

/// Projects a validated wire page onto the shared product shape.
fn project_page(listing: DirectoryListing) -> rustx_confined_fs::DirectoryPage {
    rustx_confined_fs::DirectoryPage {
        entries: listing
            .entries
            .into_iter()
            .map(|entry| rustx_confined_fs::DirectoryEntry {
                file_name: entry.name,
                metadata: project_metadata(entry.metadata),
            })
            .collect(),
        next_offset: listing
            .next_offset
            .map(|offset| usize::try_from(offset).expect("u32 cursor fits usize")),
        revision: listing.revision,
    }
}

impl std::fmt::Debug for LocalExecutionEndpoint {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("LocalExecutionEndpoint")
            .field("workspace", &self.workspace)
            .finish_non_exhaustive()
    }
}

/// A dispatch route to one Session's execution endpoint.
///
/// Normal runtime scopes hold the claim registry weakly. Delegation and
/// finite management work can retain one exact endpoint through settlement.
/// Holding either scope grants no admission. Dispatch still uses the
/// binding's live-connection check.
#[derive(Clone)]
pub struct SessionExecutionScope {
    session: SessionId,
    route: ExecutionRoute,
}

#[derive(Clone)]
enum ExecutionRoute {
    Registry(Weak<SessionExecutionRegistry>),
    Fixed(Arc<LocalExecutionEndpoint>),
}

enum DataCapacity {
    Immediate,
    WaitForSlot,
}

#[derive(PartialEq, Eq)]
pub(crate) struct WorkspaceDocumentSnapshot {
    pub(crate) directory_identity: String,
    pub(crate) document: Option<(Vec<u8>, FileStamp)>,
}

impl SessionExecutionScope {
    pub(crate) fn for_client(session: SessionId, endpoint: Arc<LocalExecutionEndpoint>) -> Self {
        Self {
            session,
            route: ExecutionRoute::Fixed(endpoint),
        }
    }
    /// Freeze a finite management operation to its admitted generation.
    pub(crate) fn pin(&self) -> io::Result<Self> {
        Ok(Self {
            session: self.session.clone(),
            route: ExecutionRoute::Fixed(self.endpoint()?),
        })
    }

    pub(crate) fn delegated_work(
        &self,
    ) -> Option<rustx_execution_server::delegation::DelegatedWork> {
        if let ExecutionRoute::Fixed(endpoint) = &self.route
            && let EndpointAuthority::Delegated { work, .. } = &endpoint.authority
        {
            return Some(work.clone());
        }
        None
    }

    /// The Session's published endpoint, resolved at dispatch time — a
    /// lookup, never a claim. An absent, preparing, fenced, or dropped
    /// endpoint is `NotConnected`; the scope itself is never proof of
    /// admission.
    pub(crate) fn endpoint(&self) -> io::Result<Arc<LocalExecutionEndpoint>> {
        let unavailable = || {
            io::Error::new(
                io::ErrorKind::NotConnected,
                "Session execution unavailable: no admitted Execution Client",
            )
        };
        match &self.route {
            ExecutionRoute::Registry(registry) => registry
                .upgrade()
                .ok_or_else(unavailable)?
                .endpoint(&self.session)
                .map_err(|_| unavailable()),
            ExecutionRoute::Fixed(endpoint) => Ok(Arc::clone(endpoint)),
        }
    }

    pub(crate) async fn resolve_bash_output(
        &self,
        path: &Path,
        cancellation: &ExecutionCancellation,
    ) -> io::Result<Option<crate::tools::native::BashOutputLocator>> {
        let Some(locator) = crate::tools::native::bash_operation_at(path) else {
            return Ok(None);
        };
        let endpoint = self.endpoint()?;
        if endpoint
            .bash_outputs
            .lock()
            .expect("Bash output bindings")
            .contains_key(path)
        {
            return Ok(Some(locator));
        }
        // Only the Client knows its private temporary root. An unbound path
        // may be an ordinary copy, even outside the workspace.
        if !matches!(endpoint.authority, EndpointAuthority::Delegated { .. }) {
            return Ok(None);
        }
        let path = path.to_owned();
        Self::dispatch_data_on(
            endpoint,
            cancellation,
            DataCapacity::Immediate,
            Instant::now() + PAGE_REQUEST_TIMEOUT,
            move |endpoint, data, _writer, deadline, _cancel| {
                let operation = endpoint.with_connection(Some(data), true, |connection| {
                    connection.delegated_bash_output(path.clone(), deadline)
                })?;
                if let Some((operation, conversation)) = operation {
                    endpoint.bind_bash_output(&path, operation, &conversation)?;
                    Ok(Some(locator))
                } else {
                    Ok(None)
                }
            },
        )
        .await
    }

    pub(crate) async fn read_bash_output(
        &self,
        operation: crate::tools::native::BashOutputLocator,
        conversation: String,
        offset: u64,
        limit: Option<u64>,
        cancellation: &ExecutionCancellation,
    ) -> io::Result<rustx_confined_fs::TextPage> {
        self.inspect_bash_output(
            operation,
            move |key| rustx_execution_protocol::ClientRequest::ReadBashOutput {
                key,
                conversation,
                offset: offset.into(),
                limit: limit.map(Into::into),
            },
            cancellation,
        )
        .await
        .map(|page| match page {
            rustx_execution_server::ContinuationPage::Lines(lines) => project_lines(lines).1,
            _ => {
                unreachable!("validated Bash Read reply")
            }
        })
    }

    pub(crate) async fn inspect_bash_output(
        &self,
        operation: crate::tools::native::BashOutputLocator,
        request: impl FnOnce(
            rustx_execution_protocol::process::ProcessOperationKey,
        ) -> rustx_execution_protocol::ClientRequest
        + Send
        + 'static,
        cancellation: &ExecutionCancellation,
    ) -> io::Result<rustx_execution_server::ContinuationPage> {
        self.dispatch_data(
            cancellation,
            DataCapacity::Immediate,
            move |endpoint, data, writer, deadline, cancellation| {
                let _writer = writer;
                let key = operation.key_for(&endpoint)?;
                endpoint.with_connection(Some(data), true, |connection| {
                    connection.inspect_output(&request(key), deadline, move || {
                        cancellation
                            .with_active(|| ())
                            .ok_or_else(cancelled_before_dispatch)
                    })
                })
            },
        )
        .await
    }

    /// One bounded logical-text page of `path` through the Session's
    /// admitted Client — `document` selects the whitelisted structured
    /// document decode, `false` the plain text scan. `path` is the
    /// already-interpreted absolute target; the endpoint's lexical
    /// workspace gate resolves it once, and the verified page is returned
    /// with the source stamp discarded after validation.
    ///
    /// Admission is one shared budget: at most
    /// [`MAX_DATA_RECORDS_PER_CONNECTION`] data exchanges — Agent pages
    /// and management queries together — may be queued or in flight on
    /// the connection; a full budget is `WouldBlock`, never an unbounded
    /// queue. An admitted dispatch then waits for the single writer
    /// permit on the async side under one absolute
    /// [`PAGE_REQUEST_TIMEOUT`] deadline and biased cancellation — the
    /// wait holds no blocking-pool thread. The synchronous exchange runs
    /// on the blocking pool with both permits retained through
    /// settlement; cancellation is linearized by `with_active` inside
    /// the exchange's admit gate — after the request is encoded and the
    /// binding's live check passes, before the first request byte — and
    /// by the biased race afterwards: a cancelled post-dispatch exchange
    /// is still awaited to wire settlement (or the deadline) so the
    /// reply accounting is never abandoned.
    ///
    /// # Errors
    ///
    /// Returns `NotConnected` when the Session has no live endpoint,
    /// `WouldBlock` for an immediate request when the shared data budget is full,
    /// `io::ErrorKind::Interrupted` when cancellation wins any cut,
    /// `io::ErrorKind::TimedOut` when the absolute deadline lapses, and
    /// the endpoint's own gating and typed-exchange errors otherwise —
    /// including the `rustx_execution_server::PhysicalError`-downcastable
    /// refusal of a semantic source failure.
    pub(crate) async fn read_page(
        &self,
        path: &Path,
        offset: u64,
        limit: Option<u64>,
        document: bool,
        cancellation: &ExecutionCancellation,
    ) -> io::Result<rustx_confined_fs::TextPage> {
        let worker_path = path.to_path_buf();
        self.dispatch_data(
            cancellation,
            DataCapacity::Immediate,
            move |endpoint, data, writer, deadline, worker_cancellation| {
                #[cfg(test)]
                let admit_path = worker_path.clone();
                #[cfg(test)]
                let sent_path = worker_path.clone();
                #[cfg(test)]
                let reply_path = worker_path.clone();
                let admit_cancellation = worker_cancellation.clone();
                let admit = move || {
                    #[cfg(test)]
                    crate::tools::native::read_hooks::record_admit(&admit_path);
                    admit_cancellation
                        .with_active(|| ())
                        .ok_or_else(cancelled_before_dispatch)
                };
                let sent = move || {
                    #[cfg(test)]
                    crate::tools::native::read_hooks::record_sent(&sent_path);
                };
                let result = endpoint.read_page_admitted(
                    &worker_path,
                    offset,
                    limit,
                    document,
                    deadline,
                    data,
                    writer,
                    admit,
                    sent,
                );
                #[cfg(test)]
                if result.is_ok() {
                    crate::tools::native::read_hooks::record_reply(&reply_path);
                }
                result
            },
        )
        .await
    }

    pub(crate) async fn prepare_workspace_python(
        &self,
        cancellation: &ExecutionCancellation,
    ) -> io::Result<()> {
        self.dispatch_data(
            cancellation,
            DataCapacity::WaitForSlot,
            move |endpoint, data, _writer, deadline, cancellation| {
                endpoint.with_connection(Some(data), true, |connection| {
                    connection.prepare_workspace_python(deadline, || {
                        cancellation
                            .with_active(|| ())
                            .ok_or_else(cancelled_before_dispatch)
                    })
                })
            },
        )
        .await
    }

    #[cfg(test)]
    pub(crate) async fn workspace_python_status(
        &self,
        cancellation: &ExecutionCancellation,
    ) -> io::Result<rustx_execution_protocol::WorkspacePythonStatus> {
        self.dispatch_data(
            cancellation,
            DataCapacity::WaitForSlot,
            |endpoint, data, _writer, _deadline, _cancellation| {
                endpoint.with_connection(Some(data), true, |connection| {
                    connection.workspace_python_status()
                })
            },
        )
        .await
    }

    pub(crate) async fn workspace_changes(
        &self,
        request: rustx_execution_protocol::changes::ChangeRequest,
        cancellation: &ExecutionCancellation,
    ) -> io::Result<rustx_execution_protocol::changes::ChangeReply> {
        self.dispatch_data(
            cancellation,
            DataCapacity::WaitForSlot,
            move |endpoint, data, _writer, deadline, cancellation| {
                if endpoint.process_key(request.key().operation)? != *request.key() {
                    return Err(io::ErrorKind::PermissionDenied.into());
                }
                endpoint.with_connection(Some(data), true, |connection| {
                    connection.workspace_changes(request, deadline, || {
                        cancellation
                            .with_active(|| ())
                            .ok_or_else(cancelled_before_dispatch)
                    })
                })
            },
        )
        .await
    }

    /// The Session's bounded whole-file bytes for `path` — the physical
    /// image path of native `read`, assembled from pinned, bounded
    /// [`ReadRange`](rustx_execution_protocol::ClientRequest::ReadRange)
    /// exchanges under the image source budget. The connection checks the
    /// stamp and size via `read_bounded_file`. The Agent validates the image.
    ///
    /// # Errors
    ///
    /// The [`dispatch_data`](Self::dispatch_data) kinds plus the
    /// connection's own: `FileTooLarge` for a source over the bound,
    /// typed `Stale`/`denied`/`not-found` refusals, and a retired
    /// `InvalidData` for a contradictory peer.
    pub(crate) async fn image_bytes(
        &self,
        path: &Path,
        cancellation: &ExecutionCancellation,
    ) -> io::Result<Vec<u8>> {
        let worker_path = path.to_path_buf();
        self.dispatch_data(
            cancellation,
            // An accepted image batch can exceed the eight wire slots.
            // Wait before acquiring a slot or reading any image bytes.
            DataCapacity::WaitForSlot,
            move |endpoint, data, writer, deadline, worker_cancellation| {
                endpoint.image_bytes_admitted(
                    &worker_path,
                    deadline,
                    data,
                    writer,
                    &worker_cancellation,
                )
            },
        )
        .await
    }

    /// The admitted Client runs `find`, `ls` and `grep` from an absolute root.
    /// It controls traversal and projects the records. The Server derives
    /// model-facing notices from the verified page.
    ///
    /// # Errors
    ///
    /// The [`dispatch_data`](Self::dispatch_data) kinds plus the
    /// connection's own: typed `NotFound`/`Denied`/`Conflict`/budget
    /// refusals, and a retired `InvalidData` for a contradictory peer.
    pub(crate) async fn search(
        &self,
        root: &Path,
        spec: rustx_execution_protocol::SearchSpec,
        cancellation: &ExecutionCancellation,
    ) -> io::Result<SearchResult> {
        let worker_root = root.to_path_buf();
        self.dispatch_data(
            cancellation,
            DataCapacity::Immediate,
            move |endpoint, data, writer, deadline, worker_cancellation| {
                endpoint.search_admitted(
                    &worker_root,
                    &spec,
                    deadline,
                    data,
                    writer,
                    move || {
                        worker_cancellation
                            .with_active(|| ())
                            .ok_or_else(cancelled_before_dispatch)
                    },
                    || (),
                )
            },
        )
        .await
    }

    /// The prepare half of one Agent write through the Session's
    /// admitted Client: `path` is the already-interpreted absolute
    /// target the lexical gate resolves once. `reader` must yield exactly
    /// `len` bytes. Larger payloads stream through `BeginWrite`/`WriteChunk`
    /// on the same dispatch. Nothing is published before the commit grant.
    ///
    /// `expectation` is `Current` for the model write — the
    /// pre-authorization retain, never a permission to publish.
    ///
    /// # Errors
    ///
    /// The [`dispatch_data`](Self::dispatch_data) kinds plus the
    /// connection's own: typed confinement/refusal errors and a retired
    /// `InvalidData` for a contradictory peer.
    pub(crate) async fn prepare_write_reader(
        &self,
        path: &Path,
        reader: impl std::io::Read + Send + 'static,
        len: u64,
        cancellation: &ExecutionCancellation,
    ) -> io::Result<rustx_execution_server::PreparedMutation> {
        let worker_path = path.to_path_buf();
        self.dispatch_data(
            cancellation,
            DataCapacity::Immediate,
            move |endpoint, data, writer, deadline, worker_cancellation| {
                let admit = move || {
                    worker_cancellation
                        .with_active(|| ())
                        .ok_or_else(cancelled_before_dispatch)
                };
                endpoint
                    .prepare_write_admitted(
                        &worker_path,
                        &rustx_execution_protocol::WriteExpectation::Current,
                        reader,
                        len,
                        deadline,
                        data,
                        writer,
                        admit,
                        || (),
                    )
                    .map(|prepared| OwnedPrepared {
                        prepared,
                        endpoint,
                        live: true,
                    })
            },
        )
        .await
        .map(OwnedPrepared::take)
    }

    /// The prepare half of one Agent edit — the
    /// [`prepare_write_reader`](Self::prepare_write_reader) contract for a
    /// `PrepareEdit` carrying the model's typed replacements. The
    /// `RefusedEdit`-downcastable refusal preserves the typed
    /// [`rustx_execution_protocol::EditRefusal`] the tool renders into
    /// its stable diagnostic.
    pub(crate) async fn prepare_edit(
        &self,
        path: &Path,
        replacements: Vec<rustx_execution_protocol::TextReplacement>,
        cancellation: &ExecutionCancellation,
    ) -> io::Result<rustx_execution_server::PreparedMutation> {
        let worker_path = path.to_path_buf();
        self.dispatch_data(
            cancellation,
            DataCapacity::Immediate,
            move |endpoint, data, writer, deadline, worker_cancellation| {
                let admit = move || {
                    worker_cancellation
                        .with_active(|| ())
                        .ok_or_else(cancelled_before_dispatch)
                };
                endpoint
                    .prepare_edit_admitted(
                        &worker_path,
                        &rustx_execution_protocol::WriteExpectation::Current,
                        &replacements,
                        deadline,
                        data,
                        writer,
                        admit,
                        || (),
                    )
                    .map(|prepared| OwnedPrepared {
                        prepared,
                        endpoint,
                        live: true,
                    })
            },
        )
        .await
        .map(OwnedPrepared::take)
    }

    /// The commit of one ticketed preparation — the publish crossing.
    ///
    /// Once the `CommitWrite` frame starts on the data wire, a listener
    /// on the invocation's cancellation forwards `CancelMutation` over
    /// the paired control lane — an independent physical path the data
    /// exchange cannot jam. A `CommitCancelled`-downcastable result is
    /// the Client's proven clean pre-publish cancel; a
    /// `WriteOutcomeUnknown`-downcastable error means the outcome
    /// cannot be known and must be reported honestly, never retried and
    /// never overridden by a racing cancellation.
    pub(crate) async fn commit_prepared(
        &self,
        prepared: &rustx_execution_server::PreparedMutation,
        cancellation: &ExecutionCancellation,
    ) -> io::Result<rustx_confined_fs::FileMetadata> {
        let prepared = prepared.clone();
        let ticket = prepared.ticket;
        // The listener arms only once the request is on the wire (`sent`
        // fires the start gate), runs on the paired control lane, and is
        // awaited to physical settlement — a racing cancellation is
        // never dropped mid-command.
        let endpoint = self.endpoint()?;
        let control = endpoint.control();
        let (started_send, mut started_recv) = tokio::sync::oneshot::channel::<()>();
        let (done_send, mut done_recv) = tokio::sync::oneshot::channel::<()>();
        let started_send = std::sync::Mutex::new(Some(started_send));
        let sent = move || {
            if let Some(send) = started_send.lock().expect("commit start gate").take() {
                let _ = send.send(());
            }
        };
        let watcher = control.map(|control| {
            let signal = cancellation.clone();
            let endpoint = endpoint.clone();
            tokio::spawn(async move {
                tokio::select! {
                    started = &mut started_recv => {
                        if started.is_err() {
                            return;
                        }
                        tokio::select! {
                            biased;
                            () = signal.cancelled() => {
                                let deadline = Instant::now() + rustx_execution_protocol::transport::CONTROL_COMMAND_TIMEOUT;
                                let reply = tokio::task::spawn_blocking(move || {
                                    control.cancel_mutation_by(ticket, deadline)
                                }).await;
                                let known = matches!(reply, Ok(Ok(disposition))
                                    if disposition != rustx_execution_protocol::CancelDisposition::Unknown);
                                #[cfg(test)]
                                let decision_done = endpoint.pause_cancel_mutation_fence_for_test(
                                    ticket, reply.as_ref().ok().and_then(|reply| reply.as_ref().ok()).copied(),
                                ).await;
                                if !known && matches!(done_recv.try_recv(), Err(tokio::sync::oneshot::error::TryRecvError::Empty)) {
                                    endpoint.cut_pair_if_open();
                                }
                                #[cfg(test)]
                                if let Some(done) = decision_done {
                                    let _ = done.send(());
                                }
                            }
                            _ = &mut done_recv => {}
                        }
                    }
                    _ = &mut done_recv => {}
                }
            })
        });
        let result = self
            .dispatch_settled(
                cancellation,
                move |endpoint, data, writer, deadline, worker_cancellation| {
                    endpoint.commit_prepared_admitted(
                        &prepared,
                        deadline,
                        data,
                        writer,
                        move || {
                            worker_cancellation
                                .with_active(|| ())
                                .ok_or_else(cancelled_before_dispatch)
                        },
                        sent,
                    )
                },
            )
            .await;
        // Settlement: releasing `done_send` disarms the listener; when
        // cancellation already fired, awaiting the watcher waits out the
        // in-flight `cancel_mutation` — its reply is the Client-side
        // arbitration, while the CommitWrite reply carried in `result`
        // is the authoritative Server-side verdict.
        drop(done_send);
        if let Some(watcher) = watcher {
            let _ = watcher.await;
        }
        result
    }

    /// The abort of one ticketed preparation — removes the Client-side
    /// preparation. The caller passes the cancellation view it has; a
    /// detached owner passes a detached one so cleanup is never itself
    /// canceled away.
    pub(crate) async fn abort_prepared(
        &self,
        prepared: &rustx_execution_server::PreparedMutation,
        cancellation: &ExecutionCancellation,
    ) -> io::Result<()> {
        let prepared = prepared.clone();
        let result = self
            .dispatch_data(
                cancellation,
                DataCapacity::WaitForSlot,
                move |endpoint, data, writer, deadline, worker_cancellation| {
                    endpoint.abort_prepared_admitted(
                        &prepared,
                        deadline,
                        data,
                        writer,
                        move || {
                            worker_cancellation
                                .with_active(|| ())
                                .ok_or_else(cancelled_before_dispatch)
                        },
                        || (),
                    )
                },
            )
            .await;
        if result.is_err()
            && let Ok(endpoint) = self.endpoint()
        {
            // The ticket may still be live on the Client: fail closed
            // rather than advertising freed capacity that was never
            // cleaned.
            endpoint.cut_pair_if_open();
        }
        result
    }

    /// One admitted data dispatch's shared admission: the endpoint's
    /// non-owning resolution, the bounded data budget, and the single
    /// writer permit awaited on the async side under one absolute
    /// [`PAGE_REQUEST_TIMEOUT`] deadline with biased cancellation — the
    /// wait holds no blocking-pool thread. The synchronous `work` runs
    /// on the blocking pool with both permits retained through
    /// settlement; cancellation is linearized by `with_active` inside
    /// `work`'s per-request admit gates — after the request is encoded
    /// and the binding's live check passes, before the first request
    /// byte — and by the biased race afterwards: a cancelled
    /// post-dispatch exchange is still awaited to wire settlement (or
    /// the deadline) so the reply accounting is never abandoned.
    ///
    /// # Errors
    ///
    /// Returns `NotConnected` when the Session has no live endpoint,
    /// `WouldBlock` while the shared data budget is full,
    /// `io::ErrorKind::Interrupted` when cancellation wins any cut,
    /// `io::ErrorKind::TimedOut` when the absolute deadline lapses, and
    /// whatever `work` returns — including the endpoint's gating and
    /// typed-exchange errors.
    async fn dispatch_data<T: Send + 'static>(
        &self,
        cancel: &ExecutionCancellation,
        capacity: DataCapacity,
        work: impl FnOnce(
            Arc<LocalExecutionEndpoint>,
            OwnedSemaphorePermit,
            OwnedSemaphorePermit,
            Instant,
            ExecutionCancellation,
        ) -> io::Result<T>
        + Send
        + 'static,
    ) -> io::Result<T> {
        if cancel.is_cancelled() {
            return Err(cancelled_before_dispatch());
        }
        let endpoint = self.endpoint()?;
        let deadline = Instant::now() + PAGE_REQUEST_TIMEOUT;
        let result = Self::dispatch_data_on(endpoint, cancel, capacity, deadline, work).await;
        if cancel.is_cancelled() {
            return Err(cancelled_before_dispatch());
        }
        result
    }

    async fn dispatch_data_on<T: Send + 'static>(
        endpoint: Arc<LocalExecutionEndpoint>,
        cancel: &ExecutionCancellation,
        capacity: DataCapacity,
        deadline: Instant,
        work: impl FnOnce(
            Arc<LocalExecutionEndpoint>,
            OwnedSemaphorePermit,
            OwnedSemaphorePermit,
            Instant,
            ExecutionCancellation,
        ) -> io::Result<T>
        + Send
        + 'static,
    ) -> io::Result<T> {
        let data = match capacity {
            DataCapacity::Immediate => {
                endpoint
                    .data_slots
                    .clone()
                    .try_acquire_owned()
                    .map_err(|_| {
                        io::Error::new(io::ErrorKind::WouldBlock, "execution connection is busy")
                    })?
            }
            DataCapacity::WaitForSlot => tokio::select! {
                biased;
                () = cancel.cancelled() => return Err(cancelled_before_dispatch()),
                permit = tokio::time::timeout_at(
                    tokio::time::Instant::from_std(deadline),
                    endpoint.data_slots.clone().acquire_owned(),
                ) => permit
                    .map_err(|_| io::Error::new(io::ErrorKind::TimedOut, "execution data slot request timed out"))?
                    .map_err(|_| io::Error::other("execution data slots are closed"))?,
            },
        };
        // Only admitted work waits, and the wait never parks a blocking
        // worker: cancellation wins ties; an elapsed deadline is an
        // honest timeout, not a release.
        let writer = tokio::select! {
            biased;
            () = cancel.cancelled() => return Err(cancelled_before_dispatch()),
            permit = tokio::time::timeout_at(
                tokio::time::Instant::from_std(deadline),
                endpoint.agent_writer.clone().acquire_owned(),
            ) => {
                permit
                    .map_err(|_| {
                        io::Error::new(
                            io::ErrorKind::TimedOut,
                            "execution connection page request timed out",
                        )
                    })?
                    .map_err(|_| io::Error::other("execution writer queue is closed"))?
            }
        };
        let worker_cancellation = cancel.clone();
        let exchange = tokio::task::spawn_blocking(move || {
            if Instant::now() >= deadline || worker_cancellation.is_cancelled() {
                return Err(if worker_cancellation.is_cancelled() {
                    cancelled_before_dispatch()
                } else {
                    io::Error::new(
                        io::ErrorKind::TimedOut,
                        "execution connection page request timed out",
                    )
                });
            }
            work(endpoint, data, writer, deadline, worker_cancellation)
        });
        // Keep the correlated reply for effectful exchanges. In particular,
        // a successful Begin still owns a candidate after cancellation.
        match exchange.await {
            Ok(result) => result,
            Err(error) => Err(io::Error::other(format!(
                "read exchange task failed: {error}"
            ))),
        }
    }
}

impl SessionExecutionScope {
    /// [`dispatch_data`](Self::dispatch_data) with one different settlement
    /// rule, used only by the mutation commit: when cancellation wins the
    /// biased race the settled worker outcome still takes precedence —
    /// a confirmed `Written` stays confirmed, a
    /// `WriteOutcomeUnknown` stays unknown, and a clean pre-wire refusal
    /// stays a refusal — a racing cancellation never masks the true
    /// outcome. `Interrupted` can still surface only from the
    /// pre-dispatch checks or the worker's own pre-byte admit gate —
    /// cases where provably nothing crossed.
    async fn dispatch_settled<T: Send + 'static>(
        &self,
        cancel: &ExecutionCancellation,
        work: impl FnOnce(
            Arc<LocalExecutionEndpoint>,
            OwnedSemaphorePermit,
            OwnedSemaphorePermit,
            Instant,
            ExecutionCancellation,
        ) -> io::Result<T>
        + Send
        + 'static,
    ) -> io::Result<T> {
        if cancel.is_cancelled() {
            return Err(cancelled_before_dispatch());
        }
        let endpoint = self.endpoint()?;
        let deadline = Instant::now() + PAGE_REQUEST_TIMEOUT;
        Self::dispatch_data_on(endpoint, cancel, DataCapacity::Immediate, deadline, work).await
    }
}

/// The admission-time cancellation error every Agent data dispatch maps
/// to the tool's cancelled result.
fn cancelled_before_dispatch() -> io::Error {
    io::Error::new(io::ErrorKind::Interrupted, "read cancelled before dispatch")
}

impl std::fmt::Debug for SessionExecutionScope {
    /// Identity only: the Session and whether the claim registry is
    /// still reachable. No credential, path, or endpoint internals are
    /// ever rendered.
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("SessionExecutionScope")
            .field("session", &self.session)
            .field(
                "owner_available",
                &match &self.route {
                    ExecutionRoute::Registry(registry) => registry.strong_count() != 0,
                    ExecutionRoute::Fixed(_) => true,
                },
            )
            .finish_non_exhaustive()
    }
}

impl PartialEq for SessionExecutionScope {
    /// Route identity: the same Session routed through the same claim
    /// registry. Two scopes built by different managers are different
    /// routes even when they name the same Session.
    fn eq(&self, other: &Self) -> bool {
        self.session == other.session
            && match (&self.route, &other.route) {
                (ExecutionRoute::Registry(left), ExecutionRoute::Registry(right)) => {
                    left.ptr_eq(right)
                }
                (ExecutionRoute::Fixed(left), ExecutionRoute::Fixed(right)) => {
                    Arc::ptr_eq(left, right)
                }
                _ => false,
            }
    }
}

impl Eq for SessionExecutionScope {}

impl Drop for ReservedExecutionEndpoint {
    /// Removes the bootstrap bundle — but only while `fstatat` through
    /// the retained parent descriptor still proves the file is the one
    /// `create_new` wrote (same type, device, and inode). A replaced,
    /// symlinked, FIFO, or identical-bytes foreign file at the path is
    /// preserved untouched, and no pathname is ever reopened.
    fn drop(&mut self) {
        self.bundle.remove();
    }
}

/// The claimable state of one Session's execution endpoint.
struct Slot {
    /// The catalog workspace captured at claim; compared exactly, never
    /// re-derived while the slot lives.
    workspace: PathBuf,
    /// The transport fixed by the first claim — a claim for the other
    /// mode is refused, never swapped.
    phase: Mutex<Phase>,
}

enum Phase {
    /// Claimed; the private endpoint is being prepared on a blocking task.
    Preparing,
    /// The one published endpoint; every later claim returns this value.
    Published(Arc<LocalExecutionEndpoint>),
    /// Admission is terminally closed. Keep any published endpoint for
    /// settlement until a successful durable deletion can remove it.
    Closed(Option<Arc<LocalExecutionEndpoint>>),
}

impl Slot {
    fn publish(&self, endpoint: &Arc<LocalExecutionEndpoint>) -> bool {
        let mut phase = self.phase.lock().expect("execution slot phase");
        if matches!(*phase, Phase::Preparing) {
            *phase = Phase::Published(endpoint.clone());
            return true;
        }
        false
    }

    fn close_admission(&self, cutoff: Option<Instant>) -> Option<Arc<LocalExecutionEndpoint>> {
        let mut phase = self.phase.lock().expect("execution slot phase");
        match &*phase {
            Phase::Preparing => {
                *phase = Phase::Closed(None);
                None
            }
            Phase::Published(endpoint) => {
                let endpoint = endpoint.clone();
                if let Some(cutoff) = cutoff {
                    endpoint.close_dispatch_by(cutoff);
                } else {
                    endpoint.close_dispatch();
                }
                *phase = Phase::Closed(Some(endpoint.clone()));
                Some(endpoint)
            }
            Phase::Closed(endpoint) => {
                if let (Some(endpoint), Some(cutoff)) = (endpoint, cutoff) {
                    endpoint.close_dispatch_by(cutoff);
                }
                endpoint.clone()
            }
        }
    }
}

/// The claim a caller won under the registry mutex.
enum Claim {
    /// The previously published endpoint; never replaced.
    Existing(Arc<LocalExecutionEndpoint>),
    /// The worker prepares and publishes the endpoint on this slot.
    Create(Arc<Slot>),
}

/// Per-process claim registry for local execution endpoints.
///
/// Session admission is fenced by residency state — a draining manager or a
/// Session under retirement — never by endpoint status. Endpoint drop order
/// guarantees teardown only outside locks.
#[derive(Default)]
pub(super) struct SessionExecutionRegistry {
    slots: Mutex<HashMap<SessionId, Arc<Slot>>>,
    local: local_sessions::LocalSessions,
    machine: machine_environment::MachineEnvironment,
}

/// The standalone Agent owns its machine and one context on that machine.
pub(crate) struct StandaloneExecution {
    scope: SessionExecutionScope,
    machine: Arc<LocalExecutionEndpoint>,
    child: tokio::sync::Mutex<SiblingClient>,
}

impl StandaloneExecution {
    pub(crate) async fn start(
        session: SessionId,
        workspace: PathBuf,
        product_root: PathBuf,
    ) -> Result<Self, String> {
        {
            let product_root = product_root.clone();
            let session = rustx_execution_protocol::SessionId::new(session.as_str());
            let workspace = workspace.clone();
            tokio::task::spawn_blocking(move || {
                use crate::local_runtime::environment::workspaces::Workspaces;
                use rustx_execution_server::RecoveryFence;
                RecoveryFence::require_session_settled(&product_root, &session)?;
                let registrations = Workspaces::open(&product_root)?;
                for owner in registrations.machine_owners(&workspace, None) {
                    RecoveryFence::require_session_settled(&product_root, &owner)?;
                }
                Ok::<_, io::Error>(())
            })
            .await
            .map_err(|error| error.to_string())?
            .map_err(|error| error.to_string())?;
        }
        let environment = EnvironmentId::new(uuid::Uuid::now_v7().to_string());
        let marker = session.clone();
        let machine_environment = environment.clone();
        let generation = Generation::new(NonZeroU64::MIN);
        let machine = tokio::task::spawn_blocking(move || {
            LocalExecutionEndpoint::reserve_local_machine(&marker, machine_environment, generation)?
                .with_recovery_fence(&product_root)
                .map(Arc::new)
        })
        .await
        .map_err(|error| error.to_string())?
        .map_err(|error| error.to_string())?;
        let mut child = launch_sibling(machine.clone(), None)
            .await
            .map_err(|error| error.to_string())?;
        let context = {
            let machine = machine.clone();
            let id = rustx_execution_protocol::machine::ContextId {
                session: rustx_execution_protocol::SessionId::new(session.as_str()),
                generation,
            };
            let join = tokio::task::spawn_blocking(move || {
                let resolved = machine.with_bounded_data_connection(
                    Instant::now() + PAGE_REQUEST_TIMEOUT,
                    |connection| connection.resolve_directory(&workspace),
                )?;
                if resolved.path != workspace {
                    return Err(io::Error::new(
                        io::ErrorKind::InvalidInput,
                        "the Workspace no longer resolves to its launch directory",
                    ));
                }
                let registration =
                    crate::local_runtime::environment::workspaces::WorkspaceRegistration {
                        id: uuid::Uuid::now_v7(),
                        environment_id: environment,
                        path: resolved.path,
                        display_name: String::new(),
                        identity: resolved.identity,
                        removing: false,
                    };
                machine.open_machine_context(&id, &registration)
            });
            join.await
                .map_err(io::Error::other)
                .and_then(|result| result)
        };
        let endpoint = match context {
            Ok(endpoint) => endpoint,
            Err(error) => {
                let _ = machine.settle().await;
                let _ = child.terminate().await;
                return Err(error.to_string());
            }
        };
        Ok(Self {
            scope: SessionExecutionScope::for_client(session, endpoint),
            machine,
            child: tokio::sync::Mutex::new(child),
        })
    }

    pub(crate) fn scope(&self) -> SessionExecutionScope {
        self.scope.clone()
    }

    pub(crate) async fn capture_configuration(
        &self,
        manager: super::super::configuration::UserConfigManager,
        input: super::super::configuration::SessionConfigInput,
        credentials: crate::credentials::CredentialSnapshot,
    ) -> Result<super::super::configuration::AdmittedSessionConfig, String> {
        let endpoint = self.scope.endpoint().map_err(|error| error.to_string())?;
        tokio::task::spawn_blocking(move || {
            super::super::configuration::application::ApplicationState::initial_bound_session(
                &manager,
                &input,
                &credentials,
                &endpoint,
                true,
            )
        })
        .await
        .map_err(|error| error.to_string())?
    }

    pub(crate) async fn shutdown(&self) -> Result<(), String> {
        let endpoint = self.scope.endpoint().map_err(|error| error.to_string())?;
        let context = endpoint.settle().await;
        let machine = self.machine.clone().settle().await;
        let settlement = context.and(machine);
        let mut child = self.child.lock().await;
        let status = tokio::time::timeout(
            rustx_execution_protocol::transport::LOCAL_HANDSHAKE_TIMEOUT,
            child.wait(),
        )
        .await
        .map_err(|_| "local Execution Client did not exit after Session drain".to_owned())?
        .map_err(|error| error.to_string())?;
        if status.success() {
            settlement.map_err(|error| format!("Client revocation is unconfirmed: {error}"))
        } else {
            Err(format!("local Execution Client exited with {status}"))
        }
    }
}

impl SessionExecutionRegistry {
    fn claim(&self, session: &SessionId, workspace: PathBuf) -> Result<Claim, RuntimeManagerError> {
        let mut slots = self.slots.lock().expect("execution registry mutex");
        if let Some(slot) = slots.get(session) {
            if slot.workspace.as_os_str() != workspace.as_os_str() {
                return Err(error("Session workspace changed since the execution claim"));
            }
            let phase = slot.phase.lock().expect("execution slot phase");
            return match &*phase {
                Phase::Published(endpoint) => Ok(Claim::Existing(endpoint.clone())),
                Phase::Preparing => Err(error("execution binding preparation in progress")),
                Phase::Closed(_) => Err(error("execution binding is closed or has changed")),
            };
        }
        // The slot is installed before any credential or socket exists, so
        // exactly one claimant ever prepares.
        let slot = Arc::new(Slot {
            workspace,
            phase: Mutex::new(Phase::Preparing),
        });
        slots.insert(session.clone(), slot.clone());
        Ok(Claim::Create(slot))
    }

    /// The Session's published endpoint, or an explicit absence: a lookup
    /// never creates, prepares, or replaces — no credential, socket, or
    /// bootstrap material is allocated for an unclaimed Session. A
    /// `Preparing` or fenced claim is absent for dispatch purposes.
    fn endpoint(
        &self,
        session: &SessionId,
    ) -> Result<Arc<LocalExecutionEndpoint>, RuntimeManagerError> {
        self.configuration_endpoint(session)?
            .ok_or_else(|| error("Session has no execution endpoint"))
    }

    /// Preserve the distinction between an unclaimed Session and one
    /// whose claimed Workspace cannot currently answer a physical read.
    pub(super) fn configuration_endpoint(
        &self,
        session: &SessionId,
    ) -> Result<Option<Arc<LocalExecutionEndpoint>>, RuntimeManagerError> {
        let slots = self.slots.lock().expect("execution registry mutex");
        let Some(slot) = slots.get(session) else {
            return Ok(None);
        };
        let phase = slot.phase.lock().expect("execution slot phase");
        match &*phase {
            Phase::Published(endpoint) => Ok(Some(endpoint.clone())),
            Phase::Preparing => Err(error("execution binding preparation in progress")),
            Phase::Closed(_) => Err(error("execution binding is closed; recovery is required")),
        }
    }

    /// Close a Session's admission and return its settlement owner without
    /// doing IPC. A concurrent Host drain can take the same owner.
    pub(super) fn close_session_admission(
        &self,
        session: &SessionId,
    ) -> Option<Arc<LocalExecutionEndpoint>> {
        self.slots
            .lock()
            .expect("execution registry mutex")
            .get(session)?
            .close_admission(None)
    }

    fn close_workspace_admission(&self, path: &Path) -> Vec<Arc<LocalExecutionEndpoint>> {
        self.slots
            .lock()
            .expect("execution slots")
            .values()
            .filter(|slot| slot.workspace == path)
            .filter_map(|slot| slot.close_admission(None))
            .collect()
    }

    pub(super) fn close_admission(&self, cutoff: Instant) -> Vec<Arc<LocalExecutionEndpoint>> {
        self.slots
            .lock()
            .expect("execution registry mutex")
            .values()
            .filter_map(|slot| slot.close_admission(Some(cutoff)))
            .collect()
    }

    fn retire_machine_contexts(&self, machine: &Arc<LocalExecutionEndpoint>) {
        let mut slots = self.slots.lock().expect("execution registry mutex");
        slots.retain(|_, slot| {
            let phase = slot.phase.lock().expect("execution slot phase");
            if let Phase::Published(endpoint) = &*phase
                && matches!(&endpoint.authority, EndpointAuthority::Context { machine: owner, .. } if Arc::ptr_eq(owner, machine))
            {
                endpoint.close_dispatch();
                return false;
            }
            true
        });
    }

    /// Remove only a closed, settled claim after durable absence. A
    /// failed revocation stays in the inventory for Host drain.
    pub(super) fn retire(&self, session: &SessionId) {
        self.retire_claim(session, None);
    }

    fn retire_claim(&self, session: &SessionId, expected: Option<&Arc<Slot>>) {
        let retired = {
            let mut slots = self.slots.lock().expect("execution registry mutex");
            if slots.get(session).is_some_and(|slot| {
                if expected.is_some_and(|claim| !Arc::ptr_eq(slot, claim)) {
                    return false;
                }
                let phase = slot.phase.lock().expect("execution slot phase");
                match &*phase {
                    Phase::Closed(None) => true,
                    Phase::Closed(Some(endpoint)) => matches!(
                        endpoint
                            .settlement
                            .lock()
                            .expect("execution settlement")
                            .phase,
                        Settlement::Finished(Ok(()))
                    ),
                    _ => false,
                }
            }) {
                slots.remove(session)
            } else {
                None
            }
        };
        drop(retired);
    }
}

impl SessionRuntimeManager {
    #[cfg(target_os = "linux")]
    pub(crate) async fn retire_dead_local_execution(
        original: Arc<LocalExecutionEndpoint>,
    ) -> Result<(), RuntimeManagerError> {
        tokio::task::spawn_blocking(move || original.retire_dead_local_domain())
            .await
            .map_err(error)?
            .map_err(error)
    }

    async fn claim_persisted_execution(
        &self,
        session: &SessionId,
        expected_workspace: Option<&Path>,
    ) -> Result<Claim, RuntimeManagerError> {
        let catalog = self.sessions.catalog.lock().await;
        let (_, settings) = catalog.lineage(session, None).map_err(error)?;
        if expected_workspace.is_some_and(|path| path.as_os_str() != settings.cwd.as_os_str()) {
            return Err(error("workspace is not the Session's reserved workspace"));
        }
        // Under the same catalog visibility cut: residency admission is
        // the only authority that may fence a claim.
        let registry = self.registry.0.lock().expect("registry mutex");
        if registry.draining {
            return Err(RuntimeManagerError::Draining);
        }
        if registry.retiring_sessions.contains(session) {
            return Err(RuntimeManagerError::LoadingCancelled);
        }
        self.execution.claim(session, settings.cwd.clone())
        // Both guards release here, before any I/O or await.
    }

    /// Returns the Session's already-published local execution endpoint
    /// for the trusted native dispatch path — a lookup, never a claim.
    ///
    /// Nothing is prepared, allocated, or bound for a Session without a
    /// published endpoint: the registry answers absence explicitly, never
    /// a global default. The residency admission gate still applies — a
    /// draining manager or a Session under retirement reports no
    /// endpoint. The lookup itself is not authorization: every dispatch
    /// on the returned endpoint is gated by the binding's live-connection
    /// check at send time.
    ///
    /// # Errors
    ///
    /// Returns [`RuntimeManagerError::Draining`] while the manager drains
    /// and [`RuntimeManagerError::TransitionFailed`] for a retiring
    /// Session or when no published endpoint exists.
    ///
    /// # Panics
    ///
    /// Panics if the residency mutex is poisoned.
    pub fn execution_endpoint(
        &self,
        session: &SessionId,
    ) -> Result<Arc<LocalExecutionEndpoint>, RuntimeManagerError> {
        {
            let registry = self.registry.0.lock().expect("registry mutex");
            if registry.draining {
                return Err(RuntimeManagerError::Draining);
            }
            if registry.retiring_sessions.contains(session) {
                return Err(error("Session retirement has fenced runtime admission"));
            }
            // The residency guard releases before the registry lookup;
            // no mutex is held while the slot's phase is read.
        }
        self.execution.endpoint(session)
    }

    /// Builds the Session's non-owning execution dispatch scope for
    /// composition handoff.
    ///
    /// This allocates nothing and proves nothing: the scope is the
    /// Session identity plus a weak registry route, so it is cheap to
    /// build for every loaded Session and never extends an endpoint's
    /// life. Whether a dispatch works is decided at use time by the
    /// registry lookup and the binding's live-connection check — a scope
    /// for a Session with no admitted Client is an honest
    /// `NotConnected`, not a fallback.
    #[must_use]
    pub fn execution_scope(&self, session: &SessionId) -> SessionExecutionScope {
        SessionExecutionScope {
            session: session.clone(),
            route: ExecutionRoute::Registry(Arc::downgrade(&self.execution)),
        }
    }

    /// A restart loses its in-memory slots. Only a Session without a
    /// durable physical claim may use authored Workspace configuration.
    pub(in crate::local_runtime) fn configuration_endpoint(
        &self,
        session: &SessionId,
    ) -> Result<Option<Arc<LocalExecutionEndpoint>>, RuntimeManagerError> {
        let endpoint = self.execution.configuration_endpoint(session)?;
        if endpoint.is_none() {
            self.require_unclaimed_workspace(session)?;
        }
        Ok(endpoint)
    }

    pub(super) fn require_unclaimed_workspace(
        &self,
        session: &SessionId,
    ) -> Result<(), RuntimeManagerError> {
        if rustx_execution_server::RecoveryFence::session_pending(
            self.configuration.runtime_root(),
            &rustx_execution_protocol::SessionId::new(session.as_str()),
        )
        .map_err(error)?
        {
            return Err(error(
                "the selected Workspace has an unsettled execution binding",
            ));
        }
        Ok(())
    }

    /// Selects the authority for a read-only configuration catalog.
    /// Workspaces managed by the local composition require Client authority
    /// even between bindings. A reserved Workspace with an exact Session
    /// pins that binding's generation.
    pub(crate) fn source_catalog_scope(
        &self,
        session: Option<&SessionId>,
        workspace: Option<&Path>,
    ) -> Result<Option<SessionExecutionScope>, RuntimeManagerError> {
        {
            let registry = self.registry.0.lock().expect("registry mutex");
            if registry.draining {
                return Err(RuntimeManagerError::Draining);
            }
            if session.is_some_and(|id| registry.retiring_sessions.contains(id)) {
                return Err(error("Session retirement has fenced runtime admission"));
            }
        }
        let slots = self
            .execution
            .slots
            .lock()
            .expect("execution registry mutex");
        if let Some((session, slot)) = session.and_then(|id| slots.get(id).map(|slot| (id, slot))) {
            let phase = slot.phase.lock().expect("execution slot phase");
            if let Phase::Published(endpoint) = &*phase {
                if workspace.is_some_and(|ws| endpoint.workspace().as_os_str() != ws.as_os_str()) {
                    return Err(error(
                        "the Session execution binding belongs to another Workspace",
                    ));
                }
                return Ok(Some(SessionExecutionScope {
                    session: session.clone(),
                    route: ExecutionRoute::Fixed(endpoint.clone()),
                }));
            }
            return Err(error(
                "the selected Workspace execution binding is unavailable",
            ));
        }
        if workspace.is_some_and(|workspace| {
            slots
                .values()
                .any(|slot| slot.workspace.as_os_str() == workspace.as_os_str())
        }) {
            return Err(error("the reserved Workspace requires its exact Session"));
        }
        drop(slots);
        if workspace.is_some() {
            return Err(error(
                "the selected Workspace execution binding is unavailable",
            ));
        }
        if let Some(session) = session {
            self.require_unclaimed_workspace(session)?;
        }
        Ok(None)
    }
}

#[cfg(all(test, feature = "mcp-fixture"))]
pub(crate) use tests::{AdmittedTestExecution, admitted_scope_for_workspace};

#[cfg(test)]
mod tests {
    use std::io::Read;
    use std::time::Duration;

    use base64::Engine as _;
    use rustx_execution_protocol::transport::{read_record, write_record};
    use rustx_execution_protocol::{
        Bootstrap, BootstrapEndpoint, ClientReply, ClientRequest, ControlHelloReply, ControlPoll,
        ControlReply, ControlRequest, ControlTurn, DataHelloReply, DecimalU64, FileStamp, Hello,
        MAX_RAW_CHUNK_BYTES, PROTOCOL_VERSION, PeerHello, ReadError,
    };
    use rustx_execution_server::BindingPhase;

    use crate::credentials::CredentialSnapshot;
    use crate::local_runtime::composition::LocalRuntimeDependencies;
    use crate::local_runtime::configuration::UserConfigManager;
    use crate::local_runtime::configuration::{SessionConfigInput, UserConfigSources};
    use crate::local_runtime::session::SessionPersistentState;
    use crate::local_runtime::session::deletion::SessionDeleteResult;
    use crate::local_runtime::session_controller::SessionController;

    use super::*;

    fn workspace() -> (tempfile::TempDir, PathBuf) {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().canonicalize().unwrap();
        (directory, path)
    }

    #[tokio::test]
    async fn terminal_data_slot_checks_wake_waiting_dispatches() {
        let endpoint = reserve_test_machine(&SessionId::generate());
        for _ in 0..2 {
            let expected = io::ErrorKind::NotConnected;
            let released = endpoint.connection_released.notified();
            tokio::pin!(released);
            assert!(futures_util::poll!(&mut released).is_pending());

            let error = endpoint
                .with_pair_slot(false, |_| -> io::Result<()> {
                    panic!("a closed or missing pair cannot dispatch")
                })
                .unwrap_err();
            assert_eq!(error.kind(), expected);
            assert!(futures_util::poll!(&mut released).is_ready());

            endpoint.close_dispatch();
        }
    }

    fn reserve_test_machine(marker: &SessionId) -> LocalExecutionEndpoint {
        LocalExecutionEndpoint::reserve_local_machine(
            marker,
            EnvironmentId::new("local"),
            Generation::new(NonZeroU64::MIN),
        )
        .unwrap()
    }

    fn machine_owner(endpoint: &LocalExecutionEndpoint) -> &LocalExecutionEndpoint {
        match &endpoint.authority {
            EndpointAuthority::Context { machine, .. } => machine,
            _ => endpoint,
        }
    }

    fn bundle(endpoint: &LocalExecutionEndpoint) -> Bootstrap {
        let mut file = std::fs::File::open(endpoint.bootstrap_path()).unwrap();
        read_record(&mut file).unwrap()
    }

    fn socket_path(bundle: &Bootstrap) -> &Path {
        match &bundle.endpoint {
            BootstrapEndpoint::Unix { socket_path } => socket_path,
            BootstrapEndpoint::WebSocket { .. } => panic!("a unix bundle is expected"),
        }
    }

    fn create(
        registry: &SessionExecutionRegistry,
        session: &SessionId,
        workspace: &Path,
    ) -> Arc<Slot> {
        match registry.claim(session, workspace.to_path_buf()).unwrap() {
            Claim::Create(slot) => slot,
            Claim::Existing(_) => panic!("no endpoint has been published yet"),
        }
    }

    fn prepare(
        slot: &Slot,
        session: &SessionId,
        workspace: &Path,
    ) -> (Arc<LocalExecutionEndpoint>, UnixStream) {
        let (endpoint, peer) = scripted_context(
            session,
            workspace,
            BTreeSet::from([Capability::Connection]),
            control_peer_loop,
        );
        assert!(slot.publish(&endpoint));
        (endpoint, peer)
    }

    #[test]
    fn concurrent_claims_publish_one_endpoint_that_every_later_claim_shares() {
        let registry = SessionExecutionRegistry::default();
        let session = SessionId::generate();
        let (_dir, workspace) = workspace();
        let barrier = std::sync::Barrier::new(2);
        let outcomes: Vec<_> = std::thread::scope(|scope| {
            let mut handles = Vec::new();
            for _ in 0..2 {
                let barrier = &barrier;
                let registry = &registry;
                let session = &session;
                let workspace = &workspace;
                handles.push(scope.spawn(move || {
                    barrier.wait();
                    registry.claim(session, workspace.clone())
                }));
            }
            handles
                .into_iter()
                .map(|handle| handle.join().unwrap())
                .collect()
        });
        let mut slot = None;
        for outcome in outcomes {
            match outcome {
                Ok(Claim::Create(claimed)) => assert!(slot.replace(claimed).is_none()),
                Ok(Claim::Existing(_)) => panic!("no endpoint is published yet"),
                Err(error) => assert!(
                    error.to_string().contains("preparation in progress"),
                    "{error}"
                ),
            }
        }
        let slot = slot.expect("exactly one claimant prepares");
        let (endpoint, _peer) = prepare(&slot, &session, &workspace);
        let published = match registry.claim(&session, workspace.clone()).unwrap() {
            Claim::Existing(endpoint) => endpoint,
            Claim::Create(_) => panic!("the published endpoint is claimed as-is"),
        };
        assert!(Arc::ptr_eq(&published, &endpoint));
        assert!(published.control().is_some());
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn stale_launcher_workspace_does_not_block_management() {
        let (_root, manager, sessions) = fixture(1).await;
        let workspace = manager
            .execution_session_workspace(&sessions[0])
            .await
            .unwrap();
        let moved = workspace.with_extension("moved");
        manager
            .seed_workspaces(std::slice::from_ref(&workspace))
            .await
            .unwrap();
        let row = manager.list_workspaces().unwrap().pop().unwrap();
        std::fs::rename(&workspace, &moved).unwrap();
        manager
            .seed_workspaces(std::slice::from_ref(&workspace))
            .await
            .unwrap();
        std::fs::create_dir(&workspace).unwrap();
        manager.seed_workspaces(&[workspace]).await.unwrap();
        assert_eq!(manager.list_workspaces().unwrap()[0].id, row.id);
        assert!(manager.session_file_endpoint(&sessions[0]).await.is_err());
        manager.remove_workspace(row.id).await.unwrap();
        assert!(manager.list_workspaces().unwrap().is_empty());
        manager.shutdown_workspace_machine().await.unwrap();
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn renamed_workspace_requires_removal_before_registration() {
        let (_root, manager, sessions) = fixture(1).await;
        let workspace = manager
            .execution_session_workspace(&sessions[0])
            .await
            .unwrap();
        let moved = workspace.with_extension("moved");
        let register = |path| {
            manager.register_workspace(path, None, tokio_util::sync::CancellationToken::new())
        };
        let row = register(workspace.clone()).await.unwrap();
        assert_eq!(register(workspace.clone()).await.unwrap().id, row.id);
        std::fs::rename(&workspace, &moved).unwrap();
        let error = register(moved.clone()).await.unwrap_err();
        assert!(error.to_string().contains(workspace.to_str().unwrap()));
        assert_eq!(manager.list_workspaces().unwrap().len(), 1);
        manager.remove_workspace(row.id).await.unwrap();
        assert_ne!(register(moved).await.unwrap().id, row.id);
        manager.shutdown_workspace_machine().await.unwrap();
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn local_client_exit_reopens_the_session_on_a_new_generation() {
        let (_root, manager, sessions) = fixture(1).await;
        let session = &sessions[0];
        let workspace = manager.execution_session_workspace(session).await.unwrap();
        manager.seed_workspaces(&[workspace]).await.unwrap();
        let first = manager.session_file_endpoint(session).await.unwrap();
        manager.settle_fixture_local_machine().await.unwrap();
        assert!(first.control().is_none());
        let replacement = manager.session_file_endpoint(session).await.unwrap();
        let connected = replacement.control().is_some();
        let generation = |endpoint: &LocalExecutionEndpoint| match &endpoint.authority {
            EndpointAuthority::Context { id, .. } => id.generation,
            _ => panic!("expected Session context"),
        };
        manager.shutdown_workspace_machine().await.unwrap();
        assert!(connected, "Session reused a disconnected endpoint");
        assert_ne!(generation(&first), generation(&replacement));
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn two_sessions_share_the_machine_pair_and_isolate_write_tickets() {
        let (_root, manager, sessions) = fixture(2).await;
        let workspace = manager
            .execution_session_workspace(&sessions[0])
            .await
            .unwrap();
        manager.seed_workspaces(&[workspace]).await.unwrap();
        let a = manager.session_file_endpoint(&sessions[0]).await.unwrap();
        let b = manager.session_file_endpoint(&sessions[1]).await.unwrap();
        let (
            EndpointAuthority::Context { id: a_id, .. },
            EndpointAuthority::Context { id: b_id, .. },
        ) = (&a.authority, &b.authority)
        else {
            panic!("both Sessions use machine contexts");
        };
        assert_ne!(a_id, b_id);
        assert!(a.control().unwrap().same_pair(&b.control().unwrap()));
        tokio::task::block_in_place(|| {
            let prepare = |endpoint: &LocalExecutionEndpoint, path: &str| {
                endpoint
                    .with_connection(None, false, |connection| {
                        connection.prepare_write(
                            Path::new(path),
                            &rustx_execution_protocol::WriteExpectation::Absent,
                            b"prepared",
                            None,
                            &|| Ok(()),
                            &|| (),
                        )
                    })
                    .unwrap()
            };
            let ta = prepare(&a, "from-a");
            let tb = prepare(&b, "from-b");
            assert_eq!(ta.connection, tb.connection);
            assert_eq!(ta.ticket, tb.ticket);
            b.with_connection(None, false, |connection| {
                assert!(
                    connection
                        .abort_prepared(&ta, None, &|| Ok(()), &|| ())
                        .is_err()
                );
                connection.abort_prepared(&tb, None, &|| Ok(()), &|| ())
            })
            .unwrap();
            a.with_connection(None, false, |connection| {
                connection.abort_prepared(&ta, None, &|| Ok(()), &|| ())
            })
            .unwrap();
        });
        a.settle().await.unwrap();
        assert!(b.control().is_some());
        b.settle().await.unwrap();
        manager.shutdown_workspace_machine().await.unwrap();
    }

    #[test]
    fn a_fenced_claim_rejects_the_late_publication_forever() {
        let registry = SessionExecutionRegistry::default();
        let session = SessionId::generate();
        let (_dir, workspace) = workspace();
        let slot = create(&registry, &session, &workspace);
        assert!(registry.close_session_admission(&session).is_none());
        let endpoint = Arc::new(reserve_test_machine(&session));
        // The prepared endpoint is real but its binding is still Reserved;
        // publication is refused, and the stale endpoint never goes live.
        assert_eq!(endpoint.binding().status().phase, BindingPhase::Reserved);
        assert!(!slot.publish(&endpoint));
        drop(endpoint);
        match registry.claim(&session, workspace.clone()) {
            Err(error) => assert_eq!(
                error.to_string(),
                "execution binding is closed or has changed",
            ),
            Ok(_) => panic!("a fenced claim is never reissued"),
        }
    }

    #[tokio::test]
    async fn overdue_startup_keeps_the_recovery_fence() {
        for publish_before_wait in [false, true] {
            let (_root, workspace) = workspace();
            let session = SessionId::generate();
            let endpoint = Arc::new(
                reserve_test_machine(&session)
                    .with_recovery_fence(&workspace)
                    .unwrap(),
            );
            let reservation = rustx_execution_protocol::SessionId::new(session.as_str());
            let pending = || {
                rustx_execution_server::RecoveryFence::session_pending(&workspace, &reservation)
                    .unwrap()
            };
            let mut starting = Some(endpoint.begin_client_startup().unwrap());
            let cutoff = Instant::now();
            endpoint.close_dispatch_by(cutoff);
            if publish_before_wait {
                starting.take().unwrap().finish(None);
                // Even a caller with a longer budget must honor the Host cut.
                assert_eq!(
                    endpoint
                        .fence_connection_by(cutoff + Duration::from_secs(60))
                        .unwrap_err()
                        .kind(),
                    io::ErrorKind::TimedOut
                );
                assert!(pending());
            }
            let failure = endpoint.clone().settle_for_drain(cutoff).await.unwrap_err();
            assert_eq!(failure.kind(), io::ErrorKind::TimedOut);
            assert!(pending());
            if let Some(starting) = starting {
                starting.finish(None);
            }
            assert_eq!(
                endpoint.clone().settle().await.unwrap_err().kind(),
                io::ErrorKind::TimedOut
            );
            assert!(pending(), "late startup completion cannot clear the marker");
        }
    }

    #[tokio::test]
    async fn workspace_inventory_failure_blocks_context_and_removal_until_retry() {
        let (_root, manager, sessions) = fixture(1).await;
        let session = &sessions[0];
        let workspace = manager.execution_session_workspace(session).await.unwrap();
        let registration = manager
            .register_workspace(workspace, None, tokio_util::sync::CancellationToken::new())
            .await
            .unwrap();
        let pending = manager
            .configuration
            .runtime_root()
            .join("execution-pending");
        let broken = pending.join("broken.json");
        std::fs::write(&broken, b"{").unwrap();
        assert!(
            manager
                .workspace_observation(registration.id)
                .await
                .is_err()
        );
        assert!(manager.session_file_endpoint(session).await.is_err());
        assert!(manager.execution_endpoint(session).is_err());
        std::fs::remove_file(&broken).unwrap();
        manager.session_file_endpoint(session).await.unwrap();

        std::fs::write(&broken, b"{").unwrap();
        assert!(manager.remove_workspace(registration.id).await.is_err());
        assert_eq!(std::fs::read(&broken).unwrap(), b"{");
        std::fs::remove_file(&broken).unwrap();
        manager.remove_workspace(registration.id).await.unwrap();
        manager.shutdown_workspace_machine().await.unwrap();
    }

    #[tokio::test]
    async fn a_dropped_caller_never_strands_the_claim() {
        let (_root, manager, sessions) = fixture(1).await;
        let workspace = manager
            .execution_session_workspace(&sessions[0])
            .await
            .unwrap();
        let registration = manager
            .register_workspace(workspace, None, tokio_util::sync::CancellationToken::new())
            .await
            .unwrap();
        let slot = create(&manager.execution, &sessions[0], &registration.path);
        let machine = manager.workspace_machine().await.unwrap();
        let (entered, waiting) = tokio::sync::oneshot::channel();
        let (release, parked) = std::sync::mpsc::channel();
        let preparing = tokio::task::spawn_blocking({
            let manager = manager.clone();
            let session = rustx_execution_protocol::SessionId::new(sessions[0].as_str());
            move || {
                entered.send(()).unwrap();
                parked.recv().unwrap();
                manager
                    .open_registered_session(&machine, session, &registration, &slot, || false)
                    .unwrap()
            }
        });
        waiting.await.unwrap();
        let (done, completion) = tokio::sync::oneshot::channel();
        let forward = tokio::spawn(async move {
            let _ = done.send(preparing.await.unwrap());
        });
        drop(completion);
        release.send(()).unwrap();
        forward.await.unwrap();
        let published = manager.execution_endpoint(&sessions[0]).unwrap();
        assert!(published.control().is_some());
        assert!(Arc::ptr_eq(
            &published,
            &manager.session_file_endpoint(&sessions[0]).await.unwrap()
        ));
        manager.shutdown_workspace_machine().await.unwrap();
    }

    /// A real controller, catalog and manager: two cold Sessions recorded
    /// against one canonical workspace, durable only — never loaded.
    async fn fixture(count: usize) -> (tempfile::TempDir, SessionRuntimeManager, Vec<SessionId>) {
        let root = tempfile::tempdir().unwrap();
        let home = root.path().join("home");
        std::fs::create_dir_all(home.join("rustx")).unwrap();
        let runtime = root.path().join("runtime");
        std::fs::create_dir(&runtime).unwrap();
        let controller = SessionController::open(&runtime).unwrap();
        let workspace_dir = root.path().join("workspace");
        std::fs::create_dir(&workspace_dir).unwrap();
        let workspace = workspace_dir.canonicalize().unwrap();
        let mut sessions = Vec::new();
        for _ in 0..count {
            sessions.push(
                controller
                    .create_session(SessionPersistentState::from_input(
                        &SessionConfigInput::new(workspace.clone()),
                    ))
                    .await
                    .unwrap()
                    .session
                    .id,
            );
        }
        let manager = SessionRuntimeManager::new(
            controller,
            UserConfigManager::new(UserConfigSources {
                home_directory: home.clone(),
                config_path: home.join("rustx").join("rustx.toml"),
                runtime_root: runtime,
            })
            .unwrap(),
            CredentialSnapshot::default(),
            LocalRuntimeDependencies::default(),
            super::super::RuntimeResidencyPolicy {
                max_resident_runtimes: Some(8),
                idle_grace: std::time::Duration::from_secs(300),
            },
        )
        .unwrap();
        (root, manager, sessions)
    }

    /// A scripted peer: returns its socket after answering exactly one
    /// range request with a checked reply.
    fn answer_range(mut client: UnixStream, expected: &Path) -> UnixStream {
        let request: ClientRequest = read_session_request(&mut client).unwrap();
        let ClientRequest::ReadRange {
            relative_path,
            offset,
            ..
        } = request
        else {
            panic!("expected a range request");
        };
        assert_eq!(relative_path, expected);
        write_record(
            &mut client,
            &ClientReply::Range {
                data_base64: base64::engine::general_purpose::STANDARD.encode(b"ab"),
                offset,
                next_offset: None,
                metadata: FileStamp {
                    size: DecimalU64::new(2),
                    revision: "a".repeat(64),
                    identity: String::from("1:1"),
                    modified_at_ms: None,
                },
            },
        )
        .unwrap();
        client
    }

    /// A scripted metadata answer for exactly one `GetMetadata` request.
    fn answer_metadata(mut client: UnixStream, expected: &Path) -> UnixStream {
        let request: ClientRequest = read_session_request(&mut client).unwrap();
        let ClientRequest::GetMetadata { relative_path } = request else {
            panic!("expected a metadata request");
        };
        assert_eq!(relative_path, expected);
        write_record(
            &mut client,
            &ClientReply::Metadata {
                metadata: EntryStamp {
                    mode: 0o700,
                    kind: EntryKind::Symlink,
                    stamp: FileStamp {
                        size: DecimalU64::new(0),
                        revision: "b".repeat(64),
                        identity: String::from("2:2"),
                        modified_at_ms: None,
                    },
                },
            },
        )
        .unwrap();
        client
    }

    /// A scripted page answer for exactly one `ReadDirectory` request.
    fn answer_directory(mut client: UnixStream, expected: &Path) -> UnixStream {
        let request: ClientRequest = read_session_request(&mut client).unwrap();
        let ClientRequest::ReadDirectory {
            relative_path,
            offset,
            limit,
            ..
        } = request
        else {
            panic!("expected a directory request");
        };
        assert_eq!((relative_path.as_path(), offset, limit), (expected, 0, 16));
        let stamp = |revision: char, identity: &str| EntryStamp {
            mode: 0o700,
            kind: EntryKind::RegularFile,
            stamp: FileStamp {
                size: DecimalU64::new(1),
                revision: revision.to_string().repeat(64),
                identity: identity.into(),
                modified_at_ms: None,
            },
        };
        write_record(
            &mut client,
            &ClientReply::Directory {
                skipped: 0,
                revision: "c".repeat(64),
                entries: vec![
                    rustx_execution_protocol::PageEntry {
                        name: String::from("a"),
                        metadata: stamp('a', "1:1"),
                    },
                    rustx_execution_protocol::PageEntry {
                        name: String::from("b"),
                        metadata: stamp('b', "1:2"),
                    },
                ],
                next_offset: None,
            },
        )
        .unwrap();
        client
    }

    /// The client-side `ControlHello` a paired test lane carries: the
    /// data Hello's exact identity plus the challenge the Server issued.
    fn scripted_machine_paths() -> rustx_execution_protocol::machine::MachinePaths {
        rustx_execution_protocol::machine::MachinePaths {
            cwd: "/client".into(),
            home: "/client".into(),
            roots: vec!["/".into()],
            user_root: "/client/rustx".into(),
        }
    }

    fn read_session_request(peer: &mut UnixStream) -> io::Result<ClientRequest> {
        match read_record(peer)? {
            rustx_execution_protocol::machine::MachineRequest::Ping => Ok(ClientRequest::Ping),
            rustx_execution_protocol::machine::MachineRequest::Session { request, .. } => {
                Ok(request)
            }
            _ => Err(io::ErrorKind::InvalidData.into()),
        }
    }

    fn control_peer_hello(
        hello: &Hello,
        challenge: rustx_execution_protocol::PairingNonce,
    ) -> PeerHello {
        PeerHello::Control(rustx_execution_protocol::ControlHello {
            version: hello.version,

            environment: hello.environment.clone(),
            instance: hello.instance.clone(),
            generation: hello.generation,

            credential: hello.credential.clone(),
            connection_nonce: challenge,
        })
    }

    /// The minimal control-lane loop a scripted peer runs so the paired
    /// binding stays live: each `ControlPoll` carries a fresh nonce and
    /// the receipt for the previous request; `Health` echoes, `Revoke`
    /// acknowledges, and `CancelMutation` answers `Unknown` — these
    /// scripted peers stage no local mutations. The loop ends with the
    /// lane.
    fn control_peer_loop(peer: UnixStream) {
        control_peer_loop_with(peer, |_| ());
    }

    fn control_peer_loop_with(mut peer: UnixStream, before_reply: impl Fn(&ControlRequest)) {
        let mut sequence = 1_u64;
        let mut receipt: Option<ControlReply> = None;
        loop {
            let health = DecimalU64::new(sequence);
            if write_record(
                &mut peer,
                &ControlPoll {
                    sequence: DecimalU64::new(sequence),
                    receipt: receipt.take(),
                    health,
                    ready_watches: Vec::new(),
                },
            )
            .is_err()
            {
                return;
            }
            let Ok(turn) = read_record::<ControlTurn>(&mut peer) else {
                return;
            };
            if turn.sequence != DecimalU64::new(sequence) || turn.health != health {
                return;
            }
            sequence += 1;
            let Some(request) = turn.request else {
                std::thread::sleep(Duration::from_millis(20));
                continue;
            };
            before_reply(&request);
            let done = matches!(request, ControlRequest::Revoke);
            receipt = Some(match request {
                ControlRequest::Health { nonce } => ControlReply::Healthy { nonce },
                ControlRequest::CancelMutation { ticket, .. } => ControlReply::MutationCancelled {
                    ticket,
                    disposition: rustx_execution_protocol::CancelDisposition::Unknown,
                },
                ControlRequest::Revoke => ControlReply::Revoked,
                ControlRequest::StopWatch { id, .. } => {
                    ControlReply::WatchStopped { id, settled: true }
                }
                ControlRequest::CancelConfigWatch { context } => {
                    ControlReply::ConfigWatchCancelled { context }
                }
                ControlRequest::CancelProcess { key } => ControlReply::ProcessCancelled {
                    key,
                    disposition: rustx_execution_protocol::ProcessCancelDisposition::Unknown,
                },
            });
            if done {
                let _ = write_record(
                    &mut peer,
                    &ControlPoll {
                        sequence: DecimalU64::new(sequence),
                        receipt,
                        health: DecimalU64::new(sequence),
                        ready_watches: Vec::new(),
                    },
                );
                return;
            }
        }
    }

    /// Asserts the peer socket holds no further bytes.
    fn wire_is_quiet(client: &mut UnixStream) {
        client.set_nonblocking(true).unwrap();
        let mut byte = [0u8; 1];
        assert_eq!(
            client.read(&mut byte).unwrap_err().kind(),
            io::ErrorKind::WouldBlock
        );
        client.set_nonblocking(false).unwrap();
    }

    /// Asserts the peer socket is at EOF — only a terminal revoke shuts
    /// the physical stream; an ordinary denied dispatch stays quiet.
    fn wire_is_closed(client: &mut UnixStream) {
        client.set_nonblocking(true).unwrap();
        let mut byte = [0u8; 1];
        assert_eq!(client.read(&mut byte).unwrap(), 0);
        client.set_nonblocking(false).unwrap();
    }

    #[tokio::test]
    async fn the_endpoint_dispatches_one_bounded_read_for_its_own_session() {
        let (_root, manager, sessions) = fixture(2).await;

        // A lookup never creates: unknown and unreserved Sessions get an
        // explicit absence and no registry state is allocated.
        let unknown = SessionId::generate();
        assert!(manager.execution_endpoint(&unknown).is_err());
        assert!(manager.execution_endpoint(&sessions[0]).is_err());
        assert!(manager.execution_endpoint(&sessions[1]).is_err());
        assert!(
            manager
                .execution
                .slots
                .lock()
                .expect("execution registry mutex")
                .is_empty(),
            "a lookup allocates nothing"
        );

        let workspace = manager
            .execution_session_workspace(&sessions[0])
            .await
            .unwrap();
        let (endpoint, client) = scripted_context(
            &sessions[0],
            &workspace,
            read_capabilities(),
            control_peer_loop,
        );
        assert!(manager.execution_endpoint(&sessions[1]).is_err());

        // Session A dispatches: the scripted peer answers a checked reply.
        let answer = std::thread::spawn(move || answer_range(client, Path::new("blob")));
        let first_endpoint = endpoint.clone();
        let range = tokio::task::spawn_blocking(move || {
            first_endpoint.read_range(Path::new("blob"), 0, 64, None)
        })
        .await
        .unwrap()
        .unwrap();
        assert_eq!(range.bytes, b"ab");
        assert_eq!(range.metadata.size.get(), 2);
        assert_eq!(range.metadata.revision, "a".repeat(64));
        let client = answer.join().unwrap();

        // A caller's absolute path inside the workspace strips the exact
        // reserved prefix before dispatch.
        let answer = std::thread::spawn(move || answer_range(client, Path::new("blob")));
        let second_endpoint = endpoint.clone();
        let range = tokio::task::spawn_blocking(move || {
            second_endpoint.read_range(&second_endpoint.workspace().join("blob"), 0, 64, None)
        })
        .await
        .unwrap()
        .unwrap();
        assert_eq!(range.bytes, b"ab");
        let mut client = answer.join().unwrap();

        // The root itself is a legal query target but never a file:
        // `read_range` denies it along with the empty path.
        for path in [endpoint.workspace().to_owned(), PathBuf::new()] {
            assert_eq!(
                endpoint.read_range(&path, 0, 64, None).unwrap_err().kind(),
                io::ErrorKind::PermissionDenied,
                "{path:?}"
            );
        }

        // Foreign and traversal paths are refused before any request byte
        // is written.
        for path in [
            PathBuf::from("/etc/hostname"),
            PathBuf::from("../escape"),
            endpoint.workspace().join("../escape"),
            endpoint.workspace().join("a/../../x"),
            // `components()`/`strip_prefix()` would silently normalize
            // the interior `.` away — the raw segment must be refused.
            endpoint.workspace().join("./blob"),
            PathBuf::from("a/./blob"),
            PathBuf::from("a\0b"),
        ] {
            assert_eq!(
                endpoint.read_range(&path, 0, 64, None).unwrap_err().kind(),
                io::ErrorKind::PermissionDenied,
                "{path:?}"
            );
        }
        wire_is_quiet(&mut client);
    }

    /// The metadata and directory dispatches share the same serialization
    /// and lexical gate; the workspace root itself is legal for them only.
    #[tokio::test]
    async fn the_endpoint_dispatches_workspace_queries_for_its_own_session() {
        let (_root, manager, sessions) = fixture(1).await;
        let workspace = manager
            .execution_session_workspace(&sessions[0])
            .await
            .unwrap();
        let (endpoint, client) = scripted_context(
            &sessions[0],
            &workspace,
            read_capabilities(),
            control_peer_loop,
        );

        // Leaf and root metadata, then a bounded page of the root.
        let answer = std::thread::spawn(move || answer_metadata(client, Path::new("link")));
        let metadata = endpoint.entry_metadata(Path::new("link")).unwrap();
        assert!(metadata.is_symlink && !metadata.is_file);
        let client = answer.join().unwrap();
        let answer = std::thread::spawn(move || answer_metadata(client, Path::new("")));
        let root_meta = endpoint.entry_metadata(endpoint.workspace()).unwrap();
        assert!(root_meta.is_symlink && !root_meta.is_file);
        let client = answer.join().unwrap();
        let answer = std::thread::spawn(move || answer_directory(client, Path::new("")));
        let page = endpoint
            .directory_page(endpoint.workspace(), 0, 16, None)
            .unwrap();
        assert_eq!(page.entries.len(), 2);
        assert_eq!(page.entries[0].file_name, "a");
        assert_eq!(page.next_offset, None);
        let client = answer.join().unwrap();

        // A bare `.` spells the same root only for the queries.
        let answer = std::thread::spawn(move || answer_metadata(client, Path::new("")));
        endpoint.entry_metadata(Path::new(".")).unwrap();
        let mut client = answer.join().unwrap();

        // Foreign and traversal paths are refused before any request byte
        // is written.
        for path in [
            PathBuf::from("/etc/hostname"),
            PathBuf::from("../escape"),
            endpoint.workspace().join("../escape"),
            endpoint.workspace().join("a/../../x"),
            endpoint.workspace().join("./blob"),
            PathBuf::from("a/./blob"),
            PathBuf::from("a\0b"),
        ] {
            assert_eq!(
                endpoint.entry_metadata(&path).unwrap_err().kind(),
                io::ErrorKind::PermissionDenied,
                "{path:?}"
            );
            assert_eq!(
                endpoint
                    .directory_page(&path, 0, 16, None)
                    .unwrap_err()
                    .kind(),
                io::ErrorKind::PermissionDenied,
                "{path:?}"
            );
        }
        wire_is_quiet(&mut client);
    }

    #[tokio::test]
    async fn revocation_denies_a_context_and_draining_rejects_new_claims() {
        let (_root, manager, sessions) = fixture(2).await;
        let endpoint = manager
            .bind_existing_session_workspace(&sessions[0])
            .await
            .unwrap();
        manager
            .execution
            .close_session_admission(&sessions[0])
            .unwrap()
            .settle()
            .await
            .unwrap();
        assert!(endpoint.control().is_none());
        assert!(machine_owner(&endpoint).control().is_some());
        assert_eq!(
            tokio::task::spawn_blocking(move || endpoint.read_range(Path::new("file"), 0, 8, None))
                .await
                .unwrap()
                .unwrap_err()
                .kind(),
            io::ErrorKind::NotConnected
        );
        manager.begin_draining(
            Instant::now() + rustx_execution_protocol::transport::CONTROL_COMMAND_TIMEOUT,
        );
        assert!(matches!(
            manager.session_file_endpoint(&sessions[1]).await,
            Err(RuntimeManagerError::Draining)
        ));
        manager.shutdown_workspace_machine().await.unwrap();
    }

    #[tokio::test]
    async fn the_manager_claims_cold_catalog_metadata_and_delete_revokes() {
        let (_root, manager, sessions) = fixture(2).await;
        let endpoint = manager
            .bind_existing_session_workspace(&sessions[0])
            .await
            .unwrap();
        assert_eq!(
            endpoint.admission().unwrap().session.as_str(),
            sessions[0].as_str()
        );
        let SessionDeleteResult::Stale {
            actual_revision, ..
        } = manager
            .delete_session(&sessions[0], "not-the-revision")
            .await
            .unwrap()
        else {
            panic!("a wrong revision is stale before any fencing");
        };
        assert!(Arc::ptr_eq(
            &manager.session_file_endpoint(&sessions[0]).await.unwrap(),
            &endpoint
        ));
        let SessionDeleteResult::Deleted { .. } = manager
            .delete_session(&sessions[0], &actual_revision)
            .await
            .unwrap()
        else {
            panic!("the cold Session is deletable");
        };
        assert!(endpoint.control().is_none());
        assert!(machine_owner(&endpoint).control().is_some());
        assert!(manager.session_file_endpoint(&sessions[0]).await.is_err());
        manager.shutdown_workspace_machine().await.unwrap();
    }

    #[cfg(feature = "mcp-fixture")]
    pub(crate) struct AdmittedTestExecution {
        pub(crate) session: SessionId,
        pub(crate) scope: SessionExecutionScope,
        _endpoint: Arc<LocalExecutionEndpoint>,
        _registry: Arc<SessionExecutionRegistry>,
    }

    #[cfg(feature = "mcp-fixture")]
    pub(crate) fn admitted_scope_for_workspace(
        workspace: &Path,
        capabilities: BTreeSet<Capability>,
    ) -> (AdmittedTestExecution, UnixStream) {
        let registry = Arc::new(SessionExecutionRegistry::default());
        let session = SessionId::generate();
        let slot = create(&registry, &session, workspace);
        let (endpoint, client) =
            scripted_context(&session, workspace, capabilities, control_peer_loop);
        assert!(slot.publish(&endpoint));
        let scope = scope_for(&registry, &session);
        (
            AdmittedTestExecution {
                session,
                scope,
                _endpoint: endpoint,
                _registry: registry,
            },
            client,
        )
    }

    /// One registry-claimed, published endpoint with a scripted peer
    /// admitted under `capabilities`: the claim registry, the Session it
    /// names, the endpoint, the peer socket, the workspace root, and the
    /// workspace directory kept alive.
    fn admitted_endpoint(
        capabilities: BTreeSet<Capability>,
    ) -> (
        Arc<SessionExecutionRegistry>,
        SessionId,
        Arc<LocalExecutionEndpoint>,
        UnixStream,
        PathBuf,
        tempfile::TempDir,
    ) {
        admitted_endpoint_with(capabilities, control_peer_loop)
    }

    fn admitted_endpoint_with(
        capabilities: BTreeSet<Capability>,
        control_loop: impl FnOnce(UnixStream) + Send + 'static,
    ) -> (
        Arc<SessionExecutionRegistry>,
        SessionId,
        Arc<LocalExecutionEndpoint>,
        UnixStream,
        PathBuf,
        tempfile::TempDir,
    ) {
        let registry = Arc::new(SessionExecutionRegistry::default());
        let session = SessionId::generate();
        let (dir, workspace) = workspace();
        let slot = create(&registry, &session, &workspace);
        let (endpoint, client) = scripted_context(&session, &workspace, capabilities, control_loop);
        assert!(slot.publish(&endpoint));
        (registry, session, endpoint, client, workspace, dir)
    }

    fn read_capabilities() -> BTreeSet<Capability> {
        BTreeSet::from([
            Capability::Connection,
            Capability::ReadRange,
            Capability::DirectoryMetadata,
        ])
    }

    fn scripted_context(
        session: &SessionId,
        workspace: &Path,
        capabilities: BTreeSet<Capability>,
        control_loop: impl FnOnce(UnixStream) + Send + 'static,
    ) -> (Arc<LocalExecutionEndpoint>, UnixStream) {
        use rustx_execution_protocol::machine::{ContextId, DirectoryIdentity, MachineRequest};
        use std::os::unix::fs::MetadataExt as _;
        let machine = Arc::new(reserve_test_machine(&SessionId::generate()));
        let mut peer = admit_scripted_peer(&machine, capabilities, control_loop);
        let metadata = std::fs::metadata(workspace).unwrap();
        let registration = crate::local_runtime::environment::workspaces::WorkspaceRegistration {
            id: uuid::Uuid::new_v4(),
            environment_id: EnvironmentId::new("local"),
            path: workspace.to_owned(),
            display_name: "Scripted workspace".into(),
            identity: DirectoryIdentity {
                device: metadata.dev().into(),
                inode: metadata.ino().into(),
            },
            removing: false,
        };
        let context = ContextId {
            session: rustx_execution_protocol::SessionId::new(session.as_str()),
            generation: Generation::new(NonZeroU64::MIN),
        };
        let endpoint = std::thread::scope(|scope| {
            let reply = scope.spawn(|| {
                assert_eq!(
                    read_record::<MachineRequest>(&mut peer).unwrap(),
                    MachineRequest::OpenContext {
                        context: context.clone(),
                        workspace: workspace.to_owned(),
                        expected: Some(registration.identity),
                    }
                );
                write_record(&mut peer, &ClientReply::ContextOpened).unwrap();
            });
            let endpoint = scope.spawn(|| {
                let runtime = tokio::runtime::Builder::new_current_thread()
                    .enable_all()
                    .build()
                    .unwrap();
                runtime.block_on(async {
                    tokio::task::spawn_blocking({
                        let (machine, context, registration) =
                            (machine.clone(), context.clone(), registration.clone());
                        move || {
                            machine
                                .open_machine_context(&context, &registration)
                                .unwrap()
                        }
                    })
                    .await
                    .unwrap()
                })
            });
            reply.join().unwrap();
            endpoint.join().unwrap()
        });
        (endpoint, peer)
    }

    fn admit_scripted_peer(
        endpoint: &LocalExecutionEndpoint,
        capabilities: BTreeSet<Capability>,
        control_loop: impl FnOnce(UnixStream) + Send + 'static,
    ) -> UnixStream {
        let published = bundle(endpoint);
        let mut client = UnixStream::connect(socket_path(&published)).unwrap();
        let hello = Hello {
            version: PROTOCOL_VERSION,

            environment: published.environment.clone(),
            instance: published.instance.clone(),
            generation: published.generation,

            paths: scripted_machine_paths(),
            capabilities,
            credential: published.credential.clone(),
        };
        let (accepted, _) = match endpoint.listener() {
            ExecutionListener::Unix(listener) => listener.accept().unwrap(),
            ExecutionListener::WebSocket(_) => panic!("unix endpoint expected"),
        };
        write_record(&mut client, &PeerHello::Data(hello.clone())).unwrap();
        assert!(matches!(
            endpoint.admit_local_stream(accepted).unwrap(),
            EndpointAdmission::Pending
        ));
        let reply: DataHelloReply = read_record(&mut client).unwrap();
        let Ok(data) = reply else {
            panic!("the scripted Hello is admitted");
        };
        let mut control = UnixStream::connect(socket_path(&bundle(endpoint))).unwrap();
        let (accepted, _) = match endpoint.listener() {
            ExecutionListener::Unix(listener) => listener.accept().unwrap(),
            ExecutionListener::WebSocket(_) => panic!("unix endpoint expected"),
        };
        write_record(&mut control, &control_peer_hello(&hello, data.challenge)).unwrap();
        assert_eq!(
            endpoint.admit_local_stream(accepted).unwrap(),
            EndpointAdmission::Live
        );
        let reply: ControlHelloReply = read_record(&mut control).unwrap();
        assert!(reply.is_ok(), "the honest control lane commits: {reply:?}");
        std::thread::spawn(move || control_loop(control));
        client
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 4)]
    async fn pending_skill_release_waits_behind_a_healthy_data_owner() {
        use rustx_execution_protocol::skills::{Reply, Request};

        let (_registry, _, endpoint, mut client, _, _root) = admitted_endpoint(BTreeSet::from([
            Capability::Connection,
            Capability::UserSkills,
        ]));
        let control = endpoint.control().unwrap();
        let (held, holding) = tokio::sync::oneshot::channel();
        let (release, released) = std::sync::mpsc::channel();
        let busy = tokio::task::spawn_blocking({
            let endpoint = endpoint.clone();
            move || {
                endpoint.hold_data_exchange_for_test(|| {
                    held.send(()).unwrap();
                    released.recv().unwrap();
                })
            }
        });
        holding.await.unwrap();
        assert_eq!(
            endpoint
                .release_retained_record(Duration::from_millis(30), |_, _| {
                    panic!("the healthy owner still holds the data lane");
                })
                .await,
            RetainedRelease::Busy
        );
        let lease = uuid::Uuid::new_v4();
        let cleanup = tokio::spawn(endpoint.clone().release_package_lease(
            rustx_execution_protocol::skills::PackageCollection::Skill,
            lease,
            Duration::from_secs(3),
        ));
        release.send(()).unwrap();
        busy.await.unwrap().unwrap();
        let client = tokio::task::spawn_blocking(move || {
            client
                .set_read_timeout(Some(Duration::from_secs(3)))
                .unwrap();
            let request = read_session_request(&mut client).unwrap();
            assert_eq!(
                request,
                ClientRequest::UserSkills(Request::ReleaseLease { lease })
            );
            write_record(&mut client, &ClientReply::UserSkills(Reply::LeaseReleased)).unwrap();
            client
        })
        .await
        .unwrap();
        cleanup.await.unwrap();
        assert!(endpoint.control().unwrap().same_pair(&control));
        drop(client);
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 4)]
    async fn drain_rejects_new_requests_while_the_client_withholds_revocation() {
        use crate::app_server::{
            RequestLane,
            host::{AppServerHost, HostAdmissionError},
        };
        let (_root, manager, _) = fixture(0).await;
        let endpoint = manager.reserve_unix_workspace_machine().await.unwrap();
        manager
            .use_remote_workspace_machine(endpoint.clone())
            .unwrap();
        let (seen_tx, seen) = tokio::sync::oneshot::channel();
        let seen_tx = std::sync::Mutex::new(Some(seen_tx));
        let (release, hold) = std::sync::mpsc::channel::<()>();
        let _client = admit_scripted_peer(
            &endpoint,
            BTreeSet::from([Capability::Connection]),
            move |control| {
                control_peer_loop_with(control, |request| {
                    if matches!(request, ControlRequest::Revoke) {
                        seen_tx.lock().unwrap().take().unwrap().send(()).unwrap();
                        let _ = hold.recv();
                    }
                });
            },
        );
        let host = AppServerHost::new(
            manager,
            crate::local_runtime::app_server_policy::AppServerPolicy::default(),
        );
        let deadline = Instant::now() + std::time::Duration::from_secs(2);
        host.begin_drain_by(deadline);
        let settlement = tokio::spawn(endpoint.clone().settle_for_drain(deadline));
        tokio::time::timeout_at(tokio::time::Instant::from_std(deadline), seen)
            .await
            .unwrap()
            .unwrap();
        assert!(!host.admission_boundary_is_held());
        assert!(host.server_draining());
        assert_eq!(
            endpoint
                .with_pair_slot(false, |_| Ok(()))
                .unwrap_err()
                .kind(),
            io::ErrorKind::NotConnected,
        );
        assert!(matches!(
            host.admit_request(RequestLane::Control, |_| panic!("draining request entered")),
            Err(HostAdmissionError::ServerDraining)
        ));
        let failure = tokio::time::timeout(std::time::Duration::from_secs(5), settlement)
            .await
            .unwrap()
            .unwrap()
            .unwrap_err();
        assert!(Instant::now() >= deadline);
        assert_eq!(failure.to_string(), "control command outlived its budget");
        assert_eq!(endpoint.binding().status().phase, BindingPhase::Revoked);
        assert!(!endpoint.binding().awaiting_revocation_recovery());
        assert!(!endpoint.binding().revocation_confirmed());
        release.send(()).unwrap();
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 4)]
    async fn drain_at_cutoff_joins_confirmed_revocation_before_reporting_success() {
        let (_root, workspace) = workspace();
        let session = SessionId::generate();
        let endpoint = Arc::new(
            reserve_test_machine(&session)
                .with_recovery_fence(&workspace)
                .unwrap(),
        );
        let reservation = rustx_execution_protocol::SessionId::new(session.as_str());
        let mut data = admit_scripted_peer(
            &endpoint,
            BTreeSet::from([Capability::Connection]),
            control_peer_loop,
        );
        let (entered, confirmed) = tokio::sync::oneshot::channel();
        let (release, resume) = std::sync::mpsc::channel();
        endpoint
            .test_hooks
            .lock()
            .unwrap()
            .before_settlement_cleanup = Some((entered, resume));
        let settling = tokio::spawn(endpoint.clone().settle());
        tokio::time::timeout(Duration::from_secs(10), confirmed)
            .await
            .unwrap()
            .unwrap();
        assert!(endpoint.binding().revocation_confirmed());
        assert!(
            rustx_execution_server::RecoveryFence::session_pending(&workspace, &reservation)
                .unwrap()
        );

        let mut drain = tokio::spawn(endpoint.clone().settle_for_drain(Instant::now()));
        tokio::select! {
            result = &mut drain => panic!("drain returned {result:?} before cleanup"),
            () = endpoint.settlement_joined.notified() => (),
            () = tokio::time::sleep(Duration::from_secs(10)) => panic!("drain did not join settlement"),
        }
        release.send(()).unwrap();
        drain.await.unwrap().unwrap();
        settling.await.unwrap().unwrap();
        assert_eq!(endpoint.binding().status().phase, BindingPhase::Revoked);
        wire_is_closed(&mut data);
        rustx_execution_server::RecoveryFence::require_session_settled(&workspace, &reservation)
            .unwrap();
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 4)]
    async fn drain_accepts_revoke_receipt_after_the_normal_control_frame_timeout() {
        use rustx_execution_protocol::transport::{CONTROL_COMMAND_TIMEOUT, CONTROL_FRAME_TIMEOUT};
        let (_root, manager, _) = fixture(0).await;
        let endpoint = manager.reserve_unix_workspace_machine().await.unwrap();
        manager
            .use_remote_workspace_machine(endpoint.clone())
            .unwrap();
        let (seen, pending) = tokio::sync::oneshot::channel();
        let seen = std::sync::Mutex::new(Some(seen));
        let (release, held) = std::sync::mpsc::channel();
        let _data_peer = admit_scripted_peer(
            &endpoint,
            BTreeSet::from([Capability::Connection]),
            move |control| {
                control_peer_loop_with(control, |request| {
                    if request == &ControlRequest::Revoke {
                        seen.lock()
                            .unwrap()
                            .take()
                            .unwrap()
                            .send(Instant::now())
                            .unwrap();
                        held.recv().unwrap();
                    }
                });
            },
        );
        let host = crate::app_server::host::AppServerHost::new(
            manager,
            crate::local_runtime::app_server_policy::AppServerPolicy::default(),
        );
        let deadline = Instant::now() + CONTROL_COMMAND_TIMEOUT;
        std::thread::spawn({
            let host = host.clone();
            move || host.begin_drain_by(deadline)
        })
        .join()
        .unwrap();
        assert!(host.server_draining());
        let settling = tokio::spawn(endpoint.clone().settle_for_drain(deadline));
        let received_at =
            tokio::time::timeout_at(tokio::time::Instant::from_std(deadline), pending)
                .await
                .unwrap()
                .unwrap();
        let release_at = received_at + CONTROL_FRAME_TIMEOUT + Duration::from_millis(50);
        assert!(release_at < deadline);
        // The channel proves delivery first. The timer advances only the
        // deadline interval; the peer cannot issue the receipt until released.
        tokio::time::sleep_until(tokio::time::Instant::from_std(release_at)).await;
        assert!(!settling.is_finished());
        release.send(()).unwrap();
        settling.await.unwrap().unwrap();
        assert!(endpoint.binding().revocation_confirmed());
    }

    /// A control peer that reports each `CancelProcess` key on `seen` and
    /// answers only once `ack` releases it, with `disposition`.
    fn held_cancel_control_peer(
        mut peer: UnixStream,
        seen: &std::sync::mpsc::Sender<rustx_execution_protocol::process::ProcessOperationKey>,
        ack: &std::sync::mpsc::Receiver<()>,
        disposition: rustx_execution_protocol::ProcessCancelDisposition,
    ) {
        let mut sequence = 1_u64;
        let mut receipt: Option<ControlReply> = None;
        loop {
            let health = DecimalU64::new(sequence);
            if write_record(
                &mut peer,
                &ControlPoll {
                    sequence: DecimalU64::new(sequence),
                    receipt: receipt.take(),
                    health,
                    ready_watches: Vec::new(),
                },
            )
            .is_err()
            {
                return;
            }
            let Ok(turn) = read_record::<ControlTurn>(&mut peer) else {
                return;
            };
            if turn.sequence != DecimalU64::new(sequence) || turn.health != health {
                return;
            }
            sequence += 1;
            let Some(request) = turn.request else {
                std::thread::sleep(Duration::from_millis(5));
                continue;
            };
            receipt = Some(match request {
                ControlRequest::Health { nonce } => ControlReply::Healthy { nonce },
                ControlRequest::CancelProcess { key } => {
                    let _ = seen.send(key.clone());
                    if ack.recv_timeout(Duration::from_secs(10)).is_err() {
                        return;
                    }
                    ControlReply::ProcessCancelled { key, disposition }
                }
                ControlRequest::CancelMutation { ticket, .. } => ControlReply::MutationCancelled {
                    ticket,
                    disposition: rustx_execution_protocol::CancelDisposition::Unknown,
                },
                ControlRequest::Revoke => ControlReply::Revoked,
                ControlRequest::StopWatch { id, .. } => {
                    ControlReply::WatchStopped { id, settled: true }
                }
                ControlRequest::CancelConfigWatch { context } => {
                    ControlReply::ConfigWatchCancelled { context }
                }
            });
        }
    }

    /// Runs a parked data exchange on a real admitted pair, then delivers the
    /// keyed cancel with `cancel_operation`. The data peer observes the request
    /// on the wire and parks; the control peer holds its acknowledgement until
    /// the test releases it. Returns the observed cancel key, the endpoint, and
    /// the data-exchange result joiner.
    #[allow(clippy::type_complexity)]
    fn parked_cancel_rig(
        disposition: rustx_execution_protocol::ProcessCancelDisposition,
    ) -> (
        Arc<LocalExecutionEndpoint>,
        rustx_execution_protocol::process::ProcessOperationKey,
        std::sync::mpsc::Receiver<rustx_execution_protocol::process::ProcessOperationKey>,
        std::sync::mpsc::Sender<()>,
        std::sync::mpsc::Sender<()>,
        std::thread::JoinHandle<io::Result<rustx_execution_protocol::process::ProcessReply>>,
        std::thread::JoinHandle<()>,
    ) {
        use rustx_execution_protocol::process::{OperationId, ProcessOperationKey, ProcessRequest};
        let (seen_tx, seen_rx) = std::sync::mpsc::channel();
        let (ack_tx, ack_rx) = std::sync::mpsc::channel();
        let (on_wire_tx, on_wire_rx) = std::sync::mpsc::channel();
        let (release_tx, release_rx) = std::sync::mpsc::channel::<()>();
        let (_registry, _session, endpoint, client, _workspace, _dir) = admitted_endpoint_with(
            BTreeSet::from([Capability::Connection, Capability::Process]),
            move |control| held_cancel_control_peer(control, &seen_tx, &ack_rx, disposition),
        );
        let admission = endpoint.admission().expect("admitted").clone();
        let key = ProcessOperationKey {
            incarnation: admission.server_incarnation,
            session: admission.session.clone(),
            instance: admission.instance.clone(),
            generation: admission.generation,
            operation: OperationId::new(),
        };
        // The data peer reads the request off the wire, reports it, and keeps
        // the stream open until the test releases it.
        let data_peer = std::thread::spawn(move || {
            let mut client = client;
            let _request: ClientRequest = read_session_request(&mut client).unwrap();
            on_wire_tx.send(()).unwrap();
            let _ = release_rx.recv();
            drop(client);
        });
        let data_endpoint = endpoint.clone();
        let request = ProcessRequest::Query { key: key.clone() };
        let exchange = std::thread::spawn(move || data_endpoint.process(&request));
        on_wire_rx
            .recv_timeout(Duration::from_secs(10))
            .expect("the data request reaches the wire");
        (
            endpoint, key, seen_rx, ack_tx, release_tx, exchange, data_peer,
        )
    }

    #[test]
    fn an_unknown_cancel_closes_context_admission_while_data_is_parked() {
        let (endpoint, key, seen, ack, release, exchange, data_peer) =
            parked_cancel_rig(rustx_execution_protocol::ProcessCancelDisposition::Unknown);
        let deadline = Instant::now() + Duration::from_secs(10);
        let cancel = {
            let endpoint = endpoint.clone();
            let key = key.clone();
            std::thread::spawn(move || endpoint.cancel_operation(&key, deadline, || false))
        };
        let observed = seen
            .recv_timeout(Duration::from_secs(10))
            .expect("the keyed cancel reaches the control lane");
        assert_eq!(observed, key);
        assert!(!exchange.is_finished(), "the data exchange is still parked");
        ack.send(()).unwrap();
        cancel.join().unwrap();
        assert!(endpoint.control().is_none());
        assert_eq!(endpoint.binding().status().phase, BindingPhase::Live);
        assert!(!exchange.is_finished());
        release.send(()).unwrap();
        data_peer.join().unwrap();
        assert!(exchange.join().unwrap().is_err());
    }

    /// A delivered, known cancellation keeps the admitted pair live: no fence,
    /// the control lane stays attached, and the parked exchange is unaffected
    /// by the cancel itself.
    #[test]
    fn a_delivered_known_cancel_keeps_the_pair_live() {
        let (endpoint, key, seen, ack, release, exchange, data_peer) = parked_cancel_rig(
            rustx_execution_protocol::ProcessCancelDisposition::CancelledBeforeStart,
        );
        let deadline = Instant::now() + Duration::from_secs(10);
        let cancel = {
            let endpoint = endpoint.clone();
            let key = key.clone();
            std::thread::spawn(move || endpoint.cancel_operation(&key, deadline, || false))
        };
        assert_eq!(
            seen.recv_timeout(Duration::from_secs(10))
                .expect("the keyed cancel reaches the control lane"),
            key
        );
        ack.send(()).unwrap();
        cancel.join().unwrap();
        assert_eq!(endpoint.binding().status().phase, BindingPhase::Live);
        assert!(endpoint.control().is_some());
        assert!(!exchange.is_finished(), "the parked exchange is untouched");
        release.send(()).unwrap();
        data_peer.join().unwrap();
        let _ = exchange.join();
    }

    #[test]
    fn an_unknown_cancel_uses_the_terminal_evidence_observed_while_waiting() {
        use rustx_execution_protocol::process::{
            OperationId, OperationState, ProcessReply, ProcessRequest, SettledDisposition,
            SettledSnapshot,
        };
        let (seen, pending) = std::sync::mpsc::channel();
        let (ack, held) = std::sync::mpsc::channel();
        let (_registry, _session, endpoint, mut peer, _workspace, _dir) = admitted_endpoint_with(
            BTreeSet::from([Capability::Connection, Capability::Process]),
            move |control| {
                held_cancel_control_peer(
                    control,
                    &seen,
                    &held,
                    rustx_execution_protocol::ProcessCancelDisposition::Unknown,
                );
            },
        );
        let key = endpoint.process_key(OperationId::new()).unwrap();
        let reconciled = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let cancellation = std::thread::spawn({
            let endpoint = endpoint.clone();
            let key = key.clone();
            let reconciled = reconciled.clone();
            move || {
                endpoint.cancel_operation(&key, Instant::now() + Duration::from_secs(5), || {
                    reconciled.load(std::sync::atomic::Ordering::Acquire)
                });
            }
        });
        assert_eq!(pending.recv_timeout(Duration::from_secs(5)).unwrap(), key);
        let reply = ProcessReply::State {
            key: key.clone(),
            state: OperationState::Settled(SettledSnapshot {
                disposition: SettledDisposition::Known,
                physical_settlement_proven: true,
                exit_code: Some(0),
                stdout_total: DecimalU64::new(0),
                stderr_total: DecimalU64::new(0),
                stdout_truncated: false,
                stderr_truncated: false,
                final_sequence: DecimalU64::new(0),
            }),
        };
        let query = ProcessRequest::Query { key };
        let (retire, retired) = std::sync::mpsc::channel::<()>();
        let data = std::thread::spawn({
            let query = query.clone();
            let reply = reply.clone();
            move || {
                assert_eq!(
                    read_session_request(&mut peer).unwrap(),
                    ClientRequest::Process(query)
                );
                write_record(&mut peer, &ClientReply::Process(reply)).unwrap();
                retired.recv_timeout(Duration::from_secs(5)).unwrap();
            }
        });
        assert_eq!(endpoint.process(&query).unwrap(), reply);
        reconciled.store(true, std::sync::atomic::Ordering::Release);
        ack.send(()).unwrap();
        cancellation.join().unwrap();
        assert_eq!(endpoint.binding().status().phase, BindingPhase::Live);
        endpoint.control().unwrap().health().unwrap();
        retire.send(()).unwrap();
        data.join().unwrap();
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn a_capture_discard_that_cannot_be_sent_closes_its_context() {
        use rustx_execution_protocol::process::OperationId;

        let (_registry, _session, endpoint, mut data, _workspace, _directory) =
            admitted_endpoint_with(
                BTreeSet::from([Capability::Connection, Capability::Process]),
                control_peer_loop,
            );
        let (held, waiting) = tokio::sync::oneshot::channel();
        let (release, released) = std::sync::mpsc::channel();
        let contending_data = tokio::task::spawn_blocking({
            let endpoint = endpoint.clone();
            move || {
                endpoint.hold_data_exchange_for_test(|| {
                    held.send(()).unwrap();
                    released.recv().unwrap();
                })
            }
        });
        waiting.await.unwrap();
        let key = endpoint.process_key(OperationId::new()).unwrap();
        tokio::task::spawn_blocking({
            let endpoint = endpoint.clone();
            move || endpoint.discard_bash_capture_by(key, Instant::now())
        })
        .await
        .unwrap();
        assert!(endpoint.control().is_none());
        assert_eq!(endpoint.binding().status().phase, BindingPhase::Live);
        release.send(()).unwrap();
        contending_data.await.unwrap().unwrap();
        let peer = tokio::task::spawn_blocking(move || {
            data.set_read_timeout(Some(Duration::from_secs(3))).unwrap();
            assert!(matches!(
                read_record(&mut data).unwrap(),
                rustx_execution_protocol::machine::MachineRequest::CloseContext { .. }
            ));
            write_record(&mut data, &ClientReply::ContextClosed).unwrap();
            data
        });
        endpoint.clone().settle().await.unwrap();
        let _peer = peer.await.unwrap();
        assert!(machine_owner(&endpoint).control().is_some());
    }

    /// A busy exchange parks on the reply read holding the connection's
    /// data lock; the fence must still complete — atomically and without
    /// ever waiting on that lock — by interrupting the physical stream,
    /// and the revoked binding must refuse every later admission without
    /// the peer ever cooperating. `PAGE_REQUEST_TIMEOUT` is 60 s: every
    /// completion below is awaited on a 10 s channel bound, comfortably
    /// proving the fence did not wait out the pending request.
    #[test]
    fn a_busy_peer_cannot_stall_the_fence_and_the_binding_stays_revoked() {
        let registry = SessionExecutionRegistry::default();
        let session = SessionId::generate();
        let (dir, workspace) = workspace();
        let slot = create(&registry, &session, &workspace);
        let (endpoint, mut client) =
            scripted_context(&session, &workspace, read_capabilities(), control_peer_loop);
        assert!(slot.publish(&endpoint));

        // Park a real dispatch on the reply read: the peer takes the
        // request off the wire — proving the exchange is in flight and
        // the data lock is held — then deliberately never answers.
        let dispatched = endpoint.clone();
        let (parked_tx, parked_rx) = std::sync::mpsc::channel::<()>();
        let exchange = std::thread::spawn(move || {
            parked_tx.send(()).unwrap();
            dispatched.entry_metadata(&workspace)
        });
        parked_rx.recv().unwrap();
        match read_session_request(&mut client).unwrap() {
            ClientRequest::GetMetadata { .. } => {}
            request => panic!("unexpected in-flight request: {request:?}"),
        }

        // The fence runs on its own thread only so the test can bound its
        // completion: a fence that waited on the held data lock would
        // park for the whole 60-second exchange deadline.
        let (fenced_tx, fenced_rx) = std::sync::mpsc::channel::<()>();
        let owner = match &endpoint.authority {
            EndpointAuthority::Context { machine, .. } => machine.clone(),
            _ => unreachable!(),
        };
        let fencer = std::thread::spawn(move || {
            owner
                .fence_connection_by(
                    Instant::now() + rustx_execution_protocol::transport::CONTROL_COMMAND_TIMEOUT,
                )
                .unwrap();
            fenced_tx.send(()).unwrap();
        });
        fenced_rx
            .recv_timeout(std::time::Duration::from_secs(10))
            .expect("the fence never waits on a busy exchange");

        // The interrupted exchange surfaces an I/O error — the raw
        // shutdown woke its reply read — long before its deadline.
        let result = exchange.join().expect("the dispatch thread exits");
        assert!(result.is_err(), "a fenced exchange cannot complete");

        // The binding is terminally revoked: a second well-formed Hello is
        // refused, and no admission ever lands on this endpoint again.
        let mut second =
            UnixStream::connect(socket_path(&bundle(machine_owner(&endpoint)))).unwrap();
        let (accepted, _) = match machine_owner(&endpoint).listener() {
            ExecutionListener::Unix(listener) => listener.accept().unwrap(),
            ExecutionListener::WebSocket(_) => panic!("unix endpoint expected"),
        };
        let published = bundle(machine_owner(&endpoint));
        write_record(
            &mut second,
            &PeerHello::Data(Hello {
                version: PROTOCOL_VERSION,

                environment: published.environment.clone(),
                instance: published.instance.clone(),
                generation: published.generation,

                paths: scripted_machine_paths(),
                capabilities: BTreeSet::from([Capability::Connection]),
                credential: published.credential.clone(),
            }),
        )
        .unwrap();
        assert!(matches!(
            machine_owner(&endpoint)
                .admit_local_stream(accepted)
                .unwrap(),
            EndpointAdmission::Rejected(rustx_execution_protocol::Reject::Revoked)
        ));
        fencer.join().unwrap();
        drop(dir);
        drop(registry);
    }

    fn admitted_lines_endpoint() -> (
        Arc<SessionExecutionRegistry>,
        SessionId,
        Arc<LocalExecutionEndpoint>,
        UnixStream,
        PathBuf,
        tempfile::TempDir,
    ) {
        admitted_endpoint(BTreeSet::from([
            Capability::Connection,
            Capability::ReadLines,
        ]))
    }

    fn admitted_ranges_endpoint() -> (
        Arc<SessionExecutionRegistry>,
        SessionId,
        Arc<LocalExecutionEndpoint>,
        UnixStream,
        PathBuf,
        tempfile::TempDir,
    ) {
        admitted_endpoint(BTreeSet::from([
            Capability::Connection,
            Capability::ReadRange,
        ]))
    }

    /// An independently-created scope over `registry` for `session` —
    /// every scope built for the same Session routes through the same
    /// endpoint and therefore shares its permits.
    fn scope_for(
        registry: &Arc<SessionExecutionRegistry>,
        session: &SessionId,
    ) -> SessionExecutionScope {
        SessionExecutionScope {
            session: session.clone(),
            route: ExecutionRoute::Registry(Arc::downgrade(registry)),
        }
    }

    /// A checked `Lines` reply for `path`: one trailing newline, so the
    /// page is `Complete` with the file's own bytes — the size equals
    /// the text length, the exact accounting a whole first page needs.
    fn lines_reply(path: &Path) -> ClientReply {
        let text = format!("{}\n", path.display());
        ClientReply::Lines {
            metadata: FileStamp {
                size: DecimalU64::new(text.len() as u64),
                revision: "a".repeat(64),
                identity: String::from("1:1"),
                modified_at_ms: None,
            },
            text,
            total_lines: DecimalU64::new(2),
            shown_lines: 2,
            end: rustx_execution_protocol::LineEnd::Complete,
        }
    }

    /// Waits until the endpoint's shared data budget drains to
    /// `remaining` free permits — bounded so a stuck dispatch fails the
    /// test instead of hanging it.
    async fn wait_data_slots(endpoint: &Arc<LocalExecutionEndpoint>, remaining: usize) {
        tokio::time::timeout(std::time::Duration::from_secs(30), async {
            while endpoint.data_slots.available_permits() != remaining {
                tokio::task::yield_now().await;
            }
        })
        .await
        .expect("data slot budget reached");
    }

    /// A scripted peer for exactly one `ReadLines` request.
    fn answer_lines(mut client: UnixStream, expected: &Path) -> UnixStream {
        let request: ClientRequest = read_session_request(&mut client).unwrap();
        let ClientRequest::ReadLines { relative_path, .. } = request else {
            panic!("expected a lines request");
        };
        assert_eq!(relative_path, expected);
        write_record(&mut client, &lines_reply(&relative_path)).unwrap();
        client
    }

    #[test]
    fn client_file_paths_allow_absolute_external_names_without_host_io() {
        let workspace = Path::new("/client/workspace");
        assert_eq!(
            client_file_path(workspace, Path::new("/client/workspace/a"), false).unwrap(),
            Path::new("a")
        );
        assert_eq!(
            client_file_path(workspace, Path::new("/client/elsewhere/a"), false).unwrap(),
            Path::new("/client/elsewhere/a")
        );
        assert_eq!(
            client_file_path(workspace, workspace, true).unwrap(),
            Path::new("")
        );
        assert_eq!(
            client_file_path(workspace, Path::new("/"), true).unwrap(),
            Path::new("/")
        );
        for path in [
            "/client/elsewhere/../a",
            "/client/elsewhere/./a",
            "../outside",
            "",
        ] {
            assert!(
                client_file_path(workspace, Path::new(path), false).is_err(),
                "{path:?}"
            );
        }
    }

    #[tokio::test]
    async fn external_file_tool_path_is_sent_to_the_admitted_client() {
        let (registry, session, _endpoint, client, _workspace, _dir) = admitted_lines_endpoint();
        let path = PathBuf::from("/client-only/outside.txt");
        let expected = path.clone();
        let peer = std::thread::spawn(move || answer_lines(client, &expected));
        let page = scope_for(&registry, &session)
            .read_page(&path, 1, None, false, &detached_cancellation())
            .await
            .unwrap();
        assert_eq!(page.text, "/client-only/outside.txt\n");
        drop(peer.join().unwrap());
    }

    fn spawn_hook_catalog_peer(
        mut client: UnixStream,
        peer_files: Arc<std::sync::Mutex<std::collections::BTreeMap<String, String>>>,
    ) -> std::thread::JoinHandle<()> {
        use rustx_execution_protocol::{EntryKind, EntryStamp, PageEntry};
        std::thread::spawn(move || {
            while let Ok(request) = read_session_request(&mut client) {
                let files = peer_files.lock().unwrap().clone();
                let revision = crate::runtime::hooks::lifecycle::fingerprint(&files);
                let stamp = |kind, bytes: &[u8], identity: &str| EntryStamp {
                    mode: 0o700,
                    kind,
                    stamp: FileStamp {
                        size: DecimalU64::new(bytes.len() as u64),
                        revision: crate::runtime::hooks::lifecycle::fingerprint(&bytes),
                        identity: identity.into(),
                        modified_at_ms: None,
                    },
                };
                let reply = match request {
                    ClientRequest::Ping => ClientReply::Pong,
                    ClientRequest::GetMetadata { relative_path }
                        if relative_path.as_os_str().is_empty()
                            || relative_path == Path::new(".agents/hooks") =>
                    {
                        let mut metadata = stamp(EntryKind::Directory, &[], "1:0");
                        metadata.stamp.revision = revision.clone();
                        ClientReply::Metadata { metadata }
                    }
                    ClientRequest::ReadResourceDirectory {
                        relative_path,
                        extension,
                        after,
                        expected_revision,
                    } => {
                        assert_eq!(relative_path, Path::new(".agents/hooks"));
                        assert_eq!(extension.as_deref(), Some("toml"));
                        assert!(after.is_none());
                        assert_eq!(expected_revision.as_ref(), Some(&revision));
                        ClientReply::Directory {
                            skipped: 0,
                            revision,
                            entries: files
                                .iter()
                                .map(|(name, text)| PageEntry {
                                    name: name.clone(),
                                    metadata: stamp(
                                        EntryKind::RegularFile,
                                        text.as_bytes(),
                                        if name == "gate.toml" { "1:1" } else { "1:2" },
                                    ),
                                })
                                .collect(),
                            next_offset: None,
                        }
                    }
                    ClientRequest::ReadRange {
                        relative_path,
                        offset,
                        ..
                    } => {
                        match relative_path
                            .strip_prefix(".agents/hooks")
                            .ok()
                            .and_then(|path| path.to_str())
                            .and_then(|name| files.get(name))
                        {
                            Some(text) => {
                                let metadata = stamp(
                                    EntryKind::RegularFile,
                                    text.as_bytes(),
                                    if relative_path.ends_with("gate.toml") {
                                        "1:1"
                                    } else {
                                        "1:2"
                                    },
                                );
                                range_reply(
                                    offset.get(),
                                    text.as_bytes(),
                                    None,
                                    text.len() as u64,
                                    &metadata.stamp.revision,
                                    &metadata.stamp.identity,
                                )
                            }
                            None => ClientReply::Error {
                                kind: ReadError::NotFound,
                            },
                        }
                    }
                    ClientRequest::GetMetadata { .. } => ClientReply::Error {
                        kind: ReadError::NotFound,
                    },
                    other => panic!("unrelated request during hooks-only catalog: {other:?}"),
                };
                write_record(&mut client, &reply).unwrap();
            }
        })
    }

    #[tokio::test]
    async fn bound_standalone_hooks_use_client_catalog_and_fence_edit_add_delete() {
        tokio::task::spawn_blocking(assert_bound_standalone_hook_catalog)
            .await
            .unwrap();
    }

    #[tokio::test]
    async fn disconnected_client_makes_the_hook_catalog_unavailable() {
        use crate::local_runtime::configuration::settings::{SettingsError, SourceTarget};
        tokio::task::spawn_blocking(|| {
            let (_registry, _, endpoint, client, workspace, dir) =
                admitted_endpoint(BTreeSet::from([
                    Capability::Connection,
                    Capability::ReadRange,
                    Capability::DirectoryMetadata,
                ]));
            let manager = unselected_mcp_config_manager(dir.path());
            drop(client);
            let error = manager
                .hook_catalog(
                    &SourceTarget::Workspace {
                        directory: workspace,
                    },
                    Some(&endpoint),
                )
                .unwrap_err();
            assert!(
                matches!(error, SettingsError::ExecutionUnavailable),
                "{error:?}"
            );
        })
        .await
        .unwrap();
    }

    #[tokio::test]
    async fn hook_catalog_preserves_distinct_client_and_server_files_at_the_same_path() {
        use crate::local_runtime::configuration::settings::SourceTarget;
        use std::collections::BTreeMap;
        tokio::task::spawn_blocking(|| {
            let dir = tempfile::tempdir().unwrap();
            let manager = unselected_mcp_config_manager(dir.path());
            let user = manager.resource_root(&SourceTarget::User);
            let workspace = user.parent().unwrap().canonicalize().unwrap();
            let registry = Arc::new(SessionExecutionRegistry::default());
            let session = SessionId::generate();
            let slot = create(&registry, &session, &workspace);
            let (endpoint, client) = scripted_context(&session, &workspace, read_capabilities(), control_peer_loop);
            assert!(slot.publish(&endpoint));
            let rule = "phase='pre_tool_use'\ndeadline_seconds=1\n[handler]\ntype='command'\nargv=['true']\n";
            std::fs::create_dir_all(user.join("hooks")).unwrap();
            std::fs::write(user.join("hooks/gate.toml"), rule).unwrap();
            let files = Arc::new(std::sync::Mutex::new(BTreeMap::from([("gate.toml".into(), rule.into())])));
            let peer = spawn_hook_catalog_peer(client, Arc::clone(&files));
            let target = SourceTarget::Workspace { directory: workspace };
            let (before, _) = manager.hook_catalog(&target, Some(&endpoint)).unwrap();
            files.lock().unwrap().insert("gate.toml".into(), rule.replace("deadline_seconds=1", "deadline_seconds=2"));
            let (after, _) = manager.hook_catalog(&target, Some(&endpoint)).unwrap();
            let (server, _) = manager.hook_catalog(&SourceTarget::User, None).unwrap();
            assert_eq!((before.len(), after.len(), server.len()), (1, 1, 1));
            assert_eq!(after[0].source_file, server[0].source_file);
            assert_eq!(before[0].revision, server[0].revision);
            assert_ne!(after[0].revision, server[0].revision);
            drop(endpoint);
            drop(slot);
            drop(registry);
            peer.join().unwrap();
        }).await.unwrap();
    }

    fn assert_bound_standalone_hook_catalog() {
        use crate::local_runtime::configuration::settings::SourceTarget;
        use crate::local_runtime::resource_directory::BoundDefinitions;
        use std::collections::BTreeMap;
        let (registry, _session, endpoint, client, workspace, dir) =
            admitted_endpoint(BTreeSet::from([
                Capability::Connection,
                Capability::ReadRange,
                Capability::DirectoryMetadata,
            ]));
        let manager = unselected_mcp_config_manager(dir.path());
        let command =
            "phase='pre_tool_use'\ndeadline_seconds=1\n[handler]\ntype='command'\nargv=['true']\n";
        // The Server mount deliberately disagrees with the selected Client.
        std::fs::create_dir_all(workspace.join(".agents/hooks")).unwrap();
        std::fs::write(
            workspace.join(".agents/hooks/gate.toml"),
            "invalid SERVER bytes",
        )
        .unwrap();
        let files = Arc::new(std::sync::Mutex::new(BTreeMap::from([(
            "gate.toml".to_owned(),
            command.to_owned(),
        )])));
        let peer = spawn_hook_catalog_peer(client, Arc::clone(&files));
        let target = SourceTarget::Workspace {
            directory: workspace.clone(),
        };
        let (rows, _) = manager.hook_catalog(&target, Some(&endpoint)).unwrap();
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].id, "gate");
        assert_eq!(
            std::path::Path::new(&rows[0].source_file),
            workspace.join(".agents/hooks/gate.toml")
        );
        for mutation in ["edit", "add", "delete"] {
            let captured = BoundDefinitions::capture_hooks(&endpoint).unwrap();
            let previous = captured.revisions().collect::<BTreeMap<_, _>>();
            {
                let mut files = files.lock().unwrap();
                match mutation {
                    "edit" => {
                        files.insert(
                            "gate.toml".into(),
                            command.replace("deadline_seconds=1", "deadline_seconds=1.001"),
                        );
                    }
                    "add" => {
                        files.insert("new.toml".into(), command.into());
                    }
                    "delete" => {
                        files.remove("gate.toml");
                    }
                    _ => unreachable!(),
                }
            }
            assert!(captured.verify().is_err(), "{mutation}");
            let next = BoundDefinitions::capture_hooks(&endpoint).unwrap();
            assert_ne!(
                previous,
                next.revisions().collect::<BTreeMap<_, _>>(),
                "{mutation}"
            );
            next.verify().unwrap();
            manager.hook_catalog(&target, Some(&endpoint)).unwrap();
        }
        drop(endpoint);
        drop(registry);
        peer.join().unwrap();
    }

    fn spawn_unselected_mcp_peer(
        mut client: UnixStream,
        mcp_toml: String,
        revision: String,
    ) -> (
        Arc<std::sync::Mutex<Vec<String>>>,
        std::thread::JoinHandle<()>,
    ) {
        let requested_services = Arc::new(std::sync::Mutex::new(Vec::<String>::new()));
        let requested_for_peer = Arc::clone(&requested_services);
        let peer = std::thread::spawn(move || {
            while let Ok(request) = read_session_request(&mut client) {
                let reply = match request {
                    ClientRequest::Ping => ClientReply::Pong,
                    ClientRequest::ResolveResourceEntry { relative_path, .. } => {
                        if relative_path == Path::new(".agents/mcp.toml") {
                            ClientReply::ResourceEntry {
                                relative_path,
                                metadata: rustx_execution_protocol::EntryStamp {
                                    mode: 0o700,
                                    kind: rustx_execution_protocol::EntryKind::RegularFile,
                                    stamp: FileStamp {
                                        size: DecimalU64::new(mcp_toml.len() as u64),
                                        revision: revision.clone(),
                                        identity: String::from("1:1"),
                                        modified_at_ms: None,
                                    },
                                },
                                link_paths: Vec::new(),
                            }
                        } else {
                            ClientReply::ResourceUnavailable {
                                link_paths: Vec::new(),
                                unresolved_path: Some(relative_path),
                            }
                        }
                    }
                    ClientRequest::ReadRange {
                        relative_path,
                        offset,
                        ..
                    } => {
                        if relative_path == Path::new(".agents/mcp.toml") {
                            range_reply(
                                offset.get(),
                                mcp_toml.as_bytes(),
                                None,
                                mcp_toml.len() as u64,
                                &revision,
                                "1:1",
                            )
                        } else {
                            ClientReply::Error {
                                kind: ReadError::NotFound,
                            }
                        }
                    }
                    ClientRequest::GetMetadata { relative_path }
                        if relative_path.as_os_str().is_empty() =>
                    {
                        ClientReply::Metadata {
                            metadata: rustx_execution_protocol::EntryStamp {
                                mode: 0o700,
                                kind: rustx_execution_protocol::EntryKind::Directory,
                                stamp: FileStamp {
                                    size: DecimalU64::new(0),
                                    revision: revision.clone(),
                                    identity: String::from("0:0"),
                                    modified_at_ms: None,
                                },
                            },
                        }
                    }
                    ClientRequest::GetMetadata { .. }
                    | ClientRequest::ReadDirectory { .. }
                    | ClientRequest::ReadPluginDirectory { .. } => ClientReply::Error {
                        kind: ReadError::NotFound,
                    },
                    ClientRequest::McpEnvironment(request) => {
                        requested_for_peer
                            .lock()
                            .unwrap()
                            .push(request.service.clone());
                        let values = if request.service == "selected" {
                            std::collections::BTreeMap::from([(
                                String::from("SELECTED_TOKEN"),
                                String::from("Bearer client-selected-secret"),
                            )])
                        } else {
                            std::collections::BTreeMap::new()
                        };
                        ClientReply::McpEnvironment(
                            rustx_execution_protocol::mcp_environment::Reply { values },
                        )
                    }
                    other => {
                        panic!("unexpected client request during MCP capture proof: {other:?}")
                    }
                };
                write_record(&mut client, &reply).unwrap();
            }
        });
        (requested_services, peer)
    }

    fn unselected_mcp_config_manager(root: &Path) -> UserConfigManager {
        let home = root.join("home");
        let rustx_dir = home.join("rustx");
        std::fs::create_dir_all(&rustx_dir).unwrap();
        let config_path = rustx_dir.join("rustx.toml");
        std::fs::write(
            &config_path,
            r#"[providers.local]
protocol = "openai_responses"
base_url = "http://127.0.0.1:9/v1"
api_key = "SECRET_SENTINEL"

[models."local/a"]
provider = "local"
id = "wire-a"
context_window = 128000
max_output_tokens = 8192

[models."local/a".capabilities]
input_modalities = ["text"]
output_modalities = ["text"]

[agent.model]
model = "local/a"

[agent.tools.sources.selected]
exposure = 'direct'
selection = "all"
"#,
        )
        .unwrap();
        UserConfigManager::new(UserConfigSources {
            home_directory: home,
            config_path,
            runtime_root: root.join("runtime"),
        })
        .unwrap()
    }

    async fn assert_selective_mcp_hydration(
        mut bindings: crate::tools::mcp::McpServerBindings,
        bound_workspace: &crate::tools::Workspace,
        requested_services: &std::sync::Mutex<Vec<String>>,
    ) {
        let selected_id = crate::runtime::identity::McpServerId::new("selected");
        let unselected_id = crate::runtime::identity::McpServerId::new("unselected");
        let denied_id = crate::runtime::identity::McpServerId::new("denied");
        let mut selected = bindings.remove(&selected_id).unwrap();
        let unselected = bindings.remove(&unselected_id).unwrap();
        let mut denied = bindings.remove(&denied_id).unwrap();
        assert!(selected.credentials.client_owned);
        assert!(unselected.credentials.client_owned);
        assert!(selected.credentials.resolve().is_err());
        assert!(unselected.credentials.resolve().is_err());

        let no_cancel = crate::runtime::CancellationSignal::new();
        assert!(
            crate::tools::mcp::hydrate_client_credentials(
                &selected_id,
                &mut selected,
                bound_workspace,
                &no_cancel,
            )
            .await
        );
        assert!(
            crate::tools::mcp::hydrate_client_credentials(
                &selected_id,
                &mut selected,
                bound_workspace,
                &no_cancel,
            )
            .await
        );
        assert_eq!(
            *requested_services.lock().unwrap(),
            vec![String::from("selected")],
            "only the prepared selected service triggers one McpEnvironment RPC; unselected triggers zero"
        );
        assert_eq!(
            selected.credentials.resolve().unwrap().headers["Authorization"].expose(),
            "Bearer client-selected-secret"
        );
        assert!(unselected.credentials.resolve().is_err());

        // Missing or denied Client grants mark the binding hydrated so follow-up steps never re-ask.
        assert!(
            crate::tools::mcp::hydrate_client_credentials(
                &denied_id,
                &mut denied,
                bound_workspace,
                &no_cancel,
            )
            .await
        );
        assert!(
            crate::tools::mcp::hydrate_client_credentials(
                &denied_id,
                &mut denied,
                bound_workspace,
                &no_cancel,
            )
            .await
        );
        assert_eq!(
            *requested_services.lock().unwrap(),
            vec![String::from("selected"), String::from("denied")]
        );
        assert!(denied.credentials.resolve().is_err());
    }

    #[tokio::test]
    async fn unselected_workspace_mcp_triggers_zero_client_environment_requests() {
        let root = tempfile::tempdir().unwrap();
        let manager = unselected_mcp_config_manager(root.path());

        let (registry, session, endpoint, client, workspace, _dir) =
            admitted_endpoint(BTreeSet::from([
                Capability::Connection,
                Capability::ReadRange,
                Capability::DirectoryMetadata,
            ]));
        let mcp_toml = r#"[mcp_servers.selected]
url = "http://workspace-fixture.invalid/mcp"
sensitive_headers = { Authorization = "$SELECTED_TOKEN" }

[mcp_servers.unselected]
url = "http://workspace-fixture.invalid/mcp"
sensitive_headers = { Authorization = "$UNSELECTED_TOKEN" }

[mcp_servers.denied]
url = "http://workspace-fixture.invalid/mcp"
sensitive_headers = { Authorization = "$DENIED_TOKEN" }
"#
        .to_owned();
        let (requested_services, peer) =
            spawn_unselected_mcp_peer(client, mcp_toml, "a".repeat(64));

        let input = SessionConfigInput::new(workspace.clone());
        let captured = tokio::task::spawn_blocking({
            let endpoint = Arc::clone(&endpoint);
            move || {
                manager
                    .capture_session_application_with_python(
                        &input,
                        &CredentialSnapshot::default(),
                        Some(&endpoint),
                        Some(crate::runtime::resources::ManagedPythonCatalog::default()),
                        &mut crate::local_runtime::configuration::application::BoundSourceReads::default(),
                    )
                    .unwrap()
            }
        })
        .await
        .unwrap();
        let prospective = captured.context.unwrap();
        assert!(
            requested_services.lock().unwrap().is_empty(),
            "configuration capture must trigger zero Client McpEnvironment RPCs"
        );

        let bound_workspace =
            crate::tools::Workspace::for_session(&workspace, scope_for(&registry, &session))
                .unwrap();
        assert_selective_mcp_hydration(
            prospective.config.mcp_bindings().unwrap(),
            &bound_workspace,
            &requested_services,
        )
        .await;

        drop(endpoint);
        drop(registry);
        peer.join().unwrap();
    }

    fn client_workspace_http_mcp_binding(token_env: &str) -> crate::tools::mcp::McpServerBinding {
        crate::tools::mcp::McpServerBinding {
            credentials: crate::credentials::SourceCredentials {
                headers: std::collections::BTreeMap::from([(
                    String::from("Authorization"),
                    crate::credentials::EnvironmentReference::from_name(token_env.to_owned()),
                )]),
                client_owned: true,
                workspace_source: true,
                ..Default::default()
            },
            transport: crate::tools::mcp::McpTransportConfig::StreamableHttp {
                endpoint: String::from("http://workspace-fixture.invalid/mcp"),
                headers: std::collections::BTreeMap::new(),
            },
            policy: crate::tools::types::ToolInvocationPolicy::default(),
            permissions: None,
            tool_permissions: std::collections::BTreeMap::new(),
            plugin: None,
        }
    }

    #[tokio::test]
    async fn expired_shared_deadline_skips_further_client_mcp_environment_requests() {
        let (registry, session, endpoint, mut client, _workspace, _dir) =
            admitted_endpoint(BTreeSet::from([Capability::Connection]));
        let scope = scope_for(&registry, &session);
        let server_id = crate::runtime::identity::McpServerId::new("slow");
        let mut binding = client_workspace_http_mcp_binding("SLOW_TOKEN");
        let expired = Instant::now()
            .checked_sub(Duration::from_millis(1))
            .unwrap();
        let no_cancel = crate::runtime::CancellationSignal::new();
        assert!(
            crate::tools::mcp::hydrate_client_credentials_with_scope_until(
                &server_id,
                &mut binding,
                &scope,
                expired,
                &no_cancel,
            )
            .await
        );
        wire_is_quiet(&mut client);
        assert!(!binding.credentials.needs_client_hydration());
        assert!(binding.credentials.resolve().is_err());
        drop(endpoint);
        drop(registry);
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn mcp_environment_reply_after_preparation_deadline_keeps_data_lane() {
        let (registry, session, endpoint, mut client, workspace, _dir) =
            admitted_endpoint(BTreeSet::from([
                Capability::Connection,
                Capability::ReadRange,
            ]));
        let (sent, dispatched) = tokio::sync::oneshot::channel();
        let (release, delayed_reply) = std::sync::mpsc::channel();
        let peer = std::thread::spawn(move || {
            let ClientRequest::McpEnvironment(request) = read_session_request(&mut client).unwrap()
            else {
                panic!("expected grant request");
            };
            sent.send(()).unwrap();
            delayed_reply.recv().unwrap();
            let values = request
                .names
                .into_iter()
                .map(|name| (name, "fixture-grant".into()))
                .collect();
            write_record(
                &mut client,
                &ClientReply::McpEnvironment(rustx_execution_protocol::mcp_environment::Reply {
                    values,
                }),
            )
            .unwrap();
            answer_range(client, Path::new("after"))
        });
        let scope = scope_for(&registry, &session);
        let hydration = tokio::spawn(async move {
            let mut binding = client_workspace_http_mcp_binding("LATE_TOKEN");
            let deadline = Instant::now() + Duration::from_secs(1);
            assert!(
                crate::tools::mcp::hydrate_client_credentials_with_scope_until(
                    &crate::runtime::identity::McpServerId::new("late"),
                    &mut binding,
                    &scope,
                    deadline,
                    &crate::runtime::CancellationSignal::new(),
                )
                .await
            );
            assert!(binding.credentials.resolve().is_err());
        });
        tokio::time::timeout(Duration::from_secs(2), dispatched)
            .await
            .unwrap()
            .unwrap();
        hydration.await.unwrap();
        release.send(()).unwrap();
        let after_path = workspace.join("after");
        tokio::task::spawn_blocking(move || {
            endpoint.read_workspace_source(
                &after_path,
                Instant::now() + Duration::from_secs(2),
                |lane, relative| lane.read_range(relative, 0, 16, None),
            )
        })
        .await
        .unwrap()
        .unwrap();
        let mut client = peer.join().unwrap();
        wire_is_quiet(&mut client);
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 4)]
    async fn cancelled_mcp_environment_waiting_on_busy_channel_sends_zero_wire_requests() {
        use base64::Engine;

        let (registry, session, endpoint, mut client, workspace, _dir) =
            admitted_endpoint(BTreeSet::from([
                Capability::Connection,
                Capability::ReadRange,
            ]));
        let (busy_tx, busy_rx) = tokio::sync::oneshot::channel();
        let (release_tx, release_rx) = std::sync::mpsc::channel();
        let peer = std::thread::spawn(move || {
            let ClientRequest::ReadRange {
                relative_path,
                offset,
                ..
            } = read_session_request(&mut client).unwrap()
            else {
                panic!("expected busy ReadRange request");
            };
            assert_eq!(relative_path, Path::new("busy"));
            busy_tx.send(()).unwrap();
            release_rx.recv().unwrap();
            write_record(
                &mut client,
                &ClientReply::Range {
                    data_base64: base64::engine::general_purpose::STANDARD.encode(b"ab"),
                    offset,
                    next_offset: None,
                    metadata: FileStamp {
                        size: DecimalU64::new(2),
                        revision: "a".repeat(64),
                        identity: String::from("1:1"),
                        modified_at_ms: None,
                    },
                },
            )
            .unwrap();
            answer_range(client, Path::new("after"))
        });

        let busy_endpoint = endpoint.clone();
        let busy_path = workspace.join("busy");
        let busy_read =
            tokio::task::spawn_blocking(move || busy_endpoint.read_range(&busy_path, 0, 16, None));
        busy_rx.await.unwrap();

        let initial_slots = endpoint.data_slots.available_permits();
        let scope = scope_for(&registry, &session);
        let server_id = crate::runtime::identity::McpServerId::new("busy");
        let cancellation = crate::runtime::CancellationSignal::new();
        let hydration_cancel = cancellation.clone();
        let hydration = tokio::spawn(async move {
            let mut binding = client_workspace_http_mcp_binding("BUSY_TOKEN");
            let deadline = Instant::now() + LocalExecutionEndpoint::MCP_ENVIRONMENT_BUDGET;
            crate::tools::mcp::hydrate_client_credentials_with_scope_until(
                &server_id,
                &mut binding,
                &scope,
                deadline,
                &hydration_cancel,
            )
            .await
        });

        wait_data_slots(&endpoint, initial_slots - 1).await;
        cancellation.cancel();
        let completed = tokio::time::timeout(Duration::from_secs(1), hydration)
            .await
            .expect("cancelled hydration should not wait for busy channel")
            .unwrap();
        assert!(!completed);
        wait_data_slots(&endpoint, initial_slots).await;

        release_tx.send(()).unwrap();
        busy_read.await.unwrap().unwrap();
        let after_endpoint = endpoint.clone();
        let after_path = workspace.join("after");
        tokio::task::spawn_blocking(move || after_endpoint.read_range(&after_path, 0, 16, None))
            .await
            .unwrap()
            .unwrap();
        let mut client = peer.join().unwrap();
        wire_is_quiet(&mut client);
        drop(endpoint);
        drop(registry);
    }

    /// The shared data budget and the single writer permit are per
    /// *connection*: eight admitted Agent dispatches — one holding the
    /// wire, seven waiting on the async side — exhaust the budget, so a
    /// ninth scope's dispatch is `WouldBlock` with a quiet wire. A
    /// cancelled waiter releases its permit and writes no frame; every
    /// released exchange returns its own path's bytes — no
    /// cross-accounting between queued dispatches.
    #[tokio::test(flavor = "multi_thread", worker_threads = 4)]
    async fn agent_page_dispatches_share_one_bounded_writer_budget() {
        let (registry, session, endpoint, mut client, _workspace, _dir) = admitted_lines_endpoint();
        // The parked peer: each request's path is reported, the reply is
        // held until the test releases it — so exactly one dispatch is
        // on the wire while the rest wait.
        let (arrived_tx, mut arrived_rx) = tokio::sync::mpsc::unbounded_channel::<PathBuf>();
        let (release_tx, release_rx) = std::sync::mpsc::channel::<()>();
        let peer = std::thread::spawn(move || {
            while let Ok(request) = read_session_request(&mut client) {
                let ClientRequest::ReadLines { relative_path, .. } = request else {
                    panic!("expected a lines request");
                };
                arrived_tx.send(relative_path.clone()).unwrap();
                if release_rx.recv().is_err() {
                    break;
                }
                write_record(&mut client, &lines_reply(&relative_path)).unwrap();
            }
            client
        });

        let reason = crate::runtime::types::CancellationReason::UserRequested;
        let mut tasks = Vec::new();
        let mut signals = Vec::new();
        for index in 0..MAX_DATA_RECORDS_PER_CONNECTION {
            let scope = scope_for(&registry, &session);
            let signal = crate::runtime::CancellationSignal::new();
            signals.push(signal.clone());
            let cancellation = crate::runtime::ExecutionCancellation::detached(signal, reason);
            let path = PathBuf::from(format!("p{index}"));
            tasks.push(tokio::spawn(async move {
                (
                    path.clone(),
                    scope.read_page(&path, 1, None, false, &cancellation).await,
                )
            }));
        }
        // All eight admitted: the shared budget is exhausted.
        wait_data_slots(&endpoint, 0).await;
        // One is on the wire; the rest wait on the writer permit.
        let active = arrived_rx.recv().await.expect("the first request arrived");
        assert_eq!(endpoint.data_slots.available_permits(), 0);

        // The ninth admitted-scope dispatch — an independently created
        // scope — is refused by the spent budget, before the wire.
        let ninth_scope = scope_for(&registry, &session);
        let ninth_cancellation = crate::runtime::ExecutionCancellation::detached(
            crate::runtime::CancellationSignal::new(),
            reason,
        );
        let error = ninth_scope
            .read_page(Path::new("p9"), 1, None, false, &ninth_cancellation)
            .await
            .unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::WouldBlock, "{error}");

        // Cancel one waiter: its permit returns and no frame is ever
        // written for its path.
        let active_index: usize = active
            .to_str()
            .unwrap()
            .strip_prefix('p')
            .unwrap()
            .parse()
            .unwrap();
        let cancelled_index = usize::from(active_index == 0);
        signals[cancelled_index].cancel();
        let (cancelled_path, cancelled_result) = tasks.remove(cancelled_index).await.unwrap();
        assert_eq!(cancelled_path, PathBuf::from(format!("p{cancelled_index}")));
        assert_eq!(
            cancelled_result.unwrap_err().kind(),
            io::ErrorKind::Interrupted
        );
        wait_data_slots(&endpoint, 1).await;

        // Release every exchange in arrival order; the cancelled path
        // never reaches the wire and each reply belongs to its request.
        release_tx.send(()).unwrap();
        let mut served = vec![active];
        while served.len() < MAX_DATA_RECORDS_PER_CONNECTION - 1 {
            let arrived =
                tokio::time::timeout(std::time::Duration::from_secs(30), arrived_rx.recv())
                    .await
                    .expect("queued dispatches proceed")
                    .expect("peer stays live");
            assert_ne!(
                arrived,
                PathBuf::from(format!("p{cancelled_index}")),
                "a cancelled waiter must never write a frame"
            );
            release_tx.send(()).unwrap();
            served.push(arrived);
        }
        for task in tasks {
            let (path, result) = task.await.unwrap();
            assert_eq!(
                result.unwrap().text,
                format!("{}\n", path.display()),
                "each exchange accounts for its own path"
            );
        }
        drop(arrived_rx);
        drop(release_tx);
        // The registry's claim slot also holds an Arc to the endpoint —
        // both must go before the connection closes and the peer's
        // blocking read sees EOF.
        drop(registry);
        drop(endpoint);
        let mut client = peer.join().unwrap();
        wire_is_closed(&mut client);
    }

    /// The independent control lane is never charged against the data
    /// budget: eight real `read_page` futures own every data permit —
    /// one exchange parked on the wire, seven waiting — a ninth
    /// dispatch is `WouldBlock`, and *while that stands* fresh
    /// bidirectional health proofs and a real cancel receipt still
    /// round-trip on the paired control lane, before any data drains.
    #[tokio::test(flavor = "multi_thread", worker_threads = 4)]
    async fn the_control_lane_progresses_while_every_data_permit_is_parked() {
        let (registry, session, endpoint, mut client, _workspace, _dir) = admitted_lines_endpoint();
        // The parked peer: each request's path is reported, the reply is
        // held until the test releases it — every data permit stays
        // genuinely occupied by a live exchange.
        let (arrived_tx, mut arrived_rx) = tokio::sync::mpsc::unbounded_channel::<PathBuf>();
        let (release_tx, release_rx) = std::sync::mpsc::channel::<()>();
        let peer = std::thread::spawn(move || {
            while let Ok(request) = read_session_request(&mut client) {
                let ClientRequest::ReadLines { relative_path, .. } = request else {
                    panic!("expected a lines request");
                };
                arrived_tx.send(relative_path.clone()).unwrap();
                if release_rx.recv().is_err() {
                    break;
                }
                write_record(&mut client, &lines_reply(&relative_path)).unwrap();
            }
            client
        });

        let reason = crate::runtime::types::CancellationReason::UserRequested;
        let mut tasks = Vec::new();
        for index in 0..MAX_DATA_RECORDS_PER_CONNECTION {
            let scope = scope_for(&registry, &session);
            let cancellation = crate::runtime::ExecutionCancellation::detached(
                crate::runtime::CancellationSignal::new(),
                reason,
            );
            let path = PathBuf::from(format!("p{index}"));
            tasks.push(tokio::spawn(async move {
                scope.read_page(&path, 1, None, false, &cancellation).await
            }));
        }
        // All eight permits held by real in-flight exchanges; the ninth
        // is refused — the budget is real, not a semaphore claim.
        wait_data_slots(&endpoint, 0).await;
        let first = arrived_rx
            .recv()
            .await
            .expect("one exchange is on the wire");
        assert_eq!(endpoint.data_slots.available_permits(), 0);
        let ninth_scope = scope_for(&registry, &session);
        let ninth_cancellation = crate::runtime::ExecutionCancellation::detached(
            crate::runtime::CancellationSignal::new(),
            reason,
        );
        let error = ninth_scope
            .read_page(Path::new("p9"), 1, None, false, &ninth_cancellation)
            .await
            .unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::WouldBlock, "{error}");

        // The paired control lane — a separate physical socket — is
        // not charged to that budget: fresh health proofs and a cancel
        // receipt advance while every data permit stays parked.
        let control = endpoint
            .control()
            .expect("a live pair has a control handle");
        control.health().unwrap();
        assert_eq!(
            control.cancel_mutation(DecimalU64::new(41)).unwrap(),
            rustx_execution_protocol::CancelDisposition::Unknown
        );
        control.health().unwrap();
        assert_eq!(endpoint.data_slots.available_permits(), 0);

        // Drain every exchange in arrival order — the budget unwinds
        // exactly, one reply per held request.
        release_tx.send(()).unwrap();
        let mut served = vec![first];
        while served.len() < MAX_DATA_RECORDS_PER_CONNECTION {
            let arrived =
                tokio::time::timeout(std::time::Duration::from_secs(30), arrived_rx.recv())
                    .await
                    .expect("queued dispatches proceed")
                    .expect("peer stays live");
            release_tx.send(()).unwrap();
            served.push(arrived);
        }
        for task in tasks {
            assert!(task.await.unwrap().is_ok(), "each exchange completes");
        }
        drop(arrived_rx);
        drop(release_tx);
        drop(registry);
        drop(endpoint);
        let mut client = peer.join().unwrap();
        wire_is_closed(&mut client);
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 4)]
    #[allow(clippy::too_many_lines)] // Keep the admitted wire sequence and competing writer order together.
    async fn cancelled_preparation_waits_for_the_competing_writer_before_abort() {
        let (registry, session, endpoint, mut client, _workspace, _dir) =
            admitted_endpoint(BTreeSet::from([
                Capability::Connection,
                Capability::ConditionalWrite,
                Capability::ReadLines,
            ]));
        let (arrived, prepared) = tokio::sync::oneshot::channel();
        let (reply, prepared_reply) = std::sync::mpsc::channel::<()>();
        let (aborted, abort_receipt) = tokio::sync::oneshot::channel();
        let ticket = DecimalU64::new(1);
        let next_ticket = DecimalU64::new(2);
        let peer = std::thread::spawn(move || {
            assert!(matches!(read_session_request(&mut client).unwrap(),
                ClientRequest::PrepareWrite { relative_path, .. } if relative_path == Path::new("cancelled")));
            arrived.send(()).unwrap();
            prepared_reply.recv().unwrap();
            write_record(
                &mut client,
                &ClientReply::WritePrepared {
                    ticket,
                    original: None,
                },
            )
            .unwrap();
            assert_eq!(
                read_session_request(&mut client).unwrap(),
                ClientRequest::AbortWrite { ticket }
            );
            write_record(&mut client, &ClientReply::WriteAborted { ticket }).unwrap();
            aborted.send(()).unwrap();
            let mut client = answer_lines(client, Path::new("note"));
            assert!(matches!(read_session_request(&mut client).unwrap(),
                ClientRequest::PrepareWrite { relative_path, .. } if relative_path == Path::new("success")));
            write_record(
                &mut client,
                &ClientReply::WritePrepared {
                    ticket: next_ticket,
                    original: None,
                },
            )
            .unwrap();
            assert_eq!(
                read_session_request(&mut client).unwrap(),
                ClientRequest::CommitWrite {
                    ticket: next_ticket
                }
            );
            write_record(
                &mut client,
                &ClientReply::Written {
                    ticket: next_ticket,
                    metadata: FileStamp {
                        revision: "a".repeat(64),
                        identity: "1:1".into(),
                        size: DecimalU64::new(3),
                        modified_at_ms: None,
                    },
                },
            )
            .unwrap();
            client
        });
        let scope = scope_for(&registry, &session);
        let cancelled = crate::runtime::CancellationSignal::new();
        let cancellation = ExecutionCancellation::detached(
            cancelled.clone(),
            crate::runtime::types::CancellationReason::UserRequested,
        );
        let owner = scope.clone();
        let preparation = tokio::spawn(async move {
            owner
                .prepare_write_reader(Path::new("cancelled"), b"one".as_slice(), 3, &cancellation)
                .await
        });
        prepared.await.unwrap();
        let mut competing = Box::pin(endpoint.agent_writer.clone().acquire_owned());
        assert!(futures_util::poll!(&mut competing).is_pending());
        cancelled.cancel();
        reply.send(()).unwrap();
        let competing = competing.await.unwrap();
        assert_eq!(
            preparation.await.unwrap().unwrap_err().kind(),
            io::ErrorKind::Interrupted
        );
        wait_data_slots(&endpoint, MAX_DATA_RECORDS_PER_CONNECTION - 1).await;
        assert_eq!(endpoint.binding().status().phase, BindingPhase::Live);
        drop(competing);
        abort_receipt.await.unwrap();
        let cancellation = detached_cancellation();
        assert_eq!(
            scope
                .read_page(Path::new("note"), 1, None, false, &cancellation)
                .await
                .unwrap()
                .text,
            "note\n"
        );
        let prepared = scope
            .prepare_write_reader(Path::new("success"), b"two".as_slice(), 3, &cancellation)
            .await
            .unwrap();
        let written = scope
            .commit_prepared(&prepared, &cancellation)
            .await
            .unwrap();
        assert_eq!(written.size, 3);
        assert_eq!(endpoint.binding().status().phase, BindingPhase::Live);
        drop(peer.join().unwrap());
    }

    /// An `admit` refusal runs after encode + the binding check but
    /// before the first request byte: the caller's error returns
    /// verbatim, the wire stays quiet, and the connection serves the
    /// next dispatch normally — a refused admission never retires.
    #[test]
    fn a_refused_page_admission_writes_no_frame_and_keeps_the_connection() {
        let (_registry, _session, endpoint, mut client, _workspace, _dir) =
            admitted_lines_endpoint();
        let data = endpoint.data_slots.clone().try_acquire_owned().unwrap();
        let writer = endpoint.agent_writer.clone().try_acquire_owned().unwrap();
        let refused = io::Error::new(io::ErrorKind::Interrupted, "read cancelled before dispatch");
        let error = endpoint
            .read_page_admitted(
                Path::new("note"),
                1,
                None,
                false,
                Instant::now() + PAGE_REQUEST_TIMEOUT,
                data,
                writer,
                || Err(refused),
                || panic!("a refused admission never reaches the wire"),
            )
            .unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::Interrupted);
        assert_eq!(error.to_string(), "read cancelled before dispatch");
        wire_is_quiet(&mut client);

        // The connection stayed live: an ordinary page dispatch works.
        let answer = std::thread::spawn(move || answer_lines(client, Path::new("note")));
        let page = endpoint
            .read_lines(Path::new("note"), 1, None, None)
            .unwrap()
            .1;
        assert_eq!(page.text, "note\n");
        let mut client = answer.join().unwrap();
        wire_is_quiet(&mut client);
    }

    /// An absolute deadline carried into the exchange bounds the whole
    /// round trip: an already-expired budget writes nothing, returns
    /// `TimedOut`, and retires the connection — a partial reply
    /// accounting can never be trusted.
    #[test]
    fn an_expired_page_deadline_times_out_and_retires_the_connection() {
        let (_registry, _session, endpoint, mut client, _workspace, _dir) =
            admitted_lines_endpoint();
        let data = endpoint.data_slots.clone().try_acquire_owned().unwrap();
        let writer = endpoint.agent_writer.clone().try_acquire_owned().unwrap();
        let error = endpoint
            .read_page_admitted(
                Path::new("note"),
                1,
                None,
                false,
                Instant::now()
                    .checked_sub(std::time::Duration::from_secs(1))
                    .unwrap(),
                data,
                writer,
                || Ok(()),
                || panic!("an expired deadline never reaches the wire"),
            )
            .unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::TimedOut);
        assert!(matches!(
            endpoint.binding().status().phase,
            BindingPhase::Detached
        ));
        wire_is_closed(&mut client);
    }

    /// A detached caller token for Agent data dispatches.
    fn detached_cancellation() -> ExecutionCancellation {
        ExecutionCancellation::detached(
            crate::runtime::CancellationSignal::new(),
            crate::runtime::types::CancellationReason::UserRequested,
        )
    }

    /// A checked `Range` reply: `bytes` at `offset`, `next_offset`
    /// continuing the file, stamped `size`/`revision`/`identity`.
    fn range_reply(
        offset: u64,
        bytes: &[u8],
        next_offset: Option<u64>,
        size: u64,
        revision: &str,
        identity: &str,
    ) -> ClientReply {
        use base64::Engine;
        ClientReply::Range {
            data_base64: base64::engine::general_purpose::STANDARD.encode(bytes),
            offset: DecimalU64::new(offset),
            next_offset: next_offset.map(DecimalU64::new),
            metadata: FileStamp {
                size: DecimalU64::new(size),
                revision: revision.to_owned(),
                identity: identity.to_owned(),
                modified_at_ms: None,
            },
        }
    }

    /// A scripted peer for one `ReadRange` request answered by `reply`,
    /// returned for assertion.
    fn answer_range_reply(
        mut client: UnixStream,
        reply: &ClientReply,
    ) -> (UnixStream, ClientRequest) {
        let request: ClientRequest = read_session_request(&mut client).unwrap();
        let ClientRequest::ReadRange { .. } = request else {
            panic!("expected a range request");
        };
        write_record(&mut client, reply).unwrap();
        (client, request)
    }

    /// A source whose stamped size exceeds the image source budget
    /// is refused after exactly one `ReadRange` — `FileTooLarge`, no
    /// follow-up request, and the honest refusal never retires the
    /// connection: the next dispatch is served normally.
    #[tokio::test]
    async fn an_oversized_image_source_reads_one_range_and_stays_live() {
        let (registry, session, endpoint, mut client, workspace, _dir) = admitted_ranges_endpoint();
        let oversized = crate::model::images::MAX_IMAGE_SOURCE_BYTES as u64 + 1;
        let peer = std::thread::spawn(move || {
            let request: ClientRequest = read_session_request(&mut client).unwrap();
            let ClientRequest::ReadRange {
                relative_path,
                offset,
                max_bytes,
                expected_revision,
            } = request
            else {
                panic!("expected a range request");
            };
            assert_eq!(relative_path, Path::new("image.png"));
            assert_eq!(offset, DecimalU64::new(0));
            assert_eq!(usize::try_from(max_bytes), Ok(MAX_RAW_CHUNK_BYTES));
            assert!(expected_revision.is_none());
            write_record(
                &mut client,
                &range_reply(
                    0,
                    &vec![0xAB; MAX_RAW_CHUNK_BYTES],
                    Some(MAX_RAW_CHUNK_BYTES as u64),
                    oversized,
                    "a".repeat(64).as_str(),
                    "1:1",
                ),
            )
            .unwrap();
            client
        });
        let error = scope_for(&registry, &session)
            .image_bytes(&workspace.join("image.png"), &detached_cancellation())
            .await
            .unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::FileTooLarge, "{error}");
        let mut client = peer.join().unwrap();
        wire_is_quiet(&mut client);

        // The honest oversize refusal kept the connection live.
        let answer = std::thread::spawn(move || {
            answer_range_reply(
                client,
                &range_reply(0, b"x", None, 1, "a".repeat(64).as_str(), "1:1"),
            )
        });
        let range = tokio::task::spawn_blocking(move || {
            endpoint.read_range(&workspace.join("image.png"), 0, 64, None)
        })
        .await
        .unwrap()
        .unwrap();
        assert_eq!(range.bytes, b"x");
        let (mut client, _) = answer.join().unwrap();
        wire_is_quiet(&mut client);
    }

    /// A file replaced between chunks surfaces as the peer's typed
    /// `conflict` — an honest refusal that never publishes assembled
    /// bytes and never retires the connection.
    #[tokio::test]
    async fn a_replacement_between_image_chunks_is_an_honest_conflict() {
        let (registry, session, endpoint, client, workspace, _dir) = admitted_ranges_endpoint();
        let revision = "a".repeat(64);
        let peer = std::thread::spawn(move || {
            let (client, _) = answer_range_reply(
                client,
                &range_reply(
                    0,
                    &vec![0xAB; MAX_RAW_CHUNK_BYTES],
                    Some(MAX_RAW_CHUNK_BYTES as u64),
                    (MAX_RAW_CHUNK_BYTES * 2) as u64,
                    &revision,
                    "1:1",
                ),
            );
            let mut client = client;
            let request: ClientRequest = read_session_request(&mut client).unwrap();
            let ClientRequest::ReadRange {
                offset,
                expected_revision,
                ..
            } = request
            else {
                panic!("expected the follow-up range request");
            };
            assert_eq!(offset, DecimalU64::new(MAX_RAW_CHUNK_BYTES as u64));
            assert_eq!(expected_revision.as_deref(), Some(revision.as_str()));
            write_record(
                &mut client,
                &ClientReply::Error {
                    kind: ReadError::Conflict,
                },
            )
            .unwrap();
            client
        });
        let error = scope_for(&registry, &session)
            .image_bytes(&workspace.join("image.png"), &detached_cancellation())
            .await
            .unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::AlreadyExists, "{error}");
        let mut client = peer.join().unwrap();
        wire_is_quiet(&mut client);

        // A typed refusal stays live: the next dispatch is served.
        let answer = std::thread::spawn(move || {
            answer_range_reply(
                client,
                &range_reply(0, b"y", None, 1, "b".repeat(64).as_str(), "2:2"),
            )
        });
        assert_eq!(
            tokio::task::spawn_blocking(move || endpoint.read_range(
                &workspace.join("image.png"),
                0,
                64,
                None
            ))
            .await
            .unwrap()
            .unwrap()
            .bytes,
            b"y"
        );
        let (mut client, _) = answer.join().unwrap();
        wire_is_quiet(&mut client);
    }

    /// A reply stamped differently than the pinned first chunk — same
    /// revision, another identity — is a peer that cannot account for
    /// its bytes: the assembled image is never returned and the
    /// connection retires.
    #[tokio::test]
    async fn a_stamped_mismatch_between_image_chunks_retires_the_connection() {
        let (registry, session, endpoint, client, workspace, _dir) = admitted_ranges_endpoint();
        let revision = "a".repeat(64);
        let peer = std::thread::spawn(move || {
            let (client, _) = answer_range_reply(
                client,
                &range_reply(
                    0,
                    &vec![0xAB; MAX_RAW_CHUNK_BYTES],
                    Some(MAX_RAW_CHUNK_BYTES as u64),
                    (MAX_RAW_CHUNK_BYTES * 2) as u64,
                    &revision,
                    "1:1",
                ),
            );
            let (client, _) = answer_range_reply(
                client,
                &range_reply(
                    MAX_RAW_CHUNK_BYTES as u64,
                    &vec![0xCD; MAX_RAW_CHUNK_BYTES],
                    None,
                    (MAX_RAW_CHUNK_BYTES * 2) as u64,
                    &revision,
                    "2:2",
                ),
            );
            client
        });
        let error = scope_for(&registry, &session)
            .image_bytes(&workspace.join("image.png"), &detached_cancellation())
            .await
            .unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::InvalidData, "{error}");
        assert!(matches!(
            endpoint.binding().status().phase,
            BindingPhase::Detached
        ));
        let mut client = peer.join().unwrap();
        wire_is_closed(&mut client);
    }

    /// A verified `SearchPage` crosses the scope's bounded dispatch; a
    /// peer that cannot account for its search — a match count beyond
    /// the requested limit, or `hit_limit` without a proven further
    /// match — retires the connection rather than publish dishonest
    /// records.
    #[tokio::test]
    async fn a_search_page_is_verified_and_a_dishonest_one_retires() {
        let (registry, session, endpoint, mut client, workspace, _dir) =
            admitted_endpoint(BTreeSet::from([
                Capability::Connection,
                Capability::BoundedSearch,
            ]));
        let peer = std::thread::spawn(move || {
            let Ok(ClientRequest::Search { spec, .. }) = read_session_request(&mut client) else {
                panic!("expected a search request");
            };
            assert!(matches!(
                spec,
                rustx_execution_protocol::SearchSpec::Find { .. }
            ));
            write_record(
                &mut client,
                &ClientReply::SearchPage {
                    body: "a.txt".to_owned(),
                    full_output: None,
                    incomplete: None,
                    matches: DecimalU64::new(1),
                    hit_limit: false,
                    byte_limit: false,
                    short_lines: false,
                },
            )
            .unwrap();
            // Dishonest: the count exceeds the requested limit.
            let Ok(ClientRequest::Search { .. }) = read_session_request(&mut client) else {
                panic!("expected a second search request");
            };
            write_record(
                &mut client,
                &ClientReply::SearchPage {
                    body: "x".to_owned(),
                    full_output: None,
                    incomplete: None,
                    matches: DecimalU64::new(5),
                    hit_limit: false,
                    byte_limit: false,
                    short_lines: false,
                },
            )
            .unwrap();
            client
        });
        let scope = scope_for(&registry, &session);
        let spec = |limit| rustx_execution_protocol::SearchSpec::Find {
            conversation: rustx_execution_protocol::save::ConversationId::parse(
                "conv_70c3904d-66d8-7921-b642-648830cff4b0",
            )
            .unwrap(),
            pattern: "*.txt".to_owned(),
            limit: DecimalU64::new(limit),
        };
        let result = scope
            .search(&workspace, spec(10), &detached_cancellation())
            .await
            .unwrap();
        assert_eq!(result.body, "a.txt");
        assert_eq!(result.matches, 1);
        let error = scope
            .search(&workspace, spec(2), &detached_cancellation())
            .await
            .unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::InvalidData, "{error}");
        assert!(matches!(
            endpoint.binding().status().phase,
            BindingPhase::Detached
        ));
        let mut client = peer.join().unwrap();
        wire_is_closed(&mut client);
    }

    /// One scripted `SearchPage` case: a peer answers `Search` with
    /// `reply`; `accepted` selects verified-`Ok`-and-quiet-wire versus
    /// `InvalidData`-and-retired.
    async fn search_case(
        spec: rustx_execution_protocol::SearchSpec,
        reply: ClientReply,
        accepted: bool,
    ) {
        let (registry, session, endpoint, mut client, workspace, _dir) =
            admitted_endpoint(BTreeSet::from([
                Capability::Connection,
                Capability::BoundedSearch,
            ]));
        let peer = std::thread::spawn(move || {
            let Ok(ClientRequest::Search { .. }) = read_session_request(&mut client) else {
                panic!("expected a search request");
            };
            write_record(&mut client, &reply).unwrap();
            client
        });
        let result = scope_for(&registry, &session)
            .search(&workspace, spec, &detached_cancellation())
            .await;
        let mut client = peer.join().unwrap();
        if accepted {
            result.unwrap();
            wire_is_quiet(&mut client);
        } else {
            assert_eq!(result.unwrap_err().kind(), io::ErrorKind::InvalidData);
            assert!(matches!(
                endpoint.binding().status().phase,
                BindingPhase::Detached
            ));
            wire_is_closed(&mut client);
        }
        drop(endpoint);
        drop(registry);
    }

    /// Scripted replies cover context-only pages, interrupted scans and
    /// invalid continuation accounting that must retire the connection.
    #[tokio::test(flavor = "multi_thread", worker_threads = 4)]
    async fn search_reply_accounting_is_verified_before_trust() {
        use rustx_execution_protocol::{SearchIncomplete, SearchStop};

        let grep = |context: u32| rustx_execution_protocol::SearchSpec::Grep {
            conversation: rustx_execution_protocol::save::ConversationId::parse(
                "conv_70c3904d-66d8-7921-b642-648830cff4b0",
            )
            .unwrap(),
            pattern: "needle".to_owned(),
            glob: None,
            literal: false,
            ignore_case: false,
            context,
            limit: DecimalU64::new(10),
        };
        let page = |body: &str, matches: u64, hit: bool, byte: bool, short: bool| {
            ClientReply::SearchPage {
                body: body.to_owned(),
                matches: DecimalU64::new(matches),
                hit_limit: hit,
                byte_limit: byte,
                short_lines: short,
                full_output: (short || byte).then_some(
                    rustx_execution_protocol::SearchOutput::Unavailable(
                        rustx_execution_protocol::save::SaveCode::Capacity,
                    ),
                ),
                incomplete: None,
            }
        };
        let cases: &[(u32, ClientReply, bool)] = &[
            (20, page("d-1- ctx", 1, false, true, false), true),
            (20, page("", 0, false, true, false), false),
            (0, page("d-1- ctx", 0, false, true, false), false),
            (0, page("d:1: hit", 0, false, false, false), false),
            (0, page("x", 10, true, true, false), true),
            (0, page("x", 3, false, false, false), false),
            (0, page("x", 1, true, false, false), false),
        ];
        for (context, reply, accepted) in cases {
            search_case(grep(*context), reply.clone(), *accepted).await;
        }
        for reason in [
            SearchStop::Deadline,
            SearchStop::Changed,
            SearchStop::Denied,
        ] {
            let mut reply = page("", 0, false, false, false);
            let ClientReply::SearchPage { incomplete, .. } = &mut reply else {
                unreachable!()
            };
            *incomplete = Some(SearchIncomplete {
                reason,
                files: DecimalU64::new(1),
            });
            search_case(grep(0), reply, true).await;
        }
        let mut clipped = page("x", 1, false, true, false);
        let ClientReply::SearchPage { full_output, .. } = &mut clipped else {
            unreachable!()
        };
        *full_output = None;
        search_case(grep(0), clipped, false).await;
        search_case(
            rustx_execution_protocol::SearchSpec::Find {
                conversation: rustx_execution_protocol::save::ConversationId::parse(
                    "conv_70c3904d-66d8-7921-b642-648830cff4b0",
                )
                .unwrap(),
                pattern: "*.txt".to_owned(),
                limit: DecimalU64::new(10),
            },
            page("a.txt", 1, false, false, true),
            false,
        )
        .await;
    }
}
