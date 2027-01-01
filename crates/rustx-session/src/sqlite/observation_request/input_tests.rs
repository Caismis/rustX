use super::frozen_read::BUILDS;
use crate::Session;
use crate::model::snapshot::RequestSnapshot;
use crate::observation::RequestFieldSource;
use crate::sqlite::observation::tests::inspection::{
    inspection_request_header, inspection_request_snapshot,
};

const FROZEN_PNG: &[u8] = &[
    137, 80, 78, 71, 13, 10, 26, 10, 0, 0, 0, 13, 73, 72, 68, 82, 0, 0, 0, 1, 0, 0, 0, 1, 8, 0, 0,
    0, 0, 58, 126, 155, 85, 0, 0, 0, 10, 73, 68, 65, 84, 120, 156, 99, 96, 0, 0, 0, 2, 0, 1, 72,
    175, 164, 113, 0, 0, 0, 0, 73, 69, 78, 68, 174, 66, 96, 130,
];
use crate::sqlite::test_support::{
    derived_enrichment_proposal, original_success_tool_result, store, user_message,
};

use chrono::Utc;
use rustx_identity::{ArtifactId, ConversationId, MessageId};
use rustx_model::input::{ModelInputMessage, RequestOnlyModelContext};
use rustx_model::projected::{
    CanonicalMessageRef, DerivedModelMessage, ModelVisibleMessage, ProjectedMessage,
    SemanticTransformation,
};
use rustx_model::structured::{PreparedResponseSchema, ResponseSchema, StructuredOutputStrategy};
use rustx_model::types::ModelRequest;
use rustx_transcript::message::content::{FileReference, ImageReference, TextBlock};
use rustx_transcript::message::types::{
    ContentBlockIndex, MessageBlock, ToolCallOccurrenceRef, ToolMessageBlock, UserContentBlock,
};
use rustx_transcript::tools::types::{
    ManagedOutputContinuation, ModelToolResultContent, ToolExecutionStatus, ToolResultContent,
};
use serde_json::{Value, json};

fn read(store: &crate::SessionReader, start: u64, path: &[&str]) -> Value {
    serde_json::from_slice(&read_bytes(store, start, path)).unwrap()
}

fn read_bytes(store: &crate::SessionReader, start: u64, path: &[&str]) -> Vec<u8> {
    let path: Vec<_> = path.iter().map(|part| (*part).to_owned()).collect();
    let mut bytes = Vec::new();
    loop {
        let chunk = store
            .request_value_read_at(
                RequestFieldSource::Frozen(start),
                start,
                &path,
                bytes.len() as u64,
                4091,
            )
            .unwrap();
        bytes.extend_from_slice(&chunk.bytes);
        if chunk.next_offset.is_none() {
            assert_eq!(bytes.len() as u64, chunk.readable_end);
            return bytes;
        }
        assert_eq!(chunk.next_offset, Some(bytes.len() as u64));
    }
}

fn history(store: &Session, image: &ImageReference) -> ModelInputMessage {
    let file = FileReference {
        artifact_id: ArtifactId::new("art_frozen_file"),
        name: Some("report".into()),
        mime_type: None,
        description: Some("frozen description".into()),
    };
    let mut user = user_message("repeat", "a repeated message");
    let MessageBlock::User(ref mut item) = user else {
        unreachable!()
    };
    item.content.extend([
        UserContentBlock::File(file),
        UserContentBlock::Image(image.clone()),
    ]);
    let (proposal, call) = derived_enrichment_proposal();
    let mut raw = original_success_tool_result();
    raw.status = ToolExecutionStatus::Failed {
        error: "typed failure".into(),
    };
    raw.managed_output = Some(Box::new(ManagedOutputContinuation::Partial {
        locator: "/tmp/frozen-output".into(),
        diagnostic: "incomplete".into(),
    }));
    let tool = MessageBlock::Tool(ToolMessageBlock {
        id: MessageId::new("result"),
        occurrence: ToolCallOccurrenceRef::new(proposal.id().clone(), ContentBlockIndex::new(0)),
        tool_call_id: call.id.clone(),
        tool_id: call.tool_id.clone(),
        result: raw.clone().into(),
    });
    let mut second_user = user.clone();
    let MessageBlock::User(second) = &mut second_user else {
        unreachable!()
    };
    second.id = MessageId::new("repeat-again");
    let mut second_proposal = proposal.clone();
    let MessageBlock::Assistant(second) = &mut second_proposal else {
        unreachable!()
    };
    second.id = MessageId::new("image-call");
    let unavailable_image = ImageReference {
        artifact_id: ArtifactId::new("art_unavailable"),
        alt: None,
    };
    raw.content = vec![
        ToolResultContent::Image(image.clone()),
        ToolResultContent::Image(unavailable_image),
        ToolResultContent::Text(TextBlock {
            text: "after the image".into(),
        }),
    ];
    let second_tool = MessageBlock::Tool(ToolMessageBlock {
        id: MessageId::new("image-result"),
        occurrence: ToolCallOccurrenceRef::new(
            second_proposal.id().clone(),
            ContentBlockIndex::new(0),
        ),
        tool_call_id: call.id.clone(),
        tool_id: call.tool_id.clone(),
        result: raw.clone().into(),
    });
    store
        .initialize(&[
            user,
            proposal,
            tool,
            second_proposal,
            second_tool.clone(),
            second_user,
        ])
        .unwrap();
    raw.content[1] = ToolResultContent::Text(TextBlock {
        text: "[image omitted from this request: image count budget]".into(),
    });
    ModelInputMessage::Derived(DerivedModelMessage {
        message: ProjectedMessage::Tool {
            tool_call_id: call.id,
            tool_id: call.tool_id,
            result: raw,
        },
        sources: [CanonicalMessageRef::of(
            store.conversation_id(),
            &second_tool,
        )]
        .into(),
        checkpoint_sources: [].into(),
        transformations: vec![SemanticTransformation::ImageDowngrade],
    })
}

