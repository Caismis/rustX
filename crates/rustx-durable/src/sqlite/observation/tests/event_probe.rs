use crate::ConversationStore;
use crate::sqlite::test_support::derived_enrichment_proposal;
use crate::sqlite::test_support::original_success_tool_result;
use crate::sqlite::test_support::*;
use crate::sqlite::*;
use crate::{CanonicalStore, InboxStore, JournalStore, ObservationStore, RequestStore};
use chrono::TimeZone;
use chrono::Utc;
use rusqlite::Connection;
use rustx_types::events::types::{RuntimeEvent, RuntimeEventEnvelope};
use rustx_types::message::types::AgentStatusModuleId;
use rustx_types::message::types::{AssistantContentBlock, ContributionEmission, MessageBlock};
use rustx_types::model::finish::ModelFinishReason;
use rustx_types::runtime::identity::{AttemptId, EventId, MessageId, ToolCallId, ToolId};

fn assert_event_probe_oracle(store: &SqliteConversationStore, event: &RuntimeEventEnvelope) {
    let before = store.observation_read_cut().unwrap();
    assert_event_value(&store.lock().unwrap(), event);
    assert_eq!(store.observation_read_cut().unwrap(), before);
}

#[test]
fn common_event_headers_defer_all_full_source_construction_and_match_the_oracle() {
    use crate::sqlite::test_support::{response_complete, response_message, response_start};
    let store = store();
    store.initialize(&[]).unwrap();
    observation_event::take_capture_work();
    let attempt = response_start(&store, "deferred-source");
    let historical = store.observation_read_cut().unwrap();
    response_message(&store, &attempt, "deferred-source-message");
    response_complete(&store, &attempt);
    assert_eq!(
        observation_event::take_capture_work(),
        (0, 3),
        "start, message and terminal headers need no encoded/parsed full Source"
    );
    let events = store.read_events(None, 32).unwrap().events;
    let connection = store.lock().unwrap();
    for event in &events {
        let digest: Vec<u8> = connection
            .query_row(
                "SELECT event_json_digest FROM entries WHERE wire_sequence=?1",
                [event.sequence],
                |row| row.get(0),
            )
            .unwrap();
        assert_eq!(digest.len(), 32);
        assert_event_value(&connection, event);
    }
    assert_eq!(
        observation_event::read(
            &connection,
            events[0].sequence,
            historical.read.journal,
            &["event".into(), "type".into()],
            0,
            64,
        )
        .unwrap()
        .bytes,
        br#""attempt_started""#
    );
}

#[test]
fn deferred_headers_keep_exact_unknown_finish_reason_deferral_at_the_boundary() {
    for length in [256, 257] {
        let store = store();
        store.initialize(&[]).unwrap();
        observation_event::take_capture_work();
        let attempt = AttemptId::new("deferred-finish-owner");
        let event = store
            .append_event(envelope(
                store.conversation_id(),
                "deferred-finish",
                Some(attempt.clone()),
                RuntimeEvent::AttemptCompleted {
                    attempt_id: attempt,
                    finish_reason: ModelFinishReason::Other {
                        reason: "x".repeat(length),
                    },
                },
            ))
            .unwrap();
        assert_eq!(
            observation_event::take_capture_work(),
            if length == 256 { (0, 1) } else { (1, 0) }
        );
        assert_event_value(&store.lock().unwrap(), &event);
    }
}

#[test]
fn nonfinite_progress_keeps_its_exact_overlay_instead_of_typed_reconstruction() {
    let store = store();
    store.initialize(&[]).unwrap();
    let attempt = AttemptId::new("nonfinite-source-owner");
    let (proposal, call) = derived_enrichment_proposal();
    store
        .append_canonical_with_event(
            &proposal,
            envelope(
                store.conversation_id(),
                "nonfinite-proposal",
                Some(attempt.clone()),
                RuntimeEvent::AssistantMessageCommitted {
                    aborted: false,
                    message_id: proposal.id().clone(),
                },
            ),
        )
        .unwrap();
    store
        .append_event(envelope(
            store.conversation_id(),
            "nonfinite-tool-start",
            Some(attempt.clone()),
            RuntimeEvent::ToolExecutionStarted {
                tool_call_id: call.id.clone(),
                tool_id: call.tool_id.clone(),
            },
        ))
        .unwrap();
    let progress = store
        .append_event(envelope(
            store.conversation_id(),
            "nonfinite-progress",
            Some(attempt),
            RuntimeEvent::ToolExecutionProgress {
                tool_call_id: call.id,
                tool_id: call.tool_id,
                execution_id: None,
                progress: rustx_types::tools::types::ToolProgress {
                    message: None,
                    completed: Some(f64::NAN),
                    total: Some(f64::INFINITY),
                },
            },
        ))
        .unwrap();
    let connection = store.lock().unwrap();
    assert_event_value(&connection, &progress);
}

