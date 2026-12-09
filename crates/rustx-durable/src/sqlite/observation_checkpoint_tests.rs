use crate::observation::MessageHeader;
use crate::observation::bounded::CHECKPOINT_PAGE_ITEMS;
use crate::observation::capture::Capture;
use crate::observation::content::{CanonicalContentComponent, ContentSource};
use crate::observation::transcript::{
    PreparedTranscriptHead, RuntimeClientMessageDescriptor, RuntimeClientTranscriptItem,
};
use rustx_types::message::content::TextBlock;
use rustx_types::message::types::{AssistantContentBlock, ReasoningBlock};

fn boundary_message(id: &str, target: usize) -> MessageBlock {
    fn value(id: &str, reasoning: String, text: String) -> MessageBlock {
        MessageBlock::Assistant(AssistantMessageBlock {
            aborted: false,
            id: MessageId::new(id),
            content: vec![
                AssistantContentBlock::Reasoning(ReasoningBlock {
                    origin: None,
                    text: Some(reasoning),
                    provider_state: None,
                }),
                AssistantContentBlock::Text(TextBlock { text }),
            ],
        })
    }
    fn filler(bytes: usize) -> String {
        let mut value = "水".repeat(bytes / 3);
        value.push_str(&"a".repeat(bytes % 3));
        value
    }
    let message = value(id, "reasoning 水😀".into(), "text 水😀".into());
    let base = serde_json::to_vec(&message).unwrap().len();
    assert!(target > base, "boundary target must exceed message framing");
    let padding = target - base;
    let reasoning = padding / 3;
    let message = value(
        id,
        format!("reasoning 水😀{}", filler(reasoning)),
        format!("text 水😀{}", filler(padding - reasoning)),
    );
    assert_eq!(serde_json::to_vec(&message).unwrap().len(), target);
    message
}

fn commit_boundary_message(
    store: &SqliteConversationStore,
    attempt: &AttemptId,
    message: &MessageBlock,
) {
    store
        .append_canonical_with_event(
            message,
            envelope(
                store.conversation_id(),
                &format!("event-{}", message.id().as_str()),
                Some(attempt.clone()),
                RuntimeEvent::AssistantMessageCommitted {
                    aborted: false,
                    message_id: message.id().clone(),
                },
            ),
        )
        .unwrap();
}

