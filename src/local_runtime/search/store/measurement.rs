mod long_context;
use super::super::{
    CatchUpBudget, CatchUpOutcome, CatchUpStatus, ConversationSearchIndex, ConversationSearchScope,
    PrecheckTermMatch, QueryPolicy, RankingMode, RetirementFilter, SearchQueryRequest, SearchScope,
    SessionSearchBackend, sync_tests::settings,
};
use super::SearchIndexStore;
use crate::capabilities::selection::SourceExposure;
use crate::context::recall::{self, PRECHECK_BUDGET_MS, RARE_MAX_MESSAGES};
use crate::local_runtime::session_controller::SessionController;
use crate::runtime::CancellationSignal;
use rustx_durable::sqlite::{
    query_work::{self, MeasuredStatements},
    test_support::{append_completed_turns, commit_non_contiguous_checkpoint, user_message},
};
use rustx_durable::{CanonicalStore, ConversationStore, ProjectionStore, SqliteConversationStore};
use rustx_types::runtime::identity::{ConversationId, MessageId};
use std::collections::BTreeSet;
use std::path::Path;
use std::sync::Arc;
use std::time::{Duration, Instant};
use tokio_util::sync::CancellationToken;

fn cpu() -> i64 {
    let t = rustix::time::clock_gettime(rustix::time::ClockId::ProcessCPUTime);
    t.tv_sec * 1_000_000_000 + t.tv_nsec
}

fn memory() -> [u64; 2] {
    let status = std::fs::read_to_string("/proc/self/status").unwrap();
    ["VmRSS:", "VmHWM:"].map(|label| {
        status
            .lines()
            .find_map(|line| line.strip_prefix(label))
            .unwrap()
            .split_whitespace()
            .next()
            .unwrap()
            .parse()
            .unwrap()
    })
}

trait Measured: Sized {
    fn reopen(&self, path: &Path) -> Self;
    fn capture(&self);
    fn finish(&self) -> MeasuredStatements;
}

impl Measured for SqliteConversationStore {
    fn reopen(&self, path: &Path) -> Self {
        Self::open_existing(self.conversation_id().clone(), path).unwrap()
    }
    fn capture(&self) {
        self.begin_query_work();
    }
    fn finish(&self) -> MeasuredStatements {
        self.finish_query_work()
    }
}

impl Measured for SearchIndexStore {
    fn reopen(&self, path: &Path) -> Self {
        Self::open_readonly(path).unwrap()
    }
    fn capture(&self) {
        query_work::capture(&self.lock_conn().unwrap());
    }
    fn finish(&self) -> MeasuredStatements {
        query_work::finish(&self.lock_conn().unwrap())
            .into_iter()
            .map(|(sql, w)| (sql, (w.calls, w.rows, w.total_steps)))
            .collect()
    }
}

struct Case<'a, S> {
    count: usize,
    mode: &'a str,
    store: &'a S,
    reopen: Option<&'a Path>,
}

impl<S: Measured> Case<'_, S> {
    fn open(&self) -> Option<S> {
        self.reopen.map(|path| self.store.reopen(path))
    }
    fn run<T: PartialEq>(&self, operation: &str, work: impl Fn(&S) -> T) -> T {
        let reference = work(self.store);
        let mut times = Vec::new();
        for _ in 0..5 {
            let start = Instant::now();
            let process = cpu();
            let fresh = self.open();
            let result = work(fresh.as_ref().unwrap_or(self.store));
            let elapsed = [
                cpu() - process,
                i64::try_from(start.elapsed().as_nanos()).unwrap(),
            ];
            assert!(reference == result, "{operation}");
            times.push(elapsed);
        }
        let fresh = self.open();
        let store = fresh.as_ref().unwrap_or(self.store);
        let rss = memory();
        store.capture();
        let traced = work(store);
        let steps = store.finish();
        let phases = query_work::finish_phases();
        assert!(reference == traced, "{operation} trace");
        println!(
            "history {}",
            serde_json::json!({
                "count":self.count,"mode":self.mode,"op":operation,
                "ns":times,"rss_kib":rss,"queries":steps.values().map(|w|w.0).sum::<usize>(),
                "rows":steps.values().map(|w|w.1).sum::<usize>(),
                "steps":steps.values().map(|w|w.2).sum::<i64>(),
                "prepares":phases.values().map(|w|w.prepares).sum::<usize>()
            })
        );
        reference
    }
}

