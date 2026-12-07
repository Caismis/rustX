//! A Session's logical write batches share one SQLite transaction when queued together.
use super::{
    ConversationStoreError, SqliteConversationStore, Transaction, TransactionBehavior,
    blocking_wait, storage,
};
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, OnceLock, Weak, mpsc};

const MAX_BATCHES: usize = 256;

#[cfg(test)]
std::thread_local! {
    pub(super) static ENQUEUED: std::cell::RefCell<Option<Box<dyn FnOnce()>>> =
        const { std::cell::RefCell::new(None) };
}

#[derive(Clone, Debug)]
enum Failure {
    Cancelled,
    Storage(Arc<str>),
}
impl Failure {
    fn into_error(self) -> ConversationStoreError {
        match self {
            Self::Cancelled => ConversationStoreError::OperationCancelled,
            Self::Storage(detail) => storage(detail.as_ref()),
        }
    }
}

type Reply = Box<dyn FnOnce(Result<bool, Failure>) + Send>;
enum Decision {
    Accept,
    Reject,
    Cancel,
    Poison,
}

type Work = Box<dyn FnOnce(&Transaction<'_>) -> (Decision, Reply) + Send>;

struct Batch {
    store: SqliteConversationStore,
    work: Work,
    abandoned: Reply,
    #[cfg(any(test, feature = "test-hooks"))]
    trace: Option<super::query_work::WriterTrace>,
    #[cfg(any(test, feature = "test-hooks"))]
    busy_probe: Option<super::busy_probe::Probe>,
}

struct BatchOutcome<T> {
    result: Result<(Option<T>, bool), ConversationStoreError>,
    #[cfg(any(test, feature = "test-hooks"))]
    append_work: (usize, usize),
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
        store: &SqliteConversationStore,
        write: impl FnOnce(&Transaction<'_>) -> Result<Option<T>, ConversationStoreError>
        + Send
        + 'static,
    ) -> Result<(Option<T>, bool), ConversationStoreError> {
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
    fn open(path: &Path) -> Result<Arc<Self>, ConversationStoreError> {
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
        let writer = Arc::new(Self { queue });
        writers.insert(path, Arc::downgrade(&writer));
        Ok(writer)
    }

    fn commit<T: Send + 'static>(
        &self,
        store: SqliteConversationStore,
        write: impl FnOnce(&Transaction<'_>) -> Result<Option<T>, ConversationStoreError>
        + Send
        + 'static,
    ) -> Result<(Option<T>, bool), ConversationStoreError> {
        let (send, receive) = mpsc::sync_channel(1);
        let failed = send.clone();
        let abandoned = Box::new(move |durability: Result<bool, Failure>| {
            let detail = durability.expect_err("a skipped batch must have failed");
            let _ = failed.send(BatchOutcome {
                result: Err(detail.into_error()),
                #[cfg(any(test, feature = "test-hooks"))]
                append_work: (0, 0),
            });
        });
        let work = Box::new(move |transaction: &Transaction<'_>| {
            let result = write(transaction);
            #[cfg(any(test, feature = "test-hooks"))]
            let append_work = super::append_validation::take_work();
            let decision = match &result {
                Err(ConversationStoreError::OperationCancelled) => Decision::Cancel,
                _ if transaction.is_autocommit() => Decision::Poison,
                Ok(Some(_)) => Decision::Accept,
                Err(ConversationStoreError::TransactionInvalid(_)) => Decision::Poison,
                Ok(None) | Err(_) => Decision::Reject,
            };
            let reply: Reply = Box::new(move |durability| {
                let result = durability
                    .map_err(Failure::into_error)
                    .and_then(|primary| result.map(|result| (result, primary)));
                let _ = send.send(BatchOutcome {
                    result,
                    #[cfg(any(test, feature = "test-hooks"))]
                    append_work,
                });
            });
            (decision, reply)
        });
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
        let outcome =
            blocking_wait(|| receive.recv()).map_err(|_| storage("Session writer failed"))?;
        #[cfg(any(test, feature = "test-hooks"))]
        super::append_validation::add_work(outcome.append_work);
        outcome.result
    }
}

fn sql(error: &rusqlite::Error) -> ConversationStoreError {
    super::sqlite_error(error, format!("Session writer: {error}"))
}

fn run(queue: &mpsc::Receiver<Batch>) {
    let mut batches = Vec::with_capacity(MAX_BATCHES);
    let mut deferred = None;
    while let Some(first) = deferred.take().or_else(|| queue.recv().ok()) {
        let cancellable = first.store.write_cancel.is_some();
        batches.push(first);
        // The interrupt handle belongs to one auxiliary operation. Isolate
        // its transaction so cancellation cannot interrupt another batch.
        if !cancellable {
            for batch in queue.try_iter().take(MAX_BATCHES - 1) {
                if batch.store.write_cancel.is_some() {
                    deferred = Some(batch);
                    break;
                }
                batches.push(batch);
            }
        }
        if matches!(transact(&mut batches), Err(Failure::Storage(_))) {
            return;
        }
    }
}

#[allow(clippy::too_many_lines)] // One transaction owns scope changes, savepoints and batch replies.
fn transact(batches: &mut Vec<Batch>) -> Result<(), Failure> {
    // Reuse the first batch's connection so ordinary turns retain prepared
    // plans and native validation evidence across writes and request reads.
    let primary = batches[0].store.clone();
    #[cfg(any(test, feature = "test-hooks"))]
    let group_trace = batches.iter().find_map(|batch| batch.trace.clone());
    #[cfg(any(test, feature = "test-hooks"))]
    let temporary_trace = group_trace.is_some() && batches[0].trace.is_none();
    #[cfg(any(test, feature = "test-hooks"))]
    let _busy_probe =
        super::busy_probe::select(batches.iter().find_map(|batch| batch.busy_probe.clone()));
    let mut replies = Vec::with_capacity(batches.len());
    let mut pending = batches.drain(..);
    let durability = (|| -> Result<(), ConversationStoreError> {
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
                replies.push((
                    batch.abandoned,
                    Arc::ptr_eq(&primary.conn, &batch.store.conn),
                ));
                if !Arc::ptr_eq(&primary.conn, &batch.store.conn) {
                    batch.store.conn.history_cache.invalidate();
                    batch.store.conn.append_validation.invalidate();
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
                transaction
                    .execute_batch("SAVEPOINT batch")
                    .map_err(|error| sql(&error))?;
                let (decision, reply) = (batch.work)(&transaction);
                replies.last_mut().expect("current batch has a reply").0 = reply;
                match decision {
                    Decision::Accept => {}
                    Decision::Reject => transaction
                        .execute_batch("ROLLBACK TO batch")
                        .map_err(|error| sql(&error))?,
                    Decision::Cancel => return Err(ConversationStoreError::OperationCancelled),
                    Decision::Poison => {
                        return Err(storage("a write batch lost its owning transaction"));
                    }
                }
                transaction
                    .execute_batch("RELEASE batch")
                    .map_err(|error| sql(&error))?;
            }
            #[cfg(any(test, feature = "test-hooks"))]
            if let Some(trace) = &group_trace {
                super::query_work::WriterTrace::select(Some(trace));
            }
            if forked != *primary_forked {
                super::forks::select_views(&transaction, *primary_forked)?;
            }
            transaction.commit().map_err(|error| sql(&error))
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
    })()
    .map_err(|error| match error {
        ConversationStoreError::OperationCancelled => Failure::Cancelled,
        error => Failure::Storage(Arc::from(error.to_string())),
    });
    for (reply, primary) in replies
        .into_iter()
        .chain(pending.map(|batch| (batch.abandoned, false)))
    {
        reply(durability.clone().map(|()| primary));
    }
    durability
}

#[cfg(test)]
mod tests {
    use super::*;
    use rustx_types::runtime::identity::ConversationId;

    fn fixture() -> (tempfile::TempDir, [SqliteConversationStore; 2]) {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("store.sqlite");
        let stores = std::array::from_fn(|_| {
            SqliteConversationStore::open(ConversationId::generate(), &path).unwrap()
        });
        stores[0]
            .lock()
            .unwrap()
            .execute_batch("CREATE TABLE fixture (conversation_id TEXT, value INTEGER)")
            .unwrap();
        (directory, stores)
    }

    fn batch(
        store: &SqliteConversationStore,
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
            work: Box::new(move |transaction| {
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
    fn poisoned_batch_rolls_back_preceding_batches() {
        let (_directory, [first, second]) = fixture();
        let (send, receive) = mpsc::channel();
        let mut batches = vec![
            batch(&first, 1, Decision::Accept, &send),
            batch(&second, 2, Decision::Poison, &send),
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
