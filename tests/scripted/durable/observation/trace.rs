mod auxiliary;

use rustx_session::model::snapshot::RequestSnapshot;
use rustx_session::sqlite::test_support::*;
use rustx_session::sqlite::*;

use chrono::Utc;
use rusqlite::params;
use rustx_events::types::{RuntimeEvent, RuntimeEventEnvelope};
use rustx_identity::TurnId;
use rustx_identity::{
    AttemptId, ConversationId, MessageId, PublicationStreamId, ToolCallId, ToolId,
};
use rustx_session::observation::RequestFieldSource;
use rustx_session::stream::{PublicationFrame, PublicationPayload, PublicationStreamStart};
use rustx_session::{LineageSeed, StoreError};
use rustx_transcript::message::types::AssistantMessageBlock;
use rustx_transcript::message::types::{AssistantContentBlock, ContentBlockIndex, MessageBlock};
use rustx_transcript::model::finish::ModelFinishReason;
use rustx_transcript::tools::types::ToolCall;

fn trace_batch_append(store: &Session, first: usize, count: usize) -> Vec<u64> {
    let mut sequences = Vec::new();
    for index in first..first + count {
        let attempt = AttemptId::new(format!("trace-batch-{index}"));
        let started = store
            .append_fixture_event(envelope(
                store.conversation_id(),
                &format!("trace-batch-start-{index}"),
                Some(attempt.clone()),
                RuntimeEvent::AttemptStarted {
                    attempt_id: attempt.clone(),
                },
            ))
            .unwrap();
        let mut turn = envelope(
            store.conversation_id(),
            &format!("trace-batch-turn-{index}"),
            Some(attempt.clone()),
            RuntimeEvent::TurnStarted,
        );
        turn.turn_id = Some(TurnId::new("1"));
        let turn = store.append_fixture_event(turn).unwrap();
        sequences.extend([started.sequence, turn.sequence]);
        response_complete(store, &attempt);
    }
    sequences
}

#[test]
fn trace_fact_batch_matches_point_reads_at_old_cuts_and_page_bounds() {
    use rustx_session::observation::{TraceFactKind, TraceFactQuery, TraceFactScope};
    let store = store();
    store.initialize(&[]).unwrap();
    let mut sequences = trace_batch_append(&store, 0, 20);
    let old_cut = store.observation_read_cut().unwrap();
    sequences.extend(trace_batch_append(&store, 20, 20));
    let latest = store.observation_read_cut().unwrap();
    let connection = store.lock().unwrap();
    for cut in [&old_cut, &latest] {
        for ascending in [false, true] {
            for limit in [1, 7, 32] {
                let query = TraceFactQuery {
                    scope: TraceFactScope::All,
                    kinds: vec![
                        TraceFactKind::TurnStarted,
                        TraceFactKind::AttemptStarted,
                        TraceFactKind::TurnStarted,
                    ],
                    before: Some(73),
                    after: 7,
                    ascending,
                    limit,
                };
                let mut selected: Vec<_> = sequences
                    .iter()
                    .copied()
                    .filter(|sequence| {
                        *sequence > 7 && *sequence < 73 && *sequence <= cut.read.journal
                    })
                    .collect();
                if !ascending {
                    selected.reverse();
                }
                selected.truncate(limit);
                let expected: Vec<_> = selected
                    .iter()
                    .map(|sequence| {
                        observation_trace::header(&connection, *sequence, cut.read.journal).unwrap()
                    })
                    .collect();
                observation_trace::take_header_queries();
                observation_trace::read_work();
                assert_eq!(
                    observation_trace::facts(&connection, cut, &query).unwrap(),
                    expected
                );
                assert_eq!(observation_trace::take_header_queries(), selected.len());
                assert_eq!(observation_trace::read_work().0, selected.len());
            }
        }
    }
    let empty = TraceFactQuery {
        scope: TraceFactScope::All,
        kinds: vec![TraceFactKind::AttemptStarted],
        before: None,
        after: latest.read.journal,
        ascending: true,
        limit: 32,
    };
    assert_eq!(
        observation_trace::facts(&connection, &latest, &empty).unwrap(),
        [] as [rustx_session::trace::TraceFactHeader; 0]
    );
    assert_eq!(observation_trace::take_header_queries(), 0);
}

#[test]
fn trace_fact_batch_keeps_selected_corruption_order_and_unselected_rows_unread() {
    use rustx_session::observation::{TraceFactKind, TraceFactQuery, TraceFactScope};
    let store = store();
    store.initialize(&[]).unwrap();
    let sequences = trace_batch_append(&store, 0, 4);
    let cut = store.observation_read_cut().unwrap();
    let connection = store.lock().unwrap();
    let mut query = TraceFactQuery {
        scope: TraceFactScope::All,
        kinds: vec![TraceFactKind::AttemptStarted, TraceFactKind::TurnStarted],
        before: None,
        after: 0,
        ascending: true,
        limit: 1,
    };
    let first = observation_trace::header(&connection, sequences[0], cut.read.journal).unwrap();
    connection
        .execute(
            "UPDATE entries SET event_json=json_set(event_json,'$.timestamp','not-a-time') WHERE wire_sequence=?1",
            [sequences[7]],
        )
        .unwrap();
    observation_trace::read_work();
    assert_eq!(
        observation_trace::facts(&connection, &cut, &query).unwrap(),
        [first]
    );
    assert_eq!(observation_trace::read_work().0, 1);

    connection
        .execute(
            "UPDATE entries SET event_json=json_set(event_json,'$.timestamp','not-a-time') WHERE wire_sequence=?1",
            [sequences[0]],
        )
        .unwrap();
    connection
        .execute(
            "UPDATE entries SET event_json=json_remove(event_json,'$.timestamp') WHERE wire_sequence=?1",
            [sequences[1]],
        )
        .unwrap();
    query.before = Some(sequences[2]);
    query.limit = 2;
    let mut failures = Vec::new();
    for (ascending, first) in [(true, sequences[0]), (false, sequences[1])] {
        query.ascending = ascending;
        let expected = observation_trace::header(&connection, first, cut.read.journal).unwrap_err();
        let actual = observation_trace::facts(&connection, &cut, &query).unwrap_err();
        assert_eq!(format!("{actual:?}"), format!("{expected:?}"));
        failures.push(format!("{actual:?}"));
    }
    assert_ne!(failures[0], failures[1]);
    connection
        .execute(
            "UPDATE entries SET event_json=json_set(event_json,'$.timestamp','not-a-time') WHERE wire_sequence=?1",
            [sequences[2]],
        )
        .unwrap();
    query.before = None;
    assert!(matches!(
        observation_trace::facts(&connection, &cut, &query),
        Err(StoreError::Storage(_))
    ));
}