fn frozen_fixture(store: &Session) -> (RequestSnapshot, ModelRequest) {
    let image = ImageReference {
        artifact_id: ArtifactId::new("art_frozen_image"),
        alt: Some("figure".into()),
    };
    let derived = history(store, &image);
    let mut frozen = inspection_request_header(store, 0, "catalog entry");
    frozen
        .invocation
        .capabilities
        .input_modalities
        .insert(rustx_model::capabilities::Modality::Image);
    frozen.invocation.capabilities.image_budget =
        Some(rustx_model::images::ImageRequestBudget::default());
    let history = store.projected_history().unwrap();
    frozen.history_cut = history.cut.clone();
    let mut messages = history.messages.to_vec();
    messages[4] = derived;
    messages.push(ModelInputMessage::RequestOnly(
        RequestOnlyModelContext::RuntimeFeedback {
            text: "correction".into(),
        },
    ));
    let schema = json!({"type":"object","properties":{"v":{"type":"boolean"}},"required":["v"],"additionalProperties":false});
    let request = ModelRequest {
        messages: messages.into(),
        images: [(
            image.artifact_id,
            rustx_model::images::FrozenImage::new(FROZEN_PNG.to_vec()).unwrap(),
        )]
        .into(),
        effective_system_prompt: frozen.effective_system_prompt.clone(),
        invocation: frozen.invocation.clone(),
        tools: frozen.tool_definitions.clone(),
        response_schema: Some(PreparedResponseSchema {
            schema: ResponseSchema::new("answer".into(), schema, 512).unwrap(),
            strategy: StructuredOutputStrategy::Prompt,
        }),
        response_byte_limit: None,
        continuation: None,
        continuation_source: None,
        prompt_fallback_authorization: rustx_model::types::PromptFallbackAuthorization::default(),
    };
    frozen
        .freeze_input(store.conversation_id(), &request)
        .unwrap();
    frozen.tool_associations =
        crate::model::occurrence::freeze_associations(&history, &frozen.request_id, &request, None)
            .unwrap();
    (frozen, request)
}

#[test]
fn cached_input_expires_when_an_external_connection_removes_its_frozen_catalog() {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("input.sqlite");
    let store = Session::open(ConversationId::generate(), &path).unwrap();
    store
        .initialize(&[user_message("original", "committed input")])
        .unwrap();
    let frozen = inspection_request_snapshot(&store, 0, "original catalog");
    store.open_request_turn(&frozen).unwrap();
    let start = store
        .commit_model_turn_start(&[], &frozen, Utc::now())
        .unwrap()
        .started
        .sequence;
    let field = ["messages".into(), "0".into(), "blocks".into()];
    let first = store
        .request_value_read_at(RequestFieldSource::Frozen(start), start, &field, 0, 1024)
        .unwrap();
    assert!(
        String::from_utf8(first.bytes)
            .unwrap()
            .contains("committed input")
    );
    let other = rusqlite::Connection::open(path).unwrap();
    assert!(
        other
            .execute("DELETE FROM documents WHERE kind='tool-catalog'", [])
            .unwrap()
            > 0
    );
    assert!(
        store
            .request_value_read_at(RequestFieldSource::Frozen(start), start, &field, 0, 1024)
            .is_err()
    );
}

