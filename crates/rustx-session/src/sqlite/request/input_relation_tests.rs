use super::*;
use crate::ModelTurnStartCommit;
use crate::observation::RequestFieldSource;
use crate::sqlite::bounded_work_tests::freeze_native_input;
use crate::sqlite::test_support::{
    checkpoint_commit_fixture, checkpoint_fixture, progress_request_snapshot, store, user_message,
};
use crate::sqlite::{RequestStartFaultOperation, Session};
use chrono::Utc;
use rustx_identity::{ConversationId, MessageId, ToolCallId, ToolId};
use rustx_model::context::checkpoint::{CheckpointCandidate, CheckpointMessage};
use rustx_model::input::ModelInputMessage;
use rustx_model::selected_input::{SelectedInputManifest, take_hash_work, take_prefix_work};
use rustx_model::structured::{PreparedResponseSchema, ResponseSchema, StructuredOutputStrategy};
use rustx_model::types::ModelRequest;
use rustx_transcript::message::types::{
    AssistantContentBlock, AssistantMessageBlock, MessageBlock,
};
use serde_json::{Value, json};

fn snapshot(store: &Session, attempt: &str, retry: u32) -> RequestSnapshot {
    progress_request_snapshot(
        attempt,
        "1",
        retry,
        store.load_head().unwrap().revision,
        vec![],
    )
}

fn selected(store: &Session, attempt: &str) -> RequestSnapshot {
    let mut request = snapshot(store, attempt, 0);
    freeze_native_input(store, &mut request);
    request
}

fn finish(store: &Session, request: &RequestSnapshot) {
    crate::sqlite::test_support::complete_fixture_request(store, &request.identity);
    crate::sqlite::test_support::response_complete(store, &request.identity.attempt_id);
}
fn fresh(store: &Session, request: &RequestSnapshot) -> ModelTurnStartCommit {
    store.open_request_turn(request).unwrap();
    start(store, request)
}

fn start(store: &Session, request: &RequestSnapshot) -> ModelTurnStartCommit {
    store
        .commit_model_turn_start(&[], request, Utc::now())
        .unwrap()
}

fn reject_duplicate(store: &Session, request: &RequestSnapshot) {
    let before = store.event_high_watermark().unwrap();
    assert!(matches!(
        store.commit_model_turn_start(&[], request, Utc::now()),
        Err(StoreError::InvalidReference(message)) if message.contains("already has Journal evidence")
    ));
    assert_eq!(store.event_high_watermark().unwrap(), before);
}

fn document(store: &Session, request: &RequestSnapshot) -> Option<Value> {
    let connection = store.lock().unwrap();
    let json: Option<String> = connection
        .query_row(
            "SELECT content FROM request_documents WHERE key=?1",
            [request.request_id.as_str()],
            |row| row.get(0),
        )
        .optional()
        .unwrap();
    json.map(|json| serde_json::from_str(&json).unwrap())
}

fn relation(store: &Session, request: &RequestSnapshot) -> Value {
    document(store, request).unwrap()["summary"]["input_relation"].clone()
}

fn retry(request: &RequestSnapshot) -> RequestSnapshot {
    let mut retry = request.clone();
    retry.identity.retry_number += 1;
    retry.request_id = retry.identity.request_id();
    retry.provisional_message_id = retry.identity.provisional_message_id();
    retry
}

#[test]
fn request_input_relation_is_frozen_at_each_primary_start() {
    let store = store();
    store.initialize(&[user_message("seed", "seed")]).unwrap();
    let first = selected(&store, "first");
    let first_start = fresh(&store, &first).started.sequence;
    assert_eq!(
        relation(&store, &first),
        json!({"action":"independent","reason":"first"})
    );

    store
        .append_canonical_batch(&[user_message("next", "next")])
        .unwrap();
    let second = selected(&store, "second");
    finish(&store, &first);
    let second_start = fresh(&store, &second).started.sequence;
    assert_eq!(
        relation(&store, &second),
        json!({"action":"append","start_ordinal":1})
    );
    assert_eq!(
        document(&store, &second).unwrap()["predecessor"],
        first.request_id.as_str()
    );

    reject_duplicate(&store, &first);
    assert_eq!(
        store.read_events(Some(first_start - 1), 1).unwrap().events[0].sequence,
        first_start
    );
    store.fail_request_for_retry(&second).unwrap();
    let retry = retry(&second);
    store.arm_request_start_fault_script([RequestStartFaultOperation::AfterCompletionInsert]);
    assert!(
        store
            .commit_model_turn_start(&[], &retry, Utc::now())
            .is_err()
    );
    assert!(document(&store, &retry).is_none());

    let retry_start = start(&store, &retry).started.sequence;
    assert_eq!(relation(&store, &retry), json!({"action":"reuse"}));
    assert_eq!(
        document(&store, &retry).unwrap()["predecessor"],
        second.request_id.as_str()
    );
    assert_eq!(
        store
            .observation_request_summary_at(retry_start, retry_start)
            .unwrap()
            .unwrap()
            .input_relation,
        TraceRequestInputRelation::Reuse
    );
    assert!(retry_start > second_start);
}

#[test]
fn predecessor_evidence_follows_the_connection_and_is_replaced_by_the_next_start() {
    let store = store();
    store.initialize(&[user_message("seed", "seed")]).unwrap();
    let first = selected(&store, "active");
    fresh(&store, &first);
    let previous = Arc::downgrade(
        store
            .conn
            .available
            .lock()
            .unwrap()
            .primary_input
            .as_ref()
            .unwrap(),
    );
    let next = retry(&first);
    store.fail_request_for_retry(&first).unwrap();
    start(&store, &next);
    assert_eq!(relation(&store, &next), json!({"action":"reuse"}));
    assert!(previous.upgrade().is_none());
    let latest = Arc::downgrade(
        store
            .conn
            .available
            .lock()
            .unwrap()
            .primary_input
            .as_ref()
            .unwrap(),
    );
    drop(store);
    assert!(latest.upgrade().is_none());
}

fn compaction_candidate(store: &Session, retired: usize) -> CheckpointCandidate {
    let mut candidate = checkpoint_fixture(store, "used-summary", retired, "compressed input");
    let CheckpointMessage::Derived(summary) = &mut candidate.items.first_mut().unwrap().message
    else {
        panic!("expected summary")
    };
    let ProjectedMessage::User { kind, .. } = &mut summary.message else {
        panic!("expected context")
    };
    *kind = ProjectedUserKind::CompactionContext;
    candidate
}

#[test]
fn cold_observation_request_after_compaction_keeps_only_one_copy_of_the_tail() {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("after-compaction.sqlite");
    let conversation = ConversationId::generate();
    let open = || Session::open(conversation.clone(), &path).unwrap();
    let store = open();
    let messages: Vec<_> = (0..16)
        .map(|i| user_message(&format!("item-{i}"), "archive"))
        .collect();
    store.initialize(&messages).unwrap();
    let candidate = compaction_candidate(&store, 4);
    store
        .commit_projection(checkpoint_commit_fixture(&store, candidate, None))
        .unwrap();
    store
        .append_canonical(&user_message("new", "after compaction"))
        .unwrap();
    let frozen = selected(&store, "cold");
    drop(store);
    let store = open();
    let start = fresh(&store, &frozen).started.sequence;
    assert!(document(&store, &frozen).unwrap()["input"].is_object());
    drop(store);
    let store = open();
    assert_eq!(
        store.load_request_snapshot(&frozen.request_id).unwrap(),
        frozen
    );
    let page = store
        .request_field_page_at(
            RequestFieldSource::Trace(start),
            start,
            &["messages".into()],
            12,
            2,
        )
        .unwrap();
    assert_eq!(page.total, 14);
    assert_eq!(page.fields[0].value["message_id"], "item-15");
    assert_eq!(page.fields[1].value["message_id"], "new");
}