fn id(n: usize) -> String {
    format!("history-{n:06}")
}

fn corpus(store: &SqliteConversationStore, count: usize) {
    for start in (0..count).step_by(512) {
        let messages = (start..count.min(start + 512))
            .map(|n| {
                let text = match n {
                    0 => "Current work still mentions axiomledger718.".to_owned(),
                    41 => "Previous error exact tag axiomledger718. 修复编译器记录".to_owned(),
                    100 => "字段内容".repeat(8000),
                    n if n % 13 == 0 => "Compilation error: missing field. 常见错误".to_owned(),
                    _ => format!("Log record number {n}, common compiler diagnostic."),
                };
                user_message(&id(n), &text)
            })
            .collect::<Vec<_>>();
        store.append_canonical_batch(&messages).unwrap();
    }
}

fn reads(case: &Case<'_, SqliteConversationStore>) {
    let n = case.count;
    let scope = case.run("scope", |store| store.capture_history_scope().unwrap());
    let ids = [41, 42, n - 1].map(|i| MessageId::new(id(i)));
    let ordinals = case.run("ordinals", |store| {
        store.resolve_history_ordinals(&scope, &ids).unwrap()
    });
    assert_eq!(ordinals[&ids[0]], 42);
    assert_eq!(ordinals[&ids[2]], u64::try_from(n).unwrap());
    let items = case.run("items", |store| {
        store.read_history_items(&scope, &ids, 0).unwrap()
    });
    assert_eq!(
        items
            .iter()
            .map(|item| item.message_id.clone())
            .collect::<Vec<_>>(),
        ids
    );
    assert_eq!(items[0].active, !scope.is_compacted());
    assert!(items[2].active);
    let around = case.run("neighbors", |store| {
        store.read_history_items(&scope, &ids[..2], 3).unwrap()
    });
    assert_eq!(
        around.iter().map(|r| r.message_ordinal).collect::<Vec<_>>(),
        (39..=46).collect::<Vec<_>>()
    );
    let page = case.run("range", |store| {
        store
            .read_history_range(&scope, None, None, Some(96), 12)
            .unwrap()
    });
    assert!(page.has_more && page.records.len() == 12);
    assert_eq!(page.records[4].message_id, MessageId::new(id(100)));
    let tail = case.run("tail", |store| store.read_history_tail(&scope, 8).unwrap());
    if scope.is_compacted() {
        assert_eq!(
            tail.records
                .iter()
                .map(|row| row.message_id.clone())
                .collect::<Vec<_>>(),
            (n - 16..n - 8)
                .map(|k| MessageId::new(id(k)))
                .collect::<Vec<_>>()
        );
    } else {
        assert_eq!(tail.records, []);
    }
}

fn branch_fixture(
    mut parent: SqliteConversationStore,
    path: &Path,
) -> (SqliteConversationStore, ConversationId) {
    let sibling_id = ConversationId::generate();
    for depth in 0..5 {
        let cut = parent
            .read_lineage_cut(parent.load_head().unwrap().revision)
            .unwrap();
        let child_id = ConversationId::generate();
        let through = u64::try_from(cut.whole_prefix(cut.canonical.len())).unwrap();
        SqliteConversationStore::create_fork(path, &child_id, &cut, through).unwrap();
        if depth == 0 {
            let sibling = sibling_id.clone();
            SqliteConversationStore::create_fork(path, &sibling, &cut, through).unwrap();
            let sibling = SqliteConversationStore::open(sibling, path).unwrap();
            sibling
                .append_canonical(&user_message(
                    "sibling-only",
                    "axiomledger718. sibling detail",
                ))
                .unwrap();
        }
        parent
            .append_canonical(&user_message(
                &format!("later-{depth}"),
                "outside the selected branch",
            ))
            .unwrap();
        parent = SqliteConversationStore::open(child_id, path).unwrap();
        parent
            .append_canonical(&user_message(
                &format!("local-{depth}"),
                "active in this branch",
            ))
            .unwrap();
    }
    (parent, sibling_id)
}