#[test]
fn trace_fact_batch_preserves_owner_anchor_validation_before_holes() {
    use rustx_session::observation::{TraceFactKind, TraceFactQuery, TraceFactScope};
    use rustx_session::sqlite::test_support::{response_complete, response_start};
    let store = store();
    store.initialize(&[]).unwrap();
    let attempt = response_start(&store, "trace-batch-owner");
    let old_cut = store.observation_read_cut().unwrap();
    let start = old_cut.read.journal;
    response_complete(&store, &attempt);
    let cut = store.observation_read_cut().unwrap();
    let terminal = cut.read.journal;
    let connection = store.lock().unwrap();
    let query = TraceFactQuery {
        scope: TraceFactScope::Owner {
            anchor_sequence: start,
        },
        kinds: vec![
            TraceFactKind::AttemptStarted,
            TraceFactKind::AttemptCompleted,
        ],
        before: None,
        after: 0,
        ascending: true,
        limit: 32,
    };
    let expected: Vec<_> = [start, terminal]
        .iter()
        .map(|sequence| {
            observation_trace::header(&connection, *sequence, cut.read.journal).unwrap()
        })
        .collect();
    observation_trace::take_header_queries();
    assert_eq!(
        observation_trace::facts(&connection, &cut, &query).unwrap(),
        expected
    );
    assert_eq!(observation_trace::take_header_queries(), expected.len() + 1);
    connection
        .execute(
            "UPDATE entries SET event_json=json_set(event_json,'$.timestamp','not-a-time') WHERE wire_sequence=?1",
            [terminal],
        )
        .unwrap();
    assert!(matches!(
        observation_trace::facts(&connection, &cut, &query),
        Err(StoreError::Storage(_))
    ));
    assert_eq!(
        observation_trace::facts(&connection, &old_cut, &query).unwrap(),
        expected[..1]
    );
    connection
        .execute(
            "UPDATE entries SET event_json=json_set(event_json,'$.timestamp','not-a-time') WHERE wire_sequence=?1",
            [start],
        )
        .unwrap();
    let expected = observation_trace::header(&connection, start, cut.read.journal).unwrap_err();
    assert_eq!(
        format!(
            "{:?}",
            observation_trace::facts(&connection, &cut, &query).unwrap_err()
        ),
        format!("{expected:?}")
    );
}

fn trace_raw_seed() -> (LineageSeed, Vec<u8>) {
    use rustx_session::CanonicalRawToolArguments;
    use rustx_transcript::message::types::ContentBlockIndex;
    let raw = format!(
        " {{\"n\":1.0000,{}\"integer\":18446744073709551615,\"escaped\":\"\\u6c34\"}} \n",
        " ".repeat(70_000)
    )
    .into_bytes();
    let message = MessageBlock::Assistant(AssistantMessageBlock {
        aborted: false,
        id: MessageId::new("trace-original-raw-proposal"),
        content: vec![AssistantContentBlock::ToolCall(ToolCall {
            id: ToolCallId::new("trace-original-raw-call"),
            tool_id: ToolId::new("trace-original-raw-tool"),
            name: "Original raw".into(),
            arguments: serde_json::from_slice(&raw).unwrap(),
            arguments_error: None,
        })],
    });
    let seed = LineageSeed::history(vec![message])
        .with_raw_tool_arguments(vec![CanonicalRawToolArguments {
            message_id: MessageId::new("trace-original-raw-proposal"),
            block_index: ContentBlockIndex::new(0),
            bytes: raw.clone(),
        }])
        .unwrap();
    (seed, raw)
}

