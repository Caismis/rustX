use super::*;
use rustx::context::operation::CompactionOperationPhase as Phase;
use rustx::durable::{RequestStore, sqlite::query_work};
use rustx::model::projected::FrozenModelInput;

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
#[ignore = "manual comparison of automatic compaction and request recovery"]
async fn measure_million_token_window() {
    let Some(emulator) = ProviderEmulator::start("million_token_window").await else {
        return;
    };
    let count = 1024;
    let history = (0..count)
        .map(|i| {
            super::multi_source_summary::user(
                i,
                format!("long-history-{i:04} {}", "x".repeat(3_180)),
            )
        })
        .collect();
    let setup = Setup {
        auxiliary: Some(format!("emulator/{SUMMARY_MODEL}")),
        context_window: 1_000_000,
        initial_history: history,
        ..Setup::new(&format!("emulator/{CHAT_MODEL}"))
    };
    let root = tempfile::tempdir().unwrap();
    let mut driver =
        Driver::start_in(tempfile::tempdir_in(&root).unwrap(), &emulator, &setup).await;
    let database = driver.access.database_path.clone();
    let id = driver.access.node.conversation_id.clone();
    let db = rusqlite::Connection::open_with_flags(
        &database,
        rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY,
    )
    .unwrap();
    for (i, prompt) in [TURN_ONE, TURN_TWO, "Verify the compacted context."]
        .into_iter()
        .enumerate()
    {
        let timing = query_work::RequestWork::begin(&db);
        driver.submit(prompt);
        let (_, outcome) = driver.settle().await;
        assert!(
            matches!(outcome, RuntimeClientOutcome::Completed { .. }),
            "{outcome:?}"
        );
        if i == 1 {
            super::asynchronous_compaction::next_status(&driver, Phase::Committed, None).await;
        }
        let work = timing.finish(&db);
        let ct = driver.store.projection_head().unwrap().is_some();
        println!(
            "million {}",
            serde_json::json!({"turn":i,"compactions":ct,"work":work})
        );
        assert_eq!(ct, i > 0);
    }
    drop(db);
    let requests = emulator.requests().await;
    assert_eq!(requests.len(), 4);
    let bodies: Vec<_> = requests.iter().map(body_text).collect();
    for body in &bodies[..3] {
        let mut parts = body.split("long-history-").skip(1);
        for i in 0..count {
            assert!(parts.next().unwrap().starts_with(&format!("{i:04} ")));
        }
        assert!(parts.next().is_none());
    }
    let primary: Vec<_> = requests
        .iter()
        .zip(&bodies)
        .filter_map(|(request, body)| (request["model"] == CHAT_MODEL).then_some(body))
        .collect();
    assert_eq!(primary.len(), 3);
    assert!(!primary[2].contains("long-history-"));
    assert!(primary[1].contains(COMPACTION_MARKER));
    assert!(primary[2].contains(SUMMARY_TEXT));
    emulator.finish().await;
    await_history_len(&driver, 3).await;
    let snapshots = crate::common::request_snapshots(&driver.request_history());
    assert_eq!(snapshots.len(), 3);
    let mut primaries = Vec::new();
    for (i, s) in snapshots.iter().enumerate() {
        let original = s
            .input
            .iter()
            .filter(|item| matches!(item, FrozenModelInput::Original(_)))
            .count();
        let refs: Vec<_> = s
            .input
            .iter()
            .filter_map(|item| match item {
                FrozenModelInput::Derived(d) => Some((d.sources.len(), d.checkpoint_sources.len())),
                _ => None,
            })
            .collect();
        println!(
            "expanded {}",
            serde_json::json!({"turn":i,"originals":original,"refs":refs,"bytes":serde_json::to_vec(&s.input).unwrap().len(),"provider_bytes":primary[i].len()})
        );
        if i == 2 {
            assert_eq!(refs, [(0, 1)]);
            assert_eq!(original, 6);
        } else {
            assert_eq!(refs, []);
            assert_eq!(original, count + 3 + 2 * i);
        }
        primaries.push(driver.reconstruct_request(&s.identity).unwrap());
    }
    driver.shutdown().await.unwrap();
    driver.root.disable_cleanup(true);
    drop(driver);
    let store = SqliteConversationStore::open_existing(id, &database).unwrap();
    let start = std::time::Instant::now();
    let saved = store.read_request_snapshots(None, 4).unwrap().snapshots;
    let read_us = start.elapsed().as_micros();
    assert_eq!(saved, snapshots);
    let start = std::time::Instant::now();
    for (s, expected) in snapshots.iter().zip(primaries) {
        assert_eq!(
            store.reconstruct_model_request(&s.request_id).unwrap(),
            expected
        );
    }
    println!(
        "recovery {}",
        serde_json::json!({"read_us":read_us,"reconstruct_us":start.elapsed().as_micros()})
    );
}