fn assert_model_tool(block: &Value, message: &ModelInputMessage) {
    let ModelVisibleMessage::Tool {
        content: (call_id, content),
        ..
    } = message.view().model_visible().unwrap()
    else {
        panic!("expected model-visible tool input")
    };
    assert_eq!(block["call_id"], call_id.as_str());
    match content {
        ModelToolResultContent::Text(expected) => {
            assert!(expected.len() > 60_000 && expected.contains("/tmp/frozen-output"));
            assert_eq!(
                block["blocks"],
                json!([{"type":"text","text":{"text":expected,"truncated":false}}])
            );
        }
        ModelToolResultContent::Parts(expected) => {
            let parts = block["blocks"].as_array().unwrap();
            assert_eq!(parts.len(), expected.len());
            for (part, expected) in parts.iter().zip(expected) {
                use rustx_transcript::tools::types::ModelToolResultPart;
                match expected {
                    ModelToolResultPart::Image(image) => {
                        assert_eq!(part["artifact"]["artifact_id"], image.artifact_id.as_str());
                        assert_eq!(part["frozen_bytes"], FROZEN_PNG.len());
                    }
                    ModelToolResultPart::Text(text) => assert_eq!(part["text"]["text"], text),
                }
            }
        }
    }
}

fn message_descriptors(store: &crate::SessionReader, start: u64) -> Vec<Value> {
    let mut descriptors = Vec::new();
    for offset in [0, 2, 4, 6] {
        let page = store
            .request_field_page_at(
                RequestFieldSource::Frozen(start),
                start,
                &["messages".into()],
                offset,
                2,
            )
            .unwrap();
        assert_eq!(page.total, 7);
        assert_eq!(page.next_offset, (offset < 6).then_some(offset + 2));
        descriptors.extend(page.fields.into_iter().map(|field| field.value));
    }
    descriptors
}

#[test]
fn frozen_occurrences_read_the_model_projection_across_pages_and_ranges() {
    let store = store();
    let (frozen, request) = frozen_fixture(&store);
    BUILDS.with(|n| n.set(0));
    store.open_request_turn(&frozen).unwrap();
    let start = store
        .commit_model_turn_start(&[], &frozen, Utc::now())
        .unwrap()
        .started
        .sequence;
    store
        .observation_request_summary_at(start, start)
        .unwrap()
        .unwrap();
    assert_eq!(BUILDS.with(std::cell::Cell::get), 0);
    let descriptors = message_descriptors(&store, start);
    for (i, descriptor) in descriptors.iter().enumerate() {
        assert_eq!(
            descriptor["request_occurrence"]["request_id"],
            frozen.request_id.as_str()
        );
        assert_eq!(descriptor["request_occurrence"]["item_index"], i);
        let full: crate::observation::trace::TraceRequestMessage =
            crate::observation::bounded::decode_domain_value(read(
                &store,
                start,
                &["messages", &i.to_string()],
            ))
            .unwrap();
        assert_eq!(
            usize::try_from(full.request_occurrence.unwrap().item_index).unwrap(),
            i
        );
        assert!(!full.truncated);
    }
    assert_ne!(descriptors[0]["message_id"], descriptors[5]["message_id"]);
    assert_eq!(descriptors[2]["truncated"], true);
    assert_eq!(descriptors[2]["collections"][0]["next_offset"], "0");
    let blocks = read(&store, start, &["messages", "0", "blocks"]);
    assert_eq!(blocks, read(&store, start, &["messages", "5", "blocks"]));
    assert_eq!(blocks[1]["artifact"]["artifact_id"], "art_frozen_file");
    assert_eq!(blocks[1]["description"], "frozen description");
    assert_eq!(blocks[2]["artifact"]["artifact_id"], "art_frozen_image");
    assert_eq!(blocks[2]["frozen_bytes"], FROZEN_PNG.len());
    assert_eq!(
        read(
            &store,
            start,
            &["messages", "1", "blocks", "0", "arguments", "value"]
        ),
        json!({"original":true})
    );
    for (ordinal, provenance) in [(2, "original"), (4, "derived")] {
        assert_eq!(descriptors[ordinal]["role"], "tool");
        assert_eq!(descriptors[ordinal]["provenance"]["type"], provenance);
        let block = read(
            &store,
            start,
            &["messages", &ordinal.to_string(), "blocks", "0"],
        );
        assert_eq!(block["outcome"], "failed");
        assert_model_tool(&block, request.messages.get(ordinal).unwrap());
    }
    assert_eq!(descriptors[6]["provenance"]["type"], "request_only");
    assert_eq!(descriptors[6]["role"], "user");
    assert_eq!(
        read(
            &store,
            start,
            &["messages", "6", "blocks", "0", "text", "text"]
        ),
        "correction"
    );
    assert_eq!(
        read(
            &store,
            start,
            &["input_header", "response_schema", "schema"]
        ),
        *request.response_schema.as_ref().unwrap().schema()
    );
    assert_eq!(
        read(&store, start, &["tools", "1", "input_schema", "value"]),
        *request.tools[1].input_schema
    );
    assert_eq!(
        read(&store, start, &["effective_system_prompt", "text"]),
        request.effective_system_prompt
    );
    assert_eq!(BUILDS.with(std::cell::Cell::get), 0);
    store
        .append_canonical(&user_message("later", "another input"))
        .unwrap();
    assert_eq!(read(&store, start, &["messages", "0", "blocks"]), blocks);
    assert_eq!(BUILDS.with(std::cell::Cell::get), 0);
}