#[allow(clippy::too_many_lines)] // One fixture proves raw, public and prepared read invariants.
fn boundary_failure(target: usize) -> Option<String> {
    let store = store();
    store.initialize(&[]).unwrap();
    let attempt = response_start(&store, &format!("boundary-{target}"));
    let message = boundary_message(&format!("boundary-{target}"), target);
    commit_boundary_message(&store, &attempt, &message);
    response_complete(&store, &attempt);

    let bytes: Vec<u8> = store
        .lock()
        .unwrap()
        .query_row(
            "SELECT header_json FROM entries WHERE message_ordinal=1",
            [],
            |row| row.get(0),
        )
        .unwrap();
    let header: MessageHeader = serde_json::from_slice(&bytes).unwrap();
    if header.block_count != 2 {
        return Some(format!("expected two blocks, header has {}", header.block_count));
    }
    let blocks = header.collections.iter().any(|frontier| {
        frontier.domain
            == header.ledger_position.map_or_else(
                || "display/content".to_owned(),
                |position| format!("messages.ledger:{position}.blocks"),
            )
    });
    let payload = header.content.iter().any(|binding| {
        matches!(
            &binding.content_ref.source,
            ContentSource::CanonicalMessageBlock {
                component: CanonicalContentComponent::Payload,
                ..
            }
        )
    });
    if header.display.is_none() && header.block_count > 0 && !blocks {
        return Some(format!(
            "raw header dropped display without a blocks frontier (content bindings {}, collections {:?})",
            header.content.len(),
            header
                .collections
                .iter()
                .map(|frontier| frontier.domain.as_str())
                .collect::<Vec<_>>(),
        ));
    }
    if header.display.is_none() && header.block_count > 0 {
        let domain = header.ledger_position.map_or_else(
            || "display/content".to_owned(),
            |position| format!("messages.ledger:{position}.blocks"),
        );
        let frontier = header
            .collections
            .iter()
            .find(|frontier| frontier.domain == domain)
            .unwrap();
        if frontier.total != header.block_count
            || frontier.loaded != 0
            || frontier.next_offset != Some(0)
        {
            return Some(format!(
                "raw header frontier {frontier:?} does not advertise unloaded blocks"
            ));
        }
    }
    if header.display.is_none() && !blocks && !payload {
        return Some("raw header has neither blocks frontier nor payload binding".into());
    }

    let cut = store.observation_read_cut().unwrap();
    let head = store
        .observation_checkpoint_head(&cut, cut.read.journal, 32, &|| false)
        .unwrap();
    let id = message.id();
    let inline = head.transcript.entries.iter().any(|entry| {
        matches!(
            &entry.item,
            RuntimeClientTranscriptItem::Message { message } if message.id() == id
        )
    });
    if !inline {
        let Some(deferred) = head
            .transcript
            .deferred_entries
            .iter()
            .find(|item| item.identity == id.as_str())
        else {
            return Some("message absent from inline and deferred transcript output".into());
        };
        let Some(value) = &deferred.value else {
            return Some("deferred message descriptor has no value".into());
        };
        let descriptor: RuntimeClientMessageDescriptor =
            serde_json::from_value(value.clone()).unwrap();
        let descriptor_blocks = descriptor.collections.iter().any(|frontier| {
            frontier.domain.ends_with(".blocks") || frontier.domain == "display/content"
        });
        let descriptor_payload = descriptor.content.iter().any(|binding| {
            matches!(
                &binding.content_ref.source,
                ContentSource::CanonicalMessageBlock {
                    component: CanonicalContentComponent::Payload,
                    ..
                }
            )
        });
        if !descriptor_blocks && !descriptor_payload {
            return Some(
                "deferred descriptor has neither blocks frontier nor payload binding".into(),
            );
        }
    }

    let total = head.transcript_rows.len();
    let header = PreparedTranscriptHead::new(head.transcript_rows.clone());
    let mut capture = Capture::new(cut.read.journal);
    let entries = header.capture(&mut capture).0.into_entries();
    if entries.len() != total {
        return Some(format!(
            "prepared head captured {} of {total} rows",
            entries.len()
        ));
    }
    let Some(frontier) = capture
        .collections
        .iter()
        .find(|frontier| frontier.domain == "transcript.entries")
    else {
        return Some("prepared page has no transcript.entries frontier".into());
    };
    if frontier.loaded != frontier.total || frontier.total != total as u64 {
        return Some(format!(
            "transcript.entries frontier loaded {} total {} rows {total}",
            frontier.loaded, frontier.total
        ));
    }
    None
}

#[test]
fn assistant_message_size_boundary_keeps_body_renderable() {
    let mut failures = Vec::new();
    for target in (13_000..=17_500).step_by(37) {
        if let Some(failure) = boundary_failure(target) {
            failures.push(format!("{target}: {failure}"));
        }
    }
    assert!(
        failures.is_empty(),
        "boundary failures:\n{}",
        failures.join("\n")
    );
}

#[test]
fn dropped_inline_blocks_advertise_an_unloaded_blocks_frontier() {
    let store = store();
    store.initialize(&[]).unwrap();
    let attempt = response_start(&store, "loaded-frontier-reset");
    let message = MessageBlock::Assistant(AssistantMessageBlock {
        aborted: false,
        id: MessageId::new("loaded-frontier-reset-message"),
        content: (0..=CHECKPOINT_PAGE_ITEMS)
            .map(|_| {
                AssistantContentBlock::Text(TextBlock {
                    text: "x".repeat(1024),
                })
            })
            .collect(),
    });
    commit_boundary_message(&store, &attempt, &message);
    let bytes: Vec<u8> = store
        .lock()
        .unwrap()
        .query_row(
            "SELECT header_json FROM entries WHERE message_ordinal=1",
            [],
            |row| row.get(0),
        )
        .unwrap();
    let header: MessageHeader = serde_json::from_slice(&bytes).unwrap();
    assert!(header.display.is_none());
    assert_eq!(header.block_count, CHECKPOINT_PAGE_ITEMS as u64 + 1);
    let frontier = header
        .collections
        .iter()
        .find(|frontier| frontier.domain == "messages.ledger:1.blocks")
        .unwrap();
    assert_eq!(frontier.total, header.block_count);
    assert_eq!(frontier.loaded, 0);
    assert_eq!(frontier.next_offset, Some(0));
}

