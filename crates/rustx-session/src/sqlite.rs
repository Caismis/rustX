//! `SQLite` implementation of the semantic conversation durability contract.
//!
//! One database contains the deliberately separate authority domains:
//! Pending Inbound, the append-only Message Ledger, immutable Surface
//! operations, immutable Request Snapshots, the append-only Event Journal, and
//! the durable publication plane (Issue #108). A narrow transcript ordering
//! spine stores references only; it is not a body store or a second history.
//! The tables share transactions where rustX needs one semantic linearization
//! point, but no table is a serialized `ConversationRecord` or transcript.

#[macro_use]
pub mod event_kind_key;

#[cfg(any(test, feature = "test-hooks"))]
thread_local! { static OPTIONAL_LAYOUT_WORK: std::cell::Cell<usize> = const { std::cell::Cell::new(0) }; }
use crate::TranscriptCommitReceipt;
use crate::inbound::InboundSequence;
use crate::model::snapshot::RequestSnapshot;
use crate::process_death;
use crate::stream::PublicationStreamStart;
use rusqlite::TransactionBehavior;
use rustx_events::types::{RuntimeEvent, RuntimeEventEnvelope};
use statements::FixedStatements;
use std::sync::{Arc, Condvar, Mutex};

#[cfg(any(test, feature = "test-hooks"))]
use std::collections::VecDeque;

use rusqlite::{Connection, OptionalExtension, Transaction, params};
use serde::{Deserialize, Serialize};

use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};

#[cfg(any(test, feature = "test-hooks"))]
use std::sync::atomic::AtomicUsize;

use sha2::{Digest, Sha256};

use crate::stream::{PublicationFrame, PublicationPayload};
#[cfg(test)]
use crate::working_set::SurfaceRevision;
use rustx_identity::{AttemptId, ConversationId, MessageId};
use rustx_transcript::message::types::MessageBlock;

use {
    super::{LineageSeed, StoreError},
    rustx_transcript::durable::canonical::TranscriptCursor,
};

/// Process-wide count of `crate::Session` open-path entries
/// (Issue #386). Diagnostics-grade: the Session Catalog's display
/// projection exists so listing/pagination/search open zero stores, and
/// this counter is how tests and benchmarks prove it. Every constructor
/// that opens a `SQLite` connection increments it exactly once, in
/// production builds as in tests.
static CONVERSATION_STORE_OPENS: AtomicU64 = AtomicU64::new(0);

// Per-thread count of `crate::Session` open-path entries (Issue #386).
// The global `conversation_store_open_count` is useless inside the parallel
// lib-test binary — unrelated tests open stores concurrently — so acceptance
// tests measure the per-thread delta instead. This is faithful for the
// native list/search path: `SessionCatalog::list_page`/`summary` and the App
// Server `session/list` handler (which runs synchronously under the
// connection task on a current-thread test runtime) execute their store
// opens — if any — on the calling thread. Async tests must therefore use
// the default current-thread `#[tokio::test]` flavor and must not
// `spawn_blocking` between the two snapshots of the counter.
#[cfg(any(test, feature = "test-hooks"))]
thread_local! {
    static CONVERSATION_STORE_OPENS_ON_THREAD: std::cell::Cell<u64> =
        const { std::cell::Cell::new(0) };
}

/// The number of `Session` opens this process has performed.
#[must_use]
pub fn conversation_store_open_count() -> u64 {
    CONVERSATION_STORE_OPENS.load(Ordering::Relaxed)
}

/// The number of `Session` opens performed on the calling
/// thread. See `CONVERSATION_STORE_OPENS_ON_THREAD` for why the per-thread
/// delta — not the global count — is the contamination-free measurement.
#[cfg(any(test, feature = "test-hooks"))]
#[must_use]
pub fn conversation_store_opens_on_this_thread() -> u64 {
    CONVERSATION_STORE_OPENS_ON_THREAD.with(std::cell::Cell::get)
}

fn count_conversation_store_open() {
    CONVERSATION_STORE_OPENS.fetch_add(1, Ordering::Relaxed);
    #[cfg(any(test, feature = "test-hooks"))]
    CONVERSATION_STORE_OPENS_ON_THREAD.with(|opens| opens.set(opens.get() + 1));
}

/// The mutation-lock seam a `Session` needs from its owning
/// session allocation. The journal serializes ownership-affecting durable
/// transitions under the allocation's mutation guard; the holder's concrete
/// lifecycle machinery stays outside this crate.
pub trait OwnershipLock: std::fmt::Debug + Send + Sync {
    /// Acquire the mutation guard; the returned box is held for the duration of
    /// the journal transaction and dropped when it commits or rolls back.
    ///
    /// # Errors
    /// Failure to acquire the guard fails the journal transition.
    fn ownership_mutation(&self) -> std::io::Result<Box<dyn std::any::Any + Send>>;
}

/// One operation in a deterministic admission fault script.
#[cfg(any(test, feature = "test-hooks"))]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AdmissionFaultOperation {
    /// Fail the next scripted pending-batch selection.
    SelectPendingBatch,
    /// Fail the next scripted pending-batch adoption.
    AdoptPendingBatch,
}

/// One scripted compaction-stage fault used by atomicity regressions.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CompactionFaultOperation {
    /// Fail before immutable checkpoint content insertion.
    BeforeContentInsert,
    /// Fail after immutable checkpoint content has staged.
    AfterContentInsert,
    /// Fail after the historical projection activation has staged.
    AfterActivationInsert,
    /// Fail after the Projection Head transition has staged.
    AfterHeadTransition,
    /// Fail before the Event Journal insert.
    BeforeCompletionInsert,
    /// Fail after the Event Journal fact has staged.
    AfterCompletionInsert,
    AfterReceiptInsert,
    #[cfg(any(test, feature = "test-hooks"))]
    AfterCommit,
    #[cfg(any(test, feature = "test-hooks"))]
    AfterCommitOneHotReadFailure,
    #[cfg(any(test, feature = "test-hooks"))]
    AfterCommitTwoHotReadFailures,
}

/// One scripted model-turn-start-stage fault used by atomicity regressions
/// (Issue #12, M9b).
#[cfg(any(test, feature = "test-hooks"))]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RequestStartFaultOperation {
    /// Fail before the request-scoped context Ledger/Surface appends.
    BeforeContextAppend,
    /// Fail after the request-scoped context appends have staged.
    AfterContextAppend,
    /// Fail after the immutable Request Snapshot insert has staged.
    AfterSnapshotInsert,
    /// Fail after the `ModelRequestStarted` Event Journal fact has staged.
    AfterCompletionInsert,
    /// Fail after the contribution emission fact has staged.
    AfterContributionEventInsert,
}

type JournalObserverBinding = Option<(Arc<dyn super::presentation::JournalObserver>, u64)>;

/// Keeps the conversation allocation alive while its facts are being read.
pub trait ReadLease: Send + Sync {}

