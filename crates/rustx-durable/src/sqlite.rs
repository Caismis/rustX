//! `SQLite` implementation of the semantic conversation durability contract.
//!
//! One database contains the deliberately separate authority domains:
//! Pending Inbound, the append-only Message Ledger, immutable Surface
//! operations, immutable Request Snapshots, the append-only Event Journal, and
//! the durable publication plane (Issue #108). A narrow transcript ordering
//! spine stores references only; it is not a body store or a second history.
//! The tables share transactions where rustX needs one semantic linearization
//! point, but no table is a serialized `ConversationRecord` or transcript.

#[cfg(any(test, feature = "test-hooks"))]
thread_local! { static OPTIONAL_LAYOUT_WORK: std::cell::Cell<usize> = const { std::cell::Cell::new(0) }; }
use crate::TranscriptCommitReceipt;
use crate::inbound::InboundSequence;
use crate::model::snapshot::RequestSnapshot;
use crate::process_death;
use idle_cache::ConnectionSlot;
use rusqlite::TransactionBehavior;
use rustx_publication::{PublicationSettlement, PublicationStreamStart};
use rustx_types::events::types::{RuntimeEvent, RuntimeEventEnvelope};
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

use rustx_conversation::SurfaceRevision;
use rustx_publication::{PublicationFrame, PublicationPayload};
use rustx_types::message::types::MessageBlock;
use rustx_types::runtime::identity::{AttemptId, ConversationId, MessageId, PublicationStreamId};

use super::{ConversationStore, ConversationStoreError, LineageSeed, TranscriptCursor};

/// Process-wide count of `ConversationStore` open-path entries
/// (Issue #386). Diagnostics-grade: the Session Catalog's display
/// projection exists so listing/pagination/search open zero stores, and
/// this counter is how tests and benchmarks prove it. Every constructor
/// that opens a `SQLite` connection increments it exactly once, in
/// production builds as in tests.
static CONVERSATION_STORE_OPENS: AtomicU64 = AtomicU64::new(0);

// Per-thread count of `ConversationStore` open-path entries (Issue #386).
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

/// The number of `SqliteConversationStore` opens this process has performed.
#[must_use]
pub fn conversation_store_open_count() -> u64 {
    CONVERSATION_STORE_OPENS.load(Ordering::Relaxed)
}

/// The number of `SqliteConversationStore` opens performed on the calling
/// thread. See `CONVERSATION_STORE_OPENS_ON_THREAD` for why the per-thread
/// delta — not the global count — is the contamination-free measurement.
#[cfg(any(test, feature = "test-hooks"))]
#[must_use]
pub fn conversation_store_opens_on_this_thread() -> u64 {
    CONVERSATION_STORE_OPENS_ON_THREAD.with(std::cell::Cell::get)
}

/// Records one store open on both the process-wide and the per-thread
/// diagnostics counters.
fn count_conversation_store_open() {
    CONVERSATION_STORE_OPENS.fetch_add(1, Ordering::Relaxed);
    #[cfg(any(test, feature = "test-hooks"))]
    CONVERSATION_STORE_OPENS_ON_THREAD.with(|opens| opens.set(opens.get() + 1));
}

/// The mutation-lock seam a `SqliteConversationStore` needs from its owning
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

/// Shared Journal observation binding retained by native scoped writers.
type JournalObserverBinding = Option<(Arc<dyn super::presentation::JournalObserver>, u64)>;