#[tokio::test]
#[ignore = "manual storage comparison"]
async fn measure_history_reads() {
    let n = std::env::var("RUSTX_MEASURE_MESSAGES")
        .unwrap()
        .parse::<usize>()
        .unwrap();
    assert!(matches!(n, 1_000 | 10_000 | 100_000));
    {
        let directory = tempfile::tempdir().unwrap();
        let controller = SessionController::open(directory.path()).unwrap();
        let session = controller
            .create_session(settings(directory.path()))
            .await
            .unwrap()
            .session;
        let path = controller.catalog.lock().await.database_path(&session.id);
        let root = SqliteConversationStore::open(session.active_conversation_id, &path).unwrap();
        corpus(&root, n);
        reads(&Case {
            count: n,
            mode: "plain",
            store: &root,
            reopen: None,
        });
        commit_non_contiguous_checkpoint(
            &root,
            "partial",
            1,
            1..n - 8,
            "retired compilation notes",
        );
        reads(&Case {
            count: n,
            mode: "compacted",
            store: &root,
            reopen: None,
        });
        let (parent, sibling_id) = branch_fixture(root, &path);
        let branch = Case {
            count: n,
            mode: "fork",
            store: &parent,
            reopen: None,
        };
        reads(&branch);
        let scope = parent.capture_history_scope().unwrap();
        assert_eq!(scope.segments.len(), 6);
        assert!(
            parent
                .resolve_history_ordinals(
                    &scope,
                    &[MessageId::new("later-0"), MessageId::new("sibling-only")]
                )
                .unwrap()
                .is_empty()
        );
        reads(&Case {
            mode: "reopen",
            reopen: Some(&path),
            ..branch
        });
        let writer = rusqlite::Connection::open(&path).unwrap();
        writer.execute_batch("BEGIN IMMEDIATE").unwrap();
        reads(&Case {
            mode: "writer",
            ..branch
        });
        writer.execute_batch("ROLLBACK").unwrap();
        assert_eq!(parent.capture_history_scope().unwrap(), scope);
        let index = controller.search_index();
        let search_scope = ConversationSearchScope {
            session_id: session.id,
            before_ordinal: Some(scope.readable_end_ordinal + 1),
            retirement_filter: RetirementFilter::RetiredOnly,
            roles: None,
            include_tools: true,
            since_ms: None,
            until_ms: None,
            exclude_message_ids: vec![MessageId::new("local-4")],
            history: scope,
        };
        let live = controller.catalog.lock().await.live_index_handle();
        let runtime = controller.catalog.lock().await.runtime_root().to_owned();
        let fresh_backend = || {
            let fresh = ConversationSearchIndex::new(&runtime, Arc::clone(&live));
            SessionSearchBackend::new(Arc::new(fresh), search_scope.session_id.clone())
        };
        search(&index, &search_scope, n, fresh_backend, &sibling_id);
        writes(&parent, &writer, n);
    }
}

