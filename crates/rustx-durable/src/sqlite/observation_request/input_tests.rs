use super::frozen_read::BUILDS;
use crate::model::snapshot::RequestSnapshot;
use crate::sqlite::SqliteConversationStore;
use crate::sqlite::observation::tests::inspection::{
    inspection_request_header, inspection_request_snapshot,
};
use crate::store::observation::RequestFieldSource;

const FROZEN_PNG: &[u8] = &[
    137, 80, 78, 71, 13, 10, 26, 10, 0, 0, 0, 13, 73, 72, 68, 82, 0, 0, 0, 1, 0, 0, 0, 1, 8, 0, 0,
    0, 0, 58, 126, 155, 85, 0, 0, 0, 10, 73, 68, 65, 84, 120, 156, 99, 96, 0, 0, 0, 2, 0, 1, 72,
    175, 164, 113, 0, 0, 0, 0, 73, 69, 78, 68, 174, 66, 96, 130,
];
use crate::sqlite::test_support::{
    derived_enrichment_proposal, original_success_tool_result, store, user_message,
};
use crate::{CanonicalStore, ConversationStore, ObservationStore, ProjectionStore, RequestStore};
use chrono::Utc;
use rustx_types::message::content::{FileReference, ImageReference, TextBlock};
use rustx_types::message::types::{
    ContentBlockIndex, MessageBlock, ToolCallOccurrenceRef, ToolMessageBlock, UserContentBlock,
};
use rustx_types::model::input::{ModelInputMessage, RequestOnlyModelContext};
use rustx_types::model::projected::{
    CanonicalMessageRef, DerivedModelMessage, ModelVisibleMessage, ProjectedMessage,
    SemanticTransformation,
};
use rustx_types::model::structured::{
    PreparedResponseSchema, ResponseSchema, StructuredOutputStrategy,
};
use rustx_types::model::types::ModelRequest;
use rustx_types::runtime::identity::{ArtifactId, MessageId};
use rustx_types::tools::types::{
    ManagedOutputContinuation, ModelToolResultContent, ToolExecutionStatus, ToolResultContent,
};
use serde_json::{Value, json};

fn read(store: &SqliteConversationStore, start: u64, path: &[&str]) -> Value {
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
            return serde_json::from_slice(&bytes).unwrap();
        }
        assert_eq!(chunk.next_offset, Some(bytes.len() as u64));
    }
}

fn history(store: &SqliteConversationStore, image: &ImageReference) -> ModelInputMessage {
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

fn frozen_fixture(store: &SqliteConversationStore) -> (RequestSnapshot, ModelRequest) {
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
        .insert(rustx_types::model::capabilities::Modality::Image);
    frozen.invocation.capabilities.image_budget =
        Some(rustx_types::model::images::ImageRequestBudget::default());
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
            rustx_types::model::images::FrozenImage::new(FROZEN_PNG.to_vec()).unwrap(),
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
        prompt_fallback_authorization:
            rustx_types::model::types::PromptFallbackAuthorization::default(),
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
    let store = SqliteConversationStore::open(
        rustx_types::runtime::identity::ConversationId::generate(),
        &path,
    )
    .unwrap();
    store
        .initialize(&[user_message("original", "committed input")])
        .unwrap();
    let frozen = inspection_request_snapshot(&store, 0, "original catalog");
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
            .execute(
                "DELETE FROM document_revisions WHERE kind='tool-catalog'",
                []
            )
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
                use rustx_types::tools::types::ModelToolResultPart;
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

fn message_descriptors(store: &SqliteConversationStore, start: u64) -> Vec<Value> {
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
    assert_eq!(BUILDS.with(std::cell::Cell::get), 1);
    store
        .append_canonical(&user_message("later", "another input"))
        .unwrap();
    assert_eq!(read(&store, start, &["messages", "0", "blocks"]), blocks);
    assert_eq!(BUILDS.with(std::cell::Cell::get), 2);
}

#[test]
fn frozen_png_is_atomic_shared_across_forks_and_checked_on_restore() {
    use crate::sqlite::request::snapshot::load_request_snapshot_bounded;
    use rustx_types::runtime::identity::ConversationId;
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("images.sqlite");
    let id = ConversationId::generate();
    let store = SqliteConversationStore::open(id.clone(), &path).unwrap();
    let (frozen, mut request) = frozen_fixture(&store);
    store.lock().unwrap().execute_batch(
        "CREATE TEMP TRIGGER damage_image AFTER INSERT ON document_revisions WHEN NEW.kind='request'
         BEGIN UPDATE request_images SET png=zeroblob(length(png)); END;"
    ).unwrap();
    assert!(
        store
            .commit_model_turn_start(&[], &frozen, Utc::now())
            .is_err()
    );
    {
        let cx = store.lock().unwrap();
        assert_eq!(
            cx.query_row("SELECT count(*) FROM request_images", [], |row| row
                .get::<_, usize>(0))
                .unwrap(),
            0
        );
        cx.execute_batch("DROP TRIGGER damage_image").unwrap();
    }
    store
        .commit_model_turn_start(&[], &frozen, Utc::now())
        .unwrap();
    let lineage = store
        .read_lineage_cut(store.load_head().unwrap().revision)
        .unwrap();
    let child = ConversationId::generate();
    SqliteConversationStore::create_fork(&path, &child, &lineage, 1).unwrap();
    let fork = SqliteConversationStore::open_bound_existing(
        child,
        &path,
        rusqlite::OpenFlags::SQLITE_OPEN_READ_WRITE,
    )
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
    let store = SqliteConversationStore::open(id, &path).unwrap();
    let cx = store.lock().unwrap();
    let rows: (usize, Vec<u8>) = cx
        .query_row("SELECT count(*), png FROM request_images", [], |row| {
            Ok((row.get(0)?, row.get(1)?))
        })
        .unwrap();
    assert_eq!(rows, (1, FROZEN_PNG.to_vec()));
    let manifests: usize = cx
        .query_row(
            "SELECT count(*) FROM document_revisions WHERE kind='request'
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