fn checkpoint_head_oracle(
    store: &SqliteConversationStore,
    cut: &ObservationReadCut,
    through: u64,
    limit: usize,
) -> Result<crate::observation::CheckpointHead, ConversationStoreError> {
    let mut transcript = crate::observation::transcript::transcript_header_view(
        store.transcript_header_page(cut, None, limit)?,
    );
    crate::response_completed::decorate_through(store, &mut transcript, through)?;
    let occupancy = store.observation_occupancy(through)?;
    let trace_total = store.observation_trace_total(through)?;
    let projection_head = store.observation_projection_head(through)?;
    Ok(crate::observation::CheckpointHead {
        transcript_rows: transcript.entries.iter().cloned().map(|entry| crate::observation::transcript::PreparedTranscriptRow::new(cut.read.conversation_id.clone(), entry)).collect(),
        transcript,
        occupancy,
        trace_total,
        projection_head,
    })
}

#[test]
fn checkpoint_head_keeps_one_wal_snapshot_across_concurrent_source_changes() {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("checkpoint-head.sqlite");
    let conversation = ConversationId::generate();
    let writer = Arc::new(SqliteConversationStore::open(conversation.clone(), &path).unwrap());
    writer.initialize(&[]).unwrap();
    let attempt = response_start(&writer, "checkpoint-snapshot");
    response_message(&writer, &attempt, "checkpoint-snapshot-message");
    response_complete(&writer, &attempt);
    let reader = SqliteConversationStore::open_existing(conversation, &path).unwrap();
    let cut = reader.observation_read_cut().unwrap();
    let original = checkpoint_head_oracle(&reader, &cut, cut.read.journal, 32).unwrap();
    let reached = Arc::new(AtomicBool::new(false));
    let observed = reached.clone();
    super::super::observation_checkpoint::probe_after_transcript(move || {
        let changed = writer
            .lock()
            .unwrap()
            .execute(
                "UPDATE entries SET event_json=json_set(event_json,'$.sequence',999999) WHERE observation_assistant_ledger IS NOT NULL",
                [],
            )
            .unwrap();
        assert!(
            changed > 0,
            "the competing writer must change selected source evidence"
        );
        observed.store(true, Ordering::SeqCst);
    });
    assert_eq!(
        reader
            .observation_checkpoint_head(&cut, cut.read.journal, 32, &|| false)
            .unwrap(),
        original,
    );
    assert!(reached.load(Ordering::SeqCst));
    let expected = checkpoint_head_oracle(&reader, &cut, cut.read.journal, 32).unwrap_err();
    let actual = reader
        .observation_checkpoint_head(&cut, cut.read.journal, 32, &|| false)
        .unwrap_err();
    assert_eq!(actual.to_string(), expected.to_string());
    assert!(matches!(actual, ConversationStoreError::Storage(_)));
}