#[test]
fn compaction_keeps_new_inbound_visible_even_when_installed_after_adoption() {
    let store = store();
    store
        .initialize(&[user_message("a", "a"), user_message("b", "b")])
        .unwrap();
    let before = selected(&store, "before");
    fresh(&store, &before);
    finish(&store, &before);
    let accepted = store
        .accept_inbound(crate::sqlite::test_support::draft("new question"))
        .unwrap();
    store.adopt_pending_batch(accepted.sequence, None).unwrap();
    let candidate = compaction_candidate(&store, 1);
    store
        .commit_projection(checkpoint_commit_fixture(&store, candidate, None))
        .unwrap();
    let sequence = fresh(&store, &selected(&store, "after")).started.sequence;
    let page = store
        .request_field_page_at(
            RequestFieldSource::Frozen(sequence),
            sequence,
            &["messages".into()],
            0,
            3,
        )
        .unwrap();
    assert_eq!(page.total, 3);
    assert_eq!(page.fields[0].value["retained_count"], 1);
    assert_eq!(page.fields[1].value["message_id"], "b");
}

#[test]
fn compaction_adoption_survives_a_cold_open_and_requires_a_committed_request() {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("conversation.sqlite");
    let conversation = ConversationId::generate();
    let store = Session::open(conversation.clone(), &path).unwrap();
    store
        .initialize(&[
            user_message("a", "a"),
            user_message("b", "b"),
            user_message("c", "c"),
        ])
        .unwrap();
    let before = selected(&store, "before");
    fresh(&store, &before);
    finish(&store, &before);

    let candidate = compaction_candidate(&store, 2);
    let completed = store
        .commit_projection(checkpoint_commit_fixture(&store, candidate, None))
        .unwrap();
    assert!(document(&store, &before).unwrap()["summary"]["compaction_adoption"].is_null());
    let abandoned = selected(&store, "abandoned");
    let mut missing_summary = selected(&store, "same-activation-omitted-summary");
    let tail = store.load_messages(&[MessageId::new("c")]).unwrap();
    let mut model = missing_summary.reconstruct_from_canonical(&tail).unwrap();
    assert_eq!(model.messages.len(), 2);
    let scope = store.conversation_id();
    let selected_tail = SelectedInputManifest::from_messages(scope, model.messages.iter().skip(1));
    model.messages = selected_tail.messages();
    missing_summary
        .freeze_selected_input(scope, &model, &selected_tail)
        .unwrap();
    assert!(missing_summary.selected_fingerprint_matches());
    assert_eq!(missing_summary.history_cut, abandoned.history_cut);
    assert!(
        matches!(store.commit_model_turn_start(&[], &missing_summary, Utc::now()),
        Err(StoreError::InvalidReference(reason)) if reason.contains("selection omits or adds historical/core items"))
    );
    assert!(document(&store, &missing_summary).is_none());
    assert!(document(&store, &abandoned).is_none());
    store.open_request_turn(&abandoned).unwrap();
    store.arm_request_start_fault_script([RequestStartFaultOperation::AfterSnapshotInsert]);
    assert!(
        store
            .commit_model_turn_start(&[], &abandoned, Utc::now())
            .is_err()
    );
    assert!(document(&store, &abandoned).is_none());
    crate::sqlite::test_support::response_complete(&store, &abandoned.identity.attempt_id);
    drop(store);

    let store = Session::open(conversation, &path).unwrap();
    store
        .append_canonical_batch(&[user_message("fresh", "new question")])
        .unwrap();
    let adopted = selected(&store, "adopted");
    let started = fresh(&store, &adopted).started;
    assert!(started.sequence > completed.completed.sequence);
    assert_eq!(
        started.attempt_id.as_ref(),
        Some(&adopted.identity.attempt_id)
    );
    assert_eq!(started.turn_id.as_ref(), Some(&adopted.identity.turn));
    let adopted_document = document(&store, &adopted).unwrap();
    assert_eq!(adopted_document["predecessor"], before.request_id.as_str());
    assert_eq!(
        adopted_document["summary"]["input_relation"],
        json!({"action":"independent","reason":"unconfirmed"})
    );
    assert_eq!(
        adopted_document["summary"]["compaction_adoption"],
        json!({"checkpoint_id":"used-summary","summary_ordinal":0})
    );
    reject_duplicate(&store, &adopted);
    let retry = retry(&adopted);
    store.fail_request_for_retry(&adopted).unwrap();
    let retried = start(&store, &retry).started;
    assert_eq!(relation(&store, &retry), json!({"action":"reuse"}));
    assert!(document(&store, &retry).unwrap()["summary"]["compaction_adoption"].is_null());
    for sequence in [started.sequence, retried.sequence] {
        let page = store
            .request_field_page_at(
                RequestFieldSource::Frozen(sequence),
                sequence,
                &["messages".into()],
                0,
                3,
            )
            .unwrap();
        assert_eq!(page.fields[0].value["compaction_summary"], true);
        assert_eq!(page.fields[0].value["role"], "user");
        assert_eq!(
            page.fields[0]
                .value
                .get("retained_count")
                .and_then(Value::as_u64),
            (sequence == started.sequence).then_some(1)
        );
        assert!(page.fields[1].value.get("compaction_summary").is_none());
        assert_eq!(page.fields[2].value["message_id"], "fresh");
    }
}

fn freeze_with_headers(store: &Session, request: &mut RequestSnapshot) {
    let history = store.projected_history().unwrap();
    request.history_cut = history.cut;
    let model = ModelRequest {
        invocation: request.invocation.clone(),
        effective_system_prompt: request.effective_system_prompt.clone(),
        tools: request.tool_definitions.clone(),
        response_schema: request.response_schema.clone(),
        messages: history.messages,
        images: ResolvedImages::new(),
        response_byte_limit: None,
        prompt_fallback_authorization: rustx_model::types::PromptFallbackAuthorization::default(),
        continuation: None,
        continuation_source: None,
    };
    request
        .freeze_selected_input(store.conversation_id(), &model, &history.input_manifest)
        .unwrap();
}

