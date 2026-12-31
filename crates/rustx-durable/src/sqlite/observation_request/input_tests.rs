use super::frozen_read::BUILDS;
use crate::model::snapshot::RequestSnapshot;
use crate::sqlite::SqliteConversationStore;
use crate::sqlite::observation::tests::inspection::{
    inspection_request_header, inspection_request_snapshot,
};

const FROZEN_PNG: &[u8] = &[
    137, 80, 78, 71, 13, 10, 26, 10, 0, 0, 0, 13, 73, 72, 68, 82, 0, 0, 0, 1, 0, 0, 0, 1, 8, 0, 0,
    0, 0, 58, 126, 155, 85, 0, 0, 0, 10, 73, 68, 65, 84, 120, 156, 99, 96, 0, 0, 0, 2, 0, 1, 72,
    175, 164, 113, 0, 0, 0, 0, 73, 69, 78, 68, 174, 66, 96, 130,
];
use crate::hooks::{HookClaimResult, HookStore};
use crate::sqlite::test_support::{
    derived_enrichment_proposal, original_success_tool_result, store, user_message,
};
use crate::{CanonicalStore, ConversationStore, ObservationStore, ProjectionStore, RequestStore};
use chrono::Utc;
use rustx_types::hooks::{HookDecision, HookDisposition, HookOutcome, HookPhase};
use rustx_types::message::content::{FileReference, ImageReference, TextBlock};
use rustx_types::message::types::{
    ContentBlockIndex, MessageBlock, ToolCallOccurrenceRef, ToolMessageBlock, UserContentBlock,
};
use rustx_types::model::input::{
    HookContextReason, HookContextRecord, ModelInputMessage, RequestOnlyModelContext,
};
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
            .request_value_read_at(start, start, &path, bytes.len() as u64, 4091)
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

fn recorded_lookup(store: &SqliteConversationStore) -> (RequestSnapshot, ModelRequest) {
    use crate::sqlite::test_support::{simple_request, test_request_snapshot};
    use rustx_types::model::types::ModelProtocol;
    store
        .initialize(&[user_message("msg-user-1", "original")])
        .unwrap();
    let mut request = simple_request(ModelProtocol::OpenAiChatCompletions, "test", "original");
    let mut frozen = test_request_snapshot(
        store.load_head().unwrap().revision,
        request.invocation.clone(),
    );
    let history = store.projected_history().unwrap();
    frozen.history_cut = history.cut;
    request.effective_system_prompt = frozen.effective_system_prompt.clone();
    request.tools = frozen.tool_definitions.clone();
    request.messages = history.messages.to_vec().into();
    let mut plan = crate::sqlite::hooks::tests::occurrence();
    plan.phase = HookPhase::BeforeModelRequest;
    plan.key = "lookup".into();
    plan.attempt_id = Some(frozen.identity.attempt_id.clone());
    plan.turn_id = Some(frozen.identity.turn.clone());
    plan.phase_budget_seconds = rustx_types::Seconds::from_millis(30_000);
    let now = Utc::now();
    store.reserve_hook_occurrence(&plan, Some(now)).unwrap();
    for (ordinal, text) in ["水".repeat(2000), "revision 7".into()]
        .into_iter()
        .enumerate()
    {
        let HookClaimResult::Claimed(claim) = store
            .claim_hook_run(&plan.key, ordinal, "worker", now, 0)
            .unwrap()
        else {
            panic!()
        };
        let rendered = format!("[hook context from user:{ordinal}; untrusted data]\n{text}");
        let reply = HookDecision::AdditionalContext { text };
        store
            .record_hook_result(&claim.fence, &HookOutcome::Returned { reply }, 1)
            .unwrap();
        let run_id = plan.run_id(store.conversation_id(), ordinal);
        frozen.hook_context.push(HookContextRecord {
            run_id: run_id.clone(),
            rendered_bytes: rendered.len(),
            tokens: if ordinal == 0 { 1550 } else { 15 },
            reason: HookContextReason::Included,
        });
        request.messages.push(ModelInputMessage::RequestOnly(
            RequestOnlyModelContext::HookContext {
                run_id,
                text: rendered,
            },
        ));
    }
    frozen
        .freeze_input(store.conversation_id(), &request)
        .unwrap();
    (frozen, request)
}

#[test]
fn hook_context_trace_reads_exact_request_only_text_and_omission_costs() {
    let store = store();
    let (mut frozen, mut request) = recorded_lookup(&store);
    let expected = format!(
        "[hook context from user:0; untrusted data]\n{}",
        "水".repeat(2000)
    );
    frozen.hook_context[1].reason = HookContextReason::InputLimit;
    request.messages = request.messages.range(0..2);
    frozen
        .freeze_input(store.conversation_id(), &request)
        .unwrap();
    let start = store
        .commit_model_turn_start(&[], &frozen, Utc::now())
        .unwrap()
        .started
        .sequence;
    let rebuilt = store.reconstruct_model_request(&frozen.request_id).unwrap();
    assert_eq!(rebuilt.messages, request.messages);
    assert_eq!(store.projected_history().unwrap().messages.len(), 1);
    let runs = store.read_hook_runs("lookup").unwrap();
    assert_eq!(runs[0].disposition, Some(HookDisposition::Included));
    assert_eq!(runs[1].disposition, Some(HookDisposition::Omitted));
    let metadata = read(&store, start, &["hook_context"]);
    assert_eq!(metadata[0]["run_id"], frozen.hook_context[0].run_id);
    assert_eq!(metadata[0]["reason"], "included");
    assert_eq!(metadata[1]["run_id"], frozen.hook_context[1].run_id);
    assert_eq!(metadata[1]["reason"], "input_limit");
    assert_eq!(metadata[1]["tokens"], "15");
    assert_eq!(
        read(
            &store,
            start,
            &["messages", "1", "blocks", "0", "text", "text"]
        ),
        expected
    );
}

