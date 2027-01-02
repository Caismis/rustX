use crate::scripted_suites::durable::prepare_numbered_turn;
use rustx_session::model::snapshot::RequestSnapshot;
use rustx_session::sqlite::test_support::*;
use rustx_session::sqlite::*;

use crate::scripted_suites::durable::request_tests::fragment::shape::assert_shape_oracle;
use crate::scripted_suites::durable::request_tests::fragment::shape::shape_oracle;
use chrono::Utc;
use rusqlite::params;
use rustx_identity::{ConversationId, ToolId};
use rustx_model::types::ModelRequest;
use rustx_session::StoreError;
use rustx_session::observation::RequestFieldSource;
use rustx_transcript::message::types::{MessageBlock, UserContentBlock};

pub(super) fn fragment_fixture() -> Session {
    let store = store();
    let mut messages = (0..12)
        .map(|index| {
            user_message(
                &format!("fragment-canonical-{index}"),
                &format!("original 水🙂 round {index}\n\"\\"),
            )
        })
        .collect::<Vec<_>>();
    let mut media = user_message("fragment-media", "original media owner");
    let MessageBlock::User(user) = &mut media else {
        unreachable!()
    };
    user.content.push(UserContentBlock::Image(
        rustx_transcript::message::content::ImageReference {
            artifact_id: rustx_identity::ArtifactId::new("fragment-image"),
            alt: Some("original exact image alt".into()),
        },
    ));
    messages.push(media);
    store.initialize(&messages).unwrap();
    store
}
fn fragment_images(
    snapshot: &mut RequestSnapshot,
    messages: &[rustx_model::input::ModelInputMessage],
) -> rustx_model::images::ResolvedImages {
    let mut images = rustx_model::images::ResolvedImages::new();
    for id in messages.iter().flat_map(rustx_model::images::image_ids) {
        snapshot
            .invocation
            .capabilities
            .input_modalities
            .insert(rustx_model::capabilities::Modality::Image);
        let mut bytes = Vec::new();
        png::Encoder::new(&mut bytes, 1, 1)
            .write_header()
            .unwrap()
            .write_image_data(&[0])
            .unwrap();
        images.insert(
            id.clone(),
            rustx_model::images::FrozenImage::new(bytes).unwrap(),
        );
    }
    images
}

