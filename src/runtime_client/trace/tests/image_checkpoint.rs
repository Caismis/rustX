use super::*;
use crate::message::content::ImageReference;
use crate::model::images::{FrozenImage, ResolvedImages};
use crate::runtime_client::host::RuntimeClientHost;
use std::sync::Arc;
use std::time::Instant;

fn page_image(mut seed: u32, edge: u32) -> FrozenImage {
    let pixels = (0..edge * edge)
        .map(|_| {
            seed ^= seed << 13;
            seed ^= seed >> 17;
            seed ^= seed << 5;
            seed.to_le_bytes()[0]
        })
        .collect::<Vec<_>>();
    let mut bytes = Vec::new();
    png::Encoder::new(&mut bytes, edge, edge)
        .write_header()
        .unwrap()
        .write_image_data(&pixels)
        .unwrap();
    FrozenImage::new(bytes).unwrap()
}

#[test]
fn image_retries_reopen_and_checkpoint() {
    exercise(3, 4, 96);
}

#[test]
#[ignore = "disk-backed image-heavy checkpoint benchmark"]
fn image_checkpoint_benchmark() {
    exercise(111, 50, 435);
}

#[test]
#[ignore = "disk-backed long image history benchmark"]
fn image_checkpoint_long_history() {
    exercise(500, 50, 435);
}

fn exercise(requests: u32, count: u32, edge: u32) {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("conversation.sqlite");
    let id = ConversationId::new("conv_b05f9cb7-dcec-7fa1-8fa9-2047ae76d95f");
    let store = SqliteConversationStore::open(id.clone(), &path).unwrap();
    let images: ResolvedImages = (1..=count)
        .map(|i| {
            (
                ArtifactId::new(format!("art_00000000-0000-7000-8000-{i:012}")),
                page_image(i, edge),
            )
        })
        .collect();
    let content = images
        .keys()
        .map(|id| {
            UserContentBlock::Image(ImageReference {
                artifact_id: id.clone(),
                alt: None,
            })
        })
        .collect();
    store
        .initialize(&[MessageBlock::User(UserMessageBlock {
            id: MessageId::new("pages"),
            content,
            source: UserSource::Human,
            kind: InboundKind::Message,
            timestamp: None,
        })])
        .unwrap();
    start(&store);
    let identity = |retry_number| RequestIdentity {
        attempt_id: AttemptId::new("attempt-a"),
        turn: TurnId::new("1"),
        retry_number,
    };
    for retry in 0..requests {
        let request = commit_with_images(
            &store,
            prepared_request(&store, retry, None, identity(retry)),
            &[],
            |id| images[id].clone(),
        );
        if retry + 1 == requests {
            completion(&store, &request, None, None, 3 + i64::from(retry) * 2);
        } else {
            failure(&store, &request, ModelErrorKind::ContextWindowExceeded);
        }
    }
    let end = 2 + i64::from(requests) * 2;
    append(&store, E::TurnCompleted, end);
    append(
        &store,
        E::AttemptCompleted {
            attempt_id: AttemptId::new("attempt-a"),
            finish_reason: ModelFinishReason::Stop,
        },
        end + 1,
    );
    drop(store);
    verify_storage(&path, requests, &images);
    let reopen = Instant::now();
    let store = Arc::new(SqliteConversationStore::open(id, &path).unwrap());
    take_page_read_work();
    let host = RuntimeClientHost::new_durable(store.clone(), None).unwrap();
    let ready = reopen.elapsed();
    let mut times = Vec::new();
    for _ in 0..20 {
        let start = Instant::now();
        let checkpoint = host.checkpoint().unwrap();
        times.push(start.elapsed().as_micros());
        assert_eq!(
            checkpoint.read_cut.through,
            store.presentation_frontier().unwrap()
        );
    }
    assert_eq!(take_page_read_work(), 0);
    times.sort_unstable();
    eprintln!(
        "reopen={ready:?} checkpoint_us={times:?} p95_us={}",
        times[18]
    );
    for retry in [0, requests - 1] {
        let mut request = store
            .reconstruct_model_request(&identity(retry).request_id())
            .unwrap();
        assert_eq!(request.images, images);
        let fingerprint = request.semantic_input_fingerprint();
        let first = images.first_key_value().unwrap().0.clone();
        request.images.insert(first, page_image(count + 1, edge));
        assert_ne!(request.semantic_input_fingerprint(), fingerprint);
    }
}

fn verify_storage(path: &std::path::Path, requests: u32, images: &ResolvedImages) {
    let db = rusqlite::Connection::open(path).unwrap();
    let (rows, bytes): (u32, u64) = db
        .query_row(
            "SELECT count(*), sum(length(content)) FROM document_revisions WHERE kind='request'",
            [],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )
        .unwrap();
    assert_eq!(rows, requests);
    let png_bytes = images
        .values()
        .map(|image| image.as_bytes().len())
        .sum::<usize>();
    eprintln!(
        "requests={rows} png_bytes={png_bytes} request_bytes={bytes} db_bytes={}",
        path.metadata().unwrap().len()
    );
    let stored: (usize, usize) = db
        .query_row(
            "SELECT count(*), sum(length(png)) FROM request_images",
            [],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )
        .unwrap();
    assert_eq!(stored, (images.len(), png_bytes));
    assert!(
        bytes < u64::from(requests) * png_bytes as u64,
        "request metadata contains image payloads"
    );
}