#[test]
fn exact_headers_separate_visible_data_from_configuration_identity() {
    use rustx_identity::{ContextContributorIdentity, NativeContextContributor};
    use rustx_transcript::context::assembly::{AcceptedSystemSection, SystemSectionLane};
    use rustx_transcript::tools::types::ModelToolDefinition;

    let store = store();
    store.initialize(&[user_message("seed", "seed")]).unwrap();
    let mut first = snapshot(&store, "first", 0);
    first.tool_definitions = vec![ModelToolDefinition {
        id: ToolId::new("test-tool"),
        name: "Tool".into(),
        description: String::new(),
        input_schema: json!({"type":"number","default":-0.0}).into(),
    }];
    freeze_with_headers(&store, &mut first);
    let first_start = fresh(&store, &first).started.sequence;

    let mut new_configuration = retry(&first);
    new_configuration.invocation.model = "other-model".into();
    new_configuration
        .system_sections
        .push(AcceptedSystemSection {
            lane: SystemSectionLane::WorkspaceInstructions,
            contributor: ContextContributorIdentity::Native(
                NativeContextContributor::WorkspaceInstructions,
            ),
            content: "different source metadata".into(),
        });
    freeze_with_headers(&store, &mut new_configuration);
    store.fail_request_for_retry(&first).unwrap();
    start(&store, &new_configuration);
    assert_eq!(
        relation(&store, &new_configuration),
        json!({"action":"reuse"})
    );

    let mut new_catalog = retry(&new_configuration);
    new_catalog.tool_definitions[0].input_schema = json!({"type":"number","default":0.0}).into();
    freeze_with_headers(&store, &mut new_catalog);
    store.fail_request_for_retry(&new_configuration).unwrap();
    let catalog_document = start(&store, &new_catalog);
    let changed = json!({"action":"independent","reason":"header_changed"});
    assert_eq!(relation(&store, &new_catalog), changed);
    let current = store
        .observation_request_summary_at(
            catalog_document.started.sequence,
            catalog_document.started.sequence,
        )
        .unwrap()
        .unwrap();
    let original = store
        .observation_request_summary_at(first_start, first_start)
        .unwrap()
        .unwrap();
    assert_eq!(current.tools_digest, original.tools_digest);

    let schema = |zero| {
        PreparedResponseSchema {
        schema: ResponseSchema::new(
            "answer".into(),
            json!({"type":"object","properties":{"value":{"type":"number","enum":[zero]}},"required":["value"],"additionalProperties":false}),
            128,
        ).unwrap(),
        strategy: StructuredOutputStrategy::Prompt,
    }
    };
    let mut new_schema = retry(&new_catalog);
    new_schema.response_schema = Some(schema(-0.0));
    freeze_with_headers(&store, &mut new_schema);
    store.fail_request_for_retry(&new_catalog).unwrap();
    start(&store, &new_schema);
    assert_eq!(relation(&store, &new_schema), changed);

    let mut changed_schema = retry(&new_schema);
    changed_schema.response_schema = Some(schema(0.0));
    assert_eq!(new_schema.response_schema, changed_schema.response_schema);
    freeze_with_headers(&store, &mut changed_schema);
    store.fail_request_for_retry(&new_schema).unwrap();
    start(&store, &changed_schema);
    assert_eq!(relation(&store, &changed_schema), changed);
    let exact_retry = retry(&changed_schema);
    store.fail_request_for_retry(&changed_schema).unwrap();
    start(&store, &exact_retry);
    assert_eq!(relation(&store, &exact_retry), json!({"action":"reuse"}));

    let mut new_prompt = retry(&exact_retry);
    new_prompt.effective_system_prompt.push('\n');
    freeze_with_headers(&store, &mut new_prompt);
    store.fail_request_for_retry(&exact_retry).unwrap();
    start(&store, &new_prompt);
    assert_eq!(relation(&store, &new_prompt), changed);
}

fn headers() -> InputHeaders {
    InputHeaders {
        prompt: [0; 32],
        catalog: String::new(),
        response_schema: None,
    }
}

fn evidence(request: &RequestSnapshot) -> CommittedInput {
    CommittedInput {
        sequence: 1,
        request_id: request.request_id.clone(),
        root: request.input.root.clone(),
        images: request.images.clone(),
        headers: headers(),
        prompt_digest: String::new(),
        version: None,
    }
}

fn compare(current: &RequestSnapshot, prior: &CommittedInput) -> TraceRequestInputRelation {
    input_relation(
        current,
        &headers(),
        Some(prior.request_id.as_str()),
        Some(prior),
    )
}

fn projected(manifest: &SelectedInputManifest) -> Vec<String> {
    manifest
        .messages()
        .iter()
        .map(|message| serde_json::to_string(&message.view().model_visible().unwrap()).unwrap())
        .collect()
}

fn assistant(zero: f64) -> ModelInputMessage {
    ModelInputMessage::Canonical(MessageBlock::Assistant(AssistantMessageBlock {
        id: MessageId::new("same-id"),
        aborted: false,
        content: vec![AssistantContentBlock::ToolCall(
            rustx_transcript::tools::types::ToolCall {
                id: ToolCallId::new("same-call"),
                tool_id: ToolId::new("same-tool"),
                name: "Tool".into(),
                arguments: json!({"zero":zero}),
                arguments_error: None,
            },
        )],
    }))
}

#[test]
fn cold_checkpoint_selection_preserves_the_exact_tool_json() {
    for compact in [false, true] {
        let ordered = json!({"first": 1, "last": 2});
        check_tool_json(compact, ordered.clone(), ordered.clone());
        check_tool_json(compact, ordered, json!({"last": 2, "first": 1}));
        check_tool_json(compact, json!({"zero": 0.0}), json!({"zero": -0.0}));
    }
}

fn install_tool_checkpoint(store: &Session, compact: bool, before: Value) {
    use rustx_model::context::checkpoint::{
        CheckpointBlockIndex, CheckpointCallCoordinate, CheckpointMessageOccurrence,
    };
    use rustx_model::projected::{CanonicalMessageRef, DerivedModelMessage};
    use rustx_transcript::message::types::{
        ContentBlockIndex, ToolCallOccurrenceRef, ToolMessageBlock,
    };
    use rustx_transcript::tools::types::ToolResultContent;
    let ModelInputMessage::Canonical(call) = assistant(1.0) else {
        unreachable!()
    };
    let mut result = crate::sqlite::test_support::success_result("test");
    result.content = vec![ToolResultContent::Json { value: before }];
    let tool = MessageBlock::Tool(ToolMessageBlock {
        id: MessageId::new("result"),
        occurrence: ToolCallOccurrenceRef::new(
            MessageId::new("same-id"),
            ContentBlockIndex::new(0),
        ),
        tool_call_id: ToolCallId::new("same-call"),
        tool_id: ToolId::new("same-tool"),
        result: result.into(),
    });
    store
        .initialize(&[
            user_message("retired", "retired"),
            call,
            tool.clone(),
            user_message("after", "after"),
        ])
        .unwrap();
    let mut candidate = if compact {
        compaction_candidate(store, 1)
    } else {
        checkpoint_fixture(store, "noncompact", 1, "context")
    };
    let mut items = candidate
        .items
        .iter()
        .map(|i| i.unwrap().into_owned())
        .collect::<Vec<_>>();

    items[2].result_call = Some(CheckpointCallCoordinate {
        message: CheckpointMessageOccurrence {
            checkpoint_id: candidate.checkpoint_id.clone(),
            item_index: 1,
        },
        block: CheckpointBlockIndex(0),
    });
    items[2].message = CheckpointMessage::Derived(Box::new(DerivedModelMessage {
        message: ProjectedMessage::from(&tool),
        sources: [CanonicalMessageRef::of(store.conversation_id(), &tool)].into(),
        checkpoint_sources: [].into(),
        transformations: vec![],
    }));
    candidate.items = items.try_into().unwrap();
    store
        .commit_projection(checkpoint_commit_fixture(store, candidate, None))
        .unwrap();
    store
        .append_canonical(&user_message("last", "last"))
        .unwrap();
}

fn check_tool_json(compact: bool, before: Value, after: Value) {
    use rustx_transcript::tools::types::ToolResultContent;
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("test.sqlite");
    let conversation = ConversationId::generate();
    let open = || Session::open(conversation.clone(), &path).unwrap();
    let store = open();
    install_tool_checkpoint(&store, compact, before);
    let mut request = selected(&store, "derived");
    let history = store.projected_history().unwrap();
    let mut model = ModelRequest {
        response_schema: None,
        response_byte_limit: None,
        prompt_fallback_authorization: rustx_model::types::PromptFallbackAuthorization::default(),
        continuation_source: None,
        images: request.images.clone(),
        invocation: request.invocation.clone(),
        messages: history.messages.clone(),
        tools: request.tool_definitions.clone(),
        effective_system_prompt: request.effective_system_prompt.clone(),
        continuation: request.continuation.clone(),
    };
    let ModelInputMessage::Derived(derived) = model.messages.iter_mut().nth(2).unwrap() else {
        unreachable!()
    };
    let ProjectedMessage::Tool { result, .. } = &mut derived.message else {
        unreachable!()
    };
    result.content = vec![ToolResultContent::Json { value: after }];
    request.freeze_input(&conversation, &model).unwrap();
    request.tool_associations =
        crate::model::occurrence::freeze_associations(&history, &request.request_id, &model, None)
            .unwrap();
    assert_eq!(request.input[2], history.input_manifest[2]);
    drop(store);
    let store = open();
    fresh(&store, &request);
    drop(store);
    let store = open();
    let saved = store.load_request_snapshot(&request.request_id).unwrap();
    assert_eq!(
        serde_json::to_vec(&saved.input).unwrap(),
        serde_json::to_vec(&request.input).unwrap()
    );
    let replay = store
        .reconstruct_model_request(&request.request_id)
        .unwrap();
    assert_eq!(
        serde_json::to_vec(&replay.messages).unwrap(),
        serde_json::to_vec(&model.messages).unwrap()
    );
}