fn search(
    index: &Arc<ConversationSearchIndex>,
    scope: &ConversationSearchScope,
    count: usize,
    fresh_backend: impl Fn() -> SessionSearchBackend,
    sibling_id: &ConversationId,
) {
    let started = Instant::now();
    let ordinary = index
        .catch_up_lineage(
            &scope.session_id,
            &scope.history,
            CatchUpBudget {
                max_entries: 256,
                max_duration: Duration::from_millis(50),
                ..CatchUpBudget::default()
            },
        )
        .unwrap();
    let initial_ns = started.elapsed().as_nanos();
    assert!(ordinary.entries_scanned <= 256);
    assert!(matches!(
        ordinary.status,
        CatchUpStatus::BudgetExhausted | CatchUpStatus::TimedOut
    ));
    let backend = SessionSearchBackend::new(Arc::clone(index), scope.session_id.clone());
    let input = "Earlier, what was the axiomledger718 error? 修复编译器记录";
    let active = BTreeSet::from([MessageId::new(id(0))]);
    let cancel = CancellationSignal::new();
    let evaluate = |input: &str, handle: &SessionSearchBackend| {
        recall::evaluate_precheck(
            input,
            &scope.history,
            &scope.exclude_message_ids,
            &active,
            handle,
            SourceExposure::Direct,
            Duration::from_millis(PRECHECK_BUDGET_MS),
            &cancel,
        )
    };
    let incomplete = evaluate(input, &backend);
    assert_eq!(incomplete.pointers, []);
    finish_indexing(index, scope, sibling_id, &ordinary, initial_ns, count);
    let path = index.index_path();
    let store = SearchIndexStore::open_readonly(path).unwrap();
    precheck_stages(count, path, &store, input, scope, &active);
    let writer = rusqlite::Connection::open(path).unwrap();
    for mode in ["warm", "reopen", "writer"] {
        if mode == "writer" {
            writer.execute_batch("BEGIN IMMEDIATE").unwrap();
        }
        let case = Case {
            count,
            mode,
            store: &store,
            reopen: (mode == "reopen").then_some(path),
        };
        query_index(&case, scope);
        for (probe, text) in [
            ("rare", input),
            ("common", "Earlier, what about the compiler diagnostic?"),
            ("absent", "Previous uncommittedZ91?"),
        ] {
            for sample in -1..5 {
                let fresh = (mode == "reopen").then(&fresh_backend);
                let wall = Instant::now();
                let process = cpu();
                let result = evaluate(text, fresh.as_ref().unwrap_or(&backend));
                let cpu_ns = cpu() - process;
                let wall_ns = wall.elapsed().as_nanos();
                if result.skipped_reason != Some(recall::PrecheckSkipReason::LookupFailed) {
                    if probe == "rare" {
                        assert_eq!(result.pointers.len(), 1, "{result:?}");
                        assert_eq!(result.pointers[0].message_id, MessageId::new(id(41)));
                    } else {
                        assert!(result.pointers.is_empty(), "{result:?}");
                    }
                }
                println!(
                    "recall {}",
                    serde_json::json!({"count":count,"mode":mode,"probe":probe,"sample":sample,"cpu_ns":cpu_ns,"wall_ns":wall_ns,"skip":result.skipped_reason.map(|v|format!("{v:?}")),"query":result.queried_index,"hits":result.pointers.len(),"bytes":result.rendered.as_ref().map_or(0,String::len)})
                );
            }
        }
        if mode == "writer" {
            writer.execute_batch("ROLLBACK").unwrap();
        }
    }
}

fn finish_indexing(
    index: &ConversationSearchIndex,
    scope: &ConversationSearchScope,
    sibling_id: &ConversationId,
    ordinary: &CatchUpOutcome,
    initial_ns: u128,
    count: usize,
) {
    let mut documents = ordinary.documents_inserted;
    let sibling = index
        .catch_up_conversation(
            &scope.session_id,
            sibling_id,
            CatchUpBudget {
                max_duration: Duration::from_secs(30),
                ..CatchUpBudget::default()
            },
        )
        .unwrap();
    assert!(
        sibling.is_complete() && sibling.documents_inserted == 1,
        "{sibling:?}"
    );
    let start = Instant::now();
    loop {
        let result = index
            .catch_up_lineage(
                &scope.session_id,
                &scope.history,
                CatchUpBudget {
                    max_entries: 8192,
                    max_bytes: 32 * 1024 * 1024,
                    max_duration: Duration::from_secs(30),
                },
            )
            .unwrap();
        documents += result.documents_inserted;
        if result.is_complete() {
            break;
        }
        assert!(result.entries_scanned > 0, "{result:?}");
    }
    println!(
        "index {}",
        serde_json::json!({"count":count,"docs":documents,"setup_ns":start.elapsed().as_nanos(),"initial_ns":initial_ns,"initial_entries":ordinary.entries_scanned,"initial_coverage":format!("{:?}",ordinary.status)})
    );
}

