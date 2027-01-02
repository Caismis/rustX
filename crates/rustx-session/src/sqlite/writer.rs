//! A Session's logical write batches share one SQLite transaction when queued together.
use super::{Session, StoreError, Transaction, TransactionBehavior, blocking_wait, storage};
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, OnceLock, Weak, mpsc};

use crate::history::{MessageObserver, PhysicalMessageRecord};
use crate::observation::ObservationEventWitness;
use crate::presentation::JOURNAL_WINDOW;
use std::cell::RefCell;

/// One admission within a shared SQLite transaction. A rejected savepoint
/// drops its facts. Only a successful enclosing commit releases the rest.
pub struct WriteTx<'batch, 'db> {
    connection: &'batch Transaction<'db>,
    owner: Option<&'batch Session>,
    pub(super) observed: bool,
    receipts: RefCell<Receipts>,
}

#[derive(Default)]
pub(super) struct Receipts {
    through: u64,
    display_error: bool,
    events: Vec<ObservationEventWitness>,
    view: Option<Box<super::mounted::Changes>>,
    messages: Vec<PhysicalMessageRecord>,
    gap: Option<(u64, u64)>,
}

impl Session {
    /// Installs the single consumer of committed physical messages on this writer.
    ///
    /// # Errors
    /// Returns an error if the writer already has a consumer.
    pub fn observe_messages(
        &self,
        observer: impl MessageObserver + 'static,
    ) -> Result<(), StoreError> {
        self.conn
            .messages
            .set(Box::new(observer))
            .map_err(|_| storage("canonical observer already installed"))
    }
}

impl Receipts {
    pub(super) fn publish(self, store: &Session) {
        if let Some(changes) = self.view {
            changes.publish();
        }
        if let Some(observer) = store.conn.messages.get() {
            if let Some((through, ordinal)) = self.gap {
                observer.gap(through, ordinal);
            } else if !self.messages.is_empty() {
                observer.committed(self.messages, store.conn.fork.is_none());
            }
        }
        if self.through == 0 {
            return;
        }
        let mut subscription = store
            .journal_observer
            .lock()
            .expect("Journal observer lock");
        if let Some((observer, previous)) = subscription.as_mut()
            && self.through > *previous
        {
            *previous = self.through;
            observer.committed(Some(self.through), self.events);
        }
    }
}

impl<'batch, 'db> WriteTx<'batch, 'db> {
    pub(super) fn new(
        connection: &'batch Transaction<'db>,
        owner: Option<&'batch Session>,
    ) -> Self {
        Self {
            connection,
            owner,
            observed: owner.is_some_and(|store| {
                store
                    .journal_observer
                    .lock()
                    .expect("Journal observer lock")
                    .is_some()
            }),
            receipts: RefCell::new(Receipts {
                view: owner.and_then(|store| store.conn.view.capture()),
                ..Receipts::default()
            }),
        }
    }
    #[cfg(any(test, feature = "test-hooks"))]
    #[must_use]
    pub fn detached(transaction: &'batch Transaction<'db>) -> Self {
        Self::new(transaction, None)
    }

    pub(super) fn message(
        &self,
        pending: &super::canonical::ledger::PendingMessage<'_>,
        entry_id: u64,
        at: i64,
    ) {
        let Some(store) = self.owner.filter(|s| s.conn.messages.get().is_some()) else {
            return;
        };
        let mut receipts = self.receipts.borrow_mut();
        let shared = matches!(
            pending.message,
            rustx_transcript::message::types::MessageBlock::Tool(_)
        );
        let inline = pending.layout.as_ref().is_some_and(|layout| {
            layout
                .prepared
                .as_ref()
                .is_none_or(|header| header.descriptor.display.is_some())
        });
        if receipts.gap.is_some()
            || receipts.messages.len() == JOURNAL_WINDOW
            || !(shared || inline)
        {
            receipts.gap = Some((entry_id, pending.ordinal));
            return;
        }
        receipts.messages.push(PhysicalMessageRecord {
            source_conversation_id: store.conversation_id.clone(),
            entry_id,
            message_ordinal: pending.ordinal,
            message_id: pending.message.id().clone(),
            committed_at_ms: at,
            message: pending.message.clone(),
            programmatic_child_tool_ids: std::collections::BTreeMap::new(),
        });
    }