#[test]
fn frozen_prefix_preserves_occurrences_and_rejects_typed_numeric_equality() {
    use TraceIndependentInputReason::{InputShortened, Unconfirmed};
    use TraceRequestInputRelation::{Append, Independent, Reuse};

    let store = store();
    store.initialize(&[user_message("seed", "seed")]).unwrap();
    let scope = store.conversation_id();
    let negative = assistant(-0.0);
    let positive = assistant(0.0);
    assert_eq!(negative, positive);
    let repeated = ModelInputMessage::Canonical(user_message("other-id", "same value"));
    let mut request = snapshot(&store, "prefix", 0);
    request.input = SelectedInputManifest::from_messages(scope, [&negative, &repeated]);
    let previous = evidence(&request);
    let expected = projected(&request.input);
    let mut current = request.clone();
    current.input = SelectedInputManifest::from_messages(scope, [&negative, &repeated]);
    assert_eq!(compare(&current, &previous), Reuse);
    assert_eq!(projected(&current.input), expected);

    current.input = current.input.append(scope, &repeated);
    assert_eq!(compare(&current, &previous), Append { start_ordinal: 2 });
    let new_content = projected(&current.input);
    assert_eq!(new_content[..2], expected);
    assert_eq!(new_content[1], new_content[2]);

    for changed in [[&repeated, &negative], [&positive, &repeated]] {
        current.input = SelectedInputManifest::from_messages(scope, changed);
        assert_ne!(projected(&current.input), expected);
        assert_eq!(
            compare(&current, &previous),
            Independent {
                reason: Unconfirmed
            }
        );
    }
    current.input = SelectedInputManifest::from_messages(scope, [&negative]);
    assert_eq!(
        compare(&current, &previous),
        Independent {
            reason: InputShortened
        }
    );
}

#[test]
fn media_relations_require_shared_bindings_for_every_preceding_image() {
    use rustx_identity::ArtifactId;
    use rustx_model::images::{FrozenImage, take_decodes};
    use rustx_transcript::message::content::ImageReference;
    use rustx_transcript::message::types::UserContentBlock;

    fn image_message(id: &ArtifactId) -> ModelInputMessage {
        let MessageBlock::User(mut message) = user_message(id.as_str(), "image") else {
            unreachable!()
        };
        message
            .content
            .push(UserContentBlock::Image(ImageReference {
                artifact_id: id.clone(),
                alt: None,
            }));
        ModelInputMessage::Canonical(MessageBlock::User(message))
    }

    let store = store();
    store.initialize(&[user_message("seed", "seed")]).unwrap();
    let scope = store.conversation_id();
    let old_id = ArtifactId::new("art_00000000-0000-7000-8000-000000000001");
    let new_id = ArtifactId::new("art_00000000-0000-7000-8000-000000000002");
    let image: FrozenImage = serde_json::from_value(json!([1, 2, 3])).unwrap();
    let mut old = snapshot(&store, "old", 0);
    old.input = SelectedInputManifest::from_messages(scope, [&image_message(&old_id)]);
    assert_eq!(old.input.messages().media_indices(), vec![0]);
    old.images.insert(old_id.clone(), image.clone());
    let previous = evidence(&old);
    let mut current = old.clone();
    current.input = current.input.append(scope, &image_message(&new_id));
    current.images.insert(new_id, image);

    take_decodes();
    take_hash_work();
    assert_eq!(
        compare(&current, &previous),
        TraceRequestInputRelation::Append { start_ordinal: 1 }
    );
    current.images.insert(
        old_id.clone(),
        serde_json::from_value(json!([1, 2, 4])).unwrap(),
    );
    let unknown = TraceRequestInputRelation::Independent {
        reason: TraceIndependentInputReason::Unconfirmed,
    };
    assert_eq!(compare(&current, &previous), unknown);

    old.images.remove(&old_id);
    assert_eq!(compare(&current, &evidence(&old)), unknown);
    assert_eq!(take_decodes(), 0);
    assert_eq!(take_hash_work(), (0, 0));
}

#[test]
fn relation_work_does_not_read_old_bodies_or_rehash_them() {
    let store = store();
    store.initialize(&[user_message("seed", "seed")]).unwrap();
    let scope = store.conversation_id();
    let messages: Vec<_> = (0..1024)
        .map(|index| {
            ModelInputMessage::Canonical(user_message(&format!("message-{index}"), "history"))
        })
        .collect();
    let mut request = snapshot(&store, "large", 0);
    request.input = SelectedInputManifest::from_messages(scope, &messages);
    let previous = evidence(&request);
    let predecessor = previous.request_id.as_str();
    let mut next = request.clone();
    next.input = request.input.append(scope, &messages[0]);
    take_prefix_work();
    take_hash_work();
    assert_eq!(
        compare(&request, &previous),
        TraceRequestInputRelation::Reuse
    );
    assert_eq!(take_prefix_work(), (1, 0));
    assert_eq!(take_hash_work(), (0, 0));

    assert_eq!(
        compare(&next, &previous),
        TraceRequestInputRelation::Append {
            start_ordinal: 1024
        }
    );
    let (nodes, leaves) = take_prefix_work();
    assert!(nodes < 64);
    assert_eq!(leaves, 0);
    assert_eq!(take_hash_work(), (0, 0));

    assert_eq!(
        input_relation(&next, &headers(), Some(predecessor), None),
        TraceRequestInputRelation::Independent {
            reason: TraceIndependentInputReason::Unconfirmed
        }
    );
    assert_eq!(take_prefix_work(), (0, 0));
    assert_eq!(take_hash_work(), (0, 0));
    println!(
        "1,024-item prefix: reuse visited 1 node, append visited {nodes} nodes, cold compared 0 nodes. All visited 0 value leaves and hashed 0 bytes."
    );
}