#[test]
fn adjacent_trace_reads_reuse_verified_history_until_a_write() {
    let store = store();
    let messages: Vec<_> = (0..256)
        .map(|i| user_message(&format!("id-{i}"), &format!("history {i}")))
        .collect();
    store.initialize(&messages).unwrap();
    let frozen = inspection_request_snapshot(&store, 0, "tools");
    store.open_request_turn(&frozen).unwrap();
    let start = store
        .commit_model_turn_start(&[], &frozen, Utc::now())
        .unwrap()
        .started
        .sequence;
    let lookup = |index: usize| {
        store.begin_query_work();
        let field = read(&store, start, &["messages", &index.to_string(), "blocks"]);
        let work = store.finish_query_work();
        assert!(field.to_string().contains(&format!("history {index}")));
        work.values().map(|v| v.1).sum::<usize>()
    };
    assert!(lookup(255) >= messages.len());
    assert!(lookup(254) < messages.len());
    assert!(lookup(0) < messages.len());
    store.lock().unwrap().execute(
        "UPDATE entries SET record=json_set(record,'$.message.content[0].text','changed') WHERE message_ordinal=128", []
    ).unwrap();
    assert!(
        store
            .request_value_read_at(
                RequestFieldSource::Frozen(start),
                start,
                &["messages".into(), "254".into()],
                0,
                128
            )
            .is_err()
    );
}

#[test]
fn a_window_after_an_aborted_answer_keeps_the_selected_ordinal() {
    let store = store();
    let MessageBlock::Assistant(mut partial) =
        crate::sqlite::test_support::assistant_message("aborted", "discarded")
    else {
        unreachable!()
    };
    partial.aborted = true;
    store
        .initialize(&[
            user_message("a", "first"),
            MessageBlock::Assistant(partial),
            user_message("b", "second"),
            user_message("c", "third"),
        ])
        .unwrap();
    let frozen = inspection_request_snapshot(&store, 0, "tools");
    store.open_request_turn(&frozen).unwrap();
    let start = store
        .commit_model_turn_start(&[], &frozen, Utc::now())
        .unwrap()
        .started
        .sequence;
    for (index, id) in [("0", "a"), ("2", "c"), ("1", "b")] {
        let item = read(&store, start, &["messages", index]);
        assert_eq!(item["message_id"], id);
        assert_eq!(item["request_occurrence"]["item_index"].to_string(), index);
    }
}

#[test]
fn a_cold_trace_window_crosses_the_installed_checkpoint_and_frozen_tail() {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("trace.sqlite");
    let id = ConversationId::generate();
    let writer = Session::open(id.clone(), &path).unwrap();
    writer
        .initialize(&[
            user_message("one", "before"),
            user_message("two", "old 1"),
            user_message("three", "old 2"),
            user_message("four", "retained"),
        ])
        .unwrap();
    crate::sqlite::test_support::commit_non_contiguous_checkpoint(
        &writer,
        "summary",
        1,
        1..3,
        "compacted 水",
    );
    writer
        .append_canonical(&user_message("five", "tail"))
        .unwrap();
    let frozen = inspection_request_snapshot(&writer, 0, "tools");
    writer.open_request_turn(&frozen).unwrap();
    let start = writer
        .commit_model_turn_start(&[], &frozen, Utc::now())
        .unwrap()
        .started
        .sequence;
    writer
        .append_canonical(&user_message("later", "excluded"))
        .unwrap();
    drop(writer);

    let reader = Session::open_existing(id, &path).unwrap();
    let page = || {
        reader
            .request_field_page_at(
                RequestFieldSource::Trace(start),
                start,
                &["messages".into()],
                1,
                3,
            )
            .unwrap()
    };
    let take = crate::sqlite::request::snapshot::take_request_input_reconstructions;
    let _ = take();
    let window = page();
    let selected = ["1", "2", "3"].map(|index| read(&reader, start, &["messages", index]));
    assert_eq!(take().0, 0);
    let full = read(&reader, start, &[]);
    assert_eq!(take().0, 1);
    let messages = full["messages"].as_array().unwrap();
    assert_eq!(messages.len(), 4);
    assert_eq!(&messages[1..], &selected);
    assert!(messages[1].to_string().contains("compacted 水"));
    assert_eq!(messages[2]["message_id"], "four");
    assert_eq!(messages[3]["message_id"], "five");
    assert_eq!(
        serde_json::to_value(window).unwrap(),
        serde_json::to_value(page()).unwrap()
    );
}