#[test]
fn trace_kind_candidates_validate_selected_native_json() {
    use rustx_session::observation::{TraceFactKind, TraceFactQuery, TraceFactScope};
    let store = store();
    store.initialize(&[]).unwrap();
    let attempt = AttemptId::new("independent-trace-kind");
    let original = store
        .append_fixture_event(envelope(
            store.conversation_id(),
            "independent-trace-kind-start",
            Some(attempt.clone()),
            RuntimeEvent::AttemptStarted {
                attempt_id: attempt,
            },
        ))
        .unwrap();
    let cut = store.observation_read_cut().unwrap();
    let query = TraceFactQuery {
        scope: TraceFactScope::All,
        kinds: vec![TraceFactKind::AttemptStarted],
        before: None,
        after: original.sequence - 1,
        ascending: true,
        limit: 1,
    };
    let retained = store.observation_trace_facts(&cut, &query).unwrap();
    assert_eq!(retained.len(), 1);
    assert_eq!(retained[0].sequence, original.sequence);
    {
        let connection = store.lock().unwrap();
        connection.execute(
            "UPDATE entries SET event_json=json_remove(event_json,'$.event.attempt_id') WHERE wire_sequence=?1",
            [original.sequence],
        ).unwrap();
    }
    assert!(matches!(
        store.observation_trace_facts(&cut, &query),
        Err(StoreError::Storage(_))
    ));
}
fn trace_raw_occurrence() -> rustx_events::types::ToolObservationOccurrence {
    rustx_events::types::ToolObservationOccurrence {
        tool_ordinal: 0,
        ledger_position: 1,
        block_index: rustx_transcript::message::types::ContentBlockIndex::new(0),
    }
}
pub(super) fn trace_arguments_reference(
    fields: &[rustx_session::observation::trace::TraceFieldSource],
) -> rustx_observation::content::ContentRef {
    use rustx_session::observation::trace::{TraceFieldKind, TraceFieldSource};
    (fields
        .iter()
        .find_map(|field| match field {
            TraceFieldSource::Content {
                field: TraceFieldKind::Arguments,
                binding,
            } => Some(binding.content_ref.clone()),
            _ => None,
        })
        .expect("original arguments field"))
    .as_ref()
    .clone()
}
pub(super) fn trace_original_journal_field_bytes(
    store: &Session,
    cut: &rustx_session::observation::cut::ViewSources,
    domain: &str,
    path: &[String],
) -> Vec<u8> {
    use base64::Engine as _;
    let mut result = Vec::new();
    let mut offset = 0;
    loop {
        let chunk = crate::session_view::journal_observation::value_read(
            store, cut, domain, 0, path, offset, 65_536,
        )
        .unwrap();

        result.extend(
            base64::engine::general_purpose::STANDARD
                .decode(chunk.bytes_base64)
                .unwrap(),
        );
        let Some(next) = chunk.next_offset else { break };
        assert!(next > offset);
        offset = next;
    }
    result
}
pub(super) fn trace_assert_headless_fields(
    store: &Session,
    cut: &rustx_session::observation::cut::ViewSources,
    fact: &rustx_session::observation::TraceFactHeader,
    snapshot: &RequestSnapshot,
    first: u64,
) {
    use rustx_session::observation::trace::TraceFieldSource;
    use rustx_session::observation::turn::AttemptIdentitySource;
    let AttemptIdentitySource::Journal { field, domain } =
        fact.location.attempt_id_source.as_ref().unwrap()
    else {
        panic!("actual original RequestStart field")
    };
    assert_eq!(field.sequence, first);
    assert_eq!(field.path, ["attempt_id"]);
    assert_eq!(
        trace_original_journal_field_bytes(store, cut, domain, &field.path),
        serde_json::to_vec(&snapshot.identity.attempt_id).unwrap()
    );
    let TraceFieldSource::Value {
        domain: step_domain,
        path,
        encoded_bytes,
        ..
    } = fact.location.step_id_source.as_ref().unwrap()
    else {
        panic!("actual original Step field")
    };
    assert_eq!(step_domain, domain);
    assert_eq!(path, &["turn_id"]);
    let step_bytes = trace_original_journal_field_bytes(store, cut, step_domain, path);
    assert_eq!(
        step_bytes,
        serde_json::to_vec(&snapshot.identity.turn).unwrap()
    );
    assert_eq!(*encoded_bytes, u64::try_from(step_bytes.len()).unwrap());
    assert!(matches!(
        crate::session_view::journal_observation::value_read(
            store,
            cut,
            domain,
            0,
            &["private".into()],
            0,
            32
        ),
        Err(crate::session_view::ViewError::InvalidRequest { .. })
    ));
    let mut foreign = cut.clone();
    foreign.conversation_id = ConversationId::new("conv_601cccec-75c7-703d-af18-cdf2cb42a8c9");
    assert!(matches!(
        crate::session_view::journal_observation::value_read(
            store,
            &foreign,
            domain,
            0,
            &field.path,
            0,
            32
        ),
        Err(crate::session_view::ViewError::ReadCutExpired)
    ));
}
#[test]
fn t08_t12_t14_t19_headless_request_keeps_real_giant_owner_fields_without_native_start_facts() {
    use rustx_session::observation::{TraceFactKind, TraceFactQuery, TraceFactScope};
    let store = store();
    store.initialize(&[]).unwrap();
    let mut snapshot = progress_request_snapshot(
        &"a".repeat(70_000),
        &"s".repeat(70_000),
        0,
        store.load_head().unwrap().revision,
        Vec::new(),
    );
    freeze_test_input(&store, &mut snapshot, &[]);
    store.open_request_turn(&snapshot).unwrap();
    let first = store
        .commit_model_turn_start(&[], &snapshot, Utc::now())
        .unwrap()
        .started
        .sequence;
    let mut next = progress_request_snapshot(
        snapshot.identity.attempt_id.as_str(),
        snapshot.identity.turn.as_str(),
        1,
        rustx_session::working_set::SurfaceRevision::new(snapshot.canonical_frontier.0),
        Vec::new(),
    );
    freeze_test_input(&store, &mut next, &[]);
    store.fail_request_for_retry(&snapshot).unwrap();
    let second = store
        .commit_model_turn_start(&[], &next, Utc::now())
        .unwrap()
        .started
        .sequence;
    assert_eq!(
        store
            .lock()
            .unwrap()
            .execute("DELETE FROM entries WHERE wire_sequence < ?1", [first])
            .unwrap(),
        2
    );
    let native = store.observation_read_cut().unwrap();
    let cut = crate::observation::cut::ViewSources::history(store.observation_read_cut().unwrap());
    let query = |kinds| TraceFactQuery {
        scope: TraceFactScope::All,
        kinds,
        before: None,
        after: 0,
        ascending: true,
        limit: 32,
    };
    assert_eq!(
        store
            .observation_trace_facts(
                &native,
                &query(vec![
                    TraceFactKind::AttemptStarted,
                    TraceFactKind::TurnStarted
                ])
            )
            .unwrap(),
        [] as [rustx_session::trace::TraceFactHeader; 0]
    );
    let facts = store
        .observation_trace_facts(&native, &query(vec![TraceFactKind::ModelRequestStarted]))
        .unwrap();
    assert_eq!(
        facts.iter().map(|fact| fact.sequence).collect::<Vec<_>>(),
        [first, second]
    );
    assert_eq!(facts[0].location, facts[1].location);
    assert!(facts[0].location.attempt_id.is_none() && facts[0].location.step_id.is_none());
    trace_assert_headless_fields(&store, &cut, &facts[0], &snapshot, first);
    assert_eq!(store.load_request_snapshot(&next.request_id).unwrap(), next);
}
pub(super) fn trace_raw_publication_frames(
    start: &PublicationStreamStart,
    call: &ToolCall,
    raw: &[u8],
) -> Vec<PublicationFrame> {
    use rustx_transcript::tools::types::ToolCallStart;
    [
        PublicationPayload::ProposedToolCallStarted {
            block_index: ContentBlockIndex::new(0),
            call: ToolCallStart {
                id: call.id.clone(),
                tool_id: call.tool_id.clone(),
                name: call.name.clone(),
            },
        },
        PublicationPayload::ProposedToolCallArgumentsSuffix {
            block_index: ContentBlockIndex::new(0),
            call_id: call.id.clone(),
            suffix: std::str::from_utf8(raw).unwrap().into(),
        },
        PublicationPayload::ProposedToolCallCompleted {
            block_index: ContentBlockIndex::new(0),
            call: call.clone(),
        },
    ]
    .into_iter()
    .enumerate()
    .map(|(sequence, payload)| PublicationFrame {
        stream_id: start.stream_id.clone(),
        message_id: start.message_id.clone(),
        sequence: u64::try_from(sequence).unwrap(),
        payload,
    })
    .collect()
}
pub(super) fn trace_commit_raw_publication(
    store: &Session,
) -> (MessageBlock, Vec<u8>, RuntimeEventEnvelope) {
    store.initialize(&[]).unwrap();
    let mut snapshot = progress_request_snapshot(
        "trace-publication-owner",
        "1",
        0,
        store.load_head().unwrap().revision,
        Vec::new(),
    );
    store.open_request_turn(&snapshot).unwrap();
    freeze_test_input(store, &mut snapshot, &[]);
    store
        .commit_model_turn_start(&[], &snapshot, Utc::now())
        .unwrap();
    let start = PublicationStreamStart {
        stream_id: PublicationStreamId::for_request(
            &snapshot.identity.attempt_id,
            &snapshot.provisional_message_id,
        ),
        message_id: snapshot.provisional_message_id.clone(),
        attempt_id: snapshot.identity.attempt_id.clone(),
        turn_id: snapshot.identity.turn.clone(),
        request_id: snapshot.request_id.clone(),
    };

    let (seed, raw) = trace_raw_seed();
    let MessageBlock::Assistant(mut assistant) = seed.canonical()[0].clone() else {
        panic!("original proposal")
    };
    assistant.id.clone_from(&start.message_id);
    let AssistantContentBlock::ToolCall(call) = &assistant.content[0] else {
        panic!("original call")
    };
    store
        .hold_publication_frames(&start, trace_raw_publication_frames(&start, call, &raw))
        .unwrap();
    let mut outcome = envelope(
        store.conversation_id(),
        "trace-publication-outcome",
        Some(start.attempt_id.clone()),
        RuntimeEvent::ModelRequestCompleted {
            owner: rustx_model::snapshot::ModelRequestOwner::Agent {
                identity: rustx_model::snapshot::RequestIdentity {
                    attempt_id: start.attempt_id.clone(),
                    turn: start.turn_id.clone(),
                    retry_number: 0,
                },
            },
            request_id: start.request_id.clone(),
            finish_reason: ModelFinishReason::ToolCalls,
            usage: None,
            generation: None,
        },
    );
    outcome.turn_id = Some(start.turn_id.clone());
    let message = MessageBlock::Assistant(assistant);
    let mut event = envelope(
        store.conversation_id(),
        "trace-publication-canonical",
        Some(start.attempt_id.clone()),
        RuntimeEvent::AssistantMessageCommitted {
            aborted: false,
            message_id: start.message_id.clone(),
        },
    );
    event.turn_id = Some(start.turn_id.clone());
    let settlement = store
        .settle_model_turn(rustx_session::ModelTurnSettlement {
            start: &start,
            provider: outcome,
            assistant: &message,
            canonical: event,
            frames: &[PublicationFrame {
                stream_id: start.stream_id.clone(),
                message_id: start.message_id.clone(),
                sequence: 3,
                payload: PublicationPayload::TerminalOnly,
            }],
            start_tools: &[],
            batch: rustx_session::work::BatchPolicy::default(),
            stop_hooks: None,
        })
        .unwrap();
    assert_eq!(settlement.canonical_receipt.ledger_position, 1);
    assert_eq!(store.load_unsettled_publication_streams().unwrap(), []);
    let committed = settlement.canonical;
    (message, raw, committed)
}
#[test]
fn t08_t14_t15_t19_trace_arguments_preserve_original_raw_spelling_and_missing_frontier() {
    use base64::Engine as _;
    use rustx_observation::content::ContentRepresentation;
    let store = store();
    let (seed, raw) = trace_raw_seed();
    store.initialize_lineage(&seed).unwrap();
    let original = store.load_canonical().unwrap();
    let cut = store.observation_read_cut().unwrap();
    let proposal = store
        .observation_trace_tool_proposal(&cut, &trace_raw_occurrence())
        .unwrap();
    let reference = trace_arguments_reference(&proposal.fields);
    assert_eq!(reference.representation, ContentRepresentation::RawJsonUtf8);
    let canonical = store.observation_trace_canonical_summary(&cut, 1).unwrap();
    assert_eq!(
        trace_arguments_reference(&canonical.calls[0].fields),
        reference
    );
    let mut offset = 0;
    let mut restored = Vec::new();
    loop {
        let chunk = store.content_read(&reference, offset, 65_536).unwrap();
        restored.extend(
            base64::engine::general_purpose::STANDARD
                .decode(chunk.data_base64)
                .unwrap(),
        );
        let Some(next) = chunk.next_offset else { break };
        assert!(next > offset);
        offset = next;
    }
    assert_eq!(restored, raw);
    store
        .lock()
        .unwrap()
        .execute(
            "UPDATE entries SET record=json_set(record,'$.raw_tool_arguments',json('null')) WHERE message_ordinal=1",
            [],
        )
        .unwrap();
    assert!(matches!(
        store.observation_trace_tool_proposal(&cut, &trace_raw_occurrence()),
        Err(StoreError::Storage(_))
    ));
    assert!(store.content_read(&reference, 0, 65_536).is_err());
    assert_eq!(store.load_canonical().unwrap(), original);
}
#[test]
fn t08_t10_t14_t19_published_trace_raw_fields_bind_after_original_retention() {
    use rustx_observation::content::ContentRepresentation;
    let store = store();
    let (message, raw, committed) = trace_commit_raw_publication(&store);
    let cut = store.observation_read_cut().unwrap();
    let captured = store
        .observation_trace_tool_proposal(&cut, &trace_raw_occurrence())
        .unwrap();
    let reference = trace_arguments_reference(&captured.fields);
    assert_eq!(reference.representation, ContentRepresentation::RawJsonUtf8);
    assert_eq!(reference.readable_end, u64::try_from(raw.len()).unwrap());
    assert!(
        store
            .observation_trace_facts(
                &cut,
                &rustx_session::observation::TraceFactQuery {
                    scope: rustx_session::observation::TraceFactScope::All,
                    kinds: vec![
                        rustx_session::observation::TraceFactKind::AssistantMessageCommitted
                    ],
                    before: None,
                    after: committed.sequence - 1,
                    ascending: true,
                    limit: 1,
                }
            )
            .unwrap()[0]
            .canonical_fields_ready
            .unwrap()
    );
    store
        .lock()
        .unwrap()
        .execute(
            "UPDATE entries SET record=json_set(record,'$.raw_tool_arguments',json('null')) WHERE message_ordinal=1",
            [],
        )
        .unwrap();
    assert!(matches!(
        store.observation_trace_tool_proposal(&cut, &trace_raw_occurrence()),
        Err(StoreError::Storage(_))
    ));
    assert_eq!(store.load_canonical().unwrap(), vec![message]);
}
pub(super) fn trace_large_request(store: &Session) -> (RequestSnapshot, u64, u64) {
    store
        .initialize(&[user_message(
            "trace-original-input",
            &"canonical🙂水".repeat(30_000),
        )])
        .unwrap();
    let mut snapshot = progress_request_snapshot(
        "trace-original-owner",
        "1",
        0,
        store.load_head().unwrap().revision,
        Vec::new(),
    );
    snapshot.invocation.model = "\u{feff}🙂水".repeat(120_000);
    snapshot.effective_system_prompt = "original prompt\n🙂水".repeat(80_000);
    snapshot.tool_definitions = vec![rustx_transcript::tools::types::ModelToolDefinition {
        id: ToolId::new("trace-original-tool"),
        name: "Original".into(),
        description: "original schema".repeat(100_000),
        input_schema:
            serde_json::json!({"opaque":"水".repeat(400_000),"integer":u64::MAX,"zero":-0.0}).into(),
    }];
    freeze_test_input(store, &mut snapshot, &[]);
    store.open_request_turn(&snapshot).unwrap();
    let start = store
        .commit_model_turn_start(&[], &snapshot, Utc::now())
        .unwrap()
        .started
        .sequence;
    let mut terminal = envelope(
        store.conversation_id(),
        "trace-original-terminal",
        Some(snapshot.identity.attempt_id.clone()),
        RuntimeEvent::ModelRequestCompleted {
            owner: rustx_model::snapshot::ModelRequestOwner::Agent {
                identity: snapshot.identity.clone(),
            },
            request_id: snapshot.request_id.clone(),
            finish_reason: ModelFinishReason::Stop,
            usage: Some(rustx_model::types::ModelUsage {
                input_tokens: Some(7),
                output_tokens: Some(3),
                total_tokens: Some(10),
                details: None,
            }),
            generation: None,
        },
    );
    terminal.turn_id = Some(snapshot.identity.turn.clone());
    let terminal = store.append_fixture_event(terminal).unwrap().sequence;
    (snapshot, start, terminal)
}
#[test]
fn t08_t14_t15_t19_trace_headers_are_bounded_and_scalar_ranges_read_frozen_values() {
    use base64::Engine as _;
    use rustx_session::observation::{
        TraceFactData, TraceFactKind, TraceFactQuery, TraceFactScope,
    };
    let store = store();
    let (snapshot, start, terminal) = trace_large_request(&store);
    let cut = store.observation_read_cut().unwrap();
    let original = store.load_request_snapshot(&snapshot.request_id).unwrap();
    assert_eq!(original, snapshot);
    Session::trace_read_work();
    let facts = store
        .observation_trace_facts(
            &cut,
            &TraceFactQuery {
                scope: TraceFactScope::Owner {
                    anchor_sequence: start,
                },
                kinds: vec![TraceFactKind::ModelRequestCompleted],
                before: None,
                after: start,
                ascending: true,
                limit: 1,
            },
        )
        .unwrap();
    assert_eq!(facts[0].sequence, terminal);
    let TraceFactData::Terminal(outcome) = &facts[0].fact else {
        panic!("original terminal header expected")
    };
    assert_eq!(outcome.usage.as_ref().unwrap().total_tokens, Some(10));
    let summary = store
        .observation_request_summary_at(start, terminal)
        .unwrap()
        .unwrap();
    assert!(summary.model.is_none());
    assert_eq!(
        summary.prompt_json_bytes,
        observation_request_summary::serialized_bytes(&snapshot.effective_system_prompt).unwrap()
    );
    assert!(
        store
            .observation_request_predecessor_at(start, terminal)
            .unwrap()
            .is_none()
    );
    assert_eq!(
        store
            .observation_request_context_at(&cut, start, 0, 16)
            .unwrap()
            .total,
        0
    );
    let canonical = store.observation_trace_canonical_summary(&cut, 1).unwrap();
    assert!(canonical.preview.as_ref().unwrap().truncated);
    let (rows, bytes) = Session::trace_read_work();
    assert!(rows <= 4);
    assert!(bytes <= 4 * 16_384);
    let client_cut =
        crate::observation::cut::ViewSources::history(store.observation_read_cut().unwrap());
    let chunk = crate::session_view::trace_observation::history_value_read(
        &store,
        &client_cut,
        &format!("trace.records.{start}.detail.request.model"),
        0,
        &[],
        (0, 3),
    )
    .unwrap();
    let encoded = serde_json::to_vec(&snapshot.invocation.model).unwrap();
    assert_eq!(
        base64::engine::general_purpose::STANDARD
            .decode(chunk.bytes_base64)
            .unwrap(),
        encoded[..3]
    );
    assert!(chunk.next_offset.is_some());
    assert_eq!(
        store.load_request_snapshot(&snapshot.request_id).unwrap(),
        snapshot
    );
}
#[test]
fn t10_t14_t19_trace_optional_request_relationship_faults_preserve_original_start_and_own_terminal()
{
    use rustx_session::observation::{
        TraceFactData, TraceFactKind, TraceFactQuery, TraceFactScope,
    };
    for column in ["summary", "snapshot.request_context_ids"] {
        let store = store();
        let (snapshot, start, terminal) = trace_large_request(&store);
        let cut = store.observation_read_cut().unwrap();
        assert_eq!(
            store.load_request_snapshot(&snapshot.request_id).unwrap(),
            snapshot
        );
        let fact = store
            .observation_trace_facts(
                &cut,
                &TraceFactQuery {
                    scope: TraceFactScope::Owner {
                        anchor_sequence: start,
                    },
                    kinds: vec![TraceFactKind::ModelRequestCompleted],
                    before: None,
                    after: start,
                    ascending: true,
                    limit: 1,
                },
            )
            .unwrap()
            .pop()
            .unwrap();
        let TraceFactData::Terminal(outcome) = fact.fact else {
            panic!("original terminal expected")
        };
        assert_eq!(outcome.usage.unwrap().total_tokens, Some(10));
        store.lock().unwrap().execute(
            &format!("UPDATE documents SET content=json_remove(content,'$.{column}') WHERE kind='request' AND key=?1"),
            [snapshot.request_id.as_str()],
        ).unwrap();
        let error = if column == "summary" {
            store
                .observation_request_summary_at(start, terminal)
                .unwrap_err()
        } else {
            store
                .observation_request_context_at(&cut, start, 0, 16)
                .unwrap_err()
        };
        assert!(matches!(
            crate::session_view::ViewError::observation_store_error(error),
            crate::session_view::ViewError::ObservationUnavailable { .. }
        ));
    }
}

