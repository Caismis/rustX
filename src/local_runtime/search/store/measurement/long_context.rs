use super::*;
use rustx_durable::RequestStore;
use rustx_types::model::projected::FrozenModelInput;

#[tokio::test]
#[ignore = "manual comparison of branch and checkpoint persistence"]
async fn measure_frozen_history() {
    let count = std::env::var("RUSTX_MEASURE_MESSAGES")
        .unwrap()
        .parse::<usize>()
        .unwrap();
    assert!(matches!(count, 1_000 | 10_000 | 100_000));
    let directory = tempfile::tempdir().unwrap();
    let controller = SessionController::open(directory.path()).unwrap();
    let session = controller
        .create_session(settings(directory.path()))
        .await
        .unwrap()
        .session;
    let path = controller.catalog.lock().await.database_path(&session.id);
    let db =
        rusqlite::Connection::open_with_flags(&path, rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY)
            .unwrap();
    let root =
        SqliteConversationStore::open(session.active_conversation_id.clone(), &path).unwrap();
    corpus(&root, count);
    commit_non_contiguous_checkpoint(
        &root,
        "partial",
        1,
        1..count - 8,
        "retired compilation notes",
    );
    let (fork, _) = branch_fixture(root, &path);
    write_sample("fork", &fork, &db, count);
    drop(fork);
    let root = SqliteConversationStore::open(session.active_conversation_id, &path).unwrap();
    write_sample("sparse", &root, &db, count);
}

fn write_sample(
    mode: &str,
    store: &SqliteConversationStore,
    db: &rusqlite::Connection,
    count: usize,
) {
    let started = Instant::now();
    let head = store.load_head().unwrap();
    let head_us = started.elapsed().as_micros();
    let started = Instant::now();
    let history = store.projected_history().unwrap();
    let projected_us = started.elapsed().as_micros();
    let mut sources = 0;
    let mut originals = 0;
    let mut derived = 0;
    for value in &history.input_manifest {
        match value {
            FrozenModelInput::Original(_) => originals += 1,
            FrozenModelInput::Derived(d) => {
                derived += 1;
                sources += d.sources.len();
            }
            FrozenModelInput::RequestOnly(_) => unreachable!(),
        }
    }
    let expected = if mode == "fork" {
        (count + 5, 0, 0)
    } else {
        (10, 1, count - 9)
    };
    assert_eq!((originals, derived, sources), expected);
    assert_eq!(head.active_message_ids.len(), originals);
    println!(
        "selection {}",
        serde_json::json!({"messages":count,"mode":mode,"activation":history.cut.activation.0,"originals":originals,"derived":derived,"sources":sources,"head_us":head_us,"projected_us":projected_us})
    );
    drop(head);
    drop(history);
    for tool in [false, true] {
        for sample in -1..=5_i32 {
            let ordinal = usize::try_from(sample + 1).unwrap() + 1000 * usize::from(tool);
            let work = query_work::RequestWork::begin(db);
            append_completed_turns(store, ordinal, 1, tool);
            let work = work.finish(db);
            println!(
                "persistence {}",
                serde_json::json!({"messages":count,"mode":mode,"tool":tool,"sample":sample,"work":work})
            );
        }
    }
    let cold = SqliteConversationStore::open_existing(
        store.conversation_id().clone(),
        Path::new(db.path().unwrap()),
    )
    .unwrap();
    let read = Instant::now();
    let first = cold
        .read_request_snapshots(None, 1)
        .unwrap()
        .snapshots
        .pop()
        .unwrap();
    let read_us = read.elapsed().as_micros();
    let input = first.input;
    let encoded = serde_json::to_vec(&input).unwrap().len();
    println!(
        "reopen {}",
        serde_json::json!({"messages":count,"mode":mode,"read_us":read_us,"bytes":encoded})
    );

    assert_eq!(input.len(), originals + derived + 1);
    assert_eq!(
        input
            .iter()
            .filter(|m| matches!(m, FrozenModelInput::Original(_)))
            .count(),
        originals + 1
    );
    assert_eq!(
        input
            .iter()
            .map(|m| match m {
                FrozenModelInput::Derived(body) => body.sources.len(),
                _ => 0,
            })
            .sum::<usize>(),
        sources
    );
}

#[test]
#[ignore = "manual breakdown of reference serialization and hashing"]
fn measure_reference_cost() {
    use sha2::{Digest, Sha256};

    fn measure(kind: &str, messages: usize, count: usize, value: &impl serde::Serialize) {
        for sample in -1..=5 {
            let start = Instant::now();
            let encoded = serde_json::to_vec(value).unwrap();
            let encode_us = start.elapsed().as_micros();
            let start = Instant::now();
            std::hint::black_box(Sha256::digest(&encoded));
            let hash_us = start.elapsed().as_micros();
            println!(
                "reference {}",
                serde_json::json!({
                    "messages": messages, "kind": kind, "count": count,
                    "sample": sample, "bytes": encoded.len(),
                    "encode_us": encode_us, "hash_us": hash_us,
                })
            );
        }
    }

    for count in [1_000, 10_000, 100_000] {
        let store = SqliteConversationStore::in_memory(ConversationId::generate()).unwrap();
        corpus(&store, count);
        let original = store.projected_history().unwrap().input_manifest;
        assert_eq!(original.len(), count);
        assert!(
            original
                .iter()
                .all(|item| matches!(item, FrozenModelInput::Original(_)))
        );
        measure("originals", count, count, &original);
        drop(original);
        commit_non_contiguous_checkpoint(
            &store,
            "partial",
            1,
            1..count - 8,
            "retired compilation notes",
        );
        let sparse = store.projected_history().unwrap().input_manifest;
        let FrozenModelInput::Derived(item) = &sparse[1] else {
            panic!("expected source-bearing projection")
        };
        assert_eq!(item.sources.len(), count - 9);
        measure("sources", count, item.sources.len(), &item.sources);
    }
}