fn precheck_stages(
    count: usize,
    path: &Path,
    store: &SearchIndexStore,
    input: &str,
    scope: &ConversationSearchScope,
    active: &BTreeSet<MessageId>,
) {
    let terms: Vec<_> = recall::extract_precheck_query(input)
        .terms
        .into_iter()
        .map(|term| term.text)
        .collect();
    let lookup = store
        .precheck_terms(
            scope,
            &terms,
            RARE_MAX_MESSAGES,
            &CancellationToken::new(),
            None,
        )
        .unwrap();
    for sample in -1..5 {
        let start = Instant::now();
        let reader = SearchIndexStore::open_readonly(path).unwrap();
        let open_ns = start.elapsed().as_nanos();
        let (found, [extract_ns, rank_ns, render_ns]) = recall::measure_precheck_stages(
            input,
            &lookup,
            &scope.history,
            &scope.exclude_message_ids,
            active,
        );
        assert_eq!(found, MessageId::new(id(41)));
        drop(reader);
        println!(
            "stages {}",
            serde_json::json!({
                "count":count,"sample":sample,"open_ns":open_ns,"extract_ns":extract_ns,"rank_ns":rank_ns,"render_ns":render_ns
            })
        );
    }
}

fn query_index(case: &Case<'_, SearchIndexStore>, scope: &ConversationSearchScope) {
    let request = |query: &str, policy| SearchQueryRequest {
        query: query.to_owned(),
        policy,
        ranking: RankingMode::StrictBm25,
        scope: SearchScope::Conversation(Box::new(scope.clone())),
        offset: 0,
        limit: 20,
        include_month_buckets: false,
        expected_revision: None,
    };
    let strict = request("axiomledger718", QueryPolicy::Strict);
    let hit = case.run("strict", |store| store.search(&strict).unwrap());
    assert_eq!(hit.total_unique_messages, 1);
    assert_eq!(hit.hits[0].message_id, MessageId::new(id(41)));
    let relaxed = request("axiomledger718 impossible77", QueryPolicy::Relaxed);
    let retry = case.run("relaxed", |store| store.search(&relaxed).unwrap());
    assert!(retry.relaxed_applied);
    assert_eq!(retry.hits[0].message_id, hit.hits[0].message_id);
    let frequent = request("missing field", QueryPolicy::Strict);
    let first = case.run("frequent", |store| store.search(&frequent).unwrap());
    assert!(first.has_more);
    let next = SearchQueryRequest {
        expected_revision: Some(first.revision),
        offset: first.hits.len(),
        ..frequent
    };
    let second = case.run("continuation", |store| store.search(&next).unwrap());
    assert_eq!(first.total_unique_messages, second.total_unique_messages);
    assert!(
        !second
            .hits
            .iter()
            .any(|h| first.hits.iter().any(|a| a.message_id == h.message_id))
    );
    let cancel = CancellationToken::new();
    for (operation, word) in [
        ("df", "diagnostic"),
        ("candidate", "axiomledger718"),
        ("cjk", "修复编译器记录"),
    ] {
        let terms = [word.to_owned()];
        let result = case.run(operation, |store| {
            store
                .precheck_terms(scope, &terms, RARE_MAX_MESSAGES, &cancel, None)
                .unwrap()
        });
        assert!(result.any_indexed);
        if operation == "df" {
            assert_eq!(result.terms[word], PrecheckTermMatch::TooFrequent);
        } else {
            assert!(
                matches!(&result.terms[word],PrecheckTermMatch::Matches{message_count:1,candidates} if candidates[0].message_id == hit.hits[0].message_id)
            );
        }
    }
}

