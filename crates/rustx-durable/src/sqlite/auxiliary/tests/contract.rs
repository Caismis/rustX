use super::*;
use crate::CanonicalStore;
use crate::JournalStore;
use chrono::TimeZone;
use rustx_types::events::types::RuntimeEvent;
use rustx_types::events::types::RuntimeEventEnvelope;

use chrono::{Duration, Utc};
use rusqlite::params;

use crate::ConversationStoreError;
use crate::auxiliary::AuxiliaryWriteFailure;
use crate::model::snapshot::ModelRequestOwner;
use rustx_types::events::types::ToolObservationOccurrence;
use rustx_types::message::types::ContentBlockIndex;
use rustx_types::model::auxiliary::{
    AuxiliaryAttribution, AuxiliaryAuditCut, AuxiliaryBusinessSource, AuxiliaryCallOutcome,
    AuxiliaryCallStart, AuxiliaryCommitConfirmation, AuxiliaryCommitDisposition,
    AuxiliaryFingerprint, AuxiliaryInputEvidence, AuxiliaryObservedProviderTerminal,
    AuxiliaryRequestEvidence, AuxiliaryRequestStart, AuxiliaryUsageCompleteness,
};
use rustx_types::model::finish::ModelFinishReason;
use rustx_types::model::types::ModelUsage;
use rustx_types::runtime::identity::{
    AttemptId, AuxiliaryCallId, ConversationId, EventId, RequestId, SystemUuidV7Generator, TurnId,
};

struct CompletedFixture {
    store: SqliteConversationStore,
    call: AuxiliaryCallStart,
    request: AuxiliaryRequestStart,
    request_terminal: RuntimeEventEnvelope,
    call_settled: RuntimeEventEnvelope,
    cut: AuxiliaryAuditCut,
}

struct StartedFixture {
    store: SqliteConversationStore,
    call: AuxiliaryCallStart,
    request: AuxiliaryRequestStart,
}

fn fingerprint(byte: char) -> AuxiliaryFingerprint {
    AuxiliaryFingerprint::new(byte.to_string().repeat(64)).unwrap()
}

fn generated_request_id() -> RequestId {
    RequestId::generate_auxiliary(&SystemUuidV7Generator).unwrap()
}

fn timestamp() -> chrono::DateTime<Utc> {
    Utc.with_ymd_and_hms(2026, 10, 19, 9, 0, 0)
        .single()
        .unwrap()
}

fn usage() -> ModelUsage {
    ModelUsage {
        input_tokens: Some(11),
        output_tokens: Some(5),
        total_tokens: Some(16),
        details: None,
    }
}

fn make_call_start(call_id: AuxiliaryCallId) -> AuxiliaryCallStart {
    AuxiliaryCallStart {
        call_id,
        purpose: AuxiliaryAttribution::new("summary").unwrap(),
        trigger: AuxiliaryAttribution::new("automatic").unwrap(),
        business_source: AuxiliaryBusinessSource::Independent,
        input: AuxiliaryInputEvidence::Temporary,
        semantic_input_fingerprint: fingerprint('c'),
        invocation_fingerprint: fingerprint('d'),
        selected_message_ids: Vec::new(),
    }
}

fn make_request_start(
    call_id: AuxiliaryCallId,
    ordinal: u32,
    request_id: RequestId,
) -> AuxiliaryRequestStart {
    AuxiliaryRequestStart {
        invocation: rustx_types::model::auxiliary::fixture_invocation_identity(),
        call_id,
        ordinal,
        request_id,
        model: "contract-model".into(),
    }
}

fn auxiliary_envelope(
    store: &SqliteConversationStore,
    event_id: String,
    event: RuntimeEvent,
    timestamp: chrono::DateTime<Utc>,
) -> RuntimeEventEnvelope {
    RuntimeEventEnvelope {
        tool_occurrence: None,
        observation: None,
        event_id: EventId::new(event_id),
        sequence: 0,
        conversation_id: store.conversation_id().clone(),
        attempt_id: None,
        turn_id: None,
        timestamp,
        event,
    }
}