#[test]
fn code_mode_tracks_committed_starts_and_replacements_in_one_conversation() {
    use crate::CodeModeState;
    use rustx_transcript::context::code_mode::CodeModeDirectory;

    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("conversation.sqlite");
    let conversation = ConversationId::generate();
    let store = Session::open(conversation.clone(), &path).unwrap();
    store
        .initialize(&[user_message("a", "a"), user_message("b", "b")])
        .unwrap();
    let tools = |name: &str| CodeModeDirectory {
        tools: [name.to_owned()].into(),
        ..Default::default()
    };
    let mut first = selected(&store, "first");
    first.code_mode = Some(CodeModeState {
        initial: tools("a"),
        communicated: tools("a"),
    });
    assert_eq!(store.code_mode_state().unwrap(), None);
    assert_eq!(store.direct_declarations().unwrap(), None);
    fresh(&store, &first);
    let initial = store.direct_declarations().unwrap().unwrap();
    assert_eq!(initial.tools, first.tool_definitions);
    let mut next = selected(&store, "second");
    next.tool_mode = rustx_declarations::capabilities::selection::CodeMode::Direct;
    next.code_mode = Some(CodeModeState {
        initial: tools("a"),
        communicated: tools("b"),
    });
    finish(&store, &first);
    store.open_request_turn(&next).unwrap();
    store.arm_request_start_fault_script([RequestStartFaultOperation::AfterCompletionInsert]);
    assert!(
        store
            .commit_model_turn_start(&[], &next, Utc::now())
            .is_err()
    );
    assert_eq!(store.direct_declarations().unwrap(), Some(initial));
    assert_eq!(store.code_mode_state().unwrap(), first.code_mode);
    start(&store, &next);
    reject_duplicate(&store, &first);
    finish(&store, &next);
    assert_eq!(store.code_mode_state().unwrap(), next.code_mode);
    drop(store);

    let store = Session::open(conversation.clone(), &path).unwrap();
    assert_eq!(store.code_mode_state().unwrap(), next.code_mode);
    assert_eq!(
        store
            .load_request_snapshot(&next.request_id)
            .unwrap()
            .code_mode,
        next.code_mode
    );
    let lineage = store
        .read_lineage_cut(store.load_head().unwrap().revision)
        .unwrap();
    let child = ConversationId::generate();
    Session::create_fork(&path, &child, &lineage, 1).unwrap();
    let fork =
        Session::open_bound_existing(child, &path, rusqlite::OpenFlags::SQLITE_OPEN_READ_WRITE)
            .unwrap();
    assert_eq!(fork.code_mode_state().unwrap(), None);

    assert_eq!(fork.direct_declarations().unwrap(), None);
    let active = store.direct_declarations().unwrap().unwrap();
    assert_eq!(active.mode, next.tool_mode);
    let mut commit = checkpoint_commit_fixture(&store, compaction_candidate(&store, 1), None);
    commit
        .direct
        .tools
        .push(rustx_transcript::tools::types::ModelToolDefinition {
            id: ToolId::new("tool-reader"),
            name: "reader".into(),
            description: "Read".into(),
            input_schema: json!({"type":"object"}).into(),
        });
    let replacement = commit.direct.clone();
    commit.code_mode = Some(tools("c"));
    store.arm_compaction_fault_script([
        crate::sqlite::CompactionFaultOperation::AfterActivationInsert,
    ]);
    assert!(store.commit_projection(commit.clone()).is_err());
    assert_eq!(store.code_mode_state().unwrap(), next.code_mode);
    assert_eq!(store.direct_declarations().unwrap(), Some(active));
    store.commit_projection(commit).unwrap();
    drop(store);
    let reopened = Session::open(conversation, &path).unwrap();
    assert_eq!(reopened.direct_declarations().unwrap(), Some(replacement));
    assert_eq!(fork.direct_declarations().unwrap(), None);
    assert_eq!(
        reopened.code_mode_state().unwrap(),
        Some(CodeModeState {
            initial: tools("c"),
            communicated: tools("c")
        })
    );
    fresh(&reopened, &selected(&reopened, "disabled"));
    assert_eq!(reopened.code_mode_state().unwrap(), None);
    assert_eq!(fork.code_mode_state().unwrap(), None);
}

#[test]
fn overflow_retry_preserves_checkpoint_tool_presentation() {
    use rustx_transcript::context::code_mode::CodeModeDirectory;

    let store = store();
    store
        .initialize(&[user_message("a", "a"), user_message("b", "b")])
        .unwrap();
    let original = selected(&store, "overflow");
    fresh(&store, &original);
    store
        .fail_fixture_request(&original, crate::stream::AfterFailure::Compact)
        .unwrap();
    let mut commit = checkpoint_commit_fixture(
        &store,
        compaction_candidate(&store, 1),
        Some(original.identity.attempt_id.clone()),
    );
    commit.code_mode = Some(CodeModeDirectory {
        tools: ["reader".to_owned()].into(),
        ..Default::default()
    });
    store.commit_projection(commit).unwrap();
    let installed = store.code_mode_state().unwrap().unwrap();
    let direct = store.direct_declarations().unwrap().unwrap();

    store
        .advance_turn(
            &original.identity.attempt_id,
            1,
            crate::TurnStep::Retry {
                failed_request_id: original.request_id,
                retry_number: 1,
                retry_delay_ms: None,
                recovery: rustx_events::types::ModelRetryRecovery::ContextOverflowCompact,
                retry_index: 1,
                retry_max: 1,
            },
        )
        .unwrap();
    let mut overflow = retry(&selected(&store, "overflow"));
    overflow.tool_mode = rustx_declarations::capabilities::selection::CodeMode::Direct;
    assert_ne!(overflow.tool_mode, direct.mode);
    assert_ne!(overflow.code_mode.as_ref(), Some(&installed));
    start(&store, &overflow);
    assert_eq!(store.code_mode_state().unwrap(), Some(installed));
    assert_eq!(store.direct_declarations().unwrap(), Some(direct));
}

#[test]
fn branches_supersede_parent_directory_edits_without_rewriting_the_parent() {
    use rustx_transcript::message::types::AgentStatusModuleId;
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("conversation.sqlite");
    let store = Session::open(ConversationId::generate(), &path).unwrap();
    let status = crate::sqlite::test_support::agent_status_message(
        "status",
        Utc::now(),
        &[AgentStatusModuleId::CodeMode],
    );
    let observation =
        crate::sqlite::test_support::request_context_message("observation", &"水".repeat(8192));
    store
        .initialize(&[user_message("a", "a"), status.clone(), observation.clone()])
        .unwrap();
    let lineage = store
        .read_lineage_cut(store.load_head().unwrap().revision)
        .unwrap();
    let child = ConversationId::generate();
    Session::create_fork(&path, &child, &lineage, 3).unwrap();
    let fork =
        Session::open_bound_existing(child, &path, rusqlite::OpenFlags::SQLITE_OPEN_READ_WRITE)
            .unwrap();
    let expected = crate::lineage_remap::reset_directory(&status).unwrap();
    let history = fork.projected_history().unwrap();
    assert_eq!(
        history.messages.get(1).unwrap().as_canonical(),
        Some(&expected)
    );
    assert_eq!(
        history.messages.get(2).unwrap().as_canonical(),
        Some(&observation)
    );
    let scope = fork.capture_history_scope().unwrap();
    let page = fork
        .read_history_range(&scope, None, None, None, 3)
        .unwrap();
    assert_eq!(page.records[1].message, expected);
    assert_eq!(page.records[2].message, observation);
    assert_eq!(
        store
            .projected_history()
            .unwrap()
            .messages
            .get(1)
            .unwrap()
            .as_canonical(),
        Some(&status)
    );
    let request = selected(&fork, "child");
    fresh(&fork, &request);
    assert_eq!(
        fork.load_request_snapshot(&request.request_id).unwrap(),
        request
    );
}

#[test]
fn trace_and_occupancy_read_the_frozen_summary_without_opening_the_body() {
    let store = store();
    store.initialize(&[user_message("seed", "seed")]).unwrap();
    let request = selected(&store, "first");
    let sequence = fresh(&store, &request).started.sequence;
    let expected = document(&store, &request).unwrap()["summary"].clone();
    let connection = store.lock().unwrap();
    connection
        .execute_batch(
            "CREATE TEMP VIEW request_documents AS
         SELECT scope,kind,key,wire_sequence,request_summary,json('unreadable') AS content
         FROM main.request_documents;",
        )
        .unwrap();
    let trace = crate::sqlite::observation_trace::summary(&connection, sequence, sequence)
        .unwrap()
        .unwrap();
    let occupancy =
        observation_request_summary::read(&connection, &request.request_id, sequence).unwrap();
    assert_eq!(serde_json::to_value(trace).unwrap(), expected);
    assert_eq!(serde_json::to_value(occupancy).unwrap(), expected);
}