#[test]
fn checkpoint_head_preserves_cut_bound_and_source_error_order() {
    let store = store();
    store.initialize(&[]).unwrap();
    let attempt = response_start(&store, "checkpoint-errors");
    response_message(&store, &attempt, "checkpoint-errors-message");
    response_complete(&store, &attempt);
    let cut = store.observation_read_cut().unwrap();
    let mut foreign = cut.clone();
    foreign.read.conversation_id = ConversationId::generate();
    let mut mutated = cut.clone();
    mutated.read.mutation_revision += 1;
    let mut future = cut.clone();
    future.read.journal += 1;
    for (selected, through, limit) in [
        (&foreign, cut.read.journal + 1, 0),
        (&mutated, cut.read.journal, 32),
        (&future, future.read.journal, 32),
        (&cut, cut.read.journal, 0),
        (&cut, cut.read.journal, 33),
        (&cut, cut.read.journal + 1, 32),
    ] {
        let expected = checkpoint_head_oracle(&store, selected, through, limit).unwrap_err();
        let actual = store
            .observation_checkpoint_head(selected, through, limit, &|| false)
            .unwrap_err();
        assert_eq!(actual.to_string(), expected.to_string());
        assert_eq!(
            std::mem::discriminant(&actual),
            std::mem::discriminant(&expected)
        );
    }
    for damage in [
        "UPDATE entries SET header_json=x'7b'",
        "UPDATE entries SET event_json=json_set(event_json,'$.sequence',999999) WHERE observation_assistant_ledger IS NOT NULL",
        "UPDATE conversations SET record=json_set(record,'$.seed.occupancy_json','{') WHERE rowid=1",
        "UPDATE entries SET event_json_digest=zeroblob(32) WHERE trace_anchor_total IS NOT NULL",
    ] {
        let damaged = super::store();
        damaged.initialize(&[]).unwrap();
        let attempt = response_start(&damaged, "checkpoint-damaged");
        response_message(&damaged, &attempt, "checkpoint-damaged-message");
        response_complete(&damaged, &attempt);
        let cut = damaged.observation_read_cut().unwrap();
        damaged.lock().unwrap().execute_batch(damage).unwrap();
        let expected = checkpoint_head_oracle(&damaged, &cut, cut.read.journal, 32).unwrap_err();
        let actual = damaged
            .observation_checkpoint_head(&cut, cut.read.journal, 32, &|| false)
            .unwrap_err();
        assert_eq!(actual.to_string(), expected.to_string(), "{damage}");
        assert_eq!(
            std::mem::discriminant(&actual),
            std::mem::discriminant(&expected)
        );
    }
}

#[test]
fn checkpoint_head_keeps_projection_and_occupancy_at_the_same_historical_cut() {
    let store = store();
    store
        .initialize(&[user_message("checkpoint-head-original", "original")])
        .unwrap();
    let before = store.observation_read_cut().unwrap();
    let before_head = checkpoint_head_oracle(&store, &before, before.read.journal, 32).unwrap();
    let receipt = store
        .commit_projection(observation_projection_input(
            &store,
            "checkpoint-head-activation",
        ))
        .unwrap();
    let cut = store.observation_read_cut().unwrap();
    let expected = checkpoint_head_oracle(&store, &cut, cut.read.journal, 32).unwrap();
    assert!(expected.occupancy.is_some());
    assert_eq!(
        expected.projection_head.as_ref().unwrap().activation_id,
        receipt.checkpoint.activation.activation
    );
    assert_eq!(
        store
            .observation_checkpoint_head(&before, before.read.journal, 32, &|| false)
            .unwrap(),
        before_head
    );
    assert_eq!(
        store
            .observation_checkpoint_head(&cut, cut.read.journal, 32, &|| false)
            .unwrap(),
        expected
    );
    store
        .lock()
        .unwrap()
        .execute(
            "UPDATE entries SET record=json_set(record,'$.observation_header','{') WHERE context=3",
            [],
        )
        .unwrap();
    let expected = checkpoint_head_oracle(&store, &cut, cut.read.journal, 32).unwrap_err();
    let actual = store
        .observation_checkpoint_head(&cut, cut.read.journal, 32, &|| false)
        .unwrap_err();
    assert_eq!(actual.to_string(), expected.to_string());
    assert_eq!(
        store
            .observation_checkpoint_head(&before, before.read.journal, 32, &|| false)
            .unwrap(),
        before_head
    );
}