fn request_terminal(
    store: &SqliteConversationStore,
    call_id: AuxiliaryCallId,
    ordinal: u32,
    request_id: RequestId,
    local_completed: bool,
    usage: Option<ModelUsage>,
    timestamp: chrono::DateTime<Utc>,
) -> RuntimeEventEnvelope {
    let event_id = format!(
        "auxiliary-request-{}:{request_id}",
        if local_completed {
            "completed"
        } else {
            "failed"
        }
    );
    let owner = ModelRequestOwner::Auxiliary { call_id, ordinal };
    let event = if local_completed {
        RuntimeEvent::ModelRequestCompleted {
            owner,
            request_id,
            finish_reason: ModelFinishReason::Stop,
            usage,
            generation: None,
        }
    } else {
        RuntimeEvent::ModelRequestFailed {
            owner,
            request_id,
            error: rustx_types::model::error::ModelError::timeout(
                rustx_types::model::deadline::ModelTimeoutPhase::ResponseStart,
            ),
            usage,
            generation: None,
        }
    };
    auxiliary_envelope(store, event_id, event, timestamp)
}

fn call_terminal(
    store: &SqliteConversationStore,
    call_id: AuxiliaryCallId,
    outcome: AuxiliaryCallOutcome,
    evidence: Option<AuxiliaryRequestEvidence>,
    timestamp: chrono::DateTime<Utc>,
) -> RuntimeEventEnvelope {
    auxiliary_envelope(
        store,
        format!("auxiliary-call-settled:{call_id}"),
        RuntimeEvent::AuxiliaryCallSettled {
            call_id,
            outcome,
            request_evidence: evidence,
        },
        timestamp,
    )
}

fn evidence(
    request_id: RequestId,
    observed: Option<AuxiliaryObservedProviderTerminal>,
    usage: Option<ModelUsage>,
    completeness: AuxiliaryUsageCompleteness,
    uncertainty: bool,
) -> AuxiliaryRequestEvidence {
    AuxiliaryRequestEvidence {
        request_id,
        observed_provider_terminal: observed,
        usage,
        usage_completeness: completeness,
        remote_execution_uncertainty: uncertainty,
    }
}

fn started_fixture() -> StartedFixture {
    let store = SqliteConversationStore::in_memory(ConversationId::generate()).unwrap();
    store.initialize(&[]).unwrap();
    let call = make_call_start(AuxiliaryCallId::generate());
    let request = make_request_start(call.call_id.clone(), 0, generated_request_id());
    store
        .commit_auxiliary_call_start(&call, timestamp())
        .unwrap();
    store
        .commit_auxiliary_request_start(&request, timestamp())
        .unwrap();
    StartedFixture {
        store,
        call,
        request,
    }
}

fn completed_fixture() -> CompletedFixture {
    let started = started_fixture();
    let terminal_usage = usage();
    let request_evidence = evidence(
        started.request.request_id.clone(),
        Some(AuxiliaryObservedProviderTerminal::Completed {
            finish_reason: rustx_types::model::auxiliary::AuxiliaryFinishReason::Stop,
        }),
        Some(terminal_usage.clone()),
        AuxiliaryUsageCompleteness::Complete,
        false,
    );
    let request_terminal = request_terminal(
        &started.store,
        started.call.call_id.clone(),
        started.request.ordinal,
        started.request.request_id.clone(),
        true,
        Some(terminal_usage),
        timestamp(),
    );
    let call_settled = call_terminal(
        &started.store,
        started.call.call_id.clone(),
        AuxiliaryCallOutcome::Completed,
        Some(request_evidence),
        timestamp(),
    );
    started
        .store
        .commit_auxiliary_request_settlement(request_terminal.clone(), call_settled.clone())
        .unwrap();
    let cut = started.store.auxiliary_audit_cut().unwrap();
    CompletedFixture {
        store: started.store,
        call: started.call,
        request: started.request,
        request_terminal,
        call_settled,
        cut,
    }
}

fn assert_known_not_committed<T: core::fmt::Debug>(
    result: Result<T, AuxiliaryWriteFailure>,
) -> ConversationStoreError {
    match result {
        Err(AuxiliaryWriteFailure::KnownNotCommitted { error }) => error,
        other => panic!("expected KnownNotCommitted, got {other:?}"),
    }
}

fn assert_current_mandatory_reads_reject(fixture: &CompletedFixture) {
    assert!(
        fixture
            .store
            .load_auxiliary_call(&fixture.call.call_id, fixture.cut)
            .is_err()
    );
    assert!(
        fixture
            .store
            .load_auxiliary_request(&fixture.request.request_id, fixture.cut)
            .is_err()
    );
    assert!(
        fixture
            .store
            .confirm_auxiliary_settlement(&fixture.request_terminal, &fixture.call_settled,)
            .is_err()
    );
}