#[test]
fn activation_budget_survives_reopen_retries_and_failed_starts() {
    use crate::sqlite::test_support::{child_conversation_id, own_normal_subagent};
    use rustx_identity::{AgentId, SubagentId};
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("session.sqlite");
    let parent = Session::open(
        ConversationId::new("conv_36524fd8-f674-7fc2-8125-06d01fee0e18"),
        &path,
    )
    .unwrap();
    let activation = SubagentId::for_conversation(parent.conversation_id(), 1);
    own_normal_subagent(&parent, &activation, &AgentId::new("agent-budget"));
    assert_eq!(parent.activation_budget().unwrap(), None);
    let id = child_conversation_id(activation.as_str());
    let child = Session::open(id.clone(), &path).unwrap();
    child.initialize(&[]).unwrap();
    let initial = child.activation_budget().unwrap().unwrap();
    assert_eq!(initial.activation, activation);
    assert_eq!(initial.calls, 0);
    let first = selected(&child, "initial");
    fresh(&child, &first);
    drop(child);
    let child = Session::open(id, &path).unwrap();
    reject_duplicate(&child, &first);
    child.fail_request_for_retry(&first).unwrap();
    start(&child, &retry(&first));
    let second = selected(&child, "second");
    finish(&child, &retry(&first));
    child.open_request_turn(&second).unwrap();
    child.arm_request_start_fault_script([RequestStartFaultOperation::AfterCompletionInsert]);
    assert!(
        child
            .commit_model_turn_start(&[], &second, Utc::now())
            .is_err()
    );
    let observed = child.activation_budget().unwrap().unwrap();
    assert_eq!(observed.calls, 1);
    assert_eq!(observed.expires_at, initial.expires_at);
    crate::sqlite::test_support::response_complete(&child, &second.identity.attempt_id);
    for ordinal in 2..=100 {
        let request = selected(&child, &format!("fresh-{ordinal}"));
        fresh(&child, &request);
        if ordinal == 99 {
            assert!(child.activation_budget().unwrap().unwrap().report_only());
        }
        if ordinal == 100 {
            child.fail_request_for_retry(&request).unwrap();
            start(&child, &retry(&request));
            finish(&child, &retry(&request));
        } else {
            finish(&child, &request);
        }
    }
    assert!(child.activation_budget().unwrap().unwrap().exhausted());
    let forbidden = selected(&child, "forbidden");
    assert!(matches!(
        child.commit_model_turn_start(&[], &forbidden, Utc::now()),
        Err(StoreError::ActivationExhausted)
    ));
    assert!(document(&child, &forbidden).is_none());
}

#[test]
fn stored_input_checks_the_byte_limit_and_json_container_before_decoding() {
    use crate::sqlite::request::input::read;
    use sha2::{Digest, Sha256};

    let store = store();
    store.initialize(&[user_message("seed", "seed")]).unwrap();
    let request = selected(&store, "read-limit");
    fresh(&store, &request);
    let connection = store.lock().unwrap();
    for (value, container) in [
        (json!(["水"]), true),
        (json!({"cut": 1}), true),
        (json!("[]"), false),
        (json!(null), false),
        (json!(1), false),
    ] {
        let bytes = value.to_string();
        let digest = format!("{:x}", Sha256::digest(bytes.as_bytes()));
        assert_eq!(
            connection
                .execute(
                    "UPDATE documents SET content=json_set(content,'$.input',json(?1))
             WHERE kind='request' AND key=?2",
                    [bytes.as_str(), request.request_id.as_str()],
                )
                .unwrap(),
            1
        );
        assert!(matches!(
            read(&connection, &request, &digest, bytes.len() - 1),
            Err(StoreError::ResourceBoundExceeded(_))
        ));
        assert_eq!(
            read(&connection, &request, &digest, bytes.len()).is_ok(),
            container
        );
    }
}

#[test]
fn frozen_cuts_survive_new_activations_and_verify_the_original_bytes_after_reopen() {
    use crate::sqlite::request::snapshot::load_request_snapshot_bounded;
    use crate::sqlite::test_support::commit_non_contiguous_checkpoint;

    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("frozen-cut.sqlite");
    let scope = ConversationId::generate();
    let store = Session::open(scope.clone(), &path).unwrap();
    store
        .initialize(&[
            user_message("z", "one"),
            user_message("a", "two"),
            user_message("b", "three"),
            user_message("k", "four"),
        ])
        .unwrap();
    let original = selected(&store, "whole");
    let sequence = fresh(&store, &original).started.sequence;
    finish(&store, &original);
    commit_non_contiguous_checkpoint(&store, "partial", 1, 1..3, "two and three");
    store
        .append_canonical(&user_message("tail", "immutable 水🙂"))
        .unwrap();
    let partial = selected(&store, "partial");
    let Some(FrozenModelInput::Derived(summary)) = partial.input.get(1) else {
        panic!("missing frozen summary")
    };
    assert_eq!(summary.sources.len(), 2);
    fresh(&store, &partial);
    let expected = store
        .reconstruct_model_request(&partial.request_id)
        .unwrap();
    finish(&store, &partial);
    let next = checkpoint_fixture(&store, "next", partial.input.len(), "new summary");
    store
        .commit_projection(checkpoint_commit_fixture(&store, next, None))
        .unwrap();
    store
        .append_canonical(&user_message("after", "excluded after the cut"))
        .unwrap();
    drop(store);
    let store = Session::open(scope, &path).unwrap();
    reject_duplicate(&store, &original);
    assert_eq!(
        store.read_events(Some(sequence - 1), 1).unwrap().events[0].sequence,
        sequence
    );
    assert_eq!(
        store
            .reconstruct_model_request(&partial.request_id)
            .unwrap(),
        expected
    );
    for request in [&original, &partial] {
        let logical = serde_json::to_vec(request).unwrap().len();
        let connection = store.lock().unwrap();
        let read = |limit| {
            load_request_snapshot_bounded(
                &connection,
                store.conversation_id(),
                &request.request_id,
                limit,
            )
        };
        assert_eq!(&read(logical).unwrap(), request);
        assert!(read(logical - 1).is_err());
        drop(connection);
        let stored = serde_json::to_vec(&document(&store, request).unwrap()["input"]).unwrap();
        assert!(stored.len() < serde_json::to_vec(&request.input).unwrap().len());
    }
    let replacement = serde_json::to_string(&user_message("tail", "altered 水🙂")).unwrap();
    assert_eq!(store.lock().unwrap().execute(
        "UPDATE entries SET record=json_set(record,'$.message',json(?1)) WHERE message_id='tail'",[replacement],
    ).unwrap(),1);
    assert!(store.load_request_snapshot(&partial.request_id).is_err());
    assert!(
        store
            .reconstruct_model_request(&partial.request_id)
            .is_err()
    );
    assert_eq!(
        store.load_request_snapshot(&original.request_id).unwrap(),
        original
    );
}