/// Reads committed facts without retaining a writer, lifecycle lock or journal observer.
///
/// ```compile_fail
/// fn mutate(reader: &rustx_session::SessionReader) {
///     reader.initialize(&[]);
/// }
/// ```
/// ```compile_fail
/// fn sql(reader: &rustx_session::SessionReader) {
///     reader.lock().unwrap().execute_batch("DELETE FROM conversations");
/// }
/// ```
#[derive(Clone)]
pub struct SessionReader {
    pub(crate) conversation_id: ConversationId,
    conn: Arc<ConnectionOwner>,
    allocation: Option<Arc<dyn ReadLease>>,
    read_cancel: Option<Arc<AtomicBool>>,
    operation_cancel: Option<Arc<LeaseCancellation>>,
    lineage_request: Option<Arc<super::request::LineageRequest>>,
    #[cfg(any(test, feature = "test-hooks"))]
    read_progress_entered: Arc<Mutex<Option<std::sync::mpsc::Sender<()>>>>,
    #[cfg(any(test, feature = "test-hooks"))]
    head_read_probe: Arc<TestProbe>,
    #[cfg(any(test, feature = "test-hooks"))]
    pub checkpoint_read_counts: Arc<[AtomicUsize; 3]>,
    #[cfg(any(test, feature = "test-hooks"))]
    fail_projection_history_remaining: Arc<AtomicUsize>,
    #[cfg(any(test, feature = "test-hooks"))]
    pub fail_projected_history_when: Arc<ProjectionFailureProbe>,
    #[cfg(any(test, feature = "test-hooks"))]
    pub request_snapshot_page_reads: Arc<AtomicUsize>,
    #[cfg(any(test, feature = "test-hooks"))]
    pub request_snapshot_body_reads: Arc<AtomicUsize>,
    #[cfg(any(test, feature = "test-hooks"))]
    pub contribution_head_lookup_reads: Arc<AtomicUsize>,
}

impl std::ops::Deref for Session {
    type Target = SessionReader;
    fn deref(&self) -> &Self::Target {
        &self.reader
    }
}

/// The native durable conversation authority for one conversation.
#[derive(Clone)]
pub struct Session {
    reader: SessionReader,
    journal_observer: Arc<Mutex<JournalObserverBinding>>,
    lifecycle: Option<Arc<dyn crate::sqlite::OwnershipLock>>,
    writer: Option<Arc<writer::SessionWriter>>,
    scope: Option<(schema::ConversationScope, i64, bool)>,
    #[cfg(any(test, feature = "test-hooks"))]
    pub fail_accept_remaining: Arc<AtomicUsize>,
    // Park only after SQLite has granted the writer, before reading pending rows.
    #[cfg(any(test, feature = "test-hooks"))]
    pending_mutation_transaction_probe: Arc<TestProbe>,
    #[cfg(any(test, feature = "test-hooks"))]
    pending_adoption_transaction_probe: Arc<TestProbe>,
    #[cfg(any(test, feature = "test-hooks"))]
    pub fail_adopt_remaining: Arc<AtomicUsize>,
    #[cfg(any(test, feature = "test-hooks"))]
    pub fail_select_remaining: Arc<AtomicUsize>,
    #[cfg(any(test, feature = "test-hooks"))]
    projection_commit_return_probe: Arc<TestProbe>,
    #[cfg(any(test, feature = "test-hooks"))]
    pub fail_event_remaining: Arc<AtomicUsize>,
    #[cfg(any(test, feature = "test-hooks"))]
    pub fail_terminal_event_remaining: Arc<AtomicUsize>,
    #[cfg(any(test, feature = "test-hooks"))]
    pub terminal_event_attempts: Arc<AtomicUsize>,
    #[cfg(any(test, feature = "test-hooks"))]
    pub admission_fault_script: Arc<Mutex<VecDeque<AdmissionFaultOperation>>>,
    #[cfg(any(test, feature = "test-hooks"))]
    pub compaction_fault_script: Arc<Mutex<VecDeque<CompactionFaultOperation>>>,
    #[cfg(any(test, feature = "test-hooks"))]
    pub request_start_fault_script: Arc<Mutex<VecDeque<RequestStartFaultOperation>>>,
    #[cfg(any(test, feature = "test-hooks"))]
    pub fail_publication_frames_remaining: Arc<AtomicUsize>,
    #[cfg(any(test, feature = "test-hooks"))]
    pub fail_publication_terminal_remaining: Arc<AtomicUsize>,
    #[cfg(any(test, feature = "test-hooks"))]
    pub fail_workflow_snapshot_remaining: Arc<AtomicUsize>,
}

#[cfg(any(test, feature = "test-hooks"))]
type TestProbe = Mutex<Option<Box<dyn FnOnce() + Send>>>;
#[cfg(any(test, feature = "test-hooks"))]
type ProjectionFailureProbe = Mutex<Option<Box<dyn Fn() -> bool + Send>>>;

impl std::fmt::Debug for Session {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("Session")
            .field("conversation_id", &self.conversation_id)
            .finish_non_exhaustive()
    }
}

struct ConnectionSlot {
    connection: Option<Connection>,
    primary_input: Option<Arc<request::document::CommittedInput>>,
}

pub struct ConnectionOwner {
    view: mounted::Followers,
    messages: std::sync::OnceLock<Box<dyn crate::history::MessageObserver>>,
    held_publication: Mutex<Option<publication::HeldPublication>>,
    hook_clock: hooks::HookClock,
    available: Mutex<ConnectionSlot>,
    wake: Condvar,
    poisoned: AtomicBool,
    lease_generation: Arc<AtomicU64>,
    active_interrupt: Mutex<Option<(u64, rusqlite::InterruptHandle)>>,
    bodies: Arc<crate::working_set::bodies::CanonicalBodies>,
    selected: Mutex<projection::ActiveSelection>,
    revised: Arc<AtomicU64>,
    fork: Option<i64>,
    request_read: Mutex<observation_request::RequestReadCache>,
}

#[derive(Default)]
struct LeaseCancellation {
    cancelled: Arc<AtomicBool>,
    generation: AtomicU64,
}

#[cfg(any(test, feature = "test-hooks"))]
thread_local! {
    static AUXILIARY_CONNECTION_WAIT: std::cell::RefCell<Option<std::sync::mpsc::SyncSender<()>>> = const { std::cell::RefCell::new(None) };
}

impl ConnectionOwner {
    #[cfg(any(test, feature = "test-hooks"))]
    pub fn lock(&self) -> Result<ConnectionLease<'_>, StoreError> {
        self.acquire(None)
    }
    #[cfg(any(test, feature = "test-hooks"))]
    fn acquire(&self, cancelled: Option<&AtomicBool>) -> Result<ConnectionLease<'_>, StoreError> {
        self.acquire_scoped(cancelled, None)
    }

    fn acquire_scoped(
        &self,
        cancelled: Option<&AtomicBool>,
        write_scope: Option<&LeaseCancellation>,
    ) -> Result<ConnectionLease<'_>, StoreError> {
        let mut slot = self
            .available
            .lock()
            .map_err(|_| storage("connection poisoned"))?;
        loop {
            if self.poisoned.load(Ordering::Acquire) {
                return Err(storage("connection poisoned"));
            }
            if cancelled.is_some_and(|flag| flag.load(Ordering::Acquire)) {
                return Err(if write_scope.is_some() {
                    StoreError::OperationCancelled
                } else {
                    storage("presentation read cancelled")
                });
            }
            if let Some(connection) = slot.connection.take() {
                let Ok(previous) = self.lease_generation.try_update(
                    Ordering::AcqRel,
                    Ordering::Acquire,
                    |current| current.checked_add(1),
                ) else {
                    slot.connection = Some(connection);
                    return Err(storage("connection lease generation exhausted"));
                };
                let generation = previous + 1;
                *self
                    .active_interrupt
                    .lock()
                    .expect("connection interrupt owner") =
                    Some((generation, connection.get_interrupt_handle()));
                if let Some(scope) = write_scope {
                    scope.generation.store(generation, Ordering::Release);
                }
                return Ok(ConnectionLease {
                    connection: Some(connection),
                    owner: self,
                });
            }
            #[cfg(any(test, feature = "test-hooks"))]
            AUXILIARY_CONNECTION_WAIT.with(|probe| {
                if let Some(entered) = probe.borrow_mut().take() {
                    let _ = entered.send(());
                }
            });
            slot = blocking_wait(|| self.wake.wait(slot))
                .map_err(|_| storage("connection poisoned"))?;
        }
    }
}