#[test]
fn checkpoint_read_reuses_one_actual_native_head_for_response_and_statistics() {
    let store = store();
    store.initialize(&[user_message("verified-cut-user", "exact user body")]).unwrap();
    let attempt = response_start(&store, "verified-cut");
    response_message(&store, &attempt, "verified-cut-message");
    response_complete(&store, &attempt);
    let cut = store.observation_read_cut().unwrap();
    let expected = checkpoint_head_oracle(&store, &cut, cut.read.journal, 32).unwrap();
    // SQLite's statement RUN counter records actual executions, including
    // cached statements. It is not an instrumentation counter beside the code.
    let queries = [
        super::super::reading::CUT_SQL,
        "SELECT (record->>'$.event_seq'),(SELECT COALESCE(MAX(message_ordinal),0) FROM entries WHERE message_ordinal IS NOT NULL),COALESCE((SELECT max(position) FROM visible_transcript),0) FROM conversations WHERE rowid=1",
        "SELECT (record->>'$.event_seq') FROM conversations WHERE rowid=1",
    ];
    {
        let connection = store.lock().unwrap();
        for query in queries {
            connection.prepare_cached(query).unwrap().reset_status(rusqlite::StatementStatus::Run);
        }
    }
    let actual = store.observation_checkpoint_head(&cut, cut.read.journal, 32, &|| false).unwrap();
    assert_eq!(actual, expected);
    let connection = store.lock().unwrap();
    let counts: Vec<_> = queries.into_iter().map(|query| connection.prepare_cached(query).unwrap().get_status(rusqlite::StatementStatus::Run)).collect();
    assert_eq!(counts, [1, 0, 0], "one actual cut without redundant native-head queries");
}

#[test]
fn transaction_cut_proof_rejects_writes_and_savepoint_rollback_without_reusing_facts() {
    for rollback in [false, true] {
        let store = store();
        store.initialize(&[user_message("proof-mutation", "original")]).unwrap();
        let cut = store.observation_read_cut().unwrap();
        let mut connection = store.lock().unwrap();
        let transaction = connection.transaction().unwrap();
        let proof = super::super::observation::ValidatedCut::new(&transaction, store.conversation_id(), &cut).unwrap();
        let expected = super::super::observation_statistics::read_validated(&proof).unwrap();
        if rollback {
            transaction.execute_batch("SAVEPOINT after_read_proof").unwrap();
        }
        assert!(transaction.execute("UPDATE entries SET header_json=header_json", []).unwrap() > 0);
        if rollback {
            transaction.execute_batch("ROLLBACK TO after_read_proof; RELEASE after_read_proof").unwrap();
        }
        let error = super::super::observation_statistics::read_validated(&proof).unwrap_err();
        assert!(matches!(error, ConversationStoreError::Storage(ref text) if text == "validated observation transaction changed"));
        // Revalidation in the current write transaction remains supported. It
        // cannot admit response cache entries, but its native reads are valid.
        let fresh = super::super::observation::ValidatedCut::new(&transaction, store.conversation_id(), &cut).unwrap();
        assert_eq!(super::super::observation_statistics::read_validated(&fresh).unwrap(), expected);
    }
}

#[test]
fn checkpoint_shared_cut_preserves_order_when_multiple_native_domains_are_corrupt() {
    for damage in [
        "UPDATE entries SET header_json=x'7b'; UPDATE entries SET event_json=json_set(event_json,'$.sequence',999999) WHERE observation_assistant_ledger IS NOT NULL",
        "UPDATE entries SET event_json=json_set(event_json,'$.sequence',999999) WHERE observation_assistant_ledger IS NOT NULL; UPDATE conversations SET record=json_set(record,'$.seed.occupancy_json','{') WHERE rowid=1",
        "UPDATE conversations SET record=json_set(record,'$.seed.occupancy_json','{') WHERE rowid=1; UPDATE entries SET event_json_digest=zeroblob(32) WHERE trace_anchor_total IS NOT NULL",
    ] {
        let store = store();
        store.initialize(&[]).unwrap();
        let attempt = response_start(&store, "proof-error-order");
        response_message(&store, &attempt, "proof-error-order-message");
        response_complete(&store, &attempt);
        let cut = store.observation_read_cut().unwrap();
        store.lock().unwrap().execute_batch(damage).unwrap();
        let expected = checkpoint_head_oracle(&store, &cut, cut.read.journal, 32).unwrap_err();
        let actual = store.observation_checkpoint_head(&cut, cut.read.journal, 32, &|| false).unwrap_err();
        assert_eq!(std::mem::discriminant(&actual), std::mem::discriminant(&expected), "{damage}");
        assert_eq!(actual.to_string(), expected.to_string(), "{damage}");
    }
}