#[test]
fn frozen_fork_uses_only_its_inherited_prefix_and_excludes_aborted_assistants() {
    use crate::sqlite::test_support::assistant_message;

    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("fork-cut.sqlite");
    let parent = Session::open(ConversationId::generate(), &path).unwrap();
    let MessageBlock::Assistant(mut aborted) = assistant_message("cancelled", "partial text")
    else {
        unreachable!()
    };
    aborted.aborted = true;
    parent
        .initialize(&[
            user_message("seed", "inherited"),
            MessageBlock::Assistant(aborted),
            user_message("next", "parent only"),
        ])
        .unwrap();
    let cut = parent
        .read_lineage_cut(parent.load_head().unwrap().revision)
        .unwrap();
    let branch = ConversationId::generate();
    Session::create_fork(&path, &branch, &cut, 2).unwrap();
    let fork = Session::open(branch.clone(), &path).unwrap();
    fork.append_canonical(&user_message("local", "fork only"))
        .unwrap();
    let frozen = selected(&fork, "child-start");
    fresh(&fork, &frozen);
    assert_eq!(frozen.input.len(), 2);
    let expected = fork.reconstruct_model_request(&frozen.request_id).unwrap();
    drop(fork);
    parent
        .append_canonical(&user_message("later", "more parent text"))
        .unwrap();
    let fork = Session::open(branch, &path).unwrap();
    assert_eq!(
        fork.reconstruct_model_request(&frozen.request_id).unwrap(),
        expected
    );
    let change = |id: &str| {
        let replacement = serde_json::to_string(&user_message(id, "rewritten")).unwrap();
        assert_eq!(parent.lock().unwrap().execute(
            "UPDATE entries SET record=json_set(record,'$.message',json(?1)) WHERE message_id=?2",
            [replacement.as_str(),id]
        ).unwrap(),1);
    };
    change("next");
    assert_eq!(
        fork.load_request_snapshot(&frozen.request_id).unwrap(),
        frozen
    );
    change("seed");
    assert!(fork.load_request_snapshot(&frozen.request_id).is_err());
}

#[test]
fn frozen_cuts_require_the_selected_root_even_when_origin_and_count_match() {
    let store = store();
    store
        .initialize(&[user_message("a", "first"), user_message("b", "second")])
        .unwrap();
    let mut request = selected(&store, "swapped");
    let changed = rustx_model::input::canonical_input(&[
        user_message("b", "second"),
        user_message("a", "first"),
    ]);
    request.input.root =
        SelectedInputManifest::from_messages(store.conversation_id(), &changed).root;
    store.open_request_turn(&request).unwrap();
    assert!(
        store
            .commit_model_turn_start(&[], &request, Utc::now())
            .is_err()
    );
    assert!(document(&store, &request).is_none());
}

#[test]
fn frozen_cuts_bind_the_conversation_even_for_identical_messages() {
    let create = || {
        let store = Session::in_memory(ConversationId::generate()).unwrap();
        store
            .initialize(&[user_message("identical", "body")])
            .unwrap();
        let request = selected(&store, "shared");
        fresh(&store, &request);
        (store, request)
    };
    let (left, source) = create();
    let (right, target) = create();
    let (input,digest):(String,String)=left.lock().unwrap().query_row(
        "SELECT content->'$.input',content->>'$.input_digest' FROM request_documents WHERE key=?1",
        [source.request_id.as_str()],|row|Ok((row.get(0)?,row.get(1)?))
    ).unwrap();
    {
        let connection = right.lock().unwrap();
        let metadata: String = connection
            .query_row(
                "SELECT content->'$.snapshot' FROM request_documents WHERE key=?1",
                [target.request_id.as_str()],
                |row| row.get(0),
            )
            .unwrap();
        let manifest = stored_snapshot_digest(&metadata, &digest);
        assert_eq!(connection.execute(
            "UPDATE documents SET content=json_set(content,'$.input',json(?1),'$.input_digest',?2,'$.manifest_digest',?3) WHERE kind='request' AND key=?4",
            [input.as_str(),digest.as_str(),manifest.as_str(),target.request_id.as_str()]
        ).unwrap(),1);
    }
    assert!(right.load_request_snapshot(&target.request_id).is_err());
    assert!(right.reconstruct_model_request(&target.request_id).is_err());
}

#[test]
fn native_summary_storage_is_independent_of_the_retained_original_count() {
    let measure = |retained: usize| {
        let store = store();
        let messages: Vec<_> = (0..retained + 2)
            .map(|i| user_message(&format!("item-{i}"), "visible content"))
            .collect();
        store.initialize(&messages).unwrap();
        let candidate = compaction_candidate(&store, 2);
        store
            .commit_projection(checkpoint_commit_fixture(&store, candidate, None))
            .unwrap();
        let request = selected(&store, "retained");
        assert_eq!(request.input.len(), retained + 1);
        fresh(&store, &request);
        let bytes = serde_json::to_vec(&document(&store, &request).unwrap()["input"])
            .unwrap()
            .len();
        let after = user_message("outside", "later");
        store.append_canonical(&after).unwrap();
        crate::sqlite::projection::take_candidate_decodes();
        assert_eq!(
            store.load_request_snapshot(&request.request_id).unwrap(),
            request
        );
        assert_eq!(crate::sqlite::projection::take_candidate_decodes(), 0);
        bytes
    };
    let short = measure(1);
    let long = measure(256);
    assert!(
        long <= short + usize::MAX.to_string().len(),
        "{short} to {long}"
    );
}

#[test]
fn retained_checkpoint_replays_exact_order_after_an_ordinal_gap() {
    use crate::sqlite::test_support::assistant_message;
    let store = store();
    let MessageBlock::Assistant(mut aborted) = assistant_message("aborted", "discarded") else {
        unreachable!()
    };
    aborted.aborted = true;
    store
        .initialize(&[
            user_message("retired", "removed by compaction"),
            user_message("one", "first"),
            user_message("two", "second"),
            MessageBlock::Assistant(aborted),
            user_message("three", "third"),
            user_message("four", "fourth"),
        ])
        .unwrap();
    let mut candidate = compaction_candidate(&store, 1);
    let mut items = candidate
        .items
        .iter()
        .map(|i| i.unwrap().into_owned())
        .collect::<Vec<_>>();
    items.swap(1, 2);
    candidate.items = items.try_into().unwrap();
    store
        .commit_projection(checkpoint_commit_fixture(&store, candidate, None))
        .unwrap();
    store
        .append_canonical(&user_message("more", "new item"))
        .unwrap();
    let request = selected(&store, "reordered");
    fresh(&store, &request);
    let saved = store.load_request_snapshot(&request.request_id).unwrap();
    let ids = saved
        .input
        .iter()
        .filter_map(|item| match item {
            FrozenModelInput::Original(reference) => Some(reference.message_id.as_str()),
            _ => None,
        })
        .collect::<Vec<_>>();
    assert_eq!(ids, ["two", "one", "three", "four", "more"]);
    assert_eq!(saved, request);
}

#[test]
fn warmed_tool_and_context_writes_do_not_reopen_checkpoint_provenance() {
    use crate::sqlite::projection::take_candidate_decodes;
    use crate::sqlite::test_support::{
        append_completed_turns, context_start_snapshot, freeze_test_input, request_context_message,
    };

    let store = store();
    store
        .initialize(&[
            user_message("old", "retired"),
            user_message("new", "retained"),
        ])
        .unwrap();
    let candidate = compaction_candidate(&store, 1);
    store
        .commit_projection(checkpoint_commit_fixture(&store, candidate, None))
        .unwrap();
    let context = [
        request_context_message("first", "first context"),
        request_context_message("second", "second context"),
    ];
    let mut request = context_start_snapshot(
        store.load_head().unwrap().revision.next().next(),
        context.iter().map(|m| m.id().clone()).collect(),
    );
    freeze_test_input(&store, &mut request, &context);
    store.open_request_turn(&request).unwrap();
    take_candidate_decodes();
    store
        .commit_model_turn_start(&context, &request, Utc::now())
        .unwrap();
    let appends = take_candidate_decodes();
    assert_eq!(
        store.load_request_snapshot(&request.request_id).unwrap(),
        request
    );
    finish(&store, &request);
    append_completed_turns(&store, 0, 1, true);
    take_candidate_decodes();
    append_completed_turns(&store, 1, 1, true);
    assert_eq!((appends, take_candidate_decodes()), (0, 0));
}