#[test]
fn t08_t14_t19_event_probe_pruning_preserves_original_progress_sources_and_large_id_deferral() {
    for giant_ids in [false, true] {
        let store = store();
        store.initialize(&[]).unwrap();
        let attempt = AttemptId::new("probe-original-owner");
        let (mut proposal, mut call) = derived_enrichment_proposal();
        if giant_ids {
            call.id = ToolCallId::new("original-call水".repeat(80));
            call.tool_id = ToolId::new("original-tool🙂".repeat(80));
            let MessageBlock::Assistant(message) = &mut proposal else {
                unreachable!()
            };
            message.content = vec![AssistantContentBlock::ToolCall(call.clone())];
        }
        let (committed, _) = store
            .append_canonical_with_event(
                &proposal,
                envelope(
                    store.conversation_id(),
                    "probe-proposal",
                    Some(attempt.clone()),
                    RuntimeEvent::AssistantMessageCommitted {
                        aborted: false,
                        message_id: proposal.id().clone(),
                    },
                ),
            )
            .unwrap();
        assert_event_probe_oracle(&store, &committed);
        let started = store
            .append_event(envelope(
                store.conversation_id(),
                "probe-tool-start",
                Some(attempt.clone()),
                RuntimeEvent::ToolExecutionStarted {
                    tool_call_id: call.id.clone(),
                    tool_id: call.tool_id.clone(),
                },
            ))
            .unwrap();
        assert_event_probe_oracle(&store, &started);
        for (index, message) in [None, Some(String::new()), Some("水🙂".repeat(73))]
            .into_iter()
            .enumerate()
        {
            let progress = rustx_types::tools::types::ToolProgress {
                message,
                completed: Some(0.125),
                total: Some(3.5),
            };
            let progress = store
                .append_event(envelope(
                    store.conversation_id(),
                    &format!("probe-progress-{index}"),
                    Some(attempt.clone()),
                    RuntimeEvent::ToolExecutionProgress {
                        tool_call_id: call.id.clone(),
                        tool_id: call.tool_id.clone(),
                        execution_id: None,
                        progress,
                    },
                ))
                .unwrap();
            assert_event_probe_oracle(&store, &progress);
        }
        let result = store
            .append_event(envelope(
                store.conversation_id(),
                "probe-tool-result",
                Some(attempt),
                RuntimeEvent::ToolExecutionCompleted {
                    tool_call_id: call.id,
                    tool_id: call.tool_id,
                    result: original_success_tool_result().into(),
                },
            ))
            .unwrap();
        assert_event_probe_oracle(&store, &result);
    }
}

pub fn probe_generation() -> rustx_types::model::generation_evidence::GenerationEvidence {
    rustx_types::model::generation_evidence::GenerationEvidence {
        dispatch_after_start_ms: Some(1),
        first_output_ms: Some(2),
        last_output_ms: Some(3),
        terminal_ms: 4,
    }
}
fn assert_request_outcome_ranges(
    store: &SqliteConversationStore,
    start: u64,
    terminal: &RuntimeEventEnvelope,
) {
    let outcome = crate::observation::trace::frozen_request_outcome(&terminal.event).unwrap();
    for (name, expected) in [
        (
            "failure",
            content::structural_json(&outcome.failure).unwrap(),
        ),
        (
            "generation",
            content::structural_json(&outcome.generation).unwrap(),
        ),
    ] {
        let read = |through, offset| {
            store
                .request_value_read_at(
                    crate::store::observation::RequestFieldSource::Trace(start),
                    through,
                    &[name.into()],
                    offset,
                    16384,
                )
                .unwrap()
        };
        for (index, chunk) in expected.chunks(16384).enumerate() {
            let part = read(terminal.sequence, index as u64 * 16384);
            assert_eq!(part.readable_end, expected.len() as u64);
            assert_eq!(part.bytes, chunk);
        }
        assert_eq!(read(start, 0).bytes, b"null");
    }
}