/// Run a wait for another thread's progress — the connection owner's
/// release, or another SQLite writer's lock — without parking the Tokio
/// worker that called into this synchronous store. On a multi-thread runtime
/// the worker's core is handed to another thread first, so protocol
/// admission, transport and drain supervision keep running while a durable
/// write waits. Elsewhere (current-thread runtimes, plain threads) the wait
/// simply runs here.
fn blocking_wait<T>(wait: impl FnOnce() -> T) -> T {
    if tokio::runtime::Handle::try_current()
        .is_ok_and(|handle| handle.runtime_flavor() == tokio::runtime::RuntimeFlavor::MultiThread)
    {
        tokio::task::block_in_place(wait)
    } else {
        wait()
    }
}

const BUSY_TIMEOUT_MS: u64 = 5_000;

/// SQLite's own busy-timeout schedule (`sqliteDefaultBusyCallback`) under
/// [`BUSY_TIMEOUT_MS`]: the same delays and the same total budget as
/// `busy_timeout`, but each sleep is a [`blocking_wait`]. `count` is the
/// number of earlier invocations for this lock attempt.
fn writer_busy(count: i32) -> bool {
    #[cfg(feature = "issue-387-profile")]
    session_profile::BUSY.fetch_add(1, Ordering::Relaxed);
    let Some(delay) = writer_busy_delay(count) else {
        return false;
    };
    #[cfg(any(test, feature = "test-hooks"))]
    busy_probe::invoked(count);
    blocking_wait(|| std::thread::sleep(delay));
    true
}

fn writer_busy_delay(count: i32) -> Option<std::time::Duration> {
    const DELAYS: [i32; 12] = [1, 2, 5, 10, 15, 20, 25, 25, 25, 50, 50, 100];
    const TOTALS: [i32; 12] = [0, 1, 3, 8, 18, 33, 53, 78, 103, 128, 178, 228];
    let (delay, prior) = usize::try_from(count)
        .ok()
        .and_then(|index| Some((*DELAYS.get(index)?, TOTALS[index])))
        .unwrap_or_else(|| {
            (
                100,
                228_i32.saturating_add(100_i32.saturating_mul(count.saturating_sub(11))),
            )
        });
    let remaining = BUSY_TIMEOUT_MS.saturating_sub(u64::try_from(prior).ok()?);
    let delay = u64::try_from(delay).ok()?.min(remaining);
    (delay > 0).then(|| std::time::Duration::from_millis(delay))
}

/// Observes SQLite writer contention for operations submitted on this thread.
#[cfg(any(test, feature = "test-hooks"))]
pub mod busy_probe {
    use std::cell::RefCell;
    use std::sync::{Arc, Mutex};
    pub(super) type Probe = Arc<Mutex<dyn FnMut(i32) + Send>>;
    thread_local! {
        static PROBE: RefCell<Option<Probe>> = const { RefCell::new(None) };
    }
    /// Observe writer busy waits until the returned guard drops.
    pub fn observe(probe: impl FnMut(i32) + Send + 'static) -> Guard {
        select(Some(Arc::new(Mutex::new(probe))))
    }
    pub struct Guard(Option<Probe>);
    impl Drop for Guard {
        fn drop(&mut self) {
            PROBE.with(|slot| slot.replace(self.0.take()));
        }
    }
    pub(super) fn current() -> Option<Probe> {
        PROBE.with(|slot| slot.borrow().clone())
    }
    pub(super) fn select(probe: Option<Probe>) -> Guard {
        Guard(PROBE.with(|slot| slot.replace(probe)))
    }
    pub fn invoked(count: i32) {
        if let Some(probe) = current() {
            probe.lock().expect("writer busy probe")(count);
        }
    }
}

fn writer_busy_policy(connection: &Connection) -> rusqlite::Result<()> {
    connection.busy_handler(Some(writer_busy))
}

/// Test-only counting of successful outer SQLite write commits per product
/// root, independent of the database file layout.
///
/// Every file-backed connection this crate opens installs one commit hook. A hook is
/// invoked by SQLite immediately before an outer transaction commits (never
/// for savepoint releases or read-only transactions), so the count is the
/// number of durable write transactions, not the number of `COMMIT`
/// statements a caller happens to execute. An [`commit_counter::Observation`]
/// matches a connection by path prefix, so the same counter covers every
/// Session database under the observed product root.
///
/// Production builds compile this module away.
#[cfg(any(test, feature = "test-hooks"))]
pub mod commit_counter {
    use rusqlite::Connection;
    use std::path::{Path, PathBuf};
    use std::sync::atomic::{AtomicU64, Ordering};
    use std::sync::{Arc, Mutex, OnceLock};

    static OBSERVERS: OnceLock<Mutex<Vec<Arc<Observer>>>> = OnceLock::new();

    #[derive(Debug)]
    struct Observer {
        root: PathBuf,
        commits: AtomicU64,
    }

    impl Observer {
        fn covers(&self, path: &Path) -> bool {
            path.starts_with(&self.root)
        }
    }

    /// One active commit observation over a product root.
    ///
    /// Dropping it stops counting. Connections opened after the observation
    /// starts are counted too, because installation happens at connection
    /// open and the registry is process-wide.
    #[derive(Debug)]
    pub struct Observation {
        observer: Arc<Observer>,
    }

    /// Starts counting commits whose database path is under `root`.
    #[must_use]
    pub fn observe(root: impl Into<PathBuf>) -> Observation {
        let observer = Arc::new(Observer {
            root: root.into(),
            commits: AtomicU64::new(0),
        });
        OBSERVERS
            .get_or_init(|| Mutex::new(Vec::new()))
            .lock()
            .expect("commit counter observers")
            .push(Arc::clone(&observer));
        Observation { observer }
    }

    impl Observation {
        /// Successful outer write commits observed so far.
        #[must_use]
        pub fn commits(&self) -> u64 {
            self.observer.commits.load(Ordering::Relaxed)
        }

        /// Total bytes currently present in `-wal` sidecars under the root.
        ///
        /// Cheap enough for a regression test: metadata reads only, never a
        /// database read.
        #[must_use]
        pub fn wal_bytes(&self) -> u64 {
            let mut total = 0;
            let Ok(entries) = std::fs::read_dir(&self.observer.root) else {
                return 0;
            };
            for entry in entries.flatten() {
                let path = entry.path();
                let is_wal = path
                    .file_name()
                    .and_then(|name| name.to_str())
                    .is_some_and(|name| name.ends_with("-wal"));
                if is_wal {
                    total += entry.metadata().map_or(0, |metadata| metadata.len());
                }
            }
            total
        }
    }