/// The native durable conversation authority for one conversation.
#[derive(Clone)]
pub struct SqliteConversationStore {
    pub conversation_id: ConversationId,
    pub conn: Arc<ConnectionOwner>,
    read_cancel: Option<Arc<AtomicBool>>,
    lineage_request: Option<Arc<super::store::LineageRequest>>,
    write_cancel: Option<Arc<WriteCancellation>>,
    #[cfg(any(test, feature = "test-hooks"))]
    read_progress_entered: Arc<Mutex<Option<std::sync::mpsc::Sender<()>>>>,
    journal_observer: Arc<Mutex<JournalObserverBinding>>,
    lifecycle: Option<Arc<dyn crate::sqlite::OwnershipLock>>,
    session_writer: Option<Arc<writer::SessionWriter>>,
    scope: Option<(schema::ConversationScope, i64, bool)>,
    #[cfg(any(test, feature = "test-hooks"))]
    pub fail_accept_remaining: Arc<AtomicUsize>,
    #[cfg(any(test, feature = "test-hooks"))]
    head_read_probe: Arc<TestProbe>,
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
    pub checkpoint_read_counts: Arc<[AtomicUsize; 3]>,
    #[cfg(any(test, feature = "test-hooks"))]
    fail_projection_history_remaining: Arc<AtomicUsize>,
    #[cfg(any(test, feature = "test-hooks"))]
    pub fail_projected_history_when: Arc<ProjectionFailureProbe>,
    #[cfg(any(test, feature = "test-hooks"))]
    projection_commit_return_probe: Arc<TestProbe>,
    #[cfg(any(test, feature = "test-hooks"))]
    pub fail_event_remaining: Arc<AtomicUsize>,
    #[cfg(any(test, feature = "test-hooks"))]
    pub fail_terminal_event_remaining: Arc<AtomicUsize>,
    #[cfg(any(test, feature = "test-hooks"))]
    pub terminal_event_attempts: Arc<AtomicUsize>,
    #[cfg(any(test, feature = "test-hooks"))]
    pub request_snapshot_page_reads: Arc<AtomicUsize>,
    #[cfg(any(test, feature = "test-hooks"))]
    pub request_snapshot_body_reads: Arc<AtomicUsize>,
    #[cfg(any(test, feature = "test-hooks"))]
    pub contribution_head_lookup_reads: Arc<AtomicUsize>,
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

impl std::fmt::Debug for SqliteConversationStore {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("SqliteConversationStore")
            .field("conversation_id", &self.conversation_id)
            .finish_non_exhaustive()
    }
}

pub struct ConnectionOwner {
    held_publication: Mutex<Option<publication::HeldPublication>>,
    hook_clock: hooks::HookClock,
    available: Mutex<ConnectionSlot>,
    wake: Condvar,
    poisoned: AtomicBool,
    lease_generation: AtomicU64,
    active_interrupt: Mutex<Option<(u64, rusqlite::InterruptHandle)>>,
    pub history_cache: Arc<history_cache::Owner>,
    append_validation: Arc<append_validation::Owner>,
    response: Arc<observation_response::Owner>,
    request_read: Mutex<observation_request::RequestReadCache>,
    pub event_guard: event_insert::Guard,
    /// Main-database writes since the current transaction/lease boundary.
    /// Read-only ROLLBACK must not invalidate committed immutable evidence.
    transaction_writes: Arc<AtomicBool>,
}

#[derive(Default)]
struct WriteCancellation {
    cancelled: Arc<AtomicBool>,
    generation: AtomicU64,
}

#[cfg(any(test, feature = "test-hooks"))]
thread_local! {
    static AUXILIARY_CONNECTION_WAIT: std::cell::RefCell<Option<std::sync::mpsc::SyncSender<()>>> = const { std::cell::RefCell::new(None) };
}

impl ConnectionOwner {
    #[cfg(any(test, feature = "test-hooks"))]
    pub fn lock(&self) -> Result<ConnectionLease<'_>, ConversationStoreError> {
        self.acquire(None)
    }
    #[cfg(any(test, feature = "test-hooks"))]
    fn acquire(
        &self,
        cancelled: Option<&AtomicBool>,
    ) -> Result<ConnectionLease<'_>, ConversationStoreError> {
        self.acquire_scoped(cancelled, None)
    }

    fn acquire_scoped(
        &self,
        cancelled: Option<&AtomicBool>,
        write_scope: Option<&WriteCancellation>,
    ) -> Result<ConnectionLease<'_>, ConversationStoreError> {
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
                    ConversationStoreError::OperationCancelled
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
                    slot.returned(Some(connection));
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