#[test]
fn t08_t14_t19_event_probe_pruning_preserves_native_request_terminals_and_optional_generation() {
    for failed in [false, true] {
        for generation in [None, Some(probe_generation())] {
            let store = store();
            store
                .initialize(&[user_message("probe-input", "native input")])
                .unwrap();
            let mut snapshot =
                test_request_snapshot(store.load_head().unwrap().revision, invocation());
            freeze_test_input(&store, &mut snapshot, &[]);
            let started = store
                .commit_model_turn_start(&[], &snapshot, Utc::now())
                .unwrap()
                .started;
            assert_event_probe_oracle(&store, &started);
            let finish_reason = ModelFinishReason::Other {
                reason: "original 水🙂\\\"\n".repeat(2000),
            };
            let mut error = rustx_types::model::error::ModelError::timeout(
                rustx_types::model::deadline::ModelTimeoutPhase::ResponseStart,
            );
            error.message = "original timeout 水🙂\\\"\n".repeat(2000);
            let kind = if failed {
                RuntimeEvent::ModelRequestFailed {
                    owner: crate::model::snapshot::ModelRequestOwner::Agent {
                        identity: snapshot.identity.clone(),
                    },
                    request_id: snapshot.request_id.clone(),
                    error,
                    usage: None,
                    generation,
                }
            } else {
                RuntimeEvent::ModelRequestCompleted {
                    owner: crate::model::snapshot::ModelRequestOwner::Agent {
                        identity: snapshot.identity.clone(),
                    },
                    request_id: snapshot.request_id.clone(),
                    finish_reason,
                    usage: None,
                    generation,
                }
            };
            let mut terminal = envelope(
                store.conversation_id(),
                "probe-provider-terminal",
                Some(snapshot.identity.attempt_id.clone()),
                kind,
            );
            terminal.turn_id = Some(snapshot.identity.turn.clone());
            let terminal = store.append_event(terminal).unwrap();
            assert_event_probe_oracle(&store, &terminal);
            assert_request_outcome_ranges(&store, started.sequence, &terminal);
            if failed {
                let mut retry = terminal.clone();
                retry.event_id = EventId::new("probe-retry");
                retry.event = RuntimeEvent::ModelRetryScheduled {
                    failed_request_id: snapshot.request_id.clone(),
                    retry_number: 1,
                    retry_delay_ms: Some(2),
                    recovery: rustx_types::events::types::ModelRetryRecovery::TransientBackoff,
                    retry_index: 1,
                    retry_max: 3,
                };
                let retry = store.append_event(retry).unwrap();
                assert_event_probe_oracle(&store, &retry);
            }
            assert_eq!(
                store.load_request_snapshot(&snapshot.request_id).unwrap(),
                snapshot
            );
        }
    }
}

#[test]
fn t08_t14_t19_event_probe_pruning_preserves_attempt_and_adoption_sources() {
    for failed in [false, true] {
        let store = store();
        store.initialize(&[]).unwrap();
        let accepted = store.accept_inbound(draft("native adopted 水🙂")).unwrap();
        let adoption = store
            .adopt_pending_batch(accepted.sequence, None)
            .unwrap()
            .adoption
            .unwrap();
        assert_event_probe_oracle(&store, &adoption);
        let attempt = AttemptId::new("probe-attempt");
        let start = store
            .append_event(envelope(
                store.conversation_id(),
                "probe-attempt-start",
                Some(attempt.clone()),
                RuntimeEvent::AttemptStarted {
                    attempt_id: attempt.clone(),
                },
            ))
            .unwrap();
        assert_event_probe_oracle(&store, &start);
        for (index, kind) in [RuntimeEvent::TurnStarted, RuntimeEvent::TurnCompleted]
            .into_iter()
            .enumerate()
        {
            let mut event = envelope(
                store.conversation_id(),
                &format!("probe-turn-{index}"),
                Some(attempt.clone()),
                kind,
            );
            event.turn_id = Some(rustx_types::runtime::identity::TurnId::new("1"));
            let turn = store.append_event(event).unwrap();
            assert_event_probe_oracle(&store, &turn);
        }
        let kind = if failed {
            let mut error = rustx_types::model::error::ModelError::timeout(
                rustx_types::model::deadline::ModelTimeoutPhase::ResponseStart,
            );
            error.message = "native failure水🙂".repeat(2000);
            RuntimeEvent::AttemptFailed {
                attempt_id: attempt.clone(),
                error: rustx_types::events::types::AttemptFailure::Model { error },
            }
        } else {
            RuntimeEvent::AttemptCompleted {
                attempt_id: attempt.clone(),
                finish_reason: ModelFinishReason::Other {
                    reason: "native finish水🙂".repeat(2000),
                },
            }
        };
        let terminal = store
            .append_event(envelope(
                store.conversation_id(),
                "probe-attempt-terminal",
                Some(attempt),
                kind,
            ))
            .unwrap();
        assert_event_probe_oracle(&store, &terminal);
    }
}