pub(super) fn trace_assert_execution_model(
    store: &Session,
    cut: &rustx_session::observation::ObservationReadCut,
    started: u64,
    request: u64,
    snapshot: &RequestSnapshot,
) {
    let page = store.observation_models_at(cut, started, 0, 32).unwrap();
    assert_eq!(page.total, 1);
    assert_eq!(page.names[0].source_sequence, request);
    assert!(page.names[0].request_id.is_none());
    assert_eq!(
        page.names[0].request_id_source.as_ref().unwrap().sequence,
        request
    );
    let model = store
        .observation_model_read_at(cut, started, 0, 0, 3)
        .unwrap();
    assert_eq!(
        model.bytes,
        serde_json::to_vec(&snapshot.invocation.model).unwrap()[..3]
    );
    assert!(model.next_offset.is_some());
}
pub(super) fn trace_full_runtime_failure_bytes(
    failure: &rustx_events::types::AttemptFailure,
) -> Vec<u8> {
    let rustx_events::types::AttemptFailure::Runtime { error } = failure else {
        panic!("original Runtime failure")
    };
    serde_json::to_vec(
        &rustx_session::observation::failure::ViewAttemptFailure::Runtime {
            error: error.clone(),
        },
    )
    .unwrap()
}
pub(super) fn trace_original_failure_bytes(
    store: &Session,
    cut: &rustx_session::observation::ObservationReadCut,
    terminal: u64,
) -> Vec<u8> {
    let mut actual = Vec::new();
    let mut offset = 0;
    loop {
        let part = store
            .observation_failure_read_at(cut, terminal, offset, 65_536)
            .unwrap();
        assert!(part.bytes.len() <= 65_536);
        actual.extend(part.bytes);
        let Some(next) = part.next_offset else { break };
        assert!(next > offset);
        offset = next;
    }
    actual
}
#[test]
fn execution_model_routing_rejects_a_foreign_journal_owner() {
    let store = store();
    store.initialize(&[]).unwrap();
    let mut requests = Vec::new();
    for name in ["first-model-owner", "second-model-owner"] {
        let attempt = AttemptId::new(name);
        let anchor = store
            .append_fixture_event(envelope(
                store.conversation_id(),
                &format!("{name}-start"),
                Some(attempt.clone()),
                RuntimeEvent::AttemptStarted {
                    attempt_id: attempt.clone(),
                },
            ))
            .unwrap()
            .sequence;
        let mut snapshot = progress_request_snapshot(
            name,
            "1",
            0,
            store.load_head().unwrap().revision,
            Vec::new(),
        );
        snapshot.invocation.model = format!("{name}-model");
        freeze_test_input(&store, &mut snapshot, &[]);
        store
            .advance_turn(
                &snapshot.identity.attempt_id,
                1,
                rustx_session::TurnStep::Start,
            )
            .unwrap();
        let request = store
            .commit_model_turn_start(&[], &snapshot, Utc::now())
            .unwrap()
            .started
            .sequence;
        response_complete(&store, &attempt);
        requests.push((attempt, anchor, request, snapshot.invocation.model));
    }
    let (attempt, anchor, request, model) = &requests[0];
    let through = requests[1].2;
    let expected = store
        .observation_models_page(attempt, through, 0, 8)
        .unwrap();
    assert_eq!(expected.names.len(), 1);
    assert_eq!(expected.names[0].value.as_ref(), Some(model));
    let connection = store.lock().unwrap();
    let original: String = connection
        .query_row(
            "SELECT event_json FROM entries WHERE wire_sequence=?1",
            [request],
            |row| row.get(0),
        )
        .unwrap();
    connection
        .execute(
            "UPDATE entries SET event_json=json_set(event_json,'$.attempt_id',?2) WHERE wire_sequence=?1",
            params![request, requests[1].0.as_str()],
        )
        .unwrap();
    drop(connection);
    let changed = store.observation_models_page(attempt, through, 0, 8);
    assert!(changed.is_err(), "{changed:?}");
    assert!(
        store
            .observation_model_value_read(attempt, through, 0, 0, 64)
            .is_err()
    );
    let cut = store.observation_read_cut().unwrap();
    assert!(store.observation_models_at(&cut, *anchor, 0, 8).is_err());
    store
        .lock()
        .unwrap()
        .execute(
            "UPDATE entries SET event_json=?2 WHERE wire_sequence=?1",
            params![request, original],
        )
        .unwrap();
    assert_eq!(
        store
            .observation_models_page(attempt, through, 0, 8)
            .unwrap(),
        expected
    );
}

