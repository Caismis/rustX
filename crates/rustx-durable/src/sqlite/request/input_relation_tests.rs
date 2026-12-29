use super::*;
use crate::sqlite::bounded_work_tests::freeze_native_input;
use crate::sqlite::test_support::{
    checkpoint_commit_fixture, checkpoint_fixture, progress_request_snapshot, store, user_message,
};
use crate::sqlite::{RequestStartFaultOperation, SqliteConversationStore};
use crate::store::observation::RequestFieldSource;
use crate::{
    CanonicalStore, ConversationStore, InboxStore, ModelTurnStartCommit, ObservationStore,
    ProjectionStore, RequestStore,
};
use chrono::Utc;
use rustx_types::context::checkpoint::{CheckpointCandidate, CheckpointMessage};
use rustx_types::message::types::{AssistantContentBlock, AssistantMessageBlock, MessageBlock};
use rustx_types::model::input::ModelInputMessage;
use rustx_types::model::selected_input::{take_hash_work, take_prefix_work};
use rustx_types::model::structured::{
    PreparedResponseSchema, ResponseSchema, StructuredOutputStrategy,
};
use rustx_types::model::types::ModelRequest;
use rustx_types::runtime::identity::{ConversationId, ToolCallId, ToolId};
use serde_json::{Value, json};

fn snapshot(store: &SqliteConversationStore, attempt: &str, retry: u32) -> RequestSnapshot {
    progress_request_snapshot(
        attempt,
        "1",
        retry,
        store.load_head().unwrap().revision,
        vec![],
    )
}

fn selected(store: &SqliteConversationStore, attempt: &str) -> RequestSnapshot {
    let mut request = snapshot(store, attempt, 0);
    freeze_native_input(store, &mut request);
    request
}

fn start(store: &SqliteConversationStore, request: &RequestSnapshot) -> ModelTurnStartCommit {
    store
        .commit_model_turn_start(&[], request, Utc::now())
        .unwrap()
}