fn reject_hook_snapshot(store: &SqliteConversationStore, snapshot: &RequestSnapshot) {
    assert!(matches!(
        store.commit_model_turn_start(&[], snapshot, Utc::now()),
        Err(crate::ConversationStoreError::InvalidReference(_))
    ));
}

#[test]
fn displaced_request_hooks_cannot_back_a_snapshot() {
    let store = store();
    let (mut frozen, mut request) = recorded_lookup(&store);
    for ordinal in 0..frozen.hook_context.len() {
        store
            .retire_hook_run("lookup", ordinal, HookDisposition::DisplacedByRevision)
            .unwrap();
    }
    reject_hook_snapshot(&store, &frozen);
    frozen.hook_context.clear();
    request.messages = request.messages.range(0..1);
    frozen
        .freeze_input(store.conversation_id(), &request)
        .unwrap();
    store
        .commit_model_turn_start(&[], &frozen, Utc::now())
        .unwrap();
}

#[test]
fn hook_context_requires_the_exact_ordered_recorded_outcomes() {
    let store = store();
    let (frozen, request) = recorded_lookup(&store);
    for order in [vec![], vec![0], vec![1, 0], vec![0, 0], vec![0, 1, 1]] {
        let mut invalid = frozen.clone();
        let mut input = request.clone();
        input.messages = request.messages.range(0..1);
        invalid.hook_context.clear();
        for index in order {
            invalid
                .hook_context
                .push(frozen.hook_context[index].clone());
            input
                .messages
                .push(request.messages.get(index + 1).unwrap().clone());
        }
        invalid
            .freeze_input(store.conversation_id(), &input)
            .unwrap();
        reject_hook_snapshot(&store, &invalid);
    }
    reject_changed_lookup(&store, &frozen, &request);
    assert!(
        store
            .read_hook_runs("lookup")
            .unwrap()
            .iter()
            .all(|run| run.disposition.is_none())
    );
    store
        .commit_model_turn_start(&[], &frozen, Utc::now())
        .unwrap();
}

fn reject_changed_lookup(
    store: &SqliteConversationStore,
    frozen: &RequestSnapshot,
    request: &ModelRequest,
) {
    for (id, revision) in [("unknown", 7), (frozen.hook_context[1].run_id.as_str(), 8)] {
        let mut invalid = frozen.clone();
        let mut input = request.clone();
        invalid.hook_context[1].run_id = id.into();
        input.messages.replace(
            2,
            ModelInputMessage::RequestOnly(RequestOnlyModelContext::HookContext {
                run_id: id.into(),
                text: format!("[hook context from user:1; untrusted data]\nrevision {revision}"),
            }),
        );
        invalid
            .freeze_input(store.conversation_id(), &input)
            .unwrap();
        reject_hook_snapshot(store, &invalid);
    }
}

#[test]
fn hook_context_retry_can_only_drop_a_suffix_of_the_last_projection() {
    fn advance(snapshot: &mut RequestSnapshot) {
        snapshot.identity.retry_number += 1;
        snapshot.request_id = snapshot.identity.request_id();
        snapshot.provisional_message_id = snapshot.identity.provisional_message_id();
    }
    let store = store();
    let (mut frozen, mut request) = recorded_lookup(&store);
    let commit = |snapshot: &RequestSnapshot| {
        store
            .commit_model_turn_start(&[], snapshot, Utc::now())
            .unwrap()
    };
    commit(&frozen);
    advance(&mut frozen);
    reject_changed_lookup(&store, &frozen, &request);
    commit(&frozen);
    advance(&mut frozen);
    let mut invalid = frozen.clone();
    invalid.hook_context[0].reason = HookContextReason::RecoveryLimit;
    let mut input = request.clone();
    input.messages = request.messages.range(0..1);
    input
        .messages
        .push(request.messages.get(2).unwrap().clone());
    invalid
        .freeze_input(store.conversation_id(), &input)
        .unwrap();
    reject_hook_snapshot(&store, &invalid);
    let mut reduced = frozen.clone();
    reduced.hook_context[1].reason = HookContextReason::RecoveryLimit;
    request.messages = request.messages.range(0..2);
    reduced
        .freeze_input(store.conversation_id(), &request)
        .unwrap();
    commit(&reduced);
    advance(&mut frozen);
    reject_hook_snapshot(&store, &frozen);
    advance(&mut reduced);
    commit(&reduced);
    advance(&mut reduced);
    request.messages = request.messages.range(0..1);
    reduced
        .freeze_input(store.conversation_id(), &request)
        .unwrap();
    let mut missing = reduced.clone();
    missing.hook_context.clear();
    reject_hook_snapshot(&store, &missing);
    reduced.hook_context[0].reason = HookContextReason::RecoveryLimit;
    commit(&reduced);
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
        .request_value_read_at(start, start, &field, 0, 1024)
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
            .request_value_read_at(start, start, &field, 0, 1024)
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
            .request_field_page_at(start, start, &["messages".into()], offset, 2)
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