#[test]
fn t08_t14_t15_t19_execution_models_and_failure_use_numeric_original_request_sources() {
    let store = store();
    store
        .initialize(&[user_message("numeric-execution-input", "original")])
        .unwrap();
    let attempt = AttemptId::new("original-request-owner🙂水".repeat(55_000));
    let started = store
        .append_fixture_event(envelope(
            store.conversation_id(),
            "numeric-execution-start",
            Some(attempt.clone()),
            RuntimeEvent::AttemptStarted {
                attempt_id: attempt.clone(),
            },
        ))
        .unwrap()
        .sequence;
    let mut turn = envelope(
        store.conversation_id(),
        "numeric-execution-step",
        Some(attempt.clone()),
        RuntimeEvent::TurnStarted,
    );
    turn.turn_id = Some(rustx_identity::TurnId::new("1"));
    store.append_fixture_event(turn).unwrap();
    let mut snapshot = progress_request_snapshot(
        attempt.as_str(),
        "1",
        0,
        store.load_head().unwrap().revision,
        Vec::new(),
    );
    snapshot.invocation.model = "\u{feff}model🙂水".repeat(80_000);
    freeze_test_input(&store, &mut snapshot, &[]);
    let request = store
        .commit_model_turn_start(&[], &snapshot, Utc::now())
        .unwrap()
        .started
        .sequence;
    let before = store.observation_read_cut().unwrap();
    let frozen = store.observation_execution_at(&before, started).unwrap();
    assert_eq!(frozen.requests, 1);
    assert!(frozen.failure.is_none());
    assert!(frozen.terminal_sequence.is_none());
    let failure = rustx_events::types::AttemptFailure::Runtime {
        error: rustx_transcript::runtime::types::RuntimeError::Internal {
            message: "\u{feff}original diagnostic\n🙂水".repeat(70_000),
        },
    };
    let expected = trace_full_runtime_failure_bytes(&failure);
    let terminal = store
        .append_fixture_event(envelope(
            store.conversation_id(),
            "numeric-execution-failed",
            Some(attempt),
            RuntimeEvent::AttemptFailed {
                attempt_id: snapshot.identity.attempt_id.clone(),
                error: failure,
            },
        ))
        .unwrap()
        .sequence;
    let cut = store.observation_read_cut().unwrap();
    assert_eq!(
        store.observation_execution_at(&before, started).unwrap(),
        frozen
    );
    let summary = store.observation_execution_at(&cut, started).unwrap();
    assert!(summary.last_request_id.is_none());
    assert_eq!(summary.last_request_sequence, Some(request));
    assert_eq!(
        summary.last_request_id_source.as_ref().unwrap().sequence,
        request
    );
    assert!(summary.failure_deferred);
    assert!(summary.failure.is_some());
    assert_eq!(summary.terminal_sequence, Some(terminal));
    trace_assert_execution_model(&store, &cut, started, request, &snapshot);
    let actual = trace_original_failure_bytes(&store, &cut, terminal);
    assert_eq!(actual, expected);
    assert_eq!(
        store.load_request_snapshot(&snapshot.request_id).unwrap(),
        snapshot
    );
}