    pub(super) fn for_view(&self, f: impl FnOnce(&mut super::mounted::Changes)) {
        if let Some(view) = self.receipts.borrow_mut().view.as_deref_mut() {
            f(view);
        }
    }

    pub(super) fn record(
        &self,
        event: &rustx_events::types::RuntimeEventEnvelope,
        witness: Option<&ObservationEventWitness>,
    ) {
        if self.owner.map(|store| &store.conversation_id) != Some(&event.conversation_id) {
            return;
        }
        let mut receipts = self.receipts.borrow_mut();
        receipts.through = event.sequence;
        receipts.display_error |= self.observed && witness.is_none_or(|w| w.source_unavailable);
        let Some(witness) = witness else { return };
        if self.observed && receipts.events.len() < JOURNAL_WINDOW {
            receipts.events.push(witness.clone());
        }
    }
    pub(super) fn display_error(&self) -> bool {
        self.receipts.borrow().display_error
    }

    pub(super) fn depends_on(&self, sequence: u64, ledger: u64) {
        if let Some(last) = self.receipts.borrow_mut().events.last_mut()
            && last.sequence == sequence
        {
            last.canonical_ledger_position = Some(ledger);
        }
    }
    pub(super) fn finish(self) -> Receipts {
        self.receipts.into_inner()
    }
}

impl<'db> std::ops::Deref for WriteTx<'_, 'db> {
    type Target = Transaction<'db>;
    fn deref(&self) -> &Self::Target {
        self.connection
    }
}

const MAX_BATCHES: usize = 256;

#[cfg(test)]
std::thread_local! {
    pub(super) static ENQUEUED: std::cell::RefCell<Option<Box<dyn FnOnce()>>> =
        const { std::cell::RefCell::new(None) };
}

type Reply = Box<dyn FnOnce(Result<(), StoreError>) + Send>;
enum Decision {
    Accept,
    Reject,
    Abort(StoreError),
}

type Work = Box<
    dyn FnOnce(&WriteTx<'_, '_>, &super::schema::ConversationScope) -> (Decision, Reply) + Send,
>;

struct Batch {
    store: Session,
    work: Work,
    abandoned: Reply,
    #[cfg(any(test, feature = "test-hooks"))]
    trace: Option<super::query_work::WriterTrace>,
    #[cfg(any(test, feature = "test-hooks"))]
    busy_probe: Option<super::busy_probe::Probe>,
}

struct Writer {
    queue: mpsc::Sender<Batch>,
}

pub(super) struct SessionWriter {
    path: PathBuf,
    writer: Mutex<Option<Arc<Writer>>>,
}

impl SessionWriter {
    pub(super) fn new(path: &Path) -> Arc<Self> {
        Arc::new(Self {
            path: path.to_owned(),
            writer: Mutex::default(),
        })
    }

    pub(super) fn commit<T: Send + 'static>(
        &self,
        store: &Session,
        write: impl FnOnce(
            &WriteTx<'_, '_>,
            &super::schema::ConversationScope,
        ) -> Result<Option<T>, StoreError>
        + Send
        + 'static,
    ) -> Result<Option<T>, StoreError> {
        let writer = {
            let mut slot = self.writer.lock().expect("Session writer binding");
            if let Some(writer) = slot.as_ref() {
                writer.clone()
            } else {
                let writer = Writer::open(&self.path)?;
                *slot = Some(writer.clone());
                writer
            }
        };
        writer.commit(store.clone(), write)
    }
}