pub(super) fn fragment_snapshot(store: &Session, turn: u32, retry: u32) -> RequestSnapshot {
    let mut snapshot = progress_request_snapshot(
        "fragment-owner",
        &turn.to_string(),
        retry,
        store.load_head().unwrap().revision,
        Vec::new(),
    );
    snapshot.invocation.model = format!("original-model-{turn}");
    let history = store.projected_history().unwrap();
    snapshot.history_cut = history.cut;
    let request = ModelRequest {
        prompt_fallback_authorization: rustx_model::types::PromptFallbackAuthorization::default(),
        response_schema: None,
        response_byte_limit: None,
        images: fragment_images(&mut snapshot, &history.messages.to_vec()),
        messages: history.messages,
        invocation: snapshot.invocation.clone(),
        tools: snapshot.tool_definitions.clone(),
        effective_system_prompt: snapshot.effective_system_prompt.clone(),
        continuation: snapshot.continuation.clone(),
        continuation_source: None,
    };
    snapshot
        .freeze_selected_input(store.conversation_id(), &request, &history.input_manifest)
        .unwrap();
    snapshot
}
pub(super) fn fragment_root_bytes(
    store: &Session,
    snapshot: &RequestSnapshot,
    sequence: u64,
) -> Vec<u8> {
    let mut bytes = Vec::new();
    let mut offset = 0;
    loop {
        let chunk = store
            .request_value_read(&snapshot.request_id, sequence, &[], offset, 65_536)
            .unwrap();
        assert_eq!(chunk.end_offset, offset + chunk.bytes.len() as u64);
        bytes.extend_from_slice(&chunk.bytes);
        if let Some(next) = chunk.next_offset {
            assert!(next > offset);
            offset = next;
        } else {
            return bytes;
        }
    }
}
pub(super) fn assert_fragment_oracle(store: &Session, snapshot: &RequestSnapshot, sequence: u64) {
    let input = store
        .reconstruct_model_request(&snapshot.request_id)
        .unwrap();
    let connection = store.lock().unwrap();
    let expected = observation_request::legacy_request_source_bytes(
        &connection,
        sequence,
        store.conversation_id(),
        &input.messages,
        snapshot,
    )
    .unwrap();
    let fields = observation_request::legacy_field_headers_oracle(
        &connection,
        sequence,
        store.conversation_id(),
        &input.messages,
        snapshot,
    )
    .unwrap();
    drop(connection);
    for (path, start, end, children, header) in &fields {
        let field = store
            .request_field_header_at(RequestFieldSource::Frozen(sequence), sequence, path)
            .unwrap();
        assert_eq!(field.children_total, *children, "{path:?}");
        assert_eq!(field.encoded_bytes, end - start, "{path:?}");
        assert_eq!(
            field.value,
            serde_json::from_slice::<serde_json::Value>(header).unwrap(),
            "{path:?}"
        );
        let mut offset = 0;
        let mut bytes = Vec::new();
        loop {
            let chunk = store
                .request_value_read_at(
                    RequestFieldSource::Frozen(sequence),
                    sequence,
                    path,
                    offset,
                    257,
                )
                .unwrap();
            bytes.extend_from_slice(&chunk.bytes);
            if let Some(next) = chunk.next_offset {
                assert!(next > offset);
                offset = next;
            } else {
                break;
            }
        }
        assert_eq!(
            bytes,
            expected[usize::try_from(*start).unwrap()..usize::try_from(*end).unwrap()],
            "{path:?}"
        );
    }
    let mut offset = 0;
    loop {
        let page = store
            .request_field_page_at(
                RequestFieldSource::Frozen(sequence),
                sequence,
                &["messages".into()],
                offset,
                8,
            )
            .unwrap();
        assert_eq!(page.total, snapshot.input.len() as u64);
        assert!(page.fields.len() <= 8);
        for field in &page.fields {
            let (_, start, end, children, header) = fields
                .iter()
                .find(|(path, ..)| path == &field.path)
                .unwrap();
            assert_eq!(
                field.value,
                serde_json::from_slice::<serde_json::Value>(header).unwrap()
            );
            assert_eq!(field.encoded_bytes, end - start);
            assert_eq!(field.children_total, *children);
        }
        if let Some(next) = page.next_offset {
            assert!(next > offset);
            offset = next;
        } else {
            break;
        }
    }
    assert_eq!(fragment_root_bytes(store, snapshot, sequence), expected);
}
#[test]
fn t08_t12_t14_t19_t20_canonical_fragments_match_full_source_every_field_and_original_range() {
    let store = fragment_fixture();
    let canonical = store.load_canonical().unwrap();
    let first = fragment_snapshot(&store, 1, 0);
    store.open_request_turn(&first).unwrap();
    let started = store
        .commit_model_turn_start(&[], &first, Utc::now())
        .unwrap()
        .started;
    assert_fragment_oracle(&store, &first, started.sequence);
    let second = fragment_snapshot(&store, 2, 0);
    prepare_numbered_turn(&store, &second);
    let next = store
        .commit_model_turn_start(&[], &second, Utc::now())
        .unwrap()
        .started;
    assert_fragment_oracle(&store, &second, next.sequence);
    assert_ne!(first.request_id, second.request_id);
    assert!(
        store
            .commit_model_turn_start(&[], &second, Utc::now())
            .is_err()
    );

    assert_eq!(store.load_canonical().unwrap(), canonical);
    assert_eq!(store.presentation_frontier().unwrap(), next.sequence);
    let third = fragment_snapshot(&store, 3, 0);
    prepare_numbered_turn(&store, &third);
    let last = store
        .commit_model_turn_start(&[], &third, Utc::now())
        .unwrap()
        .started;
    assert_fragment_oracle(&store, &first, started.sequence);
    assert_fragment_oracle(&store, &third, last.sequence);
}
#[test]
fn frozen_inspection_enforces_native_identity_and_current_header_integrity() {
    let store = fragment_fixture();
    let first = fragment_snapshot(&store, 1, 0);
    store.open_request_turn(&first).unwrap();
    store
        .commit_model_turn_start(&[], &first, Utc::now())
        .unwrap();
    let canonical = store.load_canonical().unwrap();
    let before = store.presentation_frontier().unwrap();
    let mut foreign = fragment_snapshot(&store, 2, 0);
    let rustx_model::projected::FrozenModelInput::Original(original) = &mut foreign.input[0] else {
        unreachable!()
    };
    original.conversation_id = ConversationId::new("conv_19156353-274c-78d1-9d13-38cecfaf8340");
    assert!(matches!(
        store.commit_model_turn_start(&[], &foreign, Utc::now()),
        Err(StoreError::InvalidReference(_))
    ));
    assert_eq!(store.presentation_frontier().unwrap(), before);
    let second = fragment_snapshot(&store, 3, 0);
    store.lock().unwrap().execute_batch(
        "CREATE TEMP TRIGGER corrupt_fragment_original AFTER INSERT ON documents WHEN NEW.kind='request' BEGIN UPDATE entries SET record=json_set(record,'$.message',json(json_set(record->>'$.message','$.content[0].text','changed original C'))) WHERE message_ordinal=1; SELECT RAISE(ABORT,'interrupted after native context change'); END;"
    ).unwrap();
    assert!(
        store
            .commit_model_turn_start(&[], &second, Utc::now())
            .is_err()
    );
    store
        .lock()
        .unwrap()
        .execute_batch("DROP TRIGGER corrupt_fragment_original")
        .unwrap();
    assert_eq!(store.load_canonical().unwrap(), canonical);
    assert_uncaptured_fragment_header_failure(&store, &first);
}
pub(super) fn assert_uncaptured_fragment_header_failure(store: &Session, first: &RequestSnapshot) {
    let first_sequence = store.presentation_frontier().unwrap();
    let oracle = shape_oracle(store, first, first_sequence);
    store
        .append_canonical(&user_message("uncaptured-fragment", "new native original"))
        .unwrap();
    let canonical = store.load_canonical().unwrap();
    let third = fragment_snapshot(store, 4, 0);
    let (position, header): (u64, Vec<u8>) = store
        .lock()
        .unwrap()
        .query_row(
            "SELECT message_ordinal,header_json FROM entries WHERE message_ordinal IS NOT NULL ORDER BY message_ordinal DESC LIMIT 1",
            [],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )
        .unwrap();
    store
        .lock()
        .unwrap()
        .execute(
            "UPDATE entries SET header_json=X'7b' WHERE message_ordinal=?1",
            [position],
        )
        .unwrap();
    prepare_numbered_turn(store, &third);
    let before_j = store.presentation_frontier().unwrap();
    let committed = store
        .commit_model_turn_start(&[], &third, Utc::now())
        .unwrap();
    assert_eq!(committed.started.sequence, before_j + 1);
    assert!(
        store
            .request_summary_header(&third.request_id, committed.started.sequence)
            .is_err()
    );
    assert_eq!(
        store.load_request_snapshot(&third.request_id).unwrap(),
        third
    );
    assert_eq!(store.load_canonical().unwrap(), canonical);
    assert_shape_oracle(store, first, first_sequence, &oracle);
    store
        .lock()
        .unwrap()
        .execute(
            "UPDATE entries SET header_json=?1 WHERE message_ordinal=?2",
            params![header, position],
        )
        .unwrap();
    let fourth = fragment_snapshot(store, 5, 0);
    prepare_numbered_turn(store, &fourth);
    let completed = store
        .commit_model_turn_start(&[], &fourth, Utc::now())
        .unwrap();
    assert_fragment_oracle(store, &fourth, completed.started.sequence);
    assert_shape_oracle(store, first, first_sequence, &oracle);
}
#[test]
fn t12_t19_canonical_fragments_preserve_reordered_repeated_and_compacted_native_occurrences() {
    use rustx_session::sqlite::test_support::{checkpoint_commit_fixture, checkpoint_fixture};
    let store = fragment_fixture();
    let initial = fragment_snapshot(&store, 1, 0);
    store.open_request_turn(&initial).unwrap();
    store
        .commit_model_turn_start(&[], &initial, Utc::now())
        .unwrap();
    let mut reordered = fragment_snapshot(&store, 2, 0);
    let history = store.projected_history().unwrap();
    let mut messages = history.messages.to_vec();
    messages.reverse();
    messages.push(messages[0].clone());
    let request = ModelRequest {
        prompt_fallback_authorization: rustx_model::types::PromptFallbackAuthorization::default(),
        response_schema: None,
        response_byte_limit: None,
        images: fragment_images(&mut reordered, &messages),
        invocation: reordered.invocation.clone(),
        messages: messages.into(),
        tools: reordered.tool_definitions.clone(),
        effective_system_prompt: reordered.effective_system_prompt.clone(),
        continuation: None,
        continuation_source: None,
    };
    reordered
        .freeze_input(store.conversation_id(), &request)
        .unwrap();
    let journal = store.presentation_frontier().unwrap();
    let original = fragment_root_bytes(&store, &initial, journal);
    assert!(
        matches!(
            store.commit_model_turn_start(&[], &reordered, Utc::now()),
            Err(StoreError::InvalidReference(_))
        ),
        "native selection order/occurrence admission stays authoritative"
    );
    assert_eq!(store.presentation_frontier().unwrap(), journal);
    assert_eq!(fragment_root_bytes(&store, &initial, journal), original);
    let checkpoint = checkpoint_fixture(
        &store,
        "fragment-compaction",
        8,
        "actual Derived model input",
    );
    store
        .commit_projection(checkpoint_commit_fixture(
            &store,
            checkpoint,
            Some(initial.identity.attempt_id.clone()),
        ))
        .unwrap();
    let compacted = fragment_snapshot(&store, 3, 0);
    assert!(
        compacted
            .input
            .iter()
            .any(|input| matches!(input, rustx_model::projected::FrozenModelInput::Derived(_)))
    );
    prepare_numbered_turn(&store, &compacted);
    let next = store
        .commit_model_turn_start(&[], &compacted, Utc::now())
        .unwrap();
    assert_fragment_oracle(&store, &compacted, next.started.sequence);
    let retry = fragment_snapshot(&store, 3, 1);
    store.fail_request_for_retry(&compacted).unwrap();
    let retried = store
        .commit_model_turn_start(&[], &retry, Utc::now())
        .unwrap();
    assert_ne!(retry.request_id, compacted.request_id);
    assert_fragment_oracle(&store, &retry, retried.started.sequence);
}