#[test]
fn t08_t14_t19_event_probe_pruning_preserves_contribution_and_timeout_sources() {
    let store = store();
    store
        .initialize(&[user_message("probe-base", "native base")])
        .unwrap();
    let message_id = MessageId::new("probe-status");
    let status = agent_status_message(
        message_id.as_str(),
        Utc.with_ymd_and_hms(2026, 8, 27, 6, 0, 0).unwrap(),
        &[AgentStatusModuleId::Todo],
    );
    let mut snapshot = status_start_snapshot(
        store.load_head().unwrap().revision.next(),
        message_id,
        vec![ContributionEmission {
            key: "native-probe".into(),
            fingerprint: "native-fingerprint".into(),
        }],
    );
    freeze_test_input(&store, &mut snapshot, std::slice::from_ref(&status));
    let started = store
        .commit_model_turn_start(&[status], &snapshot, Utc::now())
        .unwrap();
    assert_eq!(started.contribution_emissions.len(), 1);
    assert_event_probe_oracle(&store, &started.started);
    assert_event_probe_oracle(&store, &started.contribution_emissions[0]);
    let attempt = AttemptId::new("probe-timeout");
    let started = store
        .append_event(envelope(
            store.conversation_id(),
            "probe-timeout-start",
            Some(attempt.clone()),
            RuntimeEvent::AttemptStarted {
                attempt_id: attempt.clone(),
            },
        ))
        .unwrap();
    assert_event_probe_oracle(&store, &started);
    let timeout = store
        .append_event(envelope(
            store.conversation_id(),
            "probe-timeout-terminal",
            Some(attempt.clone()),
            RuntimeEvent::AttemptTimedOut {
                attempt_id: attempt,
            },
        ))
        .unwrap();
    assert_event_probe_oracle(&store, &timeout);
}

fn assert_event_value(connection: &Connection, event: &RuntimeEventEnvelope) {
    let expected = content::structural_json(event).unwrap();
    let mut actual = Vec::new();
    let mut offset = 0;
    loop {
        let chunk = observation_event::read(
            connection,
            event.sequence,
            event.sequence,
            &[],
            offset,
            1027,
        )
        .unwrap();
        assert_eq!(chunk.readable_end, expected.len() as u64);
        actual.extend(chunk.bytes);
        let Some(next) = chunk.next_offset else { break };
        offset = next;
    }
    assert_eq!(actual, expected);
    let page =
        observation_event::page(connection, event.sequence, event.sequence, &[], 0, 32).unwrap();
    assert!(page.fields.iter().any(|field| field.path == ["event"]));
    assert!(
        observation_event::read(connection, event.sequence, event.sequence - 1, &[], 0, 32)
            .is_err()
    );
    assert!(
        observation_event::page(connection, event.sequence, event.sequence - 1, &[], 0, 32)
            .is_err()
    );
}