    impl Drop for Observation {
        fn drop(&mut self) {
            if let Some(observers) = OBSERVERS.get() {
                observers
                    .lock()
                    .expect("commit counter observers")
                    .retain(|observer| !Arc::ptr_eq(observer, &self.observer));
            }
        }
    }

    pub(crate) fn install(connection: &Connection, path: &Path) {
        let path = path.to_path_buf();
        connection
            .commit_hook(Some(move || {
                record(&path);
                false
            }))
            .expect("install test commit counter hook");
    }

    fn record(path: &Path) {
        let Some(observers) = OBSERVERS.get() else {
            return;
        };
        let observers = observers.lock().expect("commit counter observers");
        let mut matched = false;
        for observer in observers.iter().filter(|observer| observer.covers(path)) {
            matched = true;
            observer.commits.fetch_add(1, Ordering::Relaxed);
        }
        if matched && std::env::var_os("RUSTX_COMMIT_COUNTER_TRACE").is_some() {
            eprintln!(
                "COMMIT path={}\n{}",
                path.display(),
                std::backtrace::Backtrace::force_capture()
            );
        }
    }
}
pub struct ConnectionLease<'a> {
    connection: Option<Connection>,
    owner: &'a ConnectionOwner,
}
impl std::ops::Deref for ConnectionLease<'_> {
    type Target = Connection;
    fn deref(&self) -> &Connection {
        self.connection.as_ref().expect("leased connection")
    }
}
impl std::ops::DerefMut for ConnectionLease<'_> {
    fn deref_mut(&mut self) -> &mut Connection {
        self.connection.as_mut().expect("leased connection")
    }
}
impl Drop for ConnectionLease<'_> {
    fn drop(&mut self) {
        if std::thread::panicking() {
            self.owner.poisoned.store(true, Ordering::Release);
        }
        let mut slot = self.owner.available.lock().expect("connection slot");
        *self
            .owner
            .active_interrupt
            .lock()
            .expect("connection interrupt owner") = None;
        slot.connection = self.connection.take();
        self.owner.wake.notify_all();
    }
}

pub struct StoreGuard<'a> {
    connection: ConnectionLease<'a>,
    cancellable: bool,
}
impl std::ops::Deref for StoreGuard<'_> {
    type Target = Connection;
    fn deref(&self) -> &Connection {
        &self.connection
    }
}
impl std::ops::DerefMut for StoreGuard<'_> {
    fn deref_mut(&mut self) -> &mut Connection {
        &mut self.connection
    }
}
pub fn journal_prefix(connection: &Connection) -> Result<u64, StoreError> {
    let through: i64 = connection
        .prepare_cached("SELECT (record->>'$.event_seq') FROM conversations WHERE rowid=rustx_conversation_row()")
        .and_then(|mut statement| statement.query_row([], |row| row.get(0)))
        .map_err(|error| sqlite_error(&error, error.to_string()))?;
    sequence_from_i64(through)
}
impl Drop for StoreGuard<'_> {
    fn drop(&mut self) {
        if self.cancellable {
            self.connection
                .progress_handler(0, None::<fn() -> bool>)
                .expect("restore SQLite progress policy");
            writer_busy_policy(&self.connection).expect("restore SQLite busy policy");
        }
    }
}

pub fn journal_attempt_source(
    sequence: u64,
    attempt: &AttemptId,
) -> Result<crate::observation::turn::AttemptIdentitySource, StoreError> {
    observation_identity::journal(sequence, attempt)
}

impl SessionReader {
    #[must_use]
    pub fn with_allocation(mut self, allocation: Arc<dyn ReadLease>) -> Self {
        self.allocation = Some(allocation);
        self
    }
    fn from_connection_owner(conversation_id: ConversationId, conn: Arc<ConnectionOwner>) -> Self {
        Self {
            conversation_id,
            conn,
            allocation: None,
            read_cancel: None,
            operation_cancel: None,
            lineage_request: None,
            #[cfg(any(test, feature = "test-hooks"))]
            read_progress_entered: Arc::default(),
            #[cfg(any(test, feature = "test-hooks"))]
            head_read_probe: Arc::default(),
            #[cfg(any(test, feature = "test-hooks"))]
            checkpoint_read_counts: Arc::new(std::array::from_fn(|_| AtomicUsize::new(0))),
            #[cfg(any(test, feature = "test-hooks"))]
            fail_projection_history_remaining: Arc::default(),
            #[cfg(any(test, feature = "test-hooks"))]
            fail_projected_history_when: Arc::default(),
            #[cfg(any(test, feature = "test-hooks"))]
            request_snapshot_page_reads: Arc::new(AtomicUsize::new(0)),
            #[cfg(any(test, feature = "test-hooks"))]
            request_snapshot_body_reads: Arc::new(AtomicUsize::new(0)),
            #[cfg(any(test, feature = "test-hooks"))]
            contribution_head_lookup_reads: Arc::new(AtomicUsize::new(0)),
        }
    }
    #[must_use]
    pub fn with_lineage_request(
        mut self,
        request: Option<Arc<super::request::LineageRequest>>,
    ) -> Self {
        self.lineage_request = request;
        self
    }
}

impl Session {
    #[cfg(any(test, feature = "test-hooks"))]
    pub fn connection_owner(&self) -> &ConnectionOwner {
        &self.conn
    }
    fn from_connection_owner(conversation_id: ConversationId, conn: Arc<ConnectionOwner>) -> Self {
        Self {
            reader: SessionReader::from_connection_owner(conversation_id, conn),
            journal_observer: Arc::new(Mutex::new(None)),
            lifecycle: None,
            writer: None,
            scope: None,
            #[cfg(any(test, feature = "test-hooks"))]
            pending_mutation_transaction_probe: Arc::default(),
            #[cfg(any(test, feature = "test-hooks"))]
            pending_adoption_transaction_probe: Arc::default(),
            #[cfg(any(test, feature = "test-hooks"))]
            fail_accept_remaining: Arc::new(AtomicUsize::new(0)),
            #[cfg(any(test, feature = "test-hooks"))]
            fail_adopt_remaining: Arc::new(AtomicUsize::new(0)),
            #[cfg(any(test, feature = "test-hooks"))]
            fail_select_remaining: Arc::new(AtomicUsize::new(0)),
            #[cfg(any(test, feature = "test-hooks"))]
            projection_commit_return_probe: Arc::default(),
            #[cfg(any(test, feature = "test-hooks"))]
            fail_event_remaining: Arc::new(AtomicUsize::new(0)),
            #[cfg(any(test, feature = "test-hooks"))]
            fail_terminal_event_remaining: Arc::new(AtomicUsize::new(0)),
            #[cfg(any(test, feature = "test-hooks"))]
            terminal_event_attempts: Arc::new(AtomicUsize::new(0)),
            #[cfg(any(test, feature = "test-hooks"))]
            admission_fault_script: Arc::new(Mutex::new(VecDeque::new())),
            #[cfg(any(test, feature = "test-hooks"))]
            compaction_fault_script: Arc::new(Mutex::new(VecDeque::new())),
            #[cfg(any(test, feature = "test-hooks"))]
            request_start_fault_script: Arc::new(Mutex::new(VecDeque::new())),
            #[cfg(any(test, feature = "test-hooks"))]
            fail_publication_frames_remaining: Arc::new(AtomicUsize::new(0)),
            #[cfg(any(test, feature = "test-hooks"))]
            fail_publication_terminal_remaining: Arc::new(AtomicUsize::new(0)),
            #[cfg(any(test, feature = "test-hooks"))]
            fail_workflow_snapshot_remaining: Arc::new(AtomicUsize::new(0)),
        }
    }
    #[must_use]
    pub fn with_lineage_request(
        mut self,
        request: Option<Arc<super::request::LineageRequest>>,
    ) -> Self {
        self.reader.lineage_request = request;
        self
    }
    fn auxiliary_writer_scope(&self) -> Self {
        let mut writer =
            Self::from_connection_owner(self.conversation_id.clone(), self.conn.clone());
        writer.reader.operation_cancel = Some(Arc::new(LeaseCancellation::default()));
        writer.lifecycle.clone_from(&self.lifecycle);
        writer.writer.clone_from(&self.writer);
        writer.scope.clone_from(&self.scope);
        writer.journal_observer = self.journal_observer.clone();
        writer
    }