fn timestamp() -> u128 {
    std::time::UNIX_EPOCH.elapsed().unwrap().as_nanos()
}

fn last_records(db: &rusqlite::Connection) -> (i64, i64) {
    db.query_row(
        "SELECT coalesce(max(id), 0), (SELECT coalesce(max(id), 0) FROM documents) FROM entries",
        [],
        |r| Ok((r.get(0)?, r.get(1)?)),
    )
    .unwrap()
}

fn write_bytes(db: &rusqlite::Connection, start: (i64, i64), requests: usize) -> serde_json::Value {
    #[derive(serde::Deserialize)]
    struct Frozen<'a> {
        #[serde(borrow)]
        snapshot: &'a serde_json::value::RawValue,
        #[serde(borrow)]
        input: &'a serde_json::value::RawValue,
        manifest_digest: &'a str,
        input_digest: &'a str,
    }

    let (messages, entries, record_bytes): (usize,usize,usize) = db.query_row(
        "SELECT count(message_ordinal), count(*), sum(octet_length(record)) FROM entries WHERE id > ?1",
        [start.0], |r| Ok((r.get(0)?,r.get(1)?,r.get(2)?))
    ).unwrap();
    assert!(messages > 0 && entries > messages);
    let mut sizes = [0_usize; 4];
    let mut statement = db.prepare(
        "SELECT content FROM document_revisions WHERE document_id > ?1 AND kind = 'request' AND seq = 1"
    ).unwrap();
    let mut rows = statement.query([start.1]).unwrap();
    let mut seen = 0;
    while let Some(row) = rows.next().unwrap() {
        let text = row.get_ref(0).unwrap().as_str().unwrap();
        let doc: Frozen<'_> = serde_json::from_str(text).unwrap();
        assert_eq!(
            (doc.manifest_digest.len(), doc.input_digest.len()),
            (64, 64)
        );
        let selected = doc.input.get().len();
        let metadata = doc.snapshot.get().len();
        sizes[0] += text.len();
        sizes[1] += selected;
        sizes[2] += metadata;
        sizes[3] +=
            selected + b"rustx-frozen-request\0".len() + 8 + metadata + doc.input_digest.len();
        seen += 1;
    }
    assert_eq!(seen, requests);
    serde_json::json!({"entries":entries,"messages":messages,"record_bytes":record_bytes,"frozen_requests":seen,
        "document_bytes":sizes[0],"input_bytes":sizes[1],"metadata_bytes":sizes[2],"digest_input_bytes":sizes[3]})
}

fn writes(store: &SqliteConversationStore, db: &rusqlite::Connection, count: usize) {
    for tool in [false, true] {
        let phase = if tool { "tool" } else { "text" };
        for sample in -1..=5_i32 {
            let ordinal = usize::try_from(sample + 1).unwrap() + 1000 * usize::from(tool);
            let start = (sample == 5).then(|| last_records(db));
            if start.is_some() {
                store.capture();
            }
            let begin_ns = timestamp();
            let wall = Instant::now();
            let process = cpu();
            append_completed_turns(store, ordinal, 1, tool);
            let cpu_ns = cpu() - process;
            let wall_ns = wall.elapsed().as_nanos();
            let end_ns = timestamp();
            if let Some(start) = start {
                let trace = store.finish();
                let bytes = write_bytes(db, start, 1 + usize::from(tool));
                let phases = query_work::finish_phases();
                let count_sql = |prefix: &str| {
                    trace
                        .iter()
                        .filter(|(sql, _)| {
                            sql.trim_start().to_ascii_uppercase().starts_with(prefix)
                        })
                        .map(|(_, w)| w.0)
                        .sum::<usize>()
                };
                let mut by_phase = std::collections::BTreeMap::<_, [i64; 4]>::new();
                for ((label, _), w) in phases {
                    let total = by_phase.entry(label).or_default();
                    total[0] += i64::try_from(w.calls).unwrap();
                    total[1] += i64::try_from(w.prepares).unwrap();
                    total[2] += i64::try_from(w.rows).unwrap();
                    total[3] += w.steps;
                }
                println!(
                    "write_sql {}",
                    serde_json::json!({"count":count,"kind":phase,"commits":count_sql("COMMIT"),"begins":count_sql("BEGIN"),"phases":by_phase,"sizes":bytes,"begin_ns":begin_ns,"end_ns":end_ns})
                );
            } else {
                println!(
                    "write {}",
                    serde_json::json!({"count":count,"kind":phase,"sample":sample,"wall_ns":wall_ns,"cpu_ns":cpu_ns})
                );
            }
        }
    }
}

