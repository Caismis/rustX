use super::*;
use crate::scripted_suites::durable::prepare_numbered_turn;
use rustx_session::observation::RequestFieldSource;

pub type ShapeField = (Vec<String>, u64, u64, u64, Vec<u8>);

pub struct ShapeOracle {
    raw: Vec<u8>,
    fields: Vec<ShapeField>,
}

pub fn shape_oracle(store: &Session, snapshot: &RequestSnapshot, sequence: u64) -> ShapeOracle {
    let input = store
        .reconstruct_model_request(&snapshot.request_id)
        .unwrap();
    let connection = store.lock().unwrap();
    ShapeOracle {
        raw: observation_request::legacy_request_source_bytes(
            &connection,
            sequence,
            store.conversation_id(),
            &input.messages,
            snapshot,
        )
        .unwrap(),
        fields: observation_request::legacy_field_headers_oracle(
            &connection,
            sequence,
            store.conversation_id(),
            &input.messages,
            snapshot,
        )
        .unwrap(),
    }
}

pub fn assert_shape_oracle(
    store: &Session,
    snapshot: &RequestSnapshot,
    sequence: u64,
    oracle: &ShapeOracle,
) {
    assert_eq!(fragment_root_bytes(store, snapshot, sequence), oracle.raw);
    let connection = store.lock().unwrap();
    for (path, start, end, children, header) in &oracle.fields {
        let field =
            observation_request::field_header_at(&connection, sequence, sequence, path).unwrap();
        assert_eq!(field.children_total, *children, "{path:?}");
        assert_eq!(field.encoded_bytes, end - start, "{path:?}");
        assert_eq!(
            field.value,
            serde_json::from_slice::<serde_json::Value>(header).unwrap(),
            "{path:?}"
        );
        let mut offset = 0;
        let mut bytes = Vec::new();
        let mut first_extent = None;
        loop {
            let chunk =
                observation_request::read_at(&connection, sequence, sequence, path, offset, 257)
                    .unwrap();
            assert!(chunk.bytes.len() <= 257);
            assert_eq!(chunk.end_offset, offset + chunk.bytes.len() as u64);
            assert_eq!(
                *first_extent.get_or_insert(chunk.readable_end),
                chunk.readable_end
            );
            assert_eq!(chunk.readable_end, end - start);
            bytes.extend_from_slice(&chunk.bytes);
            if let Some(next) = chunk.next_offset {
                assert_eq!(next, chunk.end_offset);
                assert!(next > offset && next < chunk.readable_end);
                offset = next;
            } else {
                assert_eq!(chunk.end_offset, chunk.readable_end);
                break;
            }
        }
        assert_eq!(
            bytes,
            oracle.raw[usize::try_from(*start).unwrap()..usize::try_from(*end).unwrap()],
            "{path:?}"
        );
        if *children == 0 {
            continue;
        }
        let expected = oracle
            .fields
            .iter()
            .filter(|(child, ..)| child.len() == path.len() + 1 && child.starts_with(path))
            .collect::<Vec<_>>();
        let mut offset = 0;
        loop {
            let page =
                observation_request::page_at(&connection, sequence, sequence, path, offset, 3)
                    .unwrap();
            assert_eq!(page.offset, offset);
            assert_eq!(page.total, *children);
            assert!(page.fields.len() <= 3 && !page.fields.is_empty());
            for (index, actual) in page.fields.iter().enumerate() {
                let (path, start, end, children, header) =
                    expected[usize::try_from(offset).unwrap() + index];
                assert_eq!(&actual.path, path);
                assert_eq!(actual.encoded_bytes, end - start);
                assert_eq!(actual.children_total, *children);
                assert_eq!(
                    actual.value,
                    serde_json::from_slice::<serde_json::Value>(header).unwrap()
                );
            }
            let next = offset + page.fields.len() as u64;
            if let Some(advertised) = page.next_offset {
                assert_eq!(advertised, next);
                assert!(next > offset && next < page.total);
                offset = next;
            } else {
                assert_eq!(next, page.total);
                break;
            }
        }
    }
}