#[test]
fn frozen_cut_reads_verify_originals_without_materializing_canonical_bodies() {
    use crate::sqlite::compaction_resources::take_body_decodes;
    use crate::sqlite::test_support::append_completed_turns;
    let store = store();
    store
        .initialize(&[user_message("wide", &"用户水🙂".repeat(20000))])
        .unwrap();
    append_completed_turns(&store, 0, 2, true);
    let mut requests = store.read_request_snapshots(None, 5).unwrap().snapshots;
    assert_eq!(requests.len(), 4);
    let request = requests.pop().unwrap();
    take_body_decodes();
    assert_eq!(
        store.load_request_snapshot(&request.request_id).unwrap(),
        request
    );
    assert_eq!(take_body_decodes(), 0);
    store
        .reconstruct_model_request(&request.request_id)
        .unwrap();
}

#[test]
fn a_warm_projection_rejects_reordered_context_and_rolls_back() {
    use crate::sqlite::test_support::{context_start_snapshot, request_context_message};
    let store = store();
    store
        .initialize(&[
            user_message("old", "retired"),
            user_message("new", "retained"),
        ])
        .unwrap();
    store
        .commit_projection(checkpoint_commit_fixture(
            &store,
            compaction_candidate(&store, 1),
            None,
        ))
        .unwrap();
    let context = [
        request_context_message("first", "first"),
        request_context_message("second", "second"),
    ];
    let mut request = context_start_snapshot(
        store.load_head().unwrap().revision.next().next(),
        context.iter().map(|m| m.id().clone()).collect(),
    );
    let history = store.projected_history().unwrap();
    request.history_cut = history.cut;
    let mut selected = history.input_manifest;
    let mut messages = history.messages;
    for item in context.iter().rev() {
        let msg = ModelInputMessage::Canonical(item.clone());
        selected = selected.append(store.conversation_id(), &msg);
        messages.push(msg);
    }
    let model = ModelRequest {
        response_schema: None,
        response_byte_limit: None,
        prompt_fallback_authorization: rustx_model::types::PromptFallbackAuthorization::default(),
        continuation_source: None,
        images: request.images.clone(),
        invocation: request.invocation.clone(),
        messages,
        tools: request.tool_definitions.clone(),
        effective_system_prompt: request.effective_system_prompt.clone(),
        continuation: request.continuation.clone(),
    };
    request
        .freeze_selected_input(store.conversation_id(), &model, &selected)
        .unwrap();
    store.open_request_turn(&request).unwrap();
    let before = store.load_head().unwrap();
    assert!(matches!(
        store.commit_model_turn_start(&context, &request, Utc::now()),
        Err(StoreError::InvalidReference(_))
    ));
    assert_eq!(store.load_head().unwrap().revision, before.revision);
    assert!(document(&store, &request).is_none());
}

#[test]
fn fresh_start_reserves_one_tail_and_duplicate_does_not_advance_progress() {
    use crate::sqlite::query_work;
    let store = store();
    store.initialize(&[user_message("seed", "seed")]).unwrap();
    let request = selected(&store, "one-reservation");
    store.open_request_turn(&request).unwrap();
    query_work::capture(&store.lock().unwrap());
    let committed = start(&store, &request);
    let statements = query_work::finish(&store.lock().unwrap());
    let reads: Vec<_> = statements
        .iter()
        .filter(|(sql, _)| {
            sql.starts_with("SELECT")
                && (sql.contains("$.step_seq")
                    || sql.contains("$.event_seq") && sql.contains("ORDER BY id DESC")
                    || sql.contains("kind='request'"))
        })
        .collect();
    assert_eq!(reads.len(), 1, "{reads:?}");
    let (_, work) = reads[0];
    assert_eq!(
        (work.calls, work.scans, work.sorts, work.automatic),
        (1, 0, 0, 0)
    );
    println!("fresh request reservation: {work:?}");
    reject_duplicate(&store, &request);
    assert_eq!(
        store
            .read_events(Some(committed.started.sequence - 1), 1)
            .unwrap()
            .events[0],
        committed.started
    );
    assert_eq!(store.current_logical_step_progress().unwrap(), 1);
    assert_eq!(store.read_events(None, 4).unwrap().events.len(), 3);
}

#[test]
fn journal_occupies_request_identity_even_without_its_frozen_document() {
    let store = store();
    store.initialize(&[user_message("seed", "seed")]).unwrap();
    let request = selected(&store, "missing-document");
    fresh(&store, &request);
    store
        .lock()
        .unwrap()
        .execute("DELETE FROM documents WHERE kind='request'", [])
        .unwrap();
    reject_duplicate(&store, &request);
    assert_eq!(store.current_logical_step_progress().unwrap(), 1);
    assert_eq!(store.read_events(None, 4).unwrap().events.len(), 3);
}

#[test]
fn only_the_active_attempt_can_consume_preparation() {
    let store = store();
    store.initialize(&[]).unwrap();
    let request = selected(&store, "owner");
    let other = selected(&store, "other");
    let reject = |candidate: &RequestSnapshot| {
        let before = store.event_high_watermark().unwrap();
        assert!(matches!(
            store.commit_model_turn_start(&[], candidate, Utc::now()),
            Err(StoreError::TerminalViolation(_))
        ));
        assert_eq!(store.event_high_watermark().unwrap(), before);
        assert!(document(&store, candidate).is_none());
    };
    reject(&request);
    store.open_request_turn(&request).unwrap();
    reject(&other);
    let mut future = request.clone();
    future.history_cut.ledger.0 += 1;
    assert!(matches!(
        store.commit_model_turn_start(&[], &future, Utc::now()),
        Err(StoreError::InvalidReference(_))
    ));
    start(&store, &request);
    finish(&store, &request);
    reject_duplicate(&store, &request);
    assert!(store.open_work().unwrap().task.is_none());
}

#[test]
fn staged_steering_cannot_replace_an_open_request_or_its_retry() {
    use crate::sqlite::test_support::{draft, freeze_test_input};
    let store = store();
    store.initialize(&[]).unwrap();
    let request = selected(&store, "owner");
    fresh(&store, &request);
    store.accept_inbound(draft("steer")).unwrap();
    let batch = Arc::new(store.select_pending_batch().unwrap().unwrap());
    let mut next = progress_request_snapshot(
        "owner",
        "2",
        0,
        store.load_head().unwrap().revision.next(),
        vec![],
    );
    let message = crate::canonical_block(batch.items[0].message.clone());
    freeze_test_input(&store, &mut next, &[message]);
    next.history_cut.ledger.0 += 1;
    let submit = || {
        store.commit_model_start_with_admission(
            crate::working_set::PreparedCanonicalBatch(vec![]),
            next.clone(),
            Utc::now(),
            Some(crate::request::StagedModelAdmission {
                batch: Arc::clone(&batch),
                start: None,
            }),
        )
    };
    let reject = || {
        let before = store.event_high_watermark().unwrap();
        assert!(matches!(submit(), Err(StoreError::TerminalViolation(_))));
        assert_eq!(store.event_high_watermark().unwrap(), before);
        assert!(document(&store, &next).is_none());
        assert_eq!(store.observation_read_cut().unwrap().read.pending_total, 1);
        assert_eq!(store.load_canonical().unwrap(), [] as [MessageBlock; 0]);
    };
    reject();
    store.fail_request_for_retry(&request).unwrap();
    reject();
    let retried = retry(&request);
    start(&store, &retried);
    crate::sqlite::test_support::complete_fixture_request(&store, &retried.identity);
    store
        .advance_turn(&request.identity.attempt_id, 2, crate::TurnStep::Start)
        .unwrap();
    let committed = submit().unwrap().unwrap();
    assert!(committed.admission.is_some());
    assert_eq!(store.observation_read_cut().unwrap().read.pending_total, 0);
    assert_eq!(store.load_request_snapshot(&next.request_id).unwrap(), next);
}