#[test]
fn inline_journal_sources_preserve_boundary_bytes_and_reopened_historical_reads() {
    for size in [16_383, 16_384, 16_385] {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("inline-journal.sqlite");
        let conversation = ConversationId::generate();
        let store = SqliteConversationStore::open(conversation.clone(), &path).unwrap();
        store.initialize(&[]).unwrap();
        let attempt = AttemptId::new("inline-boundary-attempt");
        let mut event = envelope(
            &conversation,
            "inline-boundary",
            Some(attempt.clone()),
            RuntimeEvent::AttemptCompleted {
                attempt_id: attempt,
                finish_reason: ModelFinishReason::Other {
                    reason: String::new(),
                },
            },
        );
        event.sequence = 1;
        let mut bytes = Vec::new();
        rustx_types::observation::structural_json::to_writer(&mut bytes, &event).unwrap();
        let RuntimeEvent::AttemptCompleted {
            finish_reason: ModelFinishReason::Other { reason },
            ..
        } = &mut event.event
        else {
            unreachable!()
        };
        *reason = "x".repeat(size - bytes.len());
        let committed = store.append_event(event).unwrap();
        let read = store
            .event_value_read(committed.sequence, committed.sequence, &[], 0, 65_536)
            .unwrap();
        assert_eq!(read.readable_end, size as u64);
        {
            let connection = store.lock().unwrap();
            assert_event_value(&connection, &committed);
        }
        let late = store
            .append_event(envelope(
                &conversation,
                "inline-late",
                Some(AttemptId::new("late")),
                RuntimeEvent::AttemptTimedOut {
                    attempt_id: AttemptId::new("late"),
                },
            ))
            .unwrap();
        assert!(late.sequence > committed.sequence);
        assert_eq!(
            store
                .event_value_read(committed.sequence, committed.sequence, &[], 0, 65_536)
                .unwrap(),
            read
        );
        drop(store);
        let reopened = SqliteConversationStore::open_existing(conversation, &path).unwrap();
        assert_eq!(
            reopened
                .event_value_read(committed.sequence, committed.sequence, &[], 0, 65_536)
                .unwrap(),
            read
        );
        assert_eq!(
            reopened.read_events(None, 32).unwrap().events[0].event_id,
            committed.event_id
        );
    }
}

#[test]
fn inline_journal_source_corruption_fails_closed_and_original_journal_survives() {
    let store = store();
    store.initialize(&[]).unwrap();
    let attempt = AttemptId::new("inline-corruption");
    let committed = store
        .append_event(envelope(
            store.conversation_id(),
            "inline-corruption-event",
            Some(attempt.clone()),
            RuntimeEvent::AttemptStarted {
                attempt_id: attempt,
            },
        ))
        .unwrap();
    let original = store.read_events(None, 32).unwrap().events;
    for bytes in [
        br#"{"event":bare}"#.as_slice(),
        br#"{"event":"\q"}"#,
        br"{} []",
        br#"{"same":1,"same":2}"#,
    ] {
        let connection = store.lock().unwrap();
        let transaction = connection.unchecked_transaction().unwrap();
        transaction
            .execute_batch("PRAGMA ignore_check_constraints=ON")
            .unwrap();
        transaction
            .execute(
                "UPDATE entries SET event_json_digest=?2 WHERE wire_sequence=?1",
                params![committed.sequence, bytes],
            )
            .unwrap();
        assert!(
            observation_event::read(
                &transaction,
                committed.sequence,
                committed.sequence,
                &[],
                0,
                32
            )
            .is_err()
        );
        assert!(
            observation_event::page(
                &transaction,
                committed.sequence,
                committed.sequence,
                &[],
                0,
                32
            )
            .is_err()
        );
        transaction.rollback().unwrap();
    }
    {
        let connection = store.lock().unwrap();
        let transaction = connection.unchecked_transaction().unwrap();
        transaction
            .execute_batch("PRAGMA ignore_check_constraints=ON")
            .unwrap();
        let oversized = vec![b'x'; 16_385];
        for bytes in [b"{}".as_slice(), oversized.as_slice()] {
            transaction
                .execute(
                    "UPDATE entries SET event_json_digest=?2 WHERE wire_sequence=?1",
                    params![committed.sequence, bytes],
                )
                .unwrap();
            assert!(
                observation_event::read(
                    &transaction,
                    committed.sequence,
                    committed.sequence,
                    &[],
                    0,
                    32
                )
                .is_err()
            );
            assert!(
                observation_event::page(
                    &transaction,
                    committed.sequence,
                    committed.sequence,
                    &[],
                    0,
                    32
                )
                .is_err()
            );
        }
        transaction.rollback().unwrap();
        connection
            .execute_batch("PRAGMA ignore_check_constraints=OFF")
            .unwrap();
    }
    assert_eq!(store.read_events(None, 32).unwrap().events, original);
}