#[test]
fn trace_windows_match_the_complete_request_at_the_original_ordinals() {
    let store = store();
    let history: Vec<_> = (0..73)
        .map(|i| user_message(&format!("id-{i}"), &format!("输入 {i} 🌿")))
        .collect();
    store.initialize(&history).unwrap();
    let frozen = inspection_request_snapshot(&store, 0, "tools");
    store.open_request_turn(&frozen).unwrap();
    let start = store
        .commit_model_turn_start(&[], &frozen, Utc::now())
        .unwrap()
        .started
        .sequence;
    let source = RequestFieldSource::Trace(start);
    let page = |offset| {
        store
            .request_field_page_at(source, start, &["messages".into()], offset, 13)
            .map(|page| serde_json::to_value(page).unwrap())
    };
    let item = |index: usize| read(&store, start, &["messages", &index.to_string()]);
    let take = crate::sqlite::request::snapshot::take_request_input_reconstructions;
    let _ = take();
    let last = item(72);
    assert_eq!(take(), (0, 1));
    let preview = store.request_preview_at(start, start).unwrap();
    assert_eq!(preview.messages.total, 73);
    assert_eq!(take(), (0, 32));
    let pages = [0, 17, 28, 63, 72, 73].map(|offset| page(offset).unwrap());
    let past_end =
        || store.request_value_read_at(source, start, &["messages".into(), "73".into()], 0, 1024);
    assert!(matches!(
        past_end(),
        Err(crate::StoreError::InvalidReference(_))
    ));
    assert_eq!(pages[3]["fields"][0]["path"], json!(["messages", "63"]));
    assert_eq!(
        pages[4]["fields"][0]["value"]["request_occurrence"]["item_index"],
        72
    );
    assert!(page(74).is_err());
    let schema = read(&store, start, &["tools", "1", "input_schema", "value"]);
    assert_eq!(take().0, 0);
    let full = store
        .request_summary_header(&frozen.request_id, start)
        .unwrap();
    assert_eq!(take(), (1, 73));
    assert_eq!(preview.value, full.value);
    assert_eq!(preview.deferred, full.deferred);
    assert_eq!(preview.messages, full.collections[0]);
    assert!(matches!(
        past_end(),
        Err(crate::StoreError::InvalidReference(_))
    ));
    assert_eq!(
        pages,
        [0, 17, 28, 63, 72, 73].map(|offset| page(offset).unwrap())
    );
    assert_eq!(item(72), last);
    assert_eq!(
        read(&store, start, &["tools", "1", "input_schema", "value"]),
        schema
    );
    let (rebuilt, resolved) = take();
    assert_eq!(rebuilt, 0);
    assert!(resolved < history.len());

    let bytes = read_bytes(&store, start, &[]);
    assert_eq!(bytes.len() as u64, full.encoded_bytes);
    let all: Value = serde_json::from_slice(&bytes).unwrap();
    let messages = read_bytes(&store, start, &["messages"]);
    assert_eq!(
        serde_json::from_slice::<Value>(&messages).unwrap(),
        all["messages"]
    );
    assert_eq!(read_bytes(&store, start, &["@16"]), messages);
    assert_eq!(read(&store, start, &["@16", "@72"]), last);
    assert_eq!(read(&store, start, &["messages", "@72"]), last);
    let header = store
        .request_field_header_at(source, start, &["messages".into()])
        .unwrap();
    assert_eq!(header.encoded_bytes, messages.len() as u64);
    assert_eq!(header.children_total, 73);
    assert!(matches!(
        store.request_value_read_at(source, start, &[], full.encoded_bytes + 1, 1),
        Err(crate::StoreError::InvalidContentRange)
    ));
    let eof = store
        .request_value_read_at(source, start, &[], full.encoded_bytes, 1)
        .unwrap();
    assert_eq!(eof.bytes, [] as [u8; 0]);
    assert_eq!(eof.next_offset, None);
    assert_eq!(take().0, 0);

    let request = store.reconstruct_model_request(&frozen.request_id).unwrap();
    let expected = super::legacy_request_source_bytes(
        &store.lock().unwrap(),
        start,
        store.conversation_id(),
        &request.messages,
        &frozen,
    )
    .unwrap();
    assert_eq!(bytes, expected);
}

#[test]
fn restored_session_with_the_same_name_and_cut_cannot_reuse_old_trace_bytes() {
    let directory = tempfile::tempdir().unwrap();
    let active = directory.path().join("active");
    let path = active.join("session.sqlite");
    let id = ConversationId::generate();
    let write = |text| {
        std::fs::create_dir(&active).unwrap();
        let store = Session::open(id.clone(), &path).unwrap();
        store.initialize(&[user_message("same-id", text)]).unwrap();
        let frozen = inspection_request_snapshot(&store, 0, "tools");
        store.open_request_turn(&frozen).unwrap();
        store
            .commit_model_turn_start(&[], &frozen, Utc::now())
            .unwrap()
            .started
            .sequence
    };
    let start = write("archived content");
    let reader = crate::sqlite::HistoryReader::default();
    let first = reader.open(&id, &path).unwrap();
    let message = |store| read(store, start, &["messages", "0"]);
    let archived = message(&first);
    assert!(archived.to_string().contains("archived content"));
    std::fs::rename(&active, directory.path().join("archive")).unwrap();
    assert!(reader.open(&id, &path).is_err());
    assert_eq!(write("restored content"), start);
    let second = reader.open(&id, &path).unwrap();
    let restored = message(&second).to_string();
    assert!(restored.contains("restored content"));
    assert!(!restored.contains("archived content"));
    assert_eq!(message(&first), archived);
    assert!(reader.open(&ConversationId::generate(), &path).is_err());
}