fn append_generic_history(store: &SqliteConversationStore, count: usize) {
    for index in 0..count {
        let attempt_id = AttemptId::new(format!("contract-filler-{index}"));
        let mut envelope = auxiliary_envelope(
            store,
            format!("contract-filler-event-{index}"),
            RuntimeEvent::AttemptStarted {
                attempt_id: attempt_id.clone(),
            },
            timestamp(),
        );
        envelope.attempt_id = Some(attempt_id);
        store.append_event(envelope).unwrap();
    }
}

#[test]
fn journal_payload_mutations_disagreeing_with_owner_rows_are_rejected() {
    let fixture = completed_fixture();
    fixture
        .store
        .lock()
        .unwrap()
        .execute(
            "UPDATE entries SET event_id='forged-request-start'
             WHERE wire_sequence=(SELECT wire_sequence FROM entries WHERE event_request_id=?1 AND event_kind='model_request_started')",
            [fixture.request.request_id.as_str()],
        )
        .unwrap();
    assert_current_mandatory_reads_reject(&fixture);

    let fixture = completed_fixture();
    fixture
        .store
        .lock()
        .unwrap()
        .execute(
            "UPDATE entries
             SET event_json=json_set(event_json,'$.event.owner.ordinal',1)
             WHERE wire_sequence=(SELECT wire_sequence FROM entries WHERE event_request_id=?1 AND event_kind='model_request_completed')",
            [fixture.request.request_id.as_str()],
        )
        .unwrap();
    assert_current_mandatory_reads_reject(&fixture);

    let fixture = completed_fixture();
    let replacement = generated_request_id();
    fixture
        .store
        .lock()
        .unwrap()
        .execute(
            "UPDATE entries
             SET event_json=json_set(event_json,'$.event.request_id',?1)
             WHERE wire_sequence=(SELECT wire_sequence FROM entries WHERE event_call_id=?2 AND event_kind='auxiliary_call_settled')",
            params![replacement.as_str(), fixture.call.call_id.as_str()],
        )
        .unwrap();
    assert_current_mandatory_reads_reject(&fixture);

    let fixture = completed_fixture();
    fixture
        .store
        .lock()
        .unwrap()
        .execute(
            "UPDATE entries
             SET event_json=json_remove(event_json,'$.event.request_evidence')
             WHERE wire_sequence=(SELECT wire_sequence FROM entries WHERE event_call_id=?1 AND event_kind='auxiliary_call_settled')",
            [fixture.call.call_id.as_str()],
        )
        .unwrap();
    assert_current_mandatory_reads_reject(&fixture);

    let fixture = completed_fixture();
    let request_sequence: i64 = fixture
        .store
        .lock()
        .unwrap()
        .query_row(
            "SELECT wire_sequence FROM entries WHERE event_request_id=?1 AND event_kind='model_request_started'",
            [fixture.request.request_id.as_str()],
            |row| row.get(0),
        )
        .unwrap();
    let mut json: String = fixture
        .store
        .lock()
        .unwrap()
        .query_row(
            "SELECT event_json FROM entries WHERE wire_sequence=?1",
            [request_sequence],
            |row| row.get(0),
        )
        .unwrap();
    json.push_str(&" ".repeat(20_000));
    fixture
        .store
        .lock()
        .unwrap()
        .execute(
            "UPDATE entries SET event_json=?1 WHERE wire_sequence=?2",
            params![json, request_sequence],
        )
        .unwrap();
    assert!(matches!(
        fixture
            .store
            .load_auxiliary_request(&fixture.request.request_id, fixture.cut),
        Err(ConversationStoreError::ResourceBoundExceeded(_))
    ));
}