/// The store's writer budget for a database another connection has locked.
const BUSY_TIMEOUT_MS: i32 = 5000;

/// SQLite's own busy-timeout schedule (`sqliteDefaultBusyCallback`) under
/// [`BUSY_TIMEOUT_MS`]: the same delays and the same total budget as
/// `busy_timeout`, but each sleep is a [`blocking_wait`]. `count` is the
/// number of earlier invocations for this lock attempt.
fn writer_busy(count: i32) -> bool {
    let Some(delay) = writer_busy_delay(count) else {
        return false;
    };
    #[cfg(any(test, feature = "test-hooks"))]
    busy_probe::invoked(count);
    blocking_wait(|| std::thread::sleep(delay));
    true
}

/// The sleep before retry `count`, or `None` once the budget is spent.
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
    let delay = u64::try_from(delay.min(BUSY_TIMEOUT_MS.saturating_sub(prior))).ok()?;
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

/// Install the store's writer busy policy ([`writer_busy`]) on `connection`.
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

    /// Installs the counting hook on one owned connection. Called from every
    /// non-test connection constructor in this crate.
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
        // Preserve the original connection mutex's fail-closed panic semantics.
        if std::thread::panicking() {
            self.owner.poisoned.store(true, Ordering::Release);
        }
        if self
            .connection
            .as_ref()
            .is_some_and(Connection::is_autocommit)
        {
            self.owner
                .transaction_writes
                .store(false, Ordering::Release);
        }
        let mut slot = self.owner.available.lock().expect("connection slot");
        *self
            .owner
            .active_interrupt
            .lock()
            .expect("connection interrupt owner") = None;
        slot.returned(self.connection.take());
        self.owner.wake.notify_all();
    }
}

/// Stages only successfully committed Journal receipts before releasing the
/// store lock. Staging cannot advance a Runtime Client cursor. The native owner
/// subsequently publishes the exact receipt after installing its semantic state.
/// Rollbacks and read-only guards produce no receipt.
pub struct StoreGuard<'a> {
    connection: ConnectionLease<'a>,
    cancellable: bool,
    changes: u64,
    external_commit: bool,
    conversation_id: &'a ConversationId,
    observer: &'a Mutex<JournalObserverBinding>,
}
impl StoreGuard<'_> {
    /// Every Conversation writer carries the held live prefix in its transaction.
    pub fn transaction_with_behavior(
        &mut self,
        behavior: TransactionBehavior,
    ) -> rusqlite::Result<Transaction<'_>> {
        let owner = self.connection.owner;
        let tx = self.connection.transaction_with_behavior(behavior)?;
        if matches!(
            behavior,
            TransactionBehavior::Immediate | TransactionBehavior::Exclusive
        ) && let Some(live) = owner
            .held_publication
            .lock()
            .expect("held publication")
            .as_ref()
        {
            live.persist(&tx, self.conversation_id)
                .map_err(|error| rusqlite::Error::ToSqlConversionFailure(Box::new(error)))?;
        }
        Ok(tx)
    }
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
pub fn journal_prefix(connection: &Connection) -> Result<u64, ConversationStoreError> {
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
        if (!self.external_commit && self.connection.total_changes() == self.changes)
            || !self.connection.is_autocommit()
        {
            return;
        }
        if publication::retire_committed_prefix(
            &self.connection.owner.held_publication,
            &self.connection,
        )
        .is_err()
        {
            // Drop cannot return the retirement error. Fail closed so the
            // next operation surfaces it instead of reusing uncertain state.
            self.connection
                .owner
                .poisoned
                .store(true, Ordering::Release);
            return;
        }
        let mut subscription = self.observer.lock().expect("Journal observer lock");
        if let Some((observer, previous)) = subscription.as_mut() {
            match journal_prefix(&self.connection) {
                Ok(through) if through > *previous => {
                    *previous = through;
                    observer.committed(Some(through));
                }
                Err(_) => observer.committed(None),
                _ => {}
            }
        }
    }
}