#[test]
fn a_warm_reader_requires_the_same_file_access_as_a_fresh_open() {
    use std::os::unix::fs::PermissionsExt;

    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("session.sqlite");
    let id = ConversationId::generate();
    let writer = Session::open(id.clone(), &path).unwrap();
    writer
        .initialize(&[user_message("a", "first"), user_message("b", "second")])
        .unwrap();
    let (_, start) =
        crate::sqlite::observation::tests::inspection::inspection_request(&writer, 0, "tools");
    drop(writer);
    let reader = crate::sqlite::HistoryReader::default();
    let fetch = |item| {
        reader.open(&id, &path)?.request_value_read_at(
            RequestFieldSource::Frozen(start),
            start,
            &["messages".into(), item],
            0,
            1024,
        )
    };
    assert!(fetch("0".into()).is_ok());
    let allowed = std::fs::metadata(&path).unwrap().permissions();
    std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o000)).unwrap();
    let fresh = Session::open_existing(id.clone(), &path).is_ok();
    assert_eq!(fetch("1".into()).is_ok(), fresh);
    std::fs::set_permissions(&path, allowed).unwrap();
    assert!(fetch("1".into()).is_ok());
}

#[test]
fn a_cached_request_only_exposes_the_outcome_inside_its_read_cut() {
    let store = store();
    crate::sqlite::test_support::append_completed_turns(&store, 0, 2, true);
    let (start, terminal): (u64, u64) = store
        .lock()
        .unwrap()
        .query_row(
            "SELECT min(wire_sequence) FILTER (WHERE event_kind='model_request_started'),
                    min(wire_sequence) FILTER (WHERE event_kind='model_request_completed')
             FROM conversation_entries",
            [],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )
        .unwrap();
    let header = |through| store.request_preview_at(start, through).unwrap().outcome;
    let read = |through| {
        store.request_value_read_at(
            RequestFieldSource::Trace(start),
            through,
            &["usage".into()],
            0,
            4096,
        )
    };
    let end = store.observation_read_cut().unwrap().read.journal;
    assert!(end > terminal);
    assert_eq!(header(end).unwrap().terminal_sequence, terminal);
    assert!(header(terminal - 1).is_none());
    assert_eq!(read(terminal - 1).unwrap().bytes, b"null");
    assert_eq!(header(terminal).unwrap().terminal_sequence, terminal);
    assert_eq!(read(terminal).unwrap().bytes, read(end).unwrap().bytes);
    assert!(store.request_preview_at(start, start - 1).is_err());
    store
        .lock()
        .unwrap()
        .execute(
            "UPDATE entries SET event_json=json_set(event_json,'$.timestamp','not-a-time') WHERE wire_sequence=?1",
            [terminal],
        )
        .unwrap();
    assert!(header(terminal - 1).is_none());
    assert!(store.request_preview_at(start, terminal).is_err());
    assert!(read(terminal).is_err());
}

#[test]
fn complete_trace_chunks_share_the_predecessor_until_its_source_changes() {
    use crate::sqlite::observation_trace::take_header_queries;

    let store = store();
    crate::sqlite::test_support::append_completed_turns(&store, 0, 2, false);
    let (previous, start): (u64, u64) = store.lock().unwrap().query_row(
        "SELECT min(wire_sequence),max(wire_sequence) FROM conversation_entries WHERE event_kind='model_request_started'",
        [],
        |row| Ok((row.get(0)?, row.get(1)?)),
    ).unwrap();
    let end = store.observation_read_cut().unwrap().read.journal;
    let chunk = |offset| {
        store
            .request_value_read_at(RequestFieldSource::Frozen(start), end, &[], offset, 256)
            .unwrap()
    };
    let next = chunk(0).next_offset.unwrap();
    let first = store
        .observation_request_predecessor_at(start, end)
        .unwrap()
        .unwrap();
    assert_eq!(first.start_sequence, previous);
    take_header_queries();
    chunk(next);
    store
        .request_value_read_at(
            RequestFieldSource::Trace(start),
            end,
            &["predecessor".into()],
            0,
            256,
        )
        .unwrap();
    assert!(
        store
            .observation_request_predecessor_at(start, start - 1)
            .is_err()
    );
    let second = store
        .observation_request_predecessor_at(start, start)
        .unwrap()
        .unwrap();
    assert_eq!(second.start_sequence, previous);
    assert_eq!(second.request_id, first.request_id);
    assert_eq!(take_header_queries(), 0);
    store
        .lock()
        .unwrap()
        .execute(
            "UPDATE entries SET event_json=json_set(event_json,'$.timestamp','not-a-time') WHERE wire_sequence=?1",
            [previous],
        )
        .unwrap();
    assert!(
        store
            .observation_request_predecessor_at(start, end)
            .is_err()
    );
}