pub(super) fn reading_fragment_fixture() -> Session {
    let store = store();
    let mut messages = Vec::with_capacity(600);
    for index in 0..300 {
        messages.push(user_message(
            &format!("reading-user-{index}"),
            &format!("Reading {index}"),
        ));
        messages.push(assistant_message(
            &format!("reading-assistant-{index}"),
            &format!("Native reading answer {index}\n\nReadable history paragraph."),
        ));
    }
    store.initialize(&messages).unwrap();
    store
}
pub(super) fn assert_reading_fragment_source(
    store: &Session,
    snapshot: &RequestSnapshot,
    sequence: u64,
) {
    let input = store
        .reconstruct_model_request(&snapshot.request_id)
        .unwrap();
    let expected = observation_request::legacy_request_source_bytes(
        &store.lock().unwrap(),
        sequence,
        store.conversation_id(),
        &input.messages,
        snapshot,
    )
    .unwrap();
    assert_eq!(fragment_root_bytes(store, snapshot, sequence), expected);
    let expected: serde_json::Value = serde_json::from_slice(&expected).unwrap();
    let mut offset = 0;
    loop {
        let page = store
            .request_field_page_at(
                RequestFieldSource::Frozen(sequence),
                sequence,
                &["messages".into()],
                offset,
                32,
            )
            .unwrap();
        assert_eq!(page.total, 600);
        assert_eq!(page.offset, offset);
        assert!(!page.fields.is_empty() && page.fields.len() <= 32);
        let end = offset + page.fields.len() as u64;
        assert_eq!(page.next_offset, (end < page.total).then_some(end));
        assert!(end <= page.total);
        for (index, field) in page.fields.into_iter().enumerate() {
            let ordinal = usize::try_from(offset).unwrap() + index;
            assert_eq!(field.path, ["messages".to_owned(), ordinal.to_string()]);
            let chunk = store
                .request_value_read_at(
                    RequestFieldSource::Frozen(sequence),
                    sequence,
                    &field.path,
                    0,
                    65_536,
                )
                .unwrap();
            assert_eq!(chunk.readable_end, field.encoded_bytes);
            assert!(chunk.next_offset.is_none());
            let mut value: serde_json::Value = serde_json::from_slice(&chunk.bytes).unwrap();
            assert_eq!(value, expected["messages"][ordinal]);
            value["content"] = serde_json::to_value(&field.content).unwrap();
            value["collections"] = serde_json::json!([{
                "domain": format!("messages.{ordinal}.blocks"),
                "revision": "1", "total": "1", "loaded": "1", "next_offset": null
            }]);
            value["deferred"] = false.into();
            assert_eq!(field.value, value);
        }
        let Some(next) = page.next_offset else { break };
        assert!(next > offset);
        offset = next;
    }
}
mod scale {
    use super::*;

    #[test]
    fn reading_300_pairs_preserves_original_occurrences_across_requests() {
        let store = reading_fragment_fixture();
        let canonical = store.load_canonical().unwrap();
        let first = fragment_snapshot(&store, 1, 0);
        store.open_request_turn(&first).unwrap();
        let original = store
            .commit_model_turn_start(&[], &first, Utc::now())
            .unwrap()
            .started;
        assert_reading_fragment_source(&store, &first, original.sequence);
        for turn in 2..=4 {
            let snapshot = fragment_snapshot(&store, turn, 0);
            prepare_numbered_turn(&store, &snapshot);
            let started = store
                .commit_model_turn_start(&[], &snapshot, Utc::now())
                .unwrap()
                .started;
            assert_reading_fragment_source(&store, &snapshot, started.sequence);
        }
        assert_eq!(store.load_canonical().unwrap(), canonical);
    }
}

mod shape;

mod hole;