fn compare_ranked_plans(
    db: &rusqlite::Connection,
    filter: &ConversationSearchScope,
    expression: &str,
    postings: u64,
    role: &str,
    hits: u64,
) {
    use super::{
        DocumentScan, PlannedMatch, build_conversation_scope_sql, count_distinct_messages,
        fetch_page_hits, plan_match,
    };

    fn measure<T: PartialEq>(run: impl Fn() -> T) -> (T, String) {
        let reference = run();
        let mut samples = [0; 5];
        for sample in &mut samples {
            let start = Instant::now();
            let result = run();
            *sample = start.elapsed().as_micros();
            assert!(result == reference);
        }
        samples.sort_unstable();
        (
            reference,
            format!(
                "{}/{}/{}/{}",
                samples[2], samples[4], samples[0], samples[4]
            ),
        )
    }

    let visible = filter.history.readable_end_ordinal;
    let scope = build_conversation_scope_sql(filter).unwrap().unwrap();
    let costs = |documents| {
        let query = PlannedMatch {
            expression,
            documents,
        };
        let (total, count) = measure(|| count_distinct_messages(db, query, &scope).unwrap());
        assert_eq!(total, hits);
        let (rows, page) = measure(|| {
            fetch_page_hits(db, query, &scope, RankingMode::StrictBm25, None, 0, 20).unwrap()
        });
        assert_eq!(rows.len() as u64, hits.min(20));
        (rows, count, page)
    };
    let (base, ordinal_count, ordinal_page) = costs(DocumentScan::Ordinal);
    let (ranked, fts_count, fts_page) = costs(DocumentScan::Postings);
    assert_eq!(base, ranked);
    let name = |plan: PlannedMatch<'_>| {
        if plan.documents == DocumentScan::Ordinal {
            "ordinal"
        } else {
            "fts"
        }
    };
    let ((count_plan, page_plan), probe) = measure(|| {
        let plan = plan_match(db, &scope, expression).unwrap().unwrap();
        (name(plan), name(plan.for_ranked_page(hits)))
    });
    println!(
        "{postings}\t{visible}\t{role}\t{hits}\t{ordinal_count}\t{fts_count}\t{ordinal_page}\t{fts_page}\t{probe}\t{count_plan}\t{page_plan}"
    );
}

#[test]
#[ignore = "manual ranked query plan comparison"]
fn measure_ranked_query_plans() {
    println!(
        "postings\tvisible\tfilter\thits\tordinal_count_us\tfts_count_us\tordinal_page_us\tfts_page_us\tprobe_us\tcount_plan\tpage_plan"
    );
    measure_ranked_filters();
    measure_small_ranked_pages();
}