#[test]
fn complete_request_chunks_require_a_readable_start() {
    for change in [
        "UPDATE entries SET event_json=json_remove(event_json,'$.timestamp') WHERE wire_sequence=?1",
        "UPDATE entries SET event_json=json_set(event_json,'$.timestamp','not-a-time') WHERE wire_sequence=?1",
    ] {
        let store = store();
        store.initialize(&[user_message("a", "原文")]).unwrap();
        let frozen = inspection_request_snapshot(&store, 0, "tools");
        store.open_request_turn(&frozen).unwrap();
        let start = store
            .commit_model_turn_start(&[], &frozen, Utc::now())
            .unwrap()
            .started
            .sequence;
        let read = |offset| {
            store.request_value_read_at(RequestFieldSource::Frozen(start), start, &[], offset, 256)
        };
        let next = read(0).unwrap().next_offset.unwrap();
        assert_eq!(store.lock().unwrap().execute(change, [start]).unwrap(), 1);
        assert!(read(next).is_err(), "{change}");
        assert!(store.load_request_snapshot(&frozen.request_id).is_err());
    }
}

#[test]
fn native_and_observed_requests_reject_a_start_with_conflicting_identity() {
    for change in [
        "UPDATE entries SET event_id=event_id||'-other' WHERE wire_sequence=?1",
        "UPDATE entries SET event_json=json_set(event_json,'$.event_id','other') WHERE wire_sequence=?1",
    ] {
        let store = store();
        store.initialize(&[]).unwrap();
        let frozen = inspection_request_snapshot(&store, 0, "tools");
        store.open_request_turn(&frozen).unwrap();
        let start = store
            .commit_model_turn_start(&[], &frozen, Utc::now())
            .unwrap()
            .started
            .sequence;
        assert_eq!(store.lock().unwrap().execute(change, [start]).unwrap(), 1);
        assert!(
            store.load_request_snapshot(&frozen.request_id).is_err(),
            "{change}"
        );
        assert!(
            store
                .request_value_read_at(RequestFieldSource::Frozen(start), start, &[], 0, 256)
                .is_err(),
            "{change}"
        );
    }
}

#[test]
fn history_reader_shares_full_ranges_until_a_writer_changes_the_store() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("session.sqlite");
    let id = ConversationId::generate();
    let writer = Session::open(id.clone(), &path).unwrap();
    writer.initialize(&[user_message("a", "原文")]).unwrap();
    let frozen = inspection_request_snapshot(&writer, 0, "frozen tools");
    writer.open_request_turn(&frozen).unwrap();
    let start = writer
        .commit_model_turn_start(&[], &frozen, Utc::now())
        .unwrap()
        .started
        .sequence;
    let reader = crate::sqlite::HistoryReader::default();
    let read = |through, offset| {
        reader.open(&id, &path)?.request_value_read_at(
            RequestFieldSource::Frozen(start),
            through,
            &[],
            offset,
            1024,
        )
    };
    BUILDS.with(|value| value.set(0));
    let first = read(start, 0).unwrap();
    let second = read(start, 512).unwrap();
    assert_eq!(&first.bytes[512..], &second.bytes[..512]);
    assert!(read(start - 1, 0).is_err());
    assert_eq!(read(start, 0).unwrap().bytes, first.bytes);
    assert_eq!(BUILDS.with(std::cell::Cell::get), 1);
    writer
        .append_canonical(&user_message("b", "newer"))
        .unwrap();
    assert_eq!(read(start, 0).unwrap().bytes, first.bytes);
    assert_eq!(BUILDS.with(std::cell::Cell::get), 2);
    let other = rusqlite::Connection::open(&path).unwrap();
    assert!(
        other
            .execute("DELETE FROM documents WHERE kind='tool-catalog'", [])
            .unwrap()
            > 0
    );
    assert!(read(start, 0).is_err());
}