#[test]
fn inline_journal_source_failure_preserves_the_authoritative_event() {
    let store = store();
    store.initialize(&[]).unwrap();
    store.lock().unwrap().execute_batch("CREATE TRIGGER inline_source_fault BEFORE UPDATE OF observation_witness ON entries BEGIN SELECT RAISE(FAIL,'derived inline source'); END;").unwrap();
    let attempt = AttemptId::new("inline-source-failure");
    let committed = store
        .append_event(envelope(
            store.conversation_id(),
            "inline-source-failure",
            Some(attempt.clone()),
            RuntimeEvent::AttemptStarted {
                attempt_id: attempt,
            },
        ))
        .unwrap();
    assert_eq!(
        store.read_events(None, 32).unwrap().events[0].event_id,
        committed.event_id
    );
    assert!(
        store
            .observation_event_witness(committed.sequence, committed.sequence)
            .unwrap()
            .is_none()
    );
    assert!(
        store
            .event_value_read(committed.sequence, committed.sequence, &[], 0, 32)
            .is_ok()
    );
    let unavailable: bool = store
        .lock()
        .unwrap()
        .query_row(
            "SELECT observation_unavailable FROM entries WHERE wire_sequence=?1",
            [committed.sequence],
            |row| row.get(0),
        )
        .unwrap();
    assert!(unavailable);
}

#[test]
fn inline_journal_sources_preserve_opaque_numbers_aliases_and_paginated_previews() {
    let store = store();
    store.initialize(&[]).unwrap();
    let attempt = AttemptId::new("inline-opaque-attempt");
    let (proposal, call) = derived_enrichment_proposal();
    store
        .append_canonical_with_event(
            &proposal,
            envelope(
                store.conversation_id(),
                "inline-opaque-proposal",
                Some(attempt.clone()),
                RuntimeEvent::AssistantMessageCommitted {
                    aborted: false,
                    message_id: proposal.id().clone(),
                },
            ),
        )
        .unwrap();
    store
        .append_event(envelope(
            store.conversation_id(),
            "inline-opaque-start",
            Some(attempt.clone()),
            RuntimeEvent::ToolExecutionStarted {
                tool_call_id: call.id.clone(),
                tool_id: call.tool_id.clone(),
            },
        ))
        .unwrap();
    let mut result = original_success_tool_result();
    result.duration_ms = u64::MAX;
    let mut value = serde_json::json!({
        "@reserved": {"$key":"literal", "integer":u64::MAX},
        "content":[{"not":"a ContentBinding"}],
        "collections":[{"not":"a frontier"}],
        "many": (0..48).map(|n| serde_json::json!({"ordinal":n,"text":"water 水🙂"})).collect::<Vec<_>>()
    });
    value.as_object_mut().unwrap().insert(
        "long-key-水".repeat(40),
        serde_json::json!({"value":"original bytes"}),
    );
    result.content = vec![rustx_types::tools::types::ToolResultContent::Json { value }];
    let committed = store
        .append_event(envelope(
            store.conversation_id(),
            "inline-opaque-result",
            Some(attempt),
            RuntimeEvent::ToolExecutionCompleted {
                tool_call_id: call.id,
                tool_id: call.tool_id,
                result: result.into(),
            },
        ))
        .unwrap();
    let connection = store.lock().unwrap();
    let inline: bool = connection
        .query_row(
            "SELECT event_json_digest IS NOT NULL FROM entries WHERE wire_sequence=?1",
            [committed.sequence],
            |row| row.get(0),
        )
        .unwrap();
    assert!(
        inline,
        "exercise inline, not just large-event indexed parity"
    );
    assert_event_value(&connection, &committed);
}