fn document(store: &SqliteConversationStore, request: &RequestSnapshot) -> Option<Value> {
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

fn relation(store: &SqliteConversationStore, request: &RequestSnapshot) -> Value {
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
    let first_start = start(&store, &first).started.sequence;
    assert_eq!(
        relation(&store, &first),
        json!({"action":"independent","reason":"first"})
    );

    store
        .append_canonical_batch(&[user_message("next", "next")])
        .unwrap();
    let second = selected(&store, "second");
    let second_start = start(&store, &second).started.sequence;
    assert_eq!(
        relation(&store, &second),
        json!({"action":"append","start_ordinal":1})
    );
    assert_eq!(
        document(&store, &second).unwrap()["predecessor"],
        first.request_id.as_str()
    );

    assert_eq!(start(&store, &first).started.sequence, first_start);
    let failed = selected(&store, "rolled-back");
    store.arm_request_start_fault_script([RequestStartFaultOperation::AfterCompletionInsert]);
    assert!(
        store
            .commit_model_turn_start(&[], &failed, Utc::now())
            .is_err()
    );
    assert!(document(&store, &failed).is_none());

    let retry = retry(&second);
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
fn long_idle_releases_predecessor_evidence_until_the_next_start() {
    use std::time::{Duration, Instant};

    let store = store();
    store.initialize(&[user_message("seed", "seed")]).unwrap();
    let mut current = selected(&store, "active");
    start(&store, &current);
    for _ in 0..2 {
        let owner = {
            let slot = store.conn.available.lock().unwrap();
            Arc::downgrade(slot.primary_input.as_ref().unwrap())
        };
        assert!(
            store
                .conn
                .reclaim_idle_cache(Instant::now() + Duration::from_secs(31))
                .unwrap()
        );
        assert!(owner.upgrade().is_some());
        let active = retry(&current);
        start(&store, &active);
        assert_eq!(relation(&store, &active), json!({"action":"reuse"}));
        let latest = {
            let slot = store.conn.available.lock().unwrap();
            Arc::downgrade(slot.primary_input.as_ref().unwrap())
        };
        assert!(
            store
                .conn
                .reclaim_idle_cache(Instant::now() + Duration::from_secs(121))
                .unwrap()
        );
        assert!(
            latest.upgrade().is_none(),
            "long idle retained the predecessor"
        );
        current = retry(&active);
        start(&store, &current);
        assert_eq!(
            relation(&store, &current),
            json!({"action":"independent","reason":"unconfirmed"})
        );
    }
}

fn compaction_candidate(store: &SqliteConversationStore, retired: usize) -> CheckpointCandidate {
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
fn compaction_keeps_new_inbound_visible_even_when_installed_after_adoption() {
    let store = store();
    store
        .initialize(&[user_message("a", "a"), user_message("b", "b")])
        .unwrap();
    start(&store, &selected(&store, "before"));
    let accepted = store
        .accept_inbound(crate::sqlite::test_support::draft("new question"))
        .unwrap();
    store.adopt_pending_batch(accepted.sequence, None).unwrap();
    let candidate = compaction_candidate(&store, 1);
    store
        .commit_projection(checkpoint_commit_fixture(&store, candidate, None))
        .unwrap();
    let sequence = start(&store, &selected(&store, "after")).started.sequence;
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
    let store = SqliteConversationStore::open(conversation.clone(), &path).unwrap();
    store
        .initialize(&[
            user_message("a", "a"),
            user_message("b", "b"),
            user_message("c", "c"),
        ])
        .unwrap();
    let before = selected(&store, "before");
    start(&store, &before);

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
        Err(ConversationStoreError::InvalidReference(reason)) if reason.contains("selection omits or adds historical/core items"))
    );
    assert!(document(&store, &missing_summary).is_none());
    assert!(document(&store, &abandoned).is_none());
    store.arm_request_start_fault_script([RequestStartFaultOperation::AfterSnapshotInsert]);
    assert!(
        store
            .commit_model_turn_start(&[], &abandoned, Utc::now())
            .is_err()
    );
    assert!(document(&store, &abandoned).is_none());
    drop(store);

    let store = SqliteConversationStore::open(conversation, &path).unwrap();
    store
        .append_canonical_batch(&[user_message("fresh", "new question")])
        .unwrap();
    let adopted = selected(&store, "adopted");
    let started = start(&store, &adopted).started;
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
    assert_eq!(start(&store, &adopted).started.sequence, started.sequence);
    let retry = retry(&adopted);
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

fn freeze_with_headers(store: &SqliteConversationStore, request: &mut RequestSnapshot) {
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
        prompt_fallback_authorization:
            rustx_types::model::types::PromptFallbackAuthorization::default(),
        continuation: None,
        continuation_source: None,
    };
    request
        .freeze_selected_input(store.conversation_id(), &model, &history.input_manifest)
        .unwrap();
}

#[test]
fn exact_headers_separate_visible_data_from_configuration_identity() {
    use rustx_types::context::assembly::{AcceptedSystemSection, SystemSectionLane};
    use rustx_types::runtime::identity::{ContextContributorIdentity, NativeContextContributor};
    use rustx_types::tools::types::ModelToolDefinition;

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
    let first_start = start(&store, &first).started.sequence;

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
    start(&store, &new_configuration);
    assert_eq!(
        relation(&store, &new_configuration),
        json!({"action":"reuse"})
    );

    let mut new_catalog = retry(&new_configuration);
    new_catalog.tool_definitions[0].input_schema = json!({"type":"number","default":0.0}).into();
    freeze_with_headers(&store, &mut new_catalog);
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
    start(&store, &new_schema);
    assert_eq!(relation(&store, &new_schema), changed);

    let mut changed_schema = retry(&new_schema);
    changed_schema.response_schema = Some(schema(0.0));
    assert_eq!(new_schema.response_schema, changed_schema.response_schema);
    freeze_with_headers(&store, &mut changed_schema);
    start(&store, &changed_schema);
    assert_eq!(relation(&store, &changed_schema), changed);
    let exact_retry = retry(&changed_schema);
    start(&store, &exact_retry);
    assert_eq!(relation(&store, &exact_retry), json!({"action":"reuse"}));

    let mut new_prompt = retry(&exact_retry);
    new_prompt.effective_system_prompt.push('\n');
    freeze_with_headers(&store, &mut new_prompt);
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
            rustx_types::tools::types::ToolCall {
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
    use rustx_types::message::content::ImageReference;
    use rustx_types::message::types::UserContentBlock;
    use rustx_types::model::images::{FrozenImage, take_decodes};
    use rustx_types::runtime::identity::ArtifactId;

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
    use rustx_types::context::code_mode::CodeModeDirectory;

    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("conversation.sqlite");
    let conversation = ConversationId::generate();
    let store = SqliteConversationStore::open(conversation.clone(), &path).unwrap();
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
    start(&store, &first);
    let initial = store.direct_declarations().unwrap().unwrap();
    assert_eq!(initial.tools, first.tool_definitions);
    let mut next = selected(&store, "second");
    next.tool_mode = rustx_types::capabilities::selection::CodeMode::Direct;
    next.code_mode = Some(CodeModeState {
        initial: tools("a"),
        communicated: tools("b"),
    });
    store.arm_request_start_fault_script([RequestStartFaultOperation::AfterCompletionInsert]);
    assert!(
        store
            .commit_model_turn_start(&[], &next, Utc::now())
            .is_err()
    );
    assert_eq!(store.direct_declarations().unwrap(), Some(initial));
    assert_eq!(store.code_mode_state().unwrap(), first.code_mode);
    start(&store, &next);
    start(&store, &first);
    assert_eq!(store.code_mode_state().unwrap(), next.code_mode);
    drop(store);

    let store = SqliteConversationStore::open(conversation.clone(), &path).unwrap();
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
    SqliteConversationStore::create_fork(&path, &child, &lineage, 1).unwrap();
    let fork = SqliteConversationStore::open_bound_existing(
        child,
        &path,
        rusqlite::OpenFlags::SQLITE_OPEN_READ_WRITE,
    )
    .unwrap();
    assert_eq!(fork.code_mode_state().unwrap(), None);

    assert_eq!(fork.direct_declarations().unwrap(), None);
    let active = store.direct_declarations().unwrap().unwrap();
    assert_eq!(active.mode, next.tool_mode);
    let mut commit = checkpoint_commit_fixture(&store, compaction_candidate(&store, 1), None);
    commit
        .direct
        .tools
        .push(rustx_types::tools::types::ModelToolDefinition {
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
    let reopened = SqliteConversationStore::open(conversation, &path).unwrap();
    assert_eq!(reopened.direct_declarations().unwrap(), Some(replacement));
    assert_eq!(fork.direct_declarations().unwrap(), None);
    assert_eq!(
        reopened.code_mode_state().unwrap(),
        Some(CodeModeState {
            initial: tools("c"),
            communicated: tools("c")
        })
    );
    start(&reopened, &selected(&reopened, "disabled"));
    assert_eq!(reopened.code_mode_state().unwrap(), None);
    assert_eq!(fork.code_mode_state().unwrap(), None);
}

#[test]
fn overflow_retry_preserves_checkpoint_tool_presentation() {
    use rustx_types::context::code_mode::CodeModeDirectory;

    let store = store();
    store
        .initialize(&[user_message("a", "a"), user_message("b", "b")])
        .unwrap();
    start(&store, &selected(&store, "overflow"));
    let mut commit = checkpoint_commit_fixture(&store, compaction_candidate(&store, 1), None);
    commit.code_mode = Some(CodeModeDirectory {
        tools: ["reader".to_owned()].into(),
        ..Default::default()
    });
    store.commit_projection(commit).unwrap();
    let installed = store.code_mode_state().unwrap().unwrap();
    let direct = store.direct_declarations().unwrap().unwrap();

    let mut overflow = retry(&selected(&store, "overflow"));
    overflow.tool_mode = rustx_types::capabilities::selection::CodeMode::Direct;
    assert_ne!(overflow.tool_mode, direct.mode);
    assert_ne!(overflow.code_mode.as_ref(), Some(&installed));
    start(&store, &overflow);
    assert_eq!(store.code_mode_state().unwrap(), Some(installed));
    assert_eq!(store.direct_declarations().unwrap(), Some(direct));
}

#[test]
fn branches_supersede_parent_directory_edits_without_rewriting_the_parent() {
    use rustx_types::message::types::AgentStatusModuleId;
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("conversation.sqlite");
    let store = SqliteConversationStore::open(ConversationId::generate(), &path).unwrap();
    let status = crate::sqlite::test_support::agent_status_message(
        "status",
        Utc::now(),
        &[AgentStatusModuleId::CodeMode],
    );
    store
        .initialize(&[user_message("a", "a"), status.clone()])
        .unwrap();
    let lineage = store
        .read_lineage_cut(store.load_head().unwrap().revision)
        .unwrap();
    let child = ConversationId::generate();
    SqliteConversationStore::create_fork(&path, &child, &lineage, 2).unwrap();
    let fork = SqliteConversationStore::open_bound_existing(
        child,
        &path,
        rusqlite::OpenFlags::SQLITE_OPEN_READ_WRITE,
    )
    .unwrap();
    let expected = crate::lineage_remap::reset_directory(&status).unwrap();
    let history = fork.projected_history().unwrap();
    assert_eq!(
        history.messages.get(1).unwrap().as_canonical(),
        Some(&expected)
    );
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
    start(&fork, &request);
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
    let sequence = start(&store, &request).started.sequence;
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
    use rustx_types::runtime::identity::{AgentId, SubagentId};
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("session.sqlite");
    let parent = SqliteConversationStore::open(
        ConversationId::new("conv_36524fd8-f674-7fc2-8125-06d01fee0e18"),
        &path,
    )
    .unwrap();
    let activation = SubagentId::for_conversation(parent.conversation_id(), 1);
    own_normal_subagent(&parent, &activation, &AgentId::new("agent-budget"));
    assert_eq!(parent.activation_budget().unwrap(), None);
    let id = child_conversation_id(activation.as_str());
    let child = SqliteConversationStore::open(id.clone(), &path).unwrap();
    child.initialize(&[]).unwrap();
    let initial = child.activation_budget().unwrap().unwrap();
    assert_eq!(initial.activation, activation);
    assert_eq!(initial.calls, 0);
    let first = selected(&child, "initial");
    assert!(child.consume_workflow_correction().unwrap());
    start(&child, &first);
    drop(child);
    let child = SqliteConversationStore::open(id, &path).unwrap();
    let replay = start(&child, &first);
    assert!(!child.consume_workflow_correction().unwrap());
    assert_eq!(
        replay.disposition,
        crate::ModelTurnStartCommitDisposition::IdempotentReplay
    );
    start(&child, &retry(&first));
    let second = selected(&child, "second");
    child.arm_request_start_fault_script([RequestStartFaultOperation::AfterCompletionInsert]);
    assert!(
        child
            .commit_model_turn_start(&[], &second, Utc::now())
            .is_err()
    );
    let observed = child.activation_budget().unwrap().unwrap();
    assert_eq!(observed.calls, 1);
    assert_eq!(observed.expires_at, initial.expires_at);
    for ordinal in 2..=100 {
        let request = selected(&child, &format!("fresh-{ordinal}"));
        start(&child, &request);
        if ordinal == 99 {
            assert!(child.activation_budget().unwrap().unwrap().report_only());
        }
        if ordinal == 100 {
            start(&child, &retry(&request));
        }
    }
    assert!(child.activation_budget().unwrap().unwrap().exhausted());
    let forbidden = selected(&child, "forbidden");
    assert!(matches!(
        child.commit_model_turn_start(&[], &forbidden, Utc::now()),
        Err(ConversationStoreError::ActivationExhausted)
    ));
    assert!(document(&child, &forbidden).is_none());
}