#[test]
fn checkpoint_complete_rows_reuse_only_verified_body_and_response_owners() {
    let store = store();
    store.initialize(&[user_message("prepared-native-user", "original user body")]).unwrap();
    let attempt = response_start(&store, "prepared-native");
    response_message(&store, &attempt, "prepared-native-message");
    response_complete(&store, &attempt);
    let before = store.observation_read_cut().unwrap();
    let original = store.observation_checkpoint_head(&before, before.read.journal, 32, &|| false).unwrap();
    assert_eq!(original.transcript_rows.len(), 2, "both ordinary user and completed assistant are in the real fixture");
    let _active = response_start(&store, "prepared-native-unrelated");
    let cut = store.observation_read_cut().unwrap();
    let repeated = store.observation_checkpoint_head(&cut, cut.read.journal, 32, &|| false).unwrap();
    assert_eq!(original.transcript.entries, repeated.transcript.entries);
    for (first, second) in original.transcript_rows.iter().zip(&repeated.transcript_rows) {
        assert!(first.same_owner(second), "unchanged exact body and authenticated response retain one complete-row owner");
    }
    let historical = store.observation_checkpoint_head(&before, before.read.journal, 32, &|| false).unwrap();
    assert_eq!(historical.transcript, original.transcript);
    assert!(historical.transcript_rows.iter().zip(&original.transcript_rows).all(|(a,b)| a.same_owner(b)));
    // A coherent descriptor rewrite at the same cursor must not reuse the old
    // row merely because its response facts/cursor are unchanged.
    {
        let connection = store.lock().unwrap();
        let bytes: Vec<u8> = connection.query_row("SELECT header_json FROM entries WHERE message_ordinal=1", [], |row| row.get(0)).unwrap();
        let mut header: crate::observation::MessageHeader = serde_json::from_slice(&bytes).unwrap();
        header.display = Some(user_message("prepared-native-user", "coherently changed user body"));
        connection.execute("UPDATE entries SET header_json=?1 WHERE message_ordinal=1", [serde_json::to_vec(&header).unwrap()]).unwrap();
    }
    let changed = store.observation_checkpoint_head(&cut, cut.read.journal, 32, &|| false).unwrap();
    assert!(!original.transcript_rows[0].same_owner(&changed.transcript_rows[0]));
    assert_ne!(original.transcript_rows[0].value(), changed.transcript_rows[0].value());
    assert_eq!(changed, checkpoint_head_oracle(&store, &cut, cut.read.journal, 32).unwrap());
    assert_eq!(original.transcript_rows[0].value(), *original.transcript.entries[0], "an old owner still discloses its original body");
    store.lock().unwrap().execute("UPDATE entries SET header_json=x'7b' WHERE message_ordinal=1", []).unwrap();
    let expected = checkpoint_head_oracle(&store, &cut, cut.read.journal, 32).unwrap_err();
    let actual = store.observation_checkpoint_head(&cut, cut.read.journal, 32, &|| false).unwrap_err();
    assert_eq!(actual.to_string(), expected.to_string());
}