#[test]
fn t10_t14_t19_execution_detects_terminal_owner_corruption_at_the_selected_cut() {
    let store = store();
    let attempt = AttemptId::new("execution-header-fault");
    let start = store
        .append_fixture_event(envelope(
            store.conversation_id(),
            "execution-fault-start",
            Some(attempt.clone()),
            RuntimeEvent::AttemptStarted {
                attempt_id: attempt.clone(),
            },
        ))
        .unwrap()
        .sequence;
    let before = store.observation_read_cut().unwrap();
    let frozen = store.observation_execution_at(&before, start).unwrap();
    let original = RuntimeEvent::AttemptFailed {
        attempt_id: attempt.clone(),
        error: rustx_events::types::AttemptFailure::Runtime {
            error: rustx_transcript::runtime::types::RuntimeError::Internal {
                message: "actual native failure".into(),
            },
        },
    };
    let receipt = store
        .append_fixture_event(envelope(
            store.conversation_id(),
            "execution-fault-terminal",
            Some(attempt),
            original.clone(),
        ))
        .unwrap();
    assert_eq!(receipt.event, original);
    assert!(
        store
            .event_transcript_cursor(&receipt.event_id)
            .unwrap()
            .is_some()
    );
    let after = store.observation_read_cut().unwrap();
    assert_eq!(
        store.observation_execution_at(&before, start).unwrap(),
        frozen
    );
    assert_eq!(
        store
            .read_events(Some(receipt.sequence - 1), 1)
            .unwrap()
            .events[0]
            .event,
        original
    );
    store.lock().unwrap().execute(
        "UPDATE entries SET event_json=json_set(event_json,'$.attempt_id','foreign-attempt') WHERE wire_sequence=?1",
        [receipt.sequence],
    ).unwrap();
    let error = store.observation_execution_at(&after, start).unwrap_err();
    assert!(matches!(
        crate::session_view::ViewError::observation_store_error(error),
        crate::session_view::ViewError::ObservationUnavailable { .. }
    ));
    assert_eq!(
        store.observation_execution_at(&before, start).unwrap(),
        frozen
    );
}