pub fn shape_snapshot(store: &Session, turn: u32) -> RequestSnapshot {
    let mut snapshot = progress_request_snapshot(
        "shape-owner",
        &turn.to_string(),
        0,
        store.load_head().unwrap().revision,
        Vec::new(),
    );
    snapshot.invocation.model = format!("original-shape-model-{turn}");
    snapshot.effective_system_prompt = format!("frozen original prompt 水🙂 {turn}");
    snapshot.tool_definitions = vec![rustx_transcript::tools::types::ModelToolDefinition {
        id: ToolId::new("shape-original-tool"),
        name: "shape original tool".into(),
        description: "original frozen definition".into(),
        input_schema: serde_json::json!({
            "type":"object",
            "properties": {
                "escaped": {"const":"水🙂\n\"\\"},
                "number": {"enum":[-1.25, -0.0, 0, 1]},
                "opaque": {"const":u64::MAX}
            }
        })
        .into(),
    }];
    let history = store.projected_history().unwrap();
    snapshot.history_cut = history.cut;
    let request = ModelRequest {
        prompt_fallback_authorization: rustx_model::types::PromptFallbackAuthorization::default(),
        response_schema: None,
        response_byte_limit: None,
        images: super::fragment_images(&mut snapshot, &history.messages.to_vec()),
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

#[test]
fn t08_t12_t14_t19_request_shapes_preserve_every_original_field_page_and_range_after_reopen() {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("request-shapes.sqlite");
    let conversation = ConversationId::new("conv_36524fd8-f674-7fc2-8125-06d01fee0e18");
    let store = Session::open(conversation.clone(), &path).unwrap();
    let original = (0..8)
        .map(|index| {
            user_message(
                &format!("shape-original-{index}"),
                &format!("original 水🙂 {index}\n\"\\"),
            )
        })
        .collect::<Vec<_>>();
    store.initialize(&original).unwrap();
    let first = shape_snapshot(&store, 1);
    store.open_request_turn(&first).unwrap();
    let start = store
        .commit_model_turn_start(&[], &first, Utc::now())
        .unwrap()
        .started;
    let first_oracle = shape_oracle(&store, &first, start.sequence);
    assert_shape_oracle(&store, &first, start.sequence, &first_oracle);
    let second = shape_snapshot(&store, 2);
    prepare_numbered_turn(&store, &second);
    let next = store
        .commit_model_turn_start(&[], &second, Utc::now())
        .unwrap()
        .started;
    let second_oracle = shape_oracle(&store, &second, next.sequence);
    assert_shape_oracle(&store, &first, start.sequence, &first_oracle);
    assert_shape_oracle(&store, &second, next.sequence, &second_oracle);
    assert_shape_oracle(&store, &second, next.sequence, &second_oracle);
    drop(store);
    let reopened = Session::open(conversation, &path).unwrap();
    assert_eq!(reopened.load_canonical().unwrap(), original);
    assert_eq!(
        reopened.load_request_snapshot(&first.request_id).unwrap(),
        first
    );
    assert_eq!(
        reopened.load_request_snapshot(&second.request_id).unwrap(),
        second
    );
    assert_shape_oracle(&reopened, &first, start.sequence, &first_oracle);
    assert_shape_oracle(&reopened, &second, next.sequence, &second_oracle);
}

#[test]
fn t12_t14_t19_request_shapes_keep_old_requests_exact_after_header_and_raw_json_replacement() {
    let store = fragment_fixture();
    let canonical = store.load_canonical().unwrap();
    let first = shape_snapshot(&store, 1);
    store.open_request_turn(&first).unwrap();
    let start = store
        .commit_model_turn_start(&[], &first, Utc::now())
        .unwrap()
        .started;
    let first_oracle = shape_oracle(&store, &first, start.sequence);
    let connection = store.lock().unwrap();
    let header: Vec<u8> = connection
        .query_row(
            "SELECT header_json FROM entries WHERE message_ordinal=1",
            [],
            |row| row.get(0),
        )
        .unwrap();
    let value: serde_json::Value = serde_json::from_slice(&header).unwrap();
    let replacement = serde_json::to_vec_pretty(&value).unwrap();
    assert_ne!(header, replacement, "the native header bytes really change");
    connection
        .execute(
            "UPDATE entries SET header_json=?1 WHERE message_ordinal=1",
            [replacement],
        )
        .unwrap();
    let before: String = connection
        .query_row(
            "SELECT record->>'$.message' FROM entries WHERE message_ordinal=1",
            [],
            |row| row.get(0),
        )
        .unwrap();
    let replacement = serde_json::to_string_pretty(&canonical[0]).unwrap();
    assert_ne!(
        before, replacement,
        "the original JSON encoding really changes"
    );
    connection
        .execute(
            "UPDATE entries SET record=json_set(record,'$.message',json(?1)) WHERE message_ordinal=1",
            [replacement],
        )
        .unwrap();
    drop(connection);
    assert_eq!(store.load_canonical().unwrap(), canonical);
    let second = shape_snapshot(&store, 2);
    prepare_numbered_turn(&store, &second);
    let next = store
        .commit_model_turn_start(&[], &second, Utc::now())
        .unwrap()
        .started;
    let second_oracle = shape_oracle(&store, &second, next.sequence);
    assert_ne!(
        first_oracle.raw, second_oracle.raw,
        "each R has its own occurrence source"
    );
    assert_shape_oracle(&store, &first, start.sequence, &first_oracle);
    assert_shape_oracle(&store, &second, next.sequence, &second_oracle);
    assert_shape_oracle(&store, &first, start.sequence, &first_oracle);
    assert_shape_oracle(&store, &second, next.sequence, &second_oracle);
    assert_eq!(
        store.load_request_snapshot(&first.request_id).unwrap(),
        first
    );
    assert_eq!(
        store.load_request_snapshot(&second.request_id).unwrap(),
        second
    );
}

pub fn assert_missing_shape_field(store: &Session, sequence: u64, item: &str) {
    let path = [
        "messages".into(),
        item.into(),
        "caller_field_does_not_exist".into(),
    ];
    assert!(matches!(
        store.request_field_header_at(RequestFieldSource::Frozen(sequence), sequence, &path),
        Err(StoreError::InvalidReference(_))
    ));
    assert!(matches!(
        store.request_value_read_at(
            RequestFieldSource::Frozen(sequence),
            sequence,
            &path,
            0,
            257
        ),
        Err(StoreError::InvalidReference(_))
    ));
    assert!(matches!(
        store.request_field_page_at(RequestFieldSource::Frozen(sequence), sequence, &path, 0, 3),
        Err(StoreError::InvalidReference(_))
    ));
}

#[test]
fn frozen_request_rejects_unknown_field_paths() {
    let store = fragment_fixture();
    let giant = user_message(&"\u{1}".repeat(3_000), "actual deferred original identity");
    store.append_canonical(&giant).unwrap();
    let snapshot = shape_snapshot(&store, 100);
    store.open_request_turn(&snapshot).unwrap();
    let sequence = store
        .commit_model_turn_start(&[], &snapshot, Utc::now())
        .unwrap()
        .started
        .sequence;
    let last = snapshot.input.len() - 1;
    for item in [
        "0".into(),
        last.to_string(),
        "not-decimal".into(),
        "01".into(),
        "18446744073709551616".into(),
        snapshot.input.len().to_string(),
    ] {
        assert_missing_shape_field(&store, sequence, &item);
    }
}