#[test]
fn checkpoint_tool_rows_share_cut_proof_but_keep_each_native_tool_validation() {
    let store = store();
    store.initialize(&[]).unwrap();
    let attempt = response_start(&store, "verified-tool-rows");
    for index in 0..2 {
        let (mut proposal, _) = derived_enrichment_proposal();
        let MessageBlock::Assistant(assistant) = &mut proposal else { unreachable!() };
        assistant.id = MessageId::new(format!("verified-tool-row-{index}"));
        let AssistantContentBlock::ToolCall(call) = &mut assistant.content[0] else { unreachable!() };
        call.id = ToolCallId::new(format!("verified-tool-call-{index}"));
        store.append_canonical_with_event(&proposal, envelope(
            store.conversation_id(),
            &format!("verified-tool-commit-{index}"),
            Some(attempt.clone()),
            RuntimeEvent::AssistantMessageCommitted { aborted: false, message_id: proposal.id().clone() },
        )).unwrap();
    }
    response_complete(&store, &attempt);
    let cut = store.observation_read_cut().unwrap();
    let expected = checkpoint_head_oracle(&store, &cut, cut.read.journal, 32).unwrap();
    let query = super::super::reading::CUT_SQL;
    store.lock().unwrap().prepare_cached(query).unwrap().reset_status(rusqlite::StatementStatus::Run);
    super::super::observation_response::row_work();
    super::super::observation::descriptor_work();
    super::super::observation_tools::page_work();
    let actual = store.observation_checkpoint_head(&cut, cut.read.journal, 32, &|| false).unwrap();
    assert_eq!(actual, expected);
    assert_eq!(actual.transcript.entries.len(), 2);
    assert!(actual.transcript.entries.iter().all(|entry| !entry.tool_calls.is_empty()));
    assert_eq!(store.lock().unwrap().prepare_cached(query).unwrap().get_status(rusqlite::StatementStatus::Run), 1);
    assert_eq!(super::super::observation_response::row_work(), (2, 0));
    assert_eq!(super::super::observation::descriptor_work(), (2, 0));
    assert_eq!(super::super::observation_tools::page_work(), 2);
    let repeated = store.observation_checkpoint_head(&cut, cut.read.journal, 32, &|| false).unwrap();
    assert!(actual.transcript_rows.iter().zip(&repeated.transcript_rows).all(|(a,b)| a.same_owner(b)), "independently validated Tool inputs retain the complete immutable row");
    assert_eq!(super::super::observation_response::row_work(), (0, 2));
    assert_eq!(super::super::observation::descriptor_work(), (0, 2), "message descriptor decoding is reused while each Tool page is still read and validated");
    assert_eq!(super::super::observation_tools::page_work(), 2, "proof retention reuses the mandatory native encodes, without another encoding pass");
    // The second Tool's canonical block is invalid. The reader must check
    // its body independently instead of inheriting the first row's proof.
    assert_eq!(store.lock().unwrap().execute("UPDATE entries SET record=json_set(record,'$.message',json(json_set(message_json,'$.content[0].type','invalid'))) WHERE message_ordinal=1", []).unwrap(), 1);
    let expected = checkpoint_head_oracle(&store, &cut, cut.read.journal, 32).unwrap_err();
    store.lock().unwrap().prepare_cached(query).unwrap().reset_status(rusqlite::StatementStatus::Run);
    let actual = store.observation_checkpoint_head(&cut, cut.read.journal, 32, &|| false).unwrap_err();
    assert_eq!(actual.to_string(), expected.to_string());
    assert_eq!(store.lock().unwrap().prepare_cached(query).unwrap().get_status(rusqlite::StatementStatus::Run), 1);
    // Public historical Tool pages still validate their caller-provided cut,
    // before exposing either a locator failure or the broken block.
    let mut foreign = cut.clone();
    foreign.read.conversation_id = ConversationId::generate();
    let connection = store.lock().unwrap();
    let error = super::super::observation_tools::page(&connection, store.conversation_id(), &foreign,
        &rustx_types::observation::content::CanonicalContentLocator::ByLedgerPosition { position: 1 }, 0, 32).unwrap_err();
    assert!(matches!(error, ConversationStoreError::ObservationCutExpired));
}

include!("observation_tool_row_reuse_tests.rs");