#[test]
fn frozen_png_is_atomic_shared_across_forks_and_checked_on_restore() {
    use crate::sqlite::request::snapshot::load_request_snapshot_bounded;
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("images.sqlite");
    let id = ConversationId::generate();
    let store = Session::open(id.clone(), &path).unwrap();
    let (frozen, mut request) = frozen_fixture(&store);
    store
        .lock()
        .unwrap()
        .execute_batch(
            "CREATE TEMP TRIGGER damage_image AFTER INSERT ON documents WHEN NEW.kind='request'
         BEGIN SELECT RAISE(ABORT, 'interrupted request image transaction'); END;",
        )
        .unwrap();
    store.open_request_turn(&frozen).unwrap();
    assert!(
        store
            .commit_model_turn_start(&[], &frozen, Utc::now())
            .is_err()
    );
    {
        let cx = store.lock().unwrap();
        let count: usize = cx
            .query_row("SELECT count(*) FROM request_images", [], |row| row.get(0))
            .unwrap();
        assert_eq!(count, 0);
        cx.execute_batch("DROP TRIGGER damage_image").unwrap();
    }
    store
        .commit_model_turn_start(&[], &frozen, Utc::now())
        .unwrap();
    let lineage = store
        .read_lineage_cut(store.load_head().unwrap().revision)
        .unwrap();
    let child = ConversationId::generate();
    Session::create_fork(&path, &child, &lineage, 1).unwrap();
    let fork =
        Session::open_bound_existing(child, &path, rusqlite::OpenFlags::SQLITE_OPEN_READ_WRITE)
            .unwrap();
    let history = fork.projected_history().unwrap();
    let mut next = inspection_request_header(&fork, 0, "child");
    next.history_cut = history.cut.clone();
    next.invocation.clone_from(&request.invocation);
    request.tools.clone_from(&next.tool_definitions);
    request.messages = history.messages.to_vec().into();
    next.freeze_input(fork.conversation_id(), &request).unwrap();
    next.tool_associations =
        crate::model::occurrence::freeze_associations(&history, &next.request_id, &request, None)
            .unwrap();
    store
        .lock()
        .unwrap()
        .execute("UPDATE request_images SET png=zeroblob(length(png))", [])
        .unwrap();
    assert!(store.load_request_snapshot(&frozen.request_id).is_err());
    fork.open_request_turn(&next).unwrap();
    assert!(
        fork.commit_model_turn_start(&[], &next, Utc::now())
            .is_err()
    );
    store
        .lock()
        .unwrap()
        .execute("UPDATE request_images SET png=?1", [FROZEN_PNG])
        .unwrap();
    fork.commit_model_turn_start(&[], &next, Utc::now())
        .unwrap();
    assert_eq!(fork.load_request_snapshot(&next.request_id).unwrap(), next);
    drop(fork);
    drop(store);
    let store = Session::open(id, &path).unwrap();
    let cx = store.lock().unwrap();
    let rows: (usize, Vec<u8>) = cx
        .query_row("SELECT count(*), png FROM request_images", [], |row| {
            Ok((row.get(0)?, row.get(1)?))
        })
        .unwrap();
    assert_eq!(rows, (1, FROZEN_PNG.to_vec()));
    let manifests: usize = cx
        .query_row(
            "SELECT count(*) FROM documents WHERE kind='request'
         AND content->'$.snapshot.images'='{}'
         AND length(content->>'$.snapshot.image_digests.art_frozen_image')=64",
            [],
            |row| row.get(0),
        )
        .unwrap();
    assert_eq!(manifests, 2);
    let limit = serde_json::to_vec(&frozen).unwrap().len();
    let load = |bytes| {
        load_request_snapshot_bounded(&cx, store.conversation_id(), &frozen.request_id, bytes)
    };
    assert_eq!(load(limit).unwrap(), frozen);
    assert!(load(limit - 1).is_err());
    cx.execute("UPDATE request_images SET png=zeroblob(length(png))", [])
        .unwrap();
    assert!(load(limit).is_err());
    cx.execute("DELETE FROM request_images", []).unwrap();
    assert!(load(limit).is_err());
}

#[test]
fn a_tool_field_preserves_its_header_across_window_and_archive_reads() {
    let store = store();
    let (frozen, _) = frozen_fixture(&store);
    store.open_request_turn(&frozen).unwrap();
    let start = store
        .commit_model_turn_start(&[], &frozen, Utc::now())
        .unwrap()
        .started
        .sequence;
    let header = |field: &str, index: &str| {
        store
            .request_field_header_at(
                RequestFieldSource::Trace(start),
                start,
                &[field.to_owned(), index.to_owned()],
            )
            .unwrap()
    };
    let cold = header("messages", "@2");
    let full = read(&store, start, &[]);
    assert_eq!(
        full["messages"][2],
        read(&store, start, &["messages", "@2"])
    );
    assert_eq!(cold.collections.len(), 1);
    for (field, ordinal) in [("messages", "2"), ("messages", "@2"), ("@16", "@2")] {
        let warm = header(field, ordinal);
        assert_eq!(warm.path, [field, ordinal]);
        assert_eq!(cold.encoded_bytes, warm.encoded_bytes);
        assert_eq!(cold.collections.len(), warm.collections.len());
        assert_eq!(cold.value, warm.value);
    }
}