#[test]
#[allow(clippy::too_many_lines)]
fn deferred_native_source_fences_changed_bytes_and_coherently_malformed_events() {
    let store = store();
    store.initialize(&[]).unwrap();
    let attempt = AttemptId::new("overlay-body-owner");
    let committed = store
        .append_event(envelope(
            store.conversation_id(),
            "overlay-body-event",
            Some(attempt.clone()),
            RuntimeEvent::AttemptStarted {
                attempt_id: attempt,
            },
        ))
        .unwrap();
    let connection = store.lock().unwrap();
    let (native, overlay): (String, Vec<u8>) = connection
        .query_row(
            "SELECT event_json,event_json_digest FROM entries WHERE wire_sequence=?1",
            [committed.sequence],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )
        .unwrap();
    assert!(overlay.len() < 128);
    assert!(
        overlay.len() * 2 < native.len(),
        "retain coordinates and digests, not another body"
    );
    let original = observation_event::read(
        &connection,
        committed.sequence,
        committed.sequence,
        &[],
        0,
        65_536,
    )
    .unwrap();
    let rejected = |connection: &Connection| {
        assert!(
            observation_event::read(
                connection,
                committed.sequence,
                committed.sequence,
                &[],
                0,
                32
            )
            .is_err()
        );
        assert!(
            observation_event::page(
                connection,
                committed.sequence,
                committed.sequence,
                &[],
                0,
                32
            )
            .is_err()
        );
    };
    for modified in [
        format!("{native} "),
        format!("{native}{}", " ".repeat(16_385)),
    ] {
        let transaction = connection.unchecked_transaction().unwrap();
        transaction
            .execute(
                "UPDATE entries SET event_json=?2 WHERE wire_sequence=?1",
                params![committed.sequence, modified],
            )
            .unwrap();
        rejected(&transaction);
        transaction.rollback().unwrap();
    }
    let mut malformed: serde_json::Value = serde_json::from_str(&native).unwrap();
    malformed["event"]["type"] = "unknown_frozen_event".into();
    let malformed = serde_json::to_vec(&malformed).unwrap();
    let transaction = connection.unchecked_transaction().unwrap();
    let record = observation_event::event_digest(std::str::from_utf8(&malformed).unwrap());
    transaction
        .execute(
            "UPDATE entries SET event_json=?2,event_json_digest=?3 WHERE wire_sequence=?1",
            params![
                committed.sequence,
                String::from_utf8(malformed).unwrap(),
                record
            ],
        )
        .unwrap();
    rejected(&transaction);
    transaction.rollback().unwrap();
    assert_eq!(
        observation_event::read(
            &connection,
            committed.sequence,
            committed.sequence,
            &[],
            0,
            65_536
        )
        .unwrap(),
        original
    );
}

#[test]
fn quote_overlay_trigger_changed_native_bytes_fail_only_the_derived_source() {
    let store = store();
    store.initialize(&[]).unwrap();
    store.lock().unwrap().execute_batch(
        "CREATE TRIGGER change_original_event AFTER INSERT ON entries BEGIN UPDATE entries SET event_json=event_json||' ' WHERE wire_sequence=NEW.wire_sequence; END;"
    ).unwrap();
    let attempt = AttemptId::new("overlay-trigger-owner");
    let committed = store
        .append_event(envelope(
            store.conversation_id(),
            "overlay-trigger-event",
            Some(attempt.clone()),
            RuntimeEvent::AttemptStarted {
                attempt_id: attempt,
            },
        ))
        .unwrap();
    assert_eq!(
        store.read_events(None, 32).unwrap().events[0].event_id,
        committed.event_id
    );
    assert!(
        store
            .event_value_read(committed.sequence, committed.sequence, &[], 0, 32)
            .is_err()
    );
}

#[test]
fn event_value_reads_share_a_snapshot_with_their_owning_record() {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("event-snapshot.sqlite");
    let store = SqliteConversationStore::open(ConversationId::generate(), &path).unwrap();
    store.initialize(&[]).unwrap();
    let attempt = AttemptId::new("event-snapshot-owner");
    let sequence = store
        .append_event(envelope(
            store.conversation_id(),
            "event-snapshot",
            Some(attempt.clone()),
            RuntimeEvent::AttemptStarted {
                attempt_id: attempt,
            },
        ))
        .unwrap()
        .sequence;
    let original = store
        .event_value_read(sequence, sequence, &[], 0, 65_536)
        .unwrap();
    let writer = Connection::open(&path).unwrap();
    {
        let reader = store.lock().unwrap();
        let tx = reader.unchecked_transaction().unwrap();
        assert_eq!(
            observation_event::kind(&tx, sequence, sequence)
                .unwrap()
                .as_deref(),
            Some("attempt_started")
        );
        assert_eq!(
            writer
                .execute(
                    "UPDATE entries SET event_json=event_json||' ' WHERE wire_sequence=?1",
                    [sequence]
                )
                .unwrap(),
            1
        );
        assert_eq!(
            observation_event::read(&tx, sequence, sequence, &[], 0, 65_536).unwrap(),
            original
        );
        assert!(observation_event::page(&tx, sequence, sequence, &[], 0, 32).is_ok());
        tx.commit().unwrap();
    }
    assert!(
        store
            .event_value_read(sequence, sequence, &[], 0, 32)
            .is_err()
    );
    assert!(
        store
            .event_value_page(sequence, sequence, &[], 0, 32)
            .is_err()
    );
}
