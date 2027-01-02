//! SQL complexity contracts, measured with the same bundled SQLite as the store.
//!
//! A LIMIT is not a work bound. Measure the executed statement, not just its
//! returned rows or application decoder calls. Fixtures must vary retained
//! history independently of the requested window/current work.
use rusqlite::{
    Connection, Params, StatementStatus,
    trace::{TraceEvent, TraceEventCodes},
};
use std::cell::RefCell;
use std::collections::BTreeMap;
use std::sync::{Arc, Mutex};

pub const HISTORY_SIZES: [usize; 3] = [32, 320, 3200];

#[derive(Clone, Copy, Debug, Default)]
pub struct Work {
    pub steps: i32,
    pub scans: i32,
    pub sorts: i32,
    pub rows: usize,
    pub bytes: usize,
}

pub fn measure(connection: &Connection, sql: &str, values: impl Params) -> Work {
    let mut statement = connection.prepare(sql).unwrap();
    let columns = statement.column_count();
    let mut work = Work::default();
    {
        let mut rows = statement.query(values).unwrap();
        while let Some(row) = rows.next().unwrap() {
            work.rows += 1;
            for column in 0..columns {
                use rusqlite::types::ValueRef;
                work.bytes += match row.get_ref(column).unwrap() {
                    ValueRef::Text(bytes) | ValueRef::Blob(bytes) => bytes.len(),
                    ValueRef::Integer(_) | ValueRef::Real(_) => 8,
                    ValueRef::Null => 0,
                };
            }
        }
    }
    work.steps = statement.get_status(StatementStatus::VmStep);
    work.scans = statement.get_status(StatementStatus::FullscanStep);
    work.sorts = statement.get_status(StatementStatus::Sort);
    assert_eq!(statement.get_status(StatementStatus::AutoIndex), 0, "{sql}");
    work
}

/// Strictly flat VM work (B-tree seeks do not count tree height as VM steps),
/// no sorter/automatic index, plus an absolute row/byte and instruction ceiling.
pub fn assert_flat(samples: &[(usize, Work)], max_steps: i32, max_rows: usize, max_bytes: usize) {
    assert!(samples.len() >= 3);
    assert!(samples.last().unwrap().0 >= samples[0].0 * 100);
    let baseline = samples[0].1.steps;
    for &(history, work) in samples {
        assert_eq!(work.steps, baseline, "history {history}: {samples:?}");
        assert_eq!(work.sorts, 0, "history {history}: {work:?}");
        assert!(
            work.steps <= max_steps && work.rows <= max_rows && work.bytes <= max_bytes,
            "history {history}: {work:?}"
        );
    }
}

#[derive(Debug, Default)]
pub struct Executions {
    pub calls: usize,
    pub steps: i32,
    /// VM steps summed over every execution.
    pub total_steps: i64,
    /// Rows returned, summed over every execution.
    pub rows: usize,
    pub scans: i32,
    pub sorts: i32,
    pub automatic: i32,
}

#[derive(Default)]
struct Trace {
    active: bool,
    #[cfg(test)]
    display: DisplayWork,
    before: BTreeMap<String, [i32; 4]>,
    completed: BTreeMap<String, Executions>,
    phase: &'static str,
    phases: BTreeMap<(&'static str, String), PhaseWork>,
}

#[cfg(test)]
#[derive(Default)]
pub(super) struct DisplayWork {
    pub previews: usize,
    pub messages: usize,
    pub sources: usize,
    pub direct: usize,
}

#[cfg(test)]
pub(super) fn display<T>(run: impl FnOnce(&mut DisplayWork) -> T) -> T {
    with_trace(|trace| run(&mut trace.display))
}

/// Work of one statement text inside one labelled phase of a measured run.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct PhaseWork {
    pub calls: usize,
    /// Executions whose statement had never run before, i.e. fresh prepares.
    pub prepares: usize,
    pub steps: i64,
    pub rows: usize,
}
thread_local! { static TRACE: RefCell<Arc<Mutex<Trace>>> = RefCell::default(); }

fn with_trace<T>(run: impl FnOnce(&mut Trace) -> T) -> T {
    TRACE.with_borrow(|trace| run(&mut trace.lock().unwrap()))
}

#[cfg(any(test, feature = "test-hooks"))]
#[derive(Clone)]
pub(super) struct WriterTrace(Arc<Mutex<Trace>>);

#[cfg(any(test, feature = "test-hooks"))]
impl WriterTrace {
    pub(super) fn current() -> Option<Self> {
        TRACE.with_borrow(|trace| trace.lock().unwrap().active.then(|| Self(trace.clone())))
    }

    pub(super) fn select(trace: Option<&Self>) {
        TRACE.with_borrow_mut(|current| {
            *current = trace.map_or_else(Arc::default, |trace| trace.0.clone());
        });
    }
}