impl Writer {
    fn open(path: &Path) -> Result<Arc<Self>, StoreError> {
        static WRITERS: OnceLock<Mutex<HashMap<PathBuf, Weak<Writer>>>> = OnceLock::new();
        let path = path
            .canonicalize()
            .map_err(|error| storage(error.to_string()))?;
        let mut writers = WRITERS
            .get_or_init(Mutex::default)
            .lock()
            .expect("Session writers");
        if let Some(writer) = writers.get(&path).and_then(Weak::upgrade) {
            return Ok(writer);
        }
        writers.retain(|_, writer| writer.strong_count() > 0);
        let (queue, receive) = mpsc::channel();
        std::thread::Builder::new()
            .name("rustx-session-writer".into())
            .spawn(move || run(&receive))
            .map_err(|error| storage(format!("start Session writer: {error}")))?;
        #[cfg(feature = "issue-387-profile")]
        super::session_profile::writer_started();
        let writer = Arc::new(Self { queue });
        writers.insert(path, Arc::downgrade(&writer));
        Ok(writer)
    }

    fn commit<T: Send + 'static>(
        &self,
        store: Session,
        write: impl FnOnce(
            &WriteTx<'_, '_>,
            &super::schema::ConversationScope,
        ) -> Result<Option<T>, StoreError>
        + Send
        + 'static,
    ) -> Result<Option<T>, StoreError> {
        let (send, receive) = mpsc::sync_channel(1);
        let failed = send.clone();
        let abandoned = Box::new(move |durability: Result<(), StoreError>| {
            let detail = durability.expect_err("a skipped batch must have failed");
            let _ = failed.send(Err(detail));
        });
        let work = Box::new(
            move |transaction: &WriteTx<'_, '_>, scope: &super::schema::ConversationScope| {
                let result = write(transaction, scope);
                let decision = match &result {
                    Err(error) if transaction.is_autocommit() => Decision::Abort(error.clone()),
                    _ if transaction.is_autocommit() => {
                        Decision::Abort(storage("a write batch lost its owning transaction"))
                    }
                    Err(
                        error
                        @ (StoreError::OperationCancelled | StoreError::TransactionInvalid(_)),
                    ) => Decision::Abort(error.clone()),
                    Ok(Some(_)) => Decision::Accept,
                    Ok(None) | Err(_) => Decision::Reject,
                };
                let reply: Reply = Box::new(move |durability| {
                    let result = durability.and(result);
                    let _ = send.send(result);
                });
                (decision, reply)
            },
        );
        #[cfg(feature = "issue-387-profile")]
        let _pending = super::session_profile::PendingWrite::begin();
        self.queue
            .send(Batch {
                store,
                work,
                abandoned,
                #[cfg(any(test, feature = "test-hooks"))]
                trace: super::query_work::WriterTrace::current(),
                #[cfg(any(test, feature = "test-hooks"))]
                busy_probe: super::busy_probe::current(),
            })
            .map_err(|_| storage("Session writer failed"))?;
        #[cfg(test)]
        if let Some(probe) = ENQUEUED.take() {
            probe();
        }
        blocking_wait(|| receive.recv()).map_err(|_| storage("Session writer failed"))?
    }
}

fn sql(error: &rusqlite::Error) -> StoreError {
    super::sqlite_error(error, format!("Session writer: {error}"))
}

fn run(queue: &mpsc::Receiver<Batch>) {
    let mut batches = Vec::with_capacity(MAX_BATCHES);
    let mut deferred = None;
    while let Some(first) = deferred.take().or_else(|| queue.recv().ok()) {
        let cancellable = first.store.operation_cancel.is_some();
        batches.push(first);
        if !cancellable {
            for batch in queue.try_iter().take(MAX_BATCHES - 1) {
                if batch.store.operation_cancel.is_some() {
                    deferred = Some(batch);
                    break;
                }
                batches.push(batch);
            }
        }
        let _ = transact(&mut batches);
    }
}