pub fn journal_attempt_source(
    sequence: u64,
    attempt: &AttemptId,
) -> Result<crate::observation::turn::AttemptIdentitySource, ConversationStoreError> {
    observation_identity::journal(sequence, attempt)
}

impl SqliteConversationStore {
    fn from_connection_owner(conversation_id: ConversationId, conn: Arc<ConnectionOwner>) -> Self {
        Self {
            conversation_id,
            conn,
            read_cancel: None,
            lineage_request: None,
            write_cancel: None,
            #[cfg(any(test, feature = "test-hooks"))]
            read_progress_entered: Arc::default(),
            journal_observer: Arc::new(Mutex::new(None)),
            lifecycle: None,
            session_writer: None,
            scope: None,
            #[cfg(any(test, feature = "test-hooks"))]
            head_read_probe: Arc::default(),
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
            checkpoint_read_counts: Arc::new(std::array::from_fn(|_| AtomicUsize::new(0))),
            #[cfg(any(test, feature = "test-hooks"))]
            fail_projection_history_remaining: Arc::default(),
            #[cfg(any(test, feature = "test-hooks"))]
            fail_projected_history_when: Arc::default(),
            #[cfg(any(test, feature = "test-hooks"))]
            projection_commit_return_probe: Arc::default(),
            #[cfg(any(test, feature = "test-hooks"))]
            fail_event_remaining: Arc::new(AtomicUsize::new(0)),
            #[cfg(any(test, feature = "test-hooks"))]
            fail_terminal_event_remaining: Arc::new(AtomicUsize::new(0)),
            #[cfg(any(test, feature = "test-hooks"))]
            terminal_event_attempts: Arc::new(AtomicUsize::new(0)),
            #[cfg(any(test, feature = "test-hooks"))]
            request_snapshot_page_reads: Arc::new(AtomicUsize::new(0)),
            #[cfg(any(test, feature = "test-hooks"))]
            request_snapshot_body_reads: Arc::new(AtomicUsize::new(0)),
            #[cfg(any(test, feature = "test-hooks"))]
            contribution_head_lookup_reads: Arc::new(AtomicUsize::new(0)),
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
        request: Option<Arc<super::store::LineageRequest>>,
    ) -> Self {
        self.lineage_request = request;
        self
    }
    fn auxiliary_writer_scope(&self) -> Self {
        let mut writer =
            Self::from_connection_owner(self.conversation_id.clone(), self.conn.clone());
        writer.write_cancel = Some(Arc::new(WriteCancellation::default()));
        writer.lifecycle.clone_from(&self.lifecycle);
        writer.session_writer.clone_from(&self.session_writer);
        writer.scope.clone_from(&self.scope);
        writer.journal_observer = self.journal_observer.clone();
        writer
    }

    pub fn lock(&self) -> Result<StoreGuard<'_>, ConversationStoreError> {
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
        let cancellation = self.read_cancel.clone().or_else(|| {
            self.write_cancel
                .as_ref()
                .map(|scope| scope.cancelled.clone())
        });
        let connection = self
            .conn
            .acquire_scoped(cancellation.as_deref(), self.write_cancel.as_deref())?;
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
                                // Reset the ordinary cadence after the consumed
                                // probe so rollback retains its production policy.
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
        let changes = connection.total_changes();
        Ok(StoreGuard {
            connection,
            cancellable,
            changes,
            external_commit: false,
            conversation_id: &self.conversation_id,
            observer: &self.journal_observer,
        })
    }
    fn write_batch<T: Send + 'static>(
        &self,
        write: impl FnOnce(&Transaction<'_>) -> Result<T, ConversationStoreError> + Send + 'static,
    ) -> Result<T, ConversationStoreError> {
        self.write_batch_if(true, move |transaction| write(transaction).map(Some))
            .map(|value| value.expect("unconditional write batch"))
    }
    fn write_batch_without_prefix<T: Send + 'static>(
        &self,
        write: impl FnOnce(&Transaction<'_>) -> Result<T, ConversationStoreError> + Send + 'static,
    ) -> Result<T, ConversationStoreError> {
        self.write_batch_if(false, move |transaction| write(transaction).map(Some))
            .map(|value| value.expect("unconditional write batch"))
    }
    fn write_batch_if<T: Send + 'static>(
        &self,
        persist_prefix: bool,
        write: impl FnOnce(&Transaction<'_>) -> Result<Option<T>, ConversationStoreError>
        + Send
        + 'static,
    ) -> Result<Option<T>, ConversationStoreError> {
        if let Some(writer) = &self.session_writer {
            let owner = self.conn.clone();
            let conversation = self.conversation_id.clone();
            let (result, primary) = writer.commit(self, move |transaction| {
                if persist_prefix
                    && let Some(live) = owner
                        .held_publication
                        .lock()
                        .expect("held publication")
                        .as_ref()
                {
                    live.persist(transaction, &conversation)?;
                }
                write(transaction)
            })?;
            if !primary && result.is_some() {
                self.lock()?.external_commit = true;
            }
            return Ok(result);
        }
        let mut connection = self.lock()?;
        let transaction = if persist_prefix {
            connection.transaction_with_behavior(TransactionBehavior::Immediate)
        } else {
            Connection::transaction_with_behavior(&mut connection, TransactionBehavior::Immediate)
        }
        .map_err(|error| sqlite_error(&error, format!("write batch: {error}")))?;
        let result = write(&transaction)?;
        if result.is_some() {
            transaction
                .commit()
                .map_err(|error| sqlite_error(&error, format!("commit batch: {error}")))?;
        }
        Ok(result)
    }