fn counters(statement: &rusqlite::trace::StmtRef<'_>) -> [i32; 4] {
    [
        StatementStatus::VmStep,
        StatementStatus::FullscanStep,
        StatementStatus::Sort,
        StatementStatus::AutoIndex,
    ]
    .map(|status| statement.get_status(status))
}

fn execution_counts(before: [i32; 4], after: [i32; 4]) -> [i32; 4] {
    std::array::from_fn(|i| after[i].wrapping_sub(before[i]))
}

#[test]
fn cached_statement_counts_can_cross_the_signed_limit_within_a_page() {
    let before = [i32::MAX - 4, -2, 11, 9];
    let after = [i32::MIN + 3, 1, 11, 10];
    assert_eq!(execution_counts(before, after), [8, 3, 0, 1]);
}

fn record(event: TraceEvent<'_>) {
    with_trace(|trace| match event {
        _ if !trace.active => {}
        TraceEvent::Stmt(statement, text) if !text.starts_with("--") => {
            let sql = statement.sql().into_owned();
            if statement.get_status(StatementStatus::Run) == 0 && !trace.before.contains_key(&sql) {
                trace
                    .phases
                    .entry((trace.phase, sql.clone()))
                    .or_default()
                    .prepares += 1;
            }
            trace.before.insert(sql, counters(&statement));
        }
        TraceEvent::Profile(statement, _) => {
            let sql = statement.sql().into_owned();
            if let Some(before) = trace.before.remove(&sql) {
                let [steps, scans, sorts, automatic] =
                    execution_counts(before, counters(&statement));
                let phase = trace.phases.entry((trace.phase, sql.clone())).or_default();
                phase.calls += 1;
                phase.steps += i64::from(steps);
                let execution = trace.completed.entry(sql).or_default();
                execution.calls += 1;
                execution.steps = execution.steps.max(steps);
                execution.total_steps += i64::from(steps);
                execution.scans = execution.scans.max(scans);
                execution.sorts = execution.sorts.max(sorts);
                execution.automatic = execution.automatic.max(automatic);
            }
        }
        TraceEvent::Row(statement) if trace.before.contains_key(statement.sql().as_ref()) => {
            let sql = statement.sql().into_owned();
            trace
                .phases
                .entry((trace.phase, sql.clone()))
                .or_default()
                .rows += 1;
            trace.completed.entry(sql).or_default().rows += 1;
        }
        _ => {}
    });
}

#[test]
fn fts_rows_match_outer_statements() {
    let db = Connection::open_in_memory().unwrap();
    db.execute_batch(
        "CREATE VIRTUAL TABLE docs USING fts5(body);
        INSERT INTO docs VALUES('needle'), ('other')",
    )
    .unwrap();
    capture(&db);
    let hit: String = db
        .query_row(
            "SELECT body FROM docs WHERE docs MATCH 'needle'",
            [],
            |row| row.get(0),
        )
        .unwrap();
    let work = finish(&db);
    assert_eq!(hit, "needle");
    assert_eq!(work.len(), 1);
    let query = work.values().next().unwrap();
    assert_eq!((query.calls, query.rows), (1, 1));
    assert_eq!(
        finish_phases()
            .values()
            .map(|phase| phase.rows)
            .sum::<usize>(),
        1
    );
}

/// Measures outer SQL statements, their result rows and per-execution work.
pub fn capture(connection: &Connection) {
    with_trace(|trace| {
        *trace = Trace {
            active: true,
            ..Trace::default()
        }
    });
    install_trace(connection);
}

pub(super) fn install_trace(connection: &Connection) {
    connection.trace_v2(
        TraceEventCodes::SQLITE_TRACE_STMT
            | TraceEventCodes::SQLITE_TRACE_PROFILE
            | TraceEventCodes::SQLITE_TRACE_ROW,
        Some(record),
    );
}

pub fn finish(connection: &Connection) -> BTreeMap<String, Executions> {
    connection.trace_v2(TraceEventCodes::empty(), None);
    with_trace(|trace| {
        trace.active = false;
        let completed = std::mem::take(&mut trace.completed);
        for (sql, work) in &completed {
            if work.sorts > 0 || work.automatic > 0 {
                println!("SQL audit sorter/automatic index {work:?}: {sql}");
            }
        }
        completed
    })
}

/// Labels the statements traced from now on; see [`finish_phases`].
pub fn phase(label: &'static str) {
    with_trace(|trace| trace.phase = label);
}

/// Takes the per-phase work recorded since the last [`capture`].
#[must_use]
pub fn finish_phases() -> BTreeMap<(&'static str, String), PhaseWork> {
    with_trace(|trace| std::mem::take(&mut trace.phases))
}