#[allow(clippy::too_many_lines)]
fn transact(batches: &mut Vec<Batch>) -> Result<(), StoreError> {
    let primary = batches[0].store.clone();
    #[cfg(any(test, feature = "test-hooks"))]
    let group_trace = batches.iter().find_map(|batch| batch.trace.clone());
    #[cfg(any(test, feature = "test-hooks"))]
    let temporary_trace = group_trace.is_some() && batches[0].trace.is_none();
    #[cfg(any(test, feature = "test-hooks"))]
    let _busy_probe =
        super::busy_probe::select(batches.iter().find_map(|batch| batch.busy_probe.clone()));
    let mut replies = Vec::with_capacity(batches.len());
    let mut publications = Vec::new();
    let shared = batches.len() > 1;
    let mut pending = batches.drain(..);
    let durability = (|| -> Result<(), StoreError> {
        let (scope, primary_row, primary_forked) =
            primary.scope.as_ref().expect("bound SQLite connection");
        let mut connection = primary.lock()?;
        #[cfg(any(test, feature = "test-hooks"))]
        {
            super::query_work::WriterTrace::select(group_trace.as_ref());
            if temporary_trace {
                super::query_work::install_trace(&connection);
            }
        }
        let result = (|| {
            let mut forked = *primary_forked;
            // The connection busy handler retries SQLite lock contention for
            // a bounded budget. Acquire the write lock before invoking any batch.
            let transaction = rusqlite::Connection::transaction_with_behavior(
                &mut connection,
                TransactionBehavior::Immediate,
            )
            .map_err(|error| sql(&error))?;
            let mut selected = *primary_row;
            for batch in pending.by_ref() {
                #[cfg(any(test, feature = "test-hooks"))]
                if group_trace.is_some() {
                    super::query_work::WriterTrace::select(batch.trace.as_ref());
                }
                replies.push(batch.abandoned);
                if !Arc::ptr_eq(&primary.conn, &batch.store.conn) {
                    batch.store.conn.revised.store(
                        batch
                            .store
                            .conn
                            .lease_generation
                            .load(std::sync::atomic::Ordering::Acquire),
                        std::sync::atomic::Ordering::Release,
                    );
                }
                let (_, row, batch_forked) =
                    batch.store.scope.as_ref().expect("bound SQLite batch");
                if forked != *batch_forked {
                    super::forks::select_views(&transaction, *batch_forked)?;
                    forked = *batch_forked;
                }
                if selected != *row {
                    scope.bind(&batch.store.conversation_id, *row);
                    selected = *row;
                }
                if shared {
                    transaction
                        .execute_batch("SAVEPOINT batch")
                        .map_err(|error| sql(&error))?;
                }
                let write = WriteTx::new(&transaction, Some(&batch.store));
                let (decision, reply) = (batch.work)(&write, scope);
                *replies.last_mut().expect("current batch has a reply") = reply;
                match decision {
                    Decision::Accept => {
                        let receipts = write.finish();
                        publications.push((batch.store, receipts));
                    }
                    Decision::Reject if !shared => {
                        return transaction.rollback().map_err(|error| sql(&error));
                    }
                    Decision::Reject => transaction
                        .execute_batch("ROLLBACK TO batch")
                        .map_err(|error| sql(&error))?,
                    Decision::Abort(error) => return Err(error),
                }
                if shared {
                    transaction
                        .execute_batch("RELEASE batch")
                        .map_err(|error| sql(&error))?;
                }
            }
            #[cfg(any(test, feature = "test-hooks"))]
            if let Some(trace) = &group_trace {
                super::query_work::WriterTrace::select(Some(trace));
            }
            if forked != *primary_forked {
                super::forks::select_views(&transaction, *primary_forked)?;
            }
            #[cfg(all(test, unix))]
            super::tests::branch_crash::checkpoint("before");
            transaction.commit().map_err(|error| sql(&error))?;
            #[cfg(all(test, unix))]
            super::tests::branch_crash::checkpoint("after");
            for (store, receipts) in publications {
                receipts.publish(&store);
            }
            Ok(())
        })();
        scope.bind(&primary.conversation_id, *primary_row);
        #[cfg(any(test, feature = "test-hooks"))]
        {
            if temporary_trace {
                connection.trace_v2(rusqlite::trace::TraceEventCodes::empty(), None);
            }
            super::query_work::WriterTrace::select(None);
        }
        result
    })();
    replies.extend(pending.map(|batch| batch.abandoned));
    drop(primary);
    for reply in replies {
        reply(durability.clone());
    }
    durability
}