    /// Runs `read` inside one native read snapshot: the leased connection opens
    /// one deferred read transaction, and dropping it rolls the snapshot back.
    fn read_transaction<T>(
        &self,
        read: impl FnOnce(&Transaction<'_>) -> Result<T, ConversationStoreError>,
    ) -> Result<T, ConversationStoreError> {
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
    /// The bounded observation read-cut lifecycle: validate the authentic
    /// native `cut` and run `read` in the same read snapshot, so no query can
    /// observe state the cut does not own.
    fn read_at_cut<T>(
        &self,
        cut: &crate::observation::ObservationReadCut,
        read: impl FnOnce(&Transaction<'_>) -> Result<T, ConversationStoreError>,
    ) -> Result<T, ConversationStoreError> {
        self.read_transaction(|transaction| {
            observation::validate(transaction, &self.conversation_id, cut)?;
            read(transaction)
        })
    }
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
        request_id: rustx_types::runtime::identity::RequestId,
        hook: impl FnOnce() + 'static,
    ) {
        auxiliary::install_after_request_row_read_hook(request_id, hook);
    }
}

impl ConversationStore for SqliteConversationStore {
    fn lineage_request(&self) -> Option<&super::store::LineageRequest> {
        self.lineage_request.as_deref()
    }

    fn presentation_reader(&self) -> Arc<dyn ConversationStore> {
        let mut reader =
            Self::from_connection_owner(self.conversation_id.clone(), self.conn.clone());
        reader.read_cancel = Some(Arc::new(AtomicBool::new(false)));
        reader.lifecycle.clone_from(&self.lifecycle);
        reader.lineage_request.clone_from(&self.lineage_request);
        Arc::new(reader)
    }
    #[cfg(any(test, feature = "test-hooks"))]
    fn park_presentation_read_until_cancelled(&self, entered: tokio::sync::oneshot::Sender<()>) {
        let mut slot = self.conn.available.lock().unwrap();
        entered.send(()).unwrap();
        while !self.read_cancel.as_ref().unwrap().load(Ordering::Acquire) {
            slot = self.conn.wake.wait(slot).unwrap();
        }
    }
    fn close_presentation_reader(&self) {
        if let Some(cancel) = &self.read_cancel {
            let _slot = self.conn.available.lock().expect("connection slot");
            cancel.store(true, Ordering::Release);
            self.conn.wake.notify_all();
        }
    }

    fn auxiliary_writer(&self) -> Arc<dyn ConversationStore> {
        Arc::new(self.auxiliary_writer_scope())
    }

    fn cancel_auxiliary_writer(&self) {
        if let Some(scope) = &self.write_cancel {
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
    fn conversation_id(&self) -> &ConversationId {
        &self.conversation_id
    }
}

fn encode<T: Serialize>(value: &T, name: &str) -> Result<String, ConversationStoreError> {
    serde_json::to_string(value).map_err(|error| storage(format!("serialize {name}: {error}")))
}

pub fn decode<T: for<'de> Deserialize<'de>>(
    json: &str,
    name: &str,
) -> Result<T, ConversationStoreError> {
    serde_json::from_str(json).map_err(|error| storage(format!("decode {name}: {error}")))
}

fn sequence_from_i64(value: i64) -> Result<u64, ConversationStoreError> {
    u64::try_from(value).map_err(|_| ConversationStoreError::SequenceExhausted)
}

pub fn seq_to_i64(value: u64) -> Result<i64, ConversationStoreError> {
    i64::try_from(value).map_err(|_| storage("durable integer identity exhausted"))
}

fn nonnegative(value: i64, name: &str) -> Result<u64, ConversationStoreError> {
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
pub fn sqlite_error(
    error: &rusqlite::Error,
    diagnostic: impl Into<String>,
) -> ConversationStoreError {
    if error.sqlite_error_code() == Some(rusqlite::ErrorCode::OperationInterrupted) {
        ConversationStoreError::OperationCancelled
    } else {
        storage(diagnostic)
    }
}

fn storage(message: impl Into<String>) -> ConversationStoreError {
    ConversationStoreError::Storage(message.into())
}

fn map_insert_error(error: &rusqlite::Error, message_id: &MessageId) -> ConversationStoreError {
    if is_constraint_violation(error) {
        ConversationStoreError::DuplicateMessageId(message_id.clone())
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

// Finite archive readers share the concrete durable schema, never transport DTOs.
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
#[cfg(any(test, feature = "test-hooks"))]
pub mod recovery_frontier;
#[cfg(not(any(test, feature = "test-hooks")))]
mod recovery_frontier;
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
mod script;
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
mod observation_delivery;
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

/// A missing derived value may be contained; cancellation and transaction
/// loss must reach the native owner even in read-only preparation helpers.
fn optional_display_value<T>(
    result: Result<T, ConversationStoreError>,
) -> Result<Option<T>, ConversationStoreError> {
    match result {
        Ok(value) => Ok(Some(value)),
        Err(
            error @ (ConversationStoreError::OperationCancelled
            | ConversationStoreError::TransactionInvalid(_)),
        ) => Err(error),
        Err(_) => Ok(None),
    }
}

/// Optional immutable read layout belongs to the native source transaction.
/// Only a failure contained by its savepoint may retire the optional layout.
/// Cancellation and loss of transaction integrity must reach the write owner
/// before any subsequent authoritative SQL is issued.
fn optional_display_layout<T>(
    connection: &Connection,
    build: impl FnOnce() -> Result<T, ConversationStoreError>,
) -> Result<Option<T>, ConversationStoreError> {
    #[cfg(any(test, feature = "test-hooks"))]
    OPTIONAL_LAYOUT_WORK.with(|work| work.set(work.get() + 1));
    if connection.is_autocommit() {
        return Err(ConversationStoreError::TransactionInvalid(
            "optional layout requires its original owning transaction".into(),
        ));
    }
    connection
        .execute_cached("SAVEPOINT rustx_display_layout", [])
        .map_err(|error| match sqlite_error(&error, error.to_string()) {
            ConversationStoreError::OperationCancelled => {
                ConversationStoreError::OperationCancelled
            }
            error => ConversationStoreError::TransactionInvalid(format!(
                "optional layout savepoint: {error}"
            )),
        })?;
    match build() {
        Ok(value) => {
            if connection.is_autocommit() {
                return Err(ConversationStoreError::TransactionInvalid(
                    "optional layout lost its owning transaction".into(),
                ));
            }
            connection
                .execute_cached("RELEASE rustx_display_layout", [])
                .map_err(|error| match sqlite_error(&error, error.to_string()) {
                    ConversationStoreError::OperationCancelled => {
                        ConversationStoreError::OperationCancelled
                    }
                    error => ConversationStoreError::TransactionInvalid(format!(
                        "optional layout release: {error}"
                    )),
                })?;
            if connection.is_autocommit() {
                return Err(ConversationStoreError::TransactionInvalid(
                    "optional layout release lost its owning transaction".into(),
                ));
            }
            Ok(Some(value))
        }
        Err(error)
            if connection.is_autocommit()
                || matches!(
                    error,
                    ConversationStoreError::OperationCancelled
                        | ConversationStoreError::TransactionInvalid(_)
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
                        ConversationStoreError::OperationCancelled => {
                            ConversationStoreError::OperationCancelled
                        }
                        cleanup => ConversationStoreError::TransactionInvalid(format!(
                            "optional layout failed ({error}); savepoint cleanup failed ({cleanup})"
                        )),
                    },
                )?;
            if connection.is_autocommit() {
                return Err(ConversationStoreError::TransactionInvalid(
                    "optional layout cleanup lost its owning transaction".into(),
                ));
            }
            Ok(None)
        }
    }
}
#[cfg(any(test, feature = "test-hooks"))]
pub mod append_validation;
#[cfg(not(any(test, feature = "test-hooks")))]
mod append_validation;
mod history_cache;
#[cfg(any(test, feature = "test-hooks"))]
pub mod projection;
#[cfg(not(any(test, feature = "test-hooks")))]
mod projection;

#[cfg(any(test, feature = "test-hooks"))]
pub mod observation_projection;
#[cfg(not(any(test, feature = "test-hooks")))]
mod observation_projection;

#[cfg(any(test, feature = "test-hooks"))]
pub mod projection_publication;
#[cfg(not(any(test, feature = "test-hooks")))]
mod projection_publication;

#[cfg(any(test, feature = "test-hooks"))]
pub use auxiliary::install_lookup_hook as install_auxiliary_lookup_hook;

/// A connection lease owns SQL, not the condition mutex. Cancellation can
/// therefore wake a waiting presentation reader without waiting for SQL.
#[cfg(any(test, feature = "test-hooks"))]
pub mod idle_cache;
#[cfg(not(any(test, feature = "test-hooks")))]
mod idle_cache;
mod writer;

#[cfg(test)]
mod scoped_event_index_tests;

#[cfg(test)]
mod event_holes_tests;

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
pub mod append_facts;
#[cfg(not(any(test, feature = "test-hooks")))]
mod append_facts;

#[cfg(any(test, feature = "test-hooks"))]
pub mod attempt_start;
#[cfg(not(any(test, feature = "test-hooks")))]
mod attempt_start;

#[cfg(any(test, feature = "test-hooks"))]
pub mod event_insert;
#[cfg(not(any(test, feature = "test-hooks")))]
mod event_insert;
pub mod event_kind_key;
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