pub(super) fn trace_acceptance_request(store: &Session) -> (RequestSnapshot, u64) {
    store
        .initialize(&[user_message("accepted-source-input", "original")])
        .unwrap();
    let attempt = AttemptId::new("accepted-original-owner🙂水".repeat(55_000));
    store
        .append_fixture_event(envelope(
            store.conversation_id(),
            "accepted-owner-start",
            Some(attempt.clone()),
            RuntimeEvent::AttemptStarted {
                attempt_id: attempt.clone(),
            },
        ))
        .unwrap();
    let mut turn = envelope(
        store.conversation_id(),
        "accepted-step-start",
        Some(attempt.clone()),
        RuntimeEvent::TurnStarted,
    );
    turn.turn_id = Some(rustx_identity::TurnId::new("1"));
    store.append_fixture_event(turn).unwrap();
    let mut snapshot = progress_request_snapshot(
        attempt.as_str(),
        "1",
        0,
        store.load_head().unwrap().revision,
        Vec::new(),
    );
    snapshot.effective_system_prompt = "unrelated original prompt🙂水".repeat(90_000);
    freeze_test_input(store, &mut snapshot, &[]);
    let start = store
        .commit_model_turn_start(&[], &snapshot, Utc::now())
        .unwrap()
        .started
        .sequence;
    (snapshot, start)
}
#[test]
fn t08_t14_t15_t19_request_acceptance_uses_frozen_provisional_identity() {
    let store = store();
    let (snapshot, start) = trace_acceptance_request(&store);
    let attempt = snapshot.identity.attempt_id.clone();
    let before = store.observation_read_cut().unwrap();
    let canonical = assistant_message(
        snapshot.provisional_message_id.as_str(),
        "Accepted original response",
    );
    let mut committed = envelope(
        store.conversation_id(),
        "accepted-native-c",
        Some(attempt),
        RuntimeEvent::AssistantMessageCommitted {
            aborted: false,
            message_id: snapshot.provisional_message_id.clone(),
        },
    );
    committed.turn_id = Some(snapshot.identity.turn.clone());
    store
        .append_canonical_with_event(&canonical, committed)
        .unwrap();
    let after = store.observation_read_cut().unwrap();
    assert_eq!(
        store
            .observation_request_accepted_at(&after, start)
            .unwrap(),
        Some(rustx_observation::content::CanonicalContentLocator::ByLedgerPosition { position: 2 })
    );
    assert!(
        store
            .observation_request_accepted_at(&before, start)
            .unwrap()
            .is_none()
    );
    assert_eq!(
        store.load_request_snapshot(&snapshot.request_id).unwrap(),
        snapshot
    );
}

#[test]
fn t08_t12_t19_pending_adoption_expires_queue_reads_but_preserves_indexed_original_start() {
    use rustx_session::observation::{TraceFactKind, TraceFactQuery, TraceFactScope};
    use rustx_session::presentation::{FactQuery, FactScope};

    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("conversation.sqlite");
    let conversation = ConversationId::generate();
    let writer = Session::open(conversation.clone(), &path).unwrap();
    writer.initialize(&[]).unwrap();
    let baseline = writer.presentation_frontier().unwrap();
    let owner = AttemptId::new("original-start-across-adoption");
    let original = writer
        .append_fixture_event(envelope(
            &conversation,
            "original-start-before-adoption",
            Some(owner.clone()),
            RuntimeEvent::AttemptStarted {
                attempt_id: owner.clone(),
            },
        ))
        .unwrap();
    let accepted = writer
        .accept_inbound(draft("original adopted input"))
        .unwrap();
    let reader = Session::open_existing(conversation.clone(), &path).unwrap();
    let captured = reader.observation_read_cut().unwrap();
    let trace_query = TraceFactQuery {
        scope: TraceFactScope::All,
        kinds: vec![TraceFactKind::AttemptStarted],
        before: None,
        after: baseline,
        ascending: true,
        limit: 1,
    };
    let first = reader
        .observation_trace_facts(&captured, &trace_query)
        .unwrap();
    assert_eq!(first.len(), 1);
    assert_eq!(first[0].sequence, original.sequence);
    assert_eq!(first[0].location.attempt_id.as_ref(), Some(&owner));
    let original_query = FactQuery {
        scope: FactScope::All,
        kinds: vec!["attempt_started"],
        before: None,
        after: baseline,
        ascending: true,
        through: captured.read.journal,
        limit: 1,
    };
    let before = reader.read_presentation_events(&original_query).unwrap();
    let adopted = writer
        .adopt_pending_batch(accepted.sequence, Some(owner.clone()))
        .unwrap();
    assert_eq!(adopted.items.len(), 1);
    assert!(adopted.adoption.unwrap().sequence > captured.read.journal);
    let fresh = reader.observation_read_cut().unwrap();
    assert_eq!(
        fresh.read.mutation_revision,
        captured.read.mutation_revision + 1
    );
    assert_eq!(fresh.read.pending_total, 0);
    assert_eq!(fresh.ledger_through, captured.ledger_through + 1);
    assert_eq!(
        reader
            .observation_trace_facts(&captured, &trace_query)
            .unwrap(),
        first
    );
    assert!(matches!(
        reader.pending_header_page(
            &captured.read,
            rustx_session::observation::PendingPosition::AfterSequence(0),
            1
        ),
        Err(StoreError::ObservationCutExpired)
    ));
    let after = reader.read_presentation_events(&original_query).unwrap();
    assert_eq!(after.len(), 1);
    assert_eq!(
        serde_json::to_value(&before).unwrap(),
        serde_json::to_value(&after).unwrap()
    );
    assert_eq!(after[0].sequence, original.sequence);
    assert_eq!(after[0].conversation_id, conversation);
    assert_eq!(after[0].attempt_id.as_ref(), Some(&owner));
    assert!(
        matches!(&after[0].event, RuntimeEvent::AttemptStarted {attempt_id} if attempt_id == &owner)
    );
    let retained = reader
        .observation_trace_facts(&fresh, &trace_query)
        .unwrap();
    assert_eq!(retained.len(), 1);
    assert_eq!(retained[0].sequence, original.sequence);
    assert_eq!(retained[0].location.attempt_id.as_ref(), Some(&owner));
}

#[test]
fn t08_t12_t19_frozen_derived_request_fields_keep_original_bytes_without_canonical_summary() {
    let store = store();
    let original = user_message("projection-original", "immutable native input");
    store.initialize(std::slice::from_ref(&original)).unwrap();
    let body = "\u{feff}derived🙂水\n".repeat(35_000);
    let candidate = rustx_session::sqlite::test_support::checkpoint_fixture(
        &store,
        "frozen-source-checkpoint",
        1,
        &body,
    );
    let receipt = store
        .commit_projection(
            rustx_session::sqlite::test_support::checkpoint_commit_fixture(&store, candidate, None),
        )
        .unwrap();
    assert!(receipt.newly_committed);
    let history = store.projected_history().unwrap();
    let rustx_model::input::ModelInputMessage::Derived(derived) = &history.messages[0] else {
        panic!("actual checkpoint must expose Derived input");
    };
    let rustx_model::projected::ProjectedMessage::User { content, .. } = &derived.message else {
        panic!("typed summary User body");
    };
    let rustx_transcript::message::types::UserContentBlock::Text(text) = &content[0] else {
        panic!("actual original summary text");
    };
    let expected = text.text.clone();
    let mut snapshot = test_request_snapshot(store.load_head().unwrap().revision, invocation());
    freeze_test_input(&store, &mut snapshot, &[]);
    store.open_request_turn(&snapshot).unwrap();
    let started = store
        .commit_model_turn_start(&[], &snapshot, Utc::now())
        .unwrap()
        .started;
    let path = vec![
        "messages".into(),
        "0".into(),
        "blocks".into(),
        "0".into(),
        "text".into(),
        "text".into(),
    ];
    let mut bytes = Vec::new();
    let mut offset = 0;
    loop {
        let chunk = store
            .request_value_read_at(
                RequestFieldSource::Frozen(started.sequence),
                started.sequence,
                &path,
                offset,
                65_536,
            )
            .unwrap();
        assert!(chunk.bytes.len() <= 65_536);
        bytes.extend(chunk.bytes);
        let Some(next) = chunk.next_offset else { break };
        assert!(next > offset);
        offset = next;
    }
    assert_eq!(serde_json::from_slice::<String>(&bytes).unwrap(), expected);
    let row = store
        .request_value_read_at(
            RequestFieldSource::Frozen(started.sequence),
            started.sequence,
            &[
                "messages".into(),
                "0".into(),
                "provenance".into(),
                "type".into(),
            ],
            0,
            64,
        )
        .unwrap();
    assert_eq!(
        serde_json::from_slice::<String>(&row.bytes).unwrap(),
        "derived"
    );
    assert_eq!(store.load_canonical().unwrap(), vec![original]);
    let replay = store
        .projection_receipt(&receipt.operation_id, &receipt.candidate_fingerprint)
        .unwrap()
        .unwrap();
    assert!(!replay.newly_committed);
    assert_eq!(replay.completed.event, receipt.completed.event);
    assert_eq!(replay.completed.sequence, receipt.completed.sequence);
}