#[cfg(test)]
mod tests {
    use super::*;
    use rustx_identity::ConversationId;

    fn fixture() -> (tempfile::TempDir, [Session; 2]) {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("store.sqlite");
        let stores =
            std::array::from_fn(|_| Session::open(ConversationId::generate(), &path).unwrap());
        stores[0]
            .lock()
            .unwrap()
            .execute_batch("CREATE TABLE fixture (conversation_id TEXT, value INTEGER)")
            .unwrap();
        (directory, stores)
    }

    fn batch(
        store: &Session,
        value: i64,
        decision: Decision,
        replies: &mpsc::Sender<(i64, bool)>,
    ) -> Batch {
        let replies = replies.clone();
        let abandoned = replies.clone();
        Batch {
            store: store.clone(),
            abandoned: Box::new(move |_| abandoned.send((value, false)).unwrap()),
            trace: None,
            busy_probe: None,
            work: Box::new(move |transaction, _| {
                transaction
                    .execute(
                        "INSERT INTO fixture VALUES(rustx_conversation(), ?1)",
                        [value],
                    )
                    .unwrap();
                (
                    decision,
                    Box::new(move |result| replies.send((value, result.is_ok())).unwrap()),
                )
            }),
        }
    }

    #[test]
    fn writes_commit_once_and_replies_follow_admission_order() {
        let (_directory, [first, second]) = fixture();
        let commits = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let counter = commits.clone();
        first
            .lock()
            .unwrap()
            .commit_hook(Some(move || {
                counter.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                false
            }))
            .unwrap();
        let (send, receive) = mpsc::channel();
        let mut batches = vec![
            batch(&first, 1, Decision::Accept, &send),
            batch(&second, 2, Decision::Reject, &send),
            batch(&second, 3, Decision::Accept, &send),
        ];
        transact(&mut batches).unwrap();
        assert_eq!(commits.load(std::sync::atomic::Ordering::Relaxed), 1);
        assert_eq!(
            receive.try_iter().collect::<Vec<_>>(),
            [(1, true), (2, true), (3, true)]
        );
        let connection = first.lock().unwrap();
        let rows = connection
            .prepare("SELECT conversation_id,value FROM fixture ORDER BY value")
            .unwrap()
            .query_map([], |row| {
                Ok((row.get::<_, String>(0)?, row.get::<_, i64>(1)?))
            })
            .unwrap()
            .collect::<rusqlite::Result<Vec<_>>>()
            .unwrap();
        assert_eq!(
            rows,
            [
                (first.conversation_id.to_string(), 1),
                (second.conversation_id.to_string(), 3)
            ]
        );
    }

    #[test]
    fn a_commit_reply_releases_the_writer_connection_owner() {
        let (_directory, [mut store, _]) = fixture();
        let (send, _receive) = mpsc::channel();
        let mut batch = batch(&store, 1, Decision::Accept, &send);
        let work = batch.work;
        batch.work = Box::new(move |transaction, scope| {
            let (decision, reply) = work(transaction, scope);
            let close: Reply = Box::new(move |result| {
                reply(result);
                store.close_storage_writer().unwrap();
            });
            (decision, close)
        });
        transact(&mut vec![batch]).unwrap();
    }

    #[test]
    fn invalid_transaction_rolls_back_preceding_batches_and_rejects_the_group() {
        let (_directory, [first, second]) = fixture();
        let (send, receive) = mpsc::channel();
        let mut batches = vec![
            batch(&first, 1, Decision::Accept, &send),
            batch(
                &second,
                2,
                Decision::Abort(StoreError::TransactionInvalid("invalid batch".into())),
                &send,
            ),
            batch(&first, 3, Decision::Accept, &send),
        ];
        assert!(transact(&mut batches).is_err());
        assert_eq!(
            receive.try_iter().collect::<Vec<_>>(),
            [(1, false), (2, false), (3, false)]
        );
        let count: i64 = first
            .lock()
            .unwrap()
            .query_row("SELECT count(*) FROM fixture", [], |row| row.get(0))
            .unwrap();
        assert_eq!(count, 0);
    }
}