#[test]
fn canonical_terminal_envelope_shape_is_exact() {
    let started = started_fixture();
    let terminal_usage = usage();
    let request_evidence = evidence(
        started.request.request_id.clone(),
        Some(AuxiliaryObservedProviderTerminal::Completed {
            finish_reason: rustx_types::model::auxiliary::AuxiliaryFinishReason::Stop,
        }),
        Some(terminal_usage.clone()),
        AuxiliaryUsageCompleteness::Complete,
        false,
    );
    let terminal = request_terminal(
        &started.store,
        started.call.call_id.clone(),
        0,
        started.request.request_id.clone(),
        true,
        Some(terminal_usage),
        timestamp(),
    );
    let settled = call_terminal(
        &started.store,
        started.call.call_id.clone(),
        AuxiliaryCallOutcome::Completed,
        Some(request_evidence),
        timestamp(),
    );

    let mut nonzero = terminal.clone();
    nonzero.sequence = 1;
    assert_known_not_committed(
        started
            .store
            .commit_auxiliary_request_settlement(nonzero, settled.clone()),
    );

    let mut wrong_event_id = terminal.clone();
    wrong_event_id.event_id = EventId::new("caller-owned-request-terminal");
    assert_known_not_committed(
        started
            .store
            .commit_auxiliary_request_settlement(wrong_event_id, settled.clone()),
    );

    let mut wrong_conversation = terminal.clone();
    wrong_conversation.conversation_id = ConversationId::generate();
    assert_known_not_committed(
        started
            .store
            .commit_auxiliary_request_settlement(wrong_conversation, settled.clone()),
    );

    let mut with_attempt = terminal.clone();
    with_attempt.attempt_id = Some(AttemptId::new("not-an-auxiliary-attempt"));
    assert_known_not_committed(
        started
            .store
            .commit_auxiliary_request_settlement(with_attempt, settled.clone()),
    );

    let mut with_turn = terminal.clone();
    with_turn.turn_id = Some(TurnId::new("not-an-auxiliary-turn"));
    assert_known_not_committed(
        started
            .store
            .commit_auxiliary_request_settlement(with_turn, settled.clone()),
    );

    let mut with_tool = terminal.clone();
    with_tool.tool_occurrence = Some(ToolObservationOccurrence {
        tool_ordinal: 1,
        ledger_position: 1,
        block_index: ContentBlockIndex::new(0),
    });
    assert_known_not_committed(
        started
            .store
            .commit_auxiliary_request_settlement(with_tool, settled),
    );
}

#[test]
fn exact_settlement_replay_checks_sequence_timestamp_and_payload() {
    let started = started_fixture();
    let terminal = request_terminal(
        &started.store,
        started.call.call_id.clone(),
        0,
        started.request.request_id.clone(),
        true,
        None,
        timestamp(),
    );
    let settled = call_terminal(
        &started.store,
        started.call.call_id.clone(),
        AuxiliaryCallOutcome::Completed,
        Some(evidence(
            started.request.request_id.clone(),
            Some(AuxiliaryObservedProviderTerminal::Completed {
                finish_reason: rustx_types::model::auxiliary::AuxiliaryFinishReason::Stop,
            }),
            None,
            AuxiliaryUsageCompleteness::Unreported,
            false,
        )),
        timestamp(),
    );
    let receipt = started
        .store
        .commit_auxiliary_request_settlement(terminal.clone(), settled.clone())
        .unwrap();
    assert_eq!(
        receipt.disposition,
        AuxiliaryCommitDisposition::NewlyCommitted
    );
    let stored_request_sequence = receipt.request_terminal.as_ref().unwrap().sequence;
    let stored_call_sequence = receipt.call_settled.sequence;
    drop(receipt);
    append_generic_history(&started.store, 40);

    assert!(matches!(
        started
            .store
            .confirm_auxiliary_settlement(&terminal, &settled)
            .unwrap(),
        AuxiliaryCommitConfirmation::ConfirmedCommitted(_)
    ));
    let mut sequenced_request = terminal.clone();
    sequenced_request.sequence = stored_request_sequence;
    let mut sequenced_call = settled.clone();
    sequenced_call.sequence = stored_call_sequence;
    assert!(matches!(
        started
            .store
            .confirm_auxiliary_settlement(&sequenced_request, &sequenced_call)
            .unwrap(),
        AuxiliaryCommitConfirmation::ConfirmedCommitted(_)
    ));

    let mut wrong_sequence = terminal.clone();
    wrong_sequence.sequence = stored_request_sequence + 100;
    assert!(
        started
            .store
            .confirm_auxiliary_settlement(&wrong_sequence, &settled)
            .is_err()
    );

    let mut wrong_timestamp = settled.clone();
    wrong_timestamp.timestamp += Duration::seconds(1);
    assert!(
        started
            .store
            .confirm_auxiliary_settlement(&terminal, &wrong_timestamp)
            .is_err()
    );

    let mut wrong_finish = terminal.clone();
    if let RuntimeEvent::ModelRequestCompleted { finish_reason, .. } = &mut wrong_finish.event {
        *finish_reason = ModelFinishReason::Length;
    }
    assert!(
        started
            .store
            .confirm_auxiliary_settlement(&wrong_finish, &settled)
            .is_err()
    );

    let before = started.store.auxiliary_audit_cut().unwrap();
    assert_eq!(
        started
            .store
            .commit_auxiliary_request_settlement(terminal.clone(), settled.clone())
            .unwrap()
            .disposition,
        AuxiliaryCommitDisposition::IdempotentReplay
    );
    assert_eq!(started.store.auxiliary_audit_cut().unwrap(), before);
}