#[test]
fn t08_t12_t19_native_request_summary_survives_large_original_canonical_input() {
    let store = store();
    let original = user_message(
        "large-request-original",
        &format!("hello from the tui\n{}", "水🙂".repeat(12_000)),
    );
    store.initialize(std::slice::from_ref(&original)).unwrap();
    let mut snapshot = test_request_snapshot(store.load_head().unwrap().revision, invocation());
    freeze_test_input(&store, &mut snapshot, &[]);
    store.open_request_turn(&snapshot).unwrap();
    let started = store
        .commit_model_turn_start(&[], &snapshot, Utc::now())
        .unwrap()
        .started;
    let summary = store
        .observation_request_summary_at(started.sequence, started.sequence)
        .unwrap()
        .unwrap();
    assert_eq!(summary.request_id, Some(snapshot.request_id.clone()));
    let page = store
        .request_field_page_at(
            RequestFieldSource::Frozen(started.sequence),
            started.sequence,
            &["messages".into()],
            0,
            1,
        )
        .unwrap();
    assert_eq!(page.total, 1);
    assert_eq!(page.fields.len(), 1);
    assert_ne!(
        page.fields[0].content,
        [] as [rustx_session::observation::cut::ContentBinding; 0]
    );
    assert_eq!(page.fields[0].collections[0].loaded, 0);
    assert_eq!(page.fields[0].collections[0].next_offset, Some(0));
    assert!(page.fields[0].deferred);
    assert_eq!(page.fields[0].value["deferred"], true);
    let header = store
        .request_field_header_at(
            RequestFieldSource::Frozen(started.sequence),
            started.sequence,
            &["messages".into(), "0".into()],
        )
        .unwrap();
    assert!(header.deferred);
    assert_eq!(store.load_canonical().unwrap(), vec![original]);
}

#[test]
fn repeated_trace_reads_do_not_write_to_the_store() {
    let store = store();
    let (message, _, committed) = trace_commit_raw_publication(&store);
    let cut = store.observation_read_cut().unwrap();
    let before = store.lock().unwrap().total_changes();
    let read = || {
        store
            .observation_trace_tool_proposal(&cut, &trace_raw_occurrence())
            .unwrap()
    };
    assert_eq!(format!("{:?}", read()), format!("{:?}", read()));
    assert_eq!(store.lock().unwrap().total_changes(), before);
    assert_eq!(store.load_canonical().unwrap(), vec![message]);
    assert_eq!(
        store
            .read_events(Some(committed.sequence - 1), 1)
            .unwrap()
            .events[0]
            .event,
        committed.event
    );
}

#[test]
fn primary_request_predecessor_filters_auxiliary_start_before_limit() {
    use crate::runtime::identity::{AuxiliaryCallId, RequestId};
    use rustx_model::auxiliary::{
        AuxiliaryAttribution, AuxiliaryCallStart, AuxiliaryFingerprint, AuxiliaryRequestStart,
    };

    let store = store();
    store.initialize(&[]).unwrap();
    let identity = rustx_model::snapshot::RequestIdentity {
        attempt_id: AttemptId::new("predecessor-owner"),
        turn: TurnId::new("1"),
        retry_number: 0,
    };
    let mut first = progress_request_snapshot(
        identity.attempt_id.as_str(),
        identity.turn.as_str(),
        identity.retry_number,
        store.load_head().unwrap().revision,
        Vec::new(),
    );
    freeze_test_input(&store, &mut first, &[]);
    let first_request_id = first.request_id.clone();
    store.open_request_turn(&first).unwrap();
    let first_start = store
        .commit_model_turn_start(&[], &first, Utc::now())
        .unwrap();

    let fingerprint = AuxiliaryFingerprint::new("c".repeat(64)).unwrap();
    let call_id = AuxiliaryCallId::generate();
    store
        .commit_auxiliary_call_start(
            &AuxiliaryCallStart {
                call_id: call_id.clone(),
                purpose: AuxiliaryAttribution::new("summary").unwrap(),
                trigger: AuxiliaryAttribution::new("automatic").unwrap(),
                semantic_input_fingerprint: fingerprint.clone(),
                invocation_fingerprint: fingerprint,
                business_source: rustx_model::auxiliary::AuxiliaryBusinessSource::Independent,
                input: rustx_model::auxiliary::AuxiliaryInputEvidence::Temporary,
                selected_message_ids: Vec::new(),
            },
            Utc::now(),
        )
        .unwrap();
    store
        .commit_auxiliary_request_start(
            &AuxiliaryRequestStart {
                invocation: rustx_model::auxiliary::fixture_invocation_identity(),
                call_id,
                ordinal: 0,
                request_id: RequestId::new("auxiliary-between-primary-requests"),
                model: "auxiliary".into(),
            },
            Utc::now(),
        )
        .unwrap();

    let mut second = progress_request_snapshot(
        identity.attempt_id.as_str(),
        identity.turn.as_str(),
        1,
        store.load_head().unwrap().revision,
        Vec::new(),
    );
    freeze_test_input(&store, &mut second, &[]);
    store.fail_request_for_retry(&first).unwrap();
    let second = store
        .commit_model_turn_start(&[], &second, Utc::now())
        .unwrap();
    let starts = store
        .observation_trace_facts(
            &store.observation_read_cut().unwrap(),
            &rustx_session::observation::TraceFactQuery {
                scope: rustx_session::observation::TraceFactScope::Agent,
                kinds: vec![rustx_session::observation::TraceFactKind::ModelRequestStarted],
                before: None,
                after: 0,
                ascending: true,
                limit: 32,
            },
        )
        .unwrap();
    assert_eq!(starts.len(), 2);
    assert!(starts.iter().all(|fact| matches!(
        fact.owner.as_ref(),
        Some(rustx_session::observation::RequestOwnerKind::Agent)
    )));
    let predecessor = store
        .observation_request_predecessor_at(
            second.started.sequence,
            store.observation_read_cut().unwrap().read.journal,
        )
        .unwrap()
        .expect("the primary predecessor exists");
    assert_eq!(predecessor.start_sequence, first_start.started.sequence);
    assert_eq!(predecessor.request_id.as_ref(), Some(&first_request_id));
    assert_eq!(
        predecessor
            .summary
            .as_ref()
            .map(|summary| &summary.request_id),
        Some(&Some(first_request_id))
    );
}