/// Per-scope totals of a connection traced across every thread that uses it.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ScopeWork {
    /// Scope entries (for example one `observation_checkpoint_head` call).
    pub entries: usize,
    pub statements: usize,
    pub steps: i64,
    pub rows: usize,
    /// `BEGIN` statements, i.e. explicit transactions.
    pub transactions: usize,
    /// Statement text to (calls, steps, rows).
    pub by_sql: BTreeMap<String, (usize, i64, usize)>,
}

#[derive(Default)]
struct SharedTrace {
    before: BTreeMap<String, (i32, usize)>,
    order: Option<Vec<(String, i64)>>,
    scopes: BTreeMap<&'static str, ScopeWork>,
}

static SHARED: std::sync::Mutex<Option<SharedTrace>> = std::sync::Mutex::new(None);
thread_local! { static SCOPE: std::cell::Cell<&'static str> = const { std::cell::Cell::new("other") }; }

/// Attributes statements executed on this thread to `name` until dropped.
pub struct Scope(&'static str);

impl Drop for Scope {
    fn drop(&mut self) {
        SCOPE.with(|scope| scope.set(self.0));
    }
}

pub fn scope(name: &'static str) -> Scope {
    if let Some(trace) = SHARED.lock().unwrap().as_mut() {
        trace.scopes.entry(name).or_default().entries += 1;
    }
    Scope(SCOPE.with(|scope| scope.replace(name)))
}

fn record_shared(event: TraceEvent<'_>) {
    let mut shared = SHARED.lock().unwrap();
    let Some(trace) = shared.as_mut() else { return };
    let scope = SCOPE.with(std::cell::Cell::get);
    match event {
        TraceEvent::Stmt(statement, text) if !text.starts_with("--") => {
            let sql = statement.sql().into_owned();
            let index = trace.order.as_mut().map_or(0, |order| {
                order.push((sql.clone(), 0));
                order.len() - 1
            });
            trace
                .before
                .insert(sql, (statement.get_status(StatementStatus::VmStep), index));
            let work = trace.scopes.entry(scope).or_default();
            work.statements += 1;
            work.by_sql
                .entry(statement.sql().into_owned())
                .or_default()
                .0 += 1;
            if text.trim_start().to_ascii_uppercase().starts_with("BEGIN") {
                work.transactions += 1;
            }
        }
        TraceEvent::Profile(statement, _) => {
            let sql = statement.sql();
            if let Some((before, index)) = trace.before.remove(sql.as_ref()) {
                let steps = i64::from(
                    statement
                        .get_status(StatementStatus::VmStep)
                        .wrapping_sub(before),
                );
                let work = trace.scopes.entry(scope).or_default();
                if let Some(order) = &mut trace.order {
                    order[index].1 = steps;
                }
                work.steps += steps;
                work.by_sql.entry(sql.into_owned()).or_default().1 += steps;
            }
        }
        TraceEvent::Row(statement) if trace.before.contains_key(statement.sql().as_ref()) => {
            let work = trace.scopes.entry(scope).or_default();
            work.rows += 1;
            work.by_sql
                .entry(statement.sql().into_owned())
                .or_default()
                .2 += 1;
        }
        _ => {}
    }
}

/// Traces one connection from every thread; at most one capture per process.
pub fn capture_shared(connection: &Connection) {
    *SHARED.lock().unwrap() = Some(SharedTrace::default());
    connection.trace_v2(
        TraceEventCodes::SQLITE_TRACE_STMT
            | TraceEventCodes::SQLITE_TRACE_PROFILE
            | TraceEventCodes::SQLITE_TRACE_ROW,
        Some(record_shared),
    );
}

/// Start or drain the outer statement sequence on the shared connection.
/// Profile events supply VM work, but start order defines transaction membership.
pub fn take_order() -> Vec<(String, i64)> {
    let mut shared = SHARED.lock().unwrap();
    let trace = shared.as_mut().unwrap();
    assert!(trace.before.is_empty());
    trace.order.replace(Vec::new()).unwrap_or_default()
}

#[test]
fn shared_order_keeps_repeated_statements_inside_their_transactions() {
    let db = Connection::open_in_memory().unwrap();
    capture_shared(&db);
    db.execute_batch("SELECT 123").unwrap();
    assert_eq!(take_order(), []);
    take_shared();
    let batch = "BEGIN; SELECT 1; COMMIT; BEGIN; SELECT 1; ROLLBACK;";
    let db = std::thread::spawn(move || {
        db.execute_batch(batch).unwrap();
        db
    })
    .join()
    .unwrap();
    let order = take_order();
    assert_eq!(order.len(), 6);
    assert_eq!(
        order
            .iter()
            .map(|(sql, _)| sql.as_str())
            .collect::<String>(),
        batch
    );
    assert_eq!(
        order.iter().map(|(_, vm)| vm).sum::<i64>(),
        take_shared()["other"].steps
    );
    finish_shared(&db);
}

/// Takes the totals recorded since the last take, keeping the trace armed.
pub fn take_shared() -> BTreeMap<&'static str, ScopeWork> {
    SHARED
        .lock()
        .unwrap()
        .as_mut()
        .map_or_default(|trace| std::mem::take(&mut trace.scopes))
}

pub fn finish_shared(connection: &Connection) {
    connection.trace_v2(TraceEventCodes::empty(), None);
    *SHARED.lock().unwrap() = None;
}

/// The executed SQL of one measured operation: statement text to (calls,
/// returned rows, summed VM steps).
#[cfg(any(test, feature = "test-hooks"))]
pub type MeasuredStatements = std::collections::BTreeMap<String, (usize, usize, i64)>;

impl super::Session {
    /// Starts tracing every statement this store's connection executes.
    #[cfg(any(test, feature = "test-hooks"))]
    pub fn begin_query_work(&self) {
        capture(&self.lock().unwrap());
    }

    /// Stops tracing and returns what executed since [`Self::begin_query_work`].
    #[cfg(any(test, feature = "test-hooks"))]
    pub fn finish_query_work(&self) -> MeasuredStatements {
        finish(&self.lock().unwrap())
            .into_iter()
            .map(|(sql, work)| (sql, (work.calls, work.rows, work.total_steps)))
            .collect()
    }

    /// Traces every statement of this store's connection, from any thread.
    pub fn begin_shared_query_work(&self) {
        capture_shared(&self.lock().unwrap());
    }

    pub fn finish_shared_query_work(&self) {
        finish_shared(&self.lock().unwrap());
    }
}

type RequestTimes = BTreeMap<&'static str, (usize, u128)>;

static REQUEST_TIMES: Mutex<Option<RequestTimes>> = Mutex::new(None);

pub(crate) struct Stage(&'static str, std::time::Instant);

pub(crate) fn time_stage(name: &'static str) -> Stage {
    Stage(name, std::time::Instant::now())
}

impl Drop for Stage {
    fn drop(&mut self) {
        let micros = self.1.elapsed().as_micros();
        if let Some(times) = REQUEST_TIMES.lock().unwrap().as_mut() {
            let work = times.entry(self.0).or_default();
            work.0 += 1;
            work.1 += micros;
        }
    }
}

pub struct RequestWork {
    first: i64,
    pages: (i64, i64),
    files: i64,
    started: std::time::Instant,
}

fn file_bytes(db: &Connection) -> i64 {
    let path = db.path().unwrap();
    let main = std::fs::metadata(path).unwrap().len();
    let wal = std::fs::metadata(format!("{path}-wal")).map_or_else(
        |error| {
            assert_eq!(error.kind(), std::io::ErrorKind::NotFound);
            0
        },
        |info| info.len(),
    );
    i64::try_from(main + wal).unwrap()
}

fn page_bytes(db: &Connection) -> (i64, i64) {
    db.query_row(
        "SELECT (page_count - freelist_count) * page_size, page_count * page_size
          FROM pragma_page_count, pragma_freelist_count, pragma_page_size",
        [],
        |row| Ok((row.get(0)?, row.get(1)?)),
    )
    .unwrap()
}

impl RequestWork {
    pub fn begin(db: &Connection) -> Self {
        let first = db
            .query_row("SELECT coalesce(max(rowid), 0) FROM documents", [], |row| {
                row.get(0)
            })
            .unwrap();
        let pages = page_bytes(db);
        assert!(
            REQUEST_TIMES
                .lock()
                .unwrap()
                .replace(BTreeMap::new())
                .is_none()
        );
        Self {
            first,
            pages,
            files: file_bytes(db),
            started: std::time::Instant::now(),
        }
    }

    pub fn finish(self, db: &Connection) -> serde_json::Value {
        let elapsed = self.started.elapsed().as_micros();
        let stages = REQUEST_TIMES.lock().unwrap().take().unwrap();
        let (live, allocated) = page_bytes(db);
        let files = file_bytes(db) - self.files;
        let (documents, requests, inputs): (i64, i64, i64) = db
            .query_row(
                "SELECT sum(octet_length(content)),
                    sum(octet_length(content)) FILTER (WHERE kind='request'),
                    sum(octet_length(content->'$.input')) FILTER (WHERE kind='request')
             FROM documents WHERE rowid>?1",
                [self.first],
                |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
            )
            .unwrap();
        serde_json::json!({"stages":stages,"wall_us":elapsed,"files":files,"live":live-self.pages.0,
            "allocated":allocated-self.pages.1,"request":requests,"input":inputs,"documents":documents})
    }
}
