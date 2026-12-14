use super::*;
use rustx::context::checkpoint::CheckpointMessage;
use rustx::durable::RequestStore;
use rustx::events::types::RuntimeEvent;
use rustx::message::types::{InboundKind, UserMessageBlock, UserSource};
use rustx::model::auxiliary::{
    AuxiliaryCallOutcome, AuxiliaryInputEvidence, AuxiliarySourceManifest, AuxiliarySourceRange,
    AuxiliarySourceRole,
};
use rustx::runtime::identity::MessageId;

fn user(index: usize, text: String) -> MessageBlock {
    MessageBlock::User(UserMessageBlock {
        id: MessageId::new(format!("msg_018f0000-0000-7000-8000-{index:012x}")),
        content: vec![UserContentBlock::Text(TextBlock { text })],
        source: UserSource::Human,
        kind: InboundKind::Message,
        timestamp: None,
    })
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn one_http_call_preserves_order_and_replays_after_reopen() {
    for count in [40, 100, 1025] {
        let Some(emulator) = ProviderEmulator::start("multi_source_summary").await else {
            return;
        };
        let mut history: Vec<_> = (0..count)
            .map(|i| user(i, format!("source-{i:04}")))
            .collect();
        // One final message satisfies the entire recent-history retention target.
        history.push(user(count, format!("retained-tail {}", "x".repeat(90_000))));
        let setup = Setup {
            initial_history: history,
            auxiliary: Some(format!("emulator/{SUMMARY_MODEL}")),
            ..Setup::new(&format!("emulator/{CHAT_MODEL}"))
        };
        let root = tempfile::tempdir().unwrap();
        let mut driver =
            Driver::start_in(tempfile::tempdir_in(&root).unwrap(), &emulator, &setup).await;
        driver.compact_context().await.expect("manual compaction");
        driver.submit(TURN_TWO);
        let (_, outcome) = driver.settle().await;
        assert!(
            matches!(outcome, RuntimeClientOutcome::Completed { .. }),
            "{outcome:?}"
        );
        let requests = emulator.requests().await;
        assert_eq!(requests.len(), 2);
        assert_eq!(requests[0]["model"], SUMMARY_MODEL);
        assert_eq!(requests[1]["model"], CHAT_MODEL);
        let transcript = (0..count)
            .map(|i| format!("[User]: source-{i:04}"))
            .collect::<Vec<_>>()
            .join("\\n\\n");
        let summary = body_text(&requests[0]);
        assert_eq!(summary.matches("source-").count(), count);
        assert!(summary.contains(&format!(
            "<retired-conversation>\\n{transcript}\\n</retired-conversation>"
        )));
        assert_primary(&body_text(&requests[1]));
        emulator.finish().await;

        await_history_len(&driver, 1).await;
        let snapshots = crate::common::request_snapshots(&driver.request_history());
        assert_eq!(snapshots.len(), 1);
        let primary = driver.reconstruct_request(&snapshots[0].identity).unwrap();
        assert_primary(&serde_json::to_string(&primary.messages).unwrap());
        report_capacity(count, &requests[0]["body"], &primary, &driver.store);
        let database = driver.access.database_path.clone();
        let id = driver.access.node.conversation_id.clone();
        driver.shutdown().await.unwrap();
        driver.root.disable_cleanup(true); // The enclosing TempDir owns cleanup after replay.
        drop(driver);
        let store = SqliteConversationStore::open_existing(id, &database).unwrap();
        assert!(
            store
                .load_canonical()
                .unwrap()
                .starts_with(&setup.initial_history)
        );
        assert_eq!(
            store.read_request_snapshots(None, 2).unwrap().snapshots,
            snapshots
        );
        assert_eq!(
            store
                .reconstruct_model_request(&snapshots[0].request_id)
                .unwrap(),
            primary
        );
        assert_manifest(&store, &setup.initial_history[..count]);
    }
}

fn report_capacity(
    sources: usize,
    summary: &serde_json::Value,
    primary: &rustx::model::ModelRequest,
    store: &SqliteConversationStore,
) {
    use rustx::context::tokens::{DefaultTokenEstimator, TokenEstimator, bytes_to_tokens};
    let bytes = |value: &serde_json::Value| {
        u64::try_from(serde_json::to_vec(value).unwrap().len()).unwrap()
    };
    let messages = summary["messages"].as_array().unwrap();
    let summary_parts: Vec<_> = messages
        .iter()
        .map(|message| {
            (
                message["role"].as_str().unwrap(),
                bytes_to_tokens(bytes(message)),
            )
        })
        .collect();
    let prompt = bytes(&serde_json::json!(primary.effective_system_prompt));
    let tools = bytes(&serde_json::json!(primary.tools));
    let history = primary
        .messages
        .visible_bytes(0..primary.messages.len())
        .unwrap();
    let estimate = DefaultTokenEstimator.estimate_frozen_request(primary);
    assert_eq!(estimate, bytes_to_tokens(prompt + tools + history));
    let checkpoints = store
        .projection_timeline(rustx::context::checkpoint::ProjectionActivationId(0), 2)
        .unwrap();
    let [record] = checkpoints.as_slice() else {
        panic!("one installed checkpoint")
    };
    eprintln!(
        "sources={sources} summary_wire_message_estimates={summary_parts:?} primary_prompt={} tools={} history={} primary_total={estimate} checkpoint_bytes={} pages={}",
        bytes_to_tokens(prompt),
        bytes_to_tokens(tools),
        bytes_to_tokens(history),
        record.bytes,
        record.pages
    );
}

fn assert_primary(body: &str) {
    assert!(body.contains("ordered history saved"));
    assert!(body.contains("retained-tail"));
    assert!(body.contains(TURN_TWO));
    assert!(!body.contains("source-"));
}

fn assert_manifest(store: &SqliteConversationStore, retired: &[MessageBlock]) {
    let head = store.projection_head().unwrap().unwrap();
    let CheckpointMessage::Derived(summary) = &head.candidate.items.first().unwrap().message else {
        panic!("expected the checkpoint to begin with the summary");
    };
    assert!(
        summary
            .sources
            .iter()
            .map(|source| source.message_id)
            .eq(retired.iter().map(MessageBlock::id).cloned())
    );
    let generation = head.candidate.summary_generation.as_ref().unwrap();
    let call_id = &generation.call_id;
    let expected: Vec<_> = (0..retired.len())
        .map(|i| AuxiliarySourceRange {
            projection_index: u32::try_from(i).unwrap(),
            role: AuxiliarySourceRole::User,
            byte_start: 0,
            byte_end: u32::try_from("[User]: source-0000".len()).unwrap(),
        })
        .collect();
    let mut replay = Vec::new();
    store
        .visit_summary_sources(call_id, |page| replay.extend_from_slice(page))
        .unwrap();
    assert_eq!(replay, expected);
    let manifest = AuxiliarySourceManifest::new(&expected).unwrap();
    let cut = store.auxiliary_audit_cut().unwrap();
    let call = store.load_auxiliary_call(call_id, cut).unwrap().unwrap();
    assert_eq!(call.outcome, Some(AuxiliaryCallOutcome::Completed));
    assert!(
        matches!(call.input, AuxiliaryInputEvidence::Compaction { source_manifest: Some(sealed), .. } if sealed == manifest)
    );
    let requests = store
        .read_auxiliary_call_requests(call_id, cut, None, 2)
        .unwrap();
    assert_eq!(requests.len(), 1);
    assert_eq!(requests[0].model, SUMMARY_MODEL);
    let mut events = Vec::new();
    let mut after = None;
    loop {
        let page = store.read_events(after, 128).unwrap();
        if page.events.is_empty() {
            break;
        }
        after = page.next_sequence;
        events.extend(page.events);
    }
    let starts: Vec<_> = events
        .iter()
        .filter_map(|entry| match &entry.event {
            RuntimeEvent::AuxiliaryCallStarted { call_id, .. } => Some(call_id),
            _ => None,
        })
        .collect();
    assert_eq!(starts, [call_id]);
    let progress: Vec<_> = events
        .iter()
        .filter_map(|entry| match &entry.event {
            RuntimeEvent::CompactionChunkAccepted {
                accepted_fragments,
                source_manifest,
                generation,
                ..
            } => Some((*accepted_fragments, source_manifest, generation.as_ref())),
            _ => None,
        })
        .collect();
    assert_eq!(progress, [(1, &manifest, Some(generation))]);
    assert_eq!(
        events
            .iter()
            .filter(|entry| matches!(entry.event, RuntimeEvent::CompactionCompleted { .. }))
            .count(),
        1
    );
}