#[test]
fn checkpoint_tail_reuses_descriptor_decoding_and_shared_response_facts() {
    let store = store();
    store.initialize(&[]).unwrap();
    for index in 0..8 {
        let name = format!("checkpoint-descriptor-{index}");
        let attempt = response_start(&store, &name);
        response_message(&store, &attempt, &name);
        response_complete(&store, &attempt);
    }
    let before = store.observation_read_cut().unwrap();
    super::super::observation::descriptor_work();
    let original = store
        .observation_checkpoint_head(&before, before.read.journal, 8, &|| false)
        .unwrap();
    assert_eq!(super::super::observation::descriptor_work(), (8, 0));
    assert_eq!(original.transcript.entries.len(), 8);
    for advance in [false, true] {
        if advance {
            response_start(&store, "checkpoint-descriptor-unrelated");
        }
        let cut = store.observation_read_cut().unwrap();
        super::super::observation_response::ownership_work();
        super::super::observation_response::row_work();
        let repeated = store
            .observation_checkpoint_head(&cut, cut.read.journal, 8, &|| false)
            .unwrap();
        assert_eq!(
            super::super::observation::descriptor_work(),
            (0, 8),
            "exact current descriptor bytes replace eight JSON decodes, including after an unrelated append"
        );
        assert_eq!(
            super::super::observation_response::ownership_work(),
            (0, 0, 0),
            "shared response facts are materialized directly into public fields without an intermediate item clone"
        );
        assert_eq!(super::super::observation_response::row_work(), (0, 8));
        assert_eq!(repeated.transcript.entries, original.transcript.entries);
        assert!(
            original
                .transcript_rows
                .iter()
                .zip(&repeated.transcript_rows)
                .all(|(a, b)| a.same_owner(b))
        );
        assert_eq!(
            repeated,
            checkpoint_head_oracle(&store, &cut, cut.read.journal, 8).unwrap()
        );
        super::super::observation::descriptor_work();
    }
}

#[test]
fn checkpoint_descriptor_reuse_keeps_running_decoration_and_exact_current_bytes() {
    let store = store();
    store.initialize(&[]).unwrap();
    let attempt = response_start(&store, "checkpoint-descriptor-running");
    response_message(&store, &attempt, "checkpoint-descriptor-running-message");
    let before = store.observation_read_cut().unwrap();
    let running = store
        .observation_checkpoint_head(&before, before.read.journal, 8, &|| false)
        .unwrap();
    assert!(running.transcript.entries[0].response_pending);
    response_complete(&store, &attempt);
    let cut = store.observation_read_cut().unwrap();
    super::super::observation::descriptor_work();
    let complete = store
        .observation_checkpoint_head(&cut, cut.read.journal, 8, &|| false)
        .unwrap();
    assert_eq!(super::super::observation::descriptor_work(), (0, 1));
    assert!(!complete.transcript.entries[0].response_pending);
    assert!(complete.transcript.entries[0].completed_response.is_some());
    assert!(!running.transcript_rows[0].same_owner(&complete.transcript_rows[0]));
    assert!(running.transcript_rows[0].same_body(&complete.transcript_rows[0]));
    assert_eq!(
        complete,
        checkpoint_head_oracle(&store, &cut, cut.read.journal, 8).unwrap()
    );
    // Actual descriptor bytes, identity, ledger and journal are always read and
    // compared. A cached typed value cannot cover corrupt or coherently edited storage.
    store
        .lock()
        .unwrap()
        .execute(
            "UPDATE entries SET header_json=x'7b' WHERE message_ordinal=1",
            [],
        )
        .unwrap();
    let expected = checkpoint_head_oracle(&store, &cut, cut.read.journal, 8).unwrap_err();
    let actual = store
        .observation_checkpoint_head(&cut, cut.read.journal, 8, &|| false)
        .unwrap_err();
    assert_eq!(actual.to_string(), expected.to_string());
    assert_eq!(
        running.transcript_rows[0].value(),
        *running.transcript.entries[0]
    );
}

#[test]
fn retired_checkpoint_head_runs_no_statement_and_keeps_the_cut_readable() {
    let store = store();
    let attempt = response_start(&store, "checkpoint-retired");
    response_message(&store, &attempt, "checkpoint-retired-message");
    response_complete(&store, &attempt);
    let cut = store.observation_read_cut().unwrap();
    store.begin_query_work();
    let retired = store.observation_checkpoint_head(&cut, cut.read.journal, 32, &|| true);
    assert!(store.finish_query_work().is_empty());
    assert!(matches!(
        retired,
        Err(ConversationStoreError::ObservationCutExpired)
    ));
    assert_eq!(
        store
            .observation_checkpoint_head(&cut, cut.read.journal, 32, &|| false)
            .unwrap(),
        checkpoint_head_oracle(&store, &cut, cut.read.journal, 32).unwrap()
    );
}