    #[cfg(any(test, feature = "test-hooks"))]
    pub fn lock(&self) -> Result<StoreGuard<'_>, StoreError> {
        self.reader.lock()
    }
}
impl SessionReader {
    fn lock(&self) -> Result<StoreGuard<'_>, StoreError> {
        #[cfg(debug_assertions)]
        if let Some(cancel) = &self.read_cancel
            && std::env::var_os("RUSTX_TEST_PRESENTATION_READ_BLOCK").is_some()
        {
            let mut slot = self.conn.available.lock().expect("connection slot");
            eprintln!("rustx presentation read blocked at connection admission");
            while !cancel.load(Ordering::Acquire) {
                slot = self.conn.wake.wait(slot).expect("connection slot");
            }
        }
        let operation_cancel = self.operation_cancel.as_deref();
        let cancellation = self
            .read_cancel
            .clone()
            .or_else(|| operation_cancel.map(|scope| scope.cancelled.clone()));
        let connection = self
            .conn
            .acquire_scoped(cancellation.as_deref(), operation_cancel)?;
        let cancellable = cancellation.is_some();
        if let Some(cancel) = cancellation {
            if self.read_cancel.is_some() {
                connection
                    .busy_timeout(std::time::Duration::ZERO)
                    .map_err(|e| storage(e.to_string()))?;
            }
            #[cfg(any(test, feature = "test-hooks"))]
            let mut entered = self.read_progress_entered.lock().unwrap().take();
            #[cfg(any(test, feature = "test-hooks"))]
            let progress_interval = if start_probe::pending() { 1 } else { 1000 };
            #[cfg(not(any(test, feature = "test-hooks")))]
            let progress_interval = 1000;
            #[cfg(any(test, feature = "test-hooks"))]
            let mut probe_ticks = 0;
            connection
                .progress_handler(
                    progress_interval,
                    Some(move || {
                        #[cfg(any(test, feature = "test-hooks"))]
                        if progress_interval == 1 {
                            if start_probe::progress() {
                                probe_ticks = 0;
                            } else {
                                probe_ticks += 1;
                                if probe_ticks < 1000 {
                                    return false;
                                }
                                probe_ticks = 0;
                            }
                        }
                        #[cfg(any(test, feature = "test-hooks"))]
                        if let Some(entered) = entered.take() {
                            let _ = entered.send(());
                        }
                        cancel.load(Ordering::Acquire)
                    }),
                )
                .map_err(|error| {
                    writer_busy_policy(&connection).expect("restore SQLite busy policy");
                    sqlite_error(&error, format!("install SQLite cancellation: {error}"))
                })?;
        }
        Ok(StoreGuard {
            connection,
            cancellable,
        })
    }
}
impl Session {
    fn write_batch<T: Send + 'static>(
        &self,
        write: impl FnOnce(&WriteTx<'_, '_>) -> Result<T, StoreError> + Send + 'static,
    ) -> Result<T, StoreError> {
        self.write_batch_if(move |transaction| write(transaction).map(Some))
            .map(|value| value.expect("unconditional write batch"))
    }
    fn write_batch_if<T: Send + 'static>(
        &self,
        write: impl FnOnce(&WriteTx<'_, '_>) -> Result<Option<T>, StoreError> + Send + 'static,
    ) -> Result<Option<T>, StoreError> {
        if let Some(writer) = &self.writer {
            return writer.commit(self, move |transaction, _| write(transaction));
        }
        let mut connection = self.lock()?;
        let transaction = connection
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(|error| sqlite_error(&error, format!("write batch: {error}")))?;
        let batch = WriteTx::new(&transaction, Some(self));
        let result = write(&batch)?;
        if result.is_some() {
            let receipts = batch.finish();
            transaction
                .commit()
                .map_err(|error| sqlite_error(&error, format!("commit batch: {error}")))?;
            receipts.publish(self);
        }
        Ok(result)
    }
}
impl SessionReader {
    fn read_transaction<T>(
        &self,
        read: impl FnOnce(&Transaction<'_>) -> Result<T, StoreError>,
    ) -> Result<T, StoreError> {
        let connection = self.lock()?;
        let transaction = connection
            .unchecked_transaction()
            .map_err(|error| crate::sqlite::sqlite_error(&error, error.to_string()))?;
        read(&transaction)
    }
    #[cfg(any(test, feature = "test-hooks"))]
    pub fn arm_head_read_probe(&self, probe: impl FnOnce() + Send + 'static) {
        *self.head_read_probe.lock().unwrap() = Some(Box::new(probe));
    }
    fn read_at_cut<T>(
        &self,
        cut: &crate::observation::ObservationReadCut,
        read: impl FnOnce(&Transaction<'_>) -> Result<T, StoreError>,
    ) -> Result<T, StoreError> {
        self.read_transaction(|transaction| {
            observation::validate(transaction, &self.conversation_id, cut)?;
            read(transaction)
        })
    }
}
impl Session {
    #[cfg(any(test, feature = "test-hooks"))]
    pub fn trace_read_work() -> (usize, usize) {
        observation_trace::read_work()
    }
    #[cfg(any(test, feature = "test-hooks"))]
    pub fn content_read_work() -> (usize, usize) {
        content::last_read_work()
    }
    /// Fails the next `count` publication staging commits.
    #[cfg(target_os = "linux")]
    #[cfg(any(test, feature = "test-hooks"))]
    pub fn arm_fail_publication_frames_times(&self, count: usize) {
        self.fail_publication_frames_remaining
            .store(count, Ordering::SeqCst);
    }
    /// Fails the next `count` publication terminal (U) commits.
    #[cfg(target_os = "linux")]
    #[cfg(any(test, feature = "test-hooks"))]
    pub fn arm_fail_publication_terminal_times(&self, count: usize) {
        self.fail_publication_terminal_remaining
            .store(count, Ordering::SeqCst);
    }
    /// Fails the next `count` atomic Workflow snapshot start commits.
    #[cfg(any(test, feature = "test-hooks"))]
    pub fn arm_fail_workflow_snapshot_times(&self, count: usize) {
        self.fail_workflow_snapshot_remaining
            .store(count, Ordering::SeqCst);
    }
    #[cfg(any(test, feature = "test-hooks"))]
    pub fn arm_fail_next_accept_commit(&self) {
        self.arm_fail_accept_times(1);
    }
    #[cfg(any(test, feature = "test-hooks"))]
    pub fn arm_fail_accept_times(&self, count: usize) {
        self.fail_accept_remaining
            .fetch_add(count, Ordering::SeqCst);
    }
    #[cfg(any(test, feature = "test-hooks"))]
    pub fn arm_fail_next_adopt_commit(&self) {
        self.arm_fail_adopt_times(1);
    }
    #[cfg(any(test, feature = "test-hooks"))]
    pub fn arm_fail_adopt_times(&self, count: usize) {
        self.fail_adopt_remaining.fetch_add(count, Ordering::SeqCst);
    }
    #[cfg(any(test, feature = "test-hooks"))]
    pub fn arm_fail_select_times(&self, count: usize) {
        self.fail_select_remaining
            .fetch_add(count, Ordering::SeqCst);
    }
    #[cfg(any(test, feature = "test-hooks"))]
    pub fn arm_fail_event_times(&self, count: usize) {
        self.fail_event_remaining.fetch_add(count, Ordering::SeqCst);
    }
    #[cfg(any(test, feature = "test-hooks"))]
    pub fn arm_fail_next_terminal_event(&self) {
        self.fail_terminal_event_remaining
            .fetch_add(1, Ordering::SeqCst);
    }
    #[cfg(any(test, feature = "test-hooks"))]
    pub fn terminal_event_attempts(&self) -> usize {
        self.terminal_event_attempts.load(Ordering::SeqCst)
    }
    #[cfg(any(test, feature = "test-hooks"))]
    pub fn request_snapshot_page_reads(&self) -> usize {
        self.request_snapshot_page_reads.load(Ordering::SeqCst)
    }
    /// Returns how many bounded latest-emission head reads the test exercised.
    #[cfg(any(test, feature = "test-hooks"))]
    pub fn contribution_head_lookup_reads(&self) -> usize {
        self.contribution_head_lookup_reads.load(Ordering::SeqCst)
    }
    #[cfg(any(test, feature = "test-hooks"))]
    pub fn arm_admission_fault_script(
        &self,
        operations: impl IntoIterator<Item = AdmissionFaultOperation>,
    ) {
        self.admission_fault_script
            .lock()
            .expect("admission fault script lock")
            .extend(operations);
    }
    #[cfg(any(test, feature = "test-hooks"))]
    pub fn arm_compaction_fault_script(
        &self,
        operations: impl IntoIterator<Item = CompactionFaultOperation>,
    ) {
        self.compaction_fault_script
            .lock()
            .expect("compaction fault script lock")
            .extend(operations);
    }
    /// Park after durable commit and Journal staging, before returning the receipt.
    #[cfg(target_os = "linux")]
    #[cfg(any(test, feature = "test-hooks"))]
    pub fn arm_projection_commit_return_probe(&self, probe: impl FnOnce() + Send + 'static) {
        *self
            .projection_commit_return_probe
            .lock()
            .expect("projection return probe") = Some(Box::new(probe));
    }
    #[cfg(any(test, feature = "test-hooks"))]
    fn consume_admission_fault(&self, operation: AdmissionFaultOperation) -> bool {
        let mut script = self
            .admission_fault_script
            .lock()
            .expect("admission fault script lock");
        if script.front().copied() == Some(operation) {
            script.pop_front();
            true
        } else {
            false
        }
    }
    #[cfg(any(test, feature = "test-hooks"))]
    fn consume_compaction_fault(&self, operation: CompactionFaultOperation) -> bool {
        let mut script = self
            .compaction_fault_script
            .lock()
            .expect("compaction fault script lock");
        if script.front().copied() == Some(operation) {
            script.pop_front();
            true
        } else {
            false
        }
    }
    #[cfg(any(test, feature = "test-hooks"))]
    pub fn arm_request_start_fault_script(
        &self,
        operations: impl IntoIterator<Item = RequestStartFaultOperation>,
    ) {
        self.request_start_fault_script
            .lock()
            .expect("request-start fault script lock")
            .extend(operations);
    }
    #[cfg(any(test, feature = "test-hooks"))]
    fn consume_request_start_fault(&self, operation: RequestStartFaultOperation) -> bool {
        let mut script = self
            .request_start_fault_script
            .lock()
            .expect("request-start fault script lock");
        if script.front().copied() == Some(operation) {
            script.pop_front();
            true
        } else {
            false
        }
    }
    #[cfg(any(test, feature = "test-hooks"))]
    fn consume(counter: &AtomicUsize) -> bool {
        counter
            .try_update(Ordering::SeqCst, Ordering::SeqCst, |remaining| {
                remaining.checked_sub(1)
            })
            .is_ok()
    }
    /// Test-only sequence exhaustion hook retained for deterministic boundary
    /// tests; it changes no process-local allocator because the value is in
    /// the durable store.
    #[cfg(any(test, feature = "test-hooks"))]
    pub fn force_next_sequence_for_test(&self, value: i64) {
        self.conn
            .lock()
            .expect("connection")
            .execute(
                "UPDATE conversations SET record=json_set(record,'$.inbound_seq',?1) WHERE rowid=rustx_conversation_row()",
                [value],
            )
            .expect("force sequence");
    }

    #[cfg(any(test, feature = "test-hooks"))]
    pub fn install_after_request_row_read_hook(
        request_id: rustx_identity::RequestId,
        hook: impl FnOnce() + 'static,
    ) {
        auxiliary::install_after_request_row_read_hook(request_id, hook);
    }
}

impl Session {
    /// Persist explicit Stop before releasing the current attempt.
    pub fn stop_admission(&self) -> Result<(), StoreError> {
        self.write_batch(Self::stop_admission_tx)
    }

    fn stop_admission_tx(transaction: &WriteTx<'_, '_>) -> Result<(), StoreError> {
        transaction
                .execute_cached(
                    "UPDATE conversations SET record=json_set(record,'$.admission_pause','user','$.aborted_attempt',active_attempt)
                 WHERE rowid=rustx_conversation_row()",
                    [],
                )
                .map_err(|error| sqlite_error(&error, "stop admission"))?;
        Ok(())
    }

    /// Whether automatic admission awaits a new direct human submission.
    #[cfg(any(test, feature = "test-hooks"))]
    pub fn admission_stopped(&self) -> Result<bool, StoreError> {
        self.lock()?.prepare_cached(
            "SELECT record->>'$.admission_pause' IS 'user' FROM conversations WHERE rowid=rustx_conversation_row()",
        ).and_then(|mut statement| statement.query_row([], |row| row.get(0)))
            .map_err(|error| sqlite_error(&error, "read admission gate"))
    }
}
impl SessionReader {
    /// Read-only context of the first request on an in-session version.
    pub fn lineage_request(&self) -> Option<&super::request::LineageRequest> {
        self.lineage_request.as_deref()
    }

    /// Isolated cancellation scope for presentation reads. It shares storage,
    /// never execution ownership, and must be closed before joining its tasks.
    pub fn presentation_reader(&self) -> Arc<SessionReader> {
        let mut reader = self.clone();
        reader.operation_cancel = None;
        reader.read_cancel = Some(Arc::new(AtomicBool::new(false)));
        Arc::new(reader)
    }
    #[cfg(any(test, feature = "test-hooks"))]
    pub fn is_read_only_connection(&self) -> bool {
        self.lock().unwrap().is_readonly(rusqlite::MAIN_DB).unwrap()
    }
    #[cfg(any(test, feature = "test-hooks"))]
    pub fn park_presentation_read_until_cancelled(
        &self,
        entered: tokio::sync::oneshot::Sender<()>,
    ) {
        let mut slot = self.conn.available.lock().unwrap();
        entered.send(()).unwrap();
        while !self.read_cancel.as_ref().unwrap().load(Ordering::Acquire) {
            slot = self.conn.wake.wait(slot).unwrap();
        }
    }
    /// Cancel this reader's connection waits and running `SQLite` queries.
    pub fn close_presentation_reader(&self) {
        if let Some(cancel) = &self.read_cancel {
            let _slot = self.conn.available.lock().expect("connection slot");
            cancel.store(true, Ordering::Release);
            self.conn.wake.notify_all();
        }
    }
}
impl Session {
    /// A native required-write scope sharing the original connection owner.
    /// Cancellation is confined to this scope's exact connection lease.
    /// Already-owned settlement uses the original, uncancelled Store.
    pub fn auxiliary_writer(&self) -> Arc<crate::Session> {
        Arc::new(self.auxiliary_writer_scope())
    }

    /// Closes new work in this write scope and interrupts only its active lease.
    pub fn cancel_auxiliary_writer(&self) {
        if let Some(scope) = &self.operation_cancel {
            let _slot = self.conn.available.lock().expect("connection slot");
            scope.cancelled.store(true, Ordering::Release);
            if let Some((generation, interrupt)) = self
                .conn
                .active_interrupt
                .lock()
                .expect("connection interrupt owner")
                .as_ref()
                && *generation == scope.generation.load(Ordering::Acquire)
            {
                interrupt.interrupt();
            }
            self.conn.wake.notify_all();
        }
    }
}
impl SessionReader {
    /// The conversation this store is the durable authority of.
    pub fn conversation_id(&self) -> &ConversationId {
        &self.conversation_id
    }
}

fn encode<T: Serialize>(value: &T, name: &str) -> Result<String, StoreError> {
    serde_json::to_string(value).map_err(|error| storage(format!("serialize {name}: {error}")))
}

pub fn decode<T: for<'de> Deserialize<'de>>(json: &str, name: &str) -> Result<T, StoreError> {
    serde_json::from_str(json).map_err(|error| storage(format!("decode {name}: {error}")))
}

fn sequence_from_i64(value: i64) -> Result<u64, StoreError> {
    u64::try_from(value).map_err(|_| StoreError::SequenceExhausted)
}

pub fn seq_to_i64(value: u64) -> Result<i64, StoreError> {
    i64::try_from(value).map_err(|_| storage("durable integer identity exhausted"))
}

fn nonnegative(value: i64, name: &str) -> Result<u64, StoreError> {
    u64::try_from(value).map_err(|_| storage(format!("{name} is negative")))
}

fn read_sequence(value: i64) -> Result<u64, rusqlite::Error> {
    u64::try_from(value).map_err(|error| {
        rusqlite::Error::FromSqlConversionFailure(
            0,
            rusqlite::types::Type::Integer,
            Box::new(error),
        )
    })
}

/// Preserve SQLite's typed interrupt cause before diagnostic formatting.
pub fn sqlite_error(error: &rusqlite::Error, diagnostic: impl Into<String>) -> StoreError {
    if error.sqlite_error_code() == Some(rusqlite::ErrorCode::OperationInterrupted) {
        StoreError::OperationCancelled
    } else {
        storage(diagnostic)
    }
}

fn storage(message: impl Into<String>) -> StoreError {
    StoreError::Storage(message.into())
}

fn map_insert_error(error: &rusqlite::Error, message_id: &MessageId) -> StoreError {
    if is_constraint_violation(error) {
        StoreError::DuplicateMessageId(message_id.clone())
    } else {
        storage(format!("insert {message_id}: {error}"))
    }
}

fn is_constraint_violation(error: &rusqlite::Error) -> bool {
    matches!(
        error,
        rusqlite::Error::SqliteFailure(code, _)
            if code.code == rusqlite::ErrorCode::ConstraintViolation
    )
}

pub mod archive;
#[cfg(any(test, feature = "test-hooks"))]
pub mod auxiliary;
#[cfg(not(any(test, feature = "test-hooks")))]
mod auxiliary;
pub mod canonical;
#[cfg(any(test, feature = "test-hooks"))]
pub mod compaction_resources;
#[cfg(not(any(test, feature = "test-hooks")))]
mod compaction_resources;
mod forks;
mod history;
mod hooks;
#[cfg(any(test, feature = "test-hooks"))]
pub mod inbox;
#[cfg(not(any(test, feature = "test-hooks")))]
mod inbox;
mod jobs;
#[cfg(any(test, feature = "test-hooks"))]
pub mod journal;
#[cfg(not(any(test, feature = "test-hooks")))]
mod journal;
#[cfg(any(test, feature = "test-hooks"))]
pub mod lineage;
#[cfg(not(any(test, feature = "test-hooks")))]
mod lineage;
#[cfg(any(test, feature = "test-hooks"))]
pub mod provenance;
#[cfg(not(any(test, feature = "test-hooks")))]
mod provenance;
#[cfg(any(test, feature = "test-hooks"))]
pub mod publication;
#[cfg(not(any(test, feature = "test-hooks")))]
mod publication;
#[cfg(any(test, feature = "test-hooks"))]
pub mod reading;
#[cfg(not(any(test, feature = "test-hooks")))]
mod reading;
pub mod request;
#[cfg(any(test, feature = "test-hooks"))]
pub mod schedule;
#[cfg(not(any(test, feature = "test-hooks")))]
mod schedule;
#[cfg(any(test, feature = "test-hooks"))]
pub mod scheduled_workflow;
#[cfg(not(any(test, feature = "test-hooks")))]
mod scheduled_workflow;
#[cfg(any(test, feature = "test-hooks"))]
pub mod schema;
#[cfg(not(any(test, feature = "test-hooks")))]
mod schema;
pub(crate) mod work;
pub use publication::{OutputBlock, OutputHead, ReleasedOutput};
pub use schema::HistoryReader;
mod script;
#[cfg(feature = "issue-387-profile")]
pub mod session_profile;
#[cfg(any(test, feature = "test-hooks"))]
pub mod start_probe;
#[cfg(any(test, feature = "test-hooks"))]
pub use start_probe::AuxiliaryStartProbe;
#[cfg(any(test, feature = "test-hooks"))]
pub mod test_support;
#[cfg(any(test, feature = "test-hooks"))]
pub use query_work::MeasuredStatements;
#[cfg(any(test, feature = "test-hooks"))]
pub use test_support::append_completed_turns;
#[cfg(test)]
mod tests;

#[cfg(any(test, feature = "test-hooks"))]
pub mod content;
#[cfg(not(any(test, feature = "test-hooks")))]
mod content;
pub mod content_metadata;
#[cfg(any(test, feature = "test-hooks"))]
pub mod observation;
#[cfg(not(any(test, feature = "test-hooks")))]
mod observation;

#[cfg(any(test, feature = "test-hooks"))]
pub mod observation_identity;
#[cfg(not(any(test, feature = "test-hooks")))]
mod observation_identity;
#[cfg(any(test, feature = "test-hooks"))]
pub mod observation_members;
#[cfg(not(any(test, feature = "test-hooks")))]
mod observation_members;
mod observation_model_recovery;
#[cfg(any(test, feature = "test-hooks"))]
pub mod observation_statistics;
#[cfg(not(any(test, feature = "test-hooks")))]
mod observation_statistics;
#[cfg(any(test, feature = "test-hooks"))]
pub mod observation_turn;
#[cfg(not(any(test, feature = "test-hooks")))]
mod observation_turn;

#[cfg(any(test, feature = "test-hooks"))]
pub mod observation_delivery;
#[cfg(not(any(test, feature = "test-hooks")))]
pub(crate) mod observation_delivery;
#[cfg(any(test, feature = "test-hooks"))]
pub mod observation_event;
#[cfg(not(any(test, feature = "test-hooks")))]
mod observation_event;
#[cfg(any(test, feature = "test-hooks"))]
pub mod observation_execution;
#[cfg(not(any(test, feature = "test-hooks")))]
mod observation_execution;
#[cfg(any(test, feature = "test-hooks"))]
pub mod observation_membership;
#[cfg(not(any(test, feature = "test-hooks")))]
mod observation_membership;
#[cfg(any(test, feature = "test-hooks"))]
pub mod observation_occupancy;
#[cfg(not(any(test, feature = "test-hooks")))]
mod observation_occupancy;
#[cfg(any(test, feature = "test-hooks"))]
pub mod observation_receipt;
#[cfg(not(any(test, feature = "test-hooks")))]
mod observation_receipt;
pub mod observation_request;
#[cfg(any(test, feature = "test-hooks"))]
pub mod observation_request_summary;
#[cfg(not(any(test, feature = "test-hooks")))]
mod observation_request_summary;
#[cfg(any(test, feature = "test-hooks"))]
pub mod observation_state;
#[cfg(not(any(test, feature = "test-hooks")))]
mod observation_state;
#[cfg(any(test, feature = "test-hooks"))]
pub mod observation_tools;
#[cfg(not(any(test, feature = "test-hooks")))]
mod observation_tools;
#[cfg(any(test, feature = "test-hooks"))]
pub mod observation_trace;
#[cfg(not(any(test, feature = "test-hooks")))]
mod observation_trace;
mod wait;
mod workflow_documents;
#[cfg(any(test, feature = "test-hooks"))]
pub mod workflow_trace;
#[cfg(not(any(test, feature = "test-hooks")))]
mod workflow_trace;

fn optional_display_value<T>(result: Result<T, StoreError>) -> Result<Option<T>, StoreError> {
    match result {
        Ok(value) => Ok(Some(value)),
        Err(error @ (StoreError::OperationCancelled | StoreError::TransactionInvalid(_))) => {
            Err(error)
        }
        Err(_) => Ok(None),
    }
}

fn optional_display_layout<T>(
    connection: &Connection,
    build: impl FnOnce() -> Result<T, StoreError>,
) -> Result<Option<T>, StoreError> {
    #[cfg(any(test, feature = "test-hooks"))]
    OPTIONAL_LAYOUT_WORK.with(|work| work.set(work.get() + 1));
    if connection.is_autocommit() {
        return Err(StoreError::TransactionInvalid(
            "optional layout requires its original owning transaction".into(),
        ));
    }
    connection
        .execute_cached("SAVEPOINT rustx_display_layout", [])
        .map_err(|error| match sqlite_error(&error, error.to_string()) {
            StoreError::OperationCancelled => StoreError::OperationCancelled,
            error => StoreError::TransactionInvalid(format!("optional layout savepoint: {error}")),
        })?;
    match build() {
        Ok(value) => {
            if connection.is_autocommit() {
                return Err(StoreError::TransactionInvalid(
                    "optional layout lost its owning transaction".into(),
                ));
            }
            connection
                .execute_cached("RELEASE rustx_display_layout", [])
                .map_err(|error| match sqlite_error(&error, error.to_string()) {
                    StoreError::OperationCancelled => StoreError::OperationCancelled,
                    error => {
                        StoreError::TransactionInvalid(format!("optional layout release: {error}"))
                    }
                })?;
            if connection.is_autocommit() {
                return Err(StoreError::TransactionInvalid(
                    "optional layout release lost its owning transaction".into(),
                ));
            }
            Ok(Some(value))
        }
        Err(error)
            if connection.is_autocommit()
                || matches!(
                    error,
                    StoreError::OperationCancelled | StoreError::TransactionInvalid(_)
                ) =>
        {
            Err(error)
        }
        Err(error) => {
            connection
                .execute_cached("ROLLBACK TO rustx_display_layout", [])
                .and_then(|_| connection.execute_cached("RELEASE rustx_display_layout", []))
                .map_err(
                    |cleanup| match sqlite_error(&cleanup, cleanup.to_string()) {
                        StoreError::OperationCancelled => StoreError::OperationCancelled,
                        cleanup => StoreError::TransactionInvalid(format!(
                            "optional layout failed ({error}); savepoint cleanup failed ({cleanup})"
                        )),
                    },
                )?;
            if connection.is_autocommit() {
                return Err(StoreError::TransactionInvalid(
                    "optional layout cleanup lost its owning transaction".into(),
                ));
            }
            Ok(None)
        }
    }
}
mod mutations;
#[cfg(any(test, feature = "test-hooks"))]
pub mod projection;
#[cfg(not(any(test, feature = "test-hooks")))]
mod projection;

#[cfg(any(test, feature = "test-hooks"))]
pub mod observation_projection;
#[cfg(not(any(test, feature = "test-hooks")))]
mod observation_projection;

#[cfg(any(test, feature = "test-hooks"))]
pub use auxiliary::install_lookup_hook as install_auxiliary_lookup_hook;

pub mod tree;
mod turn;
pub use turn::TurnStep;
mod mounted;
pub use mounted::MountedView;
mod writer;
#[cfg(any(test, feature = "test-hooks"))]
pub use writer::WriteTx;
#[cfg(not(any(test, feature = "test-hooks")))]
pub(crate) use writer::WriteTx;

#[cfg(test)]
mod scoped_event_index_tests;

pub mod statements;

#[cfg(any(test, feature = "test-hooks"))]
pub mod observation_checkpoint;
#[cfg(not(any(test, feature = "test-hooks")))]
mod observation_checkpoint;

#[cfg(any(test, feature = "test-hooks"))]
pub mod observation_codec;
#[cfg(not(any(test, feature = "test-hooks")))]
mod observation_codec;

#[cfg(any(test, feature = "test-hooks"))]
pub mod observation_response;
#[cfg(not(any(test, feature = "test-hooks")))]
mod observation_response;

#[cfg(any(test, feature = "test-hooks"))]
pub mod attempt_start;
#[cfg(not(any(test, feature = "test-hooks")))]
mod attempt_start;

#[cfg(any(test, feature = "test-hooks"))]
pub mod event_insert;
#[cfg(not(any(test, feature = "test-hooks")))]
mod event_insert;
pub(crate) mod event_owner_key;

#[cfg(any(test, feature = "test-hooks"))]
pub mod auxiliary_lineage;
#[cfg(not(any(test, feature = "test-hooks")))]
pub(crate) mod auxiliary_lineage;

#[cfg(test)]
mod optional_layout_tests;

#[cfg(any(test, feature = "test-hooks"))]
pub mod final_settlement;
#[cfg(not(any(test, feature = "test-hooks")))]
mod final_settlement;

#[cfg(test)]
mod bounded_work_tests;
#[cfg(any(test, feature = "test-hooks"))]
pub mod query_work;
#[cfg(test)]
mod turn_write_work_tests;

#[cfg(test)]
fn take_optional_layout_work() -> usize {
    OPTIONAL_LAYOUT_WORK.with(|work| work.replace(0))
}

pub mod children;