fn measure_ranked_filters() {
    use super::super::tests::uncompacted_scope;
    use super::SearchMessageRole;

    let db = rusqlite::Connection::open_in_memory().unwrap();
    db.execute_batch(super::SCHEMA_SQL).unwrap();
    let target = uncompacted_scope("s", "c", 2048, 2048);
    let other = uncompacted_scope("other", "other", 0, 0);
    let mut existing = 0;
    let expression = "\"common\"";
    for postings in [2048, 3048, 12_048, 102_048] {
        db.execute(
            "WITH RECURSIVE n(x) AS (VALUES (?1) UNION ALL SELECT x+1 FROM n WHERE x<?2)
             INSERT INTO documents(session_id,source_conversation_id,entry_id,message_ordinal,
                message_id,anchor_message_id,committed_at_ms,role,part_kind,part_index,indexed_text)
             SELECT CASE WHEN x<=2048 THEN ?3 ELSE ?5 END, CASE WHEN x<=2048 THEN ?4 ELSE ?6 END,
                    x,x,'m'||x,'m',100,CASE WHEN x=1 THEN 'assistant' ELSE 'user' END,'text',0,'common' FROM n",
            rusqlite::params![
                existing + 1, postings,
                target.session_id.as_str(), target.history.conversation_id.as_str(),
                other.session_id.as_str(), other.history.conversation_id.as_str(),
            ],
        ).unwrap();
        existing = postings;
        for visible in [5, 12, 16, 32, 64, 128, 256, 512, 1024, 2048] {
            for role in ["all", "assistant"] {
                let mut filter = uncompacted_scope("s", "c", visible, visible);
                let hits = if role == "assistant" {
                    filter.roles = Some(vec![SearchMessageRole::Assistant]);
                    1
                } else {
                    visible
                };
                compare_ranked_plans(&db, &filter, expression, postings, role, hits);
            }
        }
    }
}

fn measure_small_ranked_pages() {
    use super::super::tests::uncompacted_scope;
    let target = uncompacted_scope("s", "c", 4096, 4096);
    let other = uncompacted_scope("other", "other", 0, 0);
    for total in [16_384_u64, 65_536] {
        for parts in [1, 3] {
            let db = rusqlite::Connection::open_in_memory().unwrap();
            db.execute_batch(super::SCHEMA_SQL).unwrap();
            for part in 0..parts {
                db.execute(
                    "WITH RECURSIVE n(x) AS (VALUES (1) UNION ALL SELECT x+1 FROM n WHERE x<?1)
                     INSERT INTO documents(session_id,source_conversation_id,entry_id,message_ordinal,
                        message_id,anchor_message_id,committed_at_ms,role,part_kind,part_index,indexed_text)
                     SELECT CASE WHEN x<=4096 THEN ?3 ELSE ?5 END, CASE WHEN x<=4096 THEN ?4 ELSE ?6 END,
                            x,x,'m'||x,'m'||x,x,CASE WHEN x%3=0 THEN 'assistant' ELSE 'user' END,'text',?2,
                            'inspect history commit and confirm behavior on revision '||x||' and persist the durable state. '||
                            CASE WHEN x%5=0 THEN 'atomic commit with retry' ELSE 'write after merge' END
                     FROM n",
                    rusqlite::params![
                        total, part,
                        target.session_id.as_str(), target.history.conversation_id.as_str(),
                        other.session_id.as_str(), other.history.conversation_id.as_str(),
                    ],
                ).unwrap();
            }
            let scenarios: &[(&str, u64, &str)] = if parts == 1 {
                &[
                    ("single", 1, r#""confirm""#),
                    ("sparse", 5, r#""confirm" AND "atomic""#),
                    ("conjunction", 1, r#""confirm" AND "persist""#),
                    ("disjunction", 1, r#""atomic" OR "confirm""#),
                ]
            } else {
                &[("fragments", 1, r#""confirm""#)]
            };
            for &(label, stride, expression) in scenarios {
                let postings = db
                    .query_row(
                        "SELECT count(*) FROM documents_fts WHERE documents_fts MATCH ?1",
                        [expression],
                        |row| row.get::<_, u64>(0),
                    )
                    .unwrap();
                assert_eq!(postings, total / stride * parts);
                for hits in [1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 12, 16] {
                    let visible = hits * stride;
                    let filter = uncompacted_scope("s", "c", visible, visible);
                    compare_ranked_plans(&db, &filter, expression, postings, label, hits);
                }
            }
        }
    }
}