#[test]
fn call_only_terminal_rejects_request_evidence_and_unallocated_sequence_rules_hold() {
    let store = SqliteConversationStore::in_memory(ConversationId::generate()).unwrap();
    store.initialize(&[]).unwrap();
    let call = make_call_start(AuxiliaryCallId::generate());
    store
        .commit_auxiliary_call_start(&call, timestamp())
        .unwrap();
    let mut settled = call_terminal(
        &store,
        call.call_id.clone(),
        AuxiliaryCallOutcome::Cancelled,
        Some(evidence(
            generated_request_id(),
            None,
            None,
            AuxiliaryUsageCompleteness::Unreported,
            true,
        )),
        timestamp(),
    );
    assert_known_not_committed(store.commit_auxiliary_call_settlement(settled.clone()));
    settled.event = RuntimeEvent::AuxiliaryCallSettled {
        call_id: call.call_id.clone(),
        outcome: AuxiliaryCallOutcome::Cancelled,
        request_evidence: None,
    };
    settled.sequence = 1;
    assert_known_not_committed(store.commit_auxiliary_call_settlement(settled.clone()));
    settled.sequence = 0;
    let receipt = store
        .commit_auxiliary_call_settlement(settled.clone())
        .unwrap();
    let stored_sequence = receipt.call_settled.sequence;
    let mut exact = settled;
    exact.sequence = stored_sequence;
    assert!(matches!(
        store.confirm_auxiliary_call_settlement(&exact).unwrap(),
        AuxiliaryCommitConfirmation::ConfirmedCommitted(_)
    ));
    exact.timestamp += Duration::milliseconds(1);
    assert!(store.confirm_auxiliary_call_settlement(&exact).is_err());
}

#[test]
fn request_cardinality_and_call_terminal_absorbing_rules_are_enforced() {
    let started = started_fixture();
    let before = started.store.auxiliary_audit_cut().unwrap();
    assert_known_not_committed(started.store.commit_auxiliary_request_start(
        &make_request_start(started.call.call_id.clone(), 0, generated_request_id()),
        timestamp(),
    ));
    assert_known_not_committed(started.store.commit_auxiliary_request_start(
        &make_request_start(started.call.call_id.clone(), 1, generated_request_id()),
        timestamp(),
    ));
    assert_known_not_committed(
        started
            .store
            .commit_auxiliary_call_settlement(call_terminal(
                &started.store,
                started.call.call_id.clone(),
                AuxiliaryCallOutcome::Cancelled,
                None,
                timestamp(),
            )),
    );
    assert_eq!(started.store.auxiliary_audit_cut().unwrap(), before);

    let store = SqliteConversationStore::in_memory(ConversationId::generate()).unwrap();
    store.initialize(&[]).unwrap();
    let call = make_call_start(AuxiliaryCallId::generate());
    store
        .commit_auxiliary_call_start(&call, timestamp())
        .unwrap();
    let terminal = call_terminal(
        &store,
        call.call_id.clone(),
        AuxiliaryCallOutcome::Cancelled,
        None,
        timestamp(),
    );
    store
        .commit_auxiliary_call_settlement(terminal.clone())
        .unwrap();
    assert_eq!(
        store
            .commit_auxiliary_call_settlement(terminal.clone())
            .unwrap()
            .disposition,
        AuxiliaryCommitDisposition::IdempotentReplay
    );
    let mut conflicting = terminal;
    if let RuntimeEvent::AuxiliaryCallSettled { outcome, .. } = &mut conflicting.event {
        *outcome = AuxiliaryCallOutcome::Failed;
    }
    assert_known_not_committed(store.commit_auxiliary_call_settlement(conflicting));
}
